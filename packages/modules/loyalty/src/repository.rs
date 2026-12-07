//! Indexed & `LIMIT`-bounded D1 queries and atomic OCC commit builders (`storeos-loyalty`).

use crate::decoders::{
    decode_account_row, decode_program_row, decode_reward_row, decode_rule_row, decode_tier_row,
};
use crate::errors::conflict_err;
use crate::models::{
    LoyaltyAccountDto, LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRuleDto, LoyaltyTierDto,
};
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, LoyaltyAccountId, LoyaltyProgramId, LoyaltyRewardId,
    LoyaltyRuleId, RequestContext, ShopId,
};
use storeos_mod_common::{commit_with_outbox, OutboxMutation};

pub struct LoyaltyRepository;

impl LoyaltyRepository {
    /// SQL-level D1/SQLite OCC abort guard checking immediately preceding `UPDATE` (`changes() = 1`).
    /// Aborts atomically via `NOT NULL constraint failed: loyalty_holds.shop_id` if `changes() == 0`.
    pub(crate) fn build_occ_abort_guard() -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO loyalty_holds (
                id, shop_id, account_id, program_id, idempotency_key, holder_type, holder_id,
                points_held, value_minor, expires_at_ms, created_at_ms, updated_at_ms
             ) SELECT NULL, NULL, '', '', '', '', '', 0, 0, 0, 0, 0 WHERE changes() = 0",
            Vec::new(),
        )
    }

    pub(crate) async fn commit_loy_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        stmts: Vec<SqlStmt>,
        mutation: OutboxMutation,
        now_ms: i64,
        conflict_msg: &str,
    ) -> Result<Vec<SqlQueryResult>, EngineError> {
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await;
        match res {
            Ok(rows) => {
                if rows.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
                    return Err(conflict_err(conflict_msg));
                }
                Ok(rows)
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("NOT NULL constraint failed")
                    || msg.contains("constraint failed")
                    || msg.contains("Conflict")
                {
                    Err(conflict_err(conflict_msg))
                } else {
                    Err(err)
                }
            }
        }
    }

    pub async fn find_program_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        program_id: &LoyaltyProgramId,
    ) -> Result<Option<LoyaltyProgramDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_programs WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), program_id.into()],
            )
            .await?;
        row.as_ref().map(decode_program_row).transpose()
    }

    pub async fn find_default_program(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        currency_code: CurrencyCode,
    ) -> Result<Option<LoyaltyProgramDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_programs
                 WHERE shop_id = ? AND currency_code = ? AND is_default = 1 AND is_active = 1 AND deleted_at_ms IS NULL
                 LIMIT 1",
                vec![shop_id.into(), currency_code.as_str().into()],
            )
            .await?;
        row.as_ref().map(decode_program_row).transpose()
    }

    pub async fn list_tiers(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        program_id: &LoyaltyProgramId,
    ) -> Result<Vec<LoyaltyTierDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_tiers
                 WHERE shop_id = ? AND program_id = ? AND deleted_at_ms IS NULL
                 ORDER BY rank_order ASC LIMIT 100",
                vec![shop_id.into(), program_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_tier_row).collect()
    }

    pub async fn list_active_rules(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        program_id: &LoyaltyProgramId,
    ) -> Result<Vec<LoyaltyRuleDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_rules
                 WHERE shop_id = ? AND program_id = ? AND is_active = 1 AND deleted_at_ms IS NULL
                 ORDER BY priority ASC LIMIT 50",
                vec![shop_id.into(), program_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_rule_row).collect()
    }

    pub async fn find_rule_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        rule_id: &LoyaltyRuleId,
    ) -> Result<Option<LoyaltyRuleDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_rules WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), rule_id.into()],
            )
            .await?;
        row.as_ref().map(decode_rule_row).transpose()
    }

    pub async fn find_reward_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        reward_id: &LoyaltyRewardId,
    ) -> Result<Option<LoyaltyRewardDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_rewards WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), reward_id.into()],
            )
            .await?;
        row.as_ref().map(decode_reward_row).transpose()
    }

    pub async fn list_rewards(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        program_id: &LoyaltyProgramId,
    ) -> Result<Vec<LoyaltyRewardDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_rewards
                 WHERE shop_id = ? AND program_id = ? AND is_active = 1 AND deleted_at_ms IS NULL
                 ORDER BY points_cost ASC LIMIT 100",
                vec![shop_id.into(), program_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_reward_row).collect()
    }

    pub async fn find_account_by_customer(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        program_id: &LoyaltyProgramId,
        customer_id: &CustomerId,
    ) -> Result<Option<LoyaltyAccountDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_accounts
                 WHERE shop_id = ? AND program_id = ? AND customer_id = ? LIMIT 1",
                vec![shop_id.into(), program_id.into(), customer_id.into()],
            )
            .await?;
        row.as_ref().map(decode_account_row).transpose()
    }

    pub async fn find_account_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &LoyaltyAccountId,
    ) -> Result<Option<LoyaltyAccountDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM loyalty_accounts WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), account_id.into()],
            )
            .await?;
        row.as_ref().map(decode_account_row).transpose()
    }

    pub async fn list_accounts_by_customer(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<LoyaltyAccountDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM loyalty_accounts WHERE shop_id = ? AND customer_id = ? LIMIT 25",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_account_row).collect()
    }
}
