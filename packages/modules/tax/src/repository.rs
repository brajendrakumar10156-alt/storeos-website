//! D1/SQLite repositories for `tax_providers`, `tax_regions`, `tax_rates`, `tax_rate_rules`, & `tax_lines`
//! strictly enforcing `shop_id` isolation and `<= 85` bind-parameter chunking per query.

use crate::decoders::{
    decode_provider_row, decode_tax_line_row, decode_tax_rate_row, decode_tax_rate_rule_row,
    decode_tax_region_row,
};
use crate::models::{
    TaxLineDto, TaxProviderDto, TaxRateDto, TaxRateRuleDto, TaxRegionDto,
};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, ShopId, TaxRateId, TaxRegionId};

const D1_IN_CHUNK: usize = 85;

pub struct TaxRepository;

impl TaxRepository {
    pub async fn list_providers(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<TaxProviderDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, provider_id, name, is_enabled, is_system, capabilities_json,
                        config_masked_json, sealed_credentials, created_at_ms, updated_at_ms
                 FROM tax_providers
                 WHERE shop_id = ? AND deleted_at_ms IS NULL
                 ORDER BY is_system DESC, provider_id ASC",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_provider_row).collect()
    }

    pub async fn find_region_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        region_id: &TaxRegionId,
        with_deleted: bool,
    ) -> Result<Option<TaxRegionDto>, EngineError> {
        let sql = if with_deleted {
            "SELECT * FROM tax_regions WHERE shop_id = ? AND id = ? LIMIT 1"
        } else {
            "SELECT * FROM tax_regions WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        };
        let row = store
            .query_one_opt(sql, vec![shop_id.into(), region_id.into()])
            .await?;
        row.as_ref().map(decode_tax_region_row).transpose()
    }

    pub async fn list_active_regions_for_country(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        country_code: &str,
    ) -> Result<Vec<TaxRegionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tax_regions
                 WHERE shop_id = ? AND country_code = ? AND deleted_at_ms IS NULL
                 ORDER BY CASE WHEN parent_id IS NULL THEN 0 ELSE 1 END ASC, province_code ASC",
                vec![shop_id.into(), country_code.into()],
            )
            .await?;
        res.rows.iter().map(decode_tax_region_row).collect()
    }

    pub async fn list_all_regions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<TaxRegionDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tax_regions
                 WHERE shop_id = ? AND deleted_at_ms IS NULL
                 ORDER BY country_code ASC, province_code ASC, created_at_ms ASC
                 LIMIT ? OFFSET ?",
                vec![shop_id.into(), limit.into(), offset.into()],
            )
            .await?;
        res.rows.iter().map(decode_tax_region_row).collect()
    }

    pub async fn list_child_region_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        parent_id: &TaxRegionId,
    ) -> Result<Vec<TaxRegionId>, EngineError> {
        let res = store
            .query_all(
                "SELECT id FROM tax_regions WHERE shop_id = ? AND parent_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), parent_id.into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(storeos_mod_common::row_typed_id(row, "id")?);
        }
        Ok(out)
    }

    pub async fn find_rate_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rate_id: &TaxRateId,
        with_deleted: bool,
    ) -> Result<Option<TaxRateDto>, EngineError> {
        let sql = if with_deleted {
            "SELECT * FROM tax_rates WHERE shop_id = ? AND id = ? LIMIT 1"
        } else {
            "SELECT * FROM tax_rates WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        };
        let row = store
            .query_one_opt(sql, vec![shop_id.into(), rate_id.into()])
            .await?;
        row.as_ref().map(decode_tax_rate_row).transpose()
    }

    pub async fn find_rates_by_region_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        region_ids: &[TaxRegionId],
    ) -> Result<Vec<TaxRateDto>, EngineError> {
        if region_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in region_ids.chunks(D1_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT * FROM tax_rates
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND tax_region_id IN ({placeholders})
                 ORDER BY is_default DESC, code ASC"
            );
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for rid in chunk {
                params.push(rid.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                out.push(decode_tax_rate_row(row)?);
            }
        }
        Ok(out)
    }

    pub async fn find_rules_by_rate_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rate_ids: &[TaxRateId],
    ) -> Result<Vec<TaxRateRuleDto>, EngineError> {
        if rate_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in rate_ids.chunks(D1_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT * FROM tax_rate_rules
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND tax_rate_id IN ({placeholders})
                 ORDER BY reference ASC, reference_id ASC"
            );
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for rid in chunk {
                params.push(rid.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                out.push(decode_tax_rate_rule_row(row)?);
            }
        }
        Ok(out)
    }

    pub async fn list_tax_lines_for_document(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_or_cart_id: &str,
    ) -> Result<Vec<TaxLineDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tax_lines
                 WHERE shop_id = ? AND order_or_cart_id = ?
                 ORDER BY target_kind ASC, target_id ASC, created_at_ms ASC",
                vec![shop_id.into(), order_or_cart_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_tax_line_row).collect()
    }
}
