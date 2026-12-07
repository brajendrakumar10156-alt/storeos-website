//! Core domain models, enums, and fulfillment DTOs for `storeos-fulfillment`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use storeos_kernel::types::{
    CurrencyCode, FulfillmentId, FulfillmentItemId, FulfillmentLabelId, FulfillmentSetId,
    GeoZoneId, InventoryItemId, LocationId, OrderId, Paise, PickupManifestId, SellerId,
    ServiceZoneId, ShippingOptionId, ShippingOptionRuleId, ShippingOptionTypeId,
    ShippingPriceSlabId, ShippingProfileId, ShopId, VariantId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum FulfillmentSetType {
    Shipping,
    Pickup,
    Hyperlocal,
    Dropship,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GeoZoneType {
    Country,
    Province,
    City,
    Zip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ShippingProfileType {
    Default,
    GiftCard,
    Custom,
    HeavyBulky,
    ColdChain,
    Hazmat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ShippingPriceType {
    Flat,
    Calculated,
    MatrixSlab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum RuleOperator {
    In,
    Nin,
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum SlabCalcBasis {
    Fixed,
    NetTotal,
    NetWeight,
    VolumetricWeight,
    ChargeableWeight,
    VolumeCm3,
    ItemCount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum FulfillmentWorkflowMode {
    OneStepShipOnly,
    #[default]
    TwoStepPickShip,
    ThreeStepPickPackShip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum FulfillmentStatus {
    #[default]
    Pending,
    Picking,
    Packing,
    Packed,
    Manifested,
    PickedUp,
    InTransit,
    ReachedHub,
    OutForDelivery,
    DeliveryAttemptFailed,
    NdrPending,
    Delivered,
    RtoInitiated,
    RtoInTransit,
    RtoDelivered,
    Canceled,
}

impl FulfillmentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Picking => "PICKING",
            Self::Packing => "PACKING",
            Self::Packed => "PACKED",
            Self::Manifested => "MANIFESTED",
            Self::PickedUp => "PICKED_UP",
            Self::InTransit => "IN_TRANSIT",
            Self::ReachedHub => "REACHED_HUB",
            Self::OutForDelivery => "OUT_FOR_DELIVERY",
            Self::DeliveryAttemptFailed => "DELIVERY_ATTEMPT_FAILED",
            Self::NdrPending => "NDR_PENDING",
            Self::Delivered => "DELIVERED",
            Self::RtoInitiated => "RTO_INITIATED",
            Self::RtoInTransit => "RTO_IN_TRANSIT",
            Self::RtoDelivered => "RTO_DELIVERED",
            Self::Canceled => "CANCELED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CarrierMode {
    #[default]
    Manual,
    Byo,
    PartnerAggregator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum PackingSlipStatus {
    Draft,
    Submitted,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum PickupManifestStatus {
    Draft,
    Scheduled,
    InTransit,
    Completed,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum QuoteRankingStrategy {
    #[default]
    Balanced,
    Cheapest,
    Fastest,
    LowestRto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum NdrBuyerAction {
    DeliverTomorrow,
    ReattemptSameAddress,
    UpdateAddressAndPhone,
    UpdateAddress,
    AlternatePhone,
    CancelToRto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum EwayTransportMode {
    Road,
    Rail,
    Air,
    Ship,
    InTransit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum EwayVehicleType {
    Regular,
    OverDimensionalCargo,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FulfillmentProviderDto {
    pub id: String,
    pub is_enabled: bool,
    pub capabilities: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FulfillmentSetDto {
    pub id: FulfillmentSetId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub name: String,
    pub set_type: FulfillmentSetType,
    pub service_zones: Vec<ServiceZoneDto>,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServiceZoneDto {
    pub id: ServiceZoneId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub fulfillment_set_id: FulfillmentSetId,
    pub name: String,
    pub geo_zones: Vec<GeoZoneDto>,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeoZoneDto {
    pub id: GeoZoneId,
    pub shop_id: ShopId,
    pub service_zone_id: ServiceZoneId,
    pub zone_type: GeoZoneType,
    pub is_excluded: bool,
    pub country_code: String,
    pub province_code: Option<String>,
    pub city: Option<String>,
    pub postal_expression: Option<String>,
    pub postal_range_start: Option<String>,
    pub postal_range_end: Option<String>,
    pub metadata: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShippingProfileDto {
    pub id: ShippingProfileId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub name: String,
    pub profile_type: ShippingProfileType,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingOptionTypeDto {
    pub id: ShippingOptionTypeId,
    pub shop_id: ShopId,
    pub label: String,
    pub description: Option<String>,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShippingOptionRuleDto {
    pub id: ShippingOptionRuleId,
    pub shop_id: ShopId,
    pub shipping_option_id: ShippingOptionId,
    pub attribute: String,
    pub operator: RuleOperator,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingPriceSlabDto {
    pub id: ShippingPriceSlabId,
    pub shop_id: ShopId,
    pub shipping_option_id: ShippingOptionId,
    pub calc_basis: SlabCalcBasis,
    pub from_value_minor: i64,
    pub to_value_minor: Option<i64>,
    pub base_price_minor: Paise,
    pub per_unit_price_minor: Paise,
    pub unit_step_minor: i64,
    pub margin_bps: u16,
    pub fixed_margin_minor: i64,
    pub sort_order: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShippingOptionDto {
    pub id: ShippingOptionId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub service_zone_id: ServiceZoneId,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub shipping_option_type_id: ShippingOptionTypeId,
    pub provider_id: String,
    pub name: String,
    pub price_type: ShippingPriceType,
    pub flat_amount_minor: Paise,
    pub currency_code: CurrencyCode,
    pub is_return: bool,
    pub is_admin_only: bool,
    pub is_tax_inclusive: bool,
    pub is_locked_contract: bool,
    pub override_cost_minor: Option<Paise>,
    pub volumetric_divisor: i64,
    pub free_over_minor: Option<Paise>,
    pub min_weight_grams: Option<i64>,
    pub max_weight_grams: Option<i64>,
    pub min_order_total_minor: Option<Paise>,
    pub max_order_total_minor: Option<Paise>,
    pub estimated_min_days: u16,
    pub estimated_max_days: u16,
    pub rules: Vec<ShippingOptionRuleDto>,
    pub slabs: Vec<ShippingPriceSlabDto>,
    pub data: Value,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentAddressDto {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company: Option<String>,
    pub address_1: String,
    pub address_2: Option<String>,
    pub city: Option<String>,
    pub province: Option<String>,
    pub postal_code: Option<String>,
    pub country_code: String,
    pub phone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentItemDto {
    pub id: FulfillmentItemId,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub line_item_id: Option<String>,
    pub variant_id: Option<VariantId>,
    pub inventory_item_id: Option<InventoryItemId>,
    pub title: String,
    pub sku: String,
    pub barcode: Option<String>,
    pub hsn_code: Option<String>,
    pub quantity: i64,
    pub packed_quantity: i64,
    pub unit_weight_grams: i64,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    pub lot_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentLabelDto {
    pub id: FulfillmentLabelId,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
    pub label_url: Option<String>,
    pub case_no: u32,
    pub is_return_label: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FulfillmentDto {
    pub id: FulfillmentId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub order_id: Option<OrderId>,
    pub order_group_id: Option<String>,
    pub location_id: LocationId,
    pub shipping_option_id: Option<ShippingOptionId>,
    pub provider_id: String,
    pub pickup_manifest_id: Option<PickupManifestId>,
    pub workflow_mode: FulfillmentWorkflowMode,
    pub status: FulfillmentStatus,
    pub tracking_status: String,
    pub is_return: bool,
    pub requires_shipping: bool,
    pub awb_number: Option<String>,
    pub carrier_name: Option<String>,
    pub carrier_mode: CarrierMode,
    pub zone_label: Option<String>,
    pub destination_pincode: Option<String>,
    pub weight_grams: i64,
    pub volumetric_grams: i64,
    pub chargeable_grams: i64,
    pub freight_cost_minor: Paise,
    pub platform_fee_minor: Paise,
    pub collectable_cod_minor: Paise,
    pub cod_advance_paid_minor: Paise,
    pub value_of_goods_minor: Paise,
    pub requires_eway_bill: bool,
    pub eway_bill_id: Option<String>,
    pub ewb_number: Option<String>,
    pub eway_status: Option<String>,
    pub crf_id: Option<String>,
    pub bank_utr: Option<String>,
    pub cod_remitted_at_ms: Option<i64>,
    pub delivery_otp_required: bool,
    pub delivery_otp_verified: bool,
    pub pod_signature_ref: Option<String>,
    pub pod_photo_url: Option<String>,
    pub packed_at_ms: Option<i64>,
    pub shipped_at_ms: Option<i64>,
    pub delivered_at_ms: Option<i64>,
    pub canceled_at_ms: Option<i64>,
    pub rto_initiated_at_ms: Option<i64>,
    pub rto_delivered_at_ms: Option<i64>,
    pub delivery_address: FulfillmentAddressDto,
    pub items: Vec<FulfillmentItemDto>,
    pub labels: Vec<FulfillmentLabelDto>,
    pub data: Value,
    pub metadata: Value,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub use crate::models_tracking_v2::CarrierContextRef;
