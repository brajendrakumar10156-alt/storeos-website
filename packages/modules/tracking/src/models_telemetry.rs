//! Fleet write inputs, Live GPS Telemetry, Anti-Spoof, ETA, Hub Ring Buffer,
//! Trail Archive & Masked Phone Relay DTOs (`storeos-tracking`).

use crate::geo_e7::CoordE7;
use crate::models_fleet::{CodSettlementMode, DeliveryTaskKind, StopKind, VehicleType};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    DeliveryTaskId, FulfillmentId, GeofenceZoneId, LocationId, OrderId, Paise, RiderId,
    SellerId, ShopId, UserId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum PingStatus {
    #[default]
    Accepted,
    Stationary,
    Spoofed,
    RateLimited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum SpoofReason {
    MockLocationFlag,
    LowAccuracy,
    StaleTimestamp,
    TeleportJump,
    ExcessiveSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum GeofenceTriggerKind {
    EnterPickup,
    ExitPickup,
    ApproachDrop,
    EnterDrop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateRiderInput {
    pub user_id: UserId,
    pub seller_id: Option<SellerId>,
    pub display_name: String,
    pub phone_raw: String,
    pub license_no: Option<String>,
    pub license_expiry_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateVehicleInput {
    pub registration_no: String,
    pub vehicle_type: VehicleType,
    pub max_payload_grams: i64,
    pub max_volume_cm3: i64,
    pub current_odometer_meters: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartShiftInput {
    pub rider_id: RiderId,
    pub vehicle_id: Option<String>,
    pub stock_location_id: LocationId,
    pub start_coord: Option<CoordE7>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateStopInput {
    pub stop_kind: StopKind,
    pub coord: CoordE7,
    pub radius_m: i64,
    pub address_summary: String,
    pub customer_masked_phone: Option<String>,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDeliveryTaskInput {
    pub seller_id: Option<SellerId>,
    pub fulfillment_id: FulfillmentId,
    pub order_id: Option<OrderId>,
    pub order_group_id: Option<String>,
    pub stock_location_id: Option<LocationId>,
    pub task_kind: DeliveryTaskKind,
    pub pickup_coord: CoordE7,
    pub drop_coord: CoordE7,
    pub drop_pin: Option<String>,
    pub promised_arrival_ms: Option<i64>,
    pub weight_grams: i64,
    pub collectable_cod_minor: Paise,
    pub otp_raw: Option<String>,
    pub stops: Vec<CreateStopInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignTaskInput {
    pub task_id: DeliveryTaskId,
    pub rider_id: RiderId,
    pub vehicle_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteTaskPodInput {
    pub task_id: DeliveryTaskId,
    pub stop_id: Option<String>,
    pub otp_attempt: Option<String>,
    pub pod_photo_url: Option<String>,
    pub pod_signature_ref: Option<String>,
    pub pod_coord: Option<CoordE7>,
    pub cod_collected_minor: Paise,
    pub cod_settlement_mode: CodSettlementMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackPingInput {
    pub coord: CoordE7,
    pub speed_cms: i64,
    pub heading_deg: i64,
    pub accuracy_m: i64,
    pub battery_pct: i64,
    pub is_mock_location: bool,
    pub seq_no: i64,
    pub recorded_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingEvalResult {
    pub status: PingStatus,
    pub spoof_reason: Option<SpoofReason>,
    pub dist_from_prev_m: i64,
    pub dt_secs: i64,
    pub computed_speed_cms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EtaEstimate {
    pub remaining_distance_m: i64,
    pub adjusted_road_distance_m: i64,
    pub eta_secs: i64,
    pub estimated_arrival_ms: i64,
    pub sla_breached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeofenceEventDto {
    pub id: String,
    pub shop_id: ShopId,
    pub geofence_zone_id: GeofenceZoneId,
    pub rider_id: RiderId,
    pub delivery_task_id: DeliveryTaskId,
    pub trigger_kind: GeofenceTriggerKind,
    pub coord: CoordE7,
    pub triggered_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTrailArchiveDto {
    pub id: String,
    pub shop_id: ShopId,
    pub rider_id: RiderId,
    pub delivery_task_id: DeliveryTaskId,
    pub b2_object_key: String,
    pub encoded_polyline6: String,
    pub compressed_blob_b64: String,
    pub uncompressed_bytes: i64,
    pub compressed_bytes: i64,
    pub point_count: i64,
    pub total_distance_m: i64,
    pub duration_secs: i64,
    pub crc32_checksum: i64,
    pub xxhash64_hex: String,
    pub archived_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaskedPhoneSessionDto {
    pub id: String,
    pub shop_id: ShopId,
    pub delivery_task_id: DeliveryTaskId,
    pub caller_actor: String,
    pub callee_role: String,
    pub proxy_number_masked: String,
    pub callee_masked_display: String,
    pub expires_at_ms: i64,
    pub call_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoalescedHubPing {
    pub coord: CoordE7,
    pub speed_cms: i64,
    pub heading_deg: i64,
    pub eta_secs: i64,
    pub recorded_at_ms: i64,
    pub seq_no: u64,
}
