//! Logistics, live GPS tracking, geofencing, and buyer tracking-link typed IDs.

use super::TypedId;

pub struct RiderTag;
pub type RiderId = TypedId<RiderTag>;

pub struct RiderShiftTag;
pub type RiderShiftId = TypedId<RiderShiftTag>;

pub struct DeliveryTaskTag;
pub type DeliveryTaskId = TypedId<DeliveryTaskTag>;

pub struct GeofenceZoneTag;
pub type GeofenceZoneId = TypedId<GeofenceZoneTag>;

pub struct TrackingLinkTag;
pub type TrackingLinkId = TypedId<TrackingLinkTag>;

pub struct GpsPingTag;
pub type GpsPingId = TypedId<GpsPingTag>;
