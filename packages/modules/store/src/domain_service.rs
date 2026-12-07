//! Multi-domain management, host+path uniqueness, quarantine cooldown, channel/CORS checks & routing.

use crate::domain_models::{
    canonicalize_optional_locale, generate_verification_token, parse_optional_currency,
    AddStoreDomainInput, DomainKind, DomainSslStatus, StoreDomainDto, StoreFullDto, StorePolicyDto,
    StoreRouteContextDto, UpdateStoreDomainRoutingInput, UpsertStorePolicyInput,
};
use crate::domain_repository::StoreDomainRepository;
use crate::domain_verify::{
    derive_verified_cors_policy_impl, ensure_row_updated, load_domain_for_shop,
    set_domain_ssl_status_impl, set_primary_store_domain_impl, verify_domain_dns_and_cname_impl,
};
use crate::models::{canonicalize_bcp47, validate_store_domain};
use crate::policy_service::StorePolicyService;
use crate::repository::{opt_text, opt_typed, StoreRepository};
use crate::route_resolver::{resolve_edge_route_v2, resolve_route_inner, EdgeRouteResolveInput};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::gateway::{parse_canonical_http_origin, CorsResponsePolicy};
use storeos_kernel::security::sanitize::{
    sanitize_route_path_prefix, validate_reserved_platform_host,
};
use storeos_kernel::types::{
    EngineError, PageSize, PaginatedResponse, RequestContext, ShopId, StoreDomainId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, row_bool, table_exists, OutboxMutation,
};

pub struct StoreDomainService;

impl StoreDomainService {
    pub async fn add_store_domain(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddStoreDomainInput,
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
        let Some(store_dto) = StoreRepository::find_by_id(store, &ctx.shop_id, false).await? else {
            return Err(EngineError::NotFound {
                entity: "store".to_string(),
                id: ctx.shop_id.to_string(),
            });
        };

        let kind = req.domain_kind.unwrap_or(DomainKind::CustomSubdomain);
        let host = match kind {
            DomainKind::PlatformSubdomain => {
                validate_reserved_platform_host(&req.domain, Some(&store_dto.slug))?
            }
            DomainKind::CustomApex | DomainKind::CustomSubdomain => {
                validate_store_domain(&req.domain)?
            }
        };
        let path_prefix = match req.path_prefix.as_deref() {
            Some(raw_p) => sanitize_route_path_prefix(raw_p)?,
            None => "/".to_string(),
        };
        if let Some(q_until) = StoreDomainRepository::find_quarantined_domain_for_other_shop(
            store,
            &host,
            &ctx.shop_id,
            now_ms,
        )
        .await?
        {
            return Err(EngineError::Conflict {
                message: format!("Domain '{host}' is quarantined until {q_until}"),
            });
        }
        if StoreDomainRepository::has_cross_table_domain_conflict(store, &host, &ctx.shop_id).await?
        {
            return Err(EngineError::Conflict {
                message: format!("Domain '{host}' is already registered by another store"),
            });
        }
        let existing_same_prefix = StoreDomainRepository::find_domains_by_host(store, &host)
            .await?
            .into_iter()
            .find(|d| d.path_prefix == path_prefix);
        if let Some(existing) = existing_same_prefix {
            return Err(EngineError::Conflict {
                message: format!(
                    "Domain '{host}{path_prefix}' is already registered on store '{}'",
                    existing.shop_id
                ),
            });
        }

        if let Some(ref sc_id) = req.sales_channel_id
            && table_exists(store, "sales_channels").await?
        {
            let sc_row = store
                .query_one_opt(
                    "SELECT is_disabled FROM sales_channels WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                    vec![(&ctx.shop_id).into(), sc_id.into()],
                )
                .await?;
            match sc_row {
                None => {
                    return Err(EngineError::NotFound {
                        entity: "sales_channel".to_string(),
                        id: sc_id.to_string(),
                    });
                }
                Some(ref r) if row_bool(r, "is_disabled")? => {
                    return Err(EngineError::Validation {
                        code: "DISABLED_SALES_CHANNEL",
                        message: "Cannot bind domain to a disabled sales channel".to_string(),
                    });
                }
                _ => {}
            }
        }

        let locale_code = canonicalize_optional_locale(req.locale_code.as_deref())?;
        if let Some(ref loc) = locale_code
            && !store_dto.supported_locales.is_empty()
            && !store_dto
                .supported_locales
                .iter()
                .any(|l| l.locale_code == canonicalize_bcp47(loc))
        {
            return Err(EngineError::Validation {
                code: "UNSUPPORTED_DOMAIN_LOCALE",
                message: format!("Locale '{loc}' is not configured on this store"),
            });
        }
        let currency_code = parse_optional_currency(req.currency_code.as_deref())?;
        if let Some(cur) = currency_code
            && !store_dto.supported_currencies.is_empty()
            && !store_dto
                .supported_currencies
                .iter()
                .any(|c| c.currency_code == cur)
        {
            return Err(EngineError::Validation {
                code: "UNSUPPORTED_DOMAIN_CURRENCY",
                message: format!("Currency '{cur}' is not configured on this store"),
            });
        }

        let mut clean_extra_cors = Vec::new();
        if let Some(ref raw_extras) = req.extra_cors_origins {
            for orig in raw_extras {
                let parsed = parse_canonical_http_origin(orig, true).ok_or_else(|| {
                    EngineError::Validation {
                        code: "INVALID_CORS_ORIGIN",
                        message: format!("Extra CORS origin '{orig}' must be canonical https://"),
                    }
                })?;
                clean_extra_cors.push(parsed.to_origin_string());
            }
        }
        let extra_cors_json =
            serde_json::to_string(&clean_extra_cors).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let id = StoreDomainId::new();
        let token = generate_verification_token()?;
        let cur_str = currency_code.map(|c| c.as_str().to_string());
        let txt_name = format!("_storeos-verify.{host}");
        let cname_target = "cname.storeos.in".to_string();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO store_domains (
                    id, shop_id, sales_channel_id, domain, domain_kind, punycode_domain, path_prefix,
                    locale_code, region_id, currency_code, is_primary, is_redirect_to_primary,
                    verification_status, verification_token, dns_cname_target, dns_txt_name,
                    ssl_status, extra_cors_origins_json, snippet_set_key, theme_key,
                    hreflang_use_only_locale, is_external_storefront, canonical_scheme, verified_at_ms,
                    version, created_at_ms, updated_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 'PENDING', ?, ?, ?, 'PENDING', ?, ?, ?, ?, ?, 'https', NULL, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    opt_typed(&req.sales_channel_id),
                    host.clone().into(),
                    kind.as_str().into(),
                    host.clone().into(),
                    path_prefix.clone().into(),
                    opt_text(&locale_code),
                    opt_typed(&req.region_id),
                    opt_text(&cur_str),
                    req.is_redirect_to_primary.into(),
                    token.clone().into(),
                    cname_target.into(),
                    txt_name.into(),
                    extra_cors_json.into(),
                    opt_text(&req.snippet_set_key),
                    opt_text(&req.theme_key),
                    req.hreflang_use_only_locale.unwrap_or(false).into(),
                    req.is_external_storefront.unwrap_or(false).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "store.domain_added",
                serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": id, "domain": host, "path_prefix": path_prefix }),
            ),
            now_ms,
        )
        .await?;

        load_domain_for_shop(store, &ctx.shop_id, &id).await
    }

    pub async fn verify_store_domain(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        observed_txt_records: &[String],
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        verify_domain_dns_and_cname_impl(store, sink, ctx, domain_id, observed_txt_records, None, now_ms).await
    }

    pub async fn verify_domain_dns_and_cname(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        observed_txt_records: &[String],
        observed_cname_targets: Option<&[String]>,
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        verify_domain_dns_and_cname_impl(store, sink, ctx, domain_id, observed_txt_records, observed_cname_targets, now_ms).await
    }

    pub async fn set_domain_ssl_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        expected_version: i64,
        ssl_status: DomainSslStatus,
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        set_domain_ssl_status_impl(store, sink, ctx, domain_id, expected_version, ssl_status, now_ms).await
    }

    pub async fn set_primary_store_domain(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        set_primary_store_domain_impl(store, sink, ctx, domain_id, expected_version, now_ms).await
    }

    pub async fn update_store_domain_routing(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        req: UpdateStoreDomainRoutingInput,
        now_ms: i64,
    ) -> Result<StoreDomainDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
        let mut dom = load_domain_for_shop(store, &ctx.shop_id, domain_id).await?;
        let next_sc = req.sales_channel_id.unwrap_or(dom.sales_channel_id.clone());
        let next_locale = match req.locale_code {
            Some(opt) => canonicalize_optional_locale(opt.as_deref())?,
            None => dom.locale_code.clone(),
        };
        let next_region = req.region_id.unwrap_or(dom.region_id.clone());
        let next_currency = match req.currency_code {
            Some(opt) => parse_optional_currency(opt.as_deref())?,
            None => dom.currency_code,
        };
        let next_redirect = req.is_redirect_to_primary.unwrap_or(dom.is_redirect_to_primary);
        if dom.is_primary && next_redirect {
            return Err(EngineError::Validation {
                code: "CANNOT_REDIRECT_PRIMARY",
                message: "Primary domain cannot redirect to itself".to_string(),
            });
        }
        let cur_str = next_currency.map(|c| c.as_str().to_string());
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE store_domains
                 SET sales_channel_id = ?, locale_code = ?, region_id = ?, currency_code = ?,
                     is_redirect_to_primary = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    opt_typed(&next_sc),
                    opt_text(&next_locale),
                    opt_typed(&next_region),
                    opt_text(&cur_str),
                    next_redirect.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    domain_id.into(),
                    req.expected_version.into(),
                ],
            )],
            OutboxMutation::named(
                "store.domain_routing_updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": domain_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_row_updated(&res, "Store domain not found or stale version")?;
        dom.sales_channel_id = next_sc;
        dom.locale_code = next_locale;
        dom.region_id = next_region;
        dom.currency_code = next_currency;
        dom.is_redirect_to_primary = next_redirect;
        dom.version = req.expected_version.saturating_add(1);
        dom.updated_at_ms = now_ms;
        Ok(dom)
    }

    pub async fn soft_delete_store_domain(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        Self::soft_delete_store_domain_with_quarantine(
            store,
            sink,
            ctx,
            domain_id,
            expected_version,
            None,
            now_ms,
        )
        .await
    }

    pub async fn soft_delete_store_domain_with_quarantine(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        domain_id: &StoreDomainId,
        expected_version: i64,
        quarantine_duration_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "delete")?;
        let dom = load_domain_for_shop(store, &ctx.shop_id, domain_id).await?;
        let q_until = quarantine_duration_ms.map(|d| now_ms.saturating_add(d.max(0)));
        let mut stmts = vec![SqlStmt::new(
            "UPDATE store_domains
             SET deleted_at_ms = ?, is_primary = 0, quarantine_until_ms = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                now_ms.into(),
                q_until.map_or(SqlValue::Null, Into::into),
                now_ms.into(),
                (&ctx.shop_id).into(),
                domain_id.into(),
                expected_version.into(),
            ],
        )];
        if dom.is_primary {
            stmts.push(SqlStmt::new(
                "UPDATE stores SET primary_domain = NULL, version = version + 1, updated_at_ms = ?
                 WHERE id = ? AND primary_domain = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), dom.domain.into()],
            ));
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "store.domain_deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": domain_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_row_updated(&res, "Store domain not found, deleted, or stale version")
    }

    pub async fn derive_verified_cors_policy(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        allow_dev_localhost: bool,
        allow_credentials: bool,
    ) -> Result<CorsResponsePolicy, EngineError> {
        derive_verified_cors_policy_impl(store, shop_id, allow_dev_localhost, allow_credentials).await
    }

    pub async fn list_store_domains(store: &dyn SqlStore, ctx: &RequestContext, target_shop_id: &ShopId) -> Result<Vec<StoreDomainDto>, EngineError> {
        guard_read(ctx, target_shop_id, "store", "read")?;
        StoreDomainRepository::list_domains_for_shop(store, target_shop_id).await
    }

    pub async fn upsert_store_policy(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, req: UpsertStorePolicyInput, now_ms: i64) -> Result<StorePolicyDto, EngineError> {
        StorePolicyService::upsert_store_policy(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_store_policy(store: &dyn SqlStore, ctx: &RequestContext, target_shop_id: &ShopId, now_ms: i64) -> Result<StorePolicyDto, EngineError> {
        StorePolicyService::retrieve_store_policy(store, ctx, target_shop_id, now_ms).await
    }

    pub async fn retrieve_store_full(store: &dyn SqlStore, ctx: &RequestContext, target_shop_id: &ShopId, now_ms: i64) -> Result<StoreFullDto, EngineError> {
        StorePolicyService::retrieve_store_full(store, ctx, target_shop_id, now_ms).await
    }

    pub async fn list_stores_full(store: &dyn SqlStore, ctx: &RequestContext, scope_shop_id: Option<&ShopId>, limit: PageSize, offset: u64, with_deleted: bool) -> Result<PaginatedResponse<StoreFullDto>, EngineError> {
        StorePolicyService::list_stores_full(store, ctx, scope_shop_id, limit, offset, with_deleted).await
    }

    pub async fn resolve_storefront_route_by_domain(store: &dyn SqlStore, raw_domain: &str) -> Result<StoreRouteContextDto, EngineError> {
        resolve_route_inner(store, raw_domain, false).await
    }

    pub async fn resolve_verified_storefront_route_by_domain(store: &dyn SqlStore, raw_domain: &str) -> Result<StoreRouteContextDto, EngineError> {
        resolve_route_inner(store, raw_domain, true).await
    }

    pub async fn resolve_edge_route(store: &dyn SqlStore, req: EdgeRouteResolveInput<'_>) -> Result<StoreRouteContextDto, EngineError> {
        resolve_edge_route_v2(store, req).await
    }
}
