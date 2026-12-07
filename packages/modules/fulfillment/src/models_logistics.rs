//! Logistics, packaging, manifest, NDR, COD/RTO, e-Waybill & split-quoting DTOs (`storeos-fulfillment`).

use crate::models::{
    CarrierMode, EwayTransportMode, EwayVehicleType, FulfillmentAddressDto, NdrBuyerAction,
    PackingSlipStatus, PickupManifestStatus, QuoteRankingStrategy,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CarrierConfigId, CodRemittanceBatchId, DropshipSupplierId, FulfillmentId, FulfillmentParcelId,
    LocationId, NdrEventId, PackageTypeId, PackingSlipId, Paise, PickupManifestId, SellerId,
    ShippingOptionId, ShippingProfileId, ShopId, TrackingEventId, VariantId,
};
use storeos_stock_location::pincode::PincodeZone;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageTypeDto {
    pub id: PackageTypeId,
    pub shop_id: ShopId,
    pub name: String,
    pub code: String,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    pub tare_weight_grams: i64,
    pub max_weight_grams: i64,
    pub max_l_plus_girth_mm: Option<i64>,
    pub is_reusable: bool,
    pub shipper_package_code: Option<String>,
    pub is_default: bool,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackableLineInput {
    pub line_id: String,
    pub sku: String,
    pub quantity: i64,
    pub unit_weight_grams: i64,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedParcelDto {
    pub case_no: u32,
    pub package_type_id: Option<PackageTypeId>,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    pub net_weight_grams: i64,
    pub tare_weight_grams: i64,
    pub gross_weight_grams: i64,
    pub volumetric_grams: i64,
    pub chargeable_grams: i64,
    pub line_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentParcelDto {
    pub id: FulfillmentParcelId,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub package_type_id: Option<PackageTypeId>,
    pub case_no: u32,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    pub net_weight_grams: i64,
    pub tare_weight_grams: i64,
    pub gross_weight_grams: i64,
    pub volumetric_grams: i64,
    pub chargeable_grams: i64,
    pub tracking_number: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackingSlipLine {
    pub fulfillment_item_id: String,
    pub sku: String,
    pub packed_qty: i64,
    pub net_weight_grams: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackingSlipDto {
    pub id: PackingSlipId,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub slip_number: String,
    pub from_case_no: u32,
    pub to_case_no: u32,
    pub status: PackingSlipStatus,
    pub net_weight_grams: i64,
    pub gross_weight_grams: i64,
    pub packed_by: String,
    pub items: Vec<PackingSlipLine>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupManifestDto {
    pub id: PickupManifestId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub location_id: LocationId,
    pub provider_id: String,
    pub manifest_number: String,
    pub status: PickupManifestStatus,
    pub dock_code: Option<String>,
    pub transporter_id: Option<String>,
    pub driver_name: Option<String>,
    pub driver_phone: Option<String>,
    pub vehicle_no: Option<String>,
    pub lr_no: Option<String>,
    pub max_weight_grams: Option<i64>,
    pub total_weight_grams: i64,
    pub parcel_count: i64,
    pub dispatched_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierConfigSummaryDto {
    pub id: CarrierConfigId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub mode: CarrierMode,
    pub provider_id: String,
    pub partner_sub_account_id: Option<String>,
    pub has_credentials: bool,
    pub has_webhook_secret: bool,
    pub endpoint_url: Option<String>,
    pub is_active: bool,
    pub priority_rank: i32,
    pub default_volumetric_divisor: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackingEventDto {
    pub id: TrackingEventId,
    pub fulfillment_id: FulfillmentId,
    pub awb_number: String,
    pub status_code: String,
    pub status_label: String,
    pub location_city: String,
    pub hub_name: String,
    pub remarks: String,
    pub is_return: bool,
    pub delivery_otp_verified: bool,
    pub qc_passed: Option<bool>,
    pub qc_image_url: Option<String>,
    pub qc_failure_reason: Option<String>,
    pub event_time_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicTrackingTimelineDto {
    pub fulfillment_id: FulfillmentId,
    pub awb_number: String,
    pub carrier_name: Option<String>,
    pub current_status: String,
    pub zone_label: Option<String>,
    pub destination_pincode: Option<String>,
    pub is_delivered: bool,
    pub delivered_at_ms: Option<i64>,
    pub events: Vec<TrackingEventDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NdrEventDto {
    pub id: NdrEventId,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub awb_number: String,
    pub attempt_no: i64,
    pub reason_code: String,
    pub reason_text: String,
    pub ndr_status: String,
    pub buyer_action: Option<NdrBuyerAction>,
    pub updated_phone: Option<String>,
    pub reschedule_date: Option<String>,
    pub action_taken_at_ms: Option<i64>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodRemittanceBatchDto {
    pub id: CodRemittanceBatchId,
    pub shop_id: ShopId,
    pub provider_id: String,
    pub crf_id: String,
    pub bank_utr: String,
    pub remitted_at_ms: i64,
    pub gross_cod_minor: Paise,
    pub freight_deducted_minor: Paise,
    pub cod_fee_deducted_minor: Paise,
    pub rto_charge_deducted_minor: Paise,
    pub net_remitted_minor: Paise,
    pub fulfillment_ids: Vec<FulfillmentId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RtoSignals {
    pub global_rto_hash_hit: bool,
    pub high_risk_pincode: bool,
    pub vague_landmark: bool,
    pub order_total_minor: Paise,
    pub night_order_hour: bool,
    pub prior_buyer_cancel_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RtoAssessment {
    pub score: u8,
    pub hide_cod: bool,
    pub require_cod_otp: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdvanceCodKind {
    PercentageOfOrder { advance_bps: u16 },
    FixedAdvance { advance_minor: Paise },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvanceCodPolicy {
    pub kind: AdvanceCodKind,
    pub gateway_fee_bps: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodSplitResult {
    pub order_total: Paise,
    pub prepaid_now: Paise,
    pub collectable_cod: Paise,
    pub estimated_gateway_fee: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierQuoteCandidate {
    pub provider_id: String,
    pub courier_name: String,
    pub freight_cost: Paise,
    pub platform_fee: Paise,
    pub historical_rto_bps: u16,
    pub eta_days: u16,
    pub cod_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoredCourierQuote {
    pub provider_id: String,
    pub courier_name: String,
    pub buyer_fee: Paise,
    pub total_freight_cost: Paise,
    pub eta_days: u16,
    pub zone: Option<PincodeZone>,
    pub composite_score: i64,
    pub recommended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotableCartLine {
    pub line_id: String,
    pub variant_id: Option<VariantId>,
    pub seller_id: Option<SellerId>,
    pub dropship_supplier_id: Option<DropshipSupplierId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub sku: String,
    pub requires_shipping: bool,
    pub is_service_sac: bool,
    pub quantity: i64,
    pub line_total_minor: Paise,
    pub unit_weight_grams: i64,
    pub length_mm: i64,
    pub width_mm: i64,
    pub height_mm: i64,
    pub metadata: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotableLocationInventory {
    pub location_id: LocationId,
    pub priority_rank: i32,
    pub is_default: bool,
    pub is_intra_state_gst: bool,
    pub on_hand_by_line: Vec<(String, i64)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentGroupPlan {
    pub seller_id: Option<SellerId>,
    pub dropship_supplier_id: Option<DropshipSupplierId>,
    pub location_id: Option<LocationId>,
    pub shipping_profile_id: Option<ShippingProfileId>,
    pub is_digital_only: bool,
    pub has_backorder: bool,
    pub chargeable_grams: i64,
    pub parcel_count: u32,
    pub line_quantities: Vec<(String, i64)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingOptionQuoteDto {
    pub shipping_option_id: ShippingOptionId,
    pub name: String,
    pub provider_id: String,
    pub calculated_price: Paise,
    pub raw_carrier_cost: Paise,
    pub chargeable_grams: i64,
    pub estimated_min_days: u16,
    pub estimated_max_days: u16,
    pub recommended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingQuoteResponse {
    pub destination_pincode_info: Option<storeos_stock_location::pincode::IndiaPincodeInfo>,
    pub groups: Vec<FulfillmentGroupPlan>,
    pub options: Vec<ShippingOptionQuoteDto>,
    pub courier_quotes: Vec<ScoredCourierQuote>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingQuoteRequest {
    pub delivery_address: FulfillmentAddressDto,
    pub lines: Vec<QuotableCartLine>,
    pub location_inventories: Vec<QuotableLocationInventory>,
    pub cod_blocked_pins: Vec<String>,
    pub is_cod_order: bool,
    pub include_admin_only: bool,
    pub ranking_strategy: QuoteRankingStrategy,
    pub eval_context: serde_json::Value,
    pub carrier_candidates: Vec<CarrierQuoteCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EwayBillPrecheckInput {
    pub value_of_goods_minor: Paise,
    pub threshold_minor: Paise,
    pub all_services: bool,
    pub zero_gst_mode: bool,
    pub dispatch_pincode: String,
    pub delivery_pincode: String,
    pub distance_km: i32,
    pub transport_mode: EwayTransportMode,
    pub vehicle_type: Option<EwayVehicleType>,
    pub vehicle_no: Option<String>,
    pub transporter_id: Option<String>,
    pub trans_doc_no: Option<String>,
    pub is_challan_stock_transfer: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EwayBillPrecheckResult {
    pub required: bool,
    pub transaction_scope: String,
    pub part_b_ready: bool,
    pub validation_notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchLabelInput {
    pub order_display_id: String,
    pub carrier_name: String,
    pub awb_number: String,
    pub zone: String,
    pub weight_grams: i64,
    pub chargeable_grams: i64,
    pub collectable_cod_minor: Paise,
    pub buyer_name: String,
    pub shipping_line: String,
    pub destination_pincode: String,
    pub box_index: u32,
    pub total_boxes: u32,
    pub ewb_number: Option<String>,
}
