//! Materializes fast `LineCatalog` storefront sale prices into `CatalogMaterializedDiscountRecord`.

use crate::engine_rules::is_within_schedule;
use crate::models::{
    CalcKind, CatalogMaterializedDiscountRecord, PromoStatus, PromotionAggregate, PromotionLane,
};
use crate::repository_hydrate::D1_IN_CHUNK;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, Paise, RequestContext, ShopId};
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

/// Materializes active `LineCatalog` promotions across variants into flat fast-lookup rows.
pub fn materialize_catalog_discounts_for_variants(
    shop_id: &ShopId,
    sales_channel_id: &str,
    currency_code: &str,
    variants_unit_prices: &[(String, i64)],
    agg: &PromotionAggregate,
    now_ms: i64,
) -> Vec<CatalogMaterializedDiscountRecord> {
    let p = &agg.promotion;
    if p.status != PromoStatus::Active
        || p.lane != PromotionLane::LineCatalog
        || !is_within_schedule(p, now_ms)
    {
        return Vec::new();
    }
    if !p.channel_ids.is_empty()
        && !p
            .channel_ids
            .iter()
            .any(|c| c.eq_ignore_ascii_case(sales_channel_id))
    {
        return Vec::new();
    }
    if !p.currency_codes.is_empty()
        && !p
            .currency_codes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(currency_code))
    {
        return Vec::new();
    }
    let Some(am) = &agg.app_method else {
        return Vec::new();
    };
    if let Some(am_cur) = &am.currency_code
        && !matches!(am.calc_kind, CalcKind::Percentage)
        && !am_cur.eq_ignore_ascii_case(currency_code)
    {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (variant_id, unit_price) in variants_unit_prices {
        if *unit_price <= 0 {
            continue;
        }
        let raw_disc = match am.calc_kind {
            CalcKind::Percentage => Paise(*unit_price)
                .mul_bps_half_up(u32::from(am.rate_bps))
                .map(|v| v.0)
                .unwrap_or(0),
            CalcKind::PercentWithCap => {
                let pct = Paise(*unit_price)
                    .mul_bps_half_up(u32::from(am.rate_bps))
                    .map(|v| v.0)
                    .unwrap_or(0);
                am.max_discount_minor.map_or(pct, |cap| pct.min(cap.max(0)))
            }
            CalcKind::Fixed => am.value_minor.max(0),
            CalcKind::FixedUnitPrice => unit_price.saturating_sub(am.value_minor.max(0)).max(0),
            CalcKind::FlexiRate | CalcKind::PriceSack | CalcKind::TieredSlab => 0,
        };
        let disc = raw_disc.clamp(0, *unit_price);
        if disc == 0 {
            continue;
        }
        let discounted_unit_minor = unit_price.saturating_sub(disc);
        out.push(CatalogMaterializedDiscountRecord {
            id: format!(
                "mat:{}:{sales_channel_id}:{currency_code}:{}:{}",
                shop_id.as_str(),
                variant_id,
                p.id.as_str()
            ),
            shop_id: shop_id.clone(),
            variant_id: variant_id.clone(),
            sales_channel_id: sales_channel_id.to_string(),
            currency_code: currency_code.to_string(),
            promotion_id: p.id.clone(),
            discounted_unit_minor,
            original_unit_minor: *unit_price,
            stack_with_cart_promos: p.stack_with_catalog_promos,
            starts_at_ms: p.starts_at_ms,
            ends_at_ms: p.ends_at_ms,
            is_dirty: false,
            updated_at_ms: now_ms,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub async fn sync_materialized_discounts_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sales_channel_id: &str,
    currency_code: &str,
    variants_unit_prices: &[(String, i64)],
    agg: &PromotionAggregate,
    now_ms: i64,
) -> Result<usize, EngineError> {
    guard_write(ctx, &ctx.shop_id, "promotion", "update")?;
    let rows = materialize_catalog_discounts_for_variants(
        &ctx.shop_id,
        sales_channel_id,
        currency_code,
        variants_unit_prices,
        agg,
        now_ms,
    );
    let stmts: Vec<SqlStmt> = rows
        .iter()
        .map(|r| {
            SqlStmt::new(
                "INSERT INTO catalog_materialized_discounts (id, shop_id, variant_id, sales_channel_id, currency_code, promotion_id, discounted_unit_minor, original_unit_minor, stack_with_cart_promos, starts_at_ms, ends_at_ms, is_dirty, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)
                 ON CONFLICT(shop_id, variant_id, sales_channel_id, currency_code) DO UPDATE SET
                   promotion_id = excluded.promotion_id,
                   discounted_unit_minor = excluded.discounted_unit_minor,
                   original_unit_minor = excluded.original_unit_minor,
                   stack_with_cart_promos = excluded.stack_with_cart_promos,
                   starts_at_ms = excluded.starts_at_ms,
                   ends_at_ms = excluded.ends_at_ms,
                   is_dirty = 0,
                   updated_at_ms = excluded.updated_at_ms",
                vec![
                    r.id.clone().into(),
                    (&ctx.shop_id).into(),
                    r.variant_id.clone().into(),
                    r.sales_channel_id.clone().into(),
                    r.currency_code.clone().into(),
                    (&r.promotion_id).into(),
                    r.discounted_unit_minor.into(),
                    r.original_unit_minor.into(),
                    i64::from(r.stack_with_cart_promos).into(),
                    r.starts_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    r.ends_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                ],
            )
        })
        .collect();
    for chunk in stmts.chunks(D1_IN_CHUNK) {
        store.exec_batch_atomic(chunk.to_vec()).await?;
    }
    commit_with_outbox(
        store,
        sink,
        ctx,
        Vec::new(),
        OutboxMutation::named(
            "promotion.catalog_materialized.synced",
            serde_json::json!({ "shop_id": ctx.shop_id, "count": rows.len() }),
        ),
        now_ms,
    )
    .await?;
    Ok(rows.len())
}
