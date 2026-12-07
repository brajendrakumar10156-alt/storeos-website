//! Operational enums & DTOs (`OrderChange`, `Return`, QC, `Claim`, `Exchange`,
//! Admin-panel `StoreOrderPolicyDto`, Anti-RTO hash records, transfers & timeline) for `storeos-order`.

use crate::models::{HydratedOrderDto, OrderSummaryTotals};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CustomerId, LocationId, OrderChangeActionId, OrderChangeId, OrderClaimId, OrderClaimImageId,
    OrderClaimItemId, OrderExchangeId, OrderExchangeItemId, OrderId, OrderItemId, ReturnId,
    ReturnItemId, ReturnReasonId, ShopId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderChangeLockMode {
    #[default]
    Hybrid,
    StrictSingle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CancelPolicyMode {
    NeverCancel,
    TimeWindow,
    #[default]
    BeforeShipment,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CodRefundMode {
    #[default]
    StoreWalletOnly,
    PayoutAfterQc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderChangeType {
    Edit,
    ReturnRequest,
    ReturnReceive,
    Exchange,
    Claim,
    CreditLine,
    Transfer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderChangeStatus {
    #[default]
    Pending,
    Requested,
    Confirmed,
    Declined,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderChangeActionKind {
    ItemAdd,
    ItemUpdate,
    ItemRemove,
    ShippingAdd,
    ShippingRemove,
    ReturnItem,
    ReceiveReturnItem,
    ReceiveDamagedReturnItem,
    WriteOffItem,
    CreditLineAdd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ReturnStatus {
    Open,
    #[default]
    Requested,
    Approved,
    PartiallyReceived,
    Received,
    Refunded,
    Canceled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ReturnRefundMethod {
    #[default]
    OriginalPayment,
    StoreCredit,
    GiftCard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderClaimType {
    Refund,
    Replace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderClaimReason {
    #[default]
    Damaged,
    WrongItem,
    MissingItem,
    ProductionFailure,
    SizeExchange,
    WeightDiscrepancy,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderClaimStatus {
    #[default]
    Open,
    Requested,
    Approved,
    Rejected,
    Replaced,
    Refunded,
    Canceled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderTransferStatus {
    #[default]
    Pending,
    Accepted,
    Declined,
    Canceled,
    Expired,
}

/// 100% Admin-panel configurable per-shop policies (zero hardcoded fees or rigid locks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreOrderPolicyDto {
    pub shop_id: ShopId,
    pub order_change_lock_mode: OrderChangeLockMode,
    pub cancel_mode: CancelPolicyMode,
    pub cancel_window_mins: i64,
    pub require_login_for_checkout: bool,
    pub allow_guest_cancel: bool,
    pub guest_lookup_expiry_days: i64,
    pub auto_expire_unconfirmed_mins: Option<i64>,
    pub return_enabled: bool,
    pub refund_enabled: bool,
    pub exchange_enabled: bool,
    pub return_window_days: i64,
    pub require_unboxing_video: bool,
    pub require_open_box_otp_above_minor: Option<i64>,
    pub require_qc_before_refund: bool,
    pub require_pack_photo: bool,
    pub cod_refund_mode: CodRefundMode,
    pub remorse_restocking_fee_minor: i64,
    pub exchange_bonus_bps: i64,
    pub max_returns_per_customer_30d: i64,
    pub rto_shield_enabled: bool,
    pub rto_cod_otp_threshold: i64,
    pub rto_hide_cod_threshold: i64,
    pub rto_cod_surcharge_minor: i64,
    pub allow_multiple_po: bool,
    pub updated_at_ms: i64,
}

impl StoreOrderPolicyDto {
    pub fn default_for_shop(shop_id: ShopId, now_ms: i64) -> Self {
        Self {
            shop_id,
            order_change_lock_mode: OrderChangeLockMode::Hybrid,
            cancel_mode: CancelPolicyMode::BeforeShipment,
            cancel_window_mins: 60,
            require_login_for_checkout: true,
            allow_guest_cancel: false,
            guest_lookup_expiry_days: 30,
            auto_expire_unconfirmed_mins: None,
            return_enabled: true,
            refund_enabled: true,
            exchange_enabled: true,
            return_window_days: 7,
            require_unboxing_video: false,
            require_open_box_otp_above_minor: None,
            require_qc_before_refund: true,
            require_pack_photo: false,
            cod_refund_mode: CodRefundMode::StoreWalletOnly,
            remorse_restocking_fee_minor: 0,
            exchange_bonus_bps: 0,
            max_returns_per_customer_30d: 3,
            rto_shield_enabled: true,
            rto_cod_otp_threshold: 50,
            rto_hide_cod_threshold: 80,
            rto_cod_surcharge_minor: 0,
            allow_multiple_po: false,
            updated_at_ms: now_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderChangeActionDto {
    pub id: OrderChangeActionId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_change_id: OrderChangeId,
    pub return_id: Option<ReturnId>,
    pub claim_id: Option<OrderClaimId>,
    pub exchange_id: Option<OrderExchangeId>,
    pub ordering: i64,
    pub version: i64,
    pub action: OrderChangeActionKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub amount_minor: Option<i64>,
    pub internal_note: Option<String>,
    pub details: Map<String, Value>,
    pub applied: bool,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderChangeDto {
    pub id: OrderChangeId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub return_id: Option<ReturnId>,
    pub claim_id: Option<OrderClaimId>,
    pub exchange_id: Option<OrderExchangeId>,
    pub version: i64,
    pub change_type: OrderChangeType,
    pub description: Option<String>,
    pub status: OrderChangeStatus,
    pub internal_note: Option<String>,
    pub created_by: Option<String>,
    pub requested_by: Option<String>,
    pub requested_at_ms: Option<i64>,
    pub confirmed_by: Option<String>,
    pub confirmed_at_ms: Option<i64>,
    pub declined_by: Option<String>,
    pub declined_reason: Option<String>,
    pub declined_at_ms: Option<i64>,
    pub canceled_by: Option<String>,
    pub canceled_at_ms: Option<i64>,
    pub carry_over_promotions: bool,
    pub no_notification: bool,
    pub metadata: Map<String, Value>,
    pub actions: Vec<OrderChangeActionDto>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderChangePreviewDto {
    pub order_change: OrderChangeDto,
    pub preview_order: HydratedOrderDto,
    pub summary_diff: OrderSummaryTotals,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnReasonDto {
    pub id: ReturnReasonId,
    pub shop_id: ShopId,
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub parent_return_reason_id: Option<ReturnReasonId>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnItemDto {
    pub id: ReturnItemId,
    pub shop_id: ShopId,
    pub return_id: ReturnId,
    pub order_id: OrderId,
    pub item_id: OrderItemId,
    pub reason_id: Option<ReturnReasonId>,
    pub quantity: i64,
    pub received_quantity: i64,
    pub good_quantity: i64,
    pub damaged_or_fraud_quantity: i64,
    pub is_remorse_return: bool,
    pub counted_share_bps: i64,
    pub note: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnDto {
    pub id: ReturnId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_version: i64,
    pub display_id: String,
    pub customer_id: Option<CustomerId>,
    pub status: ReturnStatus,
    pub location_id: Option<LocationId>,
    pub refund_method: ReturnRefundMethod,
    pub restocking_fee_minor: i64,
    pub refund_amount_minor: i64,
    pub unboxing_video_b2_key: Option<String>,
    pub serial_returner_flagged: bool,
    pub qc_passed: Option<bool>,
    pub qc_notes: Option<String>,
    pub qc_reviewed_by: Option<String>,
    pub qc_reviewed_at_ms: Option<i64>,
    pub items: Vec<ReturnItemDto>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderClaimImageDto {
    pub id: OrderClaimImageId,
    pub shop_id: ShopId,
    pub claim_item_id: OrderClaimItemId,
    pub b2_object_key: String,
    pub url: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderClaimItemDto {
    pub id: OrderClaimItemId,
    pub shop_id: ShopId,
    pub claim_id: OrderClaimId,
    pub order_id: OrderId,
    pub item_id: OrderItemId,
    pub reason: OrderClaimReason,
    pub quantity: i64,
    pub is_additional_item: bool,
    pub unit_price_minor: Option<i64>,
    pub note: Option<String>,
    pub images: Vec<OrderClaimImageDto>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderClaimDto {
    pub id: OrderClaimId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_version: i64,
    pub display_id: String,
    pub customer_id: Option<CustomerId>,
    pub claim_type: OrderClaimType,
    pub status: OrderClaimStatus,
    pub refund_method: ReturnRefundMethod,
    pub refund_amount_minor: i64,
    pub unboxing_video_b2_key: Option<String>,
    pub return_id: Option<ReturnId>,
    pub items: Vec<OrderClaimItemDto>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderExchangeItemDto {
    pub id: OrderExchangeItemId,
    pub shop_id: ShopId,
    pub exchange_id: OrderExchangeId,
    pub order_id: OrderId,
    pub item_id: OrderItemId,
    pub quantity: i64,
    pub unit_price_minor: Option<i64>,
    pub note: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderExchangeDto {
    pub id: OrderExchangeId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_version: i64,
    pub display_id: String,
    pub difference_due_minor: i64,
    pub exchange_bonus_minor: i64,
    pub allow_backorder: bool,
    pub return_id: Option<ReturnId>,
    pub additional_items: Vec<OrderExchangeItemDto>,
    pub canceled_at_ms: Option<i64>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub use crate::models_summary::{
    OrderTimelineEventDto, OrderTransferRequestDto, RtoAnalyticsSummaryDto,
};
