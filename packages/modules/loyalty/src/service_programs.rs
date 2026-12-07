//! CRUD & monotonic validation for Loyalty Programs, Tiers, Rules & Rewards (`storeos-loyalty`).

use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::{
    SaveLoyaltyProgramInput, SaveLoyaltyRewardInput, SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};
use crate::models::{LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRuleDto, LoyaltyTierDto};
use crate::repository::LoyaltyRepository;
use crate::validators::{
    validate_program_input, validate_reward_input, validate_rule_input, validate_tier_input,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, EngineError, LoyaltyRewardId, LoyaltyRuleId, LoyaltyTierId, RequestContext,
};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub async fn save_program(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SaveLoyaltyProgramInput,
    now_ms: i64,
) -> Result<LoyaltyProgramDto, EngineError> {
    let is_update = input.program_id.is_some();
    guard_write(
        ctx,
        &ctx.shop_id,
        "loyalty_program",
        if is_update { "update" } else { "create" },
    )?;
    let (name, label) = validate_program_input(&input)?;
    let pid = input.program_id.clone().unwrap_or_default();
    let mut stmts = Vec::new();
    if input.is_default {
        stmts.push(SqlStmt::new(
            "UPDATE loyalty_programs SET is_default = 0, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND currency_code = ? AND is_default = 1 AND id != ? AND deleted_at_ms IS NULL",
            vec![
                now_ms.into(),
                (&ctx.shop_id).into(),
                input.currency_code.as_str().into(),
                (&pid).into(),
            ],
        ));
    }

    let hold_ttl = input.hold_ttl_ms.unwrap_or(900_000);
    let trig_pre = input
        .earn_trigger_prepaid
        .unwrap_or(crate::models::LoyaltyEarnTrigger::OnPaid);
    let trig_cod = input
        .earn_trigger_cod
        .unwrap_or(crate::models::LoyaltyEarnTrigger::OnDelivered);

    if let Some(ref existing_id) = input.program_id {
        let prev = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, existing_id)
            .await?
            .ok_or_else(|| not_found_err("loyalty_program", existing_id.to_string()))?;
        if prev.currency_code != input.currency_code {
            return Err(val_err(
                "CANNOT_CHANGE_PROGRAM_CURRENCY",
                "Cannot change currency_code of an existing loyalty program",
            ));
        }
        stmts.push(SqlStmt::new(
            "UPDATE loyalty_programs SET
                name = ?, points_label = ?, is_active = ?, is_default = ?,
                earn_points_per_unit = ?, spend_unit_minor = ?, min_order_minor = ?,
                redemption_value_per_point_minor = ?, min_redeem_points = ?, max_redeem_bps = ?,
                exclude_tax = ?, exclude_shipping = ?, exclude_giftcard_purchase = ?,
                exclude_credit_tender = ?, point_expiry_days = ?, hold_ttl_ms = ?,
                clawback_policy = ?, earn_trigger_prepaid = ?, earn_trigger_cod = ?,
                tier_eval_window_days = ?, allow_tier_downgrade = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                name.into(),
                label.into(),
                input.is_active.into(),
                input.is_default.into(),
                input.earn_points_per_unit.into(),
                input.spend_unit_minor.into(),
                input.min_order_minor.into(),
                input.redemption_value_per_point_minor.into(),
                input.min_redeem_points.into(),
                input.max_redeem_bps.into(),
                input.exclude_tax.into(),
                input.exclude_shipping.into(),
                input.exclude_giftcard_purchase.into(),
                input.exclude_credit_tender.into(),
                opt_i64_sql(input.point_expiry_days),
                hold_ttl.into(),
                input.clawback_policy.to_string().into(),
                trig_pre.to_string().into(),
                trig_cod.to_string().into(),
                opt_i64_sql(input.tier_eval_window_days),
                input.allow_tier_downgrade.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                existing_id.into(),
                prev.version.into(),
            ],
        ));
        stmts.push(LoyaltyRepository::build_occ_abort_guard());
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("loyalty_program.updated", json!({ "program_id": pid })),
            now_ms,
        )
        .await
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("constraint failed") || msg.contains("Conflict") {
                conflict_err("Concurrent modification on loyalty_program")
            } else {
                e
            }
        })?;
    } else {
        stmts.push(SqlStmt::new(
            "INSERT INTO loyalty_programs (
                id, shop_id, currency_code, name, points_label, is_active, is_default,
                earn_points_per_unit, spend_unit_minor, min_order_minor,
                redemption_value_per_point_minor, min_redeem_points, max_redeem_bps,
                exclude_tax, exclude_shipping, exclude_giftcard_purchase, exclude_credit_tender,
                point_expiry_days, hold_ttl_ms, clawback_policy, earn_trigger_prepaid,
                earn_trigger_cod, tier_eval_window_days, allow_tier_downgrade,
                version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&pid).into(),
                (&ctx.shop_id).into(),
                input.currency_code.as_str().into(),
                name.into(),
                label.into(),
                input.is_active.into(),
                input.is_default.into(),
                input.earn_points_per_unit.into(),
                input.spend_unit_minor.into(),
                input.min_order_minor.into(),
                input.redemption_value_per_point_minor.into(),
                input.min_redeem_points.into(),
                input.max_redeem_bps.into(),
                input.exclude_tax.into(),
                input.exclude_shipping.into(),
                input.exclude_giftcard_purchase.into(),
                input.exclude_credit_tender.into(),
                opt_i64_sql(input.point_expiry_days),
                hold_ttl.into(),
                input.clawback_policy.to_string().into(),
                trig_pre.to_string().into(),
                trig_cod.to_string().into(),
                opt_i64_sql(input.tier_eval_window_days),
                input.allow_tier_downgrade.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("loyalty_program.created", json!({ "program_id": pid })),
            now_ms,
        )
        .await?;
    }

    LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &pid)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", pid.to_string()))
}

pub async fn get_default_program(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    currency_code: CurrencyCode,
) -> Result<Option<LoyaltyProgramDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "loyalty_program", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "store_loyalty", "read"))?;
    LoyaltyRepository::find_default_program(store, &ctx.shop_id, currency_code).await
}

pub async fn save_tier(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SaveLoyaltyTierInput,
    now_ms: i64,
) -> Result<LoyaltyTierDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_program", "update")?;
    let _prog = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &input.program_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", input.program_id.to_string()))?;
    let (slug, name, perks_json) = validate_tier_input(&input)?;
    let existing = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &input.program_id).await?;
    if existing.is_empty() && input.rank_order != 0 {
        return Err(val_err(
            "LOWEST_TIER_REQUIRES_ZERO_SPEND",
            "First tier must have rank_order == 0 and min_spend_minor == 0",
        ));
    }
    for t in &existing {
        if (t.rank_order < input.rank_order && t.min_spend_minor >= input.min_spend_minor)
            || (t.rank_order > input.rank_order && t.min_spend_minor <= input.min_spend_minor)
        {
            return Err(val_err(
                "TIER_THRESHOLD_NOT_MONOTONIC",
                "Tier min_spend_minor must increase strictly with rank_order",
            ));
        }
    }

    let tier_id = LoyaltyTierId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO loyalty_tiers (
            id, shop_id, program_id, slug, name, rank_order, min_spend_minor,
            earn_multiplier_bps, extra_perks_json, badge_color, version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&tier_id).into(),
            (&ctx.shop_id).into(),
            (&input.program_id).into(),
            slug.into(),
            name.into(),
            input.rank_order.into(),
            input.min_spend_minor.into(),
            input.earn_multiplier_bps.into(),
            perks_json.into(),
            opt_str_sql(input.badge_color.as_deref()),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("loyalty_tier.created", json!({ "tier_id": tier_id })),
        now_ms,
    )
    .await?;
    let tiers = LoyaltyRepository::list_tiers(store, &ctx.shop_id, &input.program_id).await?;
    tiers
        .into_iter()
        .find(|t| t.id == tier_id)
        .ok_or_else(|| not_found_err("loyalty_tier", tier_id.to_string()))
}

pub async fn save_rule(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SaveLoyaltyRuleInput,
    now_ms: i64,
) -> Result<LoyaltyRuleDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_rule", "create")?;
    let _prog = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &input.program_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", input.program_id.to_string()))?;
    let (title, cond_json) = validate_rule_input(&input)?;
    let rule_id = LoyaltyRuleId::new();
    let clean_ev = input
        .event_name
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let stmt = SqlStmt::new(
        "INSERT INTO loyalty_rules (
            id, shop_id, program_id, rule_kind, title, event_name, conditions_json,
            bonus_points, multiplier_bps, max_points_cap, starts_at_ms, ends_at_ms,
            once_per_customer, is_active, priority, version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&rule_id).into(),
            (&ctx.shop_id).into(),
            (&input.program_id).into(),
            input.rule_kind.to_string().into(),
            title.into(),
            opt_str_sql(clean_ev.as_deref()),
            cond_json.into(),
            input.bonus_points.into(),
            input.multiplier_bps.into(),
            opt_i64_sql(input.max_points_cap),
            opt_i64_sql(input.starts_at_ms),
            opt_i64_sql(input.ends_at_ms),
            input.once_per_customer.into(),
            input.is_active.into(),
            input.priority.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("loyalty_rule.created", json!({ "rule_id": rule_id })),
        now_ms,
    )
    .await?;
    LoyaltyRepository::find_rule_by_id(store, &ctx.shop_id, &rule_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_rule", rule_id.to_string()))
}

pub async fn save_reward(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SaveLoyaltyRewardInput,
    now_ms: i64,
) -> Result<LoyaltyRewardDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "loyalty_reward", "create")?;
    let _prog = LoyaltyRepository::find_program_by_id(store, &ctx.shop_id, &input.program_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_program", input.program_id.to_string()))?;
    let title = validate_reward_input(&input)?;
    let reward_id = LoyaltyRewardId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO loyalty_rewards (
            id, shop_id, program_id, reward_kind, title, points_cost, reward_value_minor,
            discount_bps, discount_cap_minor, min_tier_rank, stock_remaining, is_active,
            version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&reward_id).into(),
            (&ctx.shop_id).into(),
            (&input.program_id).into(),
            input.reward_kind.to_string().into(),
            title.into(),
            input.points_cost.into(),
            input.reward_value_minor.into(),
            input.discount_bps.into(),
            opt_i64_sql(input.discount_cap_minor),
            input.min_tier_rank.into(),
            opt_i64_sql(input.stock_remaining),
            input.is_active.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("loyalty_reward.created", json!({ "reward_id": reward_id })),
        now_ms,
    )
    .await?;
    LoyaltyRepository::find_reward_by_id(store, &ctx.shop_id, &reward_id)
        .await?
        .ok_or_else(|| not_found_err("loyalty_reward", reward_id.to_string()))
}
