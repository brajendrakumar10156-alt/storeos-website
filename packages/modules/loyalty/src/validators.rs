//! Strict validation & standard lowest-tier (`min_spend_minor == 0`) invariants for `storeos-loyalty`.

use crate::errors::val_err;
use crate::inputs::{
    SaveLoyaltyProgramInput, SaveLoyaltyRewardInput, SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};
use crate::models::LoyaltyRewardKind;
use storeos_kernel::types::{EngineError, Paise};
use storeos_mod_common::validators::{require_non_empty, validate_clean_metadata};

pub const DAY_MS: i64 = 86_400_000;

pub fn validate_program_input(inp: &SaveLoyaltyProgramInput) -> Result<(String, String), EngineError> {
    let name = require_non_empty(&inp.name, "INVALID_PROGRAM_NAME", "name", 120)?;
    let label = require_non_empty(&inp.points_label, "INVALID_POINTS_LABEL", "points_label", 40)?;
    if inp.earn_points_per_unit <= 0 || inp.spend_unit_minor <= 0 {
        return Err(val_err(
            "INVALID_EARN_RATE",
            "earn_points_per_unit and spend_unit_minor must be > 0",
        ));
    }
    Paise(inp.earn_points_per_unit).validate_d1_safe()?;
    Paise(inp.spend_unit_minor).validate_d1_safe()?;
    if inp.min_order_minor < 0 {
        return Err(val_err("INVALID_MIN_ORDER", "min_order_minor cannot be negative"));
    }
    Paise(inp.min_order_minor).validate_d1_safe()?;
    if inp.redemption_value_per_point_minor <= 0 {
        return Err(val_err(
            "INVALID_REDEMPTION_VALUE",
            "redemption_value_per_point_minor must be > 0",
        ));
    }
    Paise(inp.redemption_value_per_point_minor).validate_d1_safe()?;
    if inp.min_redeem_points < 1 {
        return Err(val_err("INVALID_MIN_REDEEM", "min_redeem_points must be >= 1"));
    }
    if !(1..=10_000).contains(&inp.max_redeem_bps) {
        return Err(val_err("INVALID_MAX_REDEEM_BPS", "max_redeem_bps must be 1..=10000"));
    }
    if let Some(d) = inp.point_expiry_days
        && !(1..=3650).contains(&d)
    {
        return Err(val_err("INVALID_POINT_EXPIRY", "point_expiry_days must be 1..=3650"));
    }
    if let Some(w) = inp.tier_eval_window_days
        && !(1..=3650).contains(&w)
    {
        return Err(val_err("INVALID_TIER_WINDOW", "tier_eval_window_days must be 1..=3650"));
    }
    if let Some(ttl) = inp.hold_ttl_ms
        && !(60_000..=86_400_000).contains(&ttl)
    {
        return Err(val_err("INVALID_HOLD_TTL", "hold_ttl_ms must be 60s..=24h"));
    }
    Ok((name, label))
}

pub fn validate_tier_input(inp: &SaveLoyaltyTierInput) -> Result<(String, String, String), EngineError> {
    let raw_slug = require_non_empty(&inp.slug, "INVALID_TIER_SLUG", "slug", 64)?;
    let slug = raw_slug.to_ascii_lowercase();
    if !slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return Err(val_err(
            "INVALID_TIER_SLUG",
            "Tier slug must contain only ASCII lowercase letters, digits, '-' or '_'",
        ));
    }
    let name = require_non_empty(&inp.name, "INVALID_TIER_NAME", "name", 80)?;
    if inp.rank_order < 0 || inp.rank_order > 100 {
        return Err(val_err("INVALID_TIER_RANK", "rank_order must be 0..=100"));
    }
    if inp.min_spend_minor < 0 {
        return Err(val_err("INVALID_TIER_MIN_SPEND", "min_spend_minor cannot be negative"));
    }
    Paise(inp.min_spend_minor).validate_d1_safe()?;
    if inp.rank_order == 0 && inp.min_spend_minor != 0 {
        return Err(val_err(
            "LOWEST_TIER_REQUIRES_ZERO_SPEND",
            "Lowest tier (rank_order == 0) must require min_spend_minor == 0 so every enrolled customer starts in a tier",
        ));
    }
    if !(10_000..=100_000).contains(&inp.earn_multiplier_bps) {
        return Err(val_err(
            "INVALID_TIER_MULTIPLIER",
            "earn_multiplier_bps must be 10000..=100000 (1.0x..=10.0x)",
        ));
    }
    if let Some(ref c) = inp.badge_color {
        let trimmed = c.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or("");
        if (hex.len() != 6 && hex.len() != 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(val_err("INVALID_BADGE_COLOR", "badge_color must be #RRGGBB hex"));
        }
    }
    let _ = validate_clean_metadata(&inp.extra_perks, "SECRET_IN_TIER_PERKS")?;
    let perks_json = serde_json::to_string(&inp.extra_perks)
        .map_err(|e| EngineError::Permanent(format!("Failed encoding extra_perks: {e}")))?;
    Ok((slug, name, perks_json))
}

pub fn validate_rule_input(inp: &SaveLoyaltyRuleInput) -> Result<(String, String), EngineError> {
    let title = require_non_empty(&inp.title, "INVALID_RULE_TITLE", "title", 120)?;
    if inp.bonus_points < 0 || inp.multiplier_bps < 10_000 || inp.multiplier_bps > 100_000 {
        return Err(val_err(
            "INVALID_RULE_REWARD",
            "bonus_points must be >= 0 and multiplier_bps must be 10000..=100000",
        ));
    }
    Paise(inp.bonus_points).validate_d1_safe()?;
    if let Some(cap) = inp.max_points_cap
        && cap <= 0
    {
        return Err(val_err("INVALID_RULE_CAP", "max_points_cap must be > 0"));
    }
    if let (Some(s), Some(e)) = (inp.starts_at_ms, inp.ends_at_ms)
        && e <= s
    {
        return Err(val_err("INVALID_RULE_WINDOW", "ends_at_ms must be > starts_at_ms"));
    }
    let _ = validate_clean_metadata(&inp.conditions, "SECRET_IN_RULE_CONDITIONS")?;
    let cond_json = serde_json::to_string(&inp.conditions)
        .map_err(|e| EngineError::Permanent(format!("Failed encoding rule conditions: {e}")))?;
    Ok((title, cond_json))
}

pub fn validate_reward_input(inp: &SaveLoyaltyRewardInput) -> Result<String, EngineError> {
    let title = require_non_empty(&inp.title, "INVALID_REWARD_TITLE", "title", 120)?;
    if inp.points_cost <= 0 {
        return Err(val_err("INVALID_POINTS_COST", "points_cost must be > 0"));
    }
    Paise(inp.points_cost).validate_d1_safe()?;
    if inp.reward_value_minor < 0 {
        return Err(val_err("INVALID_REWARD_VALUE", "reward_value_minor cannot be negative"));
    }
    Paise(inp.reward_value_minor).validate_d1_safe()?;
    if !(0..=10_000).contains(&inp.discount_bps) {
        return Err(val_err("INVALID_DISCOUNT_BPS", "discount_bps must be 0..=10000"));
    }
    if inp.min_tier_rank < 0 {
        return Err(val_err("INVALID_MIN_TIER_RANK", "min_tier_rank cannot be negative"));
    }
    if let Some(st) = inp.stock_remaining
        && st < 0
    {
        return Err(val_err("INVALID_REWARD_STOCK", "stock_remaining cannot be negative"));
    }
    if matches!(
        inp.reward_kind,
        LoyaltyRewardKind::CheckoutCredit | LoyaltyRewardKind::StoreCreditConvert
    ) && inp.reward_value_minor <= 0
    {
        return Err(val_err(
            "MISSING_REWARD_VALUE",
            "CheckoutCredit and StoreCreditConvert rewards require positive reward_value_minor",
        ));
    }
    Ok(title)
}
