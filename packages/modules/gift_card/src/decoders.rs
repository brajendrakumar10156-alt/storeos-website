//! D1/SQLite row decoders for `storeos-gift-card`.
//! Secret columns (`pin_hash_phc`, `code_hmac`, `scheduled_code_sealed`, `recipient_contact_sealed`)
//! are decoded ONLY into explicit internal `StoredGiftCardRecord` — never leaked to `GiftCardDto`!

use crate::models::{
    CardThemePreset, GiftCardBatchDto, GiftCardDeliveryStatus, GiftCardDesignDto, GiftCardDto,
    GiftCardHoldDto, GiftCardHoldStatus, GiftCardPolicyDto, GiftCardStatus, GiftCardTxDto,
    GiftCardTxKind, GiftCardVoucherKind,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId};
use storeos_mod_common::rows::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn opt_str_sql(v: Option<&str>) -> storeos_kernel::db::SqlValue {
    match v {
        Some(s) => s.to_string().into(),
        None => storeos_kernel::db::SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> storeos_kernel::db::SqlValue {
    match v {
        Some(n) => n.into(),
        None => storeos_kernel::db::SqlValue::Null,
    }
}

fn parse_enum<T: FromStr>(raw: &str, code: &'static str, label: &str) -> Result<T, EngineError> {
    raw.trim().parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Corrupt {label} '{raw}'"),
    })
}

pub(crate) fn default_policy(shop_id: ShopId, now_ms: i64) -> GiftCardPolicyDto {
    GiftCardPolicyDto {
        shop_id,
        allow_mpv_zero_gst: true,
        allow_spv: true,
        allow_cod_for_digital_gift_card: false,
        require_pin_for_storefront_redeem: false,
        max_failed_pin_attempts: 5,
        base_lockout_ms: 60_000,
        hold_ttl_ms: 900_000,
        default_expiry_days: Some(365),
        reactivate_expired_on_refund: true,
        refund_expiry_grace_days: 90,
        allow_stacking: true,
        max_cards_per_checkout: 10,
        allow_store_credit_claim: true,
        allow_guest_bearer_redeem: true,
        default_code_prefix: "GC".to_string(),
        default_code_segments: 4,
        default_segment_len: 4,
        version: 1,
        updated_at_ms: now_ms,
    }
}

pub fn decode_policy_row(r: &Map<String, Value>) -> Result<GiftCardPolicyDto, EngineError> {
    Ok(GiftCardPolicyDto {
        shop_id: row_typed_id(r, "shop_id")?,
        allow_mpv_zero_gst: row_bool(r, "allow_mpv_zero_gst")?,
        allow_spv: row_bool(r, "allow_spv")?,
        allow_cod_for_digital_gift_card: row_bool(r, "allow_cod_for_digital_gift_card")?,
        require_pin_for_storefront_redeem: row_bool(r, "require_pin_for_storefront_redeem")?,
        max_failed_pin_attempts: row_i64(r, "max_failed_pin_attempts")?,
        base_lockout_ms: row_i64(r, "base_lockout_ms")?,
        hold_ttl_ms: row_i64(r, "hold_ttl_ms")?,
        default_expiry_days: row_opt_i64(r, "default_expiry_days"),
        reactivate_expired_on_refund: row_bool(r, "reactivate_expired_on_refund")?,
        refund_expiry_grace_days: row_i64(r, "refund_expiry_grace_days")?,
        allow_stacking: row_bool(r, "allow_stacking")?,
        max_cards_per_checkout: row_i64(r, "max_cards_per_checkout")?,
        allow_store_credit_claim: row_bool(r, "allow_store_credit_claim")?,
        allow_guest_bearer_redeem: row_bool(r, "allow_guest_bearer_redeem")?,
        default_code_prefix: row_str(r, "default_code_prefix")?,
        default_code_segments: row_i64(r, "default_code_segments")?,
        default_segment_len: row_i64(r, "default_segment_len")?,
        version: row_i64(r, "version")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_design_row(r: &Map<String, Value>) -> Result<GiftCardDesignDto, EngineError> {
    Ok(GiftCardDesignDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        name: row_str(r, "name")?,
        theme_preset: parse_enum(&row_str(r, "theme_preset")?, "CORRUPT_PRESET", "theme_preset")?,
        background_color: row_str(r, "background_color")?,
        text_color: row_str(r, "text_color")?,
        accent_color: row_str(r, "accent_color")?,
        background_image_url: row_opt_str(r, "background_image_url"),
        logo_url: row_opt_str(r, "logo_url"),
        default_message: row_opt_str(r, "default_message"),
        custom_fonts: row_json_map(r, "custom_fonts_json")?,
        allow_custom_message: row_bool(r, "allow_custom_message")?,
        allow_scheduled_delivery: row_bool(r, "allow_scheduled_delivery")?,
        is_active: row_bool(r, "is_active")?,
        metadata: row_json_map(r, "metadata_json")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_batch_row(r: &Map<String, Value>) -> Result<GiftCardBatchDto, EngineError> {
    Ok(GiftCardBatchDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        batch_code: row_str(r, "batch_code")?,
        title: row_str(r, "title")?,
        currency_code: CurrencyCode::parse(&row_str(r, "currency_code")?)?,
        voucher_kind: parse_enum(&row_str(r, "voucher_kind")?, "CORRUPT_VOUCHER_KIND", "voucher_kind")?,
        spv_hsn_sac: row_opt_str(r, "spv_hsn_sac"),
        spv_gst_rate_ppm: row_i64(r, "spv_gst_rate_ppm")?,
        spv_cess_ppm: row_i64(r, "spv_cess_ppm")?,
        amount_per_card_minor: row_i64(r, "amount_per_card_minor")?,
        requested_qty: row_i64(r, "requested_qty")?,
        issued_qty: row_i64(r, "issued_qty")?,
        design_id: row_opt_typed_id(r, "design_id")?,
        expires_at_ms: row_opt_i64(r, "expires_at_ms"),
        status: row_str(r, "status")?,
        created_by: row_str(r, "created_by")?,
        metadata: row_json_map(r, "metadata_json")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct StoredGiftCardRecord {
    pub dto: GiftCardDto,
    pub pin_hash_phc: Option<String>,
    pub assigned_email_hmac: Option<String>,
    pub recipient_contact_sealed: Option<String>,
    pub scheduled_code_sealed: Option<String>,
}

pub(crate) fn decode_stored_card_row(r: &Map<String, Value>) -> Result<StoredGiftCardRecord, EngineError> {
    let rem = row_i64(r, "remaining_amount_minor")?;
    let held = row_i64(r, "held_amount_minor")?;
    let dto = GiftCardDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        batch_id: row_opt_typed_id(r, "batch_id")?,
        design_id: row_opt_typed_id(r, "design_id")?,
        code_prefix: row_str(r, "code_prefix")?,
        last4: row_str(r, "last4")?,
        is_pin_required: row_bool(r, "is_pin_required")?,
        currency_code: CurrencyCode::parse(&row_str(r, "currency_code")?)?,
        initial_amount_minor: row_i64(r, "initial_amount_minor")?,
        topped_up_amount_minor: row_i64(r, "topped_up_amount_minor")?,
        remaining_amount_minor: rem,
        held_amount_minor: held,
        available_amount_minor: rem.saturating_sub(held).max(0),
        voucher_kind: parse_enum(&row_str(r, "voucher_kind")?, "CORRUPT_VOUCHER_KIND", "voucher_kind")?,
        spv_hsn_sac: row_opt_str(r, "spv_hsn_sac"),
        spv_gst_rate_ppm: row_i64(r, "spv_gst_rate_ppm")?,
        spv_cess_ppm: row_i64(r, "spv_cess_ppm")?,
        status: parse_enum::<GiftCardStatus>(&row_str(r, "status")?, "CORRUPT_GC_STATUS", "status")?,
        delivery_status: parse_enum::<GiftCardDeliveryStatus>(&row_str(r, "delivery_status")?, "CORRUPT_DELIV_STATUS", "delivery_status")?,
        deliver_at_ms: row_opt_i64(r, "deliver_at_ms"),
        delivered_at_ms: row_opt_i64(r, "delivered_at_ms"),
        assigned_customer_id: row_opt_typed_id(r, "assigned_customer_id")?,
        recipient_name: row_opt_str(r, "recipient_name"),
        personal_message: row_opt_str(r, "personal_message"),
        purchased_order_id: row_opt_typed_id(r, "purchased_order_id")?,
        purchased_order_item_id: row_opt_typed_id(r, "purchased_order_item_id")?,
        purchased_cart_id: row_opt_typed_id(r, "purchased_cart_id")?,
        expires_at_ms: row_opt_i64(r, "expires_at_ms"),
        failed_pin_attempts: row_i64(r, "failed_pin_attempts")?,
        locked_until_ms: row_opt_i64(r, "locked_until_ms"),
        disable_reason: row_opt_str(r, "disable_reason"),
        metadata: row_json_map(r, "metadata_json")?,
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    };
    Ok(StoredGiftCardRecord {
        dto,
        pin_hash_phc: row_opt_str(r, "pin_hash_phc"),
        assigned_email_hmac: row_opt_str(r, "assigned_email_hmac"),
        recipient_contact_sealed: row_opt_str(r, "recipient_contact_sealed"),
        scheduled_code_sealed: row_opt_str(r, "scheduled_code_sealed"),
    })
}

pub fn decode_hold_row(r: &Map<String, Value>) -> Result<GiftCardHoldDto, EngineError> {
    Ok(GiftCardHoldDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        gift_card_id: row_typed_id(r, "gift_card_id")?,
        cart_id: row_typed_id(r, "cart_id")?,
        order_id: row_opt_typed_id(r, "order_id")?,
        currency_code: CurrencyCode::parse(&row_str(r, "currency_code")?)?,
        held_amount_minor: row_i64(r, "held_amount_minor")?,
        captured_amount_minor: row_i64(r, "captured_amount_minor")?,
        released_amount_minor: row_i64(r, "released_amount_minor")?,
        status: parse_enum::<GiftCardHoldStatus>(&row_str(r, "status")?, "CORRUPT_HOLD_STATUS", "status")?,
        expires_at_ms: row_i64(r, "expires_at_ms")?,
        idempotency_key: row_opt_str(r, "idempotency_key"),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}

pub fn decode_tx_row(r: &Map<String, Value>) -> Result<GiftCardTxDto, EngineError> {
    Ok(GiftCardTxDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        gift_card_id: row_typed_id(r, "gift_card_id")?,
        hold_id: row_opt_typed_id(r, "hold_id")?,
        tx_kind: parse_enum::<GiftCardTxKind>(&row_str(r, "tx_kind")?, "CORRUPT_TX_KIND", "tx_kind")?,
        amount_delta_minor: row_i64(r, "amount_delta_minor")?,
        held_delta_minor: row_i64(r, "held_delta_minor")?,
        balance_after_minor: row_i64(r, "balance_after_minor")?,
        held_after_minor: row_i64(r, "held_after_minor")?,
        order_id: row_opt_typed_id(r, "order_id")?,
        return_id: row_opt_typed_id(r, "return_id")?,
        cart_id: row_opt_typed_id(r, "cart_id")?,
        reference_id: row_opt_str(r, "reference_id"),
        actor_label: row_str(r, "actor_label")?,
        reason: row_opt_str(r, "reason"),
        metadata: row_json_map(r, "metadata_json")?,
        idempotency_key: row_opt_str(r, "idempotency_key"),
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub(crate) fn _use_preset_variants(_: CardThemePreset, _: GiftCardVoucherKind) {}
