//! Stock-location holiday calendar SQL CRUD (`upsert_location_holiday`, `list_location_holidays`),
//! location SLA resolver (`compute_location_promised_edd`), and re-exported `sla_calendar` helpers.

pub use crate::sla_calendar::*;

use crate::decoders::opt_sql;
use crate::repository::StockLocationRepository;
use crate::routing_service::guard_location_read;
use crate::validators::MAX_LOCATION_NAME_LEN;
use chrono::{DateTime, Datelike, Days};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, LocationId, RequestContext, ShopId, UlidId};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, require_non_empty, row_bool,
    row_i64, row_opt_typed_id, row_str, row_typed_id, OutboxMutation,
};

const HOLIDAY_COLS: &str = "id, shop_id, stock_location_id, holiday_date_yyyymmdd, is_half_day, is_weekly_off, label, version, created_at_ms, updated_at_ms";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLocationHolidayDto {
    pub id: UlidId,
    pub shop_id: ShopId,
    pub stock_location_id: Option<LocationId>,
    pub holiday_date_yyyymmdd: i32,
    pub is_half_day: bool,
    pub is_weekly_off: bool,
    pub label: String,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StockLocationHolidayInput {
    pub stock_location_id: Option<LocationId>,
    pub holiday_date_yyyymmdd: i32,
    pub is_half_day: bool,
    pub is_weekly_off: bool,
    pub label: String,
    pub expected_version: Option<i64>,
}

pub async fn upsert_location_holiday(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: StockLocationHolidayInput,
    now_ms: i64,
) -> Result<StockLocationHolidayDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
    let _ = yyyymmdd_to_naive_date(input.holiday_date_yyyymmdd)?;
    let label = require_non_empty(
        &input.label,
        "INVALID_HOLIDAY_LABEL",
        "Holiday label",
        MAX_LOCATION_NAME_LEN,
    )?;
    if let Some(ref loc_id) = input.stock_location_id {
        let _ = StockLocationRepository::find_by_id(store, &ctx.shop_id, loc_id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: loc_id.to_string(),
            })?;
    }

    let loc_key = input
        .stock_location_id
        .as_ref()
        .map_or("__SHOP__", LocationId::as_str);
    let existing_sql = format!(
        "SELECT {HOLIDAY_COLS} FROM stock_location_holidays WHERE shop_id = ? AND COALESCE(stock_location_id, '__SHOP__') = ? AND holiday_date_yyyymmdd = ? AND deleted_at_ms IS NULL"
    );
    let existing = store
        .query_one_opt(
            &existing_sql,
            vec![
                (&ctx.shop_id).into(),
                loc_key.into(),
                i64::from(input.holiday_date_yyyymmdd).into(),
            ],
        )
        .await?;

    let mut stmts = Vec::with_capacity(2);
    let dto = if let Some(row) = existing {
        let cur = decode_holiday_row(&row)?;
        if let Some(exp) = input.expected_version
            && exp != cur.version
        {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale stock location holiday version: expected {exp}, found {}",
                    cur.version
                ),
            });
        }
        stmts.push(SqlStmt::new(
            "UPDATE stock_location_holidays SET is_half_day = ?, is_weekly_off = ?, label = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                input.is_half_day.into(),
                input.is_weekly_off.into(),
                label.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&cur.id).into(),
                cur.version.into(),
            ],
        ));
        stmts.push(SqlStmt::new(
            "INSERT INTO stock_location_holidays (id, shop_id, stock_location_id, holiday_date_yyyymmdd, is_half_day, is_weekly_off, label, created_at_ms, updated_at_ms)
             SELECT 'occ_abort', (SELECT CASE WHEN changes() = 1 THEN 'ok' ELSE NULL END), NULL, 0, 0, 0, '', 0, 0 WHERE changes() = 0",
            Vec::new(),
        ));
        StockLocationHolidayDto {
            id: cur.id,
            shop_id: cur.shop_id,
            stock_location_id: cur.stock_location_id,
            holiday_date_yyyymmdd: cur.holiday_date_yyyymmdd,
            is_half_day: input.is_half_day,
            is_weekly_off: input.is_weekly_off,
            label,
            version: cur.version.saturating_add(1),
            created_at_ms: cur.created_at_ms,
            updated_at_ms: now_ms,
        }
    } else {
        if let Some(exp) = input.expected_version
            && exp != 0
        {
            return Err(EngineError::Conflict {
                message: format!("Expected existing holiday version {exp}, none found"),
            });
        }
        let hid = UlidId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO stock_location_holidays (id, shop_id, stock_location_id, holiday_date_yyyymmdd, is_half_day, is_weekly_off, label, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&hid).into(),
                (&ctx.shop_id).into(),
                opt_sql(input.stock_location_id.as_ref().map(LocationId::as_str)),
                i64::from(input.holiday_date_yyyymmdd).into(),
                input.is_half_day.into(),
                input.is_weekly_off.into(),
                label.clone().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        StockLocationHolidayDto {
            id: hid,
            shop_id: ctx.shop_id.clone(),
            stock_location_id: input.stock_location_id,
            holiday_date_yyyymmdd: input.holiday_date_yyyymmdd,
            is_half_day: input.is_half_day,
            is_weekly_off: input.is_weekly_off,
            label,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        }
    };

    let results = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "stock_location.holiday_upserted",
            json!({
                "shop_id": ctx.shop_id,
                "holiday_id": dto.id,
                "holiday_date_yyyymmdd": dto.holiday_date_yyyymmdd
            }),
        ),
        now_ms,
    )
    .await
    .map_err(map_occ_err)?;
    if results.first().map_or(0, |r| r.rows_affected) == 0 {
        return Err(EngineError::Conflict {
            message: "Concurrent modification detected on stock location holiday".to_string(),
        });
    }
    Ok(dto)
}

pub async fn list_location_holidays(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    stock_location_id: Option<&LocationId>,
    from_yyyymmdd: Option<i32>,
    to_yyyymmdd: Option<i32>,
) -> Result<Vec<StockLocationHolidayDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "stock_location", "read")?;
    query_location_holidays_internal(
        store,
        &ctx.shop_id,
        stock_location_id,
        from_yyyymmdd,
        to_yyyymmdd,
    )
    .await
}

async fn query_location_holidays_internal(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    stock_location_id: Option<&LocationId>,
    from_yyyymmdd: Option<i32>,
    to_yyyymmdd: Option<i32>,
) -> Result<Vec<StockLocationHolidayDto>, EngineError> {
    if let Some(f) = from_yyyymmdd {
        let _ = yyyymmdd_to_naive_date(f)?;
    }
    if let Some(t) = to_yyyymmdd {
        let _ = yyyymmdd_to_naive_date(t)?;
    }
    let mut clauses = vec![
        "shop_id = ?".to_string(),
        "deleted_at_ms IS NULL".to_string(),
    ];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if let Some(loc_id) = stock_location_id {
        clauses.push("(stock_location_id IS NULL OR stock_location_id = ?)".to_string());
        params.push(loc_id.into());
    } else {
        clauses.push("stock_location_id IS NULL".to_string());
    }
    if let Some(f) = from_yyyymmdd {
        clauses.push("holiday_date_yyyymmdd >= ?".to_string());
        params.push(i64::from(f).into());
    }
    if let Some(t) = to_yyyymmdd {
        clauses.push("holiday_date_yyyymmdd <= ?".to_string());
        params.push(i64::from(t).into());
    }
    let sql = format!(
        "SELECT {HOLIDAY_COLS} FROM stock_location_holidays WHERE {} ORDER BY holiday_date_yyyymmdd ASC, CASE WHEN stock_location_id IS NULL THEN 0 ELSE 1 END ASC LIMIT 200",
        clauses.join(" AND ")
    );
    let res = store.query_all(&sql, params).await?;
    let mut out = Vec::with_capacity(res.rows.len());
    for row in &res.rows {
        out.push(decode_holiday_row(row)?);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub async fn compute_location_promised_edd(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    location_id: &LocationId,
    placed_ms: i64,
    half_day_cutoff_hour_ist: Option<u8>,
    weekly_off_mask: u8,
    min_transit_days: u16,
    max_transit_days: u16,
) -> Result<PromisedSlaWindow, EngineError> {
    guard_location_read(ctx)?;
    let loc = StockLocationRepository::find_by_id(store, &ctx.shop_id, location_id, false, false)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "stock_location".to_string(),
            id: location_id.to_string(),
        })?;
    if is_storefront_actor(&ctx.actor) && loc.is_private {
        return Err(EngineError::NotFound {
            entity: "stock_location".to_string(),
            id: location_id.to_string(),
        });
    }
    let ist = ist_offset()?;
    let placed_date = DateTime::from_timestamp_millis(placed_ms)
        .ok_or_else(|| EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: "placed_ms out of timestamp range".to_string(),
        })?
        .with_timezone(&ist)
        .date_naive();
    if !(1970..=2100).contains(&placed_date.year()) {
        return Err(EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: "placed_ms IST year must be within 1970..=2100".to_string(),
        });
    }
    let from_ymd = naive_date_to_yyyymmdd(placed_date)?;
    let end_date = placed_date
        .checked_add_days(Days::new(u64::from(MAX_HOLIDAY_LOOKAHEAD_DAYS)))
        .ok_or(EngineError::MathOverflow)?;
    let to_ymd = naive_date_to_yyyymmdd(end_date)?.min(21_001_231);

    let rows = query_location_holidays_internal(
        store,
        &ctx.shop_id,
        Some(location_id),
        Some(from_ymd),
        Some(to_ymd),
    )
    .await?;
    let rules: Vec<LocationHolidayRule> = rows
        .into_iter()
        .map(|h| LocationHolidayRule {
            holiday_date_yyyymmdd: h.holiday_date_yyyymmdd,
            is_half_day: h.is_half_day,
            is_weekly_off: h.is_weekly_off,
        })
        .collect();
    compute_promised_edd_window_with_half_day(
        placed_ms,
        loc.dispatch_cutoff_hour_ist,
        half_day_cutoff_hour_ist.unwrap_or(DEFAULT_HALF_DAY_CUTOFF_HOUR_IST),
        &rules,
        weekly_off_mask,
        min_transit_days,
        max_transit_days,
    )
}

fn decode_holiday_row(row: &Map<String, Value>) -> Result<StockLocationHolidayDto, EngineError> {
    let ymd = i32::try_from(row_i64(row, "holiday_date_yyyymmdd")?)
        .map_err(|_| EngineError::MathOverflow)?;
    let _ = yyyymmdd_to_naive_date(ymd)?;
    Ok(StockLocationHolidayDto {
        id: UlidId::parse(&row_str(row, "id")?)?,
        shop_id: row_typed_id(row, "shop_id")?,
        stock_location_id: row_opt_typed_id(row, "stock_location_id")?,
        holiday_date_yyyymmdd: ymd,
        is_half_day: row_bool(row, "is_half_day")?,
        is_weekly_off: row_bool(row, "is_weekly_off")?,
        label: row_str(row, "label")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn map_occ_err(err: EngineError) -> EngineError {
    let msg = err.to_string();
    if msg.contains("NOT NULL constraint failed") || msg.contains("constraint failed") {
        EngineError::Conflict {
            message: "Concurrent modification detected on stock location holiday".to_string(),
        }
    } else {
        err
    }
}
