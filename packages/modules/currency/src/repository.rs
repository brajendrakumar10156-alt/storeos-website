//! D1/SQLite repository layer for tenant currency settings and persisted FX quotes.

use crate::models::{CurrencyDto, CurrencyFilter, FxQuoteRecordDto, MarketPriorityTier};
use rust_decimal::Decimal;
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, PaginatedResponse, RequestContext, ShopId};
use storeos_mod_common::{
    commit_with_outbox, normalize_limit_offset, row_bool, row_i64, row_opt_str, row_str,
    row_typed_id, OutboxMutation,
};

pub const WRITE_CHUNK_SIZE: usize = 30;
const FILTER_CODE_CHUNK: usize = 40;

pub struct CurrencyRepository;

impl CurrencyRepository {
    pub async fn find_one(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        code: CurrencyCode,
        enabled_only: bool,
    ) -> Result<Option<CurrencyDto>, EngineError> {
        let mut sql = String::from(
            "SELECT shop_id, code, numeric_code, symbol, symbol_native, name, name_plural, decimal_digits, rounding_minor_units, tax_inclusive_pricing, is_enabled, is_default, is_legacy, market_tier, priority_rank, version, updated_at_ms FROM shop_currencies WHERE shop_id = ? AND code = ?",
        );
        if enabled_only {
            sql.push_str(" AND is_enabled = 1");
        }
        let opt = store
            .query_one_opt(&sql, vec![shop_id.into(), code.as_str().into()])
            .await?;
        opt.as_ref().map(parse_currency_row).transpose()
    }

    pub async fn list_and_count(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &CurrencyFilter,
        force_enabled_only: bool,
    ) -> Result<PaginatedResponse<CurrencyDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 100)?;

        let mut normalized_codes = Vec::new();
        for raw in &filter.code {
            let parsed = CurrencyCode::parse(raw)?;
            let code_str = parsed.as_str().to_string();
            if !normalized_codes.contains(&code_str) {
                normalized_codes.push(code_str);
            }
        }
        if normalized_codes.len() > FILTER_CODE_CHUNK {
            return Err(EngineError::Validation {
                code: "TOO_MANY_CURRENCY_FILTERS",
                message: format!("Currency code filter supports at most {FILTER_CODE_CHUNK} codes"),
            });
        }

        let mut where_sql = String::from("WHERE shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if force_enabled_only || filter.enabled_only == Some(true) {
            where_sql.push_str(" AND is_enabled = 1");
        } else if filter.enabled_only == Some(false) {
            where_sql.push_str(" AND is_enabled = 0");
        }
        if filter.include_legacy == Some(false) {
            where_sql.push_str(" AND is_legacy = 0");
        }
        if let Some(tier) = filter.market_tier {
            where_sql.push_str(" AND market_tier = ?");
            params.push(tier.as_str().into());
        }
        if !normalized_codes.is_empty() {
            let placeholders = vec!["?"; normalized_codes.len()].join(", ");
            where_sql.push_str(&format!(" AND code IN ({placeholders})"));
            for c in normalized_codes {
                params.push(c.into());
            }
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let escaped = escape_like_pattern(&q.to_ascii_lowercase());
            let pat = format!("%{escaped}%");
            where_sql.push_str(
                " AND (LOWER(code) LIKE ? ESCAPE '\\' OR LOWER(name) LIKE ? ESCAPE '\\' OR LOWER(symbol) LIKE ? ESCAPE '\\')",
            );
            params.push(pat.clone().into());
            params.push(pat.clone().into());
            params.push(pat.into());
        }

        let count_sql = format!("SELECT COUNT(1) AS total_count FROM shop_currencies {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total_count").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let order_clause = if filter.priority_sort {
            "ORDER BY priority_rank ASC, code ASC"
        } else {
            "ORDER BY code ASC"
        };
        let list_sql = format!(
            "SELECT shop_id, code, numeric_code, symbol, symbol_native, name, name_plural, decimal_digits, rounding_minor_units, tax_inclusive_pricing, is_enabled, is_default, is_legacy, market_tier, priority_rank, version, updated_at_ms FROM shop_currencies {where_sql} {order_clause} LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let items: Vec<CurrencyDto> = rows
            .rows
            .iter()
            .map(parse_currency_row)
            .collect::<Result<Vec<_>, _>>()?;

        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: page.into(),
            next_cursor: None,
        })
    }

    pub async fn list_fx_rates(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        base_currency: Option<CurrencyCode>,
    ) -> Result<Vec<FxQuoteRecordDto>, EngineError> {
        let (sql, params) = match base_currency {
            Some(base) => (
                "SELECT shop_id, base_currency, target_currency, to_factor_str, from_factor_str, source, expires_at_ms, updated_at_ms FROM fx_exchange_rates WHERE shop_id = ? AND base_currency = ? ORDER BY target_currency ASC",
                vec![shop_id.into(), base.as_str().into()],
            ),
            None => (
                "SELECT shop_id, base_currency, target_currency, to_factor_str, from_factor_str, source, expires_at_ms, updated_at_ms FROM fx_exchange_rates WHERE shop_id = ? ORDER BY base_currency ASC, target_currency ASC",
                vec![shop_id.into()],
            ),
        };
        let res = store.query_all(sql, params).await?;
        res.rows.iter().map(parse_fx_row).collect()
    }

    pub async fn commit_chunked_batches(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        mutation: OutboxMutation,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        if stmts.is_empty() {
            return Ok(());
        }
        let mut iter = stmts.chunks(WRITE_CHUNK_SIZE).peekable();
        while let Some(chunk) = iter.next() {
            let is_last = iter.peek().is_none();
            if is_last {
                commit_with_outbox(store, sink, ctx, chunk.to_vec(), mutation.clone(), now_ms)
                    .await?;
            } else {
                store.exec_batch_atomic(chunk.to_vec()).await?;
            }
        }
        Ok(())
    }
}

pub fn format_rounding_decimal(rounding_minor_units: u32, decimal_digits: u8) -> String {
    if rounding_minor_units == 0 {
        return "0".to_string();
    }
    let scale = 10_i128.pow(u32::from(decimal_digits));
    let whole = i128::from(rounding_minor_units) / scale;
    let frac = i128::from(rounding_minor_units) % scale;
    if decimal_digits == 0 {
        whole.to_string()
    } else {
        let width = usize::from(decimal_digits);
        format!("{whole}.{frac:0width$}")
    }
}

fn parse_currency_row(row: &Map<String, Value>) -> Result<CurrencyDto, EngineError> {
    let code = CurrencyCode::parse(&row_str(row, "code")?)?;
    let numeric_code = row_opt_str(row, "numeric_code")
        .or_else(|| code.iso_4217_numeric().map(str::to_string));
    let decimal_digits = row_i64(row, "decimal_digits")
        .ok()
        .and_then(|d| u8::try_from(d).ok())
        .filter(|d| *d <= 4)
        .unwrap_or_else(|| code.decimal_digits());
    let rounding_minor_units = row_i64(row, "rounding_minor_units")
        .ok()
        .and_then(|r| u32::try_from(r).ok())
        .unwrap_or(0);
    let tier = row_opt_str(row, "market_tier")
        .and_then(|t| MarketPriorityTier::parse(&t).ok())
        .unwrap_or(MarketPriorityTier::International);
    let priority_rank = row_i64(row, "priority_rank")
        .ok()
        .and_then(|r| u16::try_from(r).ok())
        .unwrap_or(1000);

    Ok(CurrencyDto {
        shop_id: row_typed_id(row, "shop_id")?,
        code,
        numeric_code,
        symbol: row_str(row, "symbol")?,
        symbol_native: row_opt_str(row, "symbol_native").unwrap_or_else(|| "$".to_string()),
        name: row_str(row, "name")?,
        name_plural: row_opt_str(row, "name_plural").unwrap_or_else(|| "units".to_string()),
        decimal_digits,
        rounding_minor_units,
        rounding: format_rounding_decimal(rounding_minor_units, decimal_digits),
        tax_inclusive_pricing: row_bool(row, "tax_inclusive_pricing").unwrap_or(true),
        is_enabled: row_bool(row, "is_enabled").unwrap_or(true),
        is_default: row_bool(row, "is_default").unwrap_or(false),
        is_legacy: row_bool(row, "is_legacy").unwrap_or(false),
        market_tier: tier,
        priority_rank,
        version: row_i64(row, "version").unwrap_or(1),
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn parse_fx_row(row: &Map<String, Value>) -> Result<FxQuoteRecordDto, EngineError> {
    let base_currency = CurrencyCode::parse(&row_str(row, "base_currency")?)?;
    let target_currency = CurrencyCode::parse(&row_str(row, "target_currency")?)?;
    let to_factor = Decimal::from_str(&row_str(row, "to_factor_str")?).map_err(|_| {
        EngineError::Permanent("Invalid stored FX to_factor decimal".to_string())
    })?;
    let from_factor = Decimal::from_str(&row_str(row, "from_factor_str")?).map_err(|_| {
        EngineError::Permanent("Invalid stored FX from_factor decimal".to_string())
    })?;

    Ok(FxQuoteRecordDto {
        shop_id: row_typed_id(row, "shop_id")?,
        base_currency,
        target_currency,
        to_factor,
        from_factor,
        source: row_opt_str(row, "source").unwrap_or_else(|| "manual".to_string()),
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
