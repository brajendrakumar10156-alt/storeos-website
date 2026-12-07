//! InventoryItem creation, deletion, permanent delete, and restore services.

use crate::inputs::CreateInventoryItemInput;
use crate::models::InventoryItemDto;
use crate::repository::InventoryRepository;
use crate::validators::{
    clean_metadata_map, normalize_optional_clean, normalize_sku, validate_country_iso2_opt,
    validate_hs_code_opt, validate_non_negative_qty,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, InventoryItemId, Paise, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, dedup_typed_ids, guard_owner_or_admin, guard_write,
    sanitize_safe_image_url, validate_non_negative_paise, OutboxMutation,
};

pub struct ItemsService;

impl ItemsService {
    pub async fn create_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateInventoryItemInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryItemDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "create")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let mut seen_skus = HashSet::with_capacity(inputs.len());
        let mut skus = Vec::with_capacity(inputs.len());
        let mut prepared = Vec::with_capacity(inputs.len());

        for req in inputs {
            let sku = normalize_sku(&req.sku)?;
            if !seen_skus.insert(sku.clone()) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate SKU '{sku}' in batch"),
                });
            }
            skus.push(sku.clone());

            InventoryRepository::verify_supplier_if_some(
                store,
                &ctx.shop_id,
                req.dropship_supplier_id.as_ref(),
            )
            .await?;

            let barcode = normalize_optional_clean(req.barcode, "INVALID_BARCODE", "Barcode", 96)?;
            let cost_minor = match req.supplier_cost_minor {
                Some(c) => Paise(validate_non_negative_paise(c, "INVALID_SUPPLIER_COST")?),
                None => Paise(0),
            };
            let low_thresh = validate_non_negative_qty(req.low_stock_threshold, "INVALID_THRESHOLD")?;
            let title = normalize_optional_clean(req.title, "INVALID_TITLE", "Item title", 160)?;
            let description = normalize_optional_clean(
                req.description,
                "INVALID_DESCRIPTION",
                "Description",
                2000,
            )?;
            let thumbnail = match req.thumbnail {
                Some(ref raw) if !raw.trim().is_empty() => {
                    Some(sanitize_safe_image_url(raw, "INVALID_THUMBNAIL")?)
                }
                _ => None,
            };
            let origin_country = validate_country_iso2_opt(req.origin_country)?;
            let hs_code = validate_hs_code_opt(req.hs_code)?;
            let mid_code = normalize_optional_clean(req.mid_code, "INVALID_MID_CODE", "MID code", 64)?;
            let material = normalize_optional_clean(req.material, "INVALID_MATERIAL", "Material", 96)?;
            let weight_grams = validate_non_negative_qty(req.weight_grams, "INVALID_WEIGHT")?;
            let length_mm = validate_non_negative_qty(req.length_mm, "INVALID_LENGTH")?;
            let height_mm = validate_non_negative_qty(req.height_mm, "INVALID_HEIGHT")?;
            let width_mm = validate_non_negative_qty(req.width_mm, "INVALID_WIDTH")?;

            let (meta_map, meta_json) = clean_metadata_map(req.metadata)?;

            let dto = InventoryItemDto {
                id: InventoryItemId::new(),
                seller_id: req.seller_id,
                variant_id: req.variant_id,
                sku,
                barcode,
                unit_scale: req.unit_scale,
                dropship_supplier_id: req.dropship_supplier_id,
                supplier_cost_minor: Some(cost_minor),
                low_stock_threshold: low_thresh,
                requires_shipping: req.requires_shipping.unwrap_or(true),
                title,
                description,
                thumbnail,
                origin_country,
                hs_code,
                mid_code,
                material,
                weight_grams,
                length_mm,
                height_mm,
                width_mm,
                location_levels: Vec::new(),
                metadata: meta_map,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: None,
            };
            prepared.push((dto, meta_json));
        }

        let conflicts = InventoryRepository::find_active_sku_conflicts(
            store,
            &ctx.shop_id,
            &skus,
            &HashSet::new(),
        )
        .await?;
        if let Some(first) = conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Inventory item SKU '{first}' already exists in this store"),
            });
        }

        let mut stmts = Vec::with_capacity(prepared.len());
        let mut out = Vec::with_capacity(prepared.len());
        for (dto, meta_json) in prepared {
            stmts.push(SqlStmt::new(
                "INSERT INTO inventory_items (
                    id, shop_id, seller_id, variant_id, sku, barcode, unit_scale,
                    dropship_supplier_id, supplier_cost_minor, low_stock_threshold, requires_shipping,
                    title, description, thumbnail, origin_country, hs_code, mid_code, material,
                    weight_grams, length_mm, height_mm, width_mm, metadata_json, version,
                    created_at_ms, updated_at_ms, deleted_at_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&dto.id).into(),
                    (&ctx.shop_id).into(),
                    dto.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.variant_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.sku.as_str().into(),
                    dto.barcode.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.unit_scale.as_str().into(),
                    dto.dropship_supplier_id
                        .as_ref()
                        .map(Into::into)
                        .unwrap_or(SqlValue::Null),
                    dto.supplier_cost_minor.map(|p| p.0).unwrap_or(0).into(),
                    dto.low_stock_threshold.into(),
                    dto.requires_shipping.into(),
                    dto.title.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.description.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.thumbnail.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.origin_country.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.hs_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.mid_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.material.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    dto.weight_grams.into(),
                    dto.length_mm.into(),
                    dto.height_mm.into(),
                    dto.width_mm.into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            out.push(dto);
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.items.created",
                serde_json::json!({ "count": out.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(out)
    }

    pub async fn soft_delete_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[InventoryItemId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "delete")?;
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let active_holds =
            InventoryRepository::count_active_reservations_for_items(store, &ctx.shop_id, &unique)
                .await?;
        if active_holds > 0 {
            return Err(EngineError::Conflict {
                message: format!(
                    "Cannot delete inventory items while {active_holds} active/allocated reservation(s) exist"
                ),
            });
        }
        let mut stmts = Vec::with_capacity(unique.len() * 2);
        for id in &unique {
            stmts.push(SqlStmt::new(
                "UPDATE inventory_items SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE inventory_levels SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND inventory_item_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
        }
        let expected_stmt_count = stmts.len();
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "inventory.items.soft_deleted",
                serde_json::json!({ "count": unique.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(res
            .iter()
            .take(expected_stmt_count)
            .step_by(2)
            .filter(|r| r.rows_affected > 0)
            .count())
    }

    pub async fn delete_permanent_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InventoryItemId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "inventory", "delete_permanent")?;
        let active_holds = InventoryRepository::count_active_reservations_for_items(
            store,
            &ctx.shop_id,
            std::slice::from_ref(id),
        )
        .await?;
        if active_holds > 0 {
            return Err(EngineError::Conflict {
                message: "Cannot permanently delete inventory item with active reservations"
                    .to_string(),
            });
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "DELETE FROM inventory_lots WHERE shop_id = ? AND inventory_item_id = ?",
                    vec![(&ctx.shop_id).into(), id.into()],
                ),
                SqlStmt::new(
                    "DELETE FROM inventory_levels WHERE shop_id = ? AND inventory_item_id = ?",
                    vec![(&ctx.shop_id).into(), id.into()],
                ),
                SqlStmt::new(
                    "DELETE FROM inventory_items WHERE shop_id = ? AND id = ? RETURNING id",
                    vec![(&ctx.shop_id).into(), id.into()],
                ),
            ],
            OutboxMutation::named(
                "inventory.item.deleted_permanent",
                serde_json::json!({ "inventory_item_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res
            .get(2)
            .is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty())
        {
            return Err(EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }
}
