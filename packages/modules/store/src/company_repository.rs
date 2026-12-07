//! SQLite / D1 repository & decoders for `store_companies`.

use crate::company_models::StoreCompanyDto;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId, StoreCompanyId};
use storeos_mod_common::{row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_str, row_typed_id};

pub struct StoreCompanyRepository;

impl StoreCompanyRepository {
    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &StoreCompanyId,
    ) -> Result<Option<StoreCompanyDto>, EngineError> {
        let opt = store
            .query_one_opt(
                "SELECT * FROM store_companies WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        opt.map(|r| decode_company_row(&r)).transpose()
    }

    pub async fn list_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<StoreCompanyDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM store_companies WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_company_row).collect()
    }

    pub async fn count_active_stores_referencing(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        company_id: &StoreCompanyId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM stores WHERE id = ? AND company_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), company_id.into()],
            )
            .await?;
        row.map_or(Ok(0), |r| row_i64(&r, "cnt"))
    }
}

pub fn opt_text(val: Option<&str>) -> SqlValue {
    val.map_or(SqlValue::Null, Into::into)
}

pub fn decode_company_row(row: &Map<String, Value>) -> Result<StoreCompanyDto, EngineError> {
    let cur_raw = row_str(row, "reporting_currency")?;
    let m = u8::try_from(row_i64(row, "fiscal_year_start_month")?)
        .map_err(|_| EngineError::Permanent("Invalid fiscal month in store_companies".into()))?;
    let d = u8::try_from(row_i64(row, "fiscal_year_start_day")?)
        .map_err(|_| EngineError::Permanent("Invalid fiscal day in store_companies".into()))?;
    Ok(StoreCompanyDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        code: row_str(row, "code")?,
        legal_name: row_str(row, "legal_name")?,
        tax_id: row_opt_str(row, "tax_id"),
        country_code: row_str(row, "country_code")?,
        reporting_currency: CurrencyCode::parse(&cur_raw)?,
        address: row_json_map(row, "address_json").unwrap_or_default(),
        fiscal_year_start_month: m,
        fiscal_year_start_day: d,
        has_posted_transactions: row_bool(row, "has_posted_transactions")?,
        accounts_frozen_before_ms: row_opt_i64(row, "accounts_frozen_before_ms"),
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
