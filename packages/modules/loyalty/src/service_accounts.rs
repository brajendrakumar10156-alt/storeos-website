//! Loyalty Order Earn, Debt Settlement & Rolling Tier Upgrade service (`storeos-loyalty`).

use crate::engine_earn_tiers::{evaluate_order_earn_points, resolve_tier_for_spend};
use crate::errors::{not_found_err, val_err};
use crate::inputs::AwardOrderLoyaltyPointsInput;
use crate::models::{LoyaltyLotSourceType, LoyaltyTxKind};
use crate::models_ops::EarnAwardOutcomeDto;
use crate::repository::LoyaltyRepository;
use crate::service_views::{
    base_new_account, build_account_upsert_stmts, build_customer_sync_stmts_if_present,
    resolve_program, AccountUpsertState,
};
use crate::validators::DAY_MS;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{EngineError, LoyaltyLotId, LoyaltySpendEventId, RequestContext};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{guard_write, OutboxMutation};

pub async fn award_points_for_order(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AwardOrderLoyaltyPointsInput,
    now_ms: i64,
) -> Result<EarnAwardOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let program = resolve_program(store, ctx, input.program_id.as_ref(), input.currency_code).await?;
    if program.currency_code != input.currency_code {
        return Err(val_err(
            "LOYALTY_CURRENCY_MISMATCH",
            "Order currency does not match loyalty program currency",
        ));
    }
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let existing = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?;
    if let Some(ref acct) = existing
        && LoyaltyRepository::find_tx_by_idem(store, &ctx.shop_id, &acct.id, &idem)
            .await?
            .is_some()
    {
        let rolling = LoyaltyRepository::sum_rolling_spend(
            store,
            &ctx.shop_id,
            &acct.id,
            program.tier_eval_window_days.map(|d| now_ms - d * DAY_MS),
        )
        .await?;
        return Ok(EarnAwardOutcomeDto {
            account: acct.clone(),
            trigger_deferred: false,
            eligible_spend_minor: 0,
            raw_earned_points: 0,
            debt_settled_points: 0,
            net_credited_points: 0,
            created_lot_id: None,
            tier_upgraded_to: None,
            rolling_spend_minor: rolling,
        });
    }

    let is_new = existing.is_none();
    let acct = existing
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, &input.customer_id, &tiers, now_ms));
    let active_tier = tiers.iter().find(|t| {
        acct.current_tier_id.as_ref() == Some(&t.id) || acct.current_tier_rank == t.rank_order
    });
    let rules = LoyaltyRepository::list_active_rules(store, &ctx.shop_id, &program.id).await?;
    let used_once = if is_new {
        Vec::new()
    } else {
        LoyaltyRepository::find_used_once_rule_ids(store, &ctx.shop_id, &acct.id).await?
    };

    let computed = evaluate_order_earn_points(&program, active_tier, &rules, &used_once, &input, now_ms)?;
    if computed.trigger_deferred {
        return Ok(EarnAwardOutcomeDto {
            account: acct,
            trigger_deferred: true,
            eligible_spend_minor: 0,
            raw_earned_points: 0,
            debt_settled_points: 0,
            net_credited_points: 0,
            created_lot_id: None,
            tier_upgraded_to: None,
            rolling_spend_minor: 0,
        });
    }

    let prev_rolling = if is_new {
        0
    } else {
        LoyaltyRepository::sum_rolling_spend(
            store,
            &ctx.shop_id,
            &acct.id,
            program.tier_eval_window_days.map(|d| now_ms - d * DAY_MS),
        )
        .await?
    };
    let new_rolling = prev_rolling
        .checked_add(computed.eligible_spend_minor)
        .ok_or(EngineError::MathOverflow)?;
    let new_lifetime_spend = acct
        .lifetime_spend_minor
        .checked_add(computed.eligible_spend_minor)
        .ok_or(EngineError::MathOverflow)?;
    let next_tier =
        resolve_tier_for_spend(&tiers, new_rolling, acct.current_tier_rank, program.allow_tier_downgrade);
    let tier_changed_to = next_tier.as_ref().and_then(|nt| {
        if acct.current_tier_slug.as_deref() != Some(nt.slug.as_str()) {
            Some(nt.slug.clone())
        } else {
            None
        }
    });

    let earned = computed.total_earned_points;
    let settle = earned.min(acct.debt_points);
    let net_lot_pts = earned - settle;
    let next_debt = acct.debt_points - settle;
    let next_bal = acct.points_balance.checked_add(net_lot_pts).ok_or(EngineError::MathOverflow)?;
    let next_avail = next_bal.saturating_sub(acct.held_points).saturating_sub(next_debt).max(0);
    let next_lifetime_earned = acct.lifetime_earned.checked_add(earned).ok_or(EngineError::MathOverflow)?;

    let mut stmts = build_account_upsert_stmts(
        ctx,
        &program,
        AccountUpsertState {
            is_new,
            account_id: &acct.id,
            customer_id: &input.customer_id,
            points_balance: next_bal,
            held_points: acct.held_points,
            debt_points: next_debt,
            lifetime_earned: next_lifetime_earned,
            lifetime_redeemed: acct.lifetime_redeemed,
            lifetime_spend_minor: new_lifetime_spend,
            tier_id: next_tier.as_ref().map(|t| &t.id),
            tier_slug: next_tier.as_ref().map(|t| t.slug.as_str()),
            tier_rank: next_tier.as_ref().map_or(acct.current_tier_rank, |t| t.rank_order),
            expected_version: acct.version,
        },
        now_ms,
    );

    if computed.eligible_spend_minor > 0 {
        let sev_id = LoyaltySpendEventId::new();
        stmts.push(SqlStmt::new(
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
                computed.eligible_spend_minor.into(),
                now_ms.into(),
                idem.clone().into(),
            ],
        ));
    }

    let created_lot_id = if net_lot_pts > 0 {
        let lid = LoyaltyLotId::new();
        let exp = program.point_expiry_days.map(|d| now_ms.saturating_add(d.saturating_mul(DAY_MS)));
        stmts.push(LoyaltyRepository::build_lot_insert_stmt(
            &ctx.shop_id,
            &lid,
            &acct.id,
            &program.id,
            LoyaltyLotSourceType::Order,
            Some(input.order_id.as_str()),
            net_lot_pts,
            exp,
            now_ms,
        ));
        Some(lid)
    } else {
        None
    };

    if settle > 0 {
        stmts.push(LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &acct.id,
            None,
            LoyaltyTxKind::DebtSettle,
            settle,
            next_bal,
            next_debt,
            created_lot_id.as_ref(),
            None,
            Some("ORDER"),
            Some(input.order_id.as_str()),
            Some("Earned points settled prior point debt"),
            now_ms,
        ));
    }

    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &acct.id,
        Some(&idem),
        LoyaltyTxKind::Earn,
        net_lot_pts,
        next_bal,
        next_debt,
        created_lot_id.as_ref(),
        None,
        Some("ORDER"),
        Some(input.order_id.as_str()),
        Some("Order loyalty earn"),
        now_ms,
    ));

    for rid in computed.matched_rule_ids.iter().take(20) {
        stmts.push(LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &acct.id,
            None,
            LoyaltyTxKind::Earn,
            0,
            next_bal,
            next_debt,
            created_lot_id.as_ref(),
            None,
            Some("LOYALTY_RULE"),
            Some(rid.as_str()),
            Some("Rule applied on order"),
            now_ms,
        ));
    }

    let cust_tier = next_tier.as_ref().map(|t| t.slug.as_str()).or(acct.current_tier_slug.as_deref());
    stmts.extend(
        build_customer_sync_stmts_if_present(store, ctx, &input.customer_id, cust_tier, next_avail, now_ms).await?,
    );

    let mut mutation = OutboxMutation::named(
        "loyalty.points_awarded",
        json!({ "account_id": acct.id, "points": earned, "tier": cust_tier }),
    );
    if earned > 0 {
        mutation = mutation.with_event(DomainEvent::LoyaltyPointsAwarded {
            shop_id: ctx.shop_id.clone(),
            account_id: acct.id.clone(),
            customer_id: input.customer_id.clone(),
            points: earned,
        });
    } else if let Some(ref slug) = tier_changed_to {
        mutation = mutation.with_event(DomainEvent::LoyaltyTierChanged {
            shop_id: ctx.shop_id.clone(),
            account_id: acct.id.clone(),
            customer_id: input.customer_id.clone(),
            new_tier_slug: slug.clone(),
        });
    }

    LoyaltyRepository::commit_loy_occ(
        store,
        sink,
        ctx,
        stmts,
        mutation,
        now_ms,
        "Concurrent loyalty account conflict awarding order points",
    )
    .await?;

    if earned > 0
        && !ctx.resiliency.prevent_release_events
        && let Some(ref slug) = tier_changed_to
    {
        sink.publish(DomainEventEnvelope::new(
            DomainEvent::LoyaltyTierChanged {
                shop_id: ctx.shop_id.clone(),
                account_id: acct.id.clone(),
                customer_id: input.customer_id.clone(),
                new_tier_slug: slug.clone(),
            },
            ctx.event_group_id.clone(),
            now_ms,
        ))
        .await?;
    }

    let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", acct.id.to_string()))?;
    Ok(EarnAwardOutcomeDto {
        account: updated,
        trigger_deferred: false,
        eligible_spend_minor: computed.eligible_spend_minor,
        raw_earned_points: earned,
        debt_settled_points: settle,
        net_credited_points: net_lot_pts,
        created_lot_id,
        tier_upgraded_to: tier_changed_to,
        rolling_spend_minor: new_rolling,
    })
}
