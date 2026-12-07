//! Encrypted BYO/Partner Carrier Configs, AWB Booking & COD CRF/UTR Settlement.

use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models::{CarrierMode, FulfillmentDto, FulfillmentStatus};
use crate::models_inputs::{
    BookCarrierAwbInput, ReconcileCodRemittanceInput, RegisterCarrierConfigInput,
};
use crate::models_logistics::{CarrierConfigSummaryDto, CodRemittanceBatchDto};
use crate::provider_traits::CarrierSecurityCoordinator;
use crate::repository::FulfillmentCatalogRepository;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::validators::{
    validate_awb, validate_provider_id, validate_safe_paise, validate_volumetric_divisor,
};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CarrierConfigId, CodRemittanceBatchId, EngineError, RequestContext, SecretString, SellerId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_write, require_non_empty, OutboxMutation,
};

pub struct IndiaLogisticsOpsService;

impl IndiaLogisticsOpsService {
    /// Registers BYO / Partner courier credentials sealed under the tenant's per-shop DEK (`AES-256-GCM`).
    pub async fn register_carrier_config(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        master_kek: &SecretString,
        sealed_tenant_dek: &str,
        input: RegisterCarrierConfigInput,
        now_ms: i64,
    ) -> Result<CarrierConfigSummaryDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "carrier_config", "create")?;
        let provider_id = validate_provider_id(&input.provider_id)?;
        let vol_div = validate_volumetric_divisor(input.default_volumetric_divisor)?;
        let endpoint = CarrierSecurityCoordinator::validate_custom_provider_endpoint(
            &provider_id,
            input.endpoint_url.as_deref(),
        )?;

        if matches!(input.mode, CarrierMode::Byo) && input.raw_credentials_json.is_none() {
            return Err(EngineError::Validation {
                code: "BYO_CREDENTIALS_REQUIRED",
                message: "BYO carrier mode requires raw_credentials_json to be sealed".to_string(),
            });
        }

        let cid = CarrierConfigId::new();
        let sealed_creds = input
            .raw_credentials_json
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|plain| {
                CarrierSecurityCoordinator::seal_carrier_secret(
                    master_kek,
                    sealed_tenant_dek,
                    &ctx.shop_id,
                    &cid,
                    "creds",
                    plain,
                )
            })
            .transpose()?;

        let sealed_wh = input
            .raw_webhook_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|plain| {
                CarrierSecurityCoordinator::seal_carrier_secret(
                    master_kek,
                    sealed_tenant_dek,
                    &ctx.shop_id,
                    &cid,
                    "whsec",
                    plain,
                )
            })
            .transpose()?;

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO carrier_configs (id, shop_id, seller_id, mode, provider_id, partner_sub_account_id, sealed_credentials, sealed_webhook_secret, endpoint_url, is_active, priority_rank, default_volumetric_divisor, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&cid).into(),
                    (&ctx.shop_id).into(),
                    input.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.mode.to_string().into(),
                    provider_id.into(),
                    input.partner_sub_account_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    sealed_creds.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    sealed_wh.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    endpoint.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    i64::from(input.priority_rank).into(),
                    vol_div.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        let list =
            FulfillmentCatalogRepository::list_carrier_config_summaries(store, &ctx.shop_id).await?;
        list.into_iter()
            .find(|c| c.id == cid)
            .ok_or_else(|| EngineError::NotFound {
                entity: "carrier_config".into(),
                id: cid.to_string(),
            })
    }

    pub async fn book_carrier_awb(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: BookCarrierAwbInput,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        Self::book_carrier_awb_for_seller(store, ctx, None, input, now_ms).await
    }

    pub async fn book_carrier_awb_for_seller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        input: BookCarrierAwbInput,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "shipment", "create")?;
        validate_safe_paise(input.freight_cost_minor, "INVALID_FREIGHT_COST")?;
        validate_safe_paise(input.platform_fee_minor, "INVALID_PLATFORM_FEE")?;

        let ful =
            FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &input.fulfillment_id)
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

        let awb = match input.awb_number {
            Some(ref a) => validate_awb(a)?,
            None => ful.awb_number.clone().ok_or_else(|| EngineError::Validation {
                code: "AWB_REQUIRED",
                message: "AWB number is required to book shipment".to_string(),
            })?,
        };

        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE fulfillments SET awb_number = ?, carrier_name = COALESCE(?, carrier_name), freight_cost_minor = ?, platform_fee_minor = ?, ewb_number = COALESCE(?, ewb_number), eway_status = COALESCE(?, eway_status), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    awb.into(),
                    input.carrier_name.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.freight_cost_minor.into(),
                    input.platform_fee_minor.into(),
                    input.ewb_number.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.eway_status.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;

        FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &ful.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: ful.id.to_string(),
            })
    }

    /// Reconciles courier COD Remittance Files (CRF + bank UTR) back to delivered COD shipments.
    pub async fn reconcile_cod_remittance(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ReconcileCodRemittanceInput,
        now_ms: i64,
    ) -> Result<CodRemittanceBatchDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "cod_remittance", "create")?;
        if input.fulfillment_ids.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_CRF_FULFILLMENTS",
                message: "COD remittance batch requires >= 1 fulfillment".to_string(),
            });
        }
        let prov = validate_provider_id(&input.provider_id)?;
        let crf = require_non_empty(&input.crf_id, "INVALID_CRF_ID", "CRF ID", 64)?;
        let utr = require_non_empty(&input.bank_utr, "INVALID_BANK_UTR", "Bank UTR", 64)?;

        validate_safe_paise(input.gross_cod_minor, "INVALID_GROSS_COD")?;
        validate_safe_paise(input.freight_deducted_minor, "INVALID_FREIGHT_DEDUCT")?;
        validate_safe_paise(input.cod_fee_deducted_minor, "INVALID_COD_FEE_DEDUCT")?;
        validate_safe_paise(input.rto_charge_deducted_minor, "INVALID_RTO_DEDUCT")?;
        validate_safe_paise(input.net_remitted_minor, "INVALID_NET_REMITTED")?;

        let deductions = input
            .freight_deducted_minor
            .0
            .checked_add(input.cod_fee_deducted_minor.0)
            .and_then(|v| v.checked_add(input.rto_charge_deducted_minor.0))
            .ok_or(EngineError::MathOverflow)?;
        if input.gross_cod_minor.0 - deductions != input.net_remitted_minor.0 {
            return Err(EngineError::Validation {
                code: "CRF_REMITTANCE_MATH_MISMATCH",
                message: "net_remitted_minor must equal gross_cod_minor - deductions".to_string(),
            });
        }

        let bid = CodRemittanceBatchId::new();
        let f_ids: Vec<&str> = input.fulfillment_ids.iter().map(|id| id.as_str()).collect();
        let ids_json =
            serde_json::to_string(&f_ids).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO cod_remittance_batches (id, shop_id, provider_id, crf_id, bank_utr, remitted_at_ms, gross_cod_minor, freight_deducted_minor, cod_fee_deducted_minor, rto_charge_deducted_minor, net_remitted_minor, fulfillment_ids_json, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&bid).into(),
                (&ctx.shop_id).into(),
                prov.clone().into(),
                crf.clone().into(),
                utr.clone().into(),
                input.remitted_at_ms.into(),
                input.gross_cod_minor.into(),
                input.freight_deducted_minor.into(),
                input.cod_fee_deducted_minor.into(),
                input.rto_charge_deducted_minor.into(),
                input.net_remitted_minor.into(),
                ids_json.into(),
                now_ms.into(),
            ],
        )];

        let mut ful_upd_indices = Vec::with_capacity(input.fulfillment_ids.len());
        for fid in &input.fulfillment_ids {
            let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fid)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment".into(),
                    id: fid.to_string(),
                })?;
            if !matches!(ful.status, FulfillmentStatus::Delivered | FulfillmentStatus::RtoDelivered) {
                return Err(EngineError::Validation {
                    code: "CRF_REQUIRES_TERMINAL_DELIVERY",
                    message: format!("Fulfillment '{}' is not yet delivered", ful.id),
                });
            }
            ful_upd_indices.push(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE fulfillments SET crf_batch_id = ?, crf_id = ?, bank_utr = ?, cod_remitted_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    (&bid).into(),
                    crf.clone().into(),
                    utr.clone().into(),
                    input.remitted_at_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ));
            stmts.push(occ_abort_fulfillment_stmt());
        }

        let ev = DomainEvent::CodRemittanceReconciled {
            shop_id: ctx.shop_id.clone(),
            batch_id: bid.clone(),
            crf_id: crf,
            net_remitted_minor: input.net_remitted_minor,
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(ev)?,
            now_ms,
        )
        .await?;
        for idx in ful_upd_indices {
            ensure_occ_updated(res.get(idx).map_or(0, |r| r.rows_affected), "fulfillment", "crf_settle")?;
        }

        Ok(CodRemittanceBatchDto {
            id: bid,
            shop_id: ctx.shop_id.clone(),
            provider_id: prov,
            crf_id: input.crf_id,
            bank_utr: input.bank_utr,
            remitted_at_ms: input.remitted_at_ms,
            gross_cod_minor: input.gross_cod_minor,
            freight_deducted_minor: input.freight_deducted_minor,
            cod_fee_deducted_minor: input.cod_fee_deducted_minor,
            rto_charge_deducted_minor: input.rto_charge_deducted_minor,
            net_remitted_minor: input.net_remitted_minor,
            fulfillment_ids: input.fulfillment_ids,
        })
    }
}
