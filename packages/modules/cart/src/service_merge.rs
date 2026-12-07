//! Cart customer transfer, logout session release, and guest-to-customer merge (`storeos-cart`).

use crate::decoders::opt_str_sql;
use crate::engine_context_hash::{compute_cart_context_hash, plan_cart_merge};
use crate::errors::CartModuleError;
use crate::inputs::{AddCartLineInput, MergeCartsInput};
use crate::models::{CartLineKind, HydratedCartDto};
use crate::repository::CartRepository;
use crate::service_crud::{guard_cart_write, CartCrudService};
use crate::service_lines::build_line_item_insert_stmt;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, validate_email_opt,
    DEFAULT_COMPLETION_FENCE_MS,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CartCreditLineId, CartId, CustomerId, EngineError, RequestContext};
use storeos_mod_common::{is_storefront_actor, OutboxMutation};

pub struct CartMergeService;

impl CartMergeService {
    #[allow(clippy::too_many_arguments)]
    pub async fn transfer_cart_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        target_customer_id: &CustomerId,
        customer_email: Option<&str>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_write(ctx)?;
        if is_storefront_actor(&ctx.actor) {
            let auth_cust = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "transfer_requires_auth".to_string(),
            })?;
            if auth_cust != target_customer_id {
                return Err(EngineError::Forbidden {
                    resource: "store_cart".to_string(),
                    operation: "cross_customer_transfer_blocked".to_string(),
                });
            }
        }
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "transfer_cart_customer")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let eff_email = if existing.cart.customer_id.as_ref() != Some(target_customer_id) {
            validate_email_opt(customer_email.map(ToString::to_string))?.or(existing.cart.email.clone())
        } else {
            existing.cart.email.clone()
        };
        let op_id = CartRepository::new_op_id();
        let stmts = vec![
            SqlStmt::new(
                "UPDATE carts SET customer_id = ?, email = ?, last_op_id = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
                vec![
                    target_customer_id.into(),
                    opt_str_sql(eff_email.as_deref()),
                    op_id.clone().into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    existing.cart.version.into(),
                ],
            ),
            CartRepository::build_occ_abort_guard(&ctx.shop_id, cart_id, &op_id),
        ];
        let mutation = OutboxMutation::from_event(DomainEvent::CartTransferred {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            from_customer_id: existing.cart.customer_id,
            to_customer_id: target_customer_id.clone(),
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, cart_id, now_ms).await?;
        CartCrudService::retrieve_cart(store, ctx, cart_id, guest_session_token).await
    }

    pub async fn release_cart_session(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_cart_write(ctx)?;
        let existing = CartRepository::find_cart_record(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing, guest_session_token, "release_cart_session")?;
        let op_id = CartRepository::new_op_id();
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE carts SET session_token_sha256 = NULL, last_op_id = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    op_id.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    expected_version.into(),
                ],
            )])
            .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(CartModuleError::Conflict {
                message: format!("OCC mismatch releasing session for cart '{cart_id}'"),
            }
            .into());
        }
        Ok(())
    }

    pub async fn merge_guest_cart_into_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        target_customer_id: &CustomerId,
        input: MergeCartsInput,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_write(ctx)?;
        if is_storefront_actor(&ctx.actor) && ctx.actor.customer_id() != Some(target_customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "cross_customer_merge_blocked".to_string(),
            });
        }
        let guest_cart = CartRepository::hydrate_cart(store, &ctx.shop_id, &input.source_guest_cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: input.source_guest_cart_id.to_string(),
            })?;
        guest_cart.cart.status.ensure_mutable()?;
        if guest_cart.cart.customer_id.is_some() {
            return Err(EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "cannot_merge_already_owned_cart".to_string(),
            });
        }
        authorize_cart_access(ctx, &guest_cart.cart, Some(&input.guest_session_token), "merge_guest_cart")?;

        let Some(ref target_id) = input.target_customer_cart_id else {
            return Self::transfer_cart_customer(
                store,
                sink,
                ctx,
                &guest_cart.cart.id,
                target_customer_id,
                None,
                Some(&input.guest_session_token),
                now_ms,
            )
            .await;
        };

        if target_id == &guest_cart.cart.id {
            return Ok(guest_cart);
        }
        let target_cart = CartRepository::hydrate_cart(store, &ctx.shop_id, target_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: target_id.to_string(),
            })?;
        target_cart.cart.status.ensure_mutable()?;
        if target_cart.cart.customer_id.as_ref() != Some(target_customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "target_cart_not_owned".to_string(),
            });
        }

        let plan = plan_cart_merge(&guest_cart, &target_cart, input.cap_to_max_purchase)?;
        let op_id = CartRepository::new_op_id();
        let [touch_target, guard_target] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            &target_cart.cart.id,
            target_cart.cart.version,
            &op_id,
            now_ms,
        );
        let mut stmts = vec![touch_target];
        for upd in &plan.line_updates {
            stmts.push(SqlStmt::new(
                "UPDATE cart_line_items SET quantity = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    upd.new_quantity.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&target_cart.cart.id).into(),
                    (&upd.target_line_id).into(),
                ],
            ));
        }
        for (next_sort, (src_line, qty)) in
            (target_cart.items.len() as i64..).zip(plan.line_inserts.iter())
        {
            let add_in = AddCartLineInput {
                variant_id: src_line.variant_id.clone(),
                product_id: src_line.product_id.clone(),
                seller_id: src_line.seller_id.clone(),
                shipping_profile_id: src_line.shipping_profile_id.clone(),
                parent_line_item_id: None,
                line_kind: CartLineKind::Product,
                title: src_line.title.clone(),
                subtitle: src_line.subtitle.clone(),
                thumbnail: src_line.thumbnail.clone(),
                product_title: src_line.product_title.clone(),
                product_handle: src_line.product_handle.clone(),
                product_type: src_line.product_type.clone(),
                product_collection: src_line.product_collection.clone(),
                variant_sku: src_line.variant_sku.clone(),
                variant_barcode: src_line.variant_barcode.clone(),
                variant_title: src_line.variant_title.clone(),
                variant_option_values: src_line.variant_option_values.clone(),
                hsn_code: src_line.hsn_code.clone(),
                quantity: *qty,
                min_purchase: src_line.min_purchase,
                max_purchase: src_line.max_purchase,
                purchase_steps: src_line.purchase_steps,
                db_unit_price_minor: src_line.unit_price_minor,
                client_submitted_unit_price_minor: None,
                compare_at_unit_price_minor: src_line.compare_at_unit_price_minor,
                unit_mrp_minor: src_line.unit_mrp_minor,
                requires_shipping: src_line.requires_shipping,
                is_discountable: src_line.is_discountable,
                is_giftcard: src_line.is_giftcard,
                is_tax_inclusive: src_line.is_tax_inclusive,
                is_custom_price: src_line.is_custom_price,
                is_custom_or_preorder: src_line.is_custom_or_preorder,
                on_sale_excluded_from_promo: src_line.on_sale_excluded_from_promo,
                line_checksum_seed: Some(src_line.line_checksum_sha256.clone()),
                metadata: src_line.metadata.clone(),
            };
            let (_, _, stmt) = build_line_item_insert_stmt(ctx, &target_cart.cart.id, &add_in, next_sort, now_ms)?;
            stmts.push(stmt);
        }
        for cr in &guest_cart.credit_lines {
            let new_cr_id = CartCreditLineId::new();
            let meta_json = serde_json::to_string(&cr.metadata)
                .map_err(|e| EngineError::Permanent(format!("Failed to serialize cart credit metadata: {e}")))?;
            stmts.push(SqlStmt::new(
                "INSERT OR IGNORE INTO cart_credit_lines (
                    id, shop_id, cart_id, kind, reference, reference_id, code_or_label,
                    amount_minor, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&new_cr_id).into(),
                    (&ctx.shop_id).into(),
                    (&target_cart.cart.id).into(),
                    cr.kind.to_string().into(),
                    opt_str_sql(cr.reference.as_deref()),
                    opt_str_sql(cr.reference_id.as_deref()),
                    cr.code_or_label.clone().into(),
                    cr.amount_minor.into(),
                    meta_json.into(),
                    cr.created_at_ms.into(),
                    now_ms.into(),
                ],
            ));
        }
        if !guest_cart.credit_lines.is_empty() {
            stmts.push(SqlStmt::new(
                "UPDATE cart_credit_lines SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND cart_id = ? AND deleted_at_ms IS NULL",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&guest_cart.cart.id).into(),
                ],
            ));
        }
        stmts.push(SqlStmt::new(
            "UPDATE carts SET status = 'MERGED', session_token_sha256 = NULL, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&guest_cart.cart.id).into(),
                guest_cart.cart.version.into(),
            ],
        ));
        let next_guest_ver = guest_cart
            .cart
            .version
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
        stmts.push(SqlStmt::new(
            "INSERT INTO cart_locks (shop_id, cart_id, owner_token, acquired_at_ms, expires_at_ms)
             SELECT ?, ?, NULL, 0, 0
             WHERE NOT EXISTS (
                 SELECT 1 FROM carts WHERE shop_id = ? AND id = ? AND version = ? AND status = 'MERGED' AND deleted_at_ms IS NULL
             )",
            vec![
                (&ctx.shop_id).into(),
                (&guest_cart.cart.id).into(),
                (&ctx.shop_id).into(),
                (&guest_cart.cart.id).into(),
                next_guest_ver.into(),
            ],
        ));
        stmts.push(guard_target);

        let mutation = OutboxMutation::from_event(DomainEvent::CartMerged {
            shop_id: ctx.shop_id.clone(),
            source_cart_id: guest_cart.cart.id.clone(),
            target_cart_id: target_cart.cart.id.clone(),
            customer_id: target_customer_id.clone(),
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, &target_cart.cart.id, now_ms).await?;

        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, &target_cart.cart.id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: target_cart.cart.id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, &target_cart.cart.id, &compute_cart_context_hash(&hydrated)).await?;
        Ok(hydrated)
    }
}
