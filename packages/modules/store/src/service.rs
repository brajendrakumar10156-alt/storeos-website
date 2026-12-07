//! `StoreService` implementing Store CRUD, cross-table host lock, onboarding & store switcher.

use crate::company_repository::StoreCompanyRepository;
use crate::domain_repository::StoreDomainRepository;
use crate::models::{
    normalize_and_validate_currencies, normalize_and_validate_locale_configs, subscription_to_str,
    validate_bcp47_locales, validate_iana_timezone, validate_store_domain, CreateStoreInput,
    StoreCurrencyDto, StoreDto, StoreLocaleDto, StoreLocaleInput, StoreMode,
    StoreOperationalStatus, UnitSystem, UpdateStoreInput, WeightUnit,
};
use crate::repository::{opt_text, opt_typed};
use crate::store_validators::NormalizedLocaleTuple;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, LocationId, RegionId, RequestContext, SalesChannelId,
    StoreCompanyId, StoreCurrencyId, StoreLocaleId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, require_non_empty, sanitize_slug,
    validate_country_iso2_opt, OutboxMutation,
};

fn resolve_locale_tuples(
    configs: Option<&[StoreLocaleInput]>,
    tags: &[String],
) -> Result<Vec<NormalizedLocaleTuple>, EngineError> {
    if let Some(cfgs) = configs {
        return normalize_and_validate_locale_configs(cfgs);
    }
    if tags.is_empty() {
        return Ok(vec![(
            "en-IN".to_string(),
            "English (India)".to_string(),
            "/".to_string(),
            true,
            true,
        )]);
    }
    let valid = validate_bcp47_locales(tags)?;
    Ok(valid
        .into_iter()
        .enumerate()
        .map(|(idx, code)| (code.clone(), code, "/".to_string(), idx == 0, true))
        .collect())
}

pub struct StoreService;

impl StoreService {
    pub async fn create_store(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateStoreInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "create")?;

        let name = require_non_empty(&req.name, "INVALID_STORE_NAME", "Store name", 120)?;
        let slug = sanitize_slug(&req.slug, "INVALID_STORE_SLUG", 64)?;
        let domain = req
            .primary_domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(validate_store_domain)
            .transpose()?;
        if let Some(ref dom) = domain
            && StoreDomainRepository::has_cross_table_domain_conflict(store, dom, &ctx.shop_id).await?
        {
            return Err(EngineError::Conflict {
                message: format!("Domain '{dom}' is already claimed by another store"),
            });
        }
        if let Some(ref cid) = req.company_id
            && StoreCompanyRepository::find_by_id(store, &ctx.shop_id, cid).await?.is_none()
        {
            return Err(EngineError::NotFound {
                entity: "store_company".to_string(),
                id: cid.to_string(),
            });
        }

        let timezone = req
            .timezone
            .as_deref()
            .map(validate_iana_timezone)
            .transpose()?
            .unwrap_or_else(|| "Asia/Kolkata".to_string());
        let country = validate_country_iso2_opt(req.default_country_code)?
            .unwrap_or_else(|| "IN".to_string());
        let store_mode = req.store_mode.unwrap_or_default();
        let weight_unit = req.weight_unit.unwrap_or_default();
        let unit_system = req.unit_system.unwrap_or_default();
        let suffix = req.order_id_suffix.as_deref().map(str::trim).unwrap_or("").to_string();

        let meta_val = Value::Object(req.metadata.clone());
        reject_pci_or_bank_json(&meta_val)?;
        let metadata_json = serde_json::to_string(&meta_val)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let currencies = normalize_and_validate_currencies(&req.supported_currencies)?;
        let locale_tuples = resolve_locale_tuples(
            req.supported_locale_configs.as_deref(),
            &req.supported_locales,
        )?;

        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO stores (id, company_id, name, slug, primary_domain, timezone, default_country_code, default_sales_channel_id, default_region_id, default_location_id, subscription_state, store_mode, operational_status, weight_unit, unit_system, closed_from_ms, closed_to_ms, closure_note, next_order_seq, order_id_suffix, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'ACTIVE', ?, ?, NULL, NULL, NULL, 1, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&ctx.shop_id).into(),
                opt_typed(&req.company_id),
                name.clone().into(),
                slug.clone().into(),
                opt_text(&domain),
                timezone.clone().into(),
                country.clone().into(),
                opt_typed(&req.default_sales_channel_id),
                opt_typed(&req.default_region_id),
                opt_typed(&req.default_location_id),
                subscription_to_str(ctx.subscription).into(),
                store_mode.as_str().into(),
                weight_unit.as_str().into(),
                unit_system.as_str().into(),
                suffix.clone().into(),
                metadata_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        let mut currency_dtos = Vec::with_capacity(currencies.len());
        for (code, is_default) in currencies {
            let cid = StoreCurrencyId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO store_currencies (id, shop_id, currency_code, is_default, created_at_ms) VALUES (?, ?, ?, ?, ?)",
                vec![(&cid).into(), (&ctx.shop_id).into(), code.as_str().into(), is_default.into(), now_ms.into()],
            ));
            currency_dtos.push(StoreCurrencyDto { id: cid, currency_code: code, is_default });
        }

        let mut locale_dtos = Vec::with_capacity(locale_tuples.len());
        for (code, disp, pfx, is_def, is_pub) in locale_tuples {
            let lid = StoreLocaleId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO store_locales (id, shop_id, locale_code, display_name, url_prefix, is_default, is_published, created_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                vec![(&lid).into(), (&ctx.shop_id).into(), code.clone().into(), disp.clone().into(), pfx.clone().into(), is_def.into(), is_pub.into(), now_ms.into()],
            ));
            locale_dtos.push(StoreLocaleDto {
                id: lid,
                locale_code: code,
                display_name: disp,
                url_prefix: pfx,
                is_default: is_def,
                is_published: is_pub,
            });
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("store.created", serde_json::json!({ "shop_id": ctx.shop_id, "slug": slug })),
            now_ms,
        )
        .await?;

        Ok(StoreDto {
            id: ctx.shop_id.clone(),
            company_id: req.company_id,
            name,
            slug,
            primary_domain: domain,
            timezone,
            default_country_code: country,
            default_sales_channel_id: req.default_sales_channel_id,
            default_region_id: req.default_region_id,
            default_location_id: req.default_location_id,
            subscription: ctx.subscription,
            store_mode,
            operational_status: StoreOperationalStatus::Active,
            weight_unit,
            unit_system,
            closed_from_ms: None,
            closed_to_ms: None,
            closure_note: None,
            next_order_seq: 1,
            order_id_suffix: suffix,
            metadata: req.metadata,
            supported_currencies: currency_dtos,
            supported_locales: locale_dtos,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        })
    }

    pub async fn update_store(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateStoreInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
        let current = Self::retrieve_store(store, ctx, &ctx.shop_id).await?;
        if current.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!("Stale store version: expected {}, found {}", req.expected_version, current.version),
            });
        }

        let next_name = match req.name {
            Some(n) => require_non_empty(&n, "INVALID_STORE_NAME", "Store name", 120)?,
            None => current.name,
        };
        let next_domain = match req.primary_domain {
            Some(Some(d)) => {
                let valid = validate_store_domain(&d)?;
                if StoreDomainRepository::has_cross_table_domain_conflict(store, &valid, &ctx.shop_id).await? {
                    return Err(EngineError::Conflict {
                        message: format!("Domain '{valid}' is claimed by another store"),
                    });
                }
                Some(valid)
            }
            Some(None) => None,
            None => current.primary_domain,
        };
        let next_company: Option<StoreCompanyId> = req.company_id.unwrap_or(current.company_id);
        if let Some(ref cid) = next_company
            && StoreCompanyRepository::find_by_id(store, &ctx.shop_id, cid).await?.is_none()
        {
            return Err(EngineError::NotFound {
                entity: "store_company".to_string(),
                id: cid.to_string(),
            });
        }
        let next_tz = match req.timezone {
            Some(t) => validate_iana_timezone(&t)?,
            None => current.timezone,
        };
        let next_country = match req.default_country_code {
            Some(c) => validate_country_iso2_opt(Some(c))?.unwrap_or(current.default_country_code),
            None => current.default_country_code,
        };
        let next_mode: StoreMode = req.store_mode.unwrap_or(current.store_mode);
        let next_weight: WeightUnit = req.weight_unit.unwrap_or(current.weight_unit);
        let next_unit: UnitSystem = req.unit_system.unwrap_or(current.unit_system);
        let next_suffix = req.order_id_suffix.unwrap_or(current.order_id_suffix);
        let next_sc: Option<SalesChannelId> = req.default_sales_channel_id.unwrap_or(current.default_sales_channel_id);
        let next_reg: Option<RegionId> = req.default_region_id.unwrap_or(current.default_region_id);
        let next_loc: Option<LocationId> = req.default_location_id.unwrap_or(current.default_location_id);
        let next_meta = req.metadata.unwrap_or(current.metadata);
        let meta_val = Value::Object(next_meta.clone());
        reject_pci_or_bank_json(&meta_val)?;
        let metadata_json = serde_json::to_string(&meta_val).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![SqlStmt::new(
            "UPDATE stores SET company_id = ?, name = ?, primary_domain = ?, timezone = ?, default_country_code = ?,
             default_sales_channel_id = ?, default_region_id = ?, default_location_id = ?, store_mode = ?,
             weight_unit = ?, unit_system = ?, order_id_suffix = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                opt_typed(&next_company),
                next_name.clone().into(),
                opt_text(&next_domain),
                next_tz.clone().into(),
                next_country.clone().into(),
                opt_typed(&next_sc),
                opt_typed(&next_reg),
                opt_typed(&next_loc),
                next_mode.as_str().into(),
                next_weight.as_str().into(),
                next_unit.as_str().into(),
                next_suffix.clone().into(),
                metadata_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                req.expected_version.into(),
            ],
        )];

        let next_currencies = if let Some(ref raw_cur) = req.supported_currencies {
            let valid = normalize_and_validate_currencies(raw_cur)?;
            stmts.push(SqlStmt::new("DELETE FROM store_currencies WHERE shop_id = ?", vec![(&ctx.shop_id).into()]));
            let mut out = Vec::with_capacity(valid.len());
            for (code, is_default) in valid {
                let cid = StoreCurrencyId::new();
                stmts.push(SqlStmt::new(
                    "INSERT INTO store_currencies (id, shop_id, currency_code, is_default, created_at_ms) VALUES (?, ?, ?, ?, ?)",
                    vec![(&cid).into(), (&ctx.shop_id).into(), code.as_str().into(), is_default.into(), now_ms.into()],
                ));
                out.push(StoreCurrencyDto { id: cid, currency_code: code, is_default });
            }
            out
        } else {
            current.supported_currencies
        };

        let next_locales = if req.supported_locale_configs.is_some() || req.supported_locales.is_some() {
            let tuples = resolve_locale_tuples(
                req.supported_locale_configs.as_deref(),
                req.supported_locales.as_deref().unwrap_or(&[]),
            )?;
            stmts.push(SqlStmt::new("DELETE FROM store_locales WHERE shop_id = ?", vec![(&ctx.shop_id).into()]));
            let mut out = Vec::with_capacity(tuples.len());
            for (code, disp, pfx, is_def, is_pub) in tuples {
                let lid = StoreLocaleId::new();
                stmts.push(SqlStmt::new(
                    "INSERT INTO store_locales (id, shop_id, locale_code, display_name, url_prefix, is_default, is_published, created_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    vec![(&lid).into(), (&ctx.shop_id).into(), code.clone().into(), disp.clone().into(), pfx.clone().into(), is_def.into(), is_pub.into(), now_ms.into()],
                ));
                out.push(StoreLocaleDto { id: lid, locale_code: code, display_name: disp, url_prefix: pfx, is_default: is_def, is_published: is_pub });
            }
            out
        } else {
            current.supported_locales
        };

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("store.updated", serde_json::json!({ "shop_id": ctx.shop_id, "version": req.expected_version + 1 })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict { message: "Concurrent store update detected".to_string() });
        }

        Ok(StoreDto {
            id: current.id,
            company_id: next_company,
            name: next_name,
            slug: current.slug,
            primary_domain: next_domain,
            timezone: next_tz,
            default_country_code: next_country,
            default_sales_channel_id: next_sc,
            default_region_id: next_reg,
            default_location_id: next_loc,
            subscription: current.subscription,
            store_mode: next_mode,
            operational_status: current.operational_status,
            weight_unit: next_weight,
            unit_system: next_unit,
            closed_from_ms: current.closed_from_ms,
            closed_to_ms: current.closed_to_ms,
            closure_note: current.closure_note,
            next_order_seq: current.next_order_seq,
            order_id_suffix: next_suffix,
            metadata: next_meta,
            supported_currencies: next_currencies,
            supported_locales: next_locales,
            version: req.expected_version + 1,
            created_at_ms: current.created_at_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        })
    }
}
