//! Tax `PricePreference` & `CurrencyPricingRule` CRUD (returning real persisted IDs),
//! context-aware `calculate_prices`, and server-authoritative `resolve_authoritative_variant_price`.

use crate::calculator::{evaluate_price_sets, CalculationResources};
use crate::decoders::{decode_curr_rule_row, decode_price_pref_row};
use crate::inputs::{
    PricingEvaluationContext, UpsertCurrencyPricingRuleInput, UpsertPricePreferenceInput,
};
use crate::models::{
    CalculatedPriceDto, CurrencyPricingRuleDto, PricePreferenceDto,
};
use crate::repository::{opt_i64_sql, opt_text_sql, PricingRepository};
use crate::validators::normalize_rule_attribute;
use storeos_currency::FxExchangeTable;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, CurrencyPricingRuleId, EngineError, PricePreferenceId, PriceSetId,
    RequestContext, VariantId,
};
use storeos_mod_common::{
    commit_with_outbox, dedup_typed_ids, guard_read, guard_write, is_storefront_actor,
    OutboxMutation,
};

pub async fn upsert_price_preference(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertPricePreferenceInput,
    now_ms: i64,
) -> Result<PricePreferenceDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_preference", "update")?;
    let attr = normalize_rule_attribute(&input.attribute)?;
    if !(0..=10_000).contains(&input.default_tax_bps) {
        return Err(EngineError::Validation {
            code: "INVALID_DEFAULT_TAX_BPS",
            message: "default_tax_bps must lie in 0..=10000".to_string(),
        });
    }
    let clean_val = input
        .value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if attr == "currency_code" {
                CurrencyCode::parse(s).map(|c| c.as_str().to_string())
            } else {
                Ok(s.to_string())
            }
        })
        .transpose()?;

    let existing_row = store
        .query_one_opt(
            "SELECT id FROM price_preferences
             WHERE shop_id = ? AND attribute = ? AND COALESCE(value, '') = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![
                (&ctx.shop_id).into(),
                attr.clone().into(),
                clean_val.clone().unwrap_or_default().into(),
            ],
        )
        .await?;

    let stmt = if let Some(ref map) = existing_row {
        let existing_id = storeos_mod_common::row_str(map, "id")?;
        SqlStmt::new(
            "UPDATE price_preferences
             SET is_tax_inclusive = ?, default_tax_bps = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![
                input.is_tax_inclusive.into(),
                input.default_tax_bps.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                existing_id.into(),
            ],
        )
    } else {
        let new_id = PricePreferenceId::new();
        SqlStmt::new(
            "INSERT INTO price_preferences (id, shop_id, attribute, value, is_tax_inclusive, default_tax_bps, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&new_id).into(),
                (&ctx.shop_id).into(),
                attr.clone().into(),
                opt_text_sql(clean_val.as_deref()),
                input.is_tax_inclusive.into(),
                input.default_tax_bps.into(),
                now_ms.into(),
            ],
        )
    };

    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "pricing.price_preference_upserted",
            serde_json::json!({ "attribute": attr, "value": clean_val }),
        ),
        now_ms,
    )
    .await?;

    let persisted = store
        .query_one_opt(
            "SELECT id, shop_id, attribute, value, is_tax_inclusive, default_tax_bps, updated_at_ms
             FROM price_preferences
             WHERE shop_id = ? AND attribute = ? AND COALESCE(value, '') = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![
                (&ctx.shop_id).into(),
                attr.into(),
                clean_val.unwrap_or_default().into(),
            ],
        )
        .await?
        .ok_or_else(|| EngineError::Permanent("Persisted price_preference missing after commit".to_string()))?;
    decode_price_pref_row(&persisted)
}

pub async fn list_price_preferences(
    store: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<PricePreferenceDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "price_preference", "read")?;
    PricingRepository::fetch_price_preferences(store, &ctx.shop_id).await
}

pub async fn soft_delete_price_preference(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    id: &PricePreferenceId,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "price_preference", "delete")?;
    let stmt = SqlStmt::new(
        "UPDATE price_preferences SET deleted_at_ms = ?, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
        vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "pricing.price_preference_deleted",
            serde_json::json!({ "id": id }),
        ),
        now_ms,
    )
    .await
    .map(|_| ())
}

pub async fn upsert_currency_pricing_rule(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertCurrencyPricingRuleInput,
    now_ms: i64,
) -> Result<CurrencyPricingRuleDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "currency_pricing_rule", "update")?;
    if !(-1_000..=10_000).contains(&input.fx_margin_bps) {
        return Err(EngineError::Validation {
            code: "INVALID_FX_MARGIN_BPS",
            message: "fx_margin_bps must lie in -1000..=10000".to_string(),
        });
    }
    let scale = i64::from(input.currency_code.minor_unit_scale());
    let max_charm = if scale == 1 { 100 } else { scale };
    if let Some(charm) = input.charm_ending_minor
        && (charm < 0 || charm >= max_charm)
    {
        return Err(EngineError::Validation {
            code: "INVALID_CHARM_ENDING",
            message: format!("charm_ending_minor must satisfy 0 <= charm < {max_charm}"),
        });
    }

    let existing = store
        .query_one_opt(
            "SELECT id FROM currency_pricing_rules WHERE shop_id = ? AND currency_code = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), input.currency_code.as_str().into()],
        )
        .await?;

    let stmt = if let Some(ref map) = existing {
        let id_str = storeos_mod_common::row_str(map, "id")?;
        SqlStmt::new(
            "UPDATE currency_pricing_rules
             SET charm_ending_minor = ?, fx_margin_bps = ?, is_enabled = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![
                opt_i64_sql(input.charm_ending_minor),
                input.fx_margin_bps.into(),
                input.is_enabled.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                id_str.into(),
            ],
        )
    } else {
        let new_id = CurrencyPricingRuleId::new();
        SqlStmt::new(
            "INSERT INTO currency_pricing_rules (id, shop_id, currency_code, charm_ending_minor, fx_margin_bps, is_enabled, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&new_id).into(),
                (&ctx.shop_id).into(),
                input.currency_code.as_str().into(),
                opt_i64_sql(input.charm_ending_minor),
                input.fx_margin_bps.into(),
                input.is_enabled.into(),
                now_ms.into(),
            ],
        )
    };

    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "pricing.currency_rule_upserted",
            serde_json::json!({ "currency_code": input.currency_code }),
        ),
        now_ms,
    )
    .await?;

    let persisted = store
        .query_one_opt(
            "SELECT id, shop_id, currency_code, charm_ending_minor, fx_margin_bps, is_enabled, updated_at_ms
             FROM currency_pricing_rules WHERE shop_id = ? AND currency_code = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), input.currency_code.as_str().into()],
        )
        .await?
        .ok_or_else(|| EngineError::Permanent("Persisted currency_pricing_rule missing after commit".to_string()))?;
    decode_curr_rule_row(&persisted)
}

pub async fn list_currency_pricing_rules(
    store: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<CurrencyPricingRuleDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "currency_pricing_rule", "read")?;
    PricingRepository::fetch_currency_pricing_rules(store, &ctx.shop_id).await
}

pub async fn calculate_prices(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    price_set_ids: Vec<PriceSetId>,
    eval_ctx: &PricingEvaluationContext,
    fx_table: Option<&FxExchangeTable>,
    quote_secret: Option<&[u8]>,
    now_ms: i64,
) -> Result<Vec<CalculatedPriceDto>, EngineError> {
    let perm_res = if is_storefront_actor(&ctx.actor) {
        "store_storefront"
    } else {
        "price_set"
    };
    guard_read(ctx, &ctx.shop_id, perm_res, "read")?;

    let unique = dedup_typed_ids(&price_set_ids);
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let sets = PricingRepository::fetch_price_sets_by_ids(store, &ctx.shop_id, &unique).await?;
    let hydrated = PricingRepository::hydrate_price_sets(store, &ctx.shop_id, sets, false).await?;
    let lists = PricingRepository::fetch_price_lists(store, &ctx.shop_id, true).await?;
    let prefs = PricingRepository::fetch_price_preferences(store, &ctx.shop_id).await?;
    let curr_rules = PricingRepository::fetch_currency_pricing_rules(store, &ctx.shop_id).await?;
    let omnibus = PricingRepository::fetch_prior_30d_lowest_map(
        store,
        &ctx.shop_id,
        &unique,
        eval_ctx.currency_code,
        now_ms,
    )
    .await?;

    let res = CalculationResources {
        shop_id: &ctx.shop_id,
        actor: &ctx.actor,
        price_lists: &lists,
        preferences: &prefs,
        currency_rules: &curr_rules,
        omnibus_min_map: &omnibus,
        fx_table,
        quote_secret,
        now_ms,
    };
    evaluate_price_sets(&hydrated, eval_ctx, &res)
}

/// Fail-closed server-authoritative checkout price resolver for a single `VariantId`:
/// never trusts client amounts; optionally rejects tampered client claims with `PRICE_TAMPERING_DETECTED`.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_authoritative_variant_price(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    variant_id: &VariantId,
    eval_ctx: &PricingEvaluationContext,
    fx_table: Option<&FxExchangeTable>,
    quote_secret: Option<&[u8]>,
    client_claimed_unit_minor: Option<i64>,
    now_ms: i64,
) -> Result<CalculatedPriceDto, EngineError> {
    let perm_res = if is_storefront_actor(&ctx.actor) {
        "store_storefront"
    } else {
        "price_set"
    };
    guard_read(ctx, &ctx.shop_id, perm_res, "read")?;

    let set = PricingRepository::find_price_set_by_variant(store, &ctx.shop_id, variant_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "price_set_for_variant".to_string(),
            id: variant_id.to_string(),
        })?;
    let mut calcs = calculate_prices(
        store,
        ctx,
        vec![set.id],
        eval_ctx,
        fx_table,
        quote_secret,
        now_ms,
    )
    .await?;
    let calculated = calcs.pop().ok_or_else(|| EngineError::NotFound {
        entity: "calculated_price".to_string(),
        id: format!("{variant_id}:{}", eval_ctx.currency_code),
    })?;

    if let Some(claimed) = client_claimed_unit_minor
        && claimed != calculated.calculated_unit_minor
    {
        return Err(EngineError::Validation {
            code: "PRICE_TAMPERING_DETECTED",
            message: format!(
                "Client unit price claim ({claimed}) mismatches authoritative server price ({})",
                calculated.calculated_unit_minor
            ),
        });
    }
    Ok(calculated)
}
