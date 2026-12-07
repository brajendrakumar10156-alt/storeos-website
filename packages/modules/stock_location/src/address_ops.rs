//! Location/address SQL statement builders, 1:1 partial-unique binding checks, and OCC address updates.

use crate::decoders::opt_sql;
use crate::models::{StockLocationAddressDto, StockLocationAddressInput, StockLocationDto};
use crate::repository::StockLocationRepository;
use crate::validators::{validate_address_input, validate_gstin_15_mod36, ValidatedAddressFields};
use serde_json::Value;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, LocationId, RequestContext, ShopId, StockLocationAddressId,
};
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

pub struct PreparedAddressWrite {
    pub dto: StockLocationAddressDto,
    pub stmt: SqlStmt,
    pub reused_id: Option<StockLocationAddressId>,
    pub updated_existing: bool,
}

pub async fn resolve_address_for_create(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    addr_in: &StockLocationAddressInput,
    seen_reused_addrs: &mut HashSet<String>,
    now_ms: i64,
) -> Result<PreparedAddressWrite, EngineError> {
    let valid = validate_address_input(addr_in)?;
    if let Some(ref existing_aid) = addr_in.id {
        if !seen_reused_addrs.insert(existing_aid.to_string()) {
            return Err(EngineError::Conflict {
                message: format!(
                    "Address '{existing_aid}' cannot be bound to multiple stock locations in one batch"
                ),
            });
        }
        let existing =
            StockLocationRepository::find_address_by_id(store, shop_id, existing_aid, false)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "stock_location_address".to_string(),
                    id: existing_aid.to_string(),
                })?;
        let (dto, stmt) = build_addr_update(&existing, valid, now_ms)?;
        Ok(PreparedAddressWrite {
            dto,
            stmt,
            reused_id: Some(existing_aid.clone()),
            updated_existing: true,
        })
    } else {
        let (dto, stmt) = build_addr_insert(shop_id, valid, now_ms)?;
        Ok(PreparedAddressWrite {
            dto,
            stmt,
            reused_id: None,
            updated_existing: false,
        })
    }
}

pub async fn resolve_address_for_update(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    loc_id: &LocationId,
    current_address_id: Option<&StockLocationAddressId>,
    addr_in: &StockLocationAddressInput,
    now_ms: i64,
) -> Result<PreparedAddressWrite, EngineError> {
    let valid = validate_address_input(addr_in)?;
    let target_aid = addr_in.id.clone().or_else(|| current_address_id.cloned());
    if let Some(ref aid) = target_aid {
        let excluded = HashSet::from([loc_id.to_string()]);
        let conflicts = StockLocationRepository::find_address_binding_conflicts(
            store,
            shop_id,
            std::slice::from_ref(aid),
            &excluded,
        )
        .await?;
        if let Some((owner_loc, conflict_aid)) = conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!(
                    "Address '{conflict_aid}' is already bound to active stock location '{owner_loc}'"
                ),
            });
        }
        let existing = StockLocationRepository::find_address_by_id(store, shop_id, aid, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location_address".to_string(),
                id: aid.to_string(),
            })?;
        let (dto, stmt) = build_addr_update(&existing, valid, now_ms)?;
        Ok(PreparedAddressWrite {
            dto,
            stmt,
            reused_id: Some(aid.clone()),
            updated_existing: true,
        })
    } else {
        let (dto, stmt) = build_addr_insert(shop_id, valid, now_ms)?;
        Ok(PreparedAddressWrite {
            dto,
            stmt,
            reused_id: None,
            updated_existing: false,
        })
    }
}

pub async fn update_standalone_address(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    address_id: &StockLocationAddressId,
    req: StockLocationAddressInput,
    expected_version: Option<i64>,
    now_ms: i64,
) -> Result<StockLocationAddressDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
    let current = StockLocationRepository::find_address_by_id(store, &ctx.shop_id, address_id, false)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "stock_location_address".to_string(),
            id: address_id.to_string(),
        })?;
    if let Some(expected) = expected_version
        && expected != current.version
    {
        return Err(EngineError::Conflict {
            message: format!(
                "Stale stock location address version: expected {expected}, found {}",
                current.version
            ),
        });
    }
    let valid = validate_address_input(&req)?;
    let (dto, stmt) = build_addr_update(&current, valid, now_ms)?;
    let results = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "stock_location_address.updated",
            serde_json::json!({ "shop_id": ctx.shop_id, "address_id": address_id }),
        ),
        now_ms,
    )
    .await?;
    if results.first().map_or(0, |r| r.rows_affected) == 0 {
        return Err(EngineError::Conflict {
            message: format!("Concurrent modification detected on address '{address_id}'"),
        });
    }
    Ok(dto)
}

fn build_addr_insert(
    shop_id: &ShopId,
    valid: ValidatedAddressFields,
    now_ms: i64,
) -> Result<(StockLocationAddressDto, SqlStmt), EngineError> {
    let id = StockLocationAddressId::new();
    let meta: Value = serde_json::from_str(&valid.metadata_json)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let stmt = SqlStmt::new(
        "INSERT INTO stock_location_addresses (id, shop_id, address_1, address_2, company, city, country_code, phone, postal_code, province, gst_state_code, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&id).into(),
            shop_id.into(),
            valid.address_1.clone().into(),
            opt_sql(valid.address_2.as_deref()),
            opt_sql(valid.company.as_deref()),
            opt_sql(valid.city.as_deref()),
            valid.country_code.clone().into(),
            opt_sql(valid.phone.as_deref()),
            opt_sql(valid.postal_code.as_deref()),
            opt_sql(valid.province.as_deref()),
            opt_sql(valid.gst_state_code.as_deref()),
            valid.metadata_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    let dto = StockLocationAddressDto {
        id,
        shop_id: shop_id.clone(),
        address_1: valid.address_1,
        address_2: valid.address_2,
        company: valid.company,
        city: valid.city,
        country_code: valid.country_code,
        phone: valid.phone,
        postal_code: valid.postal_code,
        province: valid.province,
        gst_state_code: valid.gst_state_code,
        metadata: meta,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        deleted_at_ms: None,
    };
    Ok((dto, stmt))
}

fn build_addr_update(
    existing: &StockLocationAddressDto,
    valid: ValidatedAddressFields,
    now_ms: i64,
) -> Result<(StockLocationAddressDto, SqlStmt), EngineError> {
    let meta: Value = serde_json::from_str(&valid.metadata_json)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let stmt = SqlStmt::new(
        "UPDATE stock_location_addresses SET address_1 = ?, address_2 = ?, company = ?, city = ?, country_code = ?, phone = ?, postal_code = ?, province = ?, gst_state_code = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            valid.address_1.clone().into(),
            opt_sql(valid.address_2.as_deref()),
            opt_sql(valid.company.as_deref()),
            opt_sql(valid.city.as_deref()),
            valid.country_code.clone().into(),
            opt_sql(valid.phone.as_deref()),
            opt_sql(valid.postal_code.as_deref()),
            opt_sql(valid.province.as_deref()),
            opt_sql(valid.gst_state_code.as_deref()),
            valid.metadata_json.into(),
            now_ms.into(),
            (&existing.shop_id).into(),
            (&existing.id).into(),
            existing.version.into(),
        ],
    );
    let dto = StockLocationAddressDto {
        id: existing.id.clone(),
        shop_id: existing.shop_id.clone(),
        address_1: valid.address_1,
        address_2: valid.address_2,
        company: valid.company,
        city: valid.city,
        country_code: valid.country_code,
        phone: valid.phone,
        postal_code: valid.postal_code,
        province: valid.province,
        gst_state_code: valid.gst_state_code,
        metadata: meta,
        version: existing.version.saturating_add(1),
        created_at_ms: existing.created_at_ms,
        updated_at_ms: now_ms,
        deleted_at_ms: None,
    };
    Ok((dto, stmt))
}

pub fn opt_validated_gstin(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => Ok(Some(validate_gstin_15_mod36(g)?)),
        None => Ok(None),
    }
}

pub fn build_insert_location_stmt(d: &StockLocationDto, meta_json: String, now_ms: i64) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO stock_locations (id, shop_id, name, address_id, location_kind, click_and_collect, is_private, is_default, priority_rank, dispatch_cutoff_hour_ist, origin_state_code, gstin_branch, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&d.id).into(),
            (&d.shop_id).into(),
            d.name.clone().into(),
            d.address_id.as_ref().map_or(SqlValue::Null, Into::into),
            d.location_kind.as_str().into(),
            d.click_and_collect.as_str().into(),
            d.is_private.into(),
            d.is_default.into(),
            i64::from(d.priority_rank).into(),
            i64::from(d.dispatch_cutoff_hour_ist).into(),
            opt_sql(d.origin_state_code.as_deref()),
            opt_sql(d.gstin_branch.as_deref()),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}

pub fn build_update_location_stmt(
    next: &StockLocationDto,
    expected_version: i64,
    meta_json: String,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "UPDATE stock_locations SET name = ?, address_id = ?, location_kind = ?, click_and_collect = ?, is_private = ?, is_default = ?, priority_rank = ?, dispatch_cutoff_hour_ist = ?, origin_state_code = ?, gstin_branch = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            next.name.clone().into(),
            next.address_id.as_ref().map_or(SqlValue::Null, Into::into),
            next.location_kind.as_str().into(),
            next.click_and_collect.as_str().into(),
            next.is_private.into(),
            next.is_default.into(),
            i64::from(next.priority_rank).into(),
            i64::from(next.dispatch_cutoff_hour_ist).into(),
            opt_sql(next.origin_state_code.as_deref()),
            opt_sql(next.gstin_branch.as_deref()),
            meta_json.into(),
            now_ms.into(),
            (&next.shop_id).into(),
            (&next.id).into(),
            expected_version.into(),
        ],
    )
}
