//! StoreOS `/c/{token}` 1-click reorder links filtered strictly to buyable product items (`storeos-cart`).

use crate::errors::CartModuleError;
use crate::inputs::{AddCartLineInput, CreateCartInput, IssueReorderLinkInput};
use crate::models::{CartLineKind, HydratedCartDto};
use crate::models_ops::{ReorderCartLinkDto, ReorderSnapshotItem};
use crate::repository_ops::CartOpsRepository;
use crate::service_crud::CartCrudService;
use crate::validators::{
    shop_salted_sha256, validate_raw_token, DEFAULT_CART_TTL_MS, MAX_CART_TTL_MS,
};
use serde_json::Map;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, ReorderLinkId, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_write, is_storefront_actor, OutboxMutation};

pub struct CartReorderService;

impl CartReorderService {
    pub async fn issue_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: IssueReorderLinkInput,
        now_ms: i64,
    ) -> Result<ReorderCartLinkDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            let auth_cust = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
                resource: "reorder_link".to_string(),
                operation: "guest_cannot_issue_reorder".to_string(),
            })?;
            if input.customer_id.as_ref() != Some(auth_cust) {
                return Err(EngineError::Forbidden {
                    resource: "reorder_link".to_string(),
                    operation: "cross_customer_reorder_issue".to_string(),
                });
            }
        } else {
            guard_write(ctx, &ctx.shop_id, "reorder_link", "write")?;
        }

        let token = validate_raw_token(&input.plain_token, "INVALID_REORDER_TOKEN", "Reorder token")?;
        let product_items: Vec<ReorderSnapshotItem> = input
            .raw_lines
            .into_iter()
            .filter(|l| l.line_kind == CartLineKind::Product && l.quantity > 0)
            .map(|l| ReorderSnapshotItem {
                product_id: l.product_id,
                variant_id: l.variant_id,
                seller_id: l.seller_id,
                sku: l.sku,
                title: l.title,
                quantity: l.quantity,
                unit_price_minor: l.unit_price_minor,
                line_checksum_sha256: l.line_checksum_sha256,
            })
            .collect();
        if product_items.is_empty() {
            return Err(CartModuleError::Validation {
                code: "NO_REORDERABLE_ITEMS",
                message: "Order contains no reorderable product lines".to_string(),
            }
            .into());
        }

        let ttl = if input.ttl_ms > 0 { input.ttl_ms } else { DEFAULT_CART_TTL_MS };
        if ttl > MAX_CART_TTL_MS {
            return Err(CartModuleError::Validation {
                code: "INVALID_REORDER_TTL",
                message: "Reorder link TTL cannot exceed 90 days".to_string(),
            }
            .into());
        }
        let max_uses = input.max_uses.max(1);
        let expires = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        let tok_hash = shop_salted_sha256(&ctx.shop_id, "reorder-link", &token);
        let items_json = serde_json::to_string(&product_items)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let lid = ReorderLinkId::new();

        let stmt = CartOpsRepository::build_reorder_link_insert(
            &lid,
            &ctx.shop_id,
            &tok_hash,
            &input.source_order_id,
            input.customer_id.as_ref(),
            &items_json,
            max_uses,
            expires,
            now_ms,
        );
        let mutation = OutboxMutation::named(
            "cart.reorder_link_issued",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "reorder_link_id": lid,
                "source_order_id": input.source_order_id,
            }),
        );
        let _ = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

        Ok(ReorderCartLinkDto {
            id: lid,
            shop_id: ctx.shop_id.clone(),
            source_order_id: input.source_order_id,
            customer_id: input.customer_id,
            relative_path: format!("/c/{token}"),
            items: product_items,
            max_uses,
            used_count: 0,
            expires_at_ms: expires,
            created_at_ms: now_ms,
        })
    }

    pub async fn redeem_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        plain_token: &str,
        new_session_token: &str,
        currency_code: CurrencyCode,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        let clean_tok = validate_raw_token(plain_token, "INVALID_REORDER_TOKEN", "Reorder token")?;
        let tok_hash = shop_salted_sha256(&ctx.shop_id, "reorder-link", &clean_tok);
        let link = CartOpsRepository::find_reorder_link_by_hash(store, &ctx.shop_id, &tok_hash, None)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "reorder_link",
                id: "redacted".to_string(),
            })?;
        if now_ms > link.expires_at_ms {
            return Err(CartModuleError::Validation {
                code: "REORDER_LINK_EXPIRED",
                message: "Reorder link has expired".to_string(),
            }
            .into());
        }
        let upd = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE cart_reorder_links SET used_count = used_count + 1
                 WHERE shop_id = ? AND id = ? AND used_count < max_uses AND expires_at_ms > ?",
                vec![(&ctx.shop_id).into(), (&link.id).into(), now_ms.into()],
            )])
            .await?;
        if upd.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(CartModuleError::Conflict {
                message: "Reorder link usage limit reached or expired".to_string(),
            }
            .into());
        }

        let items: Vec<AddCartLineInput> = link
            .items
            .into_iter()
            .map(|it| AddCartLineInput {
                variant_id: it.variant_id,
                product_id: it.product_id,
                seller_id: it.seller_id,
                shipping_profile_id: None,
                parent_line_item_id: None,
                line_kind: CartLineKind::Product,
                title: it.title,
                subtitle: None,
                thumbnail: None,
                product_title: None,
                product_handle: None,
                product_type: None,
                product_collection: None,
                variant_sku: it.sku,
                variant_barcode: None,
                variant_title: None,
                variant_option_values: Map::new(),
                hsn_code: None,
                quantity: it.quantity,
                min_purchase: 1,
                max_purchase: None,
                purchase_steps: 1,
                db_unit_price_minor: it.unit_price_minor,
                client_submitted_unit_price_minor: None,
                compare_at_unit_price_minor: None,
                unit_mrp_minor: None,
                requires_shipping: true,
                is_discountable: true,
                is_giftcard: false,
                is_tax_inclusive: false,
                is_custom_price: false,
                is_custom_or_preorder: false,
                on_sale_excluded_from_promo: false,
                line_checksum_seed: Some(it.line_checksum_sha256),
                metadata: Map::new(),
            })
            .collect();

        let actor_sales_channel = match &ctx.actor {
            storeos_kernel::types::Actor::PublishableStorefront {
                sales_channel_id, ..
            } => sales_channel_id.clone(),
            _ => None,
        };
        let owner_cust = match &ctx.actor {
            storeos_kernel::types::Actor::PublishableStorefront { customer_id, .. } => {
                customer_id.clone()
            }
            _ => link.customer_id,
        };
        CartCrudService::create_cart(
            store,
            sink,
            ctx,
            CreateCartInput {
                store_id: None,
                sales_channel_id: actor_sales_channel,
                region_id: None,
                customer_id: owner_cust,
                company_id: None,
                preferred_stock_location_id: None,
                session_token: new_session_token.to_string(),
                email: None,
                currency_code,
                locale: None,
                shipping_pincode: None,
                use_shipping_as_billing: false,
                shipping_address: None,
                billing_address: None,
                free_shipping_threshold_minor: None,
                ttl_ms: DEFAULT_CART_TTL_MS,
                idempotency_key: None,
                metadata: Map::new(),
                items,
            },
            &HashSet::new(),
            now_ms,
        )
        .await
    }
}
