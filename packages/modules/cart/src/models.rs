//! Core `storeos-cart` domain enums, entities, adjustments, tax lines, and exact totals DTOs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CartAddressId, CartCreditLineId, CartId, CartLineAdjustmentId, CartLineItemId,
    CartLineTaxLineId, CartPromoCodeId, CartShippingAdjustmentId, CartShippingMethodId,
    CartShippingTaxLineId, CompanyId, CurrencyCode, CustomerAddressId, CustomerId, EngineError,
    LocationId, OrderGroupId, OrderId, ProductId, PromotionId, RegionId, SalesChannelId,
    SellerId, ShippingOptionId, ShippingProfileId, ShopId, TaxRateId, VariantId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CartStatus {
    #[default]
    Active,
    Completed,
    Abandoned,
    Merged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum AddressKind {
    Shipping,
    Billing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CartLineKind {
    #[default]
    Product,
    BundleChild,
    Custom,
    Fee,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CreditLineKind {
    GiftCard,
    StoreCredit,
    LoyaltyPoints,
    CompanyCredit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum TaxComponent {
    #[default]
    Standard,
    Cgst,
    Sgst,
    Igst,
    Cess,
    Vat,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartAddressDto {
    pub id: CartAddressId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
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
    pub phone: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLineAdjustmentDto {
    pub id: CartLineAdjustmentId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub item_id: CartLineItemId,
    pub seller_id: Option<SellerId>,
    pub promotion_id: Option<PromotionId>,
    pub code: Option<String>,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLineTaxLineDto {
    pub id: CartLineTaxLineId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub item_id: CartLineItemId,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineItemTotalsBreakdown {
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub compare_at_subtotal_minor: i64,
    pub subtotal_minor: i64,
    pub original_subtotal_minor: i64,
    pub total_minor: i64,
    pub original_total_minor: i64,
    pub discount_total_minor: i64,
    pub discount_subtotal_minor: i64,
    pub discount_tax_total_minor: i64,
    pub tax_total_minor: i64,
    pub original_tax_total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLineItemDto {
    pub id: CartLineItemId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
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
    pub unit_price_minor: i64,
    pub compare_at_unit_price_minor: Option<i64>,
    pub unit_mrp_minor: Option<i64>,
    pub requires_shipping: bool,
    pub is_discountable: bool,
    pub is_giftcard: bool,
    pub is_tax_inclusive: bool,
    pub is_custom_price: bool,
    pub is_custom_or_preorder: bool,
    pub on_sale_excluded_from_promo: bool,
    pub line_checksum_sha256: String,
    pub sort_order: i64,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub adjustments: Vec<CartLineAdjustmentDto>,
    pub tax_lines: Vec<CartLineTaxLineDto>,
    pub totals: LineItemTotalsBreakdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartShippingAdjustmentDto {
    pub id: CartShippingAdjustmentId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub shipping_method_id: CartShippingMethodId,
    pub seller_id: Option<SellerId>,
    pub promotion_id: Option<PromotionId>,
    pub code: Option<String>,
    pub description: Option<String>,
    pub amount_minor: i64,
    pub is_tax_inclusive: bool,
    pub provider_id: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartShippingTaxLineDto {
    pub id: CartShippingTaxLineId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub shipping_method_id: CartShippingMethodId,
    pub tax_rate_id: Option<TaxRateId>,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: Option<i64>,
    pub tax_component: TaxComponent,
    pub provider_id: Option<String>,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingMethodTotalsBreakdown {
    pub subtotal_minor: i64,
    pub original_subtotal_minor: i64,
    pub total_minor: i64,
    pub original_total_minor: i64,
    pub discount_total_minor: i64,
    pub discount_subtotal_minor: i64,
    pub discount_tax_total_minor: i64,
    pub tax_total_minor: i64,
    pub original_tax_total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartShippingMethodDto {
    pub id: CartShippingMethodId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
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
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub adjustments: Vec<CartShippingAdjustmentDto>,
    pub tax_lines: Vec<CartShippingTaxLineDto>,
    pub totals: ShippingMethodTotalsBreakdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartCreditLineDto {
    pub id: CartCreditLineId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub kind: CreditLineKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub code_or_label: String,
    pub amount_minor: i64,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartPromoCodeDto {
    pub id: CartPromoCodeId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub code: String,
    pub seller_id: Option<SellerId>,
    pub is_automatic: bool,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartTotalsBreakdown {
    pub subtotal_minor: i64,
    pub total_minor: i64,
    pub tax_total_minor: i64,
    pub discount_total_minor: i64,
    pub discount_subtotal_minor: i64,
    pub discount_tax_total_minor: i64,
    pub original_total_minor: i64,
    pub original_subtotal_minor: i64,
    pub original_tax_total_minor: i64,
    pub item_total_minor: i64,
    pub item_subtotal_minor: i64,
    pub item_tax_total_minor: i64,
    pub item_discount_total_minor: i64,
    pub original_item_total_minor: i64,
    pub original_item_subtotal_minor: i64,
    pub original_item_tax_total_minor: i64,
    pub shipping_total_minor: i64,
    pub shipping_subtotal_minor: i64,
    pub shipping_tax_total_minor: i64,
    pub shipping_discount_total_minor: i64,
    pub original_shipping_total_minor: i64,
    pub original_shipping_subtotal_minor: i64,
    pub original_shipping_tax_total_minor: i64,
    pub credit_line_total_minor: i64,
    pub gift_card_total_minor: i64,
    pub store_credit_total_minor: i64,
    pub loyalty_points_total_minor: i64,
    pub company_credit_total_minor: i64,
    pub remaining_for_free_shipping_minor: i64,
    pub item_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartRecordDto {
    pub id: CartId,
    pub shop_id: ShopId,
    pub store_id: Option<ShopId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub region_id: Option<RegionId>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub preferred_stock_location_id: Option<LocationId>,
    pub session_token_sha256: Option<String>,
    pub email: Option<String>,
    pub currency_code: CurrencyCode,
    pub locale: Option<String>,
    pub shipping_pincode: Option<String>,
    pub tax_identifier_kind: Option<String>,
    pub tax_identifier_value: Option<String>,
    pub tax_exemption_reason: Option<String>,
    pub po_number: Option<String>,
    pub po_document_ref: Option<String>,
    pub customer_note: Option<String>,
    pub free_shipping_threshold_minor: Option<i64>,
    pub applied_promo_codes: Vec<String>,
    pub status: CartStatus,
    pub context_hash_sha256: Option<String>,
    pub abandoned_winback_stage: u8,
    pub completion_claimed_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub completed_order_id: Option<OrderId>,
    pub completed_order_group_id: Option<OrderGroupId>,
    pub last_op_id: Option<String>,
    pub version: i64,
    pub expires_at_ms: i64,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HydratedCartDto {
    #[serde(flatten)]
    pub cart: CartRecordDto,
    pub shipping_address: Option<CartAddressDto>,
    pub billing_address: Option<CartAddressDto>,
    pub items: Vec<CartLineItemDto>,
    pub shipping_methods: Vec<CartShippingMethodDto>,
    pub credit_lines: Vec<CartCreditLineDto>,
    pub promo_codes: Vec<CartPromoCodeDto>,
    pub totals: CartTotalsBreakdown,
}

impl CartStatus {
    pub fn ensure_mutable(self) -> Result<(), EngineError> {
        match self {
            Self::Active => Ok(()),
            Self::Completed | Self::Abandoned | Self::Merged => {
                Err(EngineError::InvalidStateTransition {
                    entity: "cart",
                    from: self.to_string(),
                    to: "MUTATED".to_string(),
                })
            }
        }
    }
}
