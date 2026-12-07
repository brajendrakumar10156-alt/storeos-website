//! Atomic Guest-to-Customer Loyalty Account Merge preserving Lot Expiry & Rolling Spend (`storeos-loyalty`).

use crate::engine_earn_tiers::resolve_tier_for_spend;
use crate::errors::{not_found_err, val_err};
use crate::models::{LoyaltyLotSourceType, LoyaltyTxKind};
use crate::models_ops::MergeLoyaltyOutcomeDto;
use crate::repository::LoyaltyRepository;
use crate::service_holds_burn::sweep_expired_holds_internal;
use crate::service_views::{
    base_new_account, build_account_upsert_stmts, build_customer_sync_stmts_if_present,
    resolve_program, AccountUpsertState,
};
use crate::validators::DAY_MS;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, LoyaltyLotId, LoyaltyProgramId, RequestContext};
use storeos_mod_common::{guard_write, OutboxMutation};

#[allow(clippy::too_many_arguments)]
pub async fn merge_loyalty_accounts(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    program_id: Option<&LoyaltyProgramId>,
    source_customer_id: &CustomerId,
    target_customer_id: &CustomerId,
    currency_code: CurrencyCode,
    now_ms: i64,
) -> Result<MergeLoyaltyOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "customer", "update"))?;
    if source_customer_id == target_customer_id {
        return Err(val_err(
            "SAME_CUSTOMER_MERGE",
            "source_customer_id and target_customer_id must be different",
        ));
    }
    let program = resolve_program(store, ctx, program_id, currency_code).await?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let Some(src_initial) = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        source_customer_id,
    )
    .await?
    else {
        let tgt = LoyaltyRepository::find_account_by_customer(
            store,
            &ctx.shop_id,
            &program.id,
            target_customer_id,
        )
        .await?
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, target_customer_id, &tiers, now_ms));
        return Ok(MergeLoyaltyOutcomeDto {
            target_account: tgt,
            transferred_lots: 0,
            merged_points: 0,
        });
    };

    if src_initial.held_points > 0 {
        let _ = sweep_expired_holds_internal(store, sink, ctx, Some(&src_initial.id), now_ms).await?;
    }
    let src = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &src_initial.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", src_initial.id.to_string()))?;
    if src.held_points > 0 {
        return Err(val_err(
            "SOURCE_HAS_ACTIVE_HOLDS",
            "Cannot merge source loyalty account while active checkout holds remain",
        ));
    }

    let tgt_existing = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        target_customer_id,
    )
    .await?;
    let tgt_is_new = tgt_existing.is_none();
    let tgt = tgt_existing
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, target_customer_id, &tiers, now_ms));

    let src_lots = LoyaltyRepository::list_fifo_unexpired_lots(store, &ctx.shop_id, &src.id, now_ms).await?;
    let src_unexpired_sum: i64 = src_lots.iter().map(|l| l.points_remaining).sum();
    if src_lots.len() > 28 {
        return Err(val_err(
            "TOO_MANY_MERGE_LOTS",
            "Source account has too many active lots for a single atomic merge",
        ));
    }

    let window = program.tier_eval_window_days.map(|d| now_ms - d * DAY_MS);
    let src_rolling = LoyaltyRepository::sum_rolling_spend(store, &ctx.shop_id, &src.id, window).await?;
    let tgt_rolling = if tgt_is_new {
        0
    } else {
        LoyaltyRepository::sum_rolling_spend(store, &ctx.shop_id, &tgt.id, window).await?
    };
    let merged_rolling = src_rolling.checked_add(tgt_rolling).ok_or(EngineError::MathOverflow)?;
    let next_tier =
        resolve_tier_for_spend(&tiers, merged_rolling, tgt.current_tier_rank, program.allow_tier_downgrade);

    let combined_debt = tgt.debt_points.checked_add(src.debt_points).ok_or(EngineError::MathOverflow)?;
    let settle = src_unexpired_sum.min(combined_debt);
    let mut rem_to_settle = settle;
    let final_tgt_debt = combined_debt - settle;
    let net_added_pts = src_unexpired_sum - settle;
    let final_tgt_bal = tgt.points_balance.checked_add(net_added_pts).ok_or(EngineError::MathOverflow)?;
    let final_tgt_avail = final_tgt_bal.saturating_sub(tgt.held_points).saturating_sub(final_tgt_debt).max(0);
    let final_tgt_earned = tgt.lifetime_earned.checked_add(src.lifetime_earned).ok_or(EngineError::MathOverflow)?;
    let final_tgt_redeemed = tgt.lifetime_redeemed.checked_add(src.lifetime_redeemed).ok_or(EngineError::MathOverflow)?;
    let final_tgt_spend = tgt.lifetime_spend_minor.checked_add(src.lifetime_spend_minor).ok_or(EngineError::MathOverflow)?;

    let mut stmts = build_account_upsert_stmts(
        ctx,
        &program,
        AccountUpsertState {
            is_new: false,
            account_id: &src.id,
            customer_id: &src.customer_id,
            points_balance: 0,
            held_points: 0,
            debt_points: 0,
            lifetime_earned: src.lifetime_earned,
            lifetime_redeemed: src.lifetime_redeemed,
            lifetime_spend_minor: 0,
            tier_id: src.current_tier_id.as_ref(),
            tier_slug: src.current_tier_slug.as_deref(),
            tier_rank: 0,
            expected_version: src.version,
        },
        now_ms,
    );
    stmts.extend(build_account_upsert_stmts(
        ctx,
        &program,
        AccountUpsertState {
            is_new: tgt_is_new,
            account_id: &tgt.id,
            customer_id: target_customer_id,
            points_balance: final_tgt_bal,
            held_points: tgt.held_points,
            debt_points: final_tgt_debt,
            lifetime_earned: final_tgt_earned,
            lifetime_redeemed: final_tgt_redeemed,
            lifetime_spend_minor: final_tgt_spend,
            tier_id: next_tier.as_ref().map(|t| &t.id),
            tier_slug: next_tier.as_ref().map(|t| t.slug.as_str()),
            tier_rank: next_tier.as_ref().map_or(tgt.current_tier_rank, |t| t.rank_order),
            expected_version: tgt.version,
        },
        now_ms,
    ));

    stmts.push(SqlStmt::new(
        "UPDATE loyalty_spend_events
         SET account_id = ?, idempotency_key = CASE WHEN idempotency_key IS NULL THEN NULL ELSE ('m:' || id) END
         WHERE shop_id = ? AND account_id = ?",
        vec![(&tgt.id).into(), (&ctx.shop_id).into(), (&src.id).into()],
    ));

    let mut transferred_lots = 0_i64;
    for lot in &src_lots {
        stmts.push(SqlStmt::new(
            "UPDATE loyalty_points_lots SET points_remaining = 0
             WHERE shop_id = ? AND id = ? AND points_remaining = ?",
            vec![(&ctx.shop_id).into(), (&lot.id).into(), lot.points_remaining.into()],
        ));
        stmts.push(LoyaltyRepository::build_occ_abort_guard());
        let absorb = rem_to_settle.min(lot.points_remaining);
        rem_to_settle -= absorb;
        let carry = lot.points_remaining - absorb;
        if carry > 0 {
            let new_lid = LoyaltyLotId::new();
            stmts.push(LoyaltyRepository::build_lot_insert_stmt(
                &ctx.shop_id,
                &new_lid,
                &tgt.id,
                &program.id,
                LoyaltyLotSourceType::Merge,
                Some(src.id.as_str()),
                carry,
                lot.expires_at_ms,
                now_ms,
            ));
            transferred_lots += 1;
        }
    }

    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &src.id,
        None,
        LoyaltyTxKind::Merge,
        -src_unexpired_sum,
        0,
        0,
        None,
        None,
        Some("MERGE_TO"),
        Some(target_customer_id.as_str()),
        Some("Merged into target customer account"),
        now_ms,
    ));
    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &tgt.id,
        None,
        LoyaltyTxKind::Merge,
        net_added_pts,
        final_tgt_bal,
        final_tgt_debt,
        None,
        None,
        Some("MERGE_FROM"),
        Some(source_customer_id.as_str()),
        Some("Merged from source customer account"),
        now_ms,
    ));

    let tgt_tier = next_tier.as_ref().map(|t| t.slug.as_str()).or(tgt.current_tier_slug.as_deref());
    stmts.extend(
        build_customer_sync_stmts_if_present(store, ctx, source_customer_id, None, 0, now_ms).await?,
    );
    stmts.extend(
        build_customer_sync_stmts_if_present(
            store,
            ctx,
            target_customer_id,
            tgt_tier,
            final_tgt_avail,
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
            "loyalty.accounts_merged",
            json!({ "source": source_customer_id, "target": target_customer_id, "points": net_added_pts }),
        ),
        now_ms,
        "Concurrent loyalty conflict merging customer accounts",
    )
    .await?;

    let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &tgt.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", tgt.id.to_string()))?;
    Ok(MergeLoyaltyOutcomeDto {
        target_account: updated,
        transferred_lots,
        merged_points: net_added_pts,
    })
}
