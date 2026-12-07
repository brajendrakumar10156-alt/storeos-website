//! Write request DTOs for catalog, warehouse ops, carrier booking, NDR & CRF settlement.

use crate::models::{
    CarrierMode, FulfillmentAddressDto, FulfillmentSetType, FulfillmentStatus,
    FulfillmentWorkflowMode, GeoZoneType, NdrBuyerAction, RuleOperator, ShippingPriceType,
    ShippingProfileType, SlabCalcBasis,
};
use crate::models_logistics::PackingSlipLine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use storeos_kernel::types::{
    CurrencyCode, FulfillmentId, FulfillmentSetId, InventoryItemId, LocationId, OrderId, Paise,
    SellerId, ServiceZoneId, ShippingOptionId, ShippingOptionTypeId, ShippingProfileId, VariantId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateFulfillmentSetInput {
    pub name: String,
    pub set_type: FulfillmentSetType,
    pub seller_id: Option<SellerId>,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateServiceZoneInput {
    pub fulfillment_set_id: FulfillmentSetId,
    pub seller_id: Option<SellerId>,
    pub name: String,
    #[serde(default)]
    pub geo_zones: Vec<UpsertGeoZoneInput>,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertGeoZoneInput {
    pub zone_type: GeoZoneType,
    #[serde(default)]
    pub is_excluded: bool,
    pub country_code: String,
    pub province_code: Option<String>,
    pub city: Option<String>,
    pub postal_expression: Option<String>,
    pub postal_range_start: Option<String>,
    pub postal_range_end: Option<String>,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateShippingProfileInput {
    pub name: String,
    pub profile_type: ShippingProfileType,
    pub seller_id: Option<SellerId>,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateShippingOptionTypeInput {
    pub label: String,
    pub description: Option<String>,
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateShippingOptionRuleInput {
    pub attribute: String,
    pub operator: RuleOperator,
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertShippingPriceSlabInput {
    pub calc_basis: SlabCalcBasis,
    pub from_value_minor: i64,
    pub to_value_minor: Option<i64>,
    pub base_price_minor: Paise,
    #[serde(default)]
    pub per_unit_price_minor: Paise,
    #[serde(default = "default_step")]
    pub unit_step_minor: i64,
    #[serde(default)]
    pub margin_bps: u16,
    #[serde(default)]
    pub fixed_margin_minor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateShippingOptionInput {
    pub seller_id: Option<SellerId>,
    pub service_zone_id: ServiceZoneId,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub shipping_option_type_id: ShippingOptionTypeId,
    pub provider_id: String,
    pub name: String,
    pub price_type: ShippingPriceType,
    #[serde(default)]
    pub flat_amount_minor: Paise,
    #[serde(default = "default_inr")]
    pub currency_code: CurrencyCode,
    #[serde(default)]
    pub is_return: bool,
    #[serde(default)]
    pub is_admin_only: bool,
    #[serde(default)]
    pub is_tax_inclusive: bool,
    #[serde(default)]
    pub is_locked_contract: bool,
    pub override_cost_minor: Option<Paise>,
    #[serde(default = "default_vol_div")]
    pub volumetric_divisor: i64,
    pub free_over_minor: Option<Paise>,
    pub min_weight_grams: Option<i64>,
    pub max_weight_grams: Option<i64>,
    pub min_order_total_minor: Option<Paise>,
    pub max_order_total_minor: Option<Paise>,
    #[serde(default = "default_min_days")]
    pub estimated_min_days: u16,
    #[serde(default = "default_max_days")]
    pub estimated_max_days: u16,
    #[serde(default)]
    pub rules: Vec<CreateShippingOptionRuleInput>,
    #[serde(default)]
    pub slabs: Vec<UpsertShippingPriceSlabInput>,
    #[serde(default = "empty_obj")]
    pub data: Value,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePackageTypeInput {
    pub name: String,
    pub code: String,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    #[serde(default)]
    pub tare_weight_grams: i64,
    pub max_weight_grams: i64,
    pub max_l_plus_girth_mm: Option<i64>,
    #[serde(default)]
    pub is_reusable: bool,
    pub shipper_package_code: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterCarrierConfigInput {
    pub seller_id: Option<SellerId>,
    pub mode: CarrierMode,
    pub provider_id: String,
    pub partner_sub_account_id: Option<String>,
    pub raw_credentials_json: Option<String>,
    pub raw_webhook_secret: Option<String>,
    pub endpoint_url: Option<String>,
    #[serde(default = "default_priority")]
    pub priority_rank: i32,
    #[serde(default = "default_vol_div")]
    pub default_volumetric_divisor: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateFulfillmentItemInput {
    pub line_item_id: Option<String>,
    pub variant_id: Option<VariantId>,
    pub inventory_item_id: Option<InventoryItemId>,
    pub title: String,
    pub sku: String,
    pub barcode: Option<String>,
    pub hsn_code: Option<String>,
    pub quantity: i64,
    #[serde(default)]
    pub unit_weight_grams: i64,
    #[serde(default)]
    pub length_mm: i64,
    #[serde(default)]
    pub width_mm: i64,
    #[serde(default)]
    pub height_mm: i64,
    pub lot_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateFulfillmentInput {
    pub seller_id: Option<SellerId>,
    pub order_id: Option<OrderId>,
    pub order_group_id: Option<String>,
    pub location_id: LocationId,
    pub shipping_option_id: Option<ShippingOptionId>,
    pub provider_id: String,
    #[serde(default)]
    pub workflow_mode: FulfillmentWorkflowMode,
    #[serde(default)]
    pub is_return: bool,
    #[serde(default = "default_true")]
    pub requires_shipping: bool,
    pub collectable_cod_minor: Paise,
    #[serde(default)]
    pub cod_advance_paid_minor: Paise,
    #[serde(default)]
    pub value_of_goods_minor: Paise,
    #[serde(default)]
    pub delivery_otp_required: bool,
    pub delivery_address: FulfillmentAddressDto,
    pub items: Vec<CreateFulfillmentItemInput>,
    #[serde(default = "empty_obj")]
    pub data: Value,
    #[serde(default = "empty_obj")]
    pub metadata: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordPackingSlipInput {
    pub fulfillment_id: FulfillmentId,
    pub slip_number: String,
    pub from_case_no: u32,
    pub to_case_no: u32,
    pub gross_weight_grams: Option<i64>,
    pub items: Vec<PackingSlipLine>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePickupManifestInput {
    pub seller_id: Option<SellerId>,
    pub location_id: LocationId,
    pub provider_id: String,
    pub manifest_number: String,
    pub dock_code: Option<String>,
    pub transporter_id: Option<String>,
    pub driver_name: Option<String>,
    pub driver_phone: Option<String>,
    pub vehicle_no: Option<String>,
    pub max_weight_grams: Option<i64>,
    pub fulfillment_ids: Vec<FulfillmentId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarkFulfillmentTransitionInput {
    pub fulfillment_id: FulfillmentId,
    pub next_status: FulfillmentStatus,
    #[serde(default)]
    pub require_full_pack_before_ship: bool,
    pub pod_signature_ref: Option<String>,
    pub pod_photo_url: Option<String>,
    #[serde(default)]
    pub pod_lat_e7: Option<i64>,
    #[serde(default)]
    pub pod_lng_e7: Option<i64>,
    #[serde(default)]
    pub delivery_otp_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BookCarrierAwbInput {
    pub fulfillment_id: FulfillmentId,
    pub awb_number: Option<String>,
    pub tracking_url: Option<String>,
    pub label_url: Option<String>,
    pub carrier_name: Option<String>,
    pub freight_cost_minor: Paise,
    pub platform_fee_minor: Paise,
    pub ewb_number: Option<String>,
    pub eway_status: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolveNdrBuyerInput {
    pub ndr_id: storeos_kernel::types::NdrEventId,
    pub action: NdrBuyerAction,
    pub updated_phone: Option<String>,
    pub updated_address: Option<FulfillmentAddressDto>,
    pub reschedule_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReconcileCodRemittanceInput {
    pub provider_id: String,
    pub crf_id: String,
    pub bank_utr: String,
    pub remitted_at_ms: i64,
    pub fulfillment_ids: Vec<FulfillmentId>,
    pub gross_cod_minor: Paise,
    pub freight_deducted_minor: Paise,
    pub cod_fee_deducted_minor: Paise,
    pub rto_charge_deducted_minor: Paise,
    pub net_remitted_minor: Paise,
}

fn empty_obj() -> Value {
    json!({})
}
fn default_step() -> i64 {
    500
}
fn default_inr() -> CurrencyCode {
    CurrencyCode::INR
}
fn default_vol_div() -> i64 {
    5000
}
fn default_min_days() -> u16 {
    2
}
fn default_max_days() -> u16 {
    5
}
fn default_priority() -> i32 {
    100
}
fn default_true() -> bool {
    true
}
