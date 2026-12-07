//! Fail-closed row decoders for `storeos-subscription` (plans, items, mandates, subscriptions).

use crate::models::{
    CustomerSubscriptionDto, InvoiceTiming, MandateKind, MandateStatus, MandateUsageMode,
    PlanItemKind, PlanKind, SubscriptionItemDto, SubscriptionMandateDto, SubscriptionPlanDto,
    SubscriptionPlanItemDto, SubscriptionStatus,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise,
    row_str, row_typed_id, AnchorDayPolicy, BillingInterval,
};

fn row_u32(row: &Map<String, Value>, key: &str) -> Result<u32, EngineError> {
    let val = row_i64(row, key)?;
    u32::try_from(val).map_err(|_| EngineError::Permanent(format!("Negative u32 in '{key}'")))
}

fn row_u8(row: &Map<String, Value>, key: &str) -> Result<u8, EngineError> {
    let val = row_i64(row, key)?;
    u8::try_from(val).map_err(|_| EngineError::Permanent(format!("Out-of-range u8 in '{key}'")))
}

fn row_i32(row: &Map<String, Value>, key: &str) -> Result<i32, EngineError> {
    let val = row_i64(row, key)?;
    i32::try_from(val).map_err(|_| EngineError::Permanent(format!("Out-of-range i32 in '{key}'")))
}

pub fn decode_plan_item_row(row: &Map<String, Value>) -> Result<SubscriptionPlanItemDto, EngineError> {
    Ok(SubscriptionPlanItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        plan_id: row_typed_id(row, "plan_id")?,
        item_kind: PlanItemKind::parse(&row_str(row, "item_kind")?)?,
        product_id: row_opt_typed_id(row, "product_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        title: row_str(row, "title")?,
        hsn_sac_code: row_str(row, "hsn_sac_code")?,
        is_service: row_bool(row, "is_service")?,
        unit_amount_minor: row_paise(row, "unit_amount_minor")?,
        default_qty: row_u32(row, "default_qty")?,
        is_qty_mutable: row_bool(row, "is_qty_mutable")?,
        min_qty: row_u32(row, "min_qty")?,
        max_qty: row_u32(row, "max_qty")?,
        gst_rate_bps: row_u32(row, "gst_rate_bps")?,
        sort_order: row_i32(row, "sort_order")?,
    })
}

pub fn decode_plan_row(
    row: &Map<String, Value>,
    items: Vec<SubscriptionPlanItemDto>,
) -> Result<SubscriptionPlanDto, EngineError> {
    let custom_anchor_day = match row_opt_i64(row, "custom_anchor_day") {
        Some(v) => Some(u8::try_from(v).map_err(|_| EngineError::Permanent("Invalid custom_anchor_day".into()))?),
        None => None,
    };
    let max_cycles = match row_opt_i64(row, "max_cycles") {
        Some(v) => Some(u32::try_from(v).map_err(|_| EngineError::Permanent("Invalid max_cycles".into()))?),
        None => None,
    };
    Ok(SubscriptionPlanDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        slug: row_str(row, "slug")?,
        name: row_str(row, "name")?,
        description: row_opt_str(row, "description"),
        plan_kind: PlanKind::parse(&row_str(row, "plan_kind")?)?,
        is_active: row_bool(row, "is_active")?,
        is_public: row_bool(row, "is_public")?,
        billing_interval: BillingInterval::parse(&row_str(row, "billing_interval")?)?,
        interval_count: row_u32(row, "interval_count")?,
        follow_calendar_months: row_bool(row, "follow_calendar_months")?,
        anchor_day_policy: AnchorDayPolicy::parse(&row_str(row, "anchor_day_policy")?)?,
        custom_anchor_day,
        invoice_timing: InvoiceTiming::parse(&row_str(row, "invoice_timing")?)?,
        days_before_start: row_u32(row, "days_before_start")?,
        is_prepaid: row_bool(row, "is_prepaid")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        base_amount_minor: row_paise(row, "base_amount_minor")?,
        setup_fee_minor: row_paise(row, "setup_fee_minor")?,
        trial_days: row_u32(row, "trial_days")?,
        trial_requires_mandate: row_bool(row, "trial_requires_mandate")?,
        subscribe_discount_bps: row_u32(row, "subscribe_discount_bps")?,
        min_cycles: row_u32(row, "min_cycles")?,
        max_cycles,
        primary_product_id: row_opt_typed_id(row, "primary_product_id")?,
        primary_variant_id: row_opt_typed_id(row, "primary_variant_id")?,
        hsn_sac_code: row_str(row, "hsn_sac_code")?,
        is_service: row_bool(row, "is_service")?,
        gst_rate_bps: row_u32(row, "gst_rate_bps")?,
        tax_inclusive: row_bool(row, "tax_inclusive")?,
        max_dunning_attempts: row_u32(row, "max_dunning_attempts")?,
        grace_period_days: row_u32(row, "grace_period_days")?,
        days_until_due: row_u32(row, "days_until_due")?,
        cancel_after_grace: row_bool(row, "cancel_after_grace")?,
        late_fee_bps: row_u32(row, "late_fee_bps")?,
        require_rbi_pre_debit_notice: row_bool(row, "require_rbi_pre_debit_notice")?,
        pre_debit_lead_hours: row_i64(row, "pre_debit_lead_hours")?,
        auto_debit_afa_limit_minor: row_paise(row, "auto_debit_afa_limit_minor")?,
        max_late_catchup_cycles: row_u32(row, "max_late_catchup_cycles")?,
        pause_max_days: row_u32(row, "pause_max_days")?,
        allow_buyer_pause: row_bool(row, "allow_buyer_pause")?,
        allow_buyer_skip: row_bool(row, "allow_buyer_skip")?,
        allow_buyer_plan_switch: row_bool(row, "allow_buyer_plan_switch")?,
        items,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_mandate_row(row: &Map<String, Value>) -> Result<SubscriptionMandateDto, EngineError> {
    Ok(SubscriptionMandateDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        provider_id: row_str(row, "provider_id")?,
        mandate_kind: MandateKind::parse(&row_str(row, "mandate_kind")?)?,
        usage_mode: MandateUsageMode::parse(&row_str(row, "usage_mode")?)?,
        status: MandateStatus::parse(&row_str(row, "status")?)?,
        masked_instrument: row_str(row, "masked_instrument")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        max_amount_minor: row_paise(row, "max_amount_minor")?,
        total_debited_minor: row_paise(row, "total_debited_minor")?,
        debit_count: row_u32(row, "debit_count")?,
        frequency_hint: row_str(row, "frequency_hint")?,
        starts_at_ms: row_i64(row, "starts_at_ms")?,
        valid_until_ms: row_opt_i64(row, "valid_until_ms"),
        customer_accepted_at_ms: row_opt_i64(row, "customer_accepted_at_ms"),
        revoked_at_ms: row_opt_i64(row, "revoked_at_ms"),
        revoke_reason: row_opt_str(row, "revoke_reason"),
        last_debited_at_ms: row_opt_i64(row, "last_debited_at_ms"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_sub_item_row(row: &Map<String, Value>) -> Result<SubscriptionItemDto, EngineError> {
    Ok(SubscriptionItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_typed_id(row, "subscription_id")?,
        plan_item_id: row_opt_typed_id(row, "plan_item_id")?,
        item_kind: PlanItemKind::parse(&row_str(row, "item_kind")?)?,
        product_id: row_opt_typed_id(row, "product_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        title: row_str(row, "title")?,
        hsn_sac_code: row_str(row, "hsn_sac_code")?,
        is_service: row_bool(row, "is_service")?,
        qty: row_u32(row, "qty")?,
        unit_amount_minor: Paise(row_i64(row, "unit_amount_minor")?).validate_d1_safe()?,
        gst_rate_bps: row_u32(row, "gst_rate_bps")?,
        is_active: row_bool(row, "is_active")?,
    })
}

pub fn decode_subscription_row(
    row: &Map<String, Value>,
    items: Vec<SubscriptionItemDto>,
) -> Result<CustomerSubscriptionDto, EngineError> {
    Ok(CustomerSubscriptionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        plan_id: row_typed_id(row, "plan_id")?,
        mandate_id: row_opt_typed_id(row, "mandate_id")?,
        merchant_reference_id: row_opt_str(row, "merchant_reference_id"),
        status: SubscriptionStatus::parse(&row_str(row, "status")?)?,
        timezone: row_str(row, "timezone")?,
        timezone_offset_secs: row_i32(row, "timezone_offset_secs")?,
        anchor_day: row_u8(row, "anchor_day")?,
        anchor_month: row_u8(row, "anchor_month")?,
        started_at_ms: row_i64(row, "started_at_ms")?,
        trial_starts_at_ms: row_opt_i64(row, "trial_starts_at_ms"),
        trial_ends_at_ms: row_opt_i64(row, "trial_ends_at_ms"),
        current_period_start_ms: row_i64(row, "current_period_start_ms")?,
        current_period_end_ms: row_i64(row, "current_period_end_ms")?,
        next_billing_at_ms: row_i64(row, "next_billing_at_ms")?,
        pre_debit_notify_at_ms: row_opt_i64(row, "pre_debit_notify_at_ms"),
        last_billed_at_ms: row_opt_i64(row, "last_billed_at_ms"),
        pause_scheduled_at_ms: row_opt_i64(row, "pause_scheduled_at_ms"),
        paused_at_ms: row_opt_i64(row, "paused_at_ms"),
        pause_expires_at_ms: row_opt_i64(row, "pause_expires_at_ms"),
        cancel_at_period_end: row_bool(row, "cancel_at_period_end")?,
        cancel_scheduled_at_ms: row_opt_i64(row, "cancel_scheduled_at_ms"),
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        cancel_reason: row_opt_str(row, "cancel_reason"),
        completed_cycles: row_u32(row, "completed_cycles")?,
        skipped_cycles: row_u32(row, "skipped_cycles")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        recurring_subtotal_minor: row_paise(row, "recurring_subtotal_minor")?,
        discount_bps: row_u32(row, "discount_bps")?,
        discount_minor: row_paise(row, "discount_minor")?,
        credit_balance_minor: row_paise(row, "credit_balance_minor")?,
        tax_inclusive: row_bool(row, "tax_inclusive")?,
        seller_state_code: row_str(row, "seller_state_code")?,
        buyer_state_code: row_str(row, "buyer_state_code")?,
        buyer_gstin: row_opt_str(row, "buyer_gstin"),
        dunning_attempt: row_u32(row, "dunning_attempt")?,
        max_dunning_attempts: row_u32(row, "max_dunning_attempts")?,
        past_due_since_ms: row_opt_i64(row, "past_due_since_ms"),
        grace_ends_at_ms: row_opt_i64(row, "grace_ends_at_ms"),
        next_retry_at_ms: row_opt_i64(row, "next_retry_at_ms"),
        last_error_code: row_opt_str(row, "last_error_code"),
        last_error_message: row_opt_str(row, "last_error_message"),
        items,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
