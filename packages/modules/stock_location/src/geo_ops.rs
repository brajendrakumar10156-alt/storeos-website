//! `set_location_geofence` (atomic OCC), batched geo SQL repository queries,
//! and re-exported `geo_math` types/geometry (`CoordE7`, `StockLocationGeoDto`, trig, PIP).

pub use crate::geo_math::*;

use crate::decoders::{decode_location_row, opt_sql};
use crate::models::{LocationKind, StockLocationDto};
use crate::repository::StockLocationRepository;
use crate::routing_service::{guard_location_read, redact_location_for_storefront};
use crate::validators::normalize_location_name;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, GeofenceZoneId, LocationId, RequestContext, SalesChannelId, ShopId,
    StockLocationAddressId, MAX_PAGE_SIZE,
};
use storeos_mod_common::{
    commit_with_outbox, dedup_typed_ids, guard_write, is_storefront_actor, row_bool, row_i64,
    row_opt_i64, row_opt_str, row_str, row_typed_id, OutboxMutation,
};

pub const MAX_GEOFENCE_ZONES_PER_LOC: usize = 32;
const GEO_QUERY_CHUNK: usize = 70;

const LOC_GEO_COLS: &str = "sl.id, sl.shop_id, sl.name, sl.address_id, sl.location_kind, sl.click_and_collect, sl.is_private, sl.is_default, sl.priority_rank, sl.dispatch_cutoff_hour_ist, sl.origin_state_code, sl.gstin_branch, sl.metadata_json, sl.version, sl.created_at_ms, sl.updated_at_ms, sl.deleted_at_ms, sl.lat_e7, sl.lng_e7, sl.geofence_radius_m, sl.geofence_polygon_json";
const GEOFENCE_COLS: &str = "id, shop_id, stock_location_id, name, zone_kind, radius_m, polygon_json, priority_rank, is_active, version, created_at_ms, updated_at_ms";

pub async fn get_location_geo(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    location_id: &LocationId,
) -> Result<StockLocationGeoDto, EngineError> {
    guard_location_read(ctx)?;
    let storefront = is_storefront_actor(&ctx.actor);
    let sql = format!(
        "SELECT {LOC_GEO_COLS} FROM stock_locations sl WHERE sl.shop_id = ? AND sl.id = ? AND sl.deleted_at_ms IS NULL"
    );
    let row = store
        .query_one_opt(&sql, vec![(&ctx.shop_id).into(), location_id.into()])
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "stock_location".to_string(),
            id: location_id.to_string(),
        })?;
    let mut list = hydrate_geo_rows(store, &ctx.shop_id, &[row]).await?;
    let mut dto = list.pop().ok_or_else(|| EngineError::NotFound {
        entity: "stock_location".to_string(),
        id: location_id.to_string(),
    })?;
    if storefront {
        if dto.location.is_private {
            return Err(EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: location_id.to_string(),
            });
        }
        redact_location_for_storefront(&mut dto.location);
    }
    Ok(dto)
}

pub async fn list_locations_geo_for_shop(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    sales_channel_id: Option<&SalesChannelId>,
    public_only: bool,
    kinds: &[LocationKind],
) -> Result<Vec<StockLocationGeoDto>, EngineError> {
    let mut clauses = vec![
        "sl.shop_id = ?".to_string(),
        "sl.deleted_at_ms IS NULL".to_string(),
    ];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if public_only {
        clauses.push("sl.is_private = 0".to_string());
    }
    if let Some(sc_id) = sales_channel_id {
        clauses.push(
            "EXISTS (SELECT 1 FROM sales_channel_stock_locations scsl WHERE scsl.shop_id = sl.shop_id AND scsl.stock_location_id = sl.id AND scsl.sales_channel_id = ? AND scsl.deleted_at_ms IS NULL)"
                .to_string(),
        );
        params.push(sc_id.into());
    }
    let mut unique_kinds: Vec<LocationKind> = Vec::with_capacity(4);
    for &k in kinds {
        if !unique_kinds.contains(&k) {
            unique_kinds.push(k);
        }
    }
    if !unique_kinds.is_empty() {
        let ph = vec!["?"; unique_kinds.len()].join(",");
        clauses.push(format!("sl.location_kind IN ({ph})"));
        for k in unique_kinds {
            params.push(k.as_str().into());
        }
    }
    params.push(i64::from(MAX_PAGE_SIZE).into());
    let sql = format!(
        "SELECT {LOC_GEO_COLS} FROM stock_locations sl WHERE {} ORDER BY sl.priority_rank ASC, sl.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    let res = store.query_all(&sql, params).await?;
    hydrate_geo_rows(store, shop_id, &res.rows).await
}

pub async fn set_location_geofence(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    location_id: &LocationId,
    input: SetLocationGeofenceInput,
    now_ms: i64,
) -> Result<StockLocationGeoDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
    validate_geofence_input(&input)?;

    let current = get_location_geo(store, ctx, location_id).await?;
    if let Some(exp) = input.expected_version
        && exp != current.location.version
    {
        return Err(EngineError::Conflict {
            message: format!("Stale stock location version: expected {exp}, found {}", current.location.version),
        });
    }
    let next_coord = input.coord.or(current.coord);
    let next_radius = input.geofence_radius_m.or(current.geofence_radius_m);
    if next_radius.is_some() && next_coord.is_none() {
        return Err(EngineError::Validation {
            code: "MISSING_GEOFENCE_CENTER",
            message: "Radius geofence requires location coordinates (coord)".to_string(),
        });
    }
    let next_poly = input.geofence_polygon.unwrap_or(current.geofence_polygon);
    let next_poly_json = if next_poly.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&next_poly).map_err(|e| EngineError::Permanent(e.to_string()))?)
    };

    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE stock_locations SET lat_e7 = ?, lng_e7 = ?, geofence_radius_m = ?, geofence_polygon_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_coord.map_or(SqlValue::Null, |c| c.lat_e7.into()),
                next_coord.map_or(SqlValue::Null, |c| c.lng_e7.into()),
                next_radius.map_or(SqlValue::Null, Into::into),
                opt_sql(next_poly_json.as_deref()),
                now_ms.into(),
                (&ctx.shop_id).into(),
                location_id.into(),
                current.location.version.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO stock_location_geofences (id, shop_id, stock_location_id, name, zone_kind, created_at_ms, updated_at_ms)
             SELECT 'occ_abort', (SELECT CASE WHEN changes() = 1 THEN 'ok' ELSE NULL END), '', '', '', 0, 0 WHERE changes() = 0",
            Vec::new(),
        ),
    ];

    if let Some(ac) = input.address_coord {
        let Some(ref aid) = current.location.address_id else {
            return Err(EngineError::Validation {
                code: "MISSING_LOCATION_ADDRESS",
                message: "Cannot set address_coord when stock location has no address".to_string(),
            });
        };
        stmts.push(SqlStmt::new(
            "UPDATE stock_location_addresses SET lat_e7 = ?, lng_e7 = ?, geolocalized_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![ac.lat_e7.into(), ac.lng_e7.into(), now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), aid.into()],
        ));
    }
    append_geofence_zone_stmts(&mut stmts, &ctx.shop_id, location_id, &input.zones, input.replace_zones, now_ms)?;

    let results = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "stock_location.geofence_updated",
            json!({ "shop_id": ctx.shop_id, "location_id": location_id }),
        ),
        now_ms,
    )
    .await
    .map_err(map_occ_err)?;
    if results.first().map_or(0, |r| r.rows_affected) == 0 {
        return Err(EngineError::Conflict {
            message: format!("Concurrent modification detected on stock location '{location_id}'"),
        });
    }
    get_location_geo(store, ctx, location_id).await
}

fn validate_geofence_input(input: &SetLocationGeofenceInput) -> Result<(), EngineError> {
    if let Some(c) = input.coord {
        c.validate()?;
    }
    if let Some(ac) = input.address_coord {
        ac.validate()?;
    }
    if let Some(r) = input.geofence_radius_m {
        validate_radius_m(r)?;
    }
    if let Some(ref poly) = input.geofence_polygon {
        validate_polygon(poly)?;
    }
    if input.zones.len() > MAX_GEOFENCE_ZONES_PER_LOC {
        return Err(EngineError::Validation {
            code: "TOO_MANY_GEOFENCE_ZONES",
            message: format!("Cannot exceed {MAX_GEOFENCE_ZONES_PER_LOC} geofence zones per location"),
        });
    }
    Ok(())
}

fn append_geofence_zone_stmts(
    stmts: &mut Vec<SqlStmt>,
    shop_id: &ShopId,
    location_id: &LocationId,
    zones: &[GeofenceRuleInput],
    replace_zones: bool,
    now_ms: i64,
) -> Result<(), EngineError> {
    if replace_zones {
        stmts.push(SqlStmt::new(
            "UPDATE stock_location_geofences SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), shop_id.into(), location_id.into()],
        ));
    }
    for zone in zones {
        let name = normalize_location_name(&zone.name)?;
        if let Some(r) = zone.radius_m {
            validate_radius_m(r)?;
        }
        if !zone.polygon.is_empty() {
            validate_polygon(&zone.polygon)?;
        }
        if zone.zone_kind == GeofenceZoneKind::Polygon && zone.polygon.is_empty() {
            return Err(EngineError::Validation {
                code: "INVALID_GEOFENCE_POLYGON",
                message: "Polygon geofence zone requires 3..=256 vertices".to_string(),
            });
        }
        if zone.zone_kind == GeofenceZoneKind::Radius && zone.radius_m.is_none() {
            return Err(EngineError::Validation {
                code: "INVALID_GEOFENCE_RADIUS",
                message: "Radius geofence zone requires radius_m".to_string(),
            });
        }
        if zone.zone_kind == GeofenceZoneKind::Hyperlocal
            && zone.radius_m.is_none()
            && zone.polygon.is_empty()
        {
            return Err(EngineError::Validation {
                code: "INVALID_GEOFENCE_HYPERLOCAL",
                message: "Hyperlocal geofence zone requires radius_m or polygon vertices"
                    .to_string(),
            });
        }
        let poly_json = if zone.polygon.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&zone.polygon).map_err(|e| EngineError::Permanent(e.to_string()))?)
        };
        let zid = GeofenceZoneId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO stock_location_geofences (id, shop_id, stock_location_id, name, zone_kind, radius_m, polygon_json, priority_rank, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&zid).into(),
                shop_id.into(),
                location_id.into(),
                name.into(),
                zone.zone_kind.as_str().into(),
                zone.radius_m.map_or(SqlValue::Null, Into::into),
                opt_sql(poly_json.as_deref()),
                i64::from(zone.priority_rank.unwrap_or(100)).into(),
                zone.is_active.unwrap_or(true).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
    }
    Ok(())
}

fn map_occ_err(err: EngineError) -> EngineError {
    let msg = err.to_string();
    if msg.contains("NOT NULL constraint failed") || msg.contains("constraint failed") {
        EngineError::Conflict {
            message: "Concurrent modification detected on stock location geofence".to_string(),
        }
    } else {
        err
    }
}

fn opt_coord_from_row(row: &Map<String, Value>) -> Result<Option<CoordE7>, EngineError> {
    match (row_opt_i64(row, "lat_e7"), row_opt_i64(row, "lng_e7")) {
        (Some(lat), Some(lng)) => Ok(Some(CoordE7::new(lat, lng)?)),
        (None, None) => Ok(None),
        _ => Err(EngineError::Permanent("Corrupted partial lat_e7/lng_e7 coordinate pair".to_string())),
    }
}

fn decode_polygon_opt(raw: Option<String>) -> Result<Vec<CoordE7>, EngineError> {
    match raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(Vec::new()),
        Some(json_str) => {
            let verts: Vec<CoordE7> = serde_json::from_str(json_str)
                .map_err(|e| EngineError::Permanent(format!("Invalid geofence polygon JSON: {e}")))?;
            validate_polygon(&verts)?;
            Ok(verts)
        }
    }
}

async fn hydrate_geo_rows(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    rows: &[Map<String, Value>],
) -> Result<Vec<StockLocationGeoDto>, EngineError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut locs: Vec<StockLocationDto> = Vec::with_capacity(rows.len());
    let mut meta: Vec<(Option<CoordE7>, Option<i64>, Vec<CoordE7>)> = Vec::with_capacity(rows.len());
    for row in rows {
        locs.push(decode_location_row(row)?);
        meta.push((
            opt_coord_from_row(row)?,
            row_opt_i64(row, "geofence_radius_m"),
            decode_polygon_opt(row_opt_str(row, "geofence_polygon_json"))?,
        ));
    }
    StockLocationRepository::attach_relations(store, shop_id, &mut locs, true, false).await?;

    let addr_ids: Vec<StockLocationAddressId> =
        locs.iter().filter_map(|l| l.address_id.clone()).collect();
    let addr_coords = list_address_coords_map(store, shop_id, &addr_ids).await?;
    let loc_ids: Vec<LocationId> = locs.iter().map(|l| l.id.clone()).collect();
    let mut fences_map = list_geofences_for_locations(store, shop_id, &loc_ids).await?;

    let mut out = Vec::with_capacity(locs.len());
    for (loc, (coord, geofence_radius_m, geofence_polygon)) in locs.into_iter().zip(meta) {
        let (address_coord, address_geolocalized_at_ms) = loc
            .address_id
            .as_ref()
            .and_then(|aid| addr_coords.get(aid.as_str()).copied())
            .unwrap_or((None, None));
        let geofences = fences_map.remove(loc.id.as_str()).unwrap_or_default();
        out.push(StockLocationGeoDto {
            location: loc,
            coord,
            geofence_radius_m,
            geofence_polygon,
            address_coord,
            address_geolocalized_at_ms,
            geofences,
        });
    }
    Ok(out)
}

async fn list_address_coords_map(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    addr_ids: &[StockLocationAddressId],
) -> Result<HashMap<String, (Option<CoordE7>, Option<i64>)>, EngineError> {
    let unique = dedup_typed_ids(addr_ids);
    let mut out = HashMap::with_capacity(unique.len());
    for chunk in unique.chunks(GEO_QUERY_CHUNK) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, lat_e7, lng_e7, geolocalized_at_ms FROM stock_location_addresses WHERE shop_id = ? AND deleted_at_ms IS NULL AND id IN ({ph})"
        );
        let mut params = Vec::with_capacity(chunk.len() + 1);
        params.push(shop_id.into());
        for aid in chunk {
            params.push(aid.into());
        }
        let res = store.query_all(&sql, params).await?;
        for row in &res.rows {
            out.insert(
                row_str(row, "id")?,
                (opt_coord_from_row(row)?, row_opt_i64(row, "geolocalized_at_ms")),
            );
        }
    }
    Ok(out)
}

pub async fn list_geofences_for_locations(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    loc_ids: &[LocationId],
) -> Result<HashMap<String, Vec<StockLocationGeofenceDto>>, EngineError> {
    let unique = dedup_typed_ids(loc_ids);
    let mut out: HashMap<String, Vec<StockLocationGeofenceDto>> = HashMap::with_capacity(unique.len());
    for chunk in unique.chunks(GEO_QUERY_CHUNK) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT {GEOFENCE_COLS} FROM stock_location_geofences WHERE shop_id = ? AND deleted_at_ms IS NULL AND is_active = 1 AND stock_location_id IN ({ph}) ORDER BY priority_rank ASC, id ASC"
        );
        let mut params = Vec::with_capacity(chunk.len() + 1);
        params.push(shop_id.into());
        for id in chunk {
            params.push(id.into());
        }
        let res = store.query_all(&sql, params).await?;
        for row in &res.rows {
            let dto = StockLocationGeofenceDto {
                id: row_typed_id(row, "id")?,
                shop_id: row_typed_id(row, "shop_id")?,
                stock_location_id: row_typed_id(row, "stock_location_id")?,
                name: row_str(row, "name")?,
                zone_kind: GeofenceZoneKind::parse(&row_str(row, "zone_kind")?)?,
                radius_m: row_opt_i64(row, "radius_m"),
                polygon: decode_polygon_opt(row_opt_str(row, "polygon_json"))?,
                priority_rank: i32::try_from(row_i64(row, "priority_rank")?).map_err(|_| EngineError::MathOverflow)?,
                is_active: row_bool(row, "is_active")?,
                version: row_i64(row, "version")?,
                created_at_ms: row_i64(row, "created_at_ms")?,
                updated_at_ms: row_i64(row, "updated_at_ms")?,
            };
            out.entry(dto.stock_location_id.to_string()).or_default().push(dto);
        }
    }
    Ok(out)
}
