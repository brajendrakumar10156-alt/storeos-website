//! D1/SQLite repository layer for `regions`, `region_countries`, and `region_payment_providers`.

use crate::models::{
    CountryDto, CountryFilter, CountryPriorityTier, RegionDto, RegionFilter,
    RegionPaymentProviderLinkDto,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, EngineError, PaginatedResponse, RegionId, RequestContext, ShopId,
};
use storeos_mod_common::{
    commit_with_outbox, normalize_limit_offset, row_bool, row_i64, row_json_map, row_opt_i64,
    row_opt_str, row_opt_typed_id, row_str, row_typed_id, OutboxMutation,
};

pub const WRITE_CHUNK_SIZE: usize = 30;
const FILTER_CHUNK_SIZE: usize = 40;

pub struct RegionRepository;

impl RegionRepository {
    pub async fn find_active_name_conflicts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        lower_names: &[String],
        exclude_ids: &HashSet<String>,
    ) -> Result<Vec<String>, EngineError> {
        let mut conflicts = Vec::new();
        for chunk in lower_names.chunks(FILTER_CHUNK_SIZE) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT id, name FROM regions WHERE shop_id = ? AND deleted_at_ms IS NULL AND LOWER(name) IN ({placeholders})"
            );
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            for name in chunk {
                params.push(name.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in res.rows {
                let id = row_str(&row, "id")?;
                if !exclude_ids.contains(&id) {
                    conflicts.push(row_str(&row, "name")?);
                }
            }
        }
        Ok(conflicts)
    }

    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &RegionId,
        with_deleted: bool,
    ) -> Result<Option<RegionDto>, EngineError> {
        let mut sql = String::from(
            "SELECT id, shop_id, name, currency_code, automatic_taxes, is_tax_inclusive, fulfillment_providers_json, market_tier, priority_rank, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM regions WHERE shop_id = ? AND id = ?",
        );
        if !with_deleted {
            sql.push_str(" AND deleted_at_ms IS NULL");
        }
        let opt = store.query_one_opt(&sql, vec![shop_id.into(), id.into()]).await?;
        let Some(row) = opt else {
            return Ok(None);
        };
        let mut hydrated = Self::hydrate_regions(store, shop_id, vec![parse_region_row(&row)?]).await?;
        Ok(hydrated.pop())
    }

    pub async fn find_by_country_iso2(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        iso_2: &str,
    ) -> Result<Option<RegionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT r.id, r.shop_id, r.name, r.currency_code, r.automatic_taxes, r.is_tax_inclusive, r.fulfillment_providers_json, r.market_tier, r.priority_rank, r.metadata_json, r.version, r.created_at_ms, r.updated_at_ms, r.deleted_at_ms
                 FROM region_countries rc
                 INNER JOIN regions r ON r.id = rc.region_id AND r.shop_id = rc.shop_id
                 WHERE rc.shop_id = ? AND rc.iso_2 = ? AND r.deleted_at_ms IS NULL",
                vec![shop_id.into(), iso_2.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let mut hydrated = Self::hydrate_regions(store, shop_id, vec![parse_region_row(&r)?]).await?;
        Ok(hydrated.pop())
    }

    pub async fn list_and_count_regions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &RegionFilter,
        force_active_only: bool,
    ) -> Result<PaginatedResponse<RegionDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        if filter.ids.len() > FILTER_CHUNK_SIZE {
            return Err(EngineError::Validation {
                code: "TOO_MANY_REGION_FILTERS",
                message: format!("Region ID filter accepts at most {FILTER_CHUNK_SIZE} IDs"),
            });
        }

        let mut where_sql = String::from("WHERE r.shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if force_active_only || !filter.with_deleted {
            where_sql.push_str(" AND r.deleted_at_ms IS NULL");
        }
        if !filter.ids.is_empty() {
            let placeholders = vec!["?"; filter.ids.len()].join(", ");
            where_sql.push_str(&format!(" AND r.id IN ({placeholders})"));
            for id in &filter.ids {
                params.push(id.into());
            }
        }
        if let Some(name) = filter.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            where_sql.push_str(" AND LOWER(r.name) = ?");
            params.push(name.to_ascii_lowercase().into());
        }
        if let Some(curr) = filter
            .currency_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let parsed = CurrencyCode::parse(curr)?;
            where_sql.push_str(" AND r.currency_code = ?");
            params.push(parsed.as_str().into());
        }
        if let Some(auto) = filter.automatic_taxes {
            where_sql.push_str(" AND r.automatic_taxes = ?");
            params.push(auto.into());
        }
        if let Some(iso_2) = filter
            .country_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_sql.push_str(
                " AND EXISTS (SELECT 1 FROM region_countries rc WHERE rc.shop_id = r.shop_id AND rc.region_id = r.id AND rc.iso_2 = ?)",
            );
            params.push(iso_2.to_ascii_uppercase().into());
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", escape_like(&q.to_ascii_lowercase()));
            where_sql.push_str(
                " AND (LOWER(r.name) LIKE ? ESCAPE '\\' OR LOWER(r.currency_code) LIKE ? ESCAPE '\\')",
            );
            params.push(pat.clone().into());
            params.push(pat.into());
        }

        let count_sql = format!("SELECT COUNT(1) AS total_count FROM regions r {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total_count").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let order_clause = if filter.priority_sort {
            "ORDER BY r.priority_rank ASC, r.name ASC"
        } else {
            "ORDER BY r.created_at_ms ASC, r.id ASC"
        };
        let list_sql = format!(
            "SELECT r.id, r.shop_id, r.name, r.currency_code, r.automatic_taxes, r.is_tax_inclusive, r.fulfillment_providers_json, r.market_tier, r.priority_rank, r.metadata_json, r.version, r.created_at_ms, r.updated_at_ms, r.deleted_at_ms FROM regions r {where_sql} {order_clause} LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let base_items: Vec<RegionDto> = rows
            .rows
            .iter()
            .map(parse_region_row)
            .collect::<Result<Vec<_>, _>>()?;
        let items = Self::hydrate_regions(store, shop_id, base_items).await?;

        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: page.into(),
            next_cursor: None,
        })
    }

    pub async fn list_and_count_countries(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &CountryFilter,
    ) -> Result<PaginatedResponse<CountryDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 100)?;
        let mut where_sql = String::from("WHERE shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        append_in_upper(&mut where_sql, &mut params, "iso_2", &filter.iso_2, "TOO_MANY_COUNTRY_FILTERS")?;
        append_in_upper(&mut where_sql, &mut params, "iso_3", &filter.iso_3, "TOO_MANY_COUNTRY_FILTERS")?;
        append_in_upper(&mut where_sql, &mut params, "num_code", &filter.num_code, "TOO_MANY_COUNTRY_FILTERS")?;

        if let Some(region_id) = &filter.region_id {
            where_sql.push_str(" AND region_id = ?");
            params.push(region_id.into());
        }
        if filter.unassigned_only == Some(true) {
            where_sql.push_str(" AND region_id IS NULL");
        } else if filter.unassigned_only == Some(false) {
            where_sql.push_str(" AND region_id IS NOT NULL");
        }
        if let Some(tier) = filter.market_tier {
            where_sql.push_str(" AND market_tier = ?");
            params.push(tier.as_str().into());
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", escape_like(&q.to_ascii_lowercase()));
            where_sql.push_str(
                " AND (LOWER(iso_2) LIKE ? ESCAPE '\\' OR LOWER(iso_3) LIKE ? ESCAPE '\\' OR LOWER(display_name) LIKE ? ESCAPE '\\')",
            );
            params.push(pat.clone().into());
            params.push(pat.clone().into());
            params.push(pat.into());
        }

        let count_sql = format!("SELECT COUNT(1) AS total_count FROM region_countries {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total_count").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let order_clause = if filter.priority_sort {
            "ORDER BY priority_rank ASC, iso_2 ASC"
        } else {
            "ORDER BY iso_2 ASC"
        };
        let list_sql = format!(
            "SELECT shop_id, iso_2, iso_3, num_code, name, display_name, region_id, market_tier, priority_rank, metadata_json FROM region_countries {where_sql} {order_clause} LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let items = rows
            .rows
            .iter()
            .map(parse_country_row)
            .collect::<Result<Vec<_>, _>>()?;

        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: page.into(),
            next_cursor: None,
        })
    }

    pub async fn fetch_country_rows_for_codes(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        iso2_list: &[String],
    ) -> Result<Vec<CountryDto>, EngineError> {
        let mut out = Vec::with_capacity(iso2_list.len());
        for chunk in iso2_list.chunks(FILTER_CHUNK_SIZE) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT shop_id, iso_2, iso_3, num_code, name, display_name, region_id, market_tier, priority_rank, metadata_json FROM region_countries WHERE shop_id = ? AND iso_2 IN ({placeholders})"
            );
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            for code in chunk {
                params.push(code.as_str().into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                out.push(parse_country_row(row)?);
            }
        }
        Ok(out)
    }

    pub async fn hydrate_regions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mut regions: Vec<RegionDto>,
    ) -> Result<Vec<RegionDto>, EngineError> {
        if regions.is_empty() {
            return Ok(regions);
        }
        let ids: Vec<RegionId> = regions.iter().map(|r| r.id.clone()).collect();
        let mut countries_by_region: HashMap<String, Vec<CountryDto>> = HashMap::new();
        let mut providers_by_region: HashMap<String, Vec<RegionPaymentProviderLinkDto>> =
            HashMap::new();

        for chunk in ids.chunks(FILTER_CHUNK_SIZE) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            for id in chunk {
                params.push(id.into());
            }
            let c_sql = format!(
                "SELECT shop_id, iso_2, iso_3, num_code, name, display_name, region_id, market_tier, priority_rank, metadata_json
                 FROM region_countries
                 WHERE shop_id = ? AND region_id IN ({placeholders})
                 ORDER BY priority_rank ASC, iso_2 ASC"
            );
            let c_rows = store.query_all(&c_sql, params.clone()).await?;
            for row in &c_rows.rows {
                let dto = parse_country_row(row)?;
                if let Some(rid) = &dto.region_id {
                    countries_by_region
                        .entry(rid.to_string())
                        .or_default()
                        .push(dto);
                }
            }

            let p_sql = format!(
                "SELECT region_id, payment_provider_id, is_default, display_order
                 FROM region_payment_providers
                 WHERE shop_id = ? AND deleted_at_ms IS NULL AND region_id IN ({placeholders})
                 ORDER BY display_order ASC, payment_provider_id ASC"
            );
            let p_rows = store.query_all(&p_sql, params).await?;
            for row in &p_rows.rows {
                let rid = row_str(row, "region_id")?;
                let pid = row_str(row, "payment_provider_id")?;
                let is_default = row_bool(row, "is_default").unwrap_or(false);
                let display_order = row_i64(row, "display_order")
                    .ok()
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0);
                providers_by_region
                    .entry(rid)
                    .or_default()
                    .push(RegionPaymentProviderLinkDto {
                        payment_provider_id: pid,
                        is_default,
                        display_order,
                    });
            }
        }

        for reg in &mut regions {
            let key = reg.id.to_string();
            reg.countries = countries_by_region.remove(&key).unwrap_or_default();
            let links = providers_by_region.remove(&key).unwrap_or_default();
            reg.payment_providers = links
                .iter()
                .map(|l| l.payment_provider_id.clone())
                .collect();
            reg.payment_provider_links = links;
        }
        Ok(regions)
    }

    pub async fn commit_chunked_batches(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        mutation: OutboxMutation,
        now_ms: i64,
    ) -> Result<Vec<SqlQueryResult>, EngineError> {
        if stmts.is_empty() {
            return Ok(Vec::new());
        }
        let mut out_results = Vec::with_capacity(stmts.len());
        let mut iter = stmts.chunks(WRITE_CHUNK_SIZE).peekable();
        while let Some(chunk) = iter.next() {
            let is_last = iter.peek().is_none();
            if is_last {
                let mut res =
                    commit_with_outbox(store, sink, ctx, chunk.to_vec(), mutation.clone(), now_ms)
                        .await?;
                out_results.append(&mut res);
            } else {
                let mut res = store.exec_batch_atomic(chunk.to_vec()).await?;
                out_results.append(&mut res);
            }
        }
        Ok(out_results)
    }
}

fn append_in_upper(
    where_sql: &mut String,
    params: &mut Vec<SqlValue>,
    col: &str,
    items: &[String],
    err_code: &'static str,
) -> Result<(), EngineError> {
    if items.is_empty() {
        return Ok(());
    }
    if items.len() > FILTER_CHUNK_SIZE {
        return Err(EngineError::Validation {
            code: err_code,
            message: format!("Filter '{col}' supports at most {FILTER_CHUNK_SIZE} values"),
        });
    }
    let clean: Vec<String> = items
        .iter()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .collect();
    if clean.is_empty() {
        return Ok(());
    }
    let placeholders = vec!["?"; clean.len()].join(", ");
    where_sql.push_str(&format!(" AND {col} IN ({placeholders})"));
    for val in clean {
        params.push(val.into());
    }
    Ok(())
}

pub fn parse_region_row(row: &Map<String, Value>) -> Result<RegionDto, EngineError> {
    let f_json = row_opt_str(row, "fulfillment_providers_json").unwrap_or_else(|| "[]".to_string());
    let fulfillment_providers: Vec<String> = serde_json::from_str(&f_json).unwrap_or_default();
    let tier = row_opt_str(row, "market_tier")
        .and_then(|t| CountryPriorityTier::parse(&t).ok())
        .unwrap_or(CountryPriorityTier::International);
    let priority_rank = row_i64(row, "priority_rank")
        .ok()
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(1000);

    Ok(RegionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        automatic_taxes: row_bool(row, "automatic_taxes").unwrap_or(true),
        is_tax_inclusive: row_bool(row, "is_tax_inclusive").unwrap_or(true),
        countries: Vec::new(),
        payment_providers: Vec::new(),
        payment_provider_links: Vec::new(),
        fulfillment_providers,
        market_tier: tier,
        priority_rank,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version").unwrap_or(1),
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn parse_country_row(row: &Map<String, Value>) -> Result<CountryDto, EngineError> {
    let tier = row_opt_str(row, "market_tier")
        .and_then(|t| CountryPriorityTier::parse(&t).ok())
        .unwrap_or(CountryPriorityTier::International);
    let priority_rank = row_i64(row, "priority_rank")
        .ok()
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(1000);

    Ok(CountryDto {
        iso_2: row_str(row, "iso_2")?,
        iso_3: row_str(row, "iso_3")?,
        num_code: row_str(row, "num_code")?,
        name: row_str(row, "name")?,
        display_name: row_str(row, "display_name")?,
        region_id: row_opt_typed_id(row, "region_id")?,
        market_tier: tier,
        priority_rank,
        metadata: row_json_map(row, "metadata_json")?,
    })
}

fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
