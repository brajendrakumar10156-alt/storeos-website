//! Nearest Dark-Store / Retail-Store / Warehouse geo-routing with pure-`i128` polygon/radius
//! geofence evaluation and pincode fallback (`(geofence_matched DESC, distance_m ASC, priority_rank ASC, id ASC)`).

use crate::geo_ops::{
    distance_meters_i128, is_point_in_polygon_i128, is_point_in_radius_m,
    list_locations_geo_for_shop, CoordE7, GeofenceZoneKind, StockLocationGeoDto,
};
use crate::models::{LocationKind, StockLocationDto, StockLocationServiceZoneDto};
use crate::pincode::lookup_india_pincode;
use crate::repository::StockLocationRepository;
use crate::routing_service::{guard_location_read, redact_location_for_storefront};
use crate::validators::validate_country_iso2;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, LocationId, RequestContext, SalesChannelId};
use storeos_mod_common::is_storefront_actor;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeoMatchKind {
    Polygon,
    Radius,
    PincodeFallback,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResolveGeoDestinationInput {
    pub sales_channel_id: Option<SalesChannelId>,
    pub country_code: String,
    pub postal_code: Option<String>,
    pub destination_coord: Option<CoordE7>,
    #[serde(default)]
    pub location_kinds: Vec<LocationKind>,
    #[serde(default)]
    pub cod_blocked_pins: Vec<String>,
    pub max_distance_m: Option<i64>,
    pub include_pincode_fallback: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeoDarkStoreCandidate {
    pub location: StockLocationDto,
    pub geofence_matched: bool,
    pub match_kind: GeoMatchKind,
    pub matched_geofence_id: Option<String>,
    pub matched_geofence_name: Option<String>,
    pub distance_m: Option<i64>,
    pub location_coord: Option<CoordE7>,
    pub matched_prefix: Option<String>,
    pub cod_allowed: bool,
    pub is_intra_state_gst: bool,
    pub estimated_min_days: u16,
    pub estimated_max_days: u16,
}

pub async fn resolve_nearest_dark_stores(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    input: &ResolveGeoDestinationInput,
) -> Result<Vec<GeoDarkStoreCandidate>, EngineError> {
    guard_location_read(ctx)?;
    let country = validate_country_iso2(&input.country_code)?;
    if let Some(dest) = input.destination_coord {
        dest.validate()?;
    }
    if let Some(max_d) = input.max_distance_m
        && max_d <= 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_MAX_DISTANCE",
            message: "max_distance_m must be > 0".to_string(),
        });
    }

    let pin_trimmed = input
        .postal_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let india_pin = if country == "IN" {
        if let Some(pin) = pin_trimmed {
            Some(lookup_india_pincode(pin, &input.cod_blocked_pins)?)
        } else {
            None
        }
    } else {
        None
    };
    let pin_upper = pin_trimmed.map(str::to_ascii_uppercase).unwrap_or_default();
    let dest_state = india_pin.as_ref().map(|p| p.state_code.clone());
    let pin_cod_allowed = india_pin.as_ref().is_none_or(|p| p.cod_allowed);
    let storefront = is_storefront_actor(&ctx.actor);
    let allow_fallback = input.include_pincode_fallback.unwrap_or(true);

    let kinds = if input.location_kinds.is_empty() {
        vec![
            LocationKind::DarkStore,
            LocationKind::RetailStore,
            LocationKind::Warehouse,
        ]
    } else {
        input.location_kinds.clone()
    };

    let geos = list_locations_geo_for_shop(
        store,
        &ctx.shop_id,
        input.sales_channel_id.as_ref(),
        storefront,
        &kinds,
    )
    .await?;
    if geos.is_empty() {
        return Ok(Vec::new());
    }

    let loc_ids: Vec<LocationId> = geos.iter().map(|g| g.location.id.clone()).collect();
    let zones = StockLocationRepository::list_service_zones_for_locations(
        store,
        &ctx.shop_id,
        &loc_ids,
        Some(&country),
        true,
    )
    .await?;
    let mut zones_by_loc: HashMap<String, Vec<StockLocationServiceZoneDto>> = HashMap::new();
    for z in zones {
        zones_by_loc
            .entry(z.stock_location_id.to_string())
            .or_default()
            .push(z);
    }

    let mut ranked = Vec::new();
    for mut geo in geos {
        let eff_coord = geo.coord.or(geo.address_coord);
        let distance_m = match (eff_coord, input.destination_coord) {
            (Some(c), Some(d)) => Some(distance_meters_i128(c, d)),
            _ => None,
        };
        if let Some(max_d) = input.max_distance_m {
            match distance_m {
                Some(d) if d <= max_d => {}
                _ => continue,
            }
        }

        let fence_hit = input
            .destination_coord
            .and_then(|dest| match_geofence(&geo, eff_coord, dest));
        let pin_hit = match_pincode_fallback(
            zones_by_loc.get(geo.location.id.as_str()).map(Vec::as_slice),
            &geo,
            &country,
            dest_state.as_deref(),
            &pin_upper,
            pin_cod_allowed,
        );

        let geofence_matched = fence_hit.is_some();
        if !geofence_matched && !(allow_fallback && pin_hit.is_some()) {
            continue;
        }

        let (match_kind, matched_geofence_id, matched_geofence_name) = match fence_hit {
            Some((kind, gid, gname)) => (kind, gid, gname),
            None => (GeoMatchKind::PincodeFallback, None, None),
        };
        let (matched_prefix, cod_allowed, min_d, max_d) = match pin_hit {
            Some((pref, cod, mn, mx)) => (Some(pref), cod, mn, mx),
            None => (None, pin_cod_allowed, 0, 1),
        };
        let is_intra = matches!(
            (geo.location.origin_state_code.as_deref(), dest_state.as_deref()),
            (Some(orig), Some(dest)) if orig == dest
        );
        if storefront {
            redact_location_for_storefront(&mut geo.location);
        }

        let sort_key = (
            Reverse(geofence_matched),
            distance_m.is_none(),
            distance_m.unwrap_or(i64::MAX),
            geo.location.priority_rank,
            geo.location.id.to_string(),
        );
        ranked.push((
            sort_key,
            GeoDarkStoreCandidate {
                location: geo.location,
                geofence_matched,
                match_kind,
                matched_geofence_id,
                matched_geofence_name,
                distance_m,
                location_coord: eff_coord,
                matched_prefix,
                cod_allowed,
                is_intra_state_gst: is_intra,
                estimated_min_days: min_d,
                estimated_max_days: max_d,
            },
        ));
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(ranked.into_iter().map(|(_, c)| c).collect())
}

fn match_geofence(
    geo: &StockLocationGeoDto,
    eff_coord: Option<CoordE7>,
    dest: CoordE7,
) -> Option<(GeoMatchKind, Option<String>, Option<String>)> {
    if !geo.geofence_polygon.is_empty() && is_point_in_polygon_i128(dest, &geo.geofence_polygon) {
        return Some((GeoMatchKind::Polygon, None, None));
    }
    for zone in &geo.geofences {
        if zone.is_active
            && !zone.polygon.is_empty()
            && is_point_in_polygon_i128(dest, &zone.polygon)
        {
            return Some((
                GeoMatchKind::Polygon,
                Some(zone.id.to_string()),
                Some(zone.name.clone()),
            ));
        }
    }
    if let Some(center) = eff_coord {
        for zone in &geo.geofences {
            if zone.is_active
                && zone.zone_kind != GeofenceZoneKind::Polygon
                && let Some(r) = zone.radius_m
                && is_point_in_radius_m(center, dest, r)
            {
                return Some((
                    GeoMatchKind::Radius,
                    Some(zone.id.to_string()),
                    Some(zone.name.clone()),
                ));
            }
        }
        if let Some(r) = geo.geofence_radius_m
            && is_point_in_radius_m(center, dest, r)
        {
            return Some((GeoMatchKind::Radius, None, None));
        }
    }
    None
}

fn match_pincode_fallback(
    configured: Option<&[StockLocationServiceZoneDto]>,
    geo: &StockLocationGeoDto,
    country: &str,
    dest_state: Option<&str>,
    pin_upper: &str,
    pin_cod_allowed: bool,
) -> Option<(String, bool, u16, u16)> {
    match configured {
        Some(zs) if !zs.is_empty() => zs
            .iter()
            .filter(|z| z.country_code == country)
            .filter(|z| {
                z.state_code.is_none()
                    || dest_state.is_none()
                    || z.state_code.as_deref() == dest_state
            })
            .filter(|z| {
                z.postal_prefix == "*"
                    || (!pin_upper.is_empty() && pin_upper.starts_with(&z.postal_prefix))
            })
            .min_by_key(|z| {
                let spec = if z.postal_prefix == "*" {
                    0
                } else {
                    z.postal_prefix.len()
                };
                (Reverse(spec), z.zone_priority, z.estimated_min_days)
            })
            .map(|z| {
                (
                    z.postal_prefix.clone(),
                    z.cod_allowed && pin_cod_allowed,
                    z.estimated_min_days,
                    z.estimated_max_days,
                )
            }),
        _ => {
            if pin_upper.is_empty() {
                return None;
            }
            let addr = geo.location.address.as_ref()?;
            if addr.country_code != country {
                return None;
            }
            let addr_pin = addr
                .postal_code
                .as_deref()
                .map(str::trim)
                .map(str::to_ascii_uppercase)?;
            let pref = addr_pin.get(..3).unwrap_or(addr_pin.as_str());
            if !pref.is_empty() && pin_upper.starts_with(pref) {
                Some((pref.to_string(), pin_cod_allowed, 1, 2))
            } else {
                None
            }
        }
    }
}
