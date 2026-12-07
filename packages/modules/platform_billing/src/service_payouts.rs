//! `194-O` / `206AA` TDS Payout Batch Creation, LDC OCC Utilization & Atomic Restoration
//! on Failed Batches, `UNRESOLVED` Double-Pay Lock & Standalone Partner Receivable Isolation.

use crate::engine_fees_tds::compute_tds_with_ldc;
use crate::inputs::{CreatePayoutBatchInput, RecordPayoutOutcomeInput, RegisterLdcInput};
use crate::models::{PlatformLedgerStatus, PlatformPayoutStatus};
use crate::models_ledger::{PlatformLowerDeductionCertDto, PlatformPayoutBatchDto};
use crate::repository::PlatformBillingRepository;
use crate::repository_ledger::PlatformLedgerRepository;
use crate::repository_payouts::PlatformPayoutRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, commit_pb_statements, guard_operator_write, make_audit_event,
};
use crate::validators::{validate_ldc_fy, validate_payout_transition};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::types::{
    EngineError, Paise, PlatformLdcId, PlatformPayoutBatchId, RequestContext,
};
use storeos_mod_common::{compute_india_fy_label, require_non_empty, IST_OFFSET_SECS};

pub async fn register_ldc(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RegisterLdcInput,
    now_ms: i64,
) -> Result<PlatformLowerDeductionCertDto, EngineError> {
    guard_operator_write(ctx, "platform_partner", "create")?;
    let fy_label = validate_ldc_fy(&input.fy_label)?;
    let cert_no = require_non_empty(&input.certificate_no, "INVALID_LDC_NO", "Certificate no", 64)?
        .to_ascii_uppercase();
    let tds_sec = require_non_empty(&input.tds_section, "INVALID_TDS_SEC", "TDS section", 24)?;
    input.limit_minor.validate_d1_safe()?;
    if input.limit_minor.0 <= 0 || input.valid_until_ms < input.valid_from_ms {
        return Err(EngineError::Validation {
            code: "INVALID_LDC_BOUNDS",
            message: "LDC limit_minor must be > 0 and valid_until_ms >= valid_from_ms".into(),
        });
    }
    if input.concessional_rate_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_LDC_RATE",
            message: "concessional_rate_bps must be <= 10000".into(),
        });
    }

    let cert = PlatformLowerDeductionCertDto {
        id: PlatformLdcId::new(),
        partner_id: input.partner_id,
        fy_label,
        certificate_no: cert_no,
        tds_section: tds_sec,
        concessional_rate_bps: input.concessional_rate_bps,
        limit_minor: input.limit_minor,
        utilized_minor: Paise::ZERO,
        valid_from_ms: input.valid_from_ms,
        valid_until_ms: input.valid_until_ms,
        version: 1,
    };
    let stmt = PlatformPayoutRepository::insert_ldc_stmt(&cert);
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        ("platform_billing.ldc_registered", json!({ "ldc_id": cert.id })),
        now_ms,
    )
    .await?;
    Ok(cert)
}

pub async fn create_payout_batch(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreatePayoutBatchInput,
    now_ms: i64,
) -> Result<PlatformPayoutBatchDto, EngineError> {
    guard_operator_write(ctx, "platform_payout", "create")?;
    if let Some(existing) =
        PlatformPayoutRepository::find_payout_batch_by_idem(store, &input.idempotency_key).await?
    {
        return Ok(existing);
    }
    if PlatformPayoutRepository::has_unresolved_payout_batch(store, &input.partner_id).await? {
        return Err(EngineError::Conflict {
            message: "PAYOUT_BATCH_UNRESOLVED: resolve pending UNRESOLVED batch before initiating another payout".to_string(),
        });
    }

    let partner = PlatformLedgerRepository::find_partner_by_id(store, &input.partner_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_partner".to_string(),
            id: input.partner_id.to_string(),
        })?;
    let pending = PlatformLedgerRepository::list_pending_partner_entries(
        store,
        &input.partner_id,
        input.currency_code,
    )
    .await?;
    if pending.is_empty() {
        return Err(EngineError::Validation {
            code: "NO_PENDING_PARTNER_EARNINGS",
            message: "No pending partner ledger entries found to settle".to_string(),
        });
    }

    let mut gross_positive: i64 = 0;
    let mut reversals: i64 = 0;
    let mut fee_tax_total: i64 = 0;
    for entry in &pending {
        if entry.partner_share_minor >= 0 {
            gross_positive = gross_positive
                .checked_add(entry.partner_share_minor)
                .ok_or(EngineError::MathOverflow)?;
        } else {
            reversals = reversals
                .checked_add(entry.partner_share_minor.checked_abs().ok_or(EngineError::MathOverflow)?)
                .ok_or(EngineError::MathOverflow)?;
        }
        fee_tax_total = fee_tax_total
            .checked_add(entry.fee_tax_minor.max(0))
            .ok_or(EngineError::MathOverflow)?;
    }
    let carried_receivable = partner.receivable_balance_minor.0;
    let net_before_tax = gross_positive
        .checked_sub(reversals)
        .and_then(|v| v.checked_sub(carried_receivable))
        .ok_or(EngineError::MathOverflow)?;

    let fy_label = compute_india_fy_label(now_ms, IST_OFFSET_SECS)?;
    let batch_id = PlatformPayoutBatchId::new();

    // Standalone vs Merchant negative receivable carry-forward
    if net_before_tax < 0 {
        let deficit = Paise(net_before_tax.checked_abs().ok_or(EngineError::MathOverflow)?);
        let batch = PlatformPayoutBatchDto {
            id: batch_id.clone(),
            partner_id: partner.id.clone(),
            shop_id: partner.shop_id.clone(),
            fy_label,
            currency_code: input.currency_code,
            gross_share_minor: Paise(gross_positive),
            reversal_offset_minor: Paise(reversals),
            fee_tax_deducted_minor: Paise::ZERO,
            tds_minor: Paise::ZERO,
            ldc_id: None,
            ldc_utilized_minor: Paise::ZERO,
            net_payout_minor: Paise::ZERO,
            receivable_carried_minor: deficit,
            status: PlatformPayoutStatus::Paid,
            provider_payout_ref: None,
            utr_reference: Some("RECEIVABLE_CARRY".to_string()),
            idempotency_key: input.idempotency_key,
            error_message: None,
            version: 1,
            created_at_ms: now_ms,
            settled_at_ms: Some(now_ms),
        };
        let mut stmts = vec![
            PlatformPayoutRepository::insert_payout_batch_stmt(&batch),
            PlatformLedgerRepository::batch_pending_partner_entries_stmt(
                &partner.id,
                input.currency_code,
                &batch_id,
            ),
            PlatformLedgerRepository::update_batch_entries_status_stmt(
                &batch_id,
                PlatformLedgerStatus::Paid,
            ),
        ];
        if let Some(ref sid) = partner.shop_id
            && let Some(mut sub) =
                PlatformSubscriptionRepository::find_subscription_by_shop(store, sid).await?
        {
            let sv = sub.version;
            sub.receivable_balance_minor = Paise(
                sub.receivable_balance_minor
                    .0
                    .checked_add(deficit.0)
                    .ok_or(EngineError::MathOverflow)?,
            );
            sub.updated_at_ms = now_ms;
            stmts.push(PlatformSubscriptionRepository::update_subscription_stmt(&sub, sv)?);
            stmts.push(PlatformLedgerRepository::update_partner_receivable_stmt(
                &partner.id,
                Paise::ZERO,
                partner.version,
                now_ms,
            ));
        } else {
            stmts.push(PlatformLedgerRepository::update_partner_receivable_stmt(
                &partner.id,
                deficit,
                partner.version,
                now_ms,
            ));
        }
        commit_pb_named_mutation(
            store,
            sink,
            ctx,
            stmts,
            None,
            ("platform_billing.payout_receivable_carried", json!({ "batch_id": batch.id, "deficit": deficit.0 })),
            now_ms,
        )
        .await?;
        return Ok(batch);
    }

    if net_before_tax == 0
        || (input.apply_min_threshold && net_before_tax < partner.min_payout_minor.0)
    {
        return Err(EngineError::Validation {
            code: "PAYOUT_BELOW_MIN_THRESHOLD",
            message: format!(
                "Net share {net_before_tax} below partner minimum {}",
                partner.min_payout_minor.0
            ),
        });
    }

    let ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    let active_ldc = PlatformPayoutRepository::find_active_ldc_for_partner(
        store,
        &partner.id,
        &fy_label,
        now_ms,
    )
    .await?;
    let tds = compute_tds_with_ldc(
        Paise(net_before_tax),
        input.fy_cumulative_paid_before_minor,
        ctrl.default_tds_fy_threshold_minor,
        partner.pan_masked.is_some(),
        partner.tds_rate_bps,
        partner.no_pan_tds_rate_bps,
        active_ldc.as_ref(),
        now_ms,
    )?;
    let fee_tax_deducted = if input.deduct_fee_tax { fee_tax_total } else { 0 };
    let net_payout = net_before_tax
        .saturating_sub(tds.tds_minor.0)
        .saturating_sub(fee_tax_deducted)
        .max(0);

    let batch = PlatformPayoutBatchDto {
        id: batch_id.clone(),
        partner_id: partner.id.clone(),
        shop_id: partner.shop_id.clone(),
        fy_label,
        currency_code: input.currency_code,
        gross_share_minor: Paise(net_before_tax),
        reversal_offset_minor: Paise(reversals),
        fee_tax_deducted_minor: Paise(fee_tax_deducted),
        tds_minor: tds.tds_minor,
        ldc_id: tds.ldc_id.clone(),
        ldc_utilized_minor: tds.ldc_utilized_delta_minor,
        net_payout_minor: Paise(net_payout),
        receivable_carried_minor: Paise::ZERO,
        status: PlatformPayoutStatus::Processing,
        provider_payout_ref: None,
        utr_reference: None,
        idempotency_key: input.idempotency_key,
        error_message: None,
        version: 1,
        created_at_ms: now_ms,
        settled_at_ms: None,
    };

    let mut stmts = vec![
        PlatformPayoutRepository::insert_payout_batch_stmt(&batch),
        PlatformLedgerRepository::batch_pending_partner_entries_stmt(
            &partner.id,
            input.currency_code,
            &batch_id,
        ),
    ];
    if let (Some(lid), Some(cert)) = (&tds.ldc_id, &active_ldc)
        && tds.ldc_utilized_delta_minor.0 > 0
    {
        stmts.push(PlatformPayoutRepository::utilize_ldc_stmt(
            lid,
            tds.ldc_utilized_delta_minor,
            cert.version,
        ));
    }
    if carried_receivable > 0 {
        stmts.push(PlatformLedgerRepository::update_partner_receivable_stmt(
            &partner.id,
            Paise::ZERO,
            partner.version,
            now_ms,
        ));
    }

    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        stmts,
        None,
        ("platform_billing.payout_batch_created", json!({ "batch_id": batch.id, "net_minor": net_payout })),
        now_ms,
    )
    .await?;
    Ok(batch)
}

pub async fn record_payout_outcome(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RecordPayoutOutcomeInput,
    now_ms: i64,
) -> Result<PlatformPayoutBatchDto, EngineError> {
    guard_operator_write(ctx, "platform_payout", "update")?;
    let mut batch = PlatformPayoutRepository::find_payout_batch_by_id(store, &input.batch_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_payout_batch".to_string(),
            id: input.batch_id.to_string(),
        })?;
    if batch.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: "Payout batch version mismatch".to_string(),
        });
    }
    validate_payout_transition(batch.status, input.outcome)?;

    batch.status = input.outcome;
    batch.provider_payout_ref = input.provider_payout_ref.or(batch.provider_payout_ref);
    batch.utr_reference = input.utr_reference.or(batch.utr_reference);
    batch.error_message = input.error_message;
    if input.outcome == PlatformPayoutStatus::Paid {
        batch.settled_at_ms = Some(now_ms);
    }

    let mut stmts = vec![PlatformPayoutRepository::update_payout_batch_outcome_stmt(
        &batch,
        input.expected_version,
    )];

    match input.outcome {
        PlatformPayoutStatus::Paid => {
            stmts.push(PlatformLedgerRepository::update_batch_entries_status_stmt(
                &batch.id,
                PlatformLedgerStatus::Paid,
            ));
            let audit = make_audit_event(
                ctx,
                &ctx.shop_id,
                "platform_payout.settled",
                format!("Settled payout batch {} ({} net)", batch.id, batch.net_payout_minor.0),
                json!({ "batch_id": batch.id, "tds_minor": batch.tds_minor.0 }),
                now_ms,
            );
            commit_pb_statements(
                store,
                sink,
                ctx,
                stmts,
                Some(audit),
                PlatformBillingEvent::PayoutSettled {
                    partner_id: batch.partner_id.clone(),
                    batch_id: batch.id.clone(),
                    net_payout_minor: batch.net_payout_minor,
                    tds_minor: batch.tds_minor,
                },
                now_ms,
            )
            .await?;
        }
        PlatformPayoutStatus::Unresolved => {
            stmts.push(PlatformLedgerRepository::update_batch_entries_status_stmt(
                &batch.id,
                PlatformLedgerStatus::Unresolved,
            ));
            commit_pb_named_mutation(
                store,
                sink,
                ctx,
                stmts,
                None,
                ("platform_billing.payout_unresolved", json!({ "batch_id": batch.id })),
                now_ms,
            )
            .await?;
        }
        PlatformPayoutStatus::Failed => {
            stmts.push(PlatformLedgerRepository::release_batch_entries_to_pending_stmt(&batch.id));
            if let Some(ref lid) = batch.ldc_id
                && batch.ldc_utilized_minor.0 > 0
                && let Some(cert) = PlatformPayoutRepository::find_ldc_by_id(store, lid).await?
            {
                stmts.push(PlatformPayoutRepository::restore_ldc_stmt(
                    lid,
                    batch.ldc_utilized_minor,
                    cert.version,
                ));
            }
            commit_pb_named_mutation(
                store,
                sink,
                ctx,
                stmts,
                None,
                ("platform_billing.payout_failed_restored", json!({ "batch_id": batch.id })),
                now_ms,
            )
            .await?;
        }
        PlatformPayoutStatus::Processing => {}
    }

    PlatformPayoutRepository::find_payout_batch_by_id(store, &batch.id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_payout_batch".into(),
            id: batch.id.to_string(),
        })
}
