//! Real in-memory SQLite store, event recorder, and atomic OCC race injector for `storeos-promotion`.
#![allow(clippy::expect_used, dead_code)]

use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::{Cell, RefCell};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    RoleId, ShopId, SubscriptionState, UserId,
};

pub struct SqliteTestStore {
    pub(crate) conn: RefCell<Connection>,
}

impl SqliteTestStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        Self {
            conn: RefCell::new(conn),
        }
    }

    pub fn table_exists(&self, table: &str) -> bool {
        let conn = self.conn.borrow();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .expect("query sqlite_master");
        count == 1
    }

    pub fn count_rows(&self, table: &str, shop_id: &ShopId) -> i64 {
        let conn = self.conn.borrow();
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE shop_id = ?1");
        conn.query_row(&sql, [shop_id.as_str()], |row| row.get(0))
            .expect("count rows")
    }
}

/// Simulates a concurrent worker exhausting the last budget or winning an OCC race mid-batch.
pub struct RaceSqlStore {
    pub inner: SqliteTestStore,
    pub pre_batch_sql: RefCell<Option<SqlStmt>>,
    pub armed: Cell<bool>,
}

impl RaceSqlStore {
    pub fn arm_once(&self, stmt: SqlStmt) {
        *self.pre_batch_sql.borrow_mut() = Some(stmt);
        self.armed.set(true);
    }
}

fn to_rusqlite_params(params: &[SqlValue]) -> Result<Vec<RusqliteValue>, EngineError> {
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        let v = match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Int(i) => RusqliteValue::Integer(*i),
            SqlValue::Real(f) => RusqliteValue::Real(*f),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Blob(bytes) => RusqliteValue::Blob(bytes.clone()),
        };
        out.push(v);
    }
    Ok(out)
}

fn map_sqlite_err(err: rusqlite::Error) -> EngineError {
    if let rusqlite::Error::SqliteFailure(inner, Some(ref msg)) = err
        && (inner.code == ErrorCode::ConstraintViolation || msg.contains("constraint failed"))
    {
        return EngineError::Conflict {
            message: msg.clone(),
        };
    }
    EngineError::Permanent(format!("SQLite test error: {err}"))
}

fn cell_to_json(cell: ValueRef<'_>) -> Result<Value, EngineError> {
    match cell {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(i) => Ok(Value::Number(i.into())),
        ValueRef::Real(f) => Number::from_f64(f)
            .map(Value::Number)
            .ok_or_else(|| EngineError::Permanent("Non-finite float".to_string())),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes)
                .map_err(|e| EngineError::Permanent(format!("UTF-8 error: {e}")))?;
            Ok(Value::String(s.to_string()))
        }
        ValueRef::Blob(bytes) => {
            let arr = bytes.iter().map(|b| Value::Number((*b).into())).collect();
            Ok(Value::Array(arr))
        }
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_rusqlite_params(params)?;
    let col_count = stmt.column_count();
    if col_count > 0 {
        let col_names: Vec<String> = (0..col_count)
            .map(|idx| stmt.column_name(idx).unwrap_or("").to_string())
            .collect();
        let mut cursor = stmt.query(params_from_iter(bound)).map_err(map_sqlite_err)?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next().map_err(map_sqlite_err)? {
            let mut map = Map::new();
            for (idx, name) in col_names.iter().enumerate() {
                let raw = row.get_ref(idx).map_err(map_sqlite_err)?;
                map.insert(name.clone(), cell_to_json(raw)?);
            }
            rows.push(map);
        }
        let cnt = u64::try_from(rows.len()).unwrap_or(0);
        Ok(SqlQueryResult {
            rows,
            rows_affected: cnt,
        })
    } else {
        let changed = stmt.execute(params_from_iter(bound)).map_err(map_sqlite_err)?;
        Ok(SqlQueryResult {
            rows: Vec::new(),
            rows_affected: changed as u64,
        })
    }
}

impl SqlStore for SqliteTestStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            exec_single_stmt(&conn, sql, &params)
        })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            SqlStmt::new(sql, params.clone()).validate()?;
            let conn = self.conn.borrow();
            let res = exec_single_stmt(&conn, sql, &params)?;
            Ok(res.rows.into_iter().next())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if stmts.len() > MAX_D1_BATCH_STATEMENTS {
                return Err(EngineError::Validation {
                    code: "D1_BATCH_TOO_LARGE",
                    message: format!("Batch exceeded D1 limit of {MAX_D1_BATCH_STATEMENTS}"),
                });
            }
            let mut conn = self.conn.borrow_mut();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let mut results = Vec::with_capacity(stmts.len());
            for s in stmts {
                s.validate()?;
                results.push(exec_single_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(results)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("sqlite-mem-promo-test".to_string())
    }
}

impl SqlStore for RaceSqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        self.inner.query_all(sql, params)
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        self.inner.query_one_opt(sql, params)
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            if self.armed.replace(false)
                && let Some(racer_stmt) = self.pre_batch_sql.borrow_mut().take()
            {
                racer_stmt.validate()?;
                let conn = self.inner.conn.borrow();
                exec_single_stmt(&conn, &racer_stmt.sql, &racer_stmt.params)?;
            }
            self.inner.exec_batch_atomic(stmts).await
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        self.inner.current_bookmark()
    }
}

#[derive(Default)]
pub struct RecordingEventSink {
    pub events: RefCell<Vec<DomainEvent>>,
}

impl EventSink for RecordingEventSink {
    fn publish<'a>(&'a self, envelope: DomainEventEnvelope) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.events.borrow_mut().push(envelope.event);
            Ok(())
        })
    }
}

pub fn owner_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id,
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["*:*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner ctx")
}

pub fn storefront_ctx(shop_id: ShopId, customer_id: Option<CustomerId>) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id,
            customer_id,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("storefront ctx")
}

pub fn sample_promo_agg(
    shop: &ShopId,
    code: &str,
    seller: Option<&str>,
    bearer: crate::models::CostBearer,
    shared_plat_bps: u16,
    calc: crate::models::CalcKind,
    val_bps: (i64, u16),
) -> crate::models::PromotionAggregate {
    use crate::models::*;
    let pid = storeos_kernel::types::PromotionId::new();
    PromotionAggregate {
        promotion: PromotionRecord {
            id: pid.clone(),
            shop_id: shop.clone(),
            seller_id: seller.map(ToString::to_string),
            campaign_id: None,
            code: Some(code.to_string()),
            promo_type: PromoType::Standard,
            status: PromoStatus::Active,
            is_automatic: true,
            is_tax_inclusive: false,
            gst_discount_mode: GstDiscountMode::PreSupplySec153a,
            lane: PromotionLane::OrderBasket,
            stacking_mode: StackingMode::Stackable,
            exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
            selection_strategy: SelectionStrategy::BestCustomerValue,
            priority: 10,
            prevent_combination: false,
            exclusion_ids: Vec::new(),
            bitmask: PromoBitmask::empty(),
            allow_fx_conversion: false,
            allow_buy_item_as_target: false,
            usage_limit: None,
            usage_claims_count: 0,
            used_count: 0,
            per_customer_limit: None,
            per_card_alias_limit: None,
            only_for_staff: false,
            skip_on_sale_items: false,
            stack_with_catalog_promos: true,
            skip_on_b2b_negotiated: false,
            block_quotes_and_rfp: true,
            payment_offer_mismatch_policy: PaymentOfferMismatchPolicy::RejectPayment,
            cost_bearer: bearer,
            shared_platform_bps: shared_plat_bps,
            shareable_path: None,
            channel_ids: Vec::new(),
            country_codes: Vec::new(),
            currency_codes: Vec::new(),
            customer_group_ids: Vec::new(),
            customer_ids: Vec::new(),
            localized_labels: Value::Null,
            schedules: Vec::new(),
            starts_at_ms: None,
            ends_at_ms: None,
            rule_ast: None,
            metadata: Value::Null,
            version: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
        },
        campaign_budget: None,
        campaign_restore_on_return: false,
        app_method: Some(PromotionAppMethodRecord {
            id: storeos_kernel::types::PromotionAppMethodId::new(),
            shop_id: shop.clone(),
            promotion_id: pid,
            calc_kind: calc,
            target_type: TargetType::Order,
            allocation: None,
            target_selection: TargetSelection::MostExpensiveFirst,
            value_minor: val_bps.0,
            rate_bps: val_bps.1,
            max_discount_minor: None,
            currency_code: Some("INR".to_string()),
            apply_every_nth: None,
            apply_to_quantity: None,
            max_quantity: None,
            buy_rules_min_quantity: None,
            first_item_value: 0,
            additional_item_value: 0,
            threshold_minor: 0,
            gift_variant_id: None,
            gift_qty: 0,
            free_shipping_override: false,
            picker_mode: PickerMode::Horizontal,
            margin_kind: None,
            margin_value: 0,
            metadata: Value::Null,
            version: 1,
        }),
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn sample_create_promo_req(
    code: &str,
    lane: crate::models::PromotionLane,
    bearer: crate::models::CostBearer,
    plat_bps: u16,
    is_tax_inclusive: bool,
    calc: crate::models::CalcKind,
    val_bps: (i64, u16),
) -> crate::models_requests::CreatePromotionFullRequest {
    use crate::models::*;
    use crate::models_requests::*;
    CreatePromotionFullRequest {
        seller_id: None,
        campaign_id: None,
        code: Some(code.to_string()),
        promo_type: if lane == PromotionLane::PaymentOffer { PromoType::PaymentOffer } else { PromoType::Standard },
        status: Some(PromoStatus::Active),
        is_automatic: lane == PromotionLane::PaymentOffer,
        is_tax_inclusive,
        gst_discount_mode: GstDiscountMode::PreSupplySec153a,
        lane,
        stacking_mode: StackingMode::Stackable,
        exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
        selection_strategy: SelectionStrategy::BestCustomerValue,
        priority: 10,
        prevent_combination: false,
        exclusion_ids: Vec::new(),
        bitmask: PromoBitmask::empty(),
        allow_fx_conversion: false,
        allow_buy_item_as_target: false,
        usage_limit: Some(100),
        per_customer_limit: None,
        per_card_alias_limit: None,
        only_for_staff: false,
        skip_on_sale_items: false,
        stack_with_catalog_promos: true,
        skip_on_b2b_negotiated: false,
        block_quotes_and_rfp: true,
        payment_offer_mismatch_policy: PaymentOfferMismatchPolicy::RejectPayment,
        cost_bearer: bearer,
        shared_platform_bps: plat_bps,
        generate_shareable_path: true,
        channel_ids: Vec::new(),
        country_codes: Vec::new(),
        currency_codes: Vec::new(),
        customer_group_ids: Vec::new(),
        customer_ids: Vec::new(),
        localized_labels: Value::Null,
        schedules: Vec::new(),
        starts_at_ms: None,
        ends_at_ms: None,
        rule_ast: None,
        app_method: Some(CreateApplicationMethodInput {
            calc_kind: calc,
            target_type: if lane == PromotionLane::PaymentOffer { TargetType::ItemsPlusShipping } else { TargetType::Order },
            allocation: None,
            target_selection: TargetSelection::MostExpensiveFirst,
            value_minor: val_bps.0,
            rate_bps: val_bps.1,
            max_discount_minor: None,
            currency_code: Some("INR".to_string()),
            apply_every_nth: None,
            apply_to_quantity: None,
            max_quantity: None,
            buy_rules_min_quantity: None,
            first_item_value: 0,
            additional_item_value: 0,
            threshold_minor: 0,
            gift_variant_id: None,
            gift_qty: 0,
            free_shipping_override: false,
            picker_mode: PickerMode::Horizontal,
            margin_kind: None,
            margin_value: 0,
            metadata: Value::Null,
        }),
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
        metadata: Value::Null,
    }
}
