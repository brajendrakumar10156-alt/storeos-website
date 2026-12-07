//! Adjustment & tax-line synchronization service (`storeos-cart`).

use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::engine_context_hash::compute_cart_context_hash;
use crate::errors::CartModuleError;
use crate::inputs::{ReplaceAdjustmentInput, ReplaceTaxLineInput};
use crate::models::HydratedCartDto;
use crate::repository::CartRepository;
use crate::validators::validate_non_negative_minor;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CartId, CartLineAdjustmentId, CartLineTaxLineId, CartShippingAdjustmentId,
    CartShippingTaxLineId, EngineError, RequestContext,
};
use storeos_mod_common::{
    clean_metadata_map, guard_write, is_storefront_actor, OutboxMutation,
};

pub struct CartAdjustmentSyncService;

impl CartAdjustmentSyncService {
    #[allow(clippy::too_many_arguments)]
    pub async fn sync_adjustments_and_tax_lines(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        line_adjustments: Vec<ReplaceAdjustmentInput>,
        shipping_adjustments: Vec<ReplaceAdjustmentInput>,
        line_tax_lines: Vec<ReplaceTaxLineInput>,
        shipping_tax_lines: Vec<ReplaceTaxLineInput>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_cart", "write")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "cart_line_item", "write")?;
        }
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        existing.cart.status.ensure_mutable()?;
        let op_id = CartRepository::new_op_id();
        let [touch, guard] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            cart_id,
            expected_version,
            &op_id,
            now_ms,
        );
        let mut stmts = vec![
            touch,
            SqlStmt::new(
                "DELETE FROM cart_line_item_adjustments WHERE shop_id = ? AND cart_id = ?",
                vec![(&ctx.shop_id).into(), cart_id.into()],
            ),
            SqlStmt::new(
                "DELETE FROM cart_shipping_method_adjustments WHERE shop_id = ? AND cart_id = ?",
                vec![(&ctx.shop_id).into(), cart_id.into()],
            ),
            SqlStmt::new(
                "DELETE FROM cart_line_item_tax_lines WHERE shop_id = ? AND cart_id = ?",
                vec![(&ctx.shop_id).into(), cart_id.into()],
            ),
            SqlStmt::new(
                "DELETE FROM cart_shipping_method_tax_lines WHERE shop_id = ? AND cart_id = ?",
                vec![(&ctx.shop_id).into(), cart_id.into()],
            ),
        ];

        for adj in line_adjustments {
            let aid = CartLineAdjustmentId::new();
            let amt = validate_non_negative_minor(adj.amount_minor, "INVALID_ADJ_AMOUNT")?;
            let (_, meta) = clean_metadata_map(Some(adj.metadata))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO cart_line_item_adjustments (id, shop_id, cart_id, item_id, seller_id, promotion_id, code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&aid).into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    adj.target_id.into(),
                    opt_str_sql(adj.seller_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(adj.promotion_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(adj.code.as_deref()),
                    opt_str_sql(adj.description.as_deref()),
                    amt.into(),
                    SqlValue::Bool(adj.is_tax_inclusive),
                    opt_str_sql(adj.provider_id.as_deref()),
                    meta.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        for adj in shipping_adjustments {
            let aid = CartShippingAdjustmentId::new();
            let amt = validate_non_negative_minor(adj.amount_minor, "INVALID_ADJ_AMOUNT")?;
            let (_, meta) = clean_metadata_map(Some(adj.metadata))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO cart_shipping_method_adjustments (id, shop_id, cart_id, shipping_method_id, seller_id, promotion_id, code, description, amount_minor, is_tax_inclusive, provider_id, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&aid).into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    adj.target_id.into(),
                    opt_str_sql(adj.seller_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(adj.promotion_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(adj.code.as_deref()),
                    opt_str_sql(adj.description.as_deref()),
                    amt.into(),
                    SqlValue::Bool(adj.is_tax_inclusive),
                    opt_str_sql(adj.provider_id.as_deref()),
                    meta.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        for tl in line_tax_lines {
            let tid = CartLineTaxLineId::new();
            let (_, data) = clean_metadata_map(Some(tl.data))?;
            let (_, meta) = clean_metadata_map(Some(tl.metadata))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO cart_line_item_tax_lines (id, shop_id, cart_id, item_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, data_json, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&tid).into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    tl.target_id.into(),
                    opt_str_sql(tl.tax_rate_id.as_ref().map(|v| v.as_str())),
                    tl.code.into(),
                    opt_str_sql(tl.description.as_deref()),
                    tl.rate_ppm.into(),
                    opt_i64_sql(tl.amount_minor),
                    tl.tax_component.to_string().into(),
                    opt_str_sql(tl.provider_id.as_deref()),
                    data.into(),
                    meta.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        for tl in shipping_tax_lines {
            let tid = CartShippingTaxLineId::new();
            let (_, data) = clean_metadata_map(Some(tl.data))?;
            let (_, meta) = clean_metadata_map(Some(tl.metadata))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO cart_shipping_method_tax_lines (id, shop_id, cart_id, shipping_method_id, tax_rate_id, code, description, rate_ppm, amount_minor, tax_component, provider_id, data_json, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&tid).into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    tl.target_id.into(),
                    opt_str_sql(tl.tax_rate_id.as_ref().map(|v| v.as_str())),
                    tl.code.into(),
                    opt_str_sql(tl.description.as_deref()),
                    tl.rate_ppm.into(),
                    opt_i64_sql(tl.amount_minor),
                    tl.tax_component.to_string().into(),
                    opt_str_sql(tl.provider_id.as_deref()),
                    data.into(),
                    meta.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        stmts.push(guard);
        let mutation = OutboxMutation::from_event(DomainEvent::CartUpdated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            customer_id: existing.cart.customer_id.clone(),
            version: existing.cart.version + 1,
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, cart_id, now_ms).await?;

        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, cart_id, &compute_cart_context_hash(&hydrated)).await?;
        Ok(hydrated)
    }
}
