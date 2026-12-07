//! Loyalty 2-Phase Hold Capture (FIFO Lots) & Release (`storeos-loyalty`).

use crate::errors::{not_found_err, val_err};
use crate::models::{LoyaltyHoldDto, LoyaltyHoldStatus, LoyaltyTxKind};
use crate::repository::LoyaltyRepository;
use crate::service_holds_burn::{
    build_fifo_lot_deduction_stmts, guard_self_storefront, sweep_expired_holds_internal,
};
use crate::service_views::build_customer_sync_stmts_if_present;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, LoyaltyAccountId, LoyaltyHoldId, RequestContext};
use storeos_mod_common::{guard_write, OutboxMutation};

pub async fn capture_loyalty_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hold_id: &LoyaltyHoldId,
    now_ms: i64,
) -> Result<LoyaltyHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_loyalty", "write")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "loyalty_account", "update"))
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
    let hold = LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, hold_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_hold", hold_id.to_string()))?;
    let acct = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &hold.account_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", hold.account_id.to_string()))?;
    guard_self_storefront(ctx, &acct.customer_id, "cross_customer_capture_blocked")?;

    if hold.status == LoyaltyHoldStatus::Captured {
        return Ok(hold);
    }
    if hold.status != LoyaltyHoldStatus::Held {
        return Err(val_err(
            "HOLD_NOT_HELD",
            format!("Cannot capture loyalty hold in status {}", hold.status),
        ));
    }
    if now_ms >= hold.expires_at_ms {
        let _ = sweep_expired_holds_internal(store, sink, ctx, Some(&acct.id), now_ms).await?;
        return Err(val_err("LOYALTY_HOLD_EXPIRED", "Loyalty hold has expired"));
    }

    let lots = LoyaltyRepository::list_fifo_unexpired_lots(store, &ctx.shop_id, &acct.id, now_ms).await?;
    let burn = build_fifo_lot_deduction_stmts(&ctx.shop_id, &lots, hold.points_held, now_ms)?;
    let next_bal = acct
        .points_balance
        .checked_sub(hold.points_held)
        .ok_or_else(|| val_err("INSUFFICIENT_LOYALTY_POINTS", "Insufficient loyalty balance"))?;
    let next_held = acct
        .held_points
        .checked_sub(hold.points_held)
        .ok_or_else(|| val_err("INSUFFICIENT_HELD_POINTS", "Held points underflow"))?;
    let next_avail = next_bal.saturating_sub(next_held).saturating_sub(acct.debt_points).max(0);
    let next_redeemed = acct
        .lifetime_redeemed
        .checked_add(hold.points_held)
        .ok_or(EngineError::MathOverflow)?;

    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE loyalty_holds SET status = 'CAPTURED', version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'HELD'",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&hold.id).into(), hold.version.into()],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
        SqlStmt::new(
            "UPDATE loyalty_accounts SET
                points_balance = ?, held_points = ?, lifetime_redeemed = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND points_balance >= ? AND held_points >= ?",
            vec![
                next_bal.into(),
                next_held.into(),
                next_redeemed.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&acct.id).into(),
                acct.version.into(),
                hold.points_held.into(),
                hold.points_held.into(),
            ],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
    ];
    stmts.extend(burn.stmts);

    let mut running_bal = acct.points_balance;
    for (lot_id, taken) in &burn.lot_deltas {
        running_bal -= *taken;
        stmts.push(LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &acct.id,
            None,
            LoyaltyTxKind::Capture,
            -*taken,
            running_bal,
            acct.debt_points,
            Some(lot_id),
            Some(&hold.id),
            Some(&hold.holder_type),
            Some(&hold.holder_id),
            Some("FIFO hold capture"),
            now_ms,
        ));
    }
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
        "loyalty.hold_captured",
        json!({ "hold_id": hold.id, "points": hold.points_held, "value_minor": hold.value_minor }),
    );
    mut_ev = mut_ev.with_event(DomainEvent::LoyaltyPointsRedeemed {
        shop_id: ctx.shop_id.clone(),
        account_id: acct.id.clone(),
        customer_id: acct.customer_id.clone(),
        points: hold.points_held,
    });
    LoyaltyRepository::commit_loy_occ(
        store,
        sink,
        ctx,
        stmts,
        mut_ev,
        now_ms,
        "Concurrent conflict capturing loyalty hold",
    )
    .await?;

    LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, hold_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_hold", hold_id.to_string()))
}

pub async fn release_loyalty_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    hold_id: &LoyaltyHoldId,
    now_ms: i64,
) -> Result<LoyaltyHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_loyalty", "write")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "loyalty_account", "update"))
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
    let hold = LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, hold_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_hold", hold_id.to_string()))?;
    let acct = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &hold.account_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", hold.account_id.to_string()))?;
    guard_self_storefront(ctx, &acct.customer_id, "cross_customer_release_blocked")?;

    if matches!(hold.status, LoyaltyHoldStatus::Released | LoyaltyHoldStatus::Expired) {
        return Ok(hold);
    }
    if hold.status != LoyaltyHoldStatus::Held {
        return Err(val_err(
            "HOLD_NOT_HELD",
            format!("Cannot release loyalty hold in status {}", hold.status),
        ));
    }

    let rel = hold.points_held.min(acct.held_points).max(0);
    let next_held = acct.held_points.saturating_sub(rel);
    let next_avail = acct
        .points_balance
        .saturating_sub(next_held)
        .saturating_sub(acct.debt_points)
        .max(0);
    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE loyalty_holds SET status = 'RELEASED', version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'HELD'",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&hold.id).into(), hold.version.into()],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
        SqlStmt::new(
            "UPDATE loyalty_accounts SET held_points = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_held.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&acct.id).into(),
                acct.version.into(),
            ],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
        LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &acct.id,
            None,
            LoyaltyTxKind::Release,
            rel,
            acct.points_balance,
            acct.debt_points,
            None,
            Some(&hold.id),
            Some(&hold.holder_type),
            Some(&hold.holder_id),
            Some("Loyalty hold released"),
            now_ms,
        ),
    ];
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
        OutboxMutation::named("loyalty.hold_released", json!({ "hold_id": hold.id, "points": rel })),
        now_ms,
        "Concurrent conflict releasing loyalty hold",
    )
    .await?;

    LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, hold_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_hold", hold_id.to_string()))
}

pub async fn sweep_expired_point_lots(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    account_id: Option<&LoyaltyAccountId>,
    now_ms: i64,
) -> Result<i64, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")?;
    let _ = sweep_expired_holds_internal(store, sink, ctx, account_id, now_ms).await?;
    let expired =
        LoyaltyRepository::list_expired_lots_for_account(store, &ctx.shop_id, account_id, now_ms, 25).await?;
    let mut expired_pts_total = 0_i64;
    for lot in expired {
        let Some(acct) = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &lot.account_id).await? else {
            continue;
        };
        if acct.points_balance == 0 && acct.held_points == 0 {
            let clean_stmts = vec![
                SqlStmt::new(
                    "UPDATE loyalty_points_lots SET points_remaining = 0
                     WHERE shop_id = ? AND id = ? AND points_remaining = ?",
                    vec![(&ctx.shop_id).into(), (&lot.id).into(), lot.points_remaining.into()],
                ),
                LoyaltyRepository::build_occ_abort_guard(),
            ];
            let _ = LoyaltyRepository::commit_loy_occ(
                store, sink, ctx, clean_stmts,
                OutboxMutation::named("loyalty.lot_expired_orphan_cleared", json!({ "lot_id": lot.id })),
                now_ms, "Concurrent conflict clearing empty expired loyalty lot",
            ).await;
            continue;
        }
        let unheld_bal = acct.points_balance.saturating_sub(acct.held_points).max(0);
        let dec = lot.points_remaining.min(unheld_bal).max(0);
        if dec == 0 {
            continue;
        }
        let next_bal = acct.points_balance.saturating_sub(dec);
        let next_lot_rem = lot.points_remaining.saturating_sub(dec);
        let next_avail = next_bal.saturating_sub(acct.held_points).saturating_sub(acct.debt_points).max(0);
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE loyalty_accounts SET points_balance = MAX(held_points, points_balance - ?), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND (points_balance - held_points) >= ?",
                vec![
                    dec.into(), now_ms.into(), (&ctx.shop_id).into(), (&acct.id).into(),
                    acct.version.into(), dec.into(),
                ],
            ),
            LoyaltyRepository::build_occ_abort_guard(),
            SqlStmt::new(
                "UPDATE loyalty_points_lots SET points_remaining = ?
                 WHERE shop_id = ? AND id = ? AND points_remaining = ?",
                vec![next_lot_rem.into(), (&ctx.shop_id).into(), (&lot.id).into(), lot.points_remaining.into()],
            ),
            LoyaltyRepository::build_occ_abort_guard(),
            LoyaltyRepository::build_tx_insert_stmt(
                &ctx.shop_id, &acct.id, None, LoyaltyTxKind::Expire, -dec, next_bal, acct.debt_points,
                Some(&lot.id), None, Some("LOT_EXPIRY"), Some(lot.id.as_str()), Some("Points lot expired"), now_ms,
            ),
        ];
        stmts.extend(
            build_customer_sync_stmts_if_present(
                store, ctx, &acct.customer_id, acct.current_tier_slug.as_deref(), next_avail, now_ms,
            ).await?,
        );
        match LoyaltyRepository::commit_loy_occ(
            store, sink, ctx, stmts,
            OutboxMutation::named("loyalty.lot_expired", json!({ "lot_id": lot.id, "points": dec })),
            now_ms, "Concurrent conflict sweeping expired loyalty lot",
        ).await {
            Ok(_) => expired_pts_total = expired_pts_total.saturating_add(dec),
            Err(EngineError::Conflict { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(expired_pts_total)
}
