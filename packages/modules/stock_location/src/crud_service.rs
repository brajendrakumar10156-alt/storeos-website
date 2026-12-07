//! Multi-tenant CRUD, Mod-36 GSTIN checks, atomic default switching, OCC updates, and upsert.

use crate::address_ops::{
    build_insert_location_stmt, build_update_location_stmt, opt_validated_gstin,
    resolve_address_for_create, resolve_address_for_update, update_standalone_address,
};
use crate::models::{
    ClickAndCollectMode, CreateStockLocationInput, LocationKind, StockLocationAddressDto,
    StockLocationAddressInput, StockLocationDto, UpdateStockLocationInput,
    UpsertStockLocationInput,
};
use crate::repository::StockLocationRepository;
use crate::validators::{
    derive_origin_state_code, normalize_location_name, validate_dispatch_cutoff_ist,
    validate_location_metadata,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, LocationId, RequestContext, StockLocationAddressId};
use storeos_mod_common::{commit_with_outbox, guard_write, OutboxMutation};

const WRITE_CHUNK_SIZE: usize = 20;

pub struct StockLocationCrudService;

impl StockLocationCrudService {
    pub async fn create_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateStockLocationInput,
        now_ms: i64,
    ) -> Result<StockLocationDto, EngineError> {
        let mut created = Self::create_stock_locations(store, sink, ctx, vec![req], now_ms).await?;
        created.pop().ok_or_else(|| {
            EngineError::Permanent("Single stock location creation returned empty list".to_string())
        })
    }

    pub async fn create_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateStockLocationInput>,
        now_ms: i64,
    ) -> Result<Vec<StockLocationDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "create")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let mut seen_lower = HashSet::with_capacity(inputs.len());
        let mut seen_reused_addrs = HashSet::new();
        let mut lower_names = Vec::with_capacity(inputs.len());
        let mut reused_addr_ids = Vec::new();
        let mut default_count: usize = 0;

        struct PreparedCreate {
            dto: StockLocationDto,
            meta_json: String,
            addr_stmt: Option<SqlStmt>,
        }
        let mut prepared = Vec::with_capacity(inputs.len());

        for req in inputs {
            let name = normalize_location_name(&req.name)?;
            let lower = name.to_ascii_lowercase();
            if !seen_lower.insert(lower.clone()) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate stock location name '{name}' in request batch"),
                });
            }
            lower_names.push(lower);

            let is_default = req.is_default.unwrap_or(false);
            if is_default {
                default_count = default_count.saturating_add(1);
                if default_count > 1 {
                    return Err(EngineError::Conflict {
                        message: "At most one stock location in a batch may be marked is_default"
                            .to_string(),
                    });
                }
            }

            let cutoff_ist =
                validate_dispatch_cutoff_ist(req.dispatch_cutoff_hour_ist.unwrap_or(17))?;
            let gstin_branch = opt_validated_gstin(req.gstin_branch.as_deref())?;
            let loc_meta_val = validate_location_metadata(&req.metadata)?;
            let loc_meta_json = serde_json::to_string(&loc_meta_val)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;

            let mut addr_dto: Option<StockLocationAddressDto> = None;
            let mut addr_stmt: Option<SqlStmt> = None;
            if let Some(ref addr_in) = req.address {
                let w = resolve_address_for_create(
                    store,
                    &ctx.shop_id,
                    addr_in,
                    &mut seen_reused_addrs,
                    now_ms,
                )
                .await?;
                if let Some(rid) = w.reused_id {
                    reused_addr_ids.push(rid);
                }
                addr_dto = Some(w.dto);
                addr_stmt = Some(w.stmt);
            }

            let origin_state_code = derive_origin_state_code(
                req.origin_state_code.as_deref(),
                gstin_branch.as_deref(),
                addr_dto.as_ref().and_then(|a| a.gst_state_code.as_deref()),
            )?;
            let addr_id_out = addr_dto.as_ref().map(|a| a.id.clone());
            let dto = StockLocationDto {
                id: LocationId::new(),
                shop_id: ctx.shop_id.clone(),
                name,
                address_id: addr_id_out,
                address: addr_dto,
                location_kind: req.location_kind.unwrap_or(LocationKind::Warehouse),
                click_and_collect: req.click_and_collect.unwrap_or(ClickAndCollectMode::Disabled),
                is_private: req.is_private.unwrap_or(false),
                is_default,
                priority_rank: req.priority_rank.unwrap_or(100),
                dispatch_cutoff_hour_ist: cutoff_ist,
                origin_state_code,
                gstin_branch,
                fulfillment_set_ids: Vec::new(),
                metadata: loc_meta_val,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: None,
            };
            prepared.push(PreparedCreate {
                dto,
                meta_json: loc_meta_json,
                addr_stmt,
            });
        }

        let name_conflicts = StockLocationRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &lower_names,
            &HashSet::new(),
        )
        .await?;
        if let Some(first) = name_conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Stock location '{first}' already exists"),
            });
        }
        let addr_conflicts = StockLocationRepository::find_address_binding_conflicts(
            store,
            &ctx.shop_id,
            &reused_addr_ids,
            &HashSet::new(),
        )
        .await?;
        if let Some((owner_loc, addr_id)) = addr_conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!(
                    "Address '{addr_id}' is already bound to active stock location '{owner_loc}'"
                ),
            });
        }

        let mut stmts = Vec::with_capacity(prepared.len() * 2 + 1);
        if default_count == 1 {
            stmts.push(SqlStmt::new(
                "UPDATE stock_locations SET is_default = 0, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND is_default = 1 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into()],
            ));
        }

        let mut out_dtos = Vec::with_capacity(prepared.len());
        for item in prepared {
            if let Some(addr_stmt) = item.addr_stmt {
                stmts.push(addr_stmt);
            }
            stmts.push(build_insert_location_stmt(&item.dto, item.meta_json, now_ms));
            out_dtos.push(item.dto);
        }

        let created_ids: Vec<LocationId> = out_dtos.iter().map(|d| d.id.clone()).collect();
        StockLocationRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "stock_location.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": created_ids }),
            ),
            now_ms,
        )
        .await?;
        Ok(out_dtos)
    }

    pub async fn upsert_stock_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertStockLocationInput>,
        now_ms: i64,
    ) -> Result<Vec<StockLocationDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
        let mut to_create = Vec::new();
        let mut to_update = Vec::new();
        for item in inputs {
            if let Some(id) = item.id {
                to_update.push((
                    id,
                    UpdateStockLocationInput {
                        name: Some(item.name),
                        address: item.address,
                        location_kind: item.location_kind,
                        click_and_collect: item.click_and_collect,
                        is_private: item.is_private,
                        is_default: item.is_default,
                        priority_rank: item.priority_rank,
                        dispatch_cutoff_hour_ist: item.dispatch_cutoff_hour_ist,
                        origin_state_code: item.origin_state_code.map(Some),
                        gstin_branch: item.gstin_branch.map(Some),
                        metadata: (!item.metadata.is_empty()).then_some(item.metadata),
                        expected_version: item.expected_version,
                    },
                ));
            } else {
                to_create.push(CreateStockLocationInput {
                    name: item.name,
                    address: item.address,
                    location_kind: item.location_kind,
                    click_and_collect: item.click_and_collect,
                    is_private: item.is_private,
                    is_default: item.is_default,
                    priority_rank: item.priority_rank,
                    dispatch_cutoff_hour_ist: item.dispatch_cutoff_hour_ist,
                    origin_state_code: item.origin_state_code,
                    gstin_branch: item.gstin_branch,
                    metadata: item.metadata,
                });
            }
        }
        let mut results = Vec::with_capacity(to_create.len() + to_update.len());
        if !to_create.is_empty() {
            results.extend(Self::create_stock_locations(store, sink, ctx, to_create, now_ms).await?);
        }
        for (id, upd) in to_update {
            results.push(Self::update_stock_location(store, sink, ctx, &id, upd, now_ms).await?);
        }
        Ok(results)
    }

    pub async fn update_stock_location(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &LocationId,
        req: UpdateStockLocationInput,
        now_ms: i64,
    ) -> Result<StockLocationDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "stock_location", "update")?;
        let current = StockLocationRepository::find_by_id(store, &ctx.shop_id, id, false, true)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "stock_location".to_string(),
                id: id.to_string(),
            })?;
        if let Some(expected) = req.expected_version
            && expected != current.version
        {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale stock location version: expected {expected}, found {}",
                    current.version
                ),
            });
        }

        let next_name = match req.name {
            Some(ref n) => {
                let clean = normalize_location_name(n)?;
                let excluded = HashSet::from([current.id.to_string()]);
                let conflicts = StockLocationRepository::find_active_name_conflicts(
                    store,
                    &ctx.shop_id,
                    &[clean.to_ascii_lowercase()],
                    &excluded,
                )
                .await?;
                if let Some(first) = conflicts.first() {
                    return Err(EngineError::Conflict {
                        message: format!("Stock location '{first}' already exists"),
                    });
                }
                clean
            }
            None => current.name.clone(),
        };

        let next_gstin = match req.gstin_branch {
            Some(ref opt) => opt_validated_gstin(opt.as_deref())?,
            None => current.gstin_branch.clone(),
        };
        let next_cutoff = match req.dispatch_cutoff_hour_ist {
            Some(h) => validate_dispatch_cutoff_ist(h)?,
            None => current.dispatch_cutoff_hour_ist,
        };
        let next_meta_val = match req.metadata {
            Some(ref m) => validate_location_metadata(m)?,
            None => current.metadata.clone(),
        };
        let next_meta_json = serde_json::to_string(&next_meta_val)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = Vec::with_capacity(3);
        let next_is_default = req.is_default.unwrap_or(current.is_default);
        if next_is_default && !current.is_default {
            stmts.push(SqlStmt::new(
                "UPDATE stock_locations SET is_default = 0, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id != ? AND is_default = 1 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&current.id).into()],
            ));
        }

        let mut next_address_id = current.address_id.clone();
        let mut next_address = current.address.clone();
        let mut addr_update_idx: Option<usize> = None;
        if let Some(ref addr_in) = req.address {
            let w = resolve_address_for_update(
                store,
                &ctx.shop_id,
                &current.id,
                current.address_id.as_ref(),
                addr_in,
                now_ms,
            )
            .await?;
            if w.updated_existing {
                addr_update_idx = Some(stmts.len());
            }
            stmts.push(w.stmt);
            next_address_id = Some(w.dto.id.clone());
            next_address = Some(w.dto);
        }

        let explicit_origin = match req.origin_state_code {
            Some(Some(ref s)) => Some(s.as_str()),
            Some(None) => None,
            None => current.origin_state_code.as_deref(),
        };
        let next_origin_state = derive_origin_state_code(
            explicit_origin,
            next_gstin.as_deref(),
            next_address.as_ref().and_then(|a| a.gst_state_code.as_deref()),
        )?;
        let next_dto = StockLocationDto {
            id: current.id.clone(),
            shop_id: current.shop_id,
            name: next_name,
            address_id: next_address_id,
            address: next_address,
            location_kind: req.location_kind.unwrap_or(current.location_kind),
            click_and_collect: req.click_and_collect.unwrap_or(current.click_and_collect),
            is_private: req.is_private.unwrap_or(current.is_private),
            is_default: next_is_default,
            priority_rank: req.priority_rank.unwrap_or(current.priority_rank),
            dispatch_cutoff_hour_ist: next_cutoff,
            origin_state_code: next_origin_state,
            gstin_branch: next_gstin,
            fulfillment_set_ids: current.fulfillment_set_ids,
            metadata: next_meta_val,
            version: current.version.saturating_add(1),
            created_at_ms: current.created_at_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        };
        let loc_stmt_idx = stmts.len();
        stmts.push(build_update_location_stmt(&next_dto, current.version, next_meta_json, now_ms));

        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "stock_location.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": current.id }),
            ),
            now_ms,
        )
        .await?;

        if let Some(a_idx) = addr_update_idx
            && results.get(a_idx).map_or(0, |r| r.rows_affected) == 0
        {
            return Err(EngineError::Conflict {
                message: "Concurrent modification detected on stock location address".to_string(),
            });
        }
        if results.get(loc_stmt_idx).map_or(0, |r| r.rows_affected) == 0 {
            return Err(EngineError::Conflict {
                message: format!(
                    "Concurrent modification detected on stock location '{}'",
                    current.id
                ),
            });
        }

        Ok(next_dto)
    }

    pub async fn update_address(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        address_id: &StockLocationAddressId,
        req: StockLocationAddressInput,
        expected_version: Option<i64>,
        now_ms: i64,
    ) -> Result<StockLocationAddressDto, EngineError> {
        update_standalone_address(store, sink, ctx, address_id, req, expected_version, now_ms).await
    }
}
