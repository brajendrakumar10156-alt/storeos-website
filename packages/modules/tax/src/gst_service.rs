//! Authoritative India `TaxConfig`, multi-branch/seller `TaxGstinProfile` & immutable `GstInvoice` service (`storeos-tax`).

use crate::decoders::opt_text_sql;
use crate::engine_calc::add_i64;
use crate::engine_gst::calculate_indian_gst_document;
use crate::gst_config_ops::{save_tax_config_impl, upsert_gstin_profile_impl};
use crate::gst_credit_note_ops::issue_credit_or_debit_note_impl;
use crate::models_gst::{
    GstCreditNoteDto, GstInvoiceDto, GstInvoiceLineDto, IrnStatus, PartyAddressSnapshot,
    TaxConfigDto, TaxGstinProfileDto,
};
use crate::models_gst_inputs::{
    GenerateGstInvoiceInput, IssueCreditOrDebitNoteInput, SaveTaxConfigInput,
    UpsertGstinProfileInput,
};
use crate::repository_gst::GstRepository;
use crate::validators::{mask_tax_identifier, validate_doc_number_rule46b};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, GstInvoiceId, GstInvoiceLineId, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

const EINVOICE_CANCEL_WINDOW_MS: i64 = 86_400_000;

pub struct GstService;

impl GstService {
    pub async fn save_tax_config(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: SaveTaxConfigInput, now_ms: i64,
    ) -> Result<TaxConfigDto, EngineError> {
        save_tax_config_impl(store, sink, ctx, input, now_ms).await
    }

    pub async fn upsert_gstin_profile(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: UpsertGstinProfileInput, now_ms: i64,
    ) -> Result<TaxGstinProfileDto, EngineError> {
        upsert_gstin_profile_impl(store, sink, ctx, input, now_ms).await
    }

    pub async fn generate_gst_invoice(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: GenerateGstInvoiceInput,
        now_ms: i64,
    ) -> Result<(GstInvoiceDto, Vec<GstInvoiceLineDto>), EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden { resource: "gst_invoice".to_string(), operation: "create".to_string() });
        }
        guard_write(ctx, &ctx.shop_id, "gst_invoice", "create")?;
        let config = GstRepository::find_tax_config(store, &ctx.shop_id).await?
            .ok_or_else(|| EngineError::Validation { code: "MISSING_TAX_CONFIG", message: "Configure tax_configs before issuing GST invoices".to_string() })?;
        let mut profile = GstRepository::find_gstin_profile_by_id(store, &ctx.shop_id, &input.gstin_profile_id).await?
            .ok_or_else(|| EngineError::NotFound { entity: "TaxGstinProfile".to_string(), id: input.gstin_profile_id.to_string() })?;
        if !profile.is_active {
            return Err(EngineError::InvalidStateTransition { entity: "tax_gstin_profile", from: "INACTIVE".into(), to: "ISSUED".into() });
        }

        let seller_key = profile.seller_id.as_ref().map(|s| s.as_str()).unwrap_or("");
        if store.query_one_opt(
            "SELECT id FROM gst_invoices WHERE shop_id = ? AND order_id = ? AND COALESCE(seller_id, '') = ? AND seller_state_code = ? AND COALESCE(seller_gstin, '') = ? AND status = 'ISSUED' LIMIT 1",
            vec![(&ctx.shop_id).into(), (&input.order_id).into(), seller_key.into(), profile.state_code.clone().into(), profile.gstin.clone().into()],
        ).await?.is_some() {
            return Err(EngineError::Conflict { message: "Active GST invoice already exists for this order & GSTIN scope".to_string() });
        }

        let doc = calculate_indian_gst_document(&config, &profile, &input, now_ms)?;
        if config.require_verified_gstin
            && doc.buyer_gst_category.requires_gstin()
            && let Some(ref bgstin) = doc.buyer_gstin
        {
            let masked = mask_tax_identifier(bgstin);
            let bstate = bgstin.get(..2).unwrap_or("");
            if store.query_one_opt(
                "SELECT id FROM tax_identifiers WHERE shop_id = ? AND identifier_kind IN ('GSTIN', 'UIN') AND value_masked = ? AND COALESCE(state_code, ?) = ? AND verification_status = 'VERIFIED' LIMIT 1",
                vec![(&ctx.shop_id).into(), masked.into(), bstate.into(), bstate.into()],
            ).await?.is_none() {
                return Err(EngineError::Validation {
                    code: "BUYER_GSTIN_NOT_VERIFIED",
                    message: "Verified buyer GSTIN is required in tax_identifiers before invoicing".to_string(),
                });
            }
        }
        let expected_prof_ver = profile.version;
        let seq = profile.next_invoice_seq;
        profile.next_invoice_seq = add_i64(seq, 1)?;
        profile.version = add_i64(expected_prof_ver, 1)?;

        let invoice_number = match input.invoice_number_override {
            Some(ov) => validate_doc_number_rule46b(&ov)?,
            None => {
                let short_fy = profile.fiscal_year.get(2..7).unwrap_or(&profile.fiscal_year);
                validate_doc_number_rule46b(&format!("{}/{short_fy}/{seq:04}", profile.invoice_prefix))?
            }
        };

        let seller_snapshot = PartyAddressSnapshot {
            legal_name: profile.legal_name.clone(), trade_name: profile.trade_name.clone(),
            gstin: Some(profile.gstin.clone()), state_code: profile.state_code.clone(),
            address_line_1: profile.address_line_1.clone(), address_line_2: profile.address_line_2.clone(),
            city: profile.city.clone(), pincode: profile.pincode.clone(), country_code: "IN".to_string(),
        };
        let inv_id = GstInvoiceId::new();
        let irn_status = if doc.requires_einvoice { IrnStatus::Pending } else { IrnStatus::NotApplicable };
        let seller_snap_json = serde_json::to_string(&seller_snapshot).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let buyer_snap_json = serde_json::to_string(&input.buyer_snapshot).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let disp_json = input.dispatch_snapshot.as_ref().map(serde_json::to_string).transpose().map_err(|e| EngineError::Permanent(e.to_string()))?;
        let ship_json = input.ship_snapshot.as_ref().map(serde_json::to_string).transpose().map_err(|e| EngineError::Permanent(e.to_string()))?;
        let hsn_json = serde_json::to_string(&doc.hsn_summary).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![
            SqlStmt::new(
                "UPDATE tax_gstin_profiles SET next_invoice_seq = ?, version = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ?",
                vec![profile.next_invoice_seq.into(), profile.version.into(), now_ms.into(), (&ctx.shop_id).into(), (&profile.id).into(), expected_prof_ver.into()],
            ),
            SqlStmt::new(
                "INSERT INTO gst_invoices (
                    id, shop_id, order_id, gstin_profile_id, seller_id, fiscal_year, invoice_number,
                    document_kind, supply_type, gst_mode, gstr_section, is_reverse_charge, is_lut_wop,
                    seller_gstin, seller_state_code, buyer_gstin, buyer_pan_number_masked, buyer_state_code,
                    buyer_gst_category, seller_snapshot_json, buyer_snapshot_json, dispatch_snapshot_json,
                    ship_snapshot_json, export_snapshot_json, taxable_minor, cgst_minor, sgst_minor, igst_minor,
                    cess_minor, tcs_minor, tds_minor, round_off_minor, total_minor, requires_eway_bill,
                    requires_einvoice, irn_status, hsn_summary_json, upi_qr_payload, is_frozen, status, issued_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, (SELECT CASE WHEN changes() = 1 THEN state_code ELSE NULL END FROM tax_gstin_profiles WHERE shop_id = ? AND id = ?), ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, 0, 0, ?, ?, ?, ?, ?, ?, ?, 1, 'ISSUED', ?)",
                vec![
                    (&inv_id).into(), (&ctx.shop_id).into(), (&input.order_id).into(), (&profile.id).into(),
                    profile.seller_id.as_ref().map_or(SqlValue::Null, Into::into), profile.fiscal_year.clone().into(),
                    invoice_number.clone().into(), doc.document_kind.as_str().into(), doc.supply_type.as_str().into(),
                    doc.gst_mode.as_str().into(), doc.gstr_section.as_str().into(), i64::from(doc.is_reverse_charge).into(),
                    i64::from(doc.is_lut_wop).into(), opt_text_sql(doc.seller_gstin.as_deref()),
                    (&ctx.shop_id).into(), (&profile.id).into(),
                    opt_text_sql(doc.buyer_gstin.as_deref()), opt_text_sql(doc.buyer_pan_number_masked.as_deref()),
                    doc.buyer_state_code.clone().into(), doc.buyer_gst_category.as_str().into(), seller_snap_json.into(),
                    buyer_snap_json.into(), opt_text_sql(disp_json.as_deref()), opt_text_sql(ship_json.as_deref()),
                    doc.taxable_minor.into(), doc.cgst_minor.into(), doc.sgst_minor.into(), doc.igst_minor.into(),
                    doc.cess_minor.into(), doc.round_off_minor.into(), doc.total_minor.into(),
                    i64::from(doc.requires_eway_bill).into(), i64::from(doc.requires_einvoice).into(),
                    if doc.requires_einvoice { "PENDING" } else { "NOT_APPLICABLE" }.into(),
                    hsn_json.into(), opt_text_sql(doc.upi_qr_payload.as_deref()), now_ms.into(),
                ],
            ),
        ];

        let mut line_dtos = Vec::with_capacity(doc.lines.len());
        for l in &doc.lines {
            let lid = GstInvoiceLineId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO gst_invoice_lines (
                    id, shop_id, gst_invoice_id, source_line_id, sku, title, hsn_code, is_service,
                    is_eco_9_5, uqc, qty, unit_price_minor, discount_minor, spv_pretaxed_offset_minor,
                    taxable_minor, gst_rate_ppm, cess_ppm, cgst_minor, sgst_minor, igst_minor,
                    cess_minor, line_total_minor, gstr_section
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    (&lid).into(), (&ctx.shop_id).into(), (&inv_id).into(), l.source_line_id.clone().into(),
                    l.sku.clone().into(), l.title.clone().into(), l.hsn_code.clone().into(),
                    i64::from(l.is_service).into(), i64::from(l.is_eco_9_5).into(), l.uqc.clone().into(),
                    l.qty.into(), l.unit_price_minor.into(), l.discount_minor.into(),
                    l.spv_pretaxed_offset_minor.into(), l.taxable_minor.into(),
                    l.gst_rate_ppm.into(), l.cess_ppm.into(), l.cgst_minor.into(), l.sgst_minor.into(),
                    l.igst_minor.into(), l.cess_minor.into(), l.line_total_minor.into(), l.gstr_section.as_str().into(),
                ],
            ));
            line_dtos.push(GstInvoiceLineDto {
                id: lid, gst_invoice_id: inv_id.clone(), source_line_id: l.source_line_id.clone(),
                sku: l.sku.clone(), title: l.title.clone(), hsn_code: l.hsn_code.clone(),
                is_service: l.is_service, is_eco_9_5: l.is_eco_9_5, uqc: l.uqc.clone(), qty: l.qty,
                unit_price_minor: l.unit_price_minor, discount_minor: l.discount_minor,
                spv_pretaxed_offset_minor: l.spv_pretaxed_offset_minor,
                taxable_minor: l.taxable_minor, gst_rate_ppm: l.gst_rate_ppm, cess_ppm: l.cess_ppm,
                cgst_minor: l.cgst_minor, sgst_minor: l.sgst_minor, igst_minor: l.igst_minor,
                cess_minor: l.cess_minor, line_total_minor: l.line_total_minor, gstr_section: l.gstr_section,
            });
        }

        let mutation = OutboxMutation::named(
            "tax.invoice.issued",
            json!({ "shop_id": ctx.shop_id, "id": inv_id, "invoice_number": invoice_number, "total_minor": doc.total_minor }),
        );
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        if res.first().is_some_and(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict { message: "GSTIN profile sequence modified concurrently".to_string() });
        }

        let inv_dto = GstInvoiceDto {
            id: inv_id, shop_id: ctx.shop_id.clone(), order_id: input.order_id, gstin_profile_id: profile.id,
            seller_id: profile.seller_id, fiscal_year: profile.fiscal_year, invoice_number,
            document_kind: doc.document_kind, supply_type: doc.supply_type, gst_mode: doc.gst_mode,
            gstr_section: doc.gstr_section, is_reverse_charge: doc.is_reverse_charge, is_lut_wop: doc.is_lut_wop,
            seller_gstin: doc.seller_gstin, seller_state_code: doc.seller_state_code, buyer_gstin: doc.buyer_gstin,
            buyer_pan_number_masked: doc.buyer_pan_number_masked, buyer_state_code: doc.buyer_state_code,
            buyer_gst_category: doc.buyer_gst_category, seller_snapshot, buyer_snapshot: input.buyer_snapshot,
            dispatch_snapshot: input.dispatch_snapshot, ship_snapshot: input.ship_snapshot, export_snapshot: None,
            taxable_minor: doc.taxable_minor, cgst_minor: doc.cgst_minor, sgst_minor: doc.sgst_minor,
            igst_minor: doc.igst_minor, cess_minor: doc.cess_minor, tcs_minor: 0, tds_minor: 0,
            round_off_minor: doc.round_off_minor, total_minor: doc.total_minor,
            requires_eway_bill: doc.requires_eway_bill, requires_einvoice: doc.requires_einvoice, irn_status,
            irn: None, ack_no: None, ack_dt: None, signed_qr_code: None, einvoice_payload: None,
            hsn_summary: doc.hsn_summary, upi_qr_payload: doc.upi_qr_payload, is_frozen: true,
            status: "ISSUED".to_string(), issued_at_ms: now_ms,
        };
        Ok((inv_dto, line_dtos))
    }

    pub async fn cancel_gst_invoice(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        invoice_id: &GstInvoiceId,
        reason: &str,
        now_ms: i64,
    ) -> Result<GstInvoiceDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden { resource: "gst_invoice".to_string(), operation: "cancel".to_string() });
        }
        guard_write(ctx, &ctx.shop_id, "gst_invoice", "update")?;
        let clean_reason = require_non_empty(reason, "INVALID_CANCEL_REASON", "reason", 256)?;
        let mut inv = GstRepository::find_invoice_by_id(store, &ctx.shop_id, invoice_id).await?
            .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".to_string(), id: invoice_id.to_string() })?;
        if inv.status != "ISSUED" {
            return Err(EngineError::InvalidStateTransition { entity: "gst_invoice", from: inv.status.clone(), to: "CANCELLED".into() });
        }
        if inv.irn_status == IrnStatus::Generated && now_ms.saturating_sub(inv.issued_at_ms) > EINVOICE_CANCEL_WINDOW_MS {
            return Err(EngineError::InvalidStateTransition {
                entity: "gst_invoice", from: "IRN_GENERATED_PAST_24H".into(), to: "CANCELLED".into(),
            });
        }
        let next_irn = if inv.irn_status == IrnStatus::Generated { "CANCELLED" } else { "NOT_APPLICABLE" };
        if inv.irn_status == IrnStatus::Generated { inv.irn_status = IrnStatus::Cancelled; }
        inv.status = "CANCELLED".to_string();

        let stmt = SqlStmt::new(
            "UPDATE gst_invoices SET status = 'CANCELLED', irn_status = ? WHERE shop_id = ? AND id = ? AND status = 'ISSUED'",
            vec![next_irn.into(), (&ctx.shop_id).into(), invoice_id.into()],
        );
        let mutation = OutboxMutation::named(
            "tax.invoice.cancelled",
            json!({ "shop_id": ctx.shop_id, "id": invoice_id, "reason": clean_reason }),
        );
        let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
        if res.first().is_some_and(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict { message: "GST invoice cancelled concurrently".to_string() });
        }
        Ok(inv)
    }

    pub async fn issue_credit_or_debit_note(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: IssueCreditOrDebitNoteInput, now_ms: i64,
    ) -> Result<GstCreditNoteDto, EngineError> {
        issue_credit_or_debit_note_impl(store, sink, ctx, input, now_ms).await
    }
}
