//! Validated input structs for `storeos-gift-card`. Secrets always wrapped in `SecretString`.

use crate::models::{CardThemePreset, GiftCardVoucherKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::{
    CartId, CurrencyCode, CustomerId, GiftCardDesignId, GiftCardId, OrderId, OrderItemId,
    ReturnId, SecretString,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GiftCardCryptoConfig {
    pub hmac_pepper: SecretString,
    pub master_seal_key: SecretString,
    #[serde(default)]
    pub kdf_profile: PasswordKdfProfile,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGiftCardPolicyInput {
    pub allow_mpv_zero_gst: Option<bool>,
    pub allow_spv: Option<bool>,
    pub allow_cod_for_digital_gift_card: Option<bool>,
    pub require_pin_for_storefront_redeem: Option<bool>,
    pub max_failed_pin_attempts: Option<i64>,
    pub base_lockout_ms: Option<i64>,
    pub hold_ttl_ms: Option<i64>,
    pub default_expiry_days: Option<Option<i64>>,
    pub reactivate_expired_on_refund: Option<bool>,
    pub refund_expiry_grace_days: Option<i64>,
    pub allow_stacking: Option<bool>,
    pub max_cards_per_checkout: Option<i64>,
    pub allow_store_credit_claim: Option<bool>,
    pub allow_guest_bearer_redeem: Option<bool>,
    pub default_code_prefix: Option<String>,
    pub default_code_segments: Option<i64>,
    pub default_segment_len: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertGiftCardDesignInput {
    pub id: Option<GiftCardDesignId>,
    pub name: String,
    #[serde(default)]
    pub theme_preset: CardThemePreset,
    pub background_color: String,
    pub text_color: String,
    pub accent_color: String,
    pub background_image_url: Option<String>,
    pub logo_url: Option<String>,
    pub default_message: Option<String>,
    #[serde(default)]
    pub custom_fonts: Map<String, Value>,
    #[serde(default = "default_true")]
    pub allow_custom_message: bool,
    #[serde(default = "default_true")]
    pub allow_scheduled_delivery: bool,
    #[serde(default = "default_true")]
    pub is_active: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    pub expected_version: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueGiftCardInput {
    pub design_id: Option<GiftCardDesignId>,
    pub currency_code: CurrencyCode,
    pub initial_amount_minor: i64,
    #[serde(default = "default_one")]
    pub quantity: i64,
    #[serde(default)]
    pub voucher_kind: GiftCardVoucherKind,
    pub spv_hsn_sac: Option<String>,
    #[serde(default)]
    pub spv_gst_rate_ppm: i64,
    #[serde(default)]
    pub spv_cess_ppm: i64,
    #[serde(default)]
    pub custom_code: Option<SecretString>,
    pub pin: Option<SecretString>,
    #[serde(default)]
    pub pending_payment_activation: bool,
    pub deliver_at_ms: Option<i64>,
    pub assigned_customer_id: Option<CustomerId>,
    pub assigned_email: Option<SecretString>,
    pub recipient_name: Option<String>,
    pub recipient_contact: Option<SecretString>,
    pub personal_message: Option<String>,
    pub purchased_order_id: Option<OrderId>,
    pub purchased_order_item_id: Option<OrderItemId>,
    pub purchased_cart_id: Option<CartId>,
    pub expires_at_ms: Option<i64>,
    pub code_prefix_override: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateGiftCardBatchInput {
    pub batch_code: String,
    pub title: String,
    pub design_id: Option<GiftCardDesignId>,
    pub currency_code: CurrencyCode,
    pub amount_per_card_minor: i64,
    pub quantity: i64,
    #[serde(default)]
    pub voucher_kind: GiftCardVoucherKind,
    pub spv_hsn_sac: Option<String>,
    #[serde(default)]
    pub spv_gst_rate_ppm: i64,
    #[serde(default)]
    pub spv_cess_ppm: i64,
    pub pin_for_all: Option<SecretString>,
    #[serde(default)]
    pub generate_random_pin_per_card: bool,
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub initial_inactive: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyGiftCardInput {
    pub code: SecretString,
    pub pin: Option<SecretString>,
    pub currency_code: Option<CurrencyCode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlaceGiftCardHoldInput {
    pub code: SecretString,
    pub pin: Option<SecretString>,
    pub cart_id: CartId,
    pub currency_code: CurrencyCode,
    pub amount_minor: i64,
    pub existing_cart_card_count: i64,
    pub idempotency_key: String,
    pub ttl_ms_override: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureGiftCardHoldInput {
    pub hold_id: storeos_kernel::types::GiftCardHoldId,
    pub order_id: OrderId,
    pub capture_amount_minor: Option<i64>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseGiftCardHoldInput {
    pub hold_id: storeos_kernel::types::GiftCardHoldId,
    #[serde(default)]
    pub cart_id: Option<CartId>,
    #[serde(default)]
    pub code: Option<SecretString>,
    #[serde(default)]
    pub pin: Option<SecretString>,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefundToGiftCardInput {
    pub gift_card_id: GiftCardId,
    pub order_id: OrderId,
    pub return_id: Option<ReturnId>,
    pub amount_minor: i64,
    pub reason: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TopUpGiftCardInput {
    pub gift_card_id: GiftCardId,
    pub amount_minor: i64,
    pub reason: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaimGiftCardToWalletInput {
    pub code: SecretString,
    pub pin: Option<SecretString>,
    pub customer_id: CustomerId,
    pub currency_code: CurrencyCode,
    pub claim_email: Option<SecretString>,
}

fn default_true() -> bool {
    true
}

fn default_one() -> i64 {
    1
}
