//! Loyalty FIFO Lot Burn, Hold Authorization & Auto-Expiry Sweep (`storeos-loyalty`).

use crate::decoders::opt_str_sql;
use crate::engine_earn_tiers::compute_checkout_redemption_quote;
use crate::errors::{not_found_err, val_err};
use crate::inputs::AuthorizeLoyaltyHoldInput;
use crate::models::{LoyaltyAccountDto, LoyaltyHoldDto, LoyaltyPointsLotDto, LoyaltyTxKind};
use crate::repository::LoyaltyRepository;
use crate::service_views::{
    build_customer_sync_stmts_if_present, effective_available_points, resolve_program,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerId, EngineError, LoyaltyAccountId, LoyaltyHoldId, LoyaltyLotId, LoyaltyRewardId,
    Paise, RequestContext, ShopId,
};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{guard_write, is_storefront_actor, OutboxMutation};

pub(crate) struct FifoBurnPlan {
    pub stmts: Vec<SqlStmt>,
    pub lot_deltas: Vec<(LoyaltyLotId, i64)>,
}

pub(crate) fn build_fifo_lot_deduction_stmts(
    shop_id: &ShopId,
    lots_fifo: &[LoyaltyPointsLotDto],
    points_needed: i64,
    _now_ms: i64,
) -> Result<FifoBurnPlan, EngineError> {
    if points_needed <= 0 {
        return Ok(FifoBurnPlan {
            stmts: Vec::new(),
            lot_deltas: Vec::new(),
        });
    }
    let mut rem = points_needed;
    let mut stmts = Vec::new();
    let mut lot_deltas = Vec::new();
    for lot in lots_fifo {
        if rem == 0 {
            break;
        }
        if lot.points_remaining <= 0 {
            continue;
        }
        let take = rem.min(lot.points_remaining);
        let after = lot.points_remaining - take;
        stmts.push(SqlStmt::new(
            "UPDATE loyalty_points_lots SET points_remaining = ?
             WHERE shop_id = ? AND id = ? AND points_remaining = ?",
            vec![
                after.into(),
                shop_id.into(),
                (&lot.id).into(),
                lot.points_remaining.into(),
            ],
        ));
        stmts.push(LoyaltyRepository::build_occ_abort_guard());
        lot_deltas.push((lot.id.clone(), take));
        rem -= take;
    }
    if rem > 0 {
        return Err(val_err(
            "INSUFFICIENT_UNEXPIRED_POINTS",
            format!("Insufficient unexpired FIFO point lots: short by {rem} points"),
        ));
    }
    if lot_deltas.len() > 28 {
        return Err(val_err(
            "TOO_MANY_FIFO_LOTS",
            "Redemption spans too many point lots for a single atomic D1 batch",
        ));
    }
    Ok(FifoBurnPlan { stmts, lot_deltas })
}

pub(crate) async fn sweep_expired_holds_internal(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    account_id: Option<&LoyaltyAccountId>,
    now_ms: i64,
) -> Result<i64, EngineError> {
    let expired =
        LoyaltyRepository::list_expired_holds(store, &ctx.shop_id, account_id, now_ms, 25).await?;
    let mut total_released = 0_i64;
    for hold in expired {
        let Some(acct) = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &hold.account_id).await?
        else {
            continue;
        };
        let rel = hold.points_held.min(acct.held_points).max(0);
        let next_held = acct.held_points.saturating_sub(rel);
        let next_avail = acct
            .points_balance
            .saturating_sub(next_held)
            .saturating_sub(acct.debt_points)
            .max(0);
        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE loyalty_holds SET status = 'EXPIRED', version = version + 1, updated_at_ms = ?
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
                Some("HOLD_EXPIRED"),
                Some(hold.id.as_str()),
                Some("Expired loyalty hold auto-released"),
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
        match LoyaltyRepository::commit_loy_occ(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "loyalty.hold_expired",
                json!({ "hold_id": hold.id, "points_released": rel }),
            ),
            now_ms,
            "Concurrent conflict expiring loyalty hold",
        )
        .await
        {
            Ok(_) => total_released = total_released.saturating_add(rel),
            Err(EngineError::Conflict { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total_released)
}

pub(crate) fn guard_self_storefront(
    ctx: &RequestContext,
    customer_id: &CustomerId,
    op: &str,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) && ctx.actor.customer_id() != Some(customer_id) {
        return Err(EngineError::Forbidden {
            resource: "store_loyalty".to_string(),
            operation: op.to_string(),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_hold_insert_stmt(
    shop_id: &ShopId,
    hold_id: &LoyaltyHoldId,
    acct: &LoyaltyAccountDto,
    reward_id: Option<&LoyaltyRewardId>,
    idem: &str,
    holder_type: &str,
    holder_id: &str,
    points_held: i64,
    value_minor: i64,
    exp_ms: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO loyalty_holds (
            id, shop_id, account_id, program_id, reward_id, idempotency_key, holder_type, holder_id,
            points_held, value_minor, status, expires_at_ms, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'HELD', ?, 1, ?, ?)",
        vec![
            hold_id.into(),
            shop_id.into(),
            (&acct.id).into(),
            (&acct.program_id).into(),
            opt_str_sql(reward_id.map(|r| r.as_str())),
            idem.into(),
            holder_type.into(),
            holder_id.into(),
            points_held.into(),
            value_minor.into(),
            exp_ms.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

pub async fn authorize_loyalty_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AuthorizeLoyaltyHoldInput,
    now_ms: i64,
) -> Result<LoyaltyHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_loyalty", "write")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "loyalty_account", "update"))?;
    guard_self_storefront(ctx, &input.customer_id, "cross_customer_hold_blocked")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let holder_type = require_non_empty(&input.holder_type, "INVALID_HOLDER_TYPE", "holder_type", 40)?;
    let holder_id = require_non_empty(&input.holder_id, "INVALID_HOLDER_ID", "holder_id", 128)?;
    if input.points_requested <= 0 || input.order_payable_minor <= 0 {
        return Err(val_err(
            "INVALID_HOLD_REQUEST",
            "points_requested and order_payable_minor must be > 0",
        ));
    }
    Paise(input.points_requested).validate_d1_safe()?;
    Paise(input.order_payable_minor).validate_d1_safe()?;

    if let Some(prev) = LoyaltyRepository::find_hold_by_idem(store, &ctx.shop_id, &idem).await? {
        if let Some(prev_acct) = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &prev.account_id).await?
            && prev_acct.customer_id != input.customer_id
        {
            return Err(EngineError::Forbidden {
                resource: "store_loyalty".to_string(),
                operation: "idempotency_key_customer_mismatch".to_string(),
            });
        }
        return Ok(prev);
    }

    let program = resolve_program(store, ctx, input.program_id.as_ref(), input.currency_code).await?;
    if program.currency_code != input.currency_code {
        return Err(val_err(
            "LOYALTY_CURRENCY_MISMATCH",
            "Hold currency does not match loyalty program currency",
        ));
    }
    let initial_acct = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?
    .ok_or_else(|| not_found_err("loyalty_account", input.customer_id.to_string()))?;

    let _ = sweep_expired_holds_internal(store, sink, ctx, Some(&initial_acct.id), now_ms).await?;
    let acct = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &initial_acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", initial_acct.id.to_string()))?;

    let ttl = input.ttl_ms_override.unwrap_or(program.hold_ttl_ms);
    if !(60_000..=86_400_000).contains(&ttl) {
        return Err(val_err("INVALID_HOLD_TTL", "hold_ttl_ms must be 60s..=24h"));
    }
    if input.points_requested < program.min_redeem_points {
        return Err(val_err(
            "BELOW_MIN_REDEEM_POINTS",
            format!("Minimum redeemable points is {}", program.min_redeem_points),
        ));
    }
    let unexpired_avail = effective_available_points(store, ctx, &acct, now_ms).await?;
    if input.points_requested > unexpired_avail {
        return Err(val_err(
            "INSUFFICIENT_LOYALTY_POINTS",
            "Requested points exceed available unexpired points balance",
        ));
    }
    let quote = compute_checkout_redemption_quote(&program, unexpired_avail, input.order_payable_minor)?;
    if input.points_requested > quote.max_redeemable_points_for_order {
        return Err(val_err(
            "EXCEEDS_MAX_REDEEM_CAP",
            format!(
                "Requested {} points exceeds order cap of {} points",
                input.points_requested, quote.max_redeemable_points_for_order
            ),
        ));
    }

    let value_minor = input
        .points_requested
        .checked_mul(program.redemption_value_per_point_minor)
        .ok_or(EngineError::MathOverflow)?;
    let next_held = acct.held_points.checked_add(input.points_requested).ok_or(EngineError::MathOverflow)?;
    let next_avail = unexpired_avail.saturating_sub(input.points_requested);
    let hold_id = LoyaltyHoldId::new();
    let exp_ms = now_ms.saturating_add(ttl);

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
                input.points_requested.into(),
            ],
        ),
        LoyaltyRepository::build_occ_abort_guard(),
        build_hold_insert_stmt(
            &ctx.shop_id,
            &hold_id,
            &acct,
            None,
            &idem,
            &holder_type,
            &holder_id,
            input.points_requested,
            value_minor,
            exp_ms,
            now_ms,
        ),
        LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &acct.id,
            Some(&idem),
            LoyaltyTxKind::Hold,
            -input.points_requested,
            acct.points_balance,
            acct.debt_points,
            None,
            Some(&hold_id),
            Some(&holder_type),
            Some(&holder_id),
            Some("Reserved points on hold"),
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
        OutboxMutation::named(
            "loyalty.hold_authorized",
            json!({ "hold_id": hold_id, "points": input.points_requested, "value_minor": value_minor }),
        ),
        now_ms,
        "Concurrent conflict authorizing loyalty hold",
    )
    .await?;

    LoyaltyRepository::find_hold_by_id(store, &ctx.shop_id, &hold_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_hold", hold_id.to_string()))
}
