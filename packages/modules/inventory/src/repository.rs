//! Core D1 lookup queries, chunked loaders, cross-module checks, and CSV export.

use crate::decoders::{decode_item_row, decode_level_row, ITEM_SELECT_COLS, LEVEL_SELECT_COLS};
use crate::models::{InventoryItemDto, InventoryLevelDto};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    DropshipSupplierId, EngineError, InventoryItemId, InventoryLevelId, LocationId, RequestContext,
    ShopId,
};
use storeos_mod_common::{dedup_typed_ids, format_csv_row, row_i64, row_str};

pub const FILTER_CHUNK_LIMIT: usize = 70;

pub struct InventoryRepository;

impl InventoryRepository {
    pub async fn table_exists(store: &dyn SqlStore, table_name: &str) -> Result<bool, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
                vec![table_name.into()],
            )
            .await?;
        Ok(row.is_some())
    }

    pub async fn verify_locations_if_present(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        location_ids: &[LocationId],
    ) -> Result<(), EngineError> {
        let unique = dedup_typed_ids(location_ids);
        if unique.is_empty() || !Self::table_exists(store, "stock_locations").await? {
            return Ok(());
        }
        let mut found = HashSet::with_capacity(unique.len());
        for chunk in unique.chunks(FILTER_CHUNK_LIMIT) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id FROM stock_locations WHERE shop_id = ? AND deleted_at_ms IS NULL AND id IN ({ph})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                found.insert(row_str(row, "id")?);
            }
        }
        for id in &unique {
            if !found.contains(id.as_str()) {
                return Err(EngineError::NotFound {
                    entity: "stock_location".to_string(),
                    id: id.to_string(),
                });
            }
        }
        Ok(())
    }

    pub async fn verify_supplier_if_some(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        supplier_id: Option<&DropshipSupplierId>,
    ) -> Result<(), EngineError> {
        let Some(sid) = supplier_id else {
            return Ok(());
        };
        let found = store
            .query_one_opt(
                "SELECT id FROM dropship_suppliers WHERE shop_id = ? AND id = ? AND is_active = 1 AND deleted_at_ms IS NULL",
                vec![shop_id.into(), sid.into()],
            )
            .await?;
        if found.is_none() {
            return Err(EngineError::NotFound {
                entity: "dropship_supplier".to_string(),
                id: sid.to_string(),
            });
        }
        Ok(())
    }

    pub async fn find_item_by_id(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &InventoryItemId,
        with_deleted: bool,
        include_levels: bool,
    ) -> Result<Option<InventoryItemDto>, EngineError> {
        let del = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        let sql = format!(
            "SELECT {ITEM_SELECT_COLS} FROM inventory_items WHERE shop_id = ? AND id = ?{del}"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![(&ctx.shop_id).into(), id.into()])
            .await?
        else {
            return Ok(None);
        };
        let mut dto = decode_item_row(&row, ctx)?;
        if include_levels {
            Self::attach_levels(
                store,
                &ctx.shop_id,
                std::slice::from_mut(&mut dto),
                with_deleted,
            )
            .await?;
        }
        Ok(Some(dto))
    }

    pub async fn find_active_sku_conflicts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        skus: &[String],
        excluded_ids: &HashSet<String>,
    ) -> Result<Vec<String>, EngineError> {
        if skus.is_empty() {
            return Ok(Vec::new());
        }
        let mut conflicts = Vec::new();
        for chunk in skus.chunks(FILTER_CHUNK_LIMIT) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, sku FROM inventory_items WHERE shop_id = ? AND deleted_at_ms IS NULL AND sku IN ({ph})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for s in chunk {
                params.push(s.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let id = row_str(row, "id")?;
                if !excluded_ids.contains(&id) {
                    conflicts.push(row_str(row, "sku")?);
                }
            }
        }
        Ok(conflicts)
    }

    pub async fn find_level(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        item_id: &InventoryItemId,
        location_id: &LocationId,
        with_deleted: bool,
    ) -> Result<Option<InventoryLevelDto>, EngineError> {
        let del = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        let sql = format!(
            "SELECT {LEVEL_SELECT_COLS} FROM inventory_levels WHERE shop_id = ? AND inventory_item_id = ? AND location_id = ?{del}"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![shop_id.into(), item_id.into(), location_id.into()])
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(decode_level_row(&row)?))
    }

    pub async fn list_levels_for_item_and_locations(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        item_id: &InventoryItemId,
        location_ids: &[LocationId],
    ) -> Result<Vec<InventoryLevelDto>, EngineError> {
        let unique = dedup_typed_ids(location_ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in unique.chunks(FILTER_CHUNK_LIMIT) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT {LEVEL_SELECT_COLS} FROM inventory_levels WHERE shop_id = ? AND inventory_item_id = ? AND deleted_at_ms IS NULL AND location_id IN ({ph}) ORDER BY location_id ASC"
            );
            let mut params = Vec::with_capacity(chunk.len() + 2);
            params.push(shop_id.into());
            params.push(item_id.into());
            for lid in chunk {
                params.push(lid.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                out.push(decode_level_row(row)?);
            }
        }
        Ok(out)
    }

    pub async fn count_active_reservations_for_items(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        item_ids: &[InventoryItemId],
    ) -> Result<i64, EngineError> {
        let unique = dedup_typed_ids(item_ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let mut total = 0i64;
        for chunk in unique.chunks(FILTER_CHUNK_LIMIT) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT COUNT(*) AS cnt FROM reservation_items WHERE shop_id = ? AND deleted_at_ms IS NULL AND status IN ('ACTIVE', 'ALLOCATED') AND inventory_item_id IN ({ph})"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let row = store
                .query_one_opt(&sql, params)
                .await?
                .ok_or_else(|| EngineError::Permanent("COUNT(*) returned no rows".to_string()))?;
            total = total.saturating_add(row_i64(&row, "cnt")?);
        }
        Ok(total)
    }

    pub async fn count_active_reservations_for_level(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        level_id: &InventoryLevelId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM reservation_items WHERE shop_id = ? AND inventory_level_id = ? AND status IN ('ACTIVE', 'ALLOCATED') AND deleted_at_ms IS NULL",
                vec![shop_id.into(), level_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned no rows".to_string()))?;
        row_i64(&row, "cnt")
    }

    pub async fn attach_levels(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        items: &mut [InventoryItemDto],
        with_deleted: bool,
    ) -> Result<(), EngineError> {
        if items.is_empty() {
            return Ok(());
        }
        let ids: Vec<InventoryItemId> = items.iter().map(|i| i.id.clone()).collect();
        let unique = dedup_typed_ids(&ids);
        let del = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        let mut by_item: HashMap<String, Vec<InventoryLevelDto>> = HashMap::new();
        for chunk in unique.chunks(FILTER_CHUNK_LIMIT) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT {LEVEL_SELECT_COLS} FROM inventory_levels WHERE shop_id = ?{del} AND inventory_item_id IN ({ph}) ORDER BY location_id ASC"
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let lvl = decode_level_row(row)?;
                by_item
                    .entry(lvl.inventory_item_id.as_str().to_string())
                    .or_default()
                    .push(lvl);
            }
        }
        for item in items.iter_mut() {
            if let Some(lvls) = by_item.remove(item.id.as_str()) {
                item.location_levels = lvls;
            }
        }
        Ok(())
    }

    pub fn export_items_csv(items: &[InventoryItemDto]) -> String {
        let mut csv =
            format_csv_row(&["sku", "title", "unit_scale", "stocked", "reserved", "available"]);
        for item in items {
            let stocked: i64 = item.location_levels.iter().map(|l| l.stocked_quantity).sum();
            let reserved: i64 = item.location_levels.iter().map(|l| l.reserved_quantity).sum();
            let avail: i64 = item.location_levels.iter().map(|l| l.available_quantity).sum();
            let stocked_s = stocked.to_string();
            let reserved_s = reserved.to_string();
            let avail_s = avail.to_string();
            csv.push_str(&format_csv_row(&[
                &item.sku,
                item.title.as_deref().unwrap_or(""),
                item.unit_scale.as_str(),
                &stocked_s,
                &reserved_s,
                &avail_s,
            ]));
        }
        csv
    }
}
