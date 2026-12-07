//! V2 Tracking, Anomaly, Seller Dispute, Multi-Parcel & White-Label Stepper DTOs (`storeos-fulfillment`).

use crate::models_logistics::FulfillmentParcelDto;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CarrierConfigId, DropshipSupplierId, FulfillmentId, FulfillmentParcelId, NdrEventId, OrderId,
    Paise, SellerId, ShopId, TrackingLinkId,
};
use strum::{Display, EnumString};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierContextRef {
    pub config_id: CarrierConfigId,
    pub dropship_supplier_id: Option<DropshipSupplierId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum FulfillmentParcelStatus {
    #[default]
    Pending,
    PickedUp,
    InTransit,
    ReachedHub,
    OutForDelivery,
    NdrPending,
    Delivered,
    RtoInitiated,
    RtoInTransit,
    RtoDelivered,
    Canceled,
}

impl FulfillmentParcelStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::PickedUp => "PICKED_UP",
            Self::InTransit => "IN_TRANSIT",
            Self::ReachedHub => "REACHED_HUB",
            Self::OutForDelivery => "OUT_FOR_DELIVERY",
            Self::NdrPending => "NDR_PENDING",
            Self::Delivered => "DELIVERED",
            Self::RtoInitiated => "RTO_INITIATED",
            Self::RtoInTransit => "RTO_IN_TRANSIT",
            Self::RtoDelivered => "RTO_DELIVERED",
            Self::Canceled => "CANCELED",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::RtoDelivered | Self::Canceled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentParcelV2Dto {
    pub parcel: FulfillmentParcelDto,
    pub parcel_status: FulfillmentParcelStatus,
    pub delivered_at_ms: Option<i64>,
    pub rto_delivered_at_ms: Option<i64>,
    pub canceled_at_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum RvpDisputeStatus {
    #[default]
    None,
    Open,
    Disputed,
    ResolvedMerchantFavor,
    ResolvedCourierFavor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ScanAnomalyKind {
    RegressiveScan,
    PostDeliveryScan,
    WeightDiscrepancy,
    StalledInHub,
    MisroutedHub,
    RvpQcFailed,
}

impl ScanAnomalyKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RegressiveScan => "REGRESSIVE_SCAN",
            Self::PostDeliveryScan => "POST_DELIVERY_SCAN",
            Self::WeightDiscrepancy => "WEIGHT_DISCREPANCY",
            Self::StalledInHub => "STALLED_IN_HUB",
            Self::MisroutedHub => "MISROUTED_HUB",
            Self::RvpQcFailed => "RVP_QC_FAILED",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ScanAnomalySeverity {
    Info,
    #[default]
    Warning,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum ScanAnomalyStatus {
    #[default]
    Open,
    Acknowledged,
    Resolved,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FulfillmentV2MetaDto {
    pub fulfillment_id: FulfillmentId,
    pub promised_edd_ms: Option<i64>,
    pub sla_breached: bool,
    pub sla_breach_reason: Option<String>,
    pub billed_weight_grams: Option<i64>,
    pub weight_discrepancy_grams: i64,
    pub rto_awb_number: Option<String>,
    pub rto_reason_code: Option<String>,
    pub rvp_dispute_status: RvpDisputeStatus,
    pub rvp_dispute_reason: Option<String>,
    pub max_ndr_attempts: i64,
    pub seller_payout_minor: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanAnomalyDto {
    pub id: String,
    pub shop_id: ShopId,
    pub fulfillment_id: FulfillmentId,
    pub tracking_event_id: Option<String>,
    pub anomaly_kind: ScanAnomalyKind,
    pub severity: ScanAnomalySeverity,
    pub status: ScanAnomalyStatus,
    pub details_json: String,
    pub billed_weight_grams: Option<i64>,
    pub chargeable_grams: Option<i64>,
    pub resolved_by: Option<String>,
    pub resolved_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierLaneSlaDto {
    pub id: String,
    pub shop_id: ShopId,
    pub provider_id: String,
    pub origin_pin_prefix: String,
    pub dest_pin_prefix: String,
    pub mode: String,
    pub min_days: u16,
    pub max_days: u16,
    pub cutoff_hour_ist: u8,
    pub is_active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CarrierLaneSlaInput {
    pub provider_id: String,
    pub origin_pin_prefix: String,
    pub dest_pin_prefix: String,
    pub mode: String,
    pub min_days: u16,
    pub max_days: u16,
    pub cutoff_hour_ist: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebhookAuthMode {
    HmacSha256Hex {
        signature_hex: String,
        timestamp_secs: i64,
    },
    ConstantTimeToken {
        token: String,
        timestamp_secs: Option<i64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedWebhookScan {
    pub awb_or_parcel: String,
    pub status_code: String,
    pub status_label: String,
    pub provider_sub_status: Option<String>,
    pub location_city: String,
    pub hub_name: String,
    pub remarks: String,
    pub is_return: bool,
    pub delivery_otp_verified: bool,
    pub qc_passed: Option<bool>,
    pub qc_image_url: Option<String>,
    pub qc_failure_reason: Option<String>,
    pub ndr_reason_code: Option<String>,
    pub pod_photo_url: Option<String>,
    pub pod_signature_ref: Option<String>,
    pub receiver_name: Option<String>,
    pub receiver_relation: Option<String>,
    pub pod_lat_e7: Option<i64>,
    pub pod_lng_e7: Option<i64>,
    pub billed_weight_grams: Option<i64>,
    pub promised_edd_ms: Option<i64>,
    pub event_time_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderTrackInput {
    pub awb_number: String,
    pub provider_id: String,
    pub endpoint_url: Option<String>,
    pub now_secs: u64,
    pub correlation_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderTrackOutput {
    pub provider_id: String,
    pub awb_number: String,
    pub current_status: String,
    pub carrier_name: String,
    pub tracking_url: Option<String>,
    pub scans: Vec<NormalizedWebhookScan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackingLinkRecord {
    pub id: TrackingLinkId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_group_id: Option<String>,
    pub fulfillment_id: Option<FulfillmentId>,
    pub token_hmac: String,
    pub token_prefix: String,
    pub expires_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
    pub view_count: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackingLinkIssuedDto {
    pub id: TrackingLinkId,
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_group_id: Option<String>,
    pub fulfillment_id: Option<FulfillmentId>,
    pub token_prefix: String,
    pub raw_token: String,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuyerPublicTrackingEventDto {
    pub status_code: String,
    pub status_label: String,
    pub location_city: String,
    pub hub_name: String,
    pub remarks: String,
    pub is_return: bool,
    pub qc_passed: Option<bool>,
    pub event_time_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuyerShipmentStepperDto {
    pub fulfillment_id: FulfillmentId,
    pub seller_id: Option<SellerId>,
    pub carrier_name: Option<String>,
    pub awb_masked: String,
    pub current_status: String,
    pub stepper_stage: u8,
    pub promised_edd_ms: Option<i64>,
    pub sla_breached: bool,
    pub is_delivered: bool,
    pub is_rto: bool,
    pub delivered_at_ms: Option<i64>,
    pub tracking_url_safe: Option<String>,
    pub events: Vec<BuyerPublicTrackingEventDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuyerGroupTrackingDto {
    pub shop_id: ShopId,
    pub order_id: OrderId,
    pub order_group_id: Option<String>,
    pub destination_city: Option<String>,
    pub destination_pincode_masked: Option<String>,
    pub shipments: Vec<BuyerShipmentStepperDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvpDisputeInput {
    pub fulfillment_id: FulfillmentId,
    pub caller_seller_id: Option<SellerId>,
    pub reason: String,
    pub evidence_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveRvpDisputeInput {
    pub fulfillment_id: FulfillmentId,
    pub decision: RvpDisputeStatus,
    pub resolution_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParcelScanResult {
    pub fulfillment_id: FulfillmentId,
    pub parcel_id: FulfillmentParcelId,
    pub parcel_status: FulfillmentParcelStatus,
    pub parent_rolled_to_terminal: Option<crate::models::FulfillmentStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NdrEscalationOutcome {
    pub ndr_id: NdrEventId,
    pub attempt_no: i64,
    pub rto_escalated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordScanAnomalyInput {
    pub fulfillment_id: FulfillmentId,
    #[serde(default)]
    pub caller_seller_id: Option<SellerId>,
    pub tracking_event_id: Option<String>,
    pub anomaly_kind: ScanAnomalyKind,
    #[serde(default)]
    pub severity: ScanAnomalySeverity,
    #[serde(default = "empty_json_obj")]
    pub details_json: String,
    pub billed_weight_grams: Option<i64>,
    pub chargeable_grams: Option<i64>,
}

fn empty_json_obj() -> String {
    "{}".to_string()
}
