//! `storeos-stock-location` (`packages/modules/stock_location`):
//! Warehouses, Dark Stores, Retail Pickup Stores, 1:1 Partial-Unique Addresses,
//! Embedded `< 120 KB` India Pincode Bit-Tree, Mod-36 GSTIN Validation,
//! Pure-`i128` Geo/Geofence Routing, and IST Cutoff/Holiday SLA.

#![forbid(unsafe_code)]

pub mod address_ops;
pub mod crud_service;
pub mod decoders;
pub mod geo_math;
pub mod geo_ops;
pub mod lifecycle_service;
pub mod migrations;
pub mod migrations_v2;
pub mod models;
pub mod pincode;
pub mod repository;
pub mod routing_geo;
pub mod routing_service;
pub mod service;
pub mod sla;
pub mod sla_calendar;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
pub mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_geo_edge;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_geo_sla;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_routing;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_sla;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_sla_privacy;

pub use geo_ops::{
    distance_meters_i128, get_location_geo, is_point_in_polygon_i128, is_point_in_radius_m,
    isqrt_u128, set_location_geofence, CoordE7, GeofenceRuleInput, GeofenceZoneKind,
    SetLocationGeofenceInput, StockLocationGeoDto, StockLocationGeofenceDto,
};
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    ClickAndCollectMode, CreateStockLocationInput, LocationKind, PublicPickupLocationDto,
    ResolveDestinationInput, ResolvedGodownDto, ServiceZoneRuleInput, StockLocationAddressDto,
    StockLocationAddressInput, StockLocationDto, StockLocationFilter, StockLocationServiceZoneDto,
    UpdateStockLocationInput, UpsertStockLocationInput,
};
pub use pincode::{
    bands_are_strictly_sorted_disjoint, bit_tree_memory_bytes, lookup_india_pincode,
    IndiaPincodeInfo, PincodeZone,
};
pub use routing_geo::{
    resolve_nearest_dark_stores, GeoDarkStoreCandidate, GeoMatchKind, ResolveGeoDestinationInput,
};
pub use service::StockLocationService;
pub use sla::{
    compute_location_promised_edd, compute_promised_edd_window,
    compute_promised_edd_window_with_half_day, list_location_holidays, upsert_location_holiday,
    LocationHolidayRule, PromisedSlaWindow, StockLocationHolidayDto, StockLocationHolidayInput,
    MAX_HOLIDAY_LOOKAHEAD_DAYS, WEEKLY_OFF_ALL, WEEKLY_OFF_SUN,
};
pub use validators::validate_gstin_15_mod36;
