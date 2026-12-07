//! D1/SQLite RMA query helpers (`returns`, `order_claims`, `order_exchanges`, 30d counter) (`storeos-order`).

use crate::decoders_ops::{
    decode_claim_image_row, decode_claim_item_row, decode_claim_row, decode_exchange_item_row,
    decode_exchange_row, decode_return_item_row, decode_return_row,
};
use crate::models_ops::{OrderClaimDto, OrderExchangeDto, ReturnDto};
use crate::repository_ops::OrderOpsRepository;
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    CustomerId, EngineError, OrderClaimId, OrderClaimItemId, OrderExchangeId, ReturnId, ShopId,
};
use storeos_mod_common::row_i64;

impl OrderOpsRepository {
    pub async fn find_return_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        return_id: &ReturnId,
    ) -> Result<Option<ReturnDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, order_version, display_id, customer_id, status, location_id, refund_method, restocking_fee_minor, refund_amount_minor, unboxing_video_b2_key, serial_returner_flagged, qc_passed, qc_notes, qc_reviewed_by, qc_reviewed_at_ms, metadata_json, version, created_at_ms, updated_at_ms
                 FROM returns WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), return_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut dto = decode_return_row(&r)?;
        let item_rows = store
            .query_all(
                "SELECT id, shop_id, return_id, order_id, item_id, reason_id, quantity, received_quantity, good_quantity, damaged_or_fraud_quantity, is_remorse_return, counted_share_bps, note, metadata_json, created_at_ms, updated_at_ms
                 FROM return_items WHERE shop_id = ? AND return_id = ? ORDER BY created_at_ms ASC",
                vec![shop_id.into(), return_id.into()],
            )
            .await?;
        for ir in &item_rows.rows {
            dto.items.push(decode_return_item_row(ir)?);
        }
        Ok(Some(dto))
    }

    pub async fn count_customer_returns_since(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        since_ms: i64,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(1) AS cnt FROM returns WHERE shop_id = ? AND customer_id = ? AND created_at_ms >= ? AND status != 'CANCELED' AND deleted_at_ms IS NULL",
                vec![shop_id.into(), customer_id.into(), since_ms.into()],
            )
            .await?;
        Ok(row.as_ref().and_then(|r| row_i64(r, "cnt").ok()).unwrap_or(0))
    }

    pub async fn find_claim_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        claim_id: &OrderClaimId,
    ) -> Result<Option<OrderClaimDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, order_version, display_id, customer_id, claim_type, status, refund_method, refund_amount_minor, unboxing_video_b2_key, return_id, metadata_json, version, created_at_ms, updated_at_ms
                 FROM order_claims WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), claim_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut dto = decode_claim_row(&r)?;
        let item_rows = store
            .query_all(
                "SELECT id, shop_id, claim_id, order_id, item_id, reason, quantity, is_additional_item, unit_price_minor, note, metadata_json, created_at_ms
                 FROM order_claim_items WHERE shop_id = ? AND claim_id = ? ORDER BY created_at_ms ASC",
                vec![shop_id.into(), claim_id.into()],
            )
            .await?;
        let img_rows = store
            .query_all(
                "SELECT ci.id, ci.shop_id, ci.claim_item_id, ci.b2_object_key, ci.url, ci.metadata_json, ci.created_at_ms
                 FROM order_claim_images ci
                 INNER JOIN order_claim_items it ON it.shop_id = ci.shop_id AND it.id = ci.claim_item_id
                 WHERE it.shop_id = ? AND it.claim_id = ? AND ci.deleted_at_ms IS NULL",
                vec![shop_id.into(), claim_id.into()],
            )
            .await?;
        let mut img_map: HashMap<OrderClaimItemId, Vec<_>> = HashMap::new();
        for im in &img_rows.rows {
            let parsed = decode_claim_image_row(im)?;
            img_map.entry(parsed.claim_item_id.clone()).or_default().push(parsed);
        }
        for ir in &item_rows.rows {
            let mut item = decode_claim_item_row(ir)?;
            if let Some(imgs) = img_map.remove(&item.id) {
                item.images = imgs;
            }
            dto.items.push(item);
        }
        Ok(Some(dto))
    }

    pub async fn list_claims_for_order(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &storeos_kernel::types::OrderId,
    ) -> Result<Vec<OrderClaimDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id FROM order_claims WHERE shop_id = ? AND order_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC",
                vec![shop_id.into(), order_id.into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            let cid = OrderClaimId::parse(&storeos_mod_common::row_str(r, "id")?)?;
            if let Some(c) = Self::find_claim_by_id(store, shop_id, &cid).await? {
                out.push(c);
            }
        }
        Ok(out)
    }

    pub async fn find_exchange_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        exchange_id: &OrderExchangeId,
    ) -> Result<Option<OrderExchangeDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, order_version, display_id, difference_due_minor, exchange_bonus_minor, allow_backorder, return_id, canceled_at_ms, metadata_json, version, created_at_ms, updated_at_ms
                 FROM order_exchanges WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), exchange_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut dto = decode_exchange_row(&r)?;
        let item_rows = store
            .query_all(
                "SELECT id, shop_id, exchange_id, order_id, item_id, quantity, unit_price_minor, note, metadata_json, created_at_ms
                 FROM order_exchange_items WHERE shop_id = ? AND exchange_id = ?",
                vec![shop_id.into(), exchange_id.into()],
            )
            .await?;
        for ir in &item_rows.rows {
            dto.additional_items.push(decode_exchange_item_row(ir)?);
        }
        Ok(Some(dto))
    }
}
