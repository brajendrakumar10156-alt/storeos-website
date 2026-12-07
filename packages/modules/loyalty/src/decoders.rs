//! D1/SQLite row decoders & SQL binding helpers for `storeos-loyalty`.

use crate::models::{
    ClawbackPolicy, LoyaltyAccountDto, LoyaltyEarnTrigger, LoyaltyHoldDto, LoyaltyPointsLotDto,
    LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRewardKind, LoyaltyRuleDto, LoyaltyRuleKind,
    LoyaltySpendEventDto, LoyaltyTierDto, LoyaltyTxDto,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::db::SqlValue;
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::rows::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn opt_str_sql(v: Option<&str>) -> SqlValue {
    match v {
        Some(s) => s.to_string().into(),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    match v {
        Some(n) => n.into(),
        None => SqlValue::Null,
    }
}

fn parse_enum<T: FromStr>(raw: &str, code: &'static str, label: &str) -> Result<T, EngineError> {
    raw.trim().parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Corrupt {label} '{raw}'"),
    })
}

pub(crate) fn decode_program_row(r: &Map<String, Value>) -> Result<LoyaltyProgramDto, EngineError> {
    let curr_s = row_str(r, "currency_code")?;
    let currency_code = CurrencyCode::parse(&curr_s)?;
    Ok(LoyaltyProgramDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        currency_code,
        name: row_str(r, "name")?,
        points_label: row_str(r, "points_label")?,
        is_active: row_bool(r, "is_active")?,
        is_default: row_bool(r, "is_default")?,
        earn_points_per_unit: row_i64(r, "earn_points_per_unit")?,
        spend_unit_minor: row_i64(r, "spend_unit_minor")?,
        min_order_minor: row_i64(r, "min_order_minor")?,
        redemption_value_per_point_minor: row_i64(r, "redemption_value_per_point_minor")?,
        min_redeem_points: row_i64(r, "min_redeem_points")?,
        max_redeem_bps: row_i64(r, "max_redeem_bps")?,
        exclude_tax: row_bool(r, "exclude_tax")?,
        exclude_shipping: row_bool(r, "exclude_shipping")?,
        exclude_giftcard_purchase: row_bool(r, "exclude_giftcard_purchase")?,
        exclude_credit_tender: row_bool(r, "exclude_credit_tender")?,
        point_expiry_days: row_opt_i64(r, "point_expiry_days"),
        hold_ttl_ms: row_i64(r, "hold_ttl_ms")?,
        clawback_policy: parse_enum::<ClawbackPolicy>(
            &row_str(r, "clawback_policy")?,
            "CORRUPT_CLAWBACK_POLICY",
            "clawback_policy",
        )?,
        earn_trigger_prepaid: parse_enum::<LoyaltyEarnTrigger>(
            &row_str(r, "earn_trigger_prepaid")?,
            "CORRUPT_EARN_TRIGGER",
            "earn_trigger_prepaid",
        )?,
        earn_trigger_cod: parse_enum::<LoyaltyEarnTrigger>(
            &row_str(r, "earn_trigger_cod")?,
            "CORRUPT_EARN_TRIGGER",
            "earn_trigger_cod",
        )?,
        tier_eval_window_days: row_opt_i64(r, "tier_eval_window_days"),
        allow_tier_downgrade: row_bool(r, "allow_tier_downgrade")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_tier_row(r: &Map<String, Value>) -> Result<LoyaltyTierDto, EngineError> {
    Ok(LoyaltyTierDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        program_id: row_typed_id(r, "program_id")?,
        slug: row_str(r, "slug")?,
        name: row_str(r, "name")?,
        rank_order: row_i64(r, "rank_order")?,
        min_spend_minor: row_i64(r, "min_spend_minor")?,
        earn_multiplier_bps: row_i64(r, "earn_multiplier_bps")?,
        extra_perks: row_json_map(r, "extra_perks_json")?,
        badge_color: row_opt_str(r, "badge_color"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_rule_row(r: &Map<String, Value>) -> Result<LoyaltyRuleDto, EngineError> {
    Ok(LoyaltyRuleDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        program_id: row_typed_id(r, "program_id")?,
        rule_kind: parse_enum::<LoyaltyRuleKind>(&row_str(r, "rule_kind")?, "CORRUPT_RULE_KIND", "rule_kind")?,
        title: row_str(r, "title")?,
        event_name: row_opt_str(r, "event_name"),
        conditions: row_json_map(r, "conditions_json")?,
        bonus_points: row_i64(r, "bonus_points")?,
        multiplier_bps: row_i64(r, "multiplier_bps")?,
        max_points_cap: row_opt_i64(r, "max_points_cap"),
        starts_at_ms: row_opt_i64(r, "starts_at_ms"),
        ends_at_ms: row_opt_i64(r, "ends_at_ms"),
        once_per_customer: row_bool(r, "once_per_customer")?,
        is_active: row_bool(r, "is_active")?,
        priority: row_i64(r, "priority")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_reward_row(r: &Map<String, Value>) -> Result<LoyaltyRewardDto, EngineError> {
    Ok(LoyaltyRewardDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        program_id: row_typed_id(r, "program_id")?,
        reward_kind: parse_enum::<LoyaltyRewardKind>(
            &row_str(r, "reward_kind")?,
            "CORRUPT_REWARD_KIND",
            "reward_kind",
        )?,
        title: row_str(r, "title")?,
        points_cost: row_i64(r, "points_cost")?,
        reward_value_minor: row_i64(r, "reward_value_minor")?,
        discount_bps: row_i64(r, "discount_bps")?,
        discount_cap_minor: row_opt_i64(r, "discount_cap_minor"),
        min_tier_rank: row_i64(r, "min_tier_rank")?,
        stock_remaining: row_opt_i64(r, "stock_remaining"),
        is_active: row_bool(r, "is_active")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_account_row(r: &Map<String, Value>) -> Result<LoyaltyAccountDto, EngineError> {
    let curr_s = row_str(r, "currency_code")?;
    let currency_code = CurrencyCode::parse(&curr_s)?;
    let points_balance = row_i64(r, "points_balance")?;
    let held_points = row_i64(r, "held_points")?;
    let debt_points = row_i64(r, "debt_points")?;
    let available_points = points_balance
        .saturating_sub(held_points)
        .saturating_sub(debt_points)
        .max(0);
    Ok(LoyaltyAccountDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        program_id: row_typed_id(r, "program_id")?,
        customer_id: row_typed_id(r, "customer_id")?,
        currency_code,
        points_balance,
        held_points,
        debt_points,
        available_points,
        lifetime_earned: row_i64(r, "lifetime_earned")?,
        lifetime_redeemed: row_i64(r, "lifetime_redeemed")?,
        lifetime_spend_minor: row_i64(r, "lifetime_spend_minor")?,
        current_tier_id: row_opt_typed_id(r, "current_tier_id")?,
        current_tier_slug: row_opt_str(r, "current_tier_slug"),
        current_tier_rank: row_i64(r, "current_tier_rank")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_lot_row(r: &Map<String, Value>) -> Result<LoyaltyPointsLotDto, EngineError> {
    Ok(LoyaltyPointsLotDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        account_id: row_typed_id(r, "account_id")?,
        program_id: row_typed_id(r, "program_id")?,
        source_type: parse_enum(&row_str(r, "source_type")?, "CORRUPT_LOT_SOURCE", "source_type")?,
        source_id: row_opt_str(r, "source_id"),
        points_issued: row_i64(r, "points_issued")?,
        points_remaining: row_i64(r, "points_remaining")?,
        expires_at_ms: row_opt_i64(r, "expires_at_ms"),
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub(crate) fn decode_hold_row(r: &Map<String, Value>) -> Result<LoyaltyHoldDto, EngineError> {
    Ok(LoyaltyHoldDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        account_id: row_typed_id(r, "account_id")?,
        program_id: row_typed_id(r, "program_id")?,
        reward_id: row_opt_typed_id(r, "reward_id")?,
        idempotency_key: row_str(r, "idempotency_key")?,
        holder_type: row_str(r, "holder_type")?,
        holder_id: row_str(r, "holder_id")?,
        points_held: row_i64(r, "points_held")?,
        value_minor: row_i64(r, "value_minor")?,
        status: parse_enum(&row_str(r, "status")?, "CORRUPT_HOLD_STATUS", "status")?,
        expires_at_ms: row_i64(r, "expires_at_ms")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub(crate) fn decode_tx_row(r: &Map<String, Value>) -> Result<LoyaltyTxDto, EngineError> {
    Ok(LoyaltyTxDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        account_id: row_typed_id(r, "account_id")?,
        idempotency_key: row_opt_str(r, "idempotency_key"),
        tx_kind: parse_enum(&row_str(r, "tx_kind")?, "CORRUPT_TX_KIND", "tx_kind")?,
        points_delta: row_i64(r, "points_delta")?,
        balance_after: row_i64(r, "balance_after")?,
        debt_after: row_i64(r, "debt_after")?,
        lot_id: row_opt_typed_id(r, "lot_id")?,
        hold_id: row_opt_typed_id(r, "hold_id")?,
        reference_type: row_opt_str(r, "reference_type"),
        reference_id: row_opt_str(r, "reference_id"),
        note: row_opt_str(r, "note"),
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

#[allow(dead_code)]
pub(crate) fn decode_spend_event_row(r: &Map<String, Value>) -> Result<LoyaltySpendEventDto, EngineError> {
    let curr_s = row_str(r, "currency_code")?;
    let currency_code = CurrencyCode::parse(&curr_s)?;
    Ok(LoyaltySpendEventDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        account_id: row_typed_id(r, "account_id")?,
        program_id: row_typed_id(r, "program_id")?,
        order_id: row_typed_id(r, "order_id")?,
        currency_code,
        amount_minor: row_i64(r, "amount_minor")?,
        occurred_at_ms: row_i64(r, "occurred_at_ms")?,
        idempotency_key: row_opt_str(r, "idempotency_key"),
    })
}
