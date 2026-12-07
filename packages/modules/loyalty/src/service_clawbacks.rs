//! Loyalty Order Cancellation/Return Clawback (`ALLOW_NEGATIVE_DEBT` & `BLOCK_CANCEL_IF_SPENT`,
//! Refund Restore Lots & Rolling-Window Tier Downgrade) (`storeos-loyalty`).

use crate::engine_earn_tiers::resolve_tier_for_spend;
use crate::errors::{not_found_err, val_err};
use crate::inputs::ProcessLoyaltyClawbackInput;
use crate::models::{ClawbackPolicy, LoyaltyLotSourceType, LoyaltyTxKind};
use crate::models_ops::ClawbackOutcomeDto;
use crate::repository::LoyaltyRepository;
use crate::service_views::{
    build_account_upsert_stmts, build_customer_sync_stmts_if_present, resolve_program,
    AccountUpsertState,
};
use crate::validators::DAY_MS;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, LoyaltyLotId, LoyaltySpendEventId, Paise, RequestContext,
};
use storeos_mod_common::rows::row_i64;
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{guard_write, OutboxMutation};

pub async fn process_order_clawback(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ProcessLoyaltyClawbackInput,
    now_ms: i64,
) -> Result<ClawbackOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let reason = require_non_empty(&input.reason, "INVALID_CLAWBACK_REASON", "reason", 200)?;
    if input.revoke_earned_points < 0 || input.restore_redeemed_points < 0 || input.reverse_spend_minor < 0 {
        return Err(val_err(
            "NEGATIVE_CLAWBACK_AMOUNT",
            "Clawback revoke, restore, and spend reversal values cannot be negative",
        ));
    }
    Paise(input.revoke_earned_points).validate_d1_safe()?;
    Paise(input.restore_redeemed_points).validate_d1_safe()?;
    Paise(input.reverse_spend_minor).validate_d1_safe()?;

    let program = resolve_program(store, ctx, input.program_id.as_ref(), input.currency_code).await?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let acct = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?
    .ok_or_else(|| not_found_err("loyalty_account", input.customer_id.to_string()))?;

    if LoyaltyRepository::find_tx_by_idem(store, &ctx.shop_id, &acct.id, &idem).await?.is_some() {
        return Ok(ClawbackOutcomeDto {
            account: acct,
            restored_redeemed_points: 0,
            clawed_back_earned_points: 0,
            added_debt_points: 0,
            tier_downgraded_to: None,
        });
    }

    let order_lots = LoyaltyRepository::list_lots_by_source(
        store,
        &ctx.shop_id,
        &acct.id,
        LoyaltyLotSourceType::Order,
        input.order_id.as_str(),
    )
    .await?;
    let revokable_from_lots: i64 = order_lots.iter().map(|l| l.points_remaining.max(0)).sum();
    if program.clawback_policy == ClawbackPolicy::BlockCancelIfSpent
        && revokable_from_lots < input.revoke_earned_points
    {
        return Err(val_err(
            "LOYALTY_POINTS_ALREADY_REDEEMED",
            "Earned order points were already redeemed; cancellation blocked by program policy",
        ));
    }

    let mut lot_stmts = Vec::new();
    let mut rem_revoke = input.revoke_earned_points;
    let mut revoked_from_lots = 0_i64;
    for lot in &order_lots {
        if rem_revoke == 0 {
            break;
        }
        if lot.points_remaining <= 0 {
            continue;
        }
        let take = rem_revoke.min(lot.points_remaining);
        let after = lot.points_remaining - take;
        lot_stmts.push(SqlStmt::new(
            "UPDATE loyalty_points_lots SET points_remaining = ?
             WHERE shop_id = ? AND id = ? AND points_remaining = ?",
            vec![after.into(), (&ctx.shop_id).into(), (&lot.id).into(), lot.points_remaining.into()],
        ));
        lot_stmts.push(LoyaltyRepository::build_occ_abort_guard());
        revoked_from_lots += take;
        rem_revoke -= take;
    }

    let unrecovered = input.revoke_earned_points - revoked_from_lots;
    let total_debt_obligation = acct.debt_points.checked_add(unrecovered).ok_or(EngineError::MathOverflow)?;
    let settle_from_restore = input.restore_redeemed_points.min(total_debt_obligation);
    let net_restore_lot_pts = input.restore_redeemed_points - settle_from_restore;
    let final_debt = total_debt_obligation - settle_from_restore;
    let net_added_debt = final_debt.saturating_sub(acct.debt_points);
    let final_bal = acct
        .points_balance
        .saturating_sub(revoked_from_lots)
        .checked_add(net_restore_lot_pts)
        .ok_or(EngineError::MathOverflow)?;
    let final_avail = final_bal.saturating_sub(acct.held_points).saturating_sub(final_debt).max(0);
    let next_redeemed = acct.lifetime_redeemed.saturating_sub(input.restore_redeemed_points);
    let next_lifetime_spend = acct.lifetime_spend_minor.saturating_sub(input.reverse_spend_minor);

    let window_start = program.tier_eval_window_days.map(|d| now_ms - d * DAY_MS);
    let current_rolling = LoyaltyRepository::sum_rolling_spend(store, &ctx.shop_id, &acct.id, window_start).await?;
    let mut window_deduct = 0_i64;
    if input.reverse_spend_minor > 0 {
        let orig_row = store
            .query_one_opt(
                "SELECT occurred_at_ms FROM loyalty_spend_events
                 WHERE shop_id = ? AND account_id = ? AND order_id = ? AND amount_minor > 0
                 ORDER BY occurred_at_ms DESC LIMIT 1",
                vec![(&ctx.shop_id).into(), (&acct.id).into(), (&input.order_id).into()],
            )
            .await?;
        let ev_ts = orig_row
            .as_ref()
            .and_then(|r| row_i64(r, "occurred_at_ms").ok())
            .unwrap_or(now_ms);
        if window_start.is_none_or(|ws| ev_ts >= ws) {
            window_deduct = input.reverse_spend_minor;
        }
        let sev_id = LoyaltySpendEventId::new();
        lot_stmts.push(SqlStmt::new(
            "INSERT INTO loyalty_spend_events (
                id, shop_id, account_id, program_id, order_id, currency_code,
                amount_minor, occurred_at_ms, idempotency_key
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&sev_id).into(),
                (&ctx.shop_id).into(),
                (&acct.id).into(),
                (&program.id).into(),
                (&input.order_id).into(),
                program.currency_code.as_str().into(),
                (-input.reverse_spend_minor).into(),
                ev_ts.into(),
                format!("claw:{idem}").into(),
            ],
        ));
    }

    let next_rolling = current_rolling.saturating_sub(window_deduct).max(0);
    let next_tier =
        resolve_tier_for_spend(&tiers, next_rolling, acct.current_tier_rank, program.allow_tier_downgrade);
    let downgraded_to = next_tier.as_ref().and_then(|nt| {
        if nt.rank_order < acct.current_tier_rank {
            Some(nt.slug.clone())
        } else {
            None
        }
    });

    let mut stmts = build_account_upsert_stmts(
        ctx,
        &program,
        AccountUpsertState {
            is_new: false,
            account_id: &acct.id,
            customer_id: &acct.customer_id,
            points_balance: final_bal,
            held_points: acct.held_points,
            debt_points: final_debt,
            lifetime_earned: acct.lifetime_earned,
            lifetime_redeemed: next_redeemed,
            lifetime_spend_minor: next_lifetime_spend,
            tier_id: next_tier.as_ref().map(|t| &t.id),
            tier_slug: next_tier.as_ref().map(|t| t.slug.as_str()),
            tier_rank: next_tier.as_ref().map_or(acct.current_tier_rank, |t| t.rank_order),
            expected_version: acct.version,
        },
        now_ms,
    );
    stmts.extend(lot_stmts);

    let restored_lot_id = if net_restore_lot_pts > 0 {
        let lid = LoyaltyLotId::new();
        let exp = program.point_expiry_days.map(|d| now_ms.saturating_add(d.saturating_mul(DAY_MS)));
        stmts.push(LoyaltyRepository::build_lot_insert_stmt(
            &ctx.shop_id,
            &lid,
            &acct.id,
            &program.id,
            LoyaltyLotSourceType::RefundRestore,
            Some(input.order_id.as_str()),
            net_restore_lot_pts,
            exp,
            now_ms,
        ));
        Some(lid)
    } else {
        None
    };

    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &acct.id,
        Some(&idem),
        LoyaltyTxKind::Clawback,
        net_restore_lot_pts - revoked_from_lots,
        final_bal,
        final_debt,
        restored_lot_id.as_ref(),
        None,
        Some("ORDER_CLAWBACK"),
        Some(input.order_id.as_str()),
        Some(&reason),
        now_ms,
    ));

    let sync_tier = next_tier.as_ref().map(|t| t.slug.as_str()).or(acct.current_tier_slug.as_deref());
    stmts.extend(
        build_customer_sync_stmts_if_present(store, ctx, &acct.customer_id, sync_tier, final_avail, now_ms).await?,
    );

    let mut mut_ev = OutboxMutation::named(
        "loyalty.order_clawback",
        json!({ "account_id": acct.id, "order_id": input.order_id, "debt": final_debt, "downgraded_to": downgraded_to }),
    );
    if let Some(ref slug) = downgraded_to {
        mut_ev = mut_ev.with_event(DomainEvent::LoyaltyTierChanged {
            shop_id: ctx.shop_id.clone(),
            account_id: acct.id.clone(),
            customer_id: acct.customer_id.clone(),
            new_tier_slug: slug.clone(),
        });
    }
    LoyaltyRepository::commit_loy_occ(
        store,
        sink,
        ctx,
        stmts,
        mut_ev,
        now_ms,
        "Concurrent loyalty conflict during order clawback",
    )
    .await?;

    let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", acct.id.to_string()))?;
    Ok(ClawbackOutcomeDto {
        account: updated,
        restored_redeemed_points: input.restore_redeemed_points,
        clawed_back_earned_points: input.revoke_earned_points,
        added_debt_points: net_added_debt,
        tier_downgraded_to: downgraded_to,
    })
}
