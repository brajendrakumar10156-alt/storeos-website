//! Returning-shopper health sweep and formal B2B quote export (`storeos-cart`).

use crate::engine_context_hash::compute_cart_context_hash;
use crate::engine_splits::find_orphan_shipping_methods;
use crate::errors::CartModuleError;
use crate::inputs::SweepHealthCatalogState;
use crate::models::CartLineItemDto;
use crate::models_ops::{
    B2bQuoteExportDto, B2bQuoteLineSnapshot, CartSweepReport, CartSweepWarning,
    CartSweepWarningKind,
};
use crate::repository::CartRepository;
use crate::service_crud::guard_cart_write;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, DEFAULT_COMPLETION_FENCE_MS,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CartId, EngineError, RequestContext};
use storeos_mod_common::{guard_read, is_storefront_actor, require_non_empty, OutboxMutation};

pub struct CartSweepQuoteService;

impl CartSweepQuoteService {
    pub async fn sweep_cart_health(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        catalog: &SweepHealthCatalogState,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<CartSweepReport, EngineError> {
        guard_cart_write(ctx)?;
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "sweep_cart_health")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let mut warnings = Vec::new();
        let mut surviving: Vec<CartLineItemDto> = Vec::new();
        let mut mut_stmts: Vec<SqlStmt> = Vec::new();

        for item in &existing.items {
            if let Some(ref vid) = item.variant_id {
                let is_buyable = catalog.buyable_variant_ids.contains(vid);
                let avail = catalog.available_qty_by_variant.get(vid).copied().unwrap_or(0);
                if !is_buyable || avail <= 0 {
                    warnings.push(CartSweepWarning {
                        kind: CartSweepWarningKind::RemovedUnbuyableItem,
                        reference_id: item.id.to_string(),
                        message: format!("Removed unavailable item '{}'", item.title),
                    });
                    mut_stmts.push(SqlStmt::new(
                        "UPDATE cart_line_items SET deleted_at_ms = ?, updated_at_ms = ?
                         WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                        vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), cart_id.into(), (&item.id).into()],
                    ));
                    continue;
                }
                if item.quantity > avail {
                    warnings.push(CartSweepWarning {
                        kind: CartSweepWarningKind::CappedItemQuantity,
                        reference_id: item.id.to_string(),
                        message: format!(
                            "Reduced quantity for '{}' from {} to available {}",
                            item.title, item.quantity, avail
                        ),
                    });
                    let mut capped = item.clone();
                    capped.quantity = avail;
                    surviving.push(capped);
                    mut_stmts.push(SqlStmt::new(
                        "UPDATE cart_line_items SET quantity = ?, version = version + 1, updated_at_ms = ?
                         WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                        vec![avail.into(), now_ms.into(), (&ctx.shop_id).into(), cart_id.into(), (&item.id).into()],
                    ));
                    continue;
                }
            }
            surviving.push(item.clone());
        }

        let mut kept_codes = Vec::new();
        let mut dropped_coupon = false;
        for code in &existing.cart.applied_promo_codes {
            if catalog.active_promo_codes.contains(code) {
                kept_codes.push(code.clone());
            } else {
                dropped_coupon = true;
                warnings.push(CartSweepWarning {
                    kind: CartSweepWarningKind::RemovedInvalidCoupon,
                    reference_id: code.clone(),
                    message: format!("Removed expired or ineligible coupon '{code}'"),
                });
            }
        }

        for sm in &existing.shipping_methods {
            if let Some(ref cp) = sm.collection_point_id
                && !catalog.valid_collection_point_ids.is_empty()
                && !catalog.valid_collection_point_ids.contains(cp)
            {
                warnings.push(CartSweepWarning {
                    kind: CartSweepWarningKind::ClearedInvalidCollectionPoint,
                    reference_id: sm.id.to_string(),
                    message: format!("Cleared unavailable Click & Collect pickup point on '{}'", sm.name),
                });
                mut_stmts.push(SqlStmt::new(
                    "UPDATE cart_shipping_methods SET deleted_at_ms = ?, updated_at_ms = ?
                     WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), cart_id.into(), (&sm.id).into()],
                ));
            }
        }

        for orphan_id in find_orphan_shipping_methods(
            &surviving,
            &existing.shipping_methods,
            &catalog.shipping_option_seller_map,
        ) {
            warnings.push(CartSweepWarning {
                kind: CartSweepWarningKind::RemovedOrphanShippingMethod,
                reference_id: orphan_id.clone(),
                message: "Removed shipping method for seller with no remaining shippable items".to_string(),
            });
            mut_stmts.push(SqlStmt::new(
                "UPDATE cart_shipping_methods SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), cart_id.into(), orphan_id.into()],
            ));
        }

        if mut_stmts.is_empty() && !dropped_coupon {
            return Ok(CartSweepReport {
                cart_id: cart_id.clone(),
                mutated: false,
                warnings,
            });
        }

        let op_id = CartRepository::new_op_id();
        let promos_json = serde_json::to_string(&kept_codes)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let mut stmts = vec![SqlStmt::new(
            "UPDATE carts SET applied_promo_codes_json = ?, last_op_id = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![
                promos_json.into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                catalog.expected_cart_version.into(),
            ],
        )];
        stmts.extend(mut_stmts);
        stmts.push(CartRepository::build_occ_abort_guard(&ctx.shop_id, cart_id, &op_id));

        let mutation = OutboxMutation::from_event(DomainEvent::CartUpdated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            customer_id: existing.cart.customer_id.clone(),
            version: existing.cart.version + 1,
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, cart_id, now_ms).await?;

        let refreshed = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, cart_id, &compute_cart_context_hash(&refreshed)).await?;

        Ok(CartSweepReport {
            cart_id: cart_id.clone(),
            mutated: true,
            warnings,
        })
    }

    pub async fn export_b2b_quote_snapshot(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        quote_reference: &str,
        valid_until_ms: i64,
        guest_session_token: Option<&str>,
    ) -> Result<B2bQuoteExportDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_cart", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "cart", "read")?;
        }
        let qref = require_non_empty(quote_reference, "INVALID_QUOTE_REF", "Quote reference", 64)?;
        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &hydrated.cart, guest_session_token, "export_b2b_quote")?;
        if hydrated.items.is_empty() {
            return Err(CartModuleError::Validation {
                code: "EMPTY_CART",
                message: "Cannot generate quote from empty cart".to_string(),
            }
            .into());
        }
        let hash = compute_cart_context_hash(&hydrated);
        let lines = hydrated
            .items
            .iter()
            .map(|li| B2bQuoteLineSnapshot {
                line_item_id: li.id.clone(),
                variant_id: li.variant_id.clone(),
                sku: li.variant_sku.clone(),
                title: li.title.clone(),
                hsn_code: li.hsn_code.clone(),
                quantity: li.quantity,
                unit_price_minor: li.unit_price_minor,
                subtotal_minor: li.totals.subtotal_minor,
                tax_total_minor: li.totals.tax_total_minor,
                total_minor: li.totals.total_minor,
            })
            .collect();

        Ok(B2bQuoteExportDto {
            quote_reference: qref,
            shop_id: hydrated.cart.shop_id,
            cart_id: hydrated.cart.id,
            customer_id: hydrated.cart.customer_id,
            company_id: hydrated.cart.company_id,
            po_number: hydrated.cart.po_number,
            tax_identifier_kind: hydrated.cart.tax_identifier_kind,
            tax_identifier_value: hydrated.cart.tax_identifier_value,
            currency_code: hydrated.cart.currency_code,
            lines,
            totals: hydrated.totals,
            credit_lines: hydrated.credit_lines,
            context_hash_sha256: hash,
            valid_until_ms,
        })
    }
}
