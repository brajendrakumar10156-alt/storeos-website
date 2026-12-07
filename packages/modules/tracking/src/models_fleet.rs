//! Fleet, Vehicle, Shift & Delivery Task domain enums, DTOs & write inputs (`storeos-tracking`).

use crate::geo_e7::CoordE7;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    DeliveryTaskId, FulfillmentId, LocationId, OrderId, Paise, RiderId, SellerId, ShopId, UserId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum RiderStatus {
    #[default]
    Active,
    Suspended,
    Inactive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum RiderShiftStatus {
    #[default]
    Offline,
    Online,
    OnBreak,
    InDelivery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum VehicleType {
    #[default]
    Bike,
    EvScooter,
    ThreeWheeler,
    MiniVan,
    FootCourier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum DeliveryTaskKind {
    #[default]
    ForwardDelivery,
    ReversePickup,
    DarkStoreTransfer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum DeliveryTaskStatus {
    #[default]
    PendingAssignment,
    Assigned,
    EnRouteToPickup,
    PickedUp,
    InTransit,
    ArrivingSoon,
    Delivered,
    FailedAttempt,
    RtoInitiated,
    Canceled,
}

impl DeliveryTaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingAssignment => "PENDING_ASSIGNMENT",
            Self::Assigned => "ASSIGNED",
            Self::EnRouteToPickup => "EN_ROUTE_TO_PICKUP",
            Self::PickedUp => "PICKED_UP",
            Self::InTransit => "IN_TRANSIT",
            Self::ArrivingSoon => "ARRIVING_SOON",
            Self::Delivered => "DELIVERED",
            Self::FailedAttempt => "FAILED_ATTEMPT",
            Self::RtoInitiated => "RTO_INITIATED",
            Self::Canceled => "CANCELED",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Delivered | Self::RtoInitiated | Self::Canceled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum StopKind {
    Pickup,
    #[default]
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum StopStatus {
    #[default]
    Pending,
    Arrived,
    Completed,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, EnumString, Display, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CodSettlementMode {
    #[default]
    Cash,
    UpiSwapped,
    Prepaid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiderDto {
    pub id: RiderId,
    pub shop_id: ShopId,
    pub user_id: UserId,
    pub seller_id: Option<SellerId>,
    pub display_name: String,
    pub phone_masked: String,
    pub vehicle_id: Option<String>,
    pub status: RiderStatus,
    pub shift_status: RiderShiftStatus,
    pub license_no: Option<String>,
    pub license_expiry_ms: Option<i64>,
    pub rating_x100: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VehicleDto {
    pub id: String,
    pub shop_id: ShopId,
    pub registration_no: String,
    pub vehicle_type: VehicleType,
    pub max_payload_grams: i64,
    pub max_volume_cm3: i64,
    pub current_odometer_meters: i64,
    pub is_active: bool,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiderShiftDto {
    pub id: String,
    pub shop_id: ShopId,
    pub rider_id: RiderId,
    pub vehicle_id: Option<String>,
    pub stock_location_id: LocationId,
    pub shift_status: String,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryTaskDto {
    pub id: DeliveryTaskId,
    pub shop_id: ShopId,
    pub seller_id: Option<SellerId>,
    pub fulfillment_id: FulfillmentId,
    pub order_id: Option<OrderId>,
    pub order_group_id: Option<String>,
    pub stock_location_id: Option<LocationId>,
    pub task_kind: DeliveryTaskKind,
    pub task_status: DeliveryTaskStatus,
    pub pickup_coord: CoordE7,
    pub drop_coord: CoordE7,
    pub drop_pin: Option<String>,
    pub assigned_rider_id: Option<RiderId>,
    pub assigned_vehicle_id: Option<String>,
    pub stop_sequence: i64,
    pub stop_locked: bool,
    pub eta_secs: Option<i64>,
    pub promised_arrival_ms: Option<i64>,
    pub sla_breached: bool,
    pub weight_grams: i64,
    pub collectable_cod_minor: Paise,
    pub cod_collected_minor: Paise,
    pub cod_settlement_mode: CodSettlementMode,
    pub otp_required: bool,
    pub otp_verified: bool,
    pub last_lat_e7: Option<i64>,
    pub last_lng_e7: Option<i64>,
    pub last_ping_at_ms: Option<i64>,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryStopDto {
    pub id: String,
    pub shop_id: ShopId,
    pub task_id: DeliveryTaskId,
    pub rider_id: Option<RiderId>,
    pub sequence_no: i64,
    pub stop_kind: StopKind,
    pub stop_status: StopStatus,
    pub coord: CoordE7,
    pub radius_m: i64,
    pub address_summary: String,
    pub locked: bool,
    pub skipped_reason: Option<String>,
    pub version: i64,
}
