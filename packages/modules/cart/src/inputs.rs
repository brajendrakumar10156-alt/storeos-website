//! Request inputs, filters, catalog sweep states, and validation command DTOs for `storeos-cart`.

use crate::models::{
    CartLineKind, CartStatus, CreditLineKind, TaxComponent,
};
use crate::models_ops::RecoveryChannel;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_kernel::types::{
    CartId, CartLineItemId, CompanyId, CurrencyCode, CustomerAddressId, CustomerId, LocationId,
    OrderId, PageSize, ProductId, PromotionId, RegionId, SalesChannelId, SellerId,
    ShippingOptionId, ShippingProfileId, ShopId, TaxRateId, VariantId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertCartAddressInput {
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
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddCartLineInput {
    pub variant_id: Option<VariantId>,
    pub product_id: Option<ProductId>,
    pub seller_id: Option<SellerId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub parent_line_item_id: Option<CartLineItemId>,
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
    pub quantity: i64,
    pub min_purchase: i64,
    pub max_purchase: Option<i64>,
    pub purchase_steps: i64,
    pub db_unit_price_minor: i64,
    pub client_submitted_unit_price_minor: Option<i64>,
    pub compare_at_unit_price_minor: Option<i64>,
    pub unit_mrp_minor: Option<i64>,
    pub requires_shipping: bool,
    pub is_discountable: bool,
    pub is_giftcard: bool,
    pub is_tax_inclusive: bool,
    pub is_custom_price: bool,
    pub is_custom_or_preorder: bool,
    pub on_sale_excluded_from_promo: bool,
    pub line_checksum_seed: Option<String>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCartLineInput {
    pub expected_cart_version: i64,
    pub quantity: i64,
    pub db_unit_price_minor: Option<i64>,
    pub client_submitted_unit_price_minor: Option<i64>,
    pub is_custom_price: Option<bool>,
    pub unit_mrp_minor: Option<i64>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateCartInput {
    pub store_id: Option<ShopId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub region_id: Option<RegionId>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub preferred_stock_location_id: Option<LocationId>,
    pub session_token: String,
    pub email: Option<String>,
    pub currency_code: CurrencyCode,
    pub locale: Option<String>,
    pub shipping_pincode: Option<String>,
    pub use_shipping_as_billing: bool,
    pub shipping_address: Option<UpsertCartAddressInput>,
    pub billing_address: Option<UpsertCartAddressInput>,
    pub free_shipping_threshold_minor: Option<i64>,
    pub ttl_ms: i64,
    pub idempotency_key: Option<String>,
    pub metadata: Map<String, Value>,
    pub items: Vec<AddCartLineInput>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateCartInput {
    pub expected_version: i64,
    pub sales_channel_id: Option<SalesChannelId>,
    pub region_id: Option<RegionId>,
    pub clear_region: bool,
    pub currency_code: Option<CurrencyCode>,
    pub locale: Option<String>,
    pub email: Option<String>,
    pub company_id: Option<Option<CompanyId>>,
    pub preferred_stock_location_id: Option<Option<LocationId>>,
    pub shipping_pincode: Option<Option<String>>,
    pub tax_identifier_kind: Option<String>,
    pub tax_identifier_value: Option<String>,
    pub clear_tax_identifier: bool,
    pub tax_exemption_reason: Option<String>,
    pub po_number: Option<Option<String>>,
    pub po_document_ref: Option<Option<String>>,
    pub customer_note: Option<Option<String>>,
    pub use_shipping_as_billing: bool,
    pub shipping_address: Option<UpsertCartAddressInput>,
    pub billing_address: Option<UpsertCartAddressInput>,
    pub free_shipping_threshold_minor: Option<Option<i64>>,
    pub promo_codes: Option<Vec<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CartFilter {
    pub customer_id: Option<CustomerId>,
    pub status: Option<CartStatus>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub store_id: Option<ShopId>,
    pub limit: PageSize,
    pub offset: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddShippingMethodInput {
    pub expected_cart_version: i64,
    pub seller_id: Option<SellerId>,
    pub shipping_option_id: Option<ShippingOptionId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub collection_point_id: Option<LocationId>,
    pub external_shipping_method_id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplaceAdjustmentInput {
    pub target_id: String,
    pub seller_id: Option<SellerId>,
    pub promotion_id: Option<PromotionId>,
    pub code: Option<String>,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReplaceTaxLineInput {
    pub target_id: String,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApplyCreditLineInput {
    pub expected_cart_version: i64,
    pub kind: CreditLineKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub code_or_label: String,
    pub amount_minor: i64,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeCartsInput {
    pub source_guest_cart_id: CartId,
    pub guest_session_token: String,
    pub target_customer_cart_id: Option<CartId>,
    pub cap_to_max_purchase: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvaluatePreviewInput {
    pub cart_id: CartId,
    pub client_submitted_total_minor: Option<i64>,
    pub client_submitted_line_prices: HashMap<CartLineItemId, i64>,
    pub is_cod_payment: bool,
    pub prepaid_advance_bps: Option<i64>,
    pub cod_blocked_pins: HashSet<String>,
    pub customer_pincode: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompleteCartValidationInput {
    pub cart_id: CartId,
    pub expected_version: i64,
    pub expected_context_hash: Option<String>,
    pub payment_covered_minor: i64,
    pub advance_prepaid_bps: Option<i64>,
    pub is_cod_payment: bool,
    pub allow_guest_checkout: bool,
    pub available_shipping_profile_ids: HashSet<ShippingProfileId>,
    pub shipping_option_seller_map: HashMap<ShippingOptionId, Option<SellerId>>,
    pub orderable_seller_ids: HashSet<SellerId>,
    pub cod_blocked_pins: HashSet<String>,
    pub b2b_min_order_total_minor: Option<i64>,
    pub b2b_max_order_total_minor: Option<i64>,
    pub company_single_order_limit_minor: Option<i64>,
    pub approval_threshold_minor: Option<i64>,
    pub require_b2b_approval_if_exceeded: bool,
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SweepHealthCatalogState {
    pub expected_cart_version: i64,
    pub buyable_variant_ids: HashSet<VariantId>,
    pub available_qty_by_variant: HashMap<VariantId, i64>,
    pub active_promo_codes: HashSet<String>,
    pub valid_collection_point_ids: HashSet<LocationId>,
    pub shipping_option_seller_map: HashMap<ShippingOptionId, Option<SellerId>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueRecoveryTokenInput {
    pub cart_id: CartId,
    pub plain_token: String,
    pub stage: u8,
    pub channel: RecoveryChannel,
    pub ttl_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueReorderLinkInput {
    pub source_order_id: OrderId,
    pub customer_id: Option<CustomerId>,
    pub plain_token: String,
    pub raw_lines: Vec<RawReorderSourceLine>,
    pub max_uses: i64,
    pub ttl_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RawReorderSourceLine {
    pub line_kind: CartLineKind,
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub seller_id: Option<SellerId>,
    pub sku: Option<String>,
    pub title: String,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub line_checksum_sha256: String,
}
