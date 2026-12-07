//! Fail-closed row decoders for mandates, tenant subscriptions, overrides, wallets & usage periods.

pub use crate::decoders_plans::{
    decode_coupon_row, decode_global_controls_row, decode_plan_row,
};
use crate::decoders_plans::{
    row_i32, row_json_typed, row_opt_u32, row_u32, row_u8,
};
use crate::models::{
    PlatformGstTreatment, PlatformMandateDto, PlatformMandateKind, PlatformMandateStatus,
    PlatformSubscriptionState, TenantEntitlementOverridesDto, TenantPlatformSubscriptionDto,
};
use crate::models_ops::{PlatformUsageWalletDto, PlatformWalletEntryDto};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise,
    row_str, row_typed_id, BillingInterval,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformUsagePeriodRow {
    pub id: String,
    pub used_units: i64,
    pub billed_overage_units: i64,
    pub version: i64,
}

pub fn decode_mandate_row(row: &Map<String, Value>) -> Result<PlatformMandateDto, EngineError> {
    Ok(PlatformMandateDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        provider_id: row_str(row, "provider_id")?,
        mandate_kind: PlatformMandateKind::parse(&row_str(row, "mandate_kind")?)?,
        status: PlatformMandateStatus::parse(&row_str(row, "status")?)?,
        masked_instrument: row_str(row, "masked_instrument")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        max_amount_minor: row_paise(row, "max_amount_minor")?,
        total_debited_minor: row_paise(row, "total_debited_minor")?,
        debit_count: row_u32(row, "debit_count")?,
        starts_at_ms: row_i64(row, "starts_at_ms")?,
        valid_until_ms: row_opt_i64(row, "valid_until_ms"),
        customer_accepted_at_ms: row_opt_i64(row, "customer_accepted_at_ms"),
        revoked_at_ms: row_opt_i64(row, "revoked_at_ms"),
        revoke_reason: row_opt_str(row, "revoke_reason"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

/// Returns `(provider_mandate_token_sealed, provider_customer_id_sealed)` ONLY for MIT provider execution.
pub fn decode_mandate_sealed_secrets(
    row: &Map<String, Value>,
) -> (Option<String>, Option<String>) {
    (
        row_opt_str(row, "provider_mandate_token_sealed"),
        row_opt_str(row, "provider_customer_id_sealed"),
    )
}

pub fn decode_subscription_row(
    row: &Map<String, Value>,
) -> Result<TenantPlatformSubscriptionDto, EngineError> {
    Ok(TenantPlatformSubscriptionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        plan_id: row_typed_id(row, "plan_id")?,
        plan_key: row_str(row, "plan_key")?,
        plan_version: row_i64(row, "plan_version")?,
        mandate_id: row_opt_typed_id(row, "mandate_id")?,
        coupon_id: row_opt_typed_id(row, "coupon_id")?,
        remaining_coupon_cycles: row_u32(row, "remaining_coupon_cycles")?,
        remaining_intro_cycles: row_u32(row, "remaining_intro_cycles")?,
        state: PlatformSubscriptionState::parse(&row_str(row, "state")?)?,
        is_grandfathered: row_bool(row, "is_grandfathered")?,
        plan_snapshot: row_json_typed(row, "plan_snapshot_json")?,
        timezone: row_str(row, "timezone")?,
        timezone_offset_secs: row_i32(row, "timezone_offset_secs")?,
        anchor_day: row_u8(row, "anchor_day")?,
        anchor_month: row_u8(row, "anchor_month")?,
        billing_interval: BillingInterval::parse(&row_str(row, "billing_interval")?)?,
        interval_count: row_u32(row, "interval_count")?,
        follow_calendar_months: row_bool(row, "follow_calendar_months")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        contracted_price_minor: row_paise(row, "contracted_price_minor")?,
        credit_balance_minor: row_paise(row, "credit_balance_minor")?,
        receivable_balance_minor: row_paise(row, "receivable_balance_minor")?,
        gst_treatment: PlatformGstTreatment::parse(&row_str(row, "gst_treatment")?)?,
        buyer_country_code: row_str(row, "buyer_country_code")?,
        buyer_state_code: row_str(row, "buyer_state_code")?,
        buyer_gstin: row_opt_str(row, "buyer_gstin"),
        tax_inclusive: row_bool(row, "tax_inclusive")?,
        b2b_net_terms_days: row_u32(row, "b2b_net_terms_days")?,
        started_at_ms: row_i64(row, "started_at_ms")?,
        trial_starts_at_ms: row_opt_i64(row, "trial_starts_at_ms"),
        trial_ends_at_ms: row_opt_i64(row, "trial_ends_at_ms"),
        current_period_start_ms: row_i64(row, "current_period_start_ms")?,
        current_period_end_ms: row_i64(row, "current_period_end_ms")?,
        next_billing_at_ms: row_i64(row, "next_billing_at_ms")?,
        pre_debit_notify_at_ms: row_opt_i64(row, "pre_debit_notify_at_ms"),
        grace_ends_at_ms: row_opt_i64(row, "grace_ends_at_ms"),
        halted_at_ms: row_opt_i64(row, "halted_at_ms"),
        halt_reason: row_opt_str(row, "halt_reason"),
        dunning_attempt: row_u32(row, "dunning_attempt")?,
        max_dunning_attempts: row_u32(row, "max_dunning_attempts")?,
        next_retry_at_ms: row_opt_i64(row, "next_retry_at_ms"),
        cancel_at_period_end: row_bool(row, "cancel_at_period_end")?,
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        cancel_reason: row_opt_str(row, "cancel_reason"),
        last_error_code: row_opt_str(row, "last_error_code"),
        last_error_message: row_opt_str(row, "last_error_message"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

/// Reads internal security hashes (`billing_client_secret_hmac`, `billing_secret_expires_at_ms`, `domain_binding_hash`).
pub fn decode_subscription_security_fields(
    row: &Map<String, Value>,
) -> (Option<String>, Option<i64>, Option<String>) {
    (
        row_opt_str(row, "billing_client_secret_hmac"),
        row_opt_i64(row, "billing_secret_expires_at_ms"),
        row_opt_str(row, "domain_binding_hash"),
    )
}

pub fn decode_entitlement_overrides_row(
    row: &Map<String, Value>,
) -> Result<TenantEntitlementOverridesDto, EngineError> {
    Ok(TenantEntitlementOverridesDto {
        shop_id: row_typed_id(row, "shop_id")?,
        extra_staff: row_i64(row, "extra_staff")?,
        extra_products: row_i64(row, "extra_products")?,
        extra_locations: row_i64(row, "extra_locations")?,
        extra_custom_domains: row_i64(row, "extra_custom_domains")?,
        extra_webhooks: row_i64(row, "extra_webhooks")?,
        extra_b2_bytes: row_i64(row, "extra_b2_bytes")?,
        extra_d1_writes: row_i64(row, "extra_d1_writes")?,
        extra_ai_builds: row_i64(row, "extra_ai_builds")?,
        extra_ai_tokens: row_i64(row, "extra_ai_tokens")?,
        custom_quotas: row_json_typed(row, "custom_quotas_json")?,
        feature_overrides: row_json_typed(row, "feature_overrides_json")?,
        override_gmv_fee_bps: row_opt_u32(row, "override_gmv_fee_bps")?,
        flex_overage_enabled: row_bool(row, "flex_overage_enabled")?,
        flex_overage_cap_minor: row_paise(row, "flex_overage_cap_minor")?,
        allow_overage_from_wallet: row_bool(row, "allow_overage_from_wallet")?,
        no_dunning_followup: row_bool(row, "no_dunning_followup")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_wallet_row(row: &Map<String, Value>) -> Result<PlatformUsageWalletDto, EngineError> {
    Ok(PlatformUsageWalletDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        balance_minor: row_paise(row, "balance_minor")?,
        reserved_minor: row_paise(row, "reserved_minor")?,
        current_period_overage_minor: row_paise(row, "current_period_overage_minor")?,
        low_balance_threshold_minor: row_paise(row, "low_balance_threshold_minor")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_wallet_entry_row(
    row: &Map<String, Value>,
) -> Result<PlatformWalletEntryDto, EngineError> {
    Ok(PlatformWalletEntryDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        wallet_id: row_typed_id(row, "wallet_id")?,
        entry_kind: row_str(row, "entry_kind")?,
        idempotency_key: row_str(row, "idempotency_key")?,
        resource_key: row_opt_str(row, "resource_key"),
        units_delta: row_i64(row, "units_delta")?,
        amount_minor: row_i64(row, "amount_minor")?,
        balance_after_minor: row_paise(row, "balance_after_minor")?,
        reference_id: row_opt_str(row, "reference_id"),
        note: row_opt_str(row, "note"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_usage_period_row(
    row: &Map<String, Value>,
) -> Result<PlatformUsagePeriodRow, EngineError> {
    Ok(PlatformUsagePeriodRow {
        id: row_str(row, "id")?,
        used_units: row_i64(row, "used_units")?,
        billed_overage_units: row_i64(row, "billed_overage_units")?,
        version: row_i64(row, "version")?,
    })
}
