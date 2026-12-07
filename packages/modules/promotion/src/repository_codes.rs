//! D1/SQLite repository for batch codes, redemptions, and usage/velocity counters (`<= 80`-param chunks).

use crate::decoders::opt_text_sql;
use crate::decoders_rules::{decode_code_batch_row, decode_promo_code_row, decode_redemption_row};
use crate::models::{
    PromotionCodeBatchRecord, PromotionCodeRecord, PromotionRedemptionRecord,
};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, PromotionCodeBatchId, PromotionId, PromotionRedemptionId, ShopId};
use storeos_mod_common::rows::row_i64;

pub struct CodeRepository;

impl CodeRepository {
    pub async fn find_code_by_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        code_hmac: &str,
    ) -> Result<Option<PromotionCodeRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, promotion_id, batch_id, code_masked, status, usage_limit,
                        usage_claims_count, used_count, held_cart_id, held_until_ms,
                        claimed_by_customer_id, used_order_id, version
                 FROM promotion_codes
                 WHERE shop_id = ? AND code_hmac = ? LIMIT 1",
                vec![shop_id.into(), code_hmac.into()],
            )
            .await?;
        row.as_ref().map(decode_promo_code_row).transpose()
    }

    pub async fn find_codes_by_hmacs(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        code_hmacs: &[String],
    ) -> Result<Vec<(String, PromotionCodeRecord)>, EngineError> {
        let rows = crate::repository_hydrate::query_in_chunks(
            store,
            "SELECT id, shop_id, promotion_id, batch_id, code_hmac, code_masked, status, usage_limit,
                    usage_claims_count, used_count, held_cart_id, held_until_ms,
                    claimed_by_customer_id, used_order_id, version
             FROM promotion_codes",
            shop_id,
            "code_hmac",
            code_hmacs,
            "",
        )
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let hmac = storeos_mod_common::rows::row_str(r, "code_hmac")?;
            out.push((hmac, decode_promo_code_row(r)?));
        }
        Ok(out)
    }

    pub async fn list_batch_codes_paginated(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        batch_id: &PromotionCodeBatchId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<PromotionCodeRecord>, EngineError> {
        let clamped_limit = limit.clamp(1, 100);
        let safe_offset = offset.max(0);
        let res = store
            .query_all(
                "SELECT id, shop_id, promotion_id, batch_id, code_masked, status, usage_limit,
                        usage_claims_count, used_count, held_cart_id, held_until_ms,
                        claimed_by_customer_id, used_order_id, version
                 FROM promotion_codes
                 WHERE shop_id = ? AND batch_id = ?
                 ORDER BY created_at_ms ASC, id ASC
                 LIMIT ? OFFSET ?",
                vec![
                    shop_id.into(),
                    batch_id.into(),
                    clamped_limit.into(),
                    safe_offset.into(),
                ],
            )
            .await?;
        res.rows.iter().map(decode_promo_code_row).collect()
    }

    pub async fn get_batch_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        batch_id: &PromotionCodeBatchId,
    ) -> Result<Option<PromotionCodeBatchRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM promotion_code_batches WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), batch_id.into()],
            )
            .await?;
        row.as_ref().map(decode_code_batch_row).transpose()
    }

    pub async fn find_redemption_by_deduction_key(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        deduction_key: &str,
    ) -> Result<Option<PromotionRedemptionRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM promotion_redemptions WHERE shop_id = ? AND deduction_key = ? LIMIT 1",
                vec![shop_id.into(), deduction_key.into()],
            )
            .await?;
        row.as_ref().map(decode_redemption_row).transpose()
    }

    pub async fn find_redemption_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        redemption_id: &PromotionRedemptionId,
    ) -> Result<Option<PromotionRedemptionRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM promotion_redemptions WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), redemption_id.into()],
            )
            .await?;
        row.as_ref().map(decode_redemption_row).transpose()
    }

    pub async fn count_customer_redemptions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        promotion_id: &PromotionId,
        customer_id: Option<&str>,
        customer_identity_hmac: Option<&str>,
    ) -> Result<i64, EngineError> {
        let row = match (customer_id, customer_identity_hmac) {
            (Some(cid), Some(ihmac)) => {
                store
                    .query_one_opt(
                        "SELECT COUNT(*) AS cnt FROM promotion_redemptions
                         WHERE shop_id = ? AND promotion_id = ? AND status IN ('CLAIMED', 'COMMITTED')
                           AND (customer_id = ? OR customer_identity_hmac = ?)",
                        vec![shop_id.into(), promotion_id.into(), cid.into(), ihmac.into()],
                    )
                    .await?
            }
            (Some(cid), None) => {
                store
                    .query_one_opt(
                        "SELECT COUNT(*) AS cnt FROM promotion_redemptions
                         WHERE shop_id = ? AND promotion_id = ? AND status IN ('CLAIMED', 'COMMITTED')
                           AND customer_id = ?",
                        vec![shop_id.into(), promotion_id.into(), cid.into()],
                    )
                    .await?
            }
            (None, Some(ihmac)) => {
                store
                    .query_one_opt(
                        "SELECT COUNT(*) AS cnt FROM promotion_redemptions
                         WHERE shop_id = ? AND promotion_id = ? AND status IN ('CLAIMED', 'COMMITTED')
                           AND customer_identity_hmac = ?",
                        vec![shop_id.into(), promotion_id.into(), ihmac.into()],
                    )
                    .await?
            }
            (None, None) => return Ok(0),
        };
        row.map(|r| row_i64(&r, "cnt")).transpose().map(|v| v.unwrap_or(0))
    }

    pub async fn count_card_alias_redemptions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        promotion_id: &PromotionId,
        card_alias_hmac: &str,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM promotion_redemptions
                 WHERE shop_id = ? AND promotion_id = ? AND card_alias_hmac = ?
                   AND status IN ('CLAIMED', 'COMMITTED')",
                vec![shop_id.into(), promotion_id.into(), card_alias_hmac.into()],
            )
            .await?;
        row.map(|r| row_i64(&r, "cnt")).transpose().map(|v| v.unwrap_or(0))
    }

    pub async fn list_redemptions_for_order_or_cart(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_or_cart_id: &str,
        order_group_id: Option<&str>,
    ) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM promotion_redemptions
                 WHERE shop_id = ? AND (order_or_cart_id = ? OR (? IS NOT NULL AND order_group_id = ?))
                 ORDER BY created_at_ms ASC",
                vec![
                    shop_id.into(),
                    order_or_cart_id.into(),
                    opt_text_sql(order_group_id),
                    SqlValue::Text(order_group_id.unwrap_or("").to_string()),
                ],
            )
            .await?;
        res.rows.iter().map(decode_redemption_row).collect()
    }
}
