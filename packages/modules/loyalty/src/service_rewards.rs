//! Loyalty Catalog Reward Redemption (CheckoutCredit, CouponDiscount, FreeShipping, StoreCreditConvert).

use crate::engine_earn_tiers::apply_bps_floor;
use crate::errors::{not_found_err, val_err};
use crate::inputs::RedeemLoyaltyRewardInput;
use crate::models::{LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRewardKind, LoyaltyTxKind};
use crate::models_ops::RedeemRewardOutcomeDto;
use crate::repository::LoyaltyRepository;
use crate::service_holds_burn::{
    build_fifo_lot_deduction_stmts, build_hold_insert_stmt, guard_self_storefront,
    sweep_expired_holds_internal,
};
use crate::service_views::{build_customer_sync_stmts_if_present, effective_available_points};
use serde_json::json;
use storeos_customer::inputs::AdjustStoreCreditInput;
use storeos_customer::models::StoreCreditTxKind;
use storeos_customer::CustomerService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, LoyaltyHoldId, Paise, RequestContext};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{guard_write, OutboxMutation};

fn compute_reward_benefit_minor(
    reward: &LoyaltyRewardDto,
    order_payable_minor: Option<i64>,
) -> Result<i64, EngineError> {
    if reward.discount_bps > 0
        && let Some(payable) = order_payable_minor
    {
        if payable < 0 {
            return Err(val_err("INVALID_ORDER_TOTAL", "order_payable_minor cannot be negative"));
        }
        Paise(payable).validate_d1_safe()?;
        let pct_val = apply_bps_floor(payable, reward.discount_bps)?;
        let capped = reward.discount_cap_minor.map_or(pct_val, |c| pct_val.min(c));
        return Ok(capped.max(reward.reward_value_minor));
    }
    Ok(reward.reward_value_minor)
}

fn append_stock_decrement_if_needed(
    stmts: &mut Vec<SqlStmt>,
    ctx: &RequestContext,
    reward: &LoyaltyRewardDto,
    now_ms: i64,
) {
    if reward.stock_remaining.is_some() {
        stmts.push(SqlStmt::new(
            "UPDATE loyalty_rewards SET stock_remaining = stock_remaining - 1, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND stock_remaining > 0",
            vec![
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&reward.id).into(),
                reward.version.into(),
            ],
        ));
        stmts.push(LoyaltyRepository::build_occ_abort_guard());
    }
}

pub async fn redeem_reward(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RedeemLoyaltyRewardInput,
    now_ms: i64,
) -> Result<RedeemRewardOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_loyalty", "write")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "loyalty_account", "update"))?;
    guard_self_storefront(ctx, &input.customer_id, "cross_customer_reward_blocked")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let holder_type = require_non_empty(&input.holder_type, "INVALID_HOLDER_TYPE", "holder_type", 40)?;
    let holder_id = require_non_empty(&input.holder_id, "INVALID_HOLDER_ID", "holder_id", 128)?;

    let reward = LoyaltyRepository::find_reward_by_id(store, &ctx.shop_id, &input.reward_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_reward", input.reward_id.to_string()))?;
    let program: LoyaltyProgramDto =
        LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &reward.program_id)
            .await?
            .ok_or_else(|| not_found_err("loyalty_program", reward.program_id.to_string()))?;

    let initial_acct = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?
    .ok_or_else(|| not_found_err("loyalty_account", input.customer_id.to_string()))?;

    let benefit = compute_reward_benefit_minor(&reward, input.order_payable_minor)?;
    let is_pretax = matches!(
        reward.reward_kind,
        LoyaltyRewardKind::CouponDiscount | LoyaltyRewardKind::FreeShipping
    );

    if LoyaltyRepository::find_tx_by_idem(store, &ctx.shop_id, &initial_acct.id, &idem)
        .await?
        .is_some()
    {
        let prev_hold = LoyaltyRepository::find_hold_by_idem(store, &ctx.shop_id, &idem).await?;
        let sc_amt = if reward.reward_kind == LoyaltyRewardKind::StoreCreditConvert {
            reward.reward_value_minor
        } else {
            0
        };
        return Ok(RedeemRewardOutcomeDto {
            account: initial_acct,
            hold: prev_hold,
            reward_kind: reward.reward_kind,
            is_pretax_tax_reducing: is_pretax,
            points_spent: reward.points_cost,
            benefit_value_minor: benefit,
            discount_bps: reward.discount_bps,
            discount_cap_minor: reward.discount_cap_minor,
            store_credit_credited_minor: sc_amt,
        });
    }

    if !reward.is_active {
        return Err(val_err("REWARD_INACTIVE", "Loyalty reward is inactive"));
    }
    if reward.stock_remaining.is_some_and(|s| s <= 0) {
        return Err(val_err("REWARD_OUT_OF_STOCK", "Loyalty reward stock exhausted"));
    }
    let _ = sweep_expired_holds_internal(store, sink, ctx, Some(&initial_acct.id), now_ms).await?;
    let acct = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &initial_acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", initial_acct.id.to_string()))?;
    if acct.current_tier_rank < reward.min_tier_rank {
        return Err(val_err(
            "TIER_TOO_LOW_FOR_REWARD",
            "Customer tier rank is below reward requirement",
        ));
    }
    let unexpired_avail = effective_available_points(store, ctx, &acct, now_ms).await?;
    if unexpired_avail < reward.points_cost {
        return Err(val_err(
            "INSUFFICIENT_LOYALTY_POINTS",
            "Insufficient unexpired loyalty points for reward redemption",
        ));
    }

    if reward.reward_kind == LoyaltyRewardKind::StoreCreditConvert {
        let lots = LoyaltyRepository::list_fifo_unexpired_lots(store, &ctx.shop_id, &acct.id, now_ms).await?;
        let burn = build_fifo_lot_deduction_stmts(&ctx.shop_id, &lots, reward.points_cost, now_ms)?;
        let next_bal = acct.points_balance - reward.points_cost;
        let next_avail = next_bal
            .saturating_sub(acct.held_points)
            .saturating_sub(acct.debt_points)
            .max(0);
        let next_redeemed = acct
            .lifetime_redeemed
            .checked_add(reward.points_cost)
            .ok_or(EngineError::MathOverflow)?;

        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE loyalty_accounts SET points_balance = ?, lifetime_redeemed = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND (points_balance - held_points - debt_points) >= ?",
                vec![
                    next_bal.into(),
                    next_redeemed.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&acct.id).into(),
                    acct.version.into(),
                    reward.points_cost.into(),
                ],
            ),
            LoyaltyRepository::build_occ_abort_guard(),
        ];
        append_stock_decrement_if_needed(&mut stmts, ctx, &reward, now_ms);
        stmts.extend(burn.stmts);

        let mut run_bal = acct.points_balance;
        for (idx, (lid, take)) in burn.lot_deltas.iter().enumerate() {
            run_bal -= *take;
            let tx_idem = if idx == 0 { Some(idem.as_str()) } else { None };
            stmts.push(LoyaltyRepository::build_tx_insert_stmt(
                &ctx.shop_id,
                &acct.id,
                tx_idem,
                LoyaltyTxKind::RedeemReward,
                -*take,
                run_bal,
                acct.debt_points,
                Some(lid),
                None,
                Some("REWARD_STORE_CREDIT"),
                Some(reward.id.as_str()),
                Some(&reward.title),
                now_ms,
            ));
        }

        let (_sc_id, sc_stmts, _sc_mut, _new_sc_bal) = CustomerService::build_store_credit_stmts(
            store,
            ctx,
            &AdjustStoreCreditInput {
                customer_id: input.customer_id.clone(),
                currency_code: program.currency_code,
                tx_kind: StoreCreditTxKind::Credit,
                amount_minor: reward.reward_value_minor,
                reference_id: Some(format!("loyalty_reward:{}:{}", reward.id, idem)),
                reason: format!("Converted loyalty reward: {}", reward.title),
                expires_at_ms: None,
            },
            now_ms,
        )
        .await?;
        stmts.extend(sc_stmts);
        stmts.extend(
            build_customer_sync_stmts_if_present(
                store,
                ctx,
                &acct.customer_id,
                acct.current_tier_slug.as_deref(),
                next_avail,
                now_ms,
            )
            .await?,
        );
        let mut mut_ev = OutboxMutation::named(
            "loyalty.reward_store_credit_converted",
            json!({ "reward_id": reward.id, "points": reward.points_cost, "credit_minor": reward.reward_value_minor }),
        );
        mut_ev = mut_ev.with_event(DomainEvent::LoyaltyPointsRedeemed {
            shop_id: ctx.shop_id.clone(),
            account_id: acct.id.clone(),
            customer_id: acct.customer_id.clone(),
            points: reward.points_cost,
        });
        LoyaltyRepository::commit_loy_occ(
            store,
            sink,
            ctx,
            stmts,
            mut_ev,
            now_ms,
            "Concurrent conflict converting loyalty reward to store credit",
        )
        .await?;
        let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &acct.id)
            .await?
            .ok_or_else(|| not_found_err("loyalty_account", acct.id.to_string()))?;
        return Ok(RedeemRewardOutcomeDto {
            account: updated,
            hold: None,
            reward_kind: reward.reward_kind,
            is_pretax_tax_reducing: false,
            points_spent: reward.points_cost,
            benefit_value_minor: benefit,
            discount_bps: reward.discount_bps,
            discount_cap_minor: reward.discount_cap_minor,
            store_credit_credited_minor: reward.reward_value_minor,
        });
    }

    let next_held = acct.held_points.checked_add(reward.points_cost).ok_or(EngineError::MathOverflow)?;
    let next_avail = unexpired_avail.saturating_sub(reward.points_cost);
    let hold_id = LoyaltyHoldId::new();
    let exp_ms = now_ms.saturating_add(program.hold_ttl_ms);

    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE loyalty_accounts SET held_points = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND (points_balance - held_points - debt_points) >= ?",
            vec![
                next_held.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&acct.id).into(),
                acct.version.into(),
                reward.points_cost.into(),
            ],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
    ];
    append_stock_decrement_if_needed(&mut stmts, ctx, &reward, now_ms);
    stmts.push(build_hold_insert_stmt(
        &ctx.shop_id,
        &hold_id,
        &acct,
        Some(&reward.id),
        &idem,
        &holder_type,
        &holder_id,
        reward.points_cost,
        benefit,
        exp_ms,
        now_ms,
    ));
    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &acct.id,
        Some(&idem),
        LoyaltyTxKind::RedeemReward,
        -reward.points_cost,
        acct.points_balance,
        acct.debt_points,
        None,
        Some(&hold_id),
        Some("REWARD"),
        Some(reward.id.as_str()),
        Some(&reward.title),
        now_ms,
    ));
    stmts.extend(
        build_customer_sync_stmts_if_present(
            store,
            ctx,
            &acct.customer_id,
            acct.current_tier_slug.as_deref(),
            next_avail,
            now_ms,
        )
        .await?,
    );
    LoyaltyRepository::commit_loy_occ(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "loyalty.reward_reserved",
            json!({ "reward_id": reward.id, "hold_id": hold_id, "points": reward.points_cost }),
        ),
        now_ms,
        "Concurrent conflict reserving loyalty reward",
    )
    .await?;
    let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", acct.id.to_string()))?;
    let created_hold = LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, &hold_id).await?;
    Ok(RedeemRewardOutcomeDto {
        account: updated,
        hold: created_hold,
        reward_kind: reward.reward_kind,
        is_pretax_tax_reducing: is_pretax,
        points_spent: reward.points_cost,
        benefit_value_minor: benefit,
        discount_bps: reward.discount_bps,
        discount_cap_minor: reward.discount_cap_minor,
        store_credit_credited_minor: 0,
    })
}
