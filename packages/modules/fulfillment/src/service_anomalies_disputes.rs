//! RVP QC wrong-return disputes, resolution & pre-delivery COD -> UPI swap sync (`storeos-fulfillment`).

use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models_tracking_v2::{
    FulfillmentV2MetaDto, ResolveRvpDisputeInput, RvpDisputeInput, RvpDisputeStatus,
};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::validators::validate_carrier_endpoint_url;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, FulfillmentId, Paise, RequestContext, D1_MAX_SAFE_INT,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_write, require_non_empty, OutboxMutation,
};

impl FulfillmentAnomalyService {
    pub async fn submit_rvp_dispute(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RvpDisputeInput,
        now_ms: i64,
    ) -> Result<FulfillmentV2MetaDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(
            store,
            &ctx.shop_id,
            &input.fulfillment_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment".into(),
            id: input.fulfillment_id.to_string(),
        })?;
        Self::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            input.caller_seller_id.as_ref(),
        )?;
        if !ful.is_return {
            return Err(EngineError::Validation {
                code: "NOT_RETURN_SHIPMENT",
                message: "RVP dispute applies only to return shipments".to_string(),
            });
        }
        let reason = require_non_empty(&input.reason, "EMPTY_DISPUTE_REASON", "Dispute reason", 512)?;
        if let Some(ref url) = input.evidence_url {
            validate_carrier_endpoint_url(url)?;
        }
        let meta = FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(
            store, &ctx.shop_id, &ful.id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment".into(),
            id: ful.id.to_string(),
        })?;
        if meta.rvp_dispute_status != RvpDisputeStatus::Open {
            return Err(EngineError::InvalidStateTransition {
                entity: "rvp_dispute",
                from: meta.rvp_dispute_status.to_string(),
                to: RvpDisputeStatus::Disputed.to_string(),
            });
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE fulfillments SET rvp_dispute_status = 'DISPUTED', rvp_dispute_reason = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![
                        reason.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&ful.id).into(),
                        ful.version.into(),
                    ],
                ),
                occ_abort_fulfillment_stmt(),
            ],
            OutboxMutation::from_event(DomainEvent::RvpQcRecorded {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                qc_passed: false,
                qc_failure_reason: Some(input.reason),
            })?,
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(store, &ctx.shop_id, &ful.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: ful.id.to_string(),
            })
    }

    pub async fn resolve_rvp_dispute(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ResolveRvpDisputeInput,
        seller_payout_minor: Option<Paise>,
        now_ms: i64,
    ) -> Result<FulfillmentV2MetaDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "fulfillment", "update")?;
        if !matches!(
            input.decision,
            RvpDisputeStatus::ResolvedMerchantFavor | RvpDisputeStatus::ResolvedCourierFavor
        ) {
            return Err(EngineError::Validation {
                code: "INVALID_DISPUTE_DECISION",
                message: "Resolution decision must be RESOLVED_MERCHANT_FAVOR or RESOLVED_COURIER_FAVOR".to_string(),
            });
        }
        let note = require_non_empty(&input.resolution_note, "EMPTY_RESOLUTION_NOTE", "Note", 512)?;
        let payout = seller_payout_minor.unwrap_or(Paise(0)).0;
        if !(0..=D1_MAX_SAFE_INT).contains(&payout) {
            return Err(EngineError::Validation {
                code: "INVALID_SELLER_PAYOUT",
                message: "Seller payout out of safe range".to_string(),
            });
        }
        let ful = FulfillmentOpsRepository::find_fulfillment(
            store,
            &ctx.shop_id,
            &input.fulfillment_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment".into(),
            id: input.fulfillment_id.to_string(),
        })?;
        let stmts = vec![
            SqlStmt::new(
                "UPDATE fulfillments SET rvp_dispute_status = ?, rvp_dispute_reason = ?, seller_payout_minor = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    input.decision.to_string().into(),
                    note.clone().into(),
                    payout.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ),
            occ_abort_fulfillment_stmt(),
            SqlStmt::new(
                "UPDATE scan_anomalies SET status = 'RESOLVED', resolved_by = ?, resolved_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND fulfillment_id = ? AND anomaly_kind = 'RVP_QC_FAILED' AND status != 'RESOLVED'",
                vec![
                    "admin".into(),
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                ],
            ),
        ];
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(DomainEvent::RvpQcRecorded {
                shop_id: ctx.shop_id.clone(),
                fulfillment_id: ful.id.clone(),
                qc_passed: input.decision == RvpDisputeStatus::ResolvedCourierFavor,
                qc_failure_reason: Some(note),
            })?,
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(store, &ctx.shop_id, &ful.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: ful.id.to_string(),
            })
    }

    pub async fn sync_cod_swapped_to_upi(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        fulfillment_id: &FulfillmentId,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "update")?;
        let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fulfillment_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fulfillment_id.to_string(),
            })?;
        if ful.collectable_cod_minor.0 == 0 {
            return Ok(false);
        }
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE fulfillments SET collectable_cod_minor = 0, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&ful.id).into(), ful.version.into()],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        Ok(true)
    }
}
