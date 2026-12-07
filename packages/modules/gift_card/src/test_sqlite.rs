//! Real in-memory SQLite (`rusqlite`) store, event recorder & crypto/actor fixtures (`storeos-gift-card`).
#![allow(clippy::expect_used, dead_code)]

use crate::inputs::GiftCardCryptoConfig;
use rusqlite::types::{Value as RusqliteValue, ValueRef};
use rusqlite::{params_from_iter, Connection, ErrorCode};
use serde_json::{Map, Number, Value};
use std::cell::RefCell;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
    RoleId, SecretString, ShopId, SubscriptionState, UserId,
};
use storeos_mod_common::OUTBOX_TABLE_SQL;

pub struct SqliteTestStore {
    pub(crate) conn: RefCell<Connection>,
    pub(crate) race_pre_stmt: RefCell<Option<SqlStmt>>,
}

impl Default for SqliteTestStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SqliteTestStore {
    pub fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open sqlite");
        conn.execute_batch(OUTBOX_TABLE_SQL).expect("outbox sql");
        Self {
            conn: RefCell::new(conn),
            race_pre_stmt: RefCell::new(None),
        }
    }

    pub fn arm_race_once(&self, stmt: SqlStmt) {
        *self.race_pre_stmt.borrow_mut() = Some(stmt);
    }

    pub fn query_scalar_text(&self, sql: &str, id: &str) -> Option<String> {
        let conn = self.conn.borrow();
        conn.query_row(sql, [id], |row| row.get(0)).ok()
    }
}

fn to_params(params: &[SqlValue]) -> Vec<RusqliteValue> {
    params
        .iter()
        .map(|p| match p {
            SqlValue::Null => RusqliteValue::Null,
            SqlValue::Int(i) => RusqliteValue::Integer(*i),
            SqlValue::Real(f) => RusqliteValue::Real(*f),
            SqlValue::Text(s) => RusqliteValue::Text(s.clone()),
            SqlValue::Bool(b) => RusqliteValue::Integer(i64::from(*b)),
            SqlValue::Blob(bytes) => RusqliteValue::Blob(bytes.clone()),
        })
        .collect()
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
        ValueRef::Blob(bytes) => Ok(Value::String(hex::encode(bytes))),
    }
}

fn exec_single_stmt(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
) -> Result<SqlQueryResult, EngineError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let bound = to_params(params);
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
                    code: "BATCH_TOO_LARGE",
                    message: format!("Batch size {} exceeds {MAX_D1_BATCH_STATEMENTS}", stmts.len()),
                });
            }
            let armed = self.race_pre_stmt.borrow_mut().take();
            let mut conn = self.conn.borrow_mut();
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            if let Some(race) = armed {
                race.validate()?;
                let _ = exec_single_stmt(&tx, &race.sql, &race.params)?;
            }
            let mut out = Vec::with_capacity(stmts.len());
            for s in stmts {
                s.validate()?;
                out.push(exec_single_stmt(&tx, &s.sql, &s.params)?);
            }
            tx.commit().map_err(map_sqlite_err)?;
            Ok(out)
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("sqlite-mem-gc-test".to_string())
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
            origin: "https://brand.storeos.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("storefront ctx")
}

pub fn default_issue_input(amount_minor: i64) -> crate::inputs::IssueGiftCardInput {
    crate::inputs::IssueGiftCardInput {
        design_id: None,
        currency_code: CurrencyCode::INR,
        initial_amount_minor: amount_minor,
        quantity: 1,
        voucher_kind: crate::models::GiftCardVoucherKind::Mpv,
        spv_hsn_sac: None,
        spv_gst_rate_ppm: 0,
        spv_cess_ppm: 0,
        custom_code: None,
        pin: None,
        pending_payment_activation: false,
        deliver_at_ms: None,
        assigned_customer_id: None,
        assigned_email: None,
        recipient_name: None,
        recipient_contact: None,
        personal_message: None,
        purchased_order_id: None,
        purchased_order_item_id: None,
        purchased_cart_id: None,
        expires_at_ms: None,
        code_prefix_override: None,
        metadata: Map::new(),
    }
}

pub fn test_crypto_cfg() -> GiftCardCryptoConfig {
    GiftCardCryptoConfig {
        hmac_pepper: SecretString::new("test_pepper_32_bytes_secret_key_01".to_string()),
        master_seal_key: SecretString::new("test_seal_key_32_bytes_secret_02".to_string()),
        kdf_profile: PasswordKdfProfile::Pbkdf2Sha256,
    }
}
