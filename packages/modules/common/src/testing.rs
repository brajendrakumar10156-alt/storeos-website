//! Programmable `StubSqlStore` and canonical `RequestContext` helpers for offline module tests.

use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use storeos_kernel::db::{PreflightSchemaGuard, SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, CustomerId, PublishableKeyId, RequestContext, RoleId, ShopId,
    SubscriptionState, UserId,
};

#[derive(Clone, Debug)]
pub struct RecordedQuery {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

/// Programmable in-memory `SqlStore` enforcing D1 bounds while replaying deterministic rows.
#[derive(Debug, Default)]
pub struct StubSqlStore {
    pub executed_batches: RefCell<Vec<Vec<SqlStmt>>>,
    pub recorded_queries: RefCell<Vec<RecordedQuery>>,
    pub query_one_responses: RefCell<VecDeque<Option<Map<String, Value>>>>,
    pub query_all_responses: RefCell<VecDeque<SqlQueryResult>>,
    pub batch_override_responses: RefCell<VecDeque<Vec<SqlQueryResult>>>,
}

impl StubSqlStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_query_one(&self, row: Option<Map<String, Value>>) {
        self.query_one_responses.borrow_mut().push_back(row);
    }

    pub fn push_query_all(&self, result: SqlQueryResult) {
        self.query_all_responses.borrow_mut().push_back(result);
    }

    pub fn push_batch_result(&self, result: Vec<SqlQueryResult>) {
        self.batch_override_responses.borrow_mut().push_back(result);
    }
}

impl SqlStore for StubSqlStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        Box::pin(async move {
            let stmt = SqlStmt::new(sql, params.clone());
            stmt.validate()?;
            self.recorded_queries.borrow_mut().push(RecordedQuery {
                sql: sql.to_string(),
                params,
            });
            Ok(self
                .query_all_responses
                .borrow_mut()
                .pop_front()
                .unwrap_or_default())
        })
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let stmt = SqlStmt::new(sql, params.clone());
            stmt.validate()?;
            self.recorded_queries.borrow_mut().push(RecordedQuery {
                sql: sql.to_string(),
                params,
            });
            Ok(self
                .query_one_responses
                .borrow_mut()
                .pop_front()
                .flatten())
        })
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        Box::pin(async move {
            for stmt in &stmts {
                stmt.validate()?;
                PreflightSchemaGuard::validate_migration_sql(&stmt.sql)?;
            }
            let count = stmts.len();
            self.executed_batches.borrow_mut().push(stmts);
            if let Some(custom) = self.batch_override_responses.borrow_mut().pop_front() {
                return Ok(custom);
            }
            Ok(vec![
                SqlQueryResult {
                    rows: vec![],
                    rows_affected: 1,
                };
                count
            ])
        })
    }

    fn current_bookmark(&self) -> Option<String> {
        Some("stub-bookmark-01".to_string())
    }
}

pub fn test_owner_ctx(shop_id: ShopId) -> RequestContext {
    let actor = Actor::MerchantMember {
        user_id: UserId::new(),
        shop_id: shop_id.clone(),
        role_id: RoleId::new(),
        is_owner: true,
        permissions: vec!["*:*".to_string()],
    };
    RequestContext::try_new(shop_id, actor, CurrencyCode::INR, SubscriptionState::Active)
        .unwrap_or_else(|_| unreachable_fallback())
}

pub fn test_customer_ctx(shop_id: ShopId, customer_id: CustomerId) -> RequestContext {
    let actor = Actor::PublishableStorefront {
        key_id: PublishableKeyId::new(),
        shop_id: shop_id.clone(),
        customer_id: Some(customer_id),
        sales_channel_id: None,
        origin: "https://shop.example.in".to_string(),
    };
    RequestContext::try_new(shop_id, actor, CurrencyCode::INR, SubscriptionState::Active)
        .unwrap_or_else(|_| unreachable_fallback())
}

fn unreachable_fallback() -> RequestContext {
    let shop = ShopId::new();
    RequestContext {
        request_id: Default::default(),
        shop_id: shop.clone(),
        actor: Actor::SystemJob {
            shop_id: Some(shop),
            job_name: "test".to_string(),
        },
        idempotency_key: None,
        transaction_id: None,
        workflow_tx_id: None,
        event_group_id: None,
        default_currency: CurrencyCode::INR,
        subscription: SubscriptionState::Active,
        resiliency: Default::default(),
        platform_permissions: None,
    }
}
