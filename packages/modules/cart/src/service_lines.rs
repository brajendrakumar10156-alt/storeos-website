//! Address upsert, line item builder helpers, and OCC line add/update/delete (`storeos-cart`).

use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::engine_context_hash::{compute_cart_context_hash, compute_line_checksum_sha256};
use crate::engine_splits::find_orphan_shipping_methods;
use crate::errors::CartModuleError;
use crate::inputs::{AddCartLineInput, UpdateCartLineInput};
use crate::models::{CartLineItemDto, HydratedCartDto};
use crate::repository::CartRepository;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, validate_line_pricing,
    validate_line_quantity_and_bounds, DEFAULT_COMPLETION_FENCE_MS,
};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CartId, CartLineItemId, EngineError, RequestContext, SellerId, ShippingOptionId, VariantId,
};
use storeos_mod_common::{
    clean_metadata_map, guard_write, is_storefront_actor, normalize_optional_clean, normalize_sku,
    require_non_empty, OutboxMutation,
};

pub struct CartLineService;

pub fn build_line_item_insert_stmt(
    ctx: &RequestContext,
    cart_id: &CartId,
    input: &AddCartLineInput,
    sort_order: i64,
    now_ms: i64,
) -> Result<(CartLineItemId, String, SqlStmt), EngineError> {
    let title = require_non_empty(&input.title, "INVALID_LINE_TITLE", "Line title", 256)?;
    validate_line_quantity_and_bounds(
        input.quantity,
        input.min_purchase,
        input.max_purchase,
        input.purchase_steps,
    )?;
    validate_line_pricing(
        &ctx.actor,
        input.db_unit_price_minor,
        input.client_submitted_unit_price_minor,
        input.unit_mrp_minor,
        input.is_custom_price,
    )?;
    let sku = input
        .variant_sku
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(normalize_sku)
        .transpose()?;
    let hsn = storeos_mod_common::validate_hs_code_opt(input.hsn_code.clone())?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata.clone()))?;
    let (_, opt_json) = clean_metadata_map(Some(input.variant_option_values.clone()))?;
    let checksum = compute_line_checksum_sha256(
        input.variant_id.as_ref(),
        input.seller_id.as_ref(),
        input.parent_line_item_id.as_ref(),
        input.line_checksum_seed.as_deref(),
        &meta_json,
    );
    let line_id = CartLineItemId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO cart_line_items (
            id, shop_id, cart_id, variant_id, product_id, seller_id, shipping_profile_id,
            parent_line_item_id, line_kind, title, subtitle, thumbnail, product_title,
            product_handle, product_type, product_collection, variant_sku, variant_barcode,
            variant_title, variant_option_values_json, hsn_code, quantity, min_purchase,
            max_purchase, purchase_steps, unit_price_minor, compare_at_unit_price_minor,
            unit_mrp_minor, requires_shipping, is_discountable, is_giftcard, is_tax_inclusive,
            is_custom_price, is_custom_or_preorder, on_sale_excluded_from_promo,
            line_checksum_sha256, sort_order, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&line_id).into(),
            (&ctx.shop_id).into(),
            cart_id.into(),
            opt_str_sql(input.variant_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(input.product_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(input.seller_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(input.shipping_profile_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(input.parent_line_item_id.as_ref().map(|v| v.as_str())),
            input.line_kind.to_string().into(),
            title.into(),
            opt_str_sql(normalize_optional_clean(input.subtitle.clone(), "INVALID_SUBTITLE", "Subtitle", 256)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.thumbnail.clone(), "INVALID_THUMB", "Thumbnail", 512)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.product_title.clone(), "INVALID_PROD_TITLE", "Product title", 256)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.product_handle.clone(), "INVALID_HANDLE", "Handle", 128)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.product_type.clone(), "INVALID_TYPE", "Product type", 96)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.product_collection.clone(), "INVALID_COLL", "Collection", 96)?.as_deref()),
            opt_str_sql(sku.as_deref()),
            opt_str_sql(normalize_optional_clean(input.variant_barcode.clone(), "INVALID_BARCODE", "Barcode", 64)?.as_deref()),
            opt_str_sql(normalize_optional_clean(input.variant_title.clone(), "INVALID_VAR_TITLE", "Variant title", 160)?.as_deref()),
            opt_json.into(),
            opt_str_sql(hsn.as_deref()),
            input.quantity.into(),
            input.min_purchase.max(1).into(),
            opt_i64_sql(input.max_purchase),
            input.purchase_steps.max(1).into(),
            input.db_unit_price_minor.into(),
            opt_i64_sql(input.compare_at_unit_price_minor),
            opt_i64_sql(input.unit_mrp_minor),
            SqlValue::Bool(input.requires_shipping),
            SqlValue::Bool(input.is_discountable),
            SqlValue::Bool(input.is_giftcard),
            SqlValue::Bool(input.is_tax_inclusive),
            SqlValue::Bool(input.is_custom_price),
            SqlValue::Bool(input.is_custom_or_preorder),
            SqlValue::Bool(input.on_sale_excluded_from_promo),
            checksum.clone().into(),
            sort_order.into(),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    Ok((line_id, checksum, stmt))
}

fn guard_line_write(ctx: &RequestContext) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_cart", "write")
    } else {
        guard_write(ctx, &ctx.shop_id, "cart_line_item", "write")
    }
}

fn find_matching_existing_line<'a>(
    items: &'a [CartLineItemDto],
    variant_id: Option<&VariantId>,
    checksum: &str,
    is_custom_price: bool,
) -> Option<&'a CartLineItemDto> {
    let vid = variant_id?;
    if is_custom_price {
        return None;
    }
    items.iter().find(|li| {
        li.variant_id.as_ref() == Some(vid)
            && !li.is_custom_price
            && li.line_checksum_sha256 == checksum
    })
}

impl CartLineService {
    #[allow(clippy::too_many_arguments)]
    pub async fn add_line_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        guest_session_token: Option<&str>,
        inputs: Vec<AddCartLineInput>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_line_write(ctx)?;
        if inputs.is_empty() {
            return Err(CartModuleError::Validation {
                code: "EMPTY_LINE_ITEMS",
                message: "At least one line item is required".to_string(),
            }
            .into());
        }
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "add_line_items")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let op_id = CartRepository::new_op_id();
        let [touch, guard] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            cart_id,
            expected_version,
            &op_id,
            now_ms,
        );
        let mut stmts = vec![touch];
        let mut sort_idx = existing.items.len() as i64;
        let mut last_line_id = CartLineItemId::new();
        let mut last_vid = None;
        let mut last_qty = 0_i64;

        for input in &inputs {
            let (_, meta_json) = clean_metadata_map(Some(input.metadata.clone()))?;
            let checksum = compute_line_checksum_sha256(
                input.variant_id.as_ref(),
                input.seller_id.as_ref(),
                input.parent_line_item_id.as_ref(),
                input.line_checksum_seed.as_deref(),
                &meta_json,
            );
            if let Some(matched) = find_matching_existing_line(
                &existing.items,
                input.variant_id.as_ref(),
                &checksum,
                input.is_custom_price,
            ) {
                let merged_qty = matched
                    .quantity
                    .checked_add(input.quantity)
                    .ok_or(EngineError::MathOverflow)?;
                validate_line_quantity_and_bounds(
                    merged_qty,
                    matched.min_purchase,
                    matched.max_purchase,
                    matched.purchase_steps,
                )?;
                validate_line_pricing(
                    &ctx.actor,
                    input.db_unit_price_minor,
                    input.client_submitted_unit_price_minor,
                    input.unit_mrp_minor,
                    input.is_custom_price,
                )?;
                stmts.push(SqlStmt::new(
                    "UPDATE cart_line_items SET quantity = ?, unit_price_minor = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![
                        merged_qty.into(),
                        input.db_unit_price_minor.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        cart_id.into(),
                        (&matched.id).into(),
                    ],
                ));
                last_line_id = matched.id.clone();
                last_vid = matched.variant_id.clone();
                last_qty = merged_qty;
            } else {
                let (lid, _, ins) = build_line_item_insert_stmt(ctx, cart_id, input, sort_idx, now_ms)?;
                sort_idx += 1;
                stmts.push(ins);
                last_line_id = lid;
                last_vid = input.variant_id.clone();
                last_qty = input.quantity;
            }
        }
        stmts.push(guard);

        let mutation = OutboxMutation::from_event(DomainEvent::CartLineMutated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            line_item_id: last_line_id,
            variant_id: last_vid,
            quantity: last_qty,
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

    #[allow(clippy::too_many_arguments)]
    pub async fn update_or_remove_line_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        line_id: &CartLineItemId,
        input: UpdateCartLineInput,
        option_seller_map: &HashMap<ShippingOptionId, Option<SellerId>>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_line_write(ctx)?;
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "update_line_item")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let line = existing
            .items
            .iter()
            .find(|li| &li.id == line_id)
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart_line_item",
                id: line_id.to_string(),
            })?;

        let op_id = CartRepository::new_op_id();
        let [touch, guard] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            cart_id,
            input.expected_cart_version,
            &op_id,
            now_ms,
        );
        let mut stmts = vec![touch];

        let mut remaining_items = existing.items.clone();
        if input.quantity <= 0 {
            remaining_items.retain(|li| &li.id != line_id && li.parent_line_item_id.as_ref() != Some(line_id));
            stmts.push(SqlStmt::new(
                "UPDATE cart_line_items SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND cart_id = ? AND (id = ? OR parent_line_item_id = ?) AND deleted_at_ms IS NULL",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    line_id.into(),
                    line_id.into(),
                ],
            ));
            for orphan_id in find_orphan_shipping_methods(
                &remaining_items,
                &existing.shipping_methods,
                option_seller_map,
            ) {
                stmts.push(SqlStmt::new(
                    "UPDATE cart_shipping_methods SET deleted_at_ms = ?, updated_at_ms = ?
                     WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        cart_id.into(),
                        orphan_id.into(),
                    ],
                ));
            }
        } else {
            validate_line_quantity_and_bounds(
                input.quantity,
                line.min_purchase,
                line.max_purchase,
                line.purchase_steps,
            )?;
            let eff_price = input.db_unit_price_minor.unwrap_or(line.unit_price_minor);
            let eff_custom = input.is_custom_price.unwrap_or(line.is_custom_price);
            validate_line_pricing(
                &ctx.actor,
                eff_price,
                input.client_submitted_unit_price_minor,
                input.unit_mrp_minor.or(line.unit_mrp_minor),
                eff_custom,
            )?;
            let meta_json = match input.metadata {
                Some(m) => clean_metadata_map(Some(m))?.1,
                None => serde_json::to_string(&line.metadata)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?,
            };
            stmts.push(SqlStmt::new(
                "UPDATE cart_line_items SET quantity = ?, unit_price_minor = ?, is_custom_price = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND cart_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    input.quantity.into(),
                    eff_price.into(),
                    SqlValue::Bool(eff_custom),
                    meta_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    cart_id.into(),
                    line_id.into(),
                ],
            ));
        }
        stmts.push(guard);

        let mutation = OutboxMutation::from_event(DomainEvent::CartLineMutated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            line_item_id: line_id.clone(),
            variant_id: line.variant_id.clone(),
            quantity: input.quantity.max(0),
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
