//! Core domain enums, versioned item ledger, addresses, adjustments, tax lines,
//! shipping methods, credit lines, transactions, and zero-float summary DTOs (`storeos-order`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_cart::models::{AddressKind, CartLineKind, ShippingMethodTotalsBreakdown, TaxComponent};
use storeos_kernel::types::{
    CartId, CompanyId, CurrencyCode, CustomerAddressId, CustomerId, LocationId, OrderAddressId,
    OrderClaimId, OrderCreditLineId, OrderExchangeId, OrderGroupId, OrderId, OrderItemId,
    OrderLineAdjustmentId, OrderLineItemId, OrderLineTaxLineId, OrderShippingAdjustmentId,
    OrderShippingMethodId, OrderShippingTaxLineId, OrderTransactionId, PaymentCollectionId,
    ProductId, PromotionId, ReturnId, SellerId, ShippingOptionId, ShippingProfileId, ShopId,
    TaxRateId, VariantId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderOrigin {
    #[default]
    Checkout,
    Draft,
    Reissue,
    BulkCreate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderStatus {
    Draft,
    #[default]
    Pending,
    RequiresAction,
    OnHold,
    Confirmed,
    Completed,
    Canceled,
    Expired,
    RtoInitiated,
    RtoDelivered,
    Returned,
    Archived,
}

impl OrderStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Canceled | Self::Expired | Self::Archived)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderPaymentStatus {
    #[default]
    NotPaid,
    Awaiting,
    Authorized,
    PartiallyAuthorized,
    PartiallyCaptured,
    Captured,
    PartiallyRefunded,
    Refunded,
    Overcharged,
    ChargebackDisputed,
    Voided,
    Canceled,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderFulfillmentStatus {
    #[default]
    NotFulfilled,
    Backorder,
    PartiallyFulfilled,
    Fulfilled,
    PartiallyShipped,
    Shipped,
    PartiallyDelivered,
    Delivered,
    PartiallyReturned,
    Returned,
    Canceled,
    RtoInitiated,
    RtoDelivered,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderPaymentMode {
    #[default]
    Prepaid,
    Cod,
    AdvanceCod,
    ContactSeller,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderTaxCategory {
    #[default]
    Taxable,
    Exempt,
    NilRated,
    NonGst,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum OrderCreditLineKind {
    GiftCard,
    #[default]
    StoreCredit,
    LoyaltyPoints,
    CompanyCredit,
    RefundCredit,
    ExchangeBonus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderGroupDto {
    pub id: OrderGroupId,
    pub shop_id: ShopId,
    pub display_id: String,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub cart_id: Option<CartId>,
    pub currency_code: CurrencyCode,
    pub status: String,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderAddressDto {
    pub id: OrderAddressId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub address_kind: AddressKind,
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
    pub gst_state_code: Option<String>,
    pub is_vague_landmark: bool,
    pub courier_line: Option<String>,
    pub phone: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLineAdjustmentDto {
    pub id: OrderLineAdjustmentId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub item_id: OrderItemId,
    pub promotion_id: Option<PromotionId>,
    pub promotion_code: Option<String>,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLineTaxLineDto {
    pub id: OrderLineTaxLineId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub item_id: OrderItemId,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderItemTotalsBreakdown {
    pub quantity: i64,
    pub active_quantity: i64,
    pub available_to_fulfill_qty: i64,
    pub available_to_return_qty: i64,
    pub unit_price_minor: i64,
    pub subtotal_minor: i64,
    pub original_subtotal_minor: i64,
    pub total_minor: i64,
    pub original_total_minor: i64,
    pub discount_total_minor: i64,
    pub discount_subtotal_minor: i64,
    pub discount_tax_total_minor: i64,
    pub tax_total_minor: i64,
    pub original_tax_total_minor: i64,
    pub return_requested_total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLineItemDto {
    pub id: OrderLineItemId,
    pub order_item_id: OrderItemId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub variant_id: Option<VariantId>,
    pub product_id: Option<ProductId>,
    pub seller_id: Option<SellerId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub parent_line_item_id: Option<OrderLineItemId>,
    pub line_kind: CartLineKind,
    pub title: String,
    pub subtitle: Option<String>,
    pub thumbnail: Option<String>,
    pub product_title: Option<String>,
    pub product_handle: Option<String>,
    pub product_type: Option<String>,
    pub product_collection: Option<String>,
    pub variant_sku: Option<String>,
    pub variant_barcode: Option<String>,
    pub variant_title: Option<String>,
    pub variant_option_values: Map<String, Value>,
    pub hsn_code: Option<String>,
    pub tax_category: OrderTaxCategory,
    pub serial_imei: Option<String>,
    pub unit_price_minor: i64,
    pub compare_at_unit_price_minor: Option<i64>,
    pub unit_mrp_minor: Option<i64>,
    pub cost_minor: i64,
    pub quantity: i64,
    pub fulfilled_quantity: i64,
    pub packed_quantity: i64,
    pub shipped_quantity: i64,
    pub delivered_quantity: i64,
    pub return_requested_quantity: i64,
    pub return_received_quantity: i64,
    pub return_dismissed_quantity: i64,
    pub written_off_quantity: i64,
    pub is_closed: bool,
    pub requires_shipping: bool,
    pub is_discountable: bool,
    pub is_giftcard: bool,
    pub is_tax_inclusive: bool,
    pub is_custom_price: bool,
    pub sort_index: i64,
    pub metadata: Map<String, Value>,
    pub adjustments: Vec<OrderLineAdjustmentDto>,
    pub tax_lines: Vec<OrderLineTaxLineDto>,
    pub totals: OrderItemTotalsBreakdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderShippingAdjustmentDto {
    pub id: OrderShippingAdjustmentId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub shipping_method_id: OrderShippingMethodId,
    pub promotion_id: Option<PromotionId>,
    pub promotion_code: Option<String>,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderShippingTaxLineDto {
    pub id: OrderShippingTaxLineId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub shipping_method_id: OrderShippingMethodId,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderShippingMethodDto {
    pub id: OrderShippingMethodId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub seller_id: Option<SellerId>,
    pub shipping_option_id: Option<ShippingOptionId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub collection_point_id: Option<LocationId>,
    pub return_id: Option<ReturnId>,
    pub claim_id: Option<OrderClaimId>,
    pub exchange_id: Option<OrderExchangeId>,
    pub name: String,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub is_custom_amount: bool,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
    pub adjustments: Vec<OrderShippingAdjustmentDto>,
    pub tax_lines: Vec<OrderShippingTaxLineDto>,
    pub totals: ShippingMethodTotalsBreakdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCreditLineDto {
    pub id: OrderCreditLineId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub kind: OrderCreditLineKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub amount_minor: i64,
    pub note: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderTransactionDto {
    pub id: OrderTransactionId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub version: i64,
    pub amount_minor: i64,
    pub currency_code: CurrencyCode,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub return_id: Option<ReturnId>,
    pub claim_id: Option<OrderClaimId>,
    pub exchange_id: Option<OrderExchangeId>,
    pub payment_collection_id: Option<PaymentCollectionId>,
    pub is_dispute_hold: bool,
    pub note: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

pub use crate::models_summary::{
    HydratedOrderDto, HydratedOrderGroupDto, OrderRecordDto, OrderSummaryTotals,
};
