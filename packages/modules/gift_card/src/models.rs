//! Core domain enums & DTOs for `storeos-gift-card`. Zero plaintext codes/PINs persisted in DTOs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CartId, CurrencyCode, CustomerId, GiftCardBatchId, GiftCardDesignId, GiftCardHoldId,
    GiftCardId, GiftCardTxId, OrderId, OrderItemId, ReturnId, SecretString, ShopId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GiftCardStatus {
    PendingPayment,
    Inactive,
    #[default]
    Active,
    PartiallyRedeemed,
    Exhausted,
    Deactivated,
    Expired,
    Voided,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GiftCardVoucherKind {
    #[default]
    Mpv,
    Spv,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GiftCardDeliveryStatus {
    #[default]
    Immediate,
    PendingSchedule,
    Delivered,
    Canceled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GiftCardHoldStatus {
    #[default]
    Active,
    PartiallyCaptured,
    Captured,
    Released,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GiftCardTxKind {
    Issued,
    Activated,
    TopUp,
    HoldPlaced,
    HoldCaptured,
    HoldReleased,
    Captured,
    Refunded,
    ClaimedToWallet,
    Expired,
    Deactivated,
    Reactivated,
    Voided,
    Adjusted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CardThemePreset {
    Birthday,
    Wedding,
    FestiveDiwali,
    Corporate,
    #[default]
    CustomCraft,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardPolicyDto {
    pub shop_id: ShopId,
    pub allow_mpv_zero_gst: bool,
    pub allow_spv: bool,
    pub allow_cod_for_digital_gift_card: bool,
    pub require_pin_for_storefront_redeem: bool,
    pub max_failed_pin_attempts: i64,
    pub base_lockout_ms: i64,
    pub hold_ttl_ms: i64,
    pub default_expiry_days: Option<i64>,
    pub reactivate_expired_on_refund: bool,
    pub refund_expiry_grace_days: i64,
    pub allow_stacking: bool,
    pub max_cards_per_checkout: i64,
    pub allow_store_credit_claim: bool,
    pub allow_guest_bearer_redeem: bool,
    pub default_code_prefix: String,
    pub default_code_segments: i64,
    pub default_segment_len: i64,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardDesignDto {
    pub id: GiftCardDesignId,
    pub shop_id: ShopId,
    pub name: String,
    pub theme_preset: CardThemePreset,
    pub background_color: String,
    pub text_color: String,
    pub accent_color: String,
    pub background_image_url: Option<String>,
    pub logo_url: Option<String>,
    pub default_message: Option<String>,
    pub custom_fonts: Map<String, Value>,
    pub allow_custom_message: bool,
    pub allow_scheduled_delivery: bool,
    pub is_active: bool,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardBatchDto {
    pub id: GiftCardBatchId,
    pub shop_id: ShopId,
    pub batch_code: String,
    pub title: String,
    pub currency_code: CurrencyCode,
    pub voucher_kind: GiftCardVoucherKind,
    pub spv_hsn_sac: Option<String>,
    pub spv_gst_rate_ppm: i64,
    pub spv_cess_ppm: i64,
    pub amount_per_card_minor: i64,
    pub requested_qty: i64,
    pub issued_qty: i64,
    pub design_id: Option<GiftCardDesignId>,
    pub expires_at_ms: Option<i64>,
    pub status: String,
    pub created_by: String,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardDto {
    pub id: GiftCardId,
    pub shop_id: ShopId,
    pub batch_id: Option<GiftCardBatchId>,
    pub design_id: Option<GiftCardDesignId>,
    pub code_prefix: String,
    pub last4: String,
    pub is_pin_required: bool,
    pub currency_code: CurrencyCode,
    pub initial_amount_minor: i64,
    pub topped_up_amount_minor: i64,
    pub remaining_amount_minor: i64,
    pub held_amount_minor: i64,
    pub available_amount_minor: i64,
    pub voucher_kind: GiftCardVoucherKind,
    pub spv_hsn_sac: Option<String>,
    pub spv_gst_rate_ppm: i64,
    pub spv_cess_ppm: i64,
    pub status: GiftCardStatus,
    pub delivery_status: GiftCardDeliveryStatus,
    pub deliver_at_ms: Option<i64>,
    pub delivered_at_ms: Option<i64>,
    pub assigned_customer_id: Option<CustomerId>,
    pub recipient_name: Option<String>,
    pub personal_message: Option<String>,
    pub purchased_order_id: Option<OrderId>,
    pub purchased_order_item_id: Option<OrderItemId>,
    pub purchased_cart_id: Option<CartId>,
    pub expires_at_ms: Option<i64>,
    pub failed_pin_attempts: i64,
    pub locked_until_ms: Option<i64>,
    pub disable_reason: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// One-time reveal wrapper returned strictly on minting/issuance — never persisted in DB.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssuedGiftCardRevealDto {
    pub card: GiftCardDto,
    pub plain_code: SecretString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_pin: Option<SecretString>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardHoldDto {
    pub id: GiftCardHoldId,
    pub shop_id: ShopId,
    pub gift_card_id: GiftCardId,
    pub cart_id: CartId,
    pub order_id: Option<OrderId>,
    pub currency_code: CurrencyCode,
    pub held_amount_minor: i64,
    pub captured_amount_minor: i64,
    pub released_amount_minor: i64,
    pub status: GiftCardHoldStatus,
    pub expires_at_ms: i64,
    pub idempotency_key: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftCardTxDto {
    pub id: GiftCardTxId,
    pub shop_id: ShopId,
    pub gift_card_id: GiftCardId,
    pub hold_id: Option<GiftCardHoldId>,
    pub tx_kind: GiftCardTxKind,
    pub amount_delta_minor: i64,
    pub held_delta_minor: i64,
    pub balance_after_minor: i64,
    pub held_after_minor: i64,
    pub order_id: Option<OrderId>,
    pub return_id: Option<ReturnId>,
    pub cart_id: Option<CartId>,
    pub reference_id: Option<String>,
    pub actor_label: String,
    pub reason: Option<String>,
    pub metadata: Map<String, Value>,
    pub idempotency_key: Option<String>,
    pub created_at_ms: i64,
}
