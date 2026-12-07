//! Validated input structs for `storeos-order` (`Placement`, `Draft`, `OrderChange`,
//! `Return`/`QC`, `Claim`, `Exchange`, `Policy`, `RTO`, `Transfer`, and `List` queries).

use crate::models::{
    OrderCreditLineKind, OrderOrigin, OrderPaymentMode, OrderTaxCategory,
};
use crate::models_ops::{
    CancelPolicyMode, CodRefundMode, OrderChangeActionKind, OrderChangeLockMode,
    OrderChangeType, OrderClaimReason, OrderClaimType, ReturnRefundMethod,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_cart::models::{CartLineKind, TaxComponent};
use storeos_fulfillment::models_logistics::AdvanceCodPolicy;
use storeos_kernel::types::{
    CartId, CompanyId, CurrencyCode, CustomerAddressId, CustomerId, GstInvoiceId, LocationId,
    OrderChangeId, OrderClaimId, OrderId, OrderItemId, PaymentCollectionId, ProductId,
    PromotionId, RegionId, ReservationId, ReturnId, ReturnReasonId, SalesChannelId, SellerId,
    ShippingOptionId, ShippingProfileId, TaxRateId, VariantId,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlaceOrderFromCartInput {
    pub cart_id: CartId,
    pub expected_cart_version: i64,
    pub expected_cart_context_hash: Option<String>,
    pub payment_mode: OrderPaymentMode,
    pub advance_cod_policy: Option<AdvanceCodPolicy>,
    pub payment_collection_id: Option<PaymentCollectionId>,
    pub payment_covered_minor: Option<i64>,
    #[serde(default)]
    pub reservation_ids: Vec<(ReservationId, i64)>,
    pub sequence_code: Option<String>,
    pub custom_display_id: Option<String>,
    pub client_submitted_total_minor: Option<i64>,
    #[serde(default)]
    pub client_submitted_line_prices: HashMap<String, i64>,
    #[serde(default)]
    pub cod_blocked_pins: HashSet<String>,
    #[serde(default)]
    pub option_seller_map: HashMap<ShippingOptionId, Option<SellerId>>,
    #[serde(default)]
    pub rto_global_hash_hit: bool,
    #[serde(default)]
    pub night_order_hour: bool,
    #[serde(default)]
    pub is_b2b_order: bool,
    #[serde(default)]
    pub company_single_order_limit_minor: Option<i64>,
    #[serde(default)]
    pub requires_b2b_approval_above_minor: Option<i64>,
    pub po_date_ms: Option<i64>,
    pub ship_until_ms: Option<i64>,
    pub guest_lookup_token: Option<String>,
    pub cod_upi_swap_token: Option<String>,
    pub pay_link_token: Option<String>,
    pub open_box_otp_plain: Option<String>,
    #[serde(default)]
    pub line_cogs_minor: HashMap<String, i64>,
    #[serde(default)]
    pub line_tax_categories: HashMap<String, OrderTaxCategory>,
    #[serde(default)]
    pub line_serial_imeis: HashMap<String, String>,
    pub customer_notes: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftOrderAddressInput {
    pub customer_address_id: Option<CustomerAddressId>,
    pub company: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub address_1: Option<String>,
    pub address_2: Option<String>,
    pub city: Option<String>,
    pub country_code: String,
    pub province: Option<String>,
    pub postal_code: Option<String>,
    pub phone: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftOrderTaxLineInput {
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftOrderLineInput {
    pub variant_id: Option<VariantId>,
    pub product_id: Option<ProductId>,
    pub seller_id: Option<SellerId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub line_kind: CartLineKind,
    pub title: String,
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub hsn_code: Option<String>,
    pub tax_category: OrderTaxCategory,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub compare_at_unit_price_minor: Option<i64>,
    pub cost_minor: i64,
    pub discount_minor: i64,
    pub is_tax_inclusive: bool,
    pub requires_shipping: bool,
    #[serde(default)]
    pub tax_lines: Vec<DraftOrderTaxLineInput>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftOrderShippingInput {
    pub seller_id: Option<SellerId>,
    pub shipping_option_id: Option<ShippingOptionId>,
    pub name: String,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    #[serde(default)]
    pub tax_lines: Vec<DraftOrderTaxLineInput>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateDraftOrderInput {
    pub origin: OrderOrigin,
    pub currency_code: CurrencyCode,
    pub region_id: Option<RegionId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub seller_id: Option<SellerId>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub sequence_code: Option<String>,
    pub custom_display_id: Option<String>,
    pub payment_mode: OrderPaymentMode,
    pub pay_link_token: Option<String>,
    pub po_number: Option<String>,
    pub po_date_ms: Option<i64>,
    pub ship_until_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub shipping_address: Option<DraftOrderAddressInput>,
    pub billing_address: Option<DraftOrderAddressInput>,
    pub items: Vec<DraftOrderLineInput>,
    #[serde(default)]
    pub shipping_methods: Vec<DraftOrderShippingInput>,
    pub customer_notes: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanToPackInput {
    pub order_id: OrderId,
    pub expected_version: i64,
    pub order_item_id: OrderItemId,
    pub expected_barcode: String,
    pub scanned_barcode: String,
    pub pack_weight_grams: i64,
    pub packed_qty_delta: i64,
    pub pack_photo_b2_key: Option<String>,
    pub serial_imei: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CancelOrderInput {
    pub order_id: OrderId,
    pub expected_version: i64,
    pub reason: Option<String>,
    #[serde(default)]
    pub refund_payments: bool,
    pub guest_lookup_token: Option<String>,
    pub verification_email: Option<String>,
    pub verification_phone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BeginOrderChangeInput {
    pub order_id: OrderId,
    pub change_type: OrderChangeType,
    pub description: Option<String>,
    pub internal_note: Option<String>,
    #[serde(default = "default_true")]
    pub carry_over_promotions: bool,
    #[serde(default)]
    pub no_notification: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddOrderChangeActionInput {
    pub order_change_id: OrderChangeId,
    pub action: OrderChangeActionKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub amount_minor: Option<i64>,
    pub internal_note: Option<String>,
    /// Typed action payload (e.g. `item_id`, `quantity`, `unit_price_minor`, `title`, `shipping_name`).
    #[serde(default)]
    pub details: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertReturnReasonInput {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
    pub parent_return_reason_id: Option<ReturnReasonId>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReturnItemQtyInput {
    pub order_item_id: OrderItemId,
    pub quantity: i64,
    pub reason_id: Option<ReturnReasonId>,
    #[serde(default)]
    pub is_remorse_return: bool,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestReturnInput {
    pub order_id: OrderId,
    pub location_id: Option<LocationId>,
    pub refund_method: ReturnRefundMethod,
    pub return_shipping_minor: Option<i64>,
    pub return_shipping_name: Option<String>,
    pub unboxing_video_b2_key: Option<String>,
    #[serde(default)]
    pub items: Vec<ReturnItemQtyInput>,
    #[serde(default)]
    pub no_notification: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QcItemOutcomeInput {
    pub order_item_id: OrderItemId,
    pub good_qty: i64,
    pub damaged_or_fraud_qty: i64,
    #[serde(default)]
    pub restock_location_id: Option<LocationId>,
    #[serde(default)]
    pub inventory_item_id: Option<storeos_kernel::types::InventoryItemId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReceiveReturnQcInput {
    pub return_id: ReturnId,
    pub expected_version: i64,
    pub qc_passed: bool,
    pub qc_notes: String,
    pub items: Vec<QcItemOutcomeInput>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessReturnRefundInput {
    pub return_id: ReturnId,
    pub expected_version: i64,
    pub requested_refund_minor: Option<i64>,
    pub refund_method: Option<ReturnRefundMethod>,
    pub reference_id: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaimItemInput {
    pub order_item_id: OrderItemId,
    pub reason: OrderClaimReason,
    pub quantity: i64,
    #[serde(default)]
    pub is_additional_item: bool,
    pub unit_price_minor: Option<i64>,
    pub note: Option<String>,
    #[serde(default)]
    pub evidence_b2_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateOrderClaimInput {
    pub order_id: OrderId,
    pub claim_type: OrderClaimType,
    pub refund_method: ReturnRefundMethod,
    pub unboxing_video_b2_key: Option<String>,
    pub items: Vec<ClaimItemInput>,
    #[serde(default)]
    pub no_notification: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExchangeOutboundItemInput {
    pub variant_id: Option<VariantId>,
    pub product_id: Option<ProductId>,
    pub title: String,
    pub sku: Option<String>,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub tax_rate_ppm: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateOrderExchangeInput {
    pub order_id: OrderId,
    pub location_id: Option<LocationId>,
    pub inbound_items: Vec<ReturnItemQtyInput>,
    pub outbound_items: Vec<ExchangeOutboundItemInput>,
    pub inbound_shipping_minor: Option<i64>,
    pub outbound_shipping_minor: Option<i64>,
    #[serde(default)]
    pub allow_backorder: bool,
    #[serde(default)]
    pub no_notification: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateStoreOrderPolicyInput {
    pub order_change_lock_mode: Option<OrderChangeLockMode>,
    pub cancel_mode: Option<CancelPolicyMode>,
    pub cancel_window_mins: Option<i64>,
    pub require_login_for_checkout: Option<bool>,
    pub allow_guest_cancel: Option<bool>,
    pub guest_lookup_expiry_days: Option<i64>,
    pub auto_expire_unconfirmed_mins: Option<Option<i64>>,
    pub return_enabled: Option<bool>,
    pub refund_enabled: Option<bool>,
    pub exchange_enabled: Option<bool>,
    pub return_window_days: Option<i64>,
    pub require_unboxing_video: Option<bool>,
    pub require_open_box_otp_above_minor: Option<Option<i64>>,
    pub require_qc_before_refund: Option<bool>,
    pub require_pack_photo: Option<bool>,
    pub cod_refund_mode: Option<CodRefundMode>,
    pub remorse_restocking_fee_minor: Option<i64>,
    pub exchange_bonus_bps: Option<i64>,
    pub max_returns_per_customer_30d: Option<i64>,
    pub rto_shield_enabled: Option<bool>,
    pub rto_cod_otp_threshold: Option<i64>,
    pub rto_hide_cod_threshold: Option<i64>,
    pub rto_cod_surcharge_minor: Option<i64>,
    pub allow_multiple_po: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordOrderTransactionInput {
    pub order_id: OrderId,
    pub amount_minor: i64,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub return_id: Option<ReturnId>,
    pub claim_id: Option<OrderClaimId>,
    pub payment_collection_id: Option<PaymentCollectionId>,
    #[serde(default)]
    pub is_dispute_hold: bool,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncShipmentRtoInput {
    pub order_id: OrderId,
    pub expected_version: i64,
    pub event_kind: String,
    pub delivered_at_ms: Option<i64>,
    pub open_box_otp_plain: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuestOrderLookupInput {
    pub order_id: OrderId,
    pub guest_token: String,
    pub email: Option<String>,
    pub phone: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestOrderTransferInput {
    pub order_id: OrderId,
    pub to_customer_id: Option<CustomerId>,
    pub plain_transfer_token: String,
    pub ttl_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AcceptOrderTransferInput {
    pub transfer_id: storeos_kernel::types::OrderTransferRequestId,
    pub plain_transfer_token: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OrderListFilter {
    pub customer_id: Option<CustomerId>,
    pub seller_id: Option<SellerId>,
    pub order_group_id: Option<storeos_kernel::types::OrderGroupId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub status: Option<crate::models::OrderStatus>,
    pub payment_status: Option<crate::models::OrderPaymentStatus>,
    pub fulfillment_status: Option<crate::models::OrderFulfillmentStatus>,
    pub is_draft: Option<bool>,
    pub invoice_id: Option<GstInvoiceId>,
    pub promotion_id: Option<PromotionId>,
    pub query: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddOrderCreditLineInput {
    pub order_id: OrderId,
    pub expected_version: i64,
    pub kind: OrderCreditLineKind,
    pub amount_minor: i64,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

const fn default_true() -> bool {
    true
}
