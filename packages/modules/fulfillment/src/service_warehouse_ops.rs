//! Packing Slips & Pickup Manifest batch dispatch operations (`storeos-fulfillment`).

use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models::{FulfillmentStatus, PackingSlipStatus};
use crate::models_inputs::{CreatePickupManifestInput, RecordPackingSlipInput};
use crate::models_logistics::{PackingSlipDto, PickupManifestDto};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::validators::validate_provider_id;
use std::collections::{BTreeMap, BTreeSet};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, DomainEventEnvelope, EventSink};
use storeos_kernel::types::{
    EngineError, OutboxEventId, PackingSlipId, PickupManifestId, RequestContext, SellerId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_write, require_non_empty, OutboxMutation,
};

pub struct WarehouseDispatchService;

impl WarehouseDispatchService {
    /// Packing Slip parity: enforces `from_case <= to_case`, prevents over-packing items,
    /// updates `packed_quantity` atomically, and transitions fulfillment to `PACKED` when complete.
    pub async fn record_packing_slip(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordPackingSlipInput,
        now_ms: i64,
    ) -> Result<PackingSlipDto, EngineError> {
        Self::record_packing_slip_for_seller(store, sink, ctx, None, input, now_ms).await
    }

    pub async fn record_packing_slip_for_seller(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        input: RecordPackingSlipInput,
        now_ms: i64,
    ) -> Result<PackingSlipDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "packing_slip", "create")?;
        let slip_no = require_non_empty(&input.slip_number, "INVALID_SLIP_NUM", "Slip number", 48)?;
        if input.from_case_no == 0 || input.to_case_no < input.from_case_no || input.items.is_empty()
        {
            return Err(EngineError::Validation {
                code: "INVALID_CASE_RANGE_OR_ITEMS",
                message: "Packing slip requires positive case range and >= 1 packed item".to_string(),
            });
        }
        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &input.fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: input.fulfillment_id.to_string(),
            })?;
        FulfillmentAnomalyService::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;
        if matches!(ful.status, FulfillmentStatus::Canceled | FulfillmentStatus::Delivered) {
            return Err(EngineError::InvalidStateTransition {
                entity: "fulfillment",
                from: ful.status.as_str().to_string(),
                to: "PACKING".to_string(),
            });
        }

        let item_map: BTreeMap<&str, &crate::models::FulfillmentItemDto> =
            ful.items.iter().map(|i| (i.id.as_str(), i)).collect();

        let mut stmts = Vec::new();
        let mut slip_net = 0i64;
        let mut delta_by_item: BTreeMap<&str, i64> = BTreeMap::new();
        for line in &input.items {
            if line.packed_qty <= 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_PACKED_QTY",
                    message: "Packed qty must be positive".to_string(),
                });
            }
            let item = item_map.get(line.fulfillment_item_id.as_str()).ok_or_else(|| {
                EngineError::NotFound {
                    entity: "fulfillment_item".to_string(),
                    id: line.fulfillment_item_id.clone(),
                }
            })?;
            let new_delta = delta_by_item.get(item.id.as_str()).copied().unwrap_or(0) + line.packed_qty;
            if item.packed_quantity + new_delta > item.quantity {
                return Err(EngineError::Validation {
                    code: "OVER_PACKED_ITEM_QTY",
                    message: format!("Cannot pack > ordered quantity for SKU '{}'", item.sku),
                });
            }
            delta_by_item.insert(item.id.as_str(), new_delta);
            slip_net = slip_net.saturating_add(line.net_weight_grams.max(0));
            stmts.push(SqlStmt::new(
                "UPDATE fulfillment_items SET packed_quantity = packed_quantity + ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND packed_quantity + ? <= quantity",
                vec![
                    line.packed_qty.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    item.id.as_str().into(),
                    line.packed_qty.into(),
                ],
            ));
        }

        let all_packed = ful.items.iter().all(|i| {
            let add = delta_by_item.get(i.id.as_str()).copied().unwrap_or(0);
            i.packed_quantity + add >= i.quantity
        });
        let next_status = if all_packed {
            FulfillmentStatus::Packed
        } else {
            FulfillmentStatus::Packing
        };
        let gross = input.gross_weight_grams.unwrap_or(slip_net).max(slip_net);
        let slip_id = PackingSlipId::new();
        let items_s =
            serde_json::to_string(&input.items).map_err(|e| EngineError::Permanent(e.to_string()))?;

        stmts.push(SqlStmt::new(
            "INSERT INTO packing_slips (id, shop_id, fulfillment_id, slip_number, from_case_no, to_case_no, slip_status, net_weight_grams, gross_weight_grams, packed_by, items_json, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, 'SUBMITTED', ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&slip_id).into(),
                (&ctx.shop_id).into(),
                (&ful.id).into(),
                slip_no.into(),
                i64::from(input.from_case_no).into(),
                i64::from(input.to_case_no).into(),
                slip_net.into(),
                gross.into(),
                actor_label_for_audit(&ctx.actor).into(),
                items_s.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        let ful_upd_idx = stmts.len();
        stmts.push(SqlStmt::new(
            "UPDATE fulfillments SET fulfillment_status = ?, packed_by = ?, packed_at_ms = COALESCE(packed_at_ms, ?), version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_status.as_str().into(),
                actor_label_for_audit(&ctx.actor).into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&ful.id).into(),
                ful.version.into(),
            ],
        ));
        stmts.push(occ_abort_fulfillment_stmt());

        let results = if all_packed {
            let ev = DomainEvent::FulfillmentPacked {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                parcel_count: input.to_case_no,
                chargeable_grams: ful.chargeable_grams,
            };
            commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(ev)?, now_ms)
                .await?
        } else {
            store.exec_batch_atomic(stmts).await?
        };
        let upd_rows = results.get(ful_upd_idx).map_or(0, |r| r.rows_affected);
        ensure_occ_updated(upd_rows, "fulfillment", ful.id.as_str())?;

        Ok(PackingSlipDto {
            id: slip_id,
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: ful.id,
            slip_number: input.slip_number,
            from_case_no: input.from_case_no,
            to_case_no: input.to_case_no,
            status: PackingSlipStatus::Submitted,
            net_weight_grams: slip_net,
            gross_weight_grams: gross,
            packed_by: actor_label_for_audit(&ctx.actor),
            items: input.items,
            created_at_ms: now_ms,
        })
    }

    /// Delivery Trip & Batch Manifest parity: enforces single-manifest exclusivity
    /// per fulfillment AND optional dock/vehicle max weight capacity.
    pub async fn create_pickup_manifest(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePickupManifestInput,
        now_ms: i64,
    ) -> Result<PickupManifestDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "pickup_manifest", "create")?;
        if input.fulfillment_ids.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_MANIFEST_FULFILLMENTS",
                message: "PickupManifest requires >= 1 fulfillment".to_string(),
            });
        }
        let mnum = require_non_empty(&input.manifest_number, "INVALID_MANIFEST_NO", "Manifest", 48)?;
        let prov = validate_provider_id(&input.provider_id)?;

        let mut total_wt = 0i64;
        let mut fulfillments = Vec::with_capacity(input.fulfillment_ids.len());
        let mut seen = BTreeSet::new();
        for fid in &input.fulfillment_ids {
            if !seen.insert(fid.as_str().to_string()) {
                continue;
            }
            let f = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fid)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment".into(),
                    id: fid.to_string(),
                })?;
            FulfillmentAnomalyService::enforce_seller_scope(
                "fulfillment",
                f.id.as_str(),
                f.seller_id.as_ref(),
                input.seller_id.as_ref(),
            )?;
            if f.pickup_manifest_id.is_some() {
                return Err(EngineError::Conflict {
                    message: format!("Fulfillment '{}' is already assigned to another manifest", f.id),
                });
            }
            if matches!(f.status, FulfillmentStatus::Canceled) {
                return Err(EngineError::InvalidStateTransition {
                    entity: "fulfillment",
                    from: "CANCELED".into(),
                    to: "MANIFESTED".into(),
                });
            }
            total_wt = total_wt.saturating_add(f.chargeable_grams);
            fulfillments.push(f);
        }

        if let Some(max_w) = input.max_weight_grams
            && total_wt > max_w
        {
            return Err(EngineError::Validation {
                code: "MANIFEST_WEIGHT_EXCEEDS_CAPACITY",
                message: format!("Total weight {total_wt}g exceeds vehicle capacity {max_w}g"),
            });
        }

        let mid = PickupManifestId::new();
        let parcel_count = i64::try_from(fulfillments.len()).unwrap_or(0);
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO pickup_manifests (id, shop_id, seller_id, location_id, provider_id, manifest_number, manifest_status, dock_code, transporter_id, driver_name, driver_phone, vehicle_no, lr_no, max_weight_grams, total_weight_grams, parcel_count, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, 'SCHEDULED', ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&mid).into(),
                (&ctx.shop_id).into(),
                input.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                (&input.location_id).into(),
                prov.into(),
                mnum.into(),
                input.dock_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.transporter_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.driver_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.driver_phone.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.vehicle_no.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                mid.as_str().into(),
                input.max_weight_grams.map(Into::into).unwrap_or(SqlValue::Null),
                total_wt.into(),
                parcel_count.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        let mut extra_events = Vec::new();
        let mut extra_outbox_stmts = Vec::new();
        let mut primary_event: Option<DomainEvent> = None;
        let mut ful_upd_indices = Vec::with_capacity(fulfillments.len());
        for f in &fulfillments {
            ful_upd_indices.push(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE fulfillments SET pickup_manifest_id = ?, fulfillment_status = CASE WHEN fulfillment_status IN ('PENDING','PICKING','PACKING','PACKED') THEN 'MANIFESTED' ELSE fulfillment_status END, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND pickup_manifest_id IS NULL",
                vec![
                    (&mid).into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&f.id).into(),
                    f.version.into(),
                ],
            ));
            stmts.push(occ_abort_fulfillment_stmt());
            let ev = DomainEvent::ShipmentManifested {
                shop_id: ctx.shop_id.clone(),
                manifest_id: mid.clone(),
                fulfillment_id: f.id.clone(),
                awb_number: f.awb_number.clone(),
            };
            if primary_event.is_none() {
                primary_event = Some(ev);
            } else {
                let env = DomainEventEnvelope::new(ev, ctx.event_group_id.clone(), now_ms);
                extra_outbox_stmts.push(env.to_outbox_record(OutboxEventId::new())?.into_insert_stmt());
                extra_events.push(env);
            }
        }
        stmts.extend(extra_outbox_stmts);

        let results = if let Some(pev) = primary_event {
            let r = commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(pev)?, now_ms)
                .await?;
            if !ctx.resiliency.prevent_release_events {
                for env in extra_events {
                    sink.publish(env).await?;
                }
            }
            r
        } else {
            store.exec_batch_atomic(stmts).await?
        };
        for idx in ful_upd_indices {
            ensure_occ_updated(results.get(idx).map_or(0, |r| r.rows_affected), "fulfillment", "manifest_assign")?;
        }

        FulfillmentOpsRepository::find_pickup_manifest(store, &ctx.shop_id, &mid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "pickup_manifest".into(),
                id: mid.to_string(),
            })
    }
}
