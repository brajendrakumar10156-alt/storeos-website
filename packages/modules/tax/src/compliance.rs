//! e-Waybill Validation (`Rule 138`) & TDS/TCS Withholding (`194Q`, `194O`, `206C1H`, IT Act 2025 `393`,
//! Lower Deduction Certificates & proportional Credit-Note Reversal) (`storeos-tax`).

use crate::decoders::opt_text_sql;
use crate::models_gst::IrnStatus;
use crate::models_gst_inputs::{
    CreateEwayBillInput, EwayBillDto, LowerDeductionCertDto, TaxWithholdingEntryDto,
    WithholdingRuleConfig,
};
use crate::repository_gst::GstRepository;
use crate::validators::{mask_tax_identifier, validate_pan_number, validate_pincode_6, validate_rate_ppm};
use crate::withholding_ops::{
    evaluate_and_record_withholding_impl, reverse_withholding_on_credit_note_impl,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    EngineError, EwayBillId, GstCreditNoteId, GstInvoiceId, LowerDeductionCertId, RequestContext,
    SecretString,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

pub struct ComplianceService;

impl ComplianceService {
    pub async fn create_eway_bill(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateEwayBillInput,
        now_ms: i64,
    ) -> Result<EwayBillDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden { resource: "eway_bill".into(), operation: "create".into() });
        }
        guard_write(ctx, &ctx.shop_id, "eway_bill", "create")?;

        let dispatch_pin = validate_pincode_6(&input.dispatch_pincode)?;
        let delivery_pin = validate_pincode_6(&input.delivery_pincode)?;
        if input.distance_km < 0 || (dispatch_pin == delivery_pin && input.distance_km <= 0) {
            return Err(EngineError::Validation {
                code: "EWAY_ZERO_DISTANCE_SAME_PINCODE",
                message: "NIC requires distance_km > 0 when dispatch and delivery pincodes match".to_string(),
            });
        }

        let inv_opt = GstRepository::find_invoice_by_id(store, &ctx.shop_id, &input.gst_invoice_id).await?;
        let Some(inv) = inv_opt else {
            let is_note = store
                .query_one_opt(
                    "SELECT id FROM gst_credit_notes WHERE shop_id = ? AND id = ? LIMIT 1",
                    vec![(&ctx.shop_id).into(), (&input.gst_invoice_id).into()],
                )
                .await?
                .is_some();
            if is_note {
                return Err(EngineError::Validation {
                    code: "EWAY_BY_IRN_FORBIDDEN_FOR_NOTE",
                    message: "NIC Rule 138 prohibits generating e-Waybills by IRN for Credit/Debit Notes".to_string(),
                });
            }
            return Err(EngineError::NotFound { entity: "GstInvoice".into(), id: input.gst_invoice_id.to_string() });
        };

        if inv.status != "ISSUED" {
            return Err(EngineError::InvalidStateTransition { entity: "gst_invoice", from: inv.status, to: "EWAY_BILL".into() });
        }
        if input.generate_by_irn && inv.irn_status != IrnStatus::Generated {
            return Err(EngineError::Validation {
                code: "EWAY_BY_IRN_REQUIRES_GENERATED_IRN",
                message: "Generating e-Waybill by IRN requires an active GENERATED IRN".to_string(),
            });
        }

        let lines = GstRepository::list_invoice_lines(store, &ctx.shop_id, &inv.id).await?;
        if lines.is_empty() || lines.iter().all(|l| l.is_service) {
            return Err(EngineError::Validation {
                code: "EWAY_SERVICES_ONLY_FORBIDDEN",
                message: "Rule 138 prohibits e-Waybills on services-only (99* SAC) supplies".to_string(),
            });
        }

        let transporter_id = input.transporter_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_uppercase);
        if let Some(ref tid) = transporter_id
            && (tid.len() != 15 || !tid.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return Err(EngineError::Validation { code: "INVALID_TRANSPORTER_ID", message: "Transporter ID must be 15 alphanumeric chars".into() });
        }
        let vehicle_no = input.vehicle_no.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_ascii_uppercase);

        let id = EwayBillId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO eway_bills (
                id, shop_id, gst_invoice_id, transaction_type, dispatch_pincode, delivery_pincode,
                distance_km, transporter_id, vehicle_no, ewb_number, ewb_valid_until_ms, status, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, 'DRAFT', ?)",
            vec![
                (&id).into(), (&ctx.shop_id).into(), (&inv.id).into(),
                input.transaction_type.as_str().into(), dispatch_pin.clone().into(),
                delivery_pin.clone().into(), input.distance_km.into(),
                opt_text_sql(transporter_id.as_deref()), opt_text_sql(vehicle_no.as_deref()),
                now_ms.into(),
            ],
        );
        let mutation = OutboxMutation::named("tax.eway.created", json!({ "shop_id": ctx.shop_id, "id": id, "gst_invoice_id": inv.id }));
        commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

        Ok(EwayBillDto {
            id, shop_id: ctx.shop_id.clone(), gst_invoice_id: inv.id,
            transaction_type: input.transaction_type, dispatch_pincode: dispatch_pin,
            delivery_pincode: delivery_pin, distance_km: input.distance_km,
            transporter_id, vehicle_no, ewb_number: None, ewb_valid_until_ms: None,
            status: "DRAFT".to_string(), created_at_ms: now_ms,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_lower_deduction_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, master_key: &SecretString,
        pan_raw: &str, section_code: &str, certificate_no: &str, reduced_rate_ppm: i64,
        limit_minor: i64, valid_from_ms: i64, valid_to_ms: i64, now_ms: i64,
    ) -> Result<LowerDeductionCertDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden { resource: "tax_config".into(), operation: "ldc".into() });
        }
        guard_write(ctx, &ctx.shop_id, "tax_config", "update")?;
        let pan = validate_pan_number(pan_raw)?;
        let sec = require_non_empty(section_code, "INVALID_WHLD_SECTION", "section_code", 24)?.to_ascii_uppercase();
        let cert_no = require_non_empty(certificate_no, "INVALID_LDC_CERT", "certificate_no", 64)?;
        validate_rate_ppm(reduced_rate_ppm)?;
        if limit_minor <= 0 || valid_from_ms > valid_to_ms {
            return Err(EngineError::Validation { code: "INVALID_LDC_PARAMS", message: "LDC requires positive limit_minor and valid_from <= valid_to".into() });
        }

        let sealed = seal_secret_v2(master_key, &format!("ldc:{}:{cert_no}", ctx.shop_id), &SecretString::new(pan.as_str()))?;
        let hmac = compute_hmac_sha256_hex(master_key.expose_secret().as_bytes(), format!("{}|{pan}", ctx.shop_id).as_bytes())?;
        let masked = mask_tax_identifier(&pan);

        let existing = GstRepository::find_ldc_by_pan_hmac(store, &ctx.shop_id, &hmac, &sec, now_ms).await?;
        let (stmt, dto) = if let Some(mut prev) = existing {
            let s = SqlStmt::new(
                "UPDATE lower_deduction_certs
                 SET certificate_no = ?, reduced_rate_ppm = ?, limit_minor = ?, valid_from_ms = ?, valid_to_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![cert_no.clone().into(), reduced_rate_ppm.into(), limit_minor.into(), valid_from_ms.into(), valid_to_ms.into(), (&ctx.shop_id).into(), (&prev.id).into()],
            );
            prev.certificate_no = cert_no; prev.reduced_rate_ppm = reduced_rate_ppm;
            prev.limit_minor = limit_minor; prev.valid_from_ms = valid_from_ms; prev.valid_to_ms = valid_to_ms;
            (s, prev)
        } else {
            let id = LowerDeductionCertId::new();
            let s = SqlStmt::new(
                "INSERT INTO lower_deduction_certs (
                    id, shop_id, pan_number_sealed, pan_number_hmac, pan_number_masked, section_code,
                    certificate_no, reduced_rate_ppm, limit_minor, utilized_minor, valid_from_ms, valid_to_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
                vec![
                    (&id).into(), (&ctx.shop_id).into(), sealed.into(), hmac.into(), masked.clone().into(),
                    sec.clone().into(), cert_no.clone().into(), reduced_rate_ppm.into(),
                    limit_minor.into(), valid_from_ms.into(), valid_to_ms.into(),
                ],
            );
            (s, LowerDeductionCertDto {
                id, shop_id: ctx.shop_id.clone(), pan_number_masked: masked, section_code: sec,
                certificate_no: cert_no, reduced_rate_ppm, limit_minor, utilized_minor: 0, valid_from_ms, valid_to_ms,
            })
        };

        let mutation = OutboxMutation::named("tax.ldc.upserted", json!({ "shop_id": ctx.shop_id, "id": dto.id }));
        commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
        Ok(dto)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_and_record_withholding(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, master_key: &SecretString,
        financial_year: &str, invoice_id: &GstInvoiceId, pan_raw: Option<&str>,
        rule: &WithholdingRuleConfig, now_ms: i64,
    ) -> Result<TaxWithholdingEntryDto, EngineError> {
        evaluate_and_record_withholding_impl(store, sink, ctx, master_key, financial_year, invoice_id, pan_raw, rule, now_ms).await
    }

    pub async fn reverse_withholding_on_credit_note(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        credit_note_id: &GstCreditNoteId, now_ms: i64,
    ) -> Result<Vec<TaxWithholdingEntryDto>, EngineError> {
        reverse_withholding_on_credit_note_impl(store, sink, ctx, credit_note_id, now_ms).await
    }
}
