//! D1 repository queries & strict row decoders for `storeos-store`.

use crate::models::{
    parse_subscription, StoreCurrencyDto, StoreDto, StoreLocaleDto, StoreMode,
    StoreOperationalStatus, UnitSystem, WeightUnit,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{CurrencyCode, EngineError, PageSize, ShopId, TypedId};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub const STORE_SELECT_COLS: &str = "*";

pub struct StoreRepository;

impl StoreRepository {
    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        with_deleted: bool,
    ) -> Result<Option<StoreDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!("SELECT {STORE_SELECT_COLS} FROM stores WHERE id = ?{deleted_clause}");
        let Some(row) = store.query_one_opt(&sql, vec![shop_id.into()]).await? else {
            return Ok(None);
        };
        Self::hydrate_store_row(store, &row).await.map(Some)
    }

    pub async fn find_by_slug(
        store: &dyn SqlStore,
        slug: &str,
    ) -> Result<Option<StoreDto>, EngineError> {
        let sql = format!(
            "SELECT {STORE_SELECT_COLS} FROM stores WHERE slug = ? AND deleted_at_ms IS NULL"
        );
        let Some(row) = store.query_one_opt(&sql, vec![slug.into()]).await? else {
            return Ok(None);
        };
        Self::hydrate_store_row(store, &row).await.map(Some)
    }

    pub async fn find_by_domain(
        store: &dyn SqlStore,
        domain: &str,
    ) -> Result<Option<StoreDto>, EngineError> {
        let sql = format!(
            "SELECT {STORE_SELECT_COLS} FROM stores WHERE LOWER(primary_domain) = LOWER(?) AND deleted_at_ms IS NULL"
        );
        let Some(row) = store.query_one_opt(&sql, vec![domain.into()]).await? else {
            return Ok(None);
        };
        Self::hydrate_store_row(store, &row).await.map(Some)
    }

    pub async fn list_stores(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        limit: PageSize,
        offset: u64,
        with_deleted: bool,
    ) -> Result<Vec<StoreDto>, EngineError> {
        let mut clauses = Vec::new();
        let mut params: Vec<SqlValue> = Vec::with_capacity(3);
        if let Some(sid) = scope_shop_id {
            clauses.push("id = ?");
            params.push(sid.into());
        }
        if !with_deleted {
            clauses.push("deleted_at_ms IS NULL");
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        params.push(i64::from(limit.get()).into());
        params.push(
            i64::try_from(offset)
                .map_err(|_| EngineError::MathOverflow)?
                .into(),
        );
        let sql = format!(
            "SELECT {STORE_SELECT_COLS} FROM stores {where_sql} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&sql, params).await?;
        Self::hydrate_store_rows_batch(store, &res.rows).await
    }

    pub async fn count_stores(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        with_deleted: bool,
    ) -> Result<u64, EngineError> {
        let mut clauses = Vec::new();
        let mut params: Vec<SqlValue> = Vec::with_capacity(1);
        if let Some(sid) = scope_shop_id {
            clauses.push("id = ?");
            params.push(sid.into());
        }
        if !with_deleted {
            clauses.push("deleted_at_ms IS NULL");
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!("SELECT COUNT(*) AS cnt FROM stores {where_sql}");
        let row = store.query_one_opt(&sql, params).await?;
        match row {
            Some(r) => u64::try_from(row_i64(&r, "cnt")?).map_err(|_| EngineError::MathOverflow),
            None => Ok(0),
        }
    }

    async fn hydrate_store_row(
        store: &dyn SqlStore,
        row: &Map<String, Value>,
    ) -> Result<StoreDto, EngineError> {
        let shop_id: ShopId = row_typed_id(row, "id")?;
        let cur_res = store
            .query_all(
                "SELECT id, currency_code, is_default FROM store_currencies WHERE shop_id = ? ORDER BY is_default DESC, currency_code ASC",
                vec![(&shop_id).into()],
            )
            .await?;
        let mut currencies = Vec::with_capacity(cur_res.rows.len());
        for r in &cur_res.rows {
            currencies.push(StoreCurrencyDto {
                id: row_typed_id(r, "id")?,
                currency_code: CurrencyCode::parse(&row_str(r, "currency_code")?)?,
                is_default: row_bool(r, "is_default")?,
            });
        }

        let loc_res = store
            .query_all(
                "SELECT * FROM store_locales WHERE shop_id = ? ORDER BY locale_code ASC",
                vec![(&shop_id).into()],
            )
            .await?;
        let mut locales = Vec::with_capacity(loc_res.rows.len());
        for r in &loc_res.rows {
            locales.push(decode_locale_row(r)?);
        }

        decode_store_from_parts(row, shop_id, currencies, locales)
    }

    pub(crate) async fn hydrate_store_rows_batch(
        store: &dyn SqlStore,
        rows: &[Map<String, Value>],
    ) -> Result<Vec<StoreDto>, EngineError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        if let [single] = rows {
            return Ok(vec![Self::hydrate_store_row(store, single).await?]);
        }

        let mut shop_ids: Vec<ShopId> = Vec::with_capacity(rows.len());
        for row in rows {
            shop_ids.push(row_typed_id(row, "id")?);
        }
        let mut cur_by_shop: HashMap<String, Vec<StoreCurrencyDto>> =
            HashMap::with_capacity(shop_ids.len());
        let mut loc_by_shop: HashMap<String, Vec<StoreLocaleDto>> =
            HashMap::with_capacity(shop_ids.len());

        for chunk in shop_ids.chunks(80) {
            let ph = vec!["?"; chunk.len()].join(", ");
            let params: Vec<SqlValue> = chunk.iter().map(Into::into).collect();
            let cur_sql = format!(
                "SELECT id, shop_id, currency_code, is_default FROM store_currencies WHERE shop_id IN ({ph}) ORDER BY is_default DESC, currency_code ASC"
            );
            for r in &store.query_all(&cur_sql, params.clone()).await?.rows {
                let sid = row_str(r, "shop_id")?;
                cur_by_shop.entry(sid).or_default().push(StoreCurrencyDto {
                    id: row_typed_id(r, "id")?,
                    currency_code: CurrencyCode::parse(&row_str(r, "currency_code")?)?,
                    is_default: row_bool(r, "is_default")?,
                });
            }

            let loc_sql = format!(
                "SELECT * FROM store_locales WHERE shop_id IN ({ph}) ORDER BY locale_code ASC"
            );
            for r in &store.query_all(&loc_sql, params).await?.rows {
                let sid = row_str(r, "shop_id")?;
                loc_by_shop.entry(sid).or_default().push(decode_locale_row(r)?);
            }
        }

        let mut out = Vec::with_capacity(rows.len());
        for (row, shop_id) in rows.iter().zip(shop_ids) {
            let key = shop_id.as_str().to_string();
            out.push(decode_store_from_parts(
                row,
                shop_id,
                cur_by_shop.remove(&key).unwrap_or_default(),
                loc_by_shop.remove(&key).unwrap_or_default(),
            )?);
        }
        Ok(out)
    }
}

fn decode_locale_row(r: &Map<String, Value>) -> Result<StoreLocaleDto, EngineError> {
    let locale_code = row_str(r, "locale_code")?;
    let display_name = row_opt_str(r, "display_name").unwrap_or_else(|| locale_code.clone());
    let url_prefix = row_opt_str(r, "url_prefix").unwrap_or_else(|| "/".to_string());
    let is_default = r.get("is_default").map(|_| row_bool(r, "is_default")).transpose()?.unwrap_or(false);
    let is_published = r.get("is_published").map(|_| row_bool(r, "is_published")).transpose()?.unwrap_or(true);
    Ok(StoreLocaleDto {
        id: row_typed_id(r, "id")?,
        locale_code,
        display_name,
        url_prefix,
        is_default,
        is_published,
    })
}

fn decode_store_from_parts(
    row: &Map<String, Value>,
    shop_id: ShopId,
    supported_currencies: Vec<StoreCurrencyDto>,
    supported_locales: Vec<StoreLocaleDto>,
) -> Result<StoreDto, EngineError> {
    let metadata = row_json_map(row, "metadata_json")?;
    let store_mode = match row_opt_str(row, "store_mode") {
        Some(ref s) => StoreMode::parse(s)?,
        None => StoreMode::default(),
    };
    let operational_status = match row_opt_str(row, "operational_status") {
        Some(ref s) => StoreOperationalStatus::parse(s)?,
        None => StoreOperationalStatus::default(),
    };
    let weight_unit = match row_opt_str(row, "weight_unit") {
        Some(ref s) => WeightUnit::parse(s)?,
        None => WeightUnit::default(),
    };
    let unit_system = match row_opt_str(row, "unit_system") {
        Some(ref s) => UnitSystem::parse(s)?,
        None => UnitSystem::default(),
    };
    Ok(StoreDto {
        id: shop_id,
        company_id: row_opt_typed_id::<_>(row, "company_id")?,
        name: row_str(row, "name")?,
        slug: row_str(row, "slug")?,
        primary_domain: row_opt_str(row, "primary_domain"),
        timezone: row_str(row, "timezone")?,
        default_country_code: row_opt_str(row, "default_country_code").unwrap_or_else(|| "IN".into()),
        default_sales_channel_id: row_opt_typed_id::<_>(row, "default_sales_channel_id")?,
        default_region_id: row_opt_typed_id::<_>(row, "default_region_id")?,
        default_location_id: row_opt_typed_id::<_>(row, "default_location_id")?,
        subscription: parse_subscription(&row_str(row, "subscription_state")?)?,
        store_mode,
        operational_status,
        weight_unit,
        unit_system,
        closed_from_ms: row_opt_i64(row, "closed_from_ms"),
        closed_to_ms: row_opt_i64(row, "closed_to_ms"),
        closure_note: row_opt_str(row, "closure_note"),
        next_order_seq: row_opt_i64(row, "next_order_seq").unwrap_or(1),
        order_id_suffix: row_opt_str(row, "order_id_suffix").unwrap_or_default(),
        metadata,
        supported_currencies,
        supported_locales,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub(crate) fn opt_text(val: &Option<String>) -> SqlValue {
    match val {
        Some(s) => SqlValue::Text(s.clone()),
        None => SqlValue::Null,
    }
}

pub(crate) fn opt_typed<Tag>(val: &Option<TypedId<Tag>>) -> SqlValue {
    match val {
        Some(id) => id.into(),
        None => SqlValue::Null,
    }
}
