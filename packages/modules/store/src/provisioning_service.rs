//! First-run store provisioning, slug availability checks, closure windows & member store switcher.

use crate::brand_models::{StoreBrandProfileDto, UpsertStoreBrandProfileInput};
use crate::brand_service::StoreBrandService;
use crate::company_models::{CreateStoreCompanyInput, StoreCompanyDto};
use crate::company_service::StoreCompanyService;
use crate::domain_models::{StoreDomainDto, StorePolicyDto, UpsertStorePolicyInput};
use crate::domain_repository::StoreDomainRepository;
use crate::models::{
    CreateStoreInput, SlugAvailabilityDto, SlugAvailabilityReason, StoreDto, UpdateStoreClosureInput,
};
use crate::policy_service::StorePolicyService;
use crate::sequence_service::{SequenceDocType, StoreSequenceService, UpsertStoreSequenceInput};
use crate::service::StoreService;
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, RequestContext, ShopId, StoreDomainId, UserId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, require_non_empty, sanitize_slug,
    table_exists, OutboxMutation,
};

const RESERVED_SLUGS: &[&str] = &[
    "www", "api", "admin", "mail", "shops", "cname", "cdn", "static", "auth", "mcp", "app",
    "platform", "billing", "support", "help", "status", "login", "signup",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProvisionedStoreBundle {
    pub store: StoreDto,
    pub company: StoreCompanyDto,
    pub platform_subdomain: StoreDomainDto,
    pub policy: StorePolicyDto,
    pub brand: StoreBrandProfileDto,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessibleStoreSwitchDto {
    pub shop_id: ShopId,
    pub name: String,
    pub slug: String,
    pub primary_domain: Option<String>,
}

pub struct StoreOnboardingService;

impl StoreOnboardingService {
    /// Checks store slug availability (`invalid` | `reserved` | `taken`) without leaking private store data.
    pub async fn check_slug_availability(
        store: &dyn SqlStore,
        raw_slug: &str,
    ) -> Result<SlugAvailabilityDto, EngineError> {
        let Ok(clean) = sanitize_slug(raw_slug, "INVALID_STORE_SLUG", 64) else {
            return Ok(SlugAvailabilityDto {
                slug: raw_slug.trim().to_string(),
                available: false,
                reason: Some(SlugAvailabilityReason::Invalid),
            });
        };
        if RESERVED_SLUGS.contains(&clean.as_str()) {
            return Ok(SlugAvailabilityDto {
                slug: clean,
                available: false,
                reason: Some(SlugAvailabilityReason::Reserved),
            });
        }
        let existing = store
            .query_one_opt(
                "SELECT id FROM stores WHERE slug = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![clean.clone().into()],
            )
            .await?;
        if existing.is_some() {
            Ok(SlugAvailabilityDto {
                slug: clean,
                available: false,
                reason: Some(SlugAvailabilityReason::Taken),
            })
        } else {
            Ok(SlugAvailabilityDto {
                slug: clean,
                available: true,
                reason: None,
            })
        }
    }

    /// Updates temporary scheduled closure (`closed_from_ms`, `closed_to_ms`, `closure_note`) safely.
    pub async fn update_store_closure(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateStoreClosureInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
        if let (Some(from), Some(to)) = (req.closed_from_ms, req.closed_to_ms)
            && to <= from
        {
            return Err(EngineError::Validation {
                code: "INVALID_CLOSURE_WINDOW",
                message: "closed_to_ms must be strictly greater than closed_from_ms".to_string(),
            });
        }
        let note_clean = match req.closure_note {
            Some(ref n) if !n.trim().is_empty() => {
                Some(require_non_empty(n, "INVALID_CLOSURE_NOTE", "Closure note", 280)?)
            }
            _ => None,
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE stores SET closed_from_ms = ?, closed_to_ms = ?, closure_note = ?, version = version + 1, updated_at_ms = ?
                 WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    req.closed_from_ms.map_or(SqlValue::Null, Into::into),
                    req.closed_to_ms.map_or(SqlValue::Null, Into::into),
                    note_clean.as_deref().map_or(SqlValue::Null, Into::into),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    req.expected_version.into(),
                ],
            )],
            OutboxMutation::named("store.closure_updated", serde_json::json!({ "shop_id": ctx.shop_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Store not found or stale version".to_string(),
            });
        }
        StoreService::retrieve_store(store, ctx, &ctx.shop_id).await
    }

    /// Queries active `shop_memberships` live (zero stale cache) for Store Switcher permission checks.
    pub async fn verify_member_store_switch(
        store: &dyn SqlStore,
        user_id: &UserId,
        target_shop_id: &ShopId,
    ) -> Result<AccessibleStoreSwitchDto, EngineError> {
        if table_exists(store, "shop_memberships").await? {
            let mem = store
                .query_one_opt(
                    "SELECT id FROM shop_memberships WHERE user_id = ? AND shop_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                    vec![user_id.into(), target_shop_id.into()],
                )
                .await?;
            if mem.is_none() {
                return Err(EngineError::Forbidden {
                    resource: "store_switch".to_string(),
                    operation: "not_a_store_member".to_string(),
                });
            }
        }
        let s = crate::repository::StoreRepository::find_by_id(store, target_shop_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: target_shop_id.to_string(),
            })?;
        Ok(AccessibleStoreSwitchDto {
            shop_id: s.id,
            name: s.name,
            slug: s.slug,
            primary_domain: s.primary_domain,
        })
    }

    /// Provision company + store + `{slug}.storeos.in` platform subdomain + default policy, brand, & sequences.
    #[allow(clippy::too_many_arguments)]
    pub async fn provision_store_defaults(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        store_name: &str,
        raw_slug: &str,
        legal_name: &str,
        company_code: &str,
        country_code: Option<&str>,
        default_currency: Option<CurrencyCode>,
        now_ms: i64,
    ) -> Result<ProvisionedStoreBundle, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store", "read")?;
        let avail = Self::check_slug_availability(store, raw_slug).await?;
        if !avail.available {
            return Err(EngineError::Conflict {
                message: format!("Store slug '{}' is unavailable", avail.slug),
            });
        }
        let slug = avail.slug;
        let company = StoreCompanyService::create_company(
            store,
            sink,
            ctx,
            CreateStoreCompanyInput {
                name: legal_name.to_string(),
                code: company_code.to_string(),
                legal_name: legal_name.to_string(),
                tax_id: None,
                country_code: country_code.map(ToString::to_string),
                reporting_currency: default_currency,
                address: Default::default(),
                fiscal_year_start_month: Some(4),
                fiscal_year_start_day: Some(1),
            },
            now_ms,
        )
        .await?;

        let cur = default_currency.unwrap_or(CurrencyCode::INR);
        let subdomain = format!("{slug}.storeos.in");
        let _ = StoreService::create_store(
            store,
            sink,
            ctx,
            CreateStoreInput {
                name: store_name.to_string(),
                slug: slug.clone(),
                primary_domain: None,
                company_id: Some(company.id.clone()),
                default_country_code: Some(company.country_code.clone()),
                supported_currencies: vec![crate::models::StoreCurrencyInput {
                    currency_code: cur.as_str().to_string(),
                    is_default: true,
                }],
                supported_locales: vec!["en-IN".to_string()],
                ..Default::default()
            },
            now_ms,
        )
        .await?;

        // Provision verified platform subdomain as initial primary domain
        let dom_id = StoreDomainId::new();
        let token = format!("storeos-verify={}", dom_id.as_str().to_ascii_lowercase());
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "INSERT INTO store_domains
                     (id, shop_id, domain, domain_kind, punycode_domain, path_prefix, is_primary, is_redirect_to_primary,
                      verification_status, verification_token, dns_cname_target, dns_txt_name, ssl_status, verified_at_ms,
                      version, created_at_ms, updated_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, 'PLATFORM_SUBDOMAIN', ?, '/', 1, 0, 'VERIFIED', ?, 'cname.storeos.in', ?, 'ACTIVE', ?, 1, ?, ?, NULL)",
                    vec![
                        (&dom_id).into(),
                        (&ctx.shop_id).into(),
                        subdomain.clone().into(),
                        subdomain.clone().into(),
                        token.into(),
                        format!("_storeos-verify.{subdomain}").into(),
                        now_ms.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE stores SET primary_domain = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND deleted_at_ms IS NULL",
                    vec![subdomain.clone().into(), now_ms.into(), (&ctx.shop_id).into()],
                ),
            ],
            OutboxMutation::named(
                "store.provisioned",
                serde_json::json!({ "shop_id": ctx.shop_id, "subdomain": subdomain }),
            ),
            now_ms,
        )
        .await?;

        let platform_subdomain = StoreDomainRepository::find_domain_by_id(store, &ctx.shop_id, &dom_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store_domain".to_string(),
                id: dom_id.to_string(),
            })?;
        let policy = StorePolicyService::upsert_store_policy(
            store,
            sink,
            ctx,
            UpsertStorePolicyInput::default(),
            now_ms,
        )
        .await?;
        let brand = StoreBrandService::upsert_brand_profile(
            store,
            sink,
            ctx,
            UpsertStoreBrandProfileInput {
                expected_version: 1,
                display_name: Some(store_name.to_string()),
                legal_business_name: Some(company.legal_name.clone()),
                ..Default::default()
            },
            now_ms,
        )
        .await?;

        for (doc_type, code, tpl) in [
            (SequenceDocType::Order, "ORD", "ORD-{ABBR}-{FY}-{SEQ}"),
            (SequenceDocType::Invoice, "INV", "INV-{ABBR}-{FY}-{SEQ}"),
            (SequenceDocType::CreditNote, "CRN", "CRN-{ABBR}-{FY}-{SEQ}"),
        ] {
            StoreSequenceService::upsert_sequence(
                store,
                sink,
                ctx,
                UpsertStoreSequenceInput {
                    company_id: Some(company.id.clone()),
                    doc_type,
                    sequence_code: code.to_string(),
                    template: tpl.to_string(),
                    mode: None,
                    fiscal_reset: None,
                    padding: Some(6),
                    start_value: Some(1),
                },
                now_ms,
            )
            .await?;
        }

        let refreshed_store = StoreService::retrieve_store(store, ctx, &ctx.shop_id).await?;
        Ok(ProvisionedStoreBundle {
            store: refreshed_store,
            company,
            platform_subdomain,
            policy,
            brand,
        })
    }
}
