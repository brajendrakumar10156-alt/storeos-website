//! Shared Loyalty Account builders, Customer sync, Summary View & Checkout Quote (`storeos-loyalty`).

use crate::decoders::opt_str_sql;
use crate::engine_earn_tiers::compute_checkout_redemption_quote;
use crate::errors::{not_found_err, val_err};
use crate::models::{LoyaltyAccountDto, LoyaltyProgramDto, LoyaltyTierDto};
use crate::models_ops::{LoyaltyCheckoutQuoteDto, LoyaltySummaryViewDto};
use crate::repository::LoyaltyRepository;
use crate::validators::DAY_MS;
use storeos_customer::CustomerService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, LoyaltyAccountId, LoyaltyProgramId, LoyaltyTierId,
    RequestContext, ShopId,
};
use storeos_mod_common::{guard_read, is_storefront_actor, table_exists};

pub(crate) struct AccountUpsertState<'a> {
    pub is_new: bool,
    pub account_id: &'a LoyaltyAccountId,
    pub customer_id: &'a CustomerId,
    pub points_balance: i64,
    pub held_points: i64,
    pub debt_points: i64,
    pub lifetime_earned: i64,
    pub lifetime_redeemed: i64,
    pub lifetime_spend_minor: i64,
    pub tier_id: Option<&'a LoyaltyTierId>,
    pub tier_slug: Option<&'a str>,
    pub tier_rank: i64,
    pub expected_version: i64,
}

pub(crate) async fn resolve_program(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    program_id: Option<&LoyaltyProgramId>,
    currency_code: CurrencyCode,
) -> Result<LoyaltyProgramDto, EngineError> {
    if let Some(pid) = program_id {
        let p = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, pid)
            .await?
            .ok_or_else(|| not_found_err("loyalty_program", pid.to_string()))?;
        if !p.is_active {
            return Err(val_err("LOYALTY_PROGRAM_INACTIVE", "Loyalty program is inactive"));
        }
        return Ok(p);
    }
    LoyaltyRepository::find_default_program(store, &ctx.shop_id, currency_code)
        .await?
        .ok_or_else(|| {
            not_found_err(
                "default_loyalty_program",
                format!("{}:{}", ctx.shop_id, currency_code),
            )
        })
}

pub(crate) async fn build_customer_sync_stmts_if_present(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    customer_id: &CustomerId,
    tier_slug: Option<&str>,
    available_points: i64,
    now_ms: i64,
) -> Result<Vec<SqlStmt>, EngineError> {
    if !table_exists(store, "customers").await? {
        return Ok(Vec::new());
    }
    Ok(vec![CustomerService::build_sync_loyalty_summary_stmt(
        &ctx.shop_id,
        customer_id,
        tier_slug,
        available_points,
        now_ms,
    )])
}

pub(crate) fn base_new_account(
    shop_id: &ShopId,
    program: &LoyaltyProgramDto,
    customer_id: &CustomerId,
    tiers: &[LoyaltyTierDto],
    now_ms: i64,
) -> LoyaltyAccountDto {
    let base_tier = tiers.iter().min_by_key(|t| t.rank_order);
    LoyaltyAccountDto {
        id: LoyaltyAccountId::new(),
        shop_id: shop_id.clone(),
        program_id: program.id.clone(),
        customer_id: customer_id.clone(),
        currency_code: program.currency_code,
        points_balance: 0,
        held_points: 0,
        debt_points: 0,
        available_points: 0,
        lifetime_earned: 0,
        lifetime_redeemed: 0,
        lifetime_spend_minor: 0,
        current_tier_id: base_tier.map(|t| t.id.clone()),
        current_tier_slug: base_tier.map(|t| t.slug.clone()),
        current_tier_rank: base_tier.map_or(0, |t| t.rank_order),
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    }
}

pub(crate) fn build_account_upsert_stmts(
    ctx: &RequestContext,
    program: &LoyaltyProgramDto,
    st: AccountUpsertState<'_>,
    now_ms: i64,
) -> Vec<SqlStmt> {
    if st.is_new {
        vec![SqlStmt::new(
            "INSERT INTO loyalty_accounts (
                id, shop_id, program_id, customer_id, currency_code, points_balance, held_points,
                debt_points, lifetime_earned, lifetime_redeemed, lifetime_spend_minor,
                current_tier_id, current_tier_slug, current_tier_rank, version, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
            vec![
                st.account_id.into(),
                (&ctx.shop_id).into(),
                (&program.id).into(),
                st.customer_id.into(),
                program.currency_code.as_str().into(),
                st.points_balance.into(),
                st.held_points.into(),
                st.debt_points.into(),
                st.lifetime_earned.into(),
                st.lifetime_redeemed.into(),
                st.lifetime_spend_minor.into(),
                opt_str_sql(st.tier_id.map(|v| v.as_str())),
                opt_str_sql(st.tier_slug),
                st.tier_rank.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )]
    } else {
        vec![
            SqlStmt::new(
                "UPDATE loyalty_accounts SET
                    points_balance = ?, held_points = ?, debt_points = ?,
                    lifetime_earned = ?, lifetime_redeemed = ?, lifetime_spend_minor = ?,
                    current_tier_id = ?, current_tier_slug = ?, current_tier_rank = ?,
                    version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    st.points_balance.into(),
                    st.held_points.into(),
                    st.debt_points.into(),
                    st.lifetime_earned.into(),
                    st.lifetime_redeemed.into(),
                    st.lifetime_spend_minor.into(),
                    opt_str_sql(st.tier_id.map(|v| v.as_str())),
                    opt_str_sql(st.tier_slug),
                    st.tier_rank.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    st.account_id.into(),
                    st.expected_version.into(),
                ],
            ),
            LoyaltyRepository::build_occ_abort_guard(),
        ]
    }
}

pub(crate) async fn effective_available_points(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    acct: &LoyaltyAccountDto,
    now_ms: i64,
) -> Result<i64, EngineError> {
    if acct.available_points <= 0 {
        return Ok(0);
    }
    let unexpired = LoyaltyRepository::sum_unexpired_points(store, &ctx.shop_id, &acct.id, now_ms).await?;
    Ok(acct
        .points_balance
        .min(unexpired)
        .saturating_sub(acct.held_points)
        .saturating_sub(acct.debt_points)
        .max(0))
}

pub async fn get_loyalty_summary(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    program_id: Option<&LoyaltyProgramId>,
    customer_id: &CustomerId,
    currency_code: CurrencyCode,
    now_ms: i64,
) -> Result<LoyaltySummaryViewDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "store_loyalty", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "loyalty_account", "read"))?;
    if is_storefront_actor(&ctx.actor) && ctx.actor.customer_id() != Some(customer_id) {
        return Err(EngineError::Forbidden {
            resource: "store_loyalty".to_string(),
            operation: "cross_customer_read_blocked".to_string(),
        });
    }
    let program = resolve_program(store, ctx, program_id, currency_code).await?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let rules = LoyaltyRepository::list_active_rules(store, &ctx.shop_id, &program.id).await?;
    let rewards = LoyaltyRepository::list_rewards(store, &ctx.shop_id, &program.id).await?;
    let mut account = LoyaltyRepository::find_account_by_customer(store, &ctx.shop_id, &program.id, customer_id)
        .await?
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, customer_id, &tiers, now_ms));
    account.available_points = effective_available_points(store, ctx, &account, now_ms).await?;
    let rolling = if account.version == 1 && account.lifetime_spend_minor == 0 {
        0
    } else {
        LoyaltyRepository::sum_rolling_spend(
            store,
            &ctx.shop_id,
            &account.id,
            program.tier_eval_window_days.map(|d| now_ms - d * DAY_MS),
        )
        .await?
    };
    let active_tier = tiers.iter().find(|t| account.current_tier_rank == t.rank_order).cloned();
    let next_tier = tiers.iter().find(|t| t.rank_order > account.current_tier_rank).cloned();
    let needed = next_tier.as_ref().map_or(0, |nt| nt.min_spend_minor.saturating_sub(rolling).max(0));
    Ok(LoyaltySummaryViewDto {
        program,
        account,
        active_tier,
        next_tier,
        rolling_spend_minor: rolling,
        points_needed_to_next_tier_minor: needed,
        tiers,
        rules,
        rewards,
    })
}

pub async fn quote_checkout_redemption(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    program_id: Option<&LoyaltyProgramId>,
    customer_id: &CustomerId,
    currency_code: CurrencyCode,
    order_payable_minor: i64,
    now_ms: i64,
) -> Result<LoyaltyCheckoutQuoteDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "store_loyalty", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "loyalty_account", "read"))?;
    if is_storefront_actor(&ctx.actor) && ctx.actor.customer_id() != Some(customer_id) {
        return Err(EngineError::Forbidden {
            resource: "store_loyalty".to_string(),
            operation: "cross_customer_quote_blocked".to_string(),
        });
    }
    let program = resolve_program(store, ctx, program_id, currency_code).await?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let acct = LoyaltyRepository::find_account_by_customer(store, &ctx.shop_id, &program.id, customer_id)
        .await?
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, customer_id, &tiers, now_ms));
    let avail = effective_available_points(store, ctx, &acct, now_ms).await?;
    compute_checkout_redemption_quote(&program, avail, order_payable_minor)
}
