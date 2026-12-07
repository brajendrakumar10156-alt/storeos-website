//! Summary, OrderRecord, Hydrated Order/Group, Transfer, Timeline & RTO Analytics DTOs (`storeos-order`).

use crate::models::{
    OrderAddressDto, OrderCreditLineDto, OrderFulfillmentStatus, OrderGroupDto, OrderLineItemDto,
    OrderOrigin, OrderPaymentMode, OrderPaymentStatus, OrderShippingMethodDto, OrderStatus,
    OrderTransactionDto,
};
use crate::models_ops::OrderTransferStatus;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CartId, CompanyId, CurrencyCode, CustomerId, GstInvoiceId, OrderGroupId, OrderId,
    OrderTimelineEventId, OrderTransferRequestId, RegionId, SalesChannelId, SellerId, ShopId,
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSummaryTotals {
    pub item_subtotal_minor: i64,
    pub item_tax_total_minor: i64,
    pub item_discount_total_minor: i64,
    pub item_total_minor: i64,
    pub shipping_subtotal_minor: i64,
    pub shipping_tax_total_minor: i64,
    pub shipping_discount_total_minor: i64,
    pub shipping_total_minor: i64,
    pub subtotal_minor: i64,
    pub tax_total_minor: i64,
    pub discount_total_minor: i64,
    pub credit_line_total_minor: i64,
    #[serde(default)]
    pub gift_card_paid_minor: i64,
    #[serde(default)]
    pub store_credit_paid_minor: i64,
    #[serde(default)]
    pub loyalty_points_paid_minor: i64,
    #[serde(default)]
    pub refundable_credit_remaining_minor: i64,
    pub restocking_fee_total_minor: i64,
    pub exchange_bonus_total_minor: i64,
    pub original_order_total_minor: i64,
    pub current_order_total_minor: i64,
    pub accounting_total_minor: i64,
    pub paid_total_minor: i64,
    pub refunded_total_minor: i64,
    pub disputed_total_minor: i64,
    pub refundable_remaining_minor: i64,
    pub transaction_total_minor: i64,
    pub pending_return_total_minor: i64,
    pub pending_difference_minor: i64,
    pub delivered_pct_bps: i64,
    pub billed_pct_bps: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRecordDto {
    pub id: OrderId,
    pub shop_id: ShopId,
    pub order_group_id: Option<OrderGroupId>,
    pub parent_order_id: Option<OrderId>,
    pub seller_id: Option<SellerId>,
    pub cart_id: Option<CartId>,
    pub region_id: Option<RegionId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub display_id: String,
    pub custom_display_id: Option<String>,
    pub is_draft: bool,
    pub origin: OrderOrigin,
    pub status: OrderStatus,
    pub payment_status: OrderPaymentStatus,
    pub fulfillment_status: OrderFulfillmentStatus,
    pub is_locked: bool,
    pub invoicing_closed: bool,
    pub invoice_id: Option<GstInvoiceId>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub currency_code: CurrencyCode,
    pub locale: Option<String>,
    pub payment_mode: OrderPaymentMode,
    pub rto_risk_score: i64,
    pub rto_reasons: Vec<String>,
    pub rto_global_hash_hit: bool,
    pub cod_otp_required: bool,
    pub guest_lookup_expires_at_ms: Option<i64>,
    pub po_number: Option<String>,
    pub po_date_ms: Option<i64>,
    pub ship_until_ms: Option<i64>,
    pub tax_identifier_kind: Option<String>,
    pub tax_identifier_value: Option<String>,
    pub tax_exemption_reason: Option<String>,
    pub pack_weight_grams: Option<i64>,
    pub pack_photo_b2_key: Option<String>,
    pub open_box_otp_verified: bool,
    pub delivered_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub canceled_at_ms: Option<i64>,
    pub cancel_reason: Option<String>,
    pub completed_at_ms: Option<i64>,
    pub archived_at_ms: Option<i64>,
    pub archive_reason: Option<String>,
    pub no_notification: bool,
    pub cogs_minor: i64,
    pub margin_minor: i64,
    pub customer_notes: Option<String>,
    pub internal_note: Option<String>,
    pub metadata: Map<String, Value>,
    pub ledger_version: i64,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedOrderDto {
    pub order: OrderRecordDto,
    pub shipping_address: Option<OrderAddressDto>,
    pub billing_address: Option<OrderAddressDto>,
    pub items: Vec<OrderLineItemDto>,
    pub shipping_methods: Vec<OrderShippingMethodDto>,
    pub credit_lines: Vec<OrderCreditLineDto>,
    pub transactions: Vec<OrderTransactionDto>,
    pub summary: OrderSummaryTotals,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedOrderGroupDto {
    pub group: OrderGroupDto,
    pub orders: Vec<HydratedOrderDto>,
    pub total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderTransferRequestDto {
    pub id: OrderTransferRequestId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub from_customer_id: Option<CustomerId>,
    pub to_customer_id: Option<CustomerId>,
    pub status: OrderTransferStatus,
    pub requested_by_kind: String,
    pub requested_by_id: String,
    pub expires_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plain_transfer_token: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderTimelineEventDto {
    pub id: OrderTimelineEventId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub event_kind: String,
    pub actor_label: String,
    pub summary: String,
    pub details: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RtoAnalyticsSummaryDto {
    pub total_orders: i64,
    pub prepaid_orders: i64,
    pub cod_orders: i64,
    pub advance_cod_orders: i64,
    pub high_risk_orders: i64,
    pub rto_orders: i64,
    pub avg_rto_score: i64,
}
