//! InventoryItem OCC update, upsert, and SKU-conflict-safe restore operations.

use crate::inputs::{
    CreateInventoryItemInput, UpdateInventoryItemInput, UpsertInventoryItemInput,
};
use crate::items_service::ItemsService;
use crate::models::InventoryItemDto;
use crate::repository::InventoryRepository;
use crate::validators::{
    merge_clean_metadata, normalize_optional_clean, normalize_sku, validate_country_iso2_opt,
    validate_hs_code_opt, validate_non_negative_qty,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, InventoryItemId, Paise, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, sanitize_safe_image_url, validate_non_negative_paise,
    OutboxMutation,
};

pub struct ItemMutationsService;

impl ItemMutationsService {
    pub async fn update_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateInventoryItemInput,
        now_ms: i64,
    ) -> Result<InventoryItemDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "update")?;
        let cur = InventoryRepository::find_item_by_id(store, ctx, &req.id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: req.id.to_string(),
            })?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Inventory item '{}' version mismatch (expected {}, current {})",
                    cur.id, req.expected_version, cur.version
                ),
            });
        }

        let next_sku = match req.sku {
            Some(ref s) => normalize_sku(s)?,
            None => cur.sku.clone(),
        };
        if next_sku != cur.sku {
            let mut excl = HashSet::new();
            excl.insert(cur.id.as_str().to_string());
            let conflicts = InventoryRepository::find_active_sku_conflicts(
                store,
                &ctx.shop_id,
                std::slice::from_ref(&next_sku),
                &excl,
            )
            .await?;
            if !conflicts.is_empty() {
                return Err(EngineError::Conflict {
                    message: format!("SKU '{next_sku}' is already in use"),
                });
            }
        }

        let next_supplier = match req.dropship_supplier_id {
            Some(opt) => {
                InventoryRepository::verify_supplier_if_some(store, &ctx.shop_id, opt.as_ref())
                    .await?;
                opt
            }
            None => cur.dropship_supplier_id,
        };
        let next_seller = req.seller_id.unwrap_or(cur.seller_id);
        let next_variant = req.variant_id.unwrap_or(cur.variant_id);
        let next_barcode = match req.barcode {
            Some(opt) => normalize_optional_clean(opt, "INVALID_BARCODE", "Barcode", 96)?,
            None => cur.barcode,
        };
        let next_scale = req.unit_scale.unwrap_or(cur.unit_scale);
        let next_cost = match req.supplier_cost_minor {
            Some(c) => Paise(validate_non_negative_paise(c, "INVALID_SUPPLIER_COST")?),
            None => cur.supplier_cost_minor.unwrap_or(Paise(0)),
        };
        let next_thresh = match req.low_stock_threshold {
            Some(t) => validate_non_negative_qty(t, "INVALID_THRESHOLD")?,
            None => cur.low_stock_threshold,
        };
        let next_req_ship = req.requires_shipping.unwrap_or(cur.requires_shipping);
        let next_title = match req.title {
            Some(opt) => normalize_optional_clean(opt, "INVALID_TITLE", "Item title", 160)?,
            None => cur.title,
        };
        let next_desc = match req.description {
            Some(opt) => {
                normalize_optional_clean(opt, "INVALID_DESCRIPTION", "Description", 2000)?
            }
            None => cur.description,
        };
        let next_thumb = match req.thumbnail {
            Some(Some(raw)) if !raw.trim().is_empty() => {
                Some(sanitize_safe_image_url(&raw, "INVALID_THUMBNAIL")?)
            }
            Some(_) => None,
            None => cur.thumbnail,
        };
        let next_country = match req.origin_country {
            Some(opt) => validate_country_iso2_opt(opt)?,
            None => cur.origin_country,
        };
        let next_hs = match req.hs_code {
            Some(opt) => validate_hs_code_opt(opt)?,
            None => cur.hs_code,
        };
        let next_mid = match req.mid_code {
            Some(opt) => normalize_optional_clean(opt, "INVALID_MID_CODE", "MID code", 64)?,
            None => cur.mid_code,
        };
        let next_mat = match req.material {
            Some(opt) => normalize_optional_clean(opt, "INVALID_MATERIAL", "Material", 96)?,
            None => cur.material,
        };
        let next_w = match req.weight_grams {
            Some(v) => validate_non_negative_qty(v, "INVALID_WEIGHT")?,
            None => cur.weight_grams,
        };
        let next_l = match req.length_mm {
            Some(v) => validate_non_negative_qty(v, "INVALID_LENGTH")?,
            None => cur.length_mm,
        };
        let next_h = match req.height_mm {
            Some(v) => validate_non_negative_qty(v, "INVALID_HEIGHT")?,
            None => cur.height_mm,
        };
        let next_wi = match req.width_mm {
            Some(v) => validate_non_negative_qty(v, "INVALID_WIDTH")?,
            None => cur.width_mm,
        };
        let (_next_meta, meta_json) = merge_clean_metadata(req.metadata, cur.metadata)?;

        let stmt = SqlStmt::new(
            "UPDATE inventory_items SET
                seller_id = ?, variant_id = ?, sku = ?, barcode = ?, unit_scale = ?,
                dropship_supplier_id = ?, supplier_cost_minor = ?, low_stock_threshold = ?,
                requires_shipping = ?, title = ?, description = ?, thumbnail = ?,
                origin_country = ?, hs_code = ?, mid_code = ?, material = ?,
                weight_grams = ?, length_mm = ?, height_mm = ?, width_mm = ?,
                metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL RETURNING id",
            vec![
                next_seller.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                next_variant.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                next_sku.into(),
                next_barcode.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_scale.as_str().into(),
                next_supplier.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                next_cost.0.into(),
                next_thresh.into(),
                next_req_ship.into(),
                next_title.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_desc.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_thumb.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_country.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_hs.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_mid.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_mat.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                next_w.into(),
                next_l.into(),
                next_h.into(),
                next_wi.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&cur.id).into(),
                req.expected_version.into(),
            ],
        );

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "inventory.item.updated",
                serde_json::json!({ "inventory_item_id": cur.id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::Conflict {
                message: "Inventory item modified concurrently".to_string(),
            });
        }
        InventoryRepository::find_item_by_id(store, ctx, &cur.id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: cur.id.to_string(),
            })
    }

    pub async fn restore_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InventoryItemId,
        now_ms: i64,
    ) -> Result<InventoryItemDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "restore")?;
        let cur = InventoryRepository::find_item_by_id(store, ctx, id, true, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: id.to_string(),
            })?;
        let Some(deleted_ts) = cur.deleted_at_ms else {
            return Ok(cur);
        };
        let mut excl = HashSet::new();
        excl.insert(cur.id.as_str().to_string());
        let conflicts = InventoryRepository::find_active_sku_conflicts(
            store,
            &ctx.shop_id,
            std::slice::from_ref(&cur.sku),
            &excl,
        )
        .await?;
        if !conflicts.is_empty() {
            return Err(EngineError::Conflict {
                message: format!("Cannot restore item: active SKU '{}' already exists", cur.sku),
            });
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE inventory_items SET deleted_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NOT NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), id.into()],
                ),
                SqlStmt::new(
                    "UPDATE inventory_levels SET deleted_at_ms = NULL, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND inventory_item_id = ? AND deleted_at_ms = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), id.into(), deleted_ts.into()],
                ),
            ],
            OutboxMutation::named(
                "inventory.item.restored",
                serde_json::json!({ "inventory_item_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        InventoryRepository::find_item_by_id(store, ctx, id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "inventory_item".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn upsert_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertInventoryItemInput>,
        now_ms: i64,
    ) -> Result<Vec<InventoryItemDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "inventory", "upsert")?;
        let mut results = Vec::with_capacity(inputs.len());
        for item in inputs {
            if let Some(id) = item.id {
                let updated = Self::update_item(
                    store,
                    sink,
                    ctx,
                    UpdateInventoryItemInput {
                        id,
                        expected_version: item.expected_version.ok_or(EngineError::Validation {
                            code: "MISSING_EXPECTED_VERSION",
                            message: "Updating existing inventory_item requires expected_version"
                                .to_string(),
                        })?,
                        seller_id: item.seller_id.map(Some),
                        variant_id: item.variant_id.map(Some),
                        sku: Some(item.sku),
                        barcode: item.barcode.map(Some),
                        unit_scale: Some(item.unit_scale),
                        supplier_cost_minor: item.supplier_cost_minor,
                        low_stock_threshold: Some(item.low_stock_threshold),
                        requires_shipping: item.requires_shipping,
                        title: item.title.map(Some),
                        origin_country: item.origin_country.map(Some),
                        hs_code: item.hs_code.map(Some),
                        weight_grams: Some(item.weight_grams),
                        metadata: item.metadata,
                        ..Default::default()
                    },
                    now_ms,
                )
                .await?;
                results.push(updated);
            } else {
                let mut created = ItemsService::create_items(
                    store,
                    sink,
                    ctx,
                    vec![CreateInventoryItemInput {
                        seller_id: item.seller_id,
                        variant_id: item.variant_id,
                        sku: item.sku,
                        barcode: item.barcode,
                        unit_scale: item.unit_scale,
                        supplier_cost_minor: item.supplier_cost_minor,
                        low_stock_threshold: item.low_stock_threshold,
                        requires_shipping: item.requires_shipping,
                        title: item.title,
                        origin_country: item.origin_country,
                        hs_code: item.hs_code,
                        weight_grams: item.weight_grams,
                        metadata: item.metadata,
                        ..Default::default()
                    }],
                    now_ms,
                )
                .await?;
                if let Some(dto) = created.pop() {
                    results.push(dto);
                }
            }
        }
        Ok(results)
    }
}
