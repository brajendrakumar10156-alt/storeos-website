//! NIC e-Invoice JSON v1.1 payload builder, negative promo collapse & `2150` IRN recovery (`storeos-tax`).

use crate::decoders::opt_text_sql;
use crate::engine_calc::{add_i64, largest_remainder_split, mul_ppm_half_up};
use crate::models_gst::{
    GstInvoiceDto, GstInvoiceLineDto, GstMode, GstTreatment, IrnStatus, TaxSupplyType,
};
use crate::models_gst_inputs::HsnGstRateDiscount;
use crate::repository_gst::GstRepository;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{json, Number, Value};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, GstInvoiceId, Paise, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

pub fn ist_ddmmyyyy_from_ms(epoch_ms: i64) -> String {
    let ist_secs = (epoch_ms / 1000).saturating_add(19_800);
    let days = ist_secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{d:02}/{m:02}/{year:04}")
}

fn minor_to_rupees_num(minor: i64) -> Result<Number, EngineError> {
    let dec = Decimal::new(minor, 2);
    let f: f64 = dec
        .to_string()
        .parse()
        .map_err(|_| EngineError::MathOverflow)?;
    Number::from_f64(f).ok_or(EngineError::MathOverflow)
}

fn ppm_to_pct_num(ppm: i64) -> Result<Number, EngineError> {
    let dec = Decimal::new(ppm, 4);
    let f: f64 = dec
        .to_string()
        .parse()
        .map_err(|_| EngineError::MathOverflow)?;
    Number::from_f64(f).ok_or(EngineError::MathOverflow)
}

pub fn build_nic_einvoice_json_v1_1(
    invoice: &GstInvoiceDto,
    lines: &[GstInvoiceLineDto],
    promo_discounts: &[HsnGstRateDiscount],
) -> Result<Value, EngineError> {
    if lines.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_EINVOICE_LINES",
            message: "Cannot build NIC e-Invoice JSON without lines".to_string(),
        });
    }

    let mut extra_discounts = vec![0_i64; lines.len()];
    for pd in promo_discounts {
        if pd.discount_minor < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_PROMO_DISCOUNT",
                message: "Promo discount magnitude must be non-negative".to_string(),
            });
        }
        if pd.discount_minor == 0 {
            continue;
        }
        let mut idx_list = Vec::new();
        let mut weights = Vec::new();
        for (idx, l) in lines.iter().enumerate() {
            if l.hsn_code == pd.hsn_code && l.gst_rate_ppm == pd.gst_rate_ppm && l.taxable_minor > 0 {
                idx_list.push(idx);
                weights.push(l.taxable_minor);
            }
        }
        let allocs = largest_remainder_split(pd.discount_minor, &weights)?;
        for (pos, line_idx) in idx_list.into_iter().enumerate() {
            let add_d = allocs.get(pos).copied().unwrap_or(0);
            if let Some(slot) = extra_discounts.get_mut(line_idx) {
                *slot = add_i64(*slot, add_d)?;
            }
        }
    }

    let is_interstate = invoice.igst_minor > 0
        || matches!(
            invoice.supply_type,
            TaxSupplyType::InterstateIgst
                | TaxSupplyType::ReverseChargeIgst
                | TaxSupplyType::ExportWp
                | TaxSupplyType::ExportWopLut
                | TaxSupplyType::SezWp
                | TaxSupplyType::SezWopLut
        );

    let (mut ass_sum, mut cgst_sum, mut sgst_sum, mut igst_sum, mut ces_sum, mut round_off_sum) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    let mut has_promo_extra = false;
    let mut item_list = Vec::with_capacity(lines.len());

    for (idx, l) in lines.iter().enumerate() {
        let extra = extra_discounts.get(idx).copied().unwrap_or(0);
        if extra > 0 {
            has_promo_extra = true;
        }
        // NIC Schema v1.1 requires UnitPrice/TotAmt ex-GST so TotAmt - Discount == AssAmt.
        let gross = if invoice.gst_mode == GstMode::MrpInclusive {
            add_i64(l.taxable_minor, l.discount_minor)?
        } else {
            l.unit_price_minor
                .checked_mul(l.qty)
                .ok_or(EngineError::MathOverflow)?
        };
        let unit_price_num = {
            let dec = Decimal::new(gross, 2)
                .checked_div(Decimal::from(l.qty))
                .ok_or(EngineError::MathOverflow)?
                .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
            let f: f64 = dec.to_string().parse().map_err(|_| EngineError::MathOverflow)?;
            Number::from_f64(f).ok_or(EngineError::MathOverflow)?
        };
        let ass_amt = l.taxable_minor.saturating_sub(extra).max(0);
        let disc_total = add_i64(l.discount_minor, extra.min(l.taxable_minor))?;

        let (cgst, sgst, igst, ces, line_ro) = if extra == 0 {
            (l.cgst_minor, l.sgst_minor, l.igst_minor, l.cess_minor, 0_i64)
        } else {
            let new_gst = mul_ppm_half_up(ass_amt, l.gst_rate_ppm)?;
            let new_ces = mul_ppm_half_up(ass_amt, l.cess_ppm)?;
            if is_interstate {
                (0, 0, new_gst, new_ces, 0)
            } else {
                let (c, s, r) = Paise::split_equal_cgst_sgst(Paise(new_gst))?;
                (c.0, s.0, 0, new_ces, r.0)
            }
        };

        let tot_item = add_i64(
            ass_amt,
            add_i64(add_i64(cgst, sgst)?, add_i64(igst, ces)?)?,
        )?;
        ass_sum = add_i64(ass_sum, ass_amt)?;
        cgst_sum = add_i64(cgst_sum, cgst)?;
        sgst_sum = add_i64(sgst_sum, sgst)?;
        igst_sum = add_i64(igst_sum, igst)?;
        ces_sum = add_i64(ces_sum, ces)?;
        round_off_sum = add_i64(round_off_sum, line_ro)?;

        item_list.push(json!({
            "SlNo": (idx + 1).to_string(),
            "PrdDesc": l.title,
            "IsServc": if l.is_service { "Y" } else { "N" },
            "HsnCd": l.hsn_code,
            "Qty": l.qty,
            "Unit": l.uqc,
            "UnitPrice": unit_price_num,
            "TotAmt": minor_to_rupees_num(gross)?,
            "Discount": minor_to_rupees_num(disc_total)?,
            "AssAmt": minor_to_rupees_num(ass_amt)?,
            "GstRt": ppm_to_pct_num(l.gst_rate_ppm)?,
            "CgstAmt": minor_to_rupees_num(cgst)?,
            "SgstAmt": minor_to_rupees_num(sgst)?,
            "IgstAmt": minor_to_rupees_num(igst)?,
            "CesAmt": minor_to_rupees_num(ces)?,
            "TotItemVal": minor_to_rupees_num(tot_item)?
        }));
    }

    let sup_typ = match invoice.supply_type {
        TaxSupplyType::ExportWp => "EXPWP",
        TaxSupplyType::ExportWopLut => "EXPWOP",
        TaxSupplyType::SezWp => "SEZWP",
        TaxSupplyType::SezWopLut => "SEZWOP",
        _ => "B2B",
    };

    let seller_pin: i64 = invoice.seller_snapshot.pincode.trim().parse().unwrap_or(110001);
    let buyer_dtls = if invoice.buyer_gst_category == GstTreatment::Overseas {
        json!({
            "Gstin": "URP",
            "LglNm": invoice.buyer_snapshot.legal_name,
            "Pos": "96",
            "Addr1": invoice.buyer_snapshot.address_line_1,
            "Loc": invoice.buyer_snapshot.city,
            "Pin": 999999,
            "Stcd": "96"
        })
    } else {
        let buyer_pin: i64 = invoice.buyer_snapshot.pincode.trim().parse().unwrap_or(110001);
        json!({
            "Gstin": invoice.buyer_gstin.as_deref().unwrap_or("URP"),
            "LglNm": invoice.buyer_snapshot.legal_name,
            "Pos": invoice.buyer_state_code,
            "Addr1": invoice.buyer_snapshot.address_line_1,
            "Loc": invoice.buyer_snapshot.city,
            "Pin": buyer_pin,
            "Stcd": invoice.buyer_snapshot.state_code
        })
    };

    let eff_round_off = if has_promo_extra { round_off_sum } else { invoice.round_off_minor };
    let tot_inv_val = add_i64(
        add_i64(ass_sum, add_i64(add_i64(cgst_sum, sgst_sum)?, add_i64(igst_sum, ces_sum)?)?)?,
        add_i64(eff_round_off, invoice.tcs_minor)?,
    )?;

    let mut payload = BTreeMap::new();
    payload.insert("Version".to_string(), json!("1.1"));
    payload.insert("TranDtls".to_string(), json!({
        "TaxSch": "GST",
        "SupTyp": sup_typ,
        "RegRev": if invoice.is_reverse_charge { "Y" } else { "N" },
        "IgstOnIntra": "N"
    }));
    payload.insert("DocDtls".to_string(), json!({
        "Typ": "INV",
        "No": invoice.invoice_number,
        "Dt": ist_ddmmyyyy_from_ms(invoice.issued_at_ms)
    }));
    payload.insert("SellerDtls".to_string(), json!({
        "Gstin": invoice.seller_gstin.as_deref().unwrap_or(""),
        "LglNm": invoice.seller_snapshot.legal_name,
        "TrdNm": invoice.seller_snapshot.trade_name,
        "Addr1": invoice.seller_snapshot.address_line_1,
        "Loc": invoice.seller_snapshot.city,
        "Pin": seller_pin,
        "Stcd": invoice.seller_state_code
    }));
    payload.insert("BuyerDtls".to_string(), buyer_dtls);
    if matches!(invoice.supply_type, TaxSupplyType::ExportWp | TaxSupplyType::ExportWopLut) {
        let exp_val = invoice.export_snapshot.clone().unwrap_or_else(|| json!({
            "ShipBNo": Value::Null,
            "ShipBDt": Value::Null,
            "Port": Value::Null,
            "RefClm": if invoice.supply_type == TaxSupplyType::ExportWp { "Y" } else { "N" },
            "ForCur": "INR",
            "CntCode": invoice.buyer_snapshot.country_code,
            "ExpDuty": 0
        }));
        payload.insert("ExpDtls".to_string(), exp_val);
    }
    if let Some(ref disp) = invoice.dispatch_snapshot {
        let pin: i64 = disp.pincode.trim().parse().unwrap_or(110001);
        payload.insert("DispDtls".to_string(), json!({
            "Nm": disp.legal_name, "Addr1": disp.address_line_1, "Loc": disp.city, "Pin": pin, "Stcd": disp.state_code
        }));
    }
    if let Some(ref ship) = invoice.ship_snapshot {
        let pin: i64 = ship.pincode.trim().parse().unwrap_or(110001);
        payload.insert("ShipDtls".to_string(), json!({
            "Gstin": ship.gstin, "LglNm": ship.legal_name, "Addr1": ship.address_line_1, "Loc": ship.city, "Pin": pin, "Stcd": ship.state_code
        }));
    }
    payload.insert("ItemList".to_string(), Value::Array(item_list));
    payload.insert("ValDtls".to_string(), json!({
        "AssVal": minor_to_rupees_num(ass_sum)?,
        "CgstVal": minor_to_rupees_num(cgst_sum)?,
        "SgstVal": minor_to_rupees_num(sgst_sum)?,
        "IgstVal": minor_to_rupees_num(igst_sum)?,
        "CesVal": minor_to_rupees_num(ces_sum)?,
        "RndOffAmt": minor_to_rupees_num(eff_round_off)?,
        "OthChrg": minor_to_rupees_num(invoice.tcs_minor)?,
        "TotInvVal": minor_to_rupees_num(tot_inv_val)?
    }));

    Ok(Value::Object(payload.into_iter().collect()))
}

pub async fn mark_irn_pending(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    inv_id: &GstInvoiceId,
    now_ms: i64,
) -> Result<GstInvoiceDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_invoice".into(), operation: "einvoice".into() });
    }
    guard_write(ctx, &ctx.shop_id, "gst_invoice", "update")?;
    let mut inv = GstRepository::find_invoice_by_id(store, &ctx.shop_id, inv_id).await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".into(), id: inv_id.to_string() })?;
    if inv.status != "ISSUED" || inv.irn_status == IrnStatus::Generated {
        return Err(EngineError::InvalidStateTransition {
            entity: "gst_invoice", from: inv.status.clone(), to: "IRN_PENDING".into(),
        });
    }
    let lines = GstRepository::list_invoice_lines(store, &ctx.shop_id, inv_id).await?;
    let payload = build_nic_einvoice_json_v1_1(&inv, &lines, &[])?;
    let payload_str = serde_json::to_string(&payload).map_err(|e| EngineError::Permanent(e.to_string()))?;

    inv.irn_status = IrnStatus::Pending;
    inv.einvoice_payload = Some(payload);

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gst_invoices SET irn_status = 'PENDING', einvoice_payload_json = ?
             WHERE shop_id = ? AND id = ? AND status = 'ISSUED' AND irn_status != 'GENERATED'",
            vec![payload_str.into(), (&ctx.shop_id).into(), inv_id.into()],
        ),
        gst_invoice_occ_guard(ctx, inv_id),
    ];
    let mutation = OutboxMutation::named("tax.einvoice.pending", json!({ "shop_id": ctx.shop_id, "id": inv_id }));
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "GST invoice IRN state changed concurrently".to_string() });
    }
    Ok(inv)
}

#[allow(clippy::too_many_arguments)]
pub async fn record_irn_generated(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    inv_id: &GstInvoiceId, irn: &str, ack_no: &str, ack_dt: &str,
    signed_qr_code: &str, signed_invoice_jwt: Option<&str>, now_ms: i64,
) -> Result<GstInvoiceDto, EngineError> {
    persist_irn_fields(store, sink, ctx, inv_id, irn, ack_no, ack_dt, signed_qr_code, signed_invoice_jwt, "tax.einvoice.generated", now_ms).await
}

#[allow(clippy::too_many_arguments)]
pub async fn recover_duplicate_irn_2150(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    inv_id: &GstInvoiceId, decoded_jwt_buyer_gstin: Option<&str>, decoded_jwt_total_minor: i64,
    irn: &str, ack_no: &str, ack_dt: &str, signed_qr_code: &str, now_ms: i64,
) -> Result<GstInvoiceDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_invoice".into(), operation: "einvoice_recover".into() });
    }
    guard_write(ctx, &ctx.shop_id, "gst_invoice", "update")?;
    let inv = GstRepository::find_invoice_by_id(store, &ctx.shop_id, inv_id).await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".into(), id: inv_id.to_string() })?;

    let expected_buyer = inv.buyer_gstin.as_deref().unwrap_or("URP");
    let got_buyer = decoded_jwt_buyer_gstin.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("URP");
    if !expected_buyer.eq_ignore_ascii_case(got_buyer) {
        return Err(EngineError::Validation {
            code: "IRN_2150_BUYER_MISMATCH",
            message: format!("2150 JWT BuyerGstin '{got_buyer}' does not match invoice '{expected_buyer}'"),
        });
    }
    if decoded_jwt_total_minor.abs_diff(inv.total_minor) > 100 {
        return Err(EngineError::Validation {
            code: "IRN_2150_TOTAL_MISMATCH",
            message: "2150 JWT TotInvVal differs from invoice total by > 100 paise tolerance".to_string(),
        });
    }

    persist_irn_fields(store, sink, ctx, inv_id, irn, ack_no, ack_dt, signed_qr_code, None, "tax.einvoice.recovered_2150", now_ms).await
}

#[allow(clippy::too_many_arguments)]
async fn persist_irn_fields(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    inv_id: &GstInvoiceId, irn: &str, ack_no: &str, ack_dt: &str,
    signed_qr_code: &str, signed_invoice_jwt: Option<&str>, event_name: &'static str, now_ms: i64,
) -> Result<GstInvoiceDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "gst_invoice".into(), operation: "einvoice".into() });
    }
    guard_write(ctx, &ctx.shop_id, "gst_invoice", "update")?;
    let clean_irn = irn.trim();
    if clean_irn.len() != 64 || !clean_irn.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EngineError::Validation { code: "INVALID_IRN", message: "NIC IRN must be 64 hex chars".into() });
    }
    let clean_ack = require_non_empty(ack_no, "INVALID_ACK_NO", "ack_no", 64)?;
    let clean_dt = require_non_empty(ack_dt, "INVALID_ACK_DT", "ack_dt", 64)?;
    let clean_qr = require_non_empty(signed_qr_code, "INVALID_SIGNED_QR", "signed_qr_code", 4096)?;

    let mut inv = GstRepository::find_invoice_by_id(store, &ctx.shop_id, inv_id).await?
        .ok_or_else(|| EngineError::NotFound { entity: "GstInvoice".into(), id: inv_id.to_string() })?;
    if inv.status != "ISSUED" {
        return Err(EngineError::InvalidStateTransition { entity: "gst_invoice", from: inv.status.clone(), to: "IRN_GENERATED".into() });
    }
    if inv.irn_status == IrnStatus::Generated && inv.irn.as_deref() != Some(clean_irn) {
        return Err(EngineError::Conflict { message: "Different IRN already recorded on invoice".into() });
    }

    inv.irn_status = IrnStatus::Generated;
    inv.is_frozen = true;
    inv.irn = Some(clean_irn.to_string());
    inv.ack_no = Some(clean_ack.clone());
    inv.ack_dt = Some(clean_dt.clone());
    inv.signed_qr_code = Some(clean_qr.clone());

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gst_invoices
             SET irn_status = 'GENERATED', irn = ?, ack_no = ?, ack_dt = ?,
                 signed_qr_code = ?, signed_invoice_jwt = ?, is_frozen = 1
             WHERE shop_id = ? AND id = ? AND status = 'ISSUED' AND (irn_status != 'GENERATED' OR irn = ?)",
            vec![
                clean_irn.into(), clean_ack.into(), clean_dt.into(), clean_qr.into(),
                opt_text_sql(signed_invoice_jwt), (&ctx.shop_id).into(), inv_id.into(), clean_irn.into(),
            ],
        ),
        gst_invoice_occ_guard(ctx, inv_id),
    ];
    let mutation = OutboxMutation::named(event_name, json!({ "shop_id": ctx.shop_id, "id": inv_id, "irn": clean_irn }));
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "GST invoice IRN modified concurrently".to_string() });
    }
    Ok(inv)
}

fn gst_invoice_occ_guard(ctx: &RequestContext, inv_id: &GstInvoiceId) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO gst_invoices (
            id, shop_id, order_id, gstin_profile_id, fiscal_year, invoice_number, document_kind,
            supply_type, gst_mode, gstr_section, seller_state_code, buyer_state_code,
            buyer_gst_category, seller_snapshot_json, buyer_snapshot_json, taxable_minor,
            cgst_minor, sgst_minor, igst_minor, total_minor, hsn_summary_json, issued_at_ms
         ) SELECT id, shop_id, order_id, gstin_profile_id, fiscal_year, invoice_number, document_kind,
            supply_type, gst_mode, gstr_section, seller_state_code, buyer_state_code,
            buyer_gst_category, seller_snapshot_json, buyer_snapshot_json, taxable_minor,
            cgst_minor, sgst_minor, igst_minor, total_minor, hsn_summary_json, issued_at_ms
         FROM gst_invoices WHERE shop_id = ? AND id = ? AND changes() = 0",
        vec![(&ctx.shop_id).into(), inv_id.into()],
    )
}
