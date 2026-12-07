//! Multi-jurisdiction TaxRegion hierarchy CRUD + facade delegating TaxProvider, TaxRate & Rule ops (`storeos-tax`).

use crate::decoders::{opt_i64_sql, opt_text_sql};
use crate::models::{TaxProviderDto, TaxRateDto, TaxRateRuleDto, TaxRegionDto};
use crate::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput, ProviderConfigInput,
    UpdateTaxRateInput, UpdateTaxRegionInput,
};
use crate::region_rate_ops::{
    create_rules_impl, create_tax_rate_impl, delete_rules_impl, delete_tax_rate_impl,
    serialize_clean_meta, set_rules_impl, update_tax_rate_impl, upsert_provider_config_impl,
};
use crate::repository::TaxRepository;
use crate::validators::{
    normalize_opt_province, validate_country_iso2, validate_provider_slug, validate_rate_ppm,
};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, RequestContext, SecretString, TaxRateId, TaxRateRuleId, TaxRegionId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, guard_write, normalize_limit_offset,
    OutboxMutation,
};

const D1_UPDATE_CHUNK: usize = 80;

pub struct TaxRegionRateService;

impl TaxRegionRateService {
    pub async fn upsert_tax_provider_config(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_key: &SecretString,
        input: ProviderConfigInput,
        now_ms: i64,
    ) -> Result<TaxProviderDto, EngineError> {
        upsert_provider_config_impl(store, sink, ctx, master_key, input, now_ms).await
    }

    pub async fn list_tax_providers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<TaxProviderDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "tax_provider", "read")?;
        TaxRepository::list_providers(store, &ctx.shop_id).await
    }

    pub async fn create_tax_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateTaxRegionInput,
        now_ms: i64,
    ) -> Result<TaxRegionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "tax_region", "create")?;
        let country_code = validate_country_iso2(&input.country_code)?;
        let province_code = normalize_opt_province(&country_code, input.province_code.as_deref(), true)?;
        let postal_pattern = input
            .postal_pattern
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_uppercase);
        validate_postal_bounds(input.postal_range_start, input.postal_range_end)?;
        validate_rate_ppm(input.default_tax_rate_ppm)?;
        let meta_json = serialize_clean_meta(&input.metadata)?;

        let provider_id = match input.provider_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(pid) => Some(validate_provider_slug(pid)?),
            None => None,
        };

        if let Some(ref pid) = input.parent_id {
            if provider_id.is_some() {
                return Err(EngineError::Validation {
                    code: "CHILD_REGION_PROVIDER_FORBIDDEN",
                    message: "Child tax regions inherit provider_id from top-level parent".to_string(),
                });
            }
            if province_code.is_none() && postal_pattern.is_none() && input.postal_range_start.is_none() {
                return Err(EngineError::Validation {
                    code: "CHILD_REGION_MISSING_SUBDIVISION",
                    message: "Child tax region must specify province or postal criteria".to_string(),
                });
            }
            let parent = TaxRepository::find_region_by_id(store, &ctx.shop_id, pid, false)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "TaxRegion".to_string(),
                    id: pid.to_string(),
                })?;
            if parent.country_code != country_code {
                return Err(EngineError::Validation {
                    code: "PARENT_COUNTRY_MISMATCH",
                    message: "Child tax region country_code must match parent".to_string(),
                });
            }
        }

        let id = TaxRegionId::new();
        let actor_label = actor_label_for_audit(&ctx.actor);
        let stmt = SqlStmt::new(
            "INSERT INTO tax_regions (
                id, shop_id, country_code, province_code, postal_pattern, postal_range_start,
                postal_range_end, parent_id, provider_id, default_combinable, default_tax_rate_ppm,
                metadata_json, created_by, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&id).into(), (&ctx.shop_id).into(), country_code.clone().into(),
                opt_text_sql(province_code.as_deref()), opt_text_sql(postal_pattern.as_deref()),
                opt_i64_sql(input.postal_range_start), opt_i64_sql(input.postal_range_end),
                input.parent_id.as_ref().map_or(SqlValue::Null, Into::into),
                opt_text_sql(provider_id.as_deref()), i64::from(input.default_combinable).into(),
                input.default_tax_rate_ppm.into(), meta_json.into(), actor_label.clone().into(),
                now_ms.into(), now_ms.into(),
            ],
        );

        let mutation = OutboxMutation::named(
            "tax.region.created",
            json!({ "shop_id": ctx.shop_id, "id": id, "country_code": country_code }),
        );
        commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

        Ok(TaxRegionDto {
            id, shop_id: ctx.shop_id.clone(), country_code, province_code, postal_pattern,
            postal_range_start: input.postal_range_start, postal_range_end: input.postal_range_end,
            parent_id: input.parent_id, provider_id, default_combinable: input.default_combinable,
            default_tax_rate_ppm: input.default_tax_rate_ppm, metadata: input.metadata,
            created_by: Some(actor_label), version: 1, created_at_ms: now_ms,
            updated_at_ms: now_ms, deleted_at_ms: None,
        })
    }

    pub async fn update_tax_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        region_id: &TaxRegionId,
        input: UpdateTaxRegionInput,
        now_ms: i64,
    ) -> Result<TaxRegionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "tax_region", "update")?;
        let mut reg = TaxRepository::find_region_by_id(store, &ctx.shop_id, region_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "TaxRegion".to_string(),
                id: region_id.to_string(),
            })?;
        if reg.version != input.expected_version {
            return Err(EngineError::Conflict {
                message: "TaxRegion version mismatch".to_string(),
            });
        }
        if let Some(prov_patch) = input.provider_id {
            if reg.parent_id.is_some() && prov_patch.is_some() {
                return Err(EngineError::Validation {
                    code: "CHILD_REGION_PROVIDER_FORBIDDEN",
                    message: "Child tax regions cannot define provider_id".to_string(),
                });
            }
            reg.provider_id = match prov_patch {
                Some(raw) => Some(validate_provider_slug(&raw)?),
                None => None,
            };
        }
        if let Some(comb) = input.default_combinable { reg.default_combinable = comb; }
        if let Some(ppm) = input.default_tax_rate_ppm { reg.default_tax_rate_ppm = validate_rate_ppm(ppm)?; }
        if let Some(meta) = input.metadata { reg.metadata = meta; }
        let meta_json = serialize_clean_meta(&reg.metadata)?;
        reg.version += 1;
        reg.updated_at_ms = now_ms;

        let stmt = SqlStmt::new(
            "UPDATE tax_regions
             SET provider_id = ?, default_combinable = ?, default_tax_rate_ppm = ?, metadata_json = ?,
                 version = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                opt_text_sql(reg.provider_id.as_deref()), i64::from(reg.default_combinable).into(),
                reg.default_tax_rate_ppm.into(), meta_json.into(), reg.version.into(),
                now_ms.into(), (&ctx.shop_id).into(), region_id.into(), input.expected_version.into(),
            ],
        );
        let mutation = OutboxMutation::named(
            "tax.region.updated",
            json!({ "shop_id": ctx.shop_id, "id": region_id, "version": reg.version }),
        );
        let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
        if res.first().is_some_and(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict { message: "TaxRegion modified concurrently".to_string() });
        }
        Ok(reg)
    }

    pub async fn delete_tax_region(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        region_id: &TaxRegionId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "tax_region", "delete")?;
        if TaxRepository::find_region_by_id(store, &ctx.shop_id, region_id, false).await?.is_none() {
            return Err(EngineError::NotFound { entity: "TaxRegion".to_string(), id: region_id.to_string() });
        }

        let mut all_regions: Vec<TaxRegionId> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<TaxRegionId> = VecDeque::new();
        queue.push_back(region_id.clone());
        seen.insert(region_id.to_string());

        while let Some(cur) = queue.pop_front() {
            all_regions.push(cur.clone());
            for child in TaxRepository::list_child_region_ids(store, &ctx.shop_id, &cur).await? {
                if seen.insert(child.to_string()) {
                    queue.push_back(child);
                }
            }
        }

        let rates = TaxRepository::find_rates_by_region_ids(store, &ctx.shop_id, &all_regions).await?;
        let rate_ids: Vec<TaxRateId> = rates.into_iter().map(|r| r.id).collect();
        let mut stmts = Vec::new();

        for chunk in rate_ids.chunks(D1_UPDATE_CHUNK) {
            stmts.push(chunked_soft_delete(
                "UPDATE tax_rate_rules SET deleted_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND tax_rate_id IN",
                now_ms, &ctx.shop_id, chunk.iter().map(Into::into).collect(), false,
            ));
        }
        for chunk in all_regions.chunks(D1_UPDATE_CHUNK) {
            stmts.push(chunked_soft_delete(
                "UPDATE tax_rates SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND tax_region_id IN",
                now_ms, &ctx.shop_id, chunk.iter().map(Into::into).collect(), true,
            ));
            stmts.push(chunked_soft_delete(
                "UPDATE tax_regions SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND id IN",
                now_ms, &ctx.shop_id, chunk.iter().map(Into::into).collect(), true,
            ));
        }

        let mutation = OutboxMutation::named(
            "tax.region.deleted",
            json!({ "shop_id": ctx.shop_id, "id": region_id, "cascade_count": all_regions.len() }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(())
    }

    pub async fn list_tax_regions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: Option<u32>,
    ) -> Result<Vec<TaxRegionDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "tax_region", "read")?;
        let (_page, lim, off) = normalize_limit_offset(limit, u64::from(offset.unwrap_or(0)), 50)?;
        TaxRepository::list_all_regions(store, &ctx.shop_id, lim, off).await
    }

    pub async fn create_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: CreateTaxRateInput, now_ms: i64,
    ) -> Result<TaxRateDto, EngineError> {
        create_tax_rate_impl(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, input: UpdateTaxRateInput, now_ms: i64,
    ) -> Result<TaxRateDto, EngineError> {
        update_tax_rate_impl(store, sink, ctx, rate_id, input, now_ms).await
    }

    pub async fn delete_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, now_ms: i64,
    ) -> Result<(), EngineError> {
        delete_tax_rate_impl(store, sink, ctx, rate_id, now_ms).await
    }

    pub async fn create_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, inputs: Vec<CreateTaxRateRuleInput>, now_ms: i64,
    ) -> Result<Vec<TaxRateRuleDto>, EngineError> {
        create_rules_impl(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn delete_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rule_ids: &[TaxRateRuleId], now_ms: i64,
    ) -> Result<(), EngineError> {
        delete_rules_impl(store, sink, ctx, rule_ids, now_ms).await
    }

    pub async fn set_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, inputs: Vec<CreateTaxRateRuleInput>, now_ms: i64,
    ) -> Result<Vec<TaxRateRuleDto>, EngineError> {
        set_rules_impl(store, sink, ctx, rate_id, inputs, now_ms).await
    }
}

fn validate_postal_bounds(start: Option<i64>, end: Option<i64>) -> Result<(), EngineError> {
    match (start, end) {
        (None, None) => Ok(()),
        (Some(s), Some(e)) if s <= e => Ok(()),
        _ => Err(EngineError::Validation {
            code: "INVALID_POSTAL_RANGE",
            message: "postal_range_start and postal_range_end must both be set with start <= end".to_string(),
        }),
    }
}

fn chunked_soft_delete(
    prefix_sql: &str,
    now_ms: i64,
    shop_id: &storeos_kernel::types::ShopId,
    ids: Vec<SqlValue>,
    include_updated_at: bool,
) -> SqlStmt {
    let ph = vec!["?"; ids.len()].join(",");
    let mut params = Vec::with_capacity(3 + ids.len());
    params.push(now_ms.into());
    if include_updated_at {
        params.push(now_ms.into());
    }
    params.push(shop_id.into());
    params.extend(ids);
    SqlStmt::new(format!("{prefix_sql} ({ph})"), params)
}
