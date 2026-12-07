//! Durable OCC-guarded `TransactionStorage` backed by `workflow_executions`.

use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{BoxLocal, EngineError, ShopId, UlidId};
use storeos_kernel::workflow::storage::{TransactionCheckpoint, TransactionStorage};

pub struct SqlTransactionStorage<'a, F> {
    store: &'a dyn SqlStore,
    now_ms_fn: F,
}

impl<'a, F: Fn() -> i64> SqlTransactionStorage<'a, F> {
    pub fn new(store: &'a dyn SqlStore, now_ms_fn: F) -> Self {
        Self { store, now_ms_fn }
    }
}

impl<'a, F: Fn() -> i64 + 'a> TransactionStorage for SqlTransactionStorage<'a, F> {
    fn get<'b>(
        &'b self,
        shop_id: &'b ShopId,
        model_id: &'b str,
        transaction_id: &'b str,
    ) -> BoxLocal<'b, Option<TransactionCheckpoint>> {
        Box::pin(async move {
            let row = self
                .store
                .query_one_opt(
                    "SELECT checkpoint_json FROM workflow_executions
                     WHERE shop_id = ? AND model_id = ? AND transaction_id = ?",
                    vec![shop_id.into(), model_id.into(), transaction_id.into()],
                )
                .await?;
            let Some(map) = row else {
                return Ok(None);
            };
            let raw = map
                .get("checkpoint_json")
                .and_then(Value::as_str)
                .ok_or_else(|| EngineError::Permanent("Missing checkpoint_json column".into()))?;
            let cp: TransactionCheckpoint = serde_json::from_str(raw)
                .map_err(|e| EngineError::Permanent(format!("Invalid workflow checkpoint JSON: {e}")))?;
            Ok(Some(cp))
        })
    }

    fn save_checked<'b>(
        &'b self,
        mut checkpoint: TransactionCheckpoint,
        expected_version: u64,
    ) -> BoxLocal<'b, TransactionCheckpoint> {
        Box::pin(async move {
            let now_ms = (self.now_ms_fn)();
            let next_version = expected_version.checked_add(1).ok_or(EngineError::MathOverflow)?;
            checkpoint.version = next_version;
            let flow_state_str = serde_json::to_string(&checkpoint.flow_state)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let cp_json = serde_json::to_string(&checkpoint)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            let next_ver_i64 = i64::try_from(next_version).map_err(|_| EngineError::MathOverflow)?;
            let exp_ver_i64 =
                i64::try_from(expected_version).map_err(|_| EngineError::MathOverflow)?;

            if expected_version == 0 {
                let row_id = UlidId::new();
                self.store
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "INSERT INTO workflow_executions
                         (id, shop_id, model_id, transaction_id, flow_state, version, checkpoint_json, updated_at_ms)
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                        vec![
                            row_id.into(),
                            (&checkpoint.shop_id).into(),
                            checkpoint.model_id.as_str().into(),
                            checkpoint.transaction_id.as_str().into(),
                            flow_state_str.into(),
                            next_ver_i64.into(),
                            cp_json.into(),
                            now_ms.into(),
                        ],
                    )])
                    .await?;
                return Ok(checkpoint);
            }

            let res = self
                .store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE workflow_executions
                     SET flow_state = ?, version = ?, checkpoint_json = ?, updated_at_ms = ?
                     WHERE shop_id = ? AND model_id = ? AND transaction_id = ? AND version = ?",
                    vec![
                        flow_state_str.into(),
                        next_ver_i64.into(),
                        cp_json.into(),
                        now_ms.into(),
                        (&checkpoint.shop_id).into(),
                        checkpoint.model_id.as_str().into(),
                        checkpoint.transaction_id.as_str().into(),
                        exp_ver_i64.into(),
                    ],
                )])
                .await?;
            if res.first().is_none_or(|r| r.rows_affected != 1) {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Workflow checkpoint OCC conflict for tx '{}' expected version {expected_version}",
                        checkpoint.transaction_id
                    ),
                });
            }
            Ok(checkpoint)
        })
    }
}
