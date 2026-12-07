//! Service-zone management, pincode+GST intra/inter-state godown resolution,
//! and redacted Click-and-Collect pickup queries for `storeos-stock-location`.

use crate::decoders::opt_sql;
use crate::models::{
    ClickAndCollectMode, PublicPickupLocationDto, ResolveDestinationInput, ResolvedGodownDto,
    ServiceZoneRuleInput, StockLocationDto, StockLocationFilter, StockLocationServiceZoneDto,
};
use crate::pincode::lookup_india_pincode;
use crate::repository::StockLocationRepository;
use crate::validators::{validate_country_iso2, validate_service_zone_rule};
use serde_json::{Map, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, LocationId, RequestContext, SalesChannelId, StockLocationZoneId, MAX_PAGE_SIZE,
};
use storeos_mod_common::{guard_read, guard_write, is_storefront_actor, OutboxMutation};

const WRITE_CHUNK_SIZE: usize = 20;

pub fn guard_location_read(ctx: &RequestContext) -> Result<(), EngineError> {
    let resource = if is_storefront_actor(&ctx.actor) {
        "store_storefront"
    } else {
        "stock_location"
    };
    guard_read(ctx, &ctx.shop_id, resource, "read")
}

pub fn redact_location_for_storefront(loc: &mut StockLocationDto) {
    loc.gstin_branch = None;
    loc.metadata = Value::Object(Map::new());
    if let Some(ref mut addr) = loc.address {
        addr.phone = None;
        addr.metadata = Value::Object(Map::new());
    }
}

pub struct StockLocationRoutingService;

impl StockLocationRoutingService {
    pub async fn upsert_service_zones(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        location_id: &LocationId,
        rules: Vec<ServiceZoneRuleInput>,
        replace_existing: bool,
        now_ms: i64,
    ) -> Result<Vec<StockLocationServiceZoneDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
        let _ = StockLocationRepository::find_by_id(store, &ctx.shop_id, location_id, false, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: location_id.to_string(),
            })?;

        let mut seen = HashSet::with_capacity(rules.len());
        let mut validated = Vec::with_capacity(rules.len());
        for rule in &rules {
            let (country, prefix, state_code, min_days, max_days) = validate_service_zone_rule(rule)?;
            if !seen.insert((country.clone(), prefix.clone())) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate service zone ({country}, {prefix}) in request batch"),
                });
            }
            validated.push((
                StockLocationZoneId::new(),
                country,
                prefix,
                state_code,
                rule.cod_allowed.unwrap_or(true),
                rule.zone_priority.unwrap_or(100),
                min_days,
                max_days,
                rule.is_active.unwrap_or(true),
            ));
        }

        let mut stmts = Vec::with_capacity(validated.len() * 2 + 1);
        if replace_existing {
            stmts.push(SqlStmt::new(
                "UPDATE stock_location_service_zones SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), location_id.into()],
            ));
        }

        let mut dtos = Vec::with_capacity(validated.len());
        for (zid, country, prefix, state_code, cod_allowed, zone_priority, min_days, max_days, is_active) in validated {
            if !replace_existing {
                stmts.push(SqlStmt::new(
                    "UPDATE stock_location_service_zones SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND stock_location_id = ? AND country_code = ? AND UPPER(postal_prefix) = ? AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        location_id.into(),
                        country.clone().into(),
                        prefix.clone().into(),
                    ],
                ));
            }
            stmts.push(SqlStmt::new(
                "INSERT INTO stock_location_service_zones (id, shop_id, stock_location_id, country_code, postal_prefix, state_code, cod_allowed, zone_priority, estimated_min_days, estimated_max_days, is_active, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&zid).into(),
                    (&ctx.shop_id).into(),
                    location_id.into(),
                    country.clone().into(),
                    prefix.clone().into(),
                    opt_sql(state_code.as_deref()),
                    cod_allowed.into(),
                    i64::from(zone_priority).into(),
                    i64::from(min_days).into(),
                    i64::from(max_days).into(),
                    is_active.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            dtos.push(StockLocationServiceZoneDto {
                id: zid,
                shop_id: ctx.shop_id.clone(),
                stock_location_id: location_id.clone(),
                country_code: country,
                postal_prefix: prefix,
                state_code,
                cod_allowed,
                zone_priority,
                estimated_min_days: min_days,
                estimated_max_days: max_days,
                is_active,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            });
        }

        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.service_zones_updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "location_id": location_id }),
            ),
            now_ms,
        )
        .await?;
        Ok(dtos)
    }

    pub async fn resolve_locations_for_destination(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        req: &ResolveDestinationInput,
    ) -> Result<Vec<ResolvedGodownDto>, EngineError> {
        guard_location_read(ctx)?;
        let country = validate_country_iso2(&req.country_code)?;
        let pin_trimmed = req.postal_code.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let india_pin = if country == "IN" {
            if let Some(pin) = pin_trimmed {
                Some(lookup_india_pincode(pin, &req.cod_blocked_pins)?)
            } else {
                None
            }
        } else {
            None
        };
        let pin_upper = pin_trimmed.map(str::to_ascii_uppercase).unwrap_or_default();
        let dest_state = india_pin.as_ref().map(|p| p.state_code.clone());
        let dest_zone = india_pin.as_ref().map(|p| p.zone);
        let pin_cod_allowed = india_pin.as_ref().is_none_or(|p| p.cod_allowed);
        let storefront = is_storefront_actor(&ctx.actor);

        let filter = StockLocationFilter {
            sales_channel_id: req.sales_channel_id.clone(),
            is_private: storefront.then_some(false),
            with_deleted: false,
            include_address: true,
            take: Some(u32::from(MAX_PAGE_SIZE)),
            skip: 0,
            ..Default::default()
        };
        let (mut locs, _) = StockLocationRepository::list_and_count_locations(
            store,
            &ctx.shop_id,
            &filter,
            i64::from(MAX_PAGE_SIZE),
            0,
        )
        .await?;
        if locs.is_empty() {
            return Ok(Vec::new());
        }

        let loc_ids: Vec<LocationId> = locs.iter().map(|l| l.id.clone()).collect();
        let all_zones = StockLocationRepository::list_service_zones_for_locations(
            store,
            &ctx.shop_id,
            &loc_ids,
            None,
            true,
        )
        .await?;
        let mut zones_by_loc: HashMap<String, Vec<StockLocationServiceZoneDto>> = HashMap::new();
        for z in all_zones {
            zones_by_loc
                .entry(z.stock_location_id.to_string())
                .or_default()
                .push(z);
        }

        let mut ranked = Vec::new();
        for mut loc in locs.drain(..) {
            let configured = zones_by_loc.get(loc.id.as_str());
            let matched = match configured {
                Some(zs) if !zs.is_empty() => zs
                    .iter()
                    .filter(|z| z.country_code == country)
                    .filter(|z| {
                        z.state_code.is_none()
                            || dest_state.is_none()
                            || z.state_code == dest_state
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
                        let spec = if z.postal_prefix == "*" {
                            0
                        } else {
                            z.postal_prefix.len()
                        };
                        (
                            spec,
                            z.zone_priority,
                            z.postal_prefix.clone(),
                            z.cod_allowed && pin_cod_allowed,
                            z.estimated_min_days,
                            z.estimated_max_days,
                        )
                    }),
                _ => {
                    let same_country = loc
                        .address
                        .as_ref()
                        .is_some_and(|a| a.country_code == country);
                    same_country.then(|| (0, 1000, "DEFAULT".to_string(), pin_cod_allowed, 2, 5))
                }
            };

            if let Some((spec, z_prio, prefix, cod_allowed, min_d, max_d)) = matched {
                let is_intra = matches!(
                    (loc.origin_state_code.as_deref(), dest_state.as_deref()),
                    (Some(orig), Some(dest)) if orig == dest
                );
                if storefront {
                    redact_location_for_storefront(&mut loc);
                }
                let sort_key = (
                    Reverse(spec),
                    z_prio,
                    Reverse(loc.is_default),
                    loc.priority_rank,
                    loc.id.to_string(),
                );
                ranked.push((
                    sort_key,
                    ResolvedGodownDto {
                        location: loc,
                        matched_prefix: prefix,
                        cod_allowed,
                        destination_zone: dest_zone,
                        destination_state_code: dest_state.clone(),
                        is_intra_state_gst: is_intra,
                        estimated_min_days: min_d,
                        estimated_max_days: max_d,
                    },
                ));
            }
        }

        ranked.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(ranked.into_iter().map(|(_, dto)| dto).collect())
    }

    pub async fn list_public_pickup_locations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        country_code: Option<&str>,
        sales_channel_id: Option<SalesChannelId>,
    ) -> Result<Vec<PublicPickupLocationDto>, EngineError> {
        guard_location_read(ctx)?;
        let filter = StockLocationFilter {
            country_code: country_code.map(ToString::to_string),
            sales_channel_id,
            is_private: Some(false),
            with_deleted: false,
            include_address: true,
            take: Some(u32::from(MAX_PAGE_SIZE)),
            skip: 0,
            ..Default::default()
        };
        let (locs, _) = StockLocationRepository::list_and_count_locations(
            store,
            &ctx.shop_id,
            &filter,
            i64::from(MAX_PAGE_SIZE),
            0,
        )
        .await?;

        Ok(locs
            .into_iter()
            .filter(|l| !l.is_private && l.click_and_collect != ClickAndCollectMode::Disabled)
            .map(|l| PublicPickupLocationDto {
                id: l.id,
                name: l.name,
                click_and_collect: l.click_and_collect,
                address_1: l.address.as_ref().map(|a| a.address_1.clone()),
                address_2: l.address.as_ref().and_then(|a| a.address_2.clone()),
                city: l.address.as_ref().and_then(|a| a.city.clone()),
                province: l.address.as_ref().and_then(|a| a.province.clone()),
                postal_code: l.address.as_ref().and_then(|a| a.postal_code.clone()),
                country_code: l.address.as_ref().map(|a| a.country_code.clone()),
            })
            .collect())
    }
}
