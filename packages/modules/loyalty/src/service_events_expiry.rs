//! Event Bonus Earn, Manual Adjustments & Expired Lot Sweep (`storeos-loyalty`).

use crate::errors::{not_found_err, val_err};
use crate::inputs::{AdjustLoyaltyPointsInput, AwardEventLoyaltyPointsInput};
use crate::models::{
    LoyaltyAccountDto, LoyaltyLotSourceType, LoyaltyProgramDto, LoyaltyRuleKind, LoyaltyTxKind,
};
use crate::models_ops::EarnAwardOutcomeDto;
use crate::repository::LoyaltyRepository;
use crate::service_views::{
    base_new_account, build_account_upsert_stmts, build_customer_sync_stmts_if_present,
    AccountUpsertState,
};
use crate::validators::DAY_MS;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CustomerId, EngineError, LoyaltyLotId, Paise, RequestContext,
};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{guard_write, OutboxMutation};

struct CreditLotSpec<'a> {
    is_new: bool,
    acct: &'a LoyaltyAccountDto,
    program: &'a LoyaltyProgramDto,
    customer_id: &'a CustomerId,
    add_pts: i64,
    lot_source: LoyaltyLotSourceType,
    lot_source_id: Option<&'a str>,
    expires_at_ms: Option<i64>,
    tx_kind: LoyaltyTxKind,
    idem: &'a str,
    ref_type: Option<&'a str>,
    ref_id: Option<&'a str>,
    note: Option<&'a str>,
    matched_rule_ids: &'a [String],
    outbox_topic: &'static str,
    emit_awarded_event: bool,
    conflict_msg: &'static str,
}

async fn apply_credit_and_settle_debt(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    sp: CreditLotSpec<'_>,
    now_ms: i64,
) -> Result<(LoyaltyAccountDto, i64, i64, Option<LoyaltyLotId>), EngineError> {
    let settle = sp.add_pts.min(sp.acct.debt_points);
    let net_lot = sp.add_pts - settle;
    let next_debt = sp.acct.debt_points - settle;
    let next_bal = sp.acct.points_balance.checked_add(net_lot).ok_or(EngineError::MathOverflow)?;
    let next_avail = next_bal.saturating_sub(sp.acct.held_points).saturating_sub(next_debt).max(0);
    let next_earned = sp.acct.lifetime_earned.checked_add(sp.add_pts).ok_or(EngineError::MathOverflow)?;

    let mut stmts = build_account_upsert_stmts(
        ctx,
        sp.program,
        AccountUpsertState {
            is_new: sp.is_new,
            account_id: &sp.acct.id,
            customer_id: sp.customer_id,
            points_balance: next_bal,
            held_points: sp.acct.held_points,
            debt_points: next_debt,
            lifetime_earned: next_earned,
            lifetime_redeemed: sp.acct.lifetime_redeemed,
            lifetime_spend_minor: sp.acct.lifetime_spend_minor,
            tier_id: sp.acct.current_tier_id.as_ref(),
            tier_slug: sp.acct.current_tier_slug.as_deref(),
            tier_rank: sp.acct.current_tier_rank,
            expected_version: sp.acct.version,
        },
        now_ms,
    );
    let lot_id = if net_lot > 0 {
        let lid = LoyaltyLotId::new();
        stmts.push(LoyaltyRepository::build_lot_insert_stmt(
            &ctx.shop_id,
            &lid,
            &sp.acct.id,
            &sp.program.id,
            sp.lot_source,
            sp.lot_source_id,
            net_lot,
            sp.expires_at_ms,
            now_ms,
        ));
        Some(lid)
    } else {
        None
    };
    if settle > 0 {
        stmts.push(LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &sp.acct.id,
            None,
            LoyaltyTxKind::DebtSettle,
            settle,
            next_bal,
            next_debt,
            lot_id.as_ref(),
            None,
            sp.ref_type,
            sp.ref_id,
            Some("Earned points settled prior point debt"),
            now_ms,
        ));
    }
    stmts.push(LoyaltyRepository::build_tx_insert_stmt(
        &ctx.shop_id,
        &sp.acct.id,
        Some(sp.idem),
        sp.tx_kind,
        net_lot,
        next_bal,
        next_debt,
        lot_id.as_ref(),
        None,
        sp.ref_type,
        sp.ref_id,
        sp.note,
        now_ms,
    ));
    for rid in sp.matched_rule_ids.iter().take(20) {
        stmts.push(LoyaltyRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &sp.acct.id,
            None,
            LoyaltyTxKind::Earn,
            0,
            next_bal,
            next_debt,
            lot_id.as_ref(),
            None,
            Some("LOYALTY_RULE"),
            Some(rid.as_str()),
            Some("Event bonus rule"),
            now_ms,
        ));
    }
    stmts.extend(
        build_customer_sync_stmts_if_present(
            store,
            ctx,
            sp.customer_id,
            sp.acct.current_tier_slug.as_deref(),
            next_avail,
            now_ms,
        )
        .await?,
    );
    let mut mut_ev = OutboxMutation::named(
        sp.outbox_topic,
        json!({ "account_id": sp.acct.id, "points": sp.add_pts }),
    );
    if sp.emit_awarded_event {
        mut_ev = mut_ev.with_event(DomainEvent::LoyaltyPointsAwarded {
            shop_id: ctx.shop_id.clone(),
            account_id: sp.acct.id.clone(),
            customer_id: sp.customer_id.clone(),
            points: sp.add_pts,
        });
    }
    LoyaltyRepository::commit_loy_occ(store, sink, ctx, stmts, mut_ev, now_ms, sp.conflict_msg)
        .await?;
    let updated = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, &sp.acct.id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_account", sp.acct.id.to_string()))?;
    Ok((updated, settle, net_lot, lot_id))
}

pub async fn award_points_for_event(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AwardEventLoyaltyPointsInput,
    now_ms: i64,
) -> Result<EarnAwardOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let ev_name = require_non_empty(&input.event_name, "INVALID_EVENT_NAME", "event_name", 64)?
        .to_ascii_lowercase();
    let program = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &input.program_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", input.program_id.to_string()))?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let existing = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?;
    let is_new = existing.is_none();
    let acct = existing
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, &input.customer_id, &tiers, now_ms));
    if !is_new && LoyaltyRepository::find_tx_by_idem(store, &ctx.shop_id, &acct.id, &idem).await?.is_some() {
        return Ok(EarnAwardOutcomeDto {
            account: acct,
            trigger_deferred: false,
            eligible_spend_minor: 0,
            raw_earned_points: 0,
            debt_settled_points: 0,
            net_credited_points: 0,
            created_lot_id: None,
            tier_upgraded_to: None,
            rolling_spend_minor: 0,
        });
    }
    let rules = LoyaltyRepository::list_active_rules(store, &ctx.shop_id, &program.id).await?;
    let used_once = if is_new {
        Vec::new()
    } else {
        LoyaltyRepository::find_used_once_rule_ids(store, &ctx.shop_id, &acct.id).await?
    };
    let mut bonus_total = 0_i64;
    let mut matched = Vec::new();
    for r in rules {
        if !r.is_active
            || r.rule_kind != LoyaltyRuleKind::EventBonus
            || r.event_name.as_deref() != Some(ev_name.as_str())
            || r.starts_at_ms.is_some_and(|s| now_ms < s)
            || r.ends_at_ms.is_some_and(|e| now_ms > e)
            || (r.once_per_customer && used_once.iter().any(|x| x == r.id.as_str()))
        {
            continue;
        }
        let mut pts = r.bonus_points;
        if let Some(cap) = r.max_points_cap {
            pts = pts.min(cap);
        }
        if pts > 0 {
            bonus_total = bonus_total.checked_add(pts).ok_or(EngineError::MathOverflow)?;
            matched.push(r.id.as_str().to_string());
        }
    }
    if bonus_total <= 0 {
        return Ok(EarnAwardOutcomeDto {
            account: acct,
            trigger_deferred: false,
            eligible_spend_minor: 0,
            raw_earned_points: 0,
            debt_settled_points: 0,
            net_credited_points: 0,
            created_lot_id: None,
            tier_upgraded_to: None,
            rolling_spend_minor: 0,
        });
    }
    let exp = program.point_expiry_days.map(|d| now_ms.saturating_add(d.saturating_mul(DAY_MS)));
    let (updated, settle, net_lot, lot_id) = apply_credit_and_settle_debt(
        store,
        sink,
        ctx,
        CreditLotSpec {
            is_new,
            acct: &acct,
            program: &program,
            customer_id: &input.customer_id,
            add_pts: bonus_total,
            lot_source: LoyaltyLotSourceType::Rule,
            lot_source_id: Some(&input.reference_id),
            expires_at_ms: exp,
            tx_kind: LoyaltyTxKind::Earn,
            idem: &idem,
            ref_type: Some("EVENT"),
            ref_id: Some(&ev_name),
            note: Some(&input.reference_id),
            matched_rule_ids: &matched,
            outbox_topic: "loyalty.event_awarded",
            emit_awarded_event: true,
            conflict_msg: "Concurrent conflict awarding event bonus",
        },
        now_ms,
    )
    .await?;
    Ok(EarnAwardOutcomeDto {
        account: updated,
        trigger_deferred: false,
        eligible_spend_minor: 0,
        raw_earned_points: bonus_total,
        debt_settled_points: settle,
        net_credited_points: net_lot,
        created_lot_id: lot_id,
        tier_upgraded_to: None,
        rolling_spend_minor: 0,
    })
}

pub async fn adjust_points_manual(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AdjustLoyaltyPointsInput,
    now_ms: i64,
) -> Result<LoyaltyAccountDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_account", "update")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let reason = require_non_empty(&input.reason, "INVALID_REASON", "reason", 200)?;
    if input.points_delta == 0 {
        return Err(val_err("ZERO_POINTS_ADJUST", "points_delta cannot be zero"));
    }
    Paise(input.points_delta).validate_d1_safe()?;
    let program = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &input.program_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", input.program_id.to_string()))?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &program.id).await?;
    let existing = LoyaltyRepository::find_account_by_customer(
        store,
        &ctx.shop_id,
        &program.id,
        &input.customer_id,
    )
    .await?;
    let is_new = existing.is_none();
    let acct = existing
        .unwrap_or_else(|| base_new_account(&ctx.shop_id, &program, &input.customer_id, &tiers, now_ms));
    if !is_new && LoyaltyRepository::find_tx_by_idem(store, &ctx.shop_id, &acct.id, &idem).await?.is_some() {
        return Ok(acct);
    }
    if input.points_delta < 0 {
        return Err(val_err(
            "USE_CLAWBACK_OR_HOLD_FOR_DEBIT",
            "Negative manual debits must go through FIFO capture or clawback",
        ));
    }
    let exp = input
        .expires_at_ms
        .or_else(|| program.point_expiry_days.map(|d| now_ms.saturating_add(d.saturating_mul(DAY_MS))));
    let (updated, _, _, _) = apply_credit_and_settle_debt(
        store,
        sink,
        ctx,
        CreditLotSpec {
            is_new,
            acct: &acct,
            program: &program,
            customer_id: &input.customer_id,
            add_pts: input.points_delta,
            lot_source: LoyaltyLotSourceType::Admin,
            lot_source_id: Some("MANUAL"),
            expires_at_ms: exp,
            tx_kind: LoyaltyTxKind::Adjust,
            idem: &idem,
            ref_type: Some("MANUAL"),
            ref_id: None,
            note: Some(&reason),
            matched_rule_ids: &[],
            outbox_topic: "loyalty.adjusted",
            emit_awarded_event: false,
            conflict_msg: "Concurrent loyalty conflict on manual adjustment",
        },
        now_ms,
    )
    .await?;
    Ok(updated)
}
