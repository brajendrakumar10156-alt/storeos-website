//! Bounded RecordedShare Credit Note (`CDNR`/`CDNUR`) & Debit Note issuance (`storeos-tax`).

use crate::decoders::opt_text_sql;
use crate::decoders_gst::decode_credit_note_row;
use crate::engine_calc::{add_i64, largest_remainder_split};
use crate::models_gst::{
    AdjustmentKind, GstCreditNoteDto, GstInvoiceDto, GstInvoiceLineDto, GstrSection,
    HsnSummaryEntry, NoteKind, RecordedShareCreditLine,
};
use crate::models_gst_inputs::IssueCreditOrDebitNoteInput;
use crate::repository_gst::GstRepository;
use crate::validators::validate_doc_number_rule46b;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, GstCreditNoteId, Paise, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

fn mul_frac_half_up(base: i64, num: i64, den: i64) -> Result<i64, EngineError> {
    if base == 0 || num == 0 {
        return Ok(0);
    }
    if den <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_SHARE_DENOMINATOR",
            message: "portion_denominator_minor must be positive".to_string(),
        });
    }
    let q = Decimal::from(base)
        .checked_mul(Decimal::from(num))
        .ok_or(EngineError::MathOverflow)?
        .checked_div(Decimal::from(den))
        .ok_or(EngineError::MathOverflow)?;
    let r = q.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    r.to_i64().ok_or(EngineError::MathOverflow)
}

pub(crate) async fn issue_credit_or_debit_note_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: IssueCreditOrDebitNoteInput,
    now_ms: i64,
) -> Result<GstCreditNoteDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "gst_credit_note".to_string(),
            operation: "issue".to_string(),
        });
    }
    guard_write(ctx, &ctx.shop_id, "gst_credit_note", "create")?;
    let refund_id = require_non_empty(&input.refund_id, "INVALID_REFUND_ID", "refund_id", 128)?;
    let reason = require_non_empty(&input.reason, "INVALID_NOTE_REASON", "reason", 256)?;
    if input.portion_numerator_minor <= 0 || input.portion_denominator_minor <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_SHARE_FRACTION",
            message: "portion_numerator_minor and portion_denominator_minor must be > 0".to_string(),
        });
    }
    if input.note_kind == NoteKind::CreditNote && input.portion_numerator_minor > input.portion_denominator_minor {
        return Err(EngineError::Validation {
            code: "CREDIT_NOTE_EXCEEDS_INVOICE",
            message: "Credit note share cannot exceed 100% of invoice".to_string(),
        });
    }

    let orig = GstRepository::find_invoice_by_id(store, &ctx.shop_id, &input.original_invoice_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "GstInvoice".to_string(),
            id: input.original_invoice_id.to_string(),
        })?;
    if orig.status != "ISSUED" {
        return Err(EngineError::InvalidStateTransition {
            entity: "gst_invoice",
            from: orig.status.clone(),
            to: "CREDIT_NOTE".to_string(),
        });
    }
    let orig_lines = GstRepository::list_invoice_lines(store, &ctx.shop_id, &orig.id).await?;
    let mut profile = GstRepository::find_gstin_profile_by_id(store, &ctx.shop_id, &orig.gstin_profile_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "TaxGstinProfile".to_string(),
            id: orig.gstin_profile_id.to_string(),
        })?;

    let prev_rows = store
        .query_all(
            "SELECT * FROM gst_credit_notes WHERE shop_id = ? AND original_invoice_id = ? AND note_kind = 'CREDIT_NOTE'",
            vec![(&ctx.shop_id).into(), (&orig.id).into()],
        )
        .await?;
    let prev_cns: Vec<GstCreditNoteDto> = prev_rows.rows.iter().map(decode_credit_note_row).collect::<Result<_, _>>()?;

    let (taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor, round_off_minor, total_minor, share_lines, hsn_summary) =
        compute_note_amounts(&orig, &orig_lines, &prev_cns, &input)?;

    let expected_prof_ver = profile.version;
    let seq = profile.next_cn_seq;
    profile.next_cn_seq = add_i64(seq, 1)?;
    profile.version = add_i64(expected_prof_ver, 1)?;

    let note_number = match input.note_number_override {
        Some(ov) => validate_doc_number_rule46b(&ov)?,
        None => {
            let short_fy = profile.fiscal_year.get(2..7).unwrap_or(&profile.fiscal_year);
            let pfx = if input.note_kind == NoteKind::DebitNote { "DN" } else { &profile.credit_note_prefix };
            validate_doc_number_rule46b(&format!("{pfx}/{short_fy}/{seq:04}"))?
        }
    };

    let gstr_section = if orig.buyer_gstin.is_some() { GstrSection::Cdnr } else { GstrSection::Cdnur };
    let note_kind_str = if input.note_kind == NoteKind::DebitNote { "DEBIT_NOTE" } else { "CREDIT_NOTE" };
    let adj_str = if input.adjustment_kind == AdjustmentKind::PriceAdjustment { "PRICE_ADJUSTMENT" } else { "STANDARD" };
    let hsn_json = serde_json::to_string(&hsn_summary)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize CN HSN summary: {e}")))?;
    let shares_json = serde_json::to_string(&share_lines)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize CN share lines: {e}")))?;

    let id = GstCreditNoteId::new();
    let stmts = vec![
        SqlStmt::new(
            "UPDATE tax_gstin_profiles SET next_cn_seq = ?, version = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                profile.next_cn_seq.into(), profile.version.into(), now_ms.into(),
                (&ctx.shop_id).into(), (&profile.id).into(), expected_prof_ver.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO gst_credit_notes (
                id, shop_id, refund_id, original_invoice_id, note_kind, adjustment_kind,
                note_number, gstr_section, reason, buyer_gstin, buyer_state_code,
                taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor, round_off_minor,
                total_minor, hsn_summary_json, recorded_share_lines_json, irn, issued_at_ms
             ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                (SELECT CASE WHEN changes() = 1 THEN ? ELSE NULL END FROM tax_gstin_profiles WHERE shop_id = ? AND id = ?),
                ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?
             )",
            vec![
                (&id).into(), (&ctx.shop_id).into(), refund_id.clone().into(), (&orig.id).into(),
                note_kind_str.into(), adj_str.into(), note_number.clone().into(),
                gstr_section.as_str().into(), reason.clone().into(), opt_text_sql(orig.buyer_gstin.as_deref()),
                orig.buyer_state_code.clone().into(), (&ctx.shop_id).into(), (&profile.id).into(),
                taxable_minor.into(), cgst_minor.into(),
                sgst_minor.into(), igst_minor.into(), cess_minor.into(), round_off_minor.into(),
                total_minor.into(), hsn_json.into(), shares_json.into(), now_ms.into(),
            ],
        ),
    ];

    let mutation = OutboxMutation::named(
        "tax.cdnr.issued",
        json!({ "shop_id": ctx.shop_id, "id": id, "original_invoice_id": orig.id, "total_minor": total_minor }),
    );
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if res.first().is_some_and(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "GSTIN profile sequence modified concurrently".to_string() });
    }

    Ok(GstCreditNoteDto {
        id, shop_id: ctx.shop_id.clone(), refund_id, original_invoice_id: orig.id,
        note_kind: input.note_kind, adjustment_kind: input.adjustment_kind, note_number,
        gstr_section, reason, buyer_gstin: orig.buyer_gstin, buyer_state_code: orig.buyer_state_code,
        taxable_minor, cgst_minor, sgst_minor, igst_minor, cess_minor, round_off_minor,
        total_minor, hsn_summary, recorded_share_lines: share_lines, irn: None, issued_at_ms: now_ms,
    })
}

type ComputedNoteTuple = (i64, i64, i64, i64, i64, i64, i64, Vec<RecordedShareCreditLine>, Vec<HsnSummaryEntry>);

fn compute_note_amounts(
    orig: &GstInvoiceDto,
    orig_lines: &[GstInvoiceLineDto],
    prev_cns: &[GstCreditNoteDto],
    input: &IssueCreditOrDebitNoteInput,
) -> Result<ComputedNoteTuple, EngineError> {
    let target_total = mul_frac_half_up(orig.total_minor, input.portion_numerator_minor, input.portion_denominator_minor)?;
    let (mut already_total, mut already_taxable, mut already_cgst, mut already_sgst, mut already_igst, mut already_cess) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    let mut credited_by_line: HashMap<String, (i64, i64, i64, i64, i64)> = HashMap::new();

    if input.note_kind == NoteKind::CreditNote {
        if prev_cns.iter().any(|cn| cn.refund_id == input.refund_id) {
            return Err(EngineError::Validation {
                code: "DUPLICATE_CREDIT_NOTE_REFUND_ID",
                message: format!("Credit note already issued for refund_id '{}'", input.refund_id),
            });
        }
        if orig.total_minor == 0 && !prev_cns.is_empty() {
            return Err(EngineError::Validation {
                code: "CREDIT_NOTE_EXCEEDS_INVOICE",
                message: "Zero-total invoice has already been reversed by a credit note".to_string(),
            });
        }
        for cn in prev_cns {
            already_total = add_i64(already_total, cn.total_minor)?;
            already_taxable = add_i64(already_taxable, cn.taxable_minor)?;
            already_cgst = add_i64(already_cgst, cn.cgst_minor)?;
            already_sgst = add_i64(already_sgst, cn.sgst_minor)?;
            already_igst = add_i64(already_igst, cn.igst_minor)?;
            already_cess = add_i64(already_cess, cn.cess_minor)?;
            for sl in &cn.recorded_share_lines {
                let entry = credited_by_line.entry(sl.source_line_id.clone()).or_insert((0, 0, 0, 0, 0));
                entry.0 = add_i64(entry.0, sl.taxable_minor)?;
                entry.1 = add_i64(entry.1, sl.cgst_minor)?;
                entry.2 = add_i64(entry.2, sl.sgst_minor)?;
                entry.3 = add_i64(entry.3, sl.igst_minor)?;
                entry.4 = add_i64(entry.4, sl.cess_minor)?;
            }
        }
        if add_i64(already_total, target_total)? > orig.total_minor {
            return Err(EngineError::Validation {
                code: "CREDIT_NOTE_EXCEEDS_INVOICE",
                message: "Cumulative credit notes exceed original invoice total_minor".to_string(),
            });
        }
    }

    let rem_total = orig.total_minor - already_total;
    let is_final_exact_drain = input.note_kind == NoteKind::CreditNote && target_total == rem_total;
    let rem_taxable = orig.taxable_minor - already_taxable;
    let rem_cgst = orig.cgst_minor - already_cgst;
    let rem_sgst = orig.sgst_minor - already_sgst;
    let rem_igst = orig.igst_minor - already_igst;
    let rem_cess = orig.cess_minor - already_cess;

    let (taxable, cgst, sgst, igst, cess) = if orig.total_minor == 0 {
        (0, 0, 0, 0, 0)
    } else if is_final_exact_drain {
        (rem_taxable, rem_cgst, rem_sgst, rem_igst, rem_cess)
    } else {
        let mut tx = mul_frac_half_up(orig.taxable_minor, target_total, orig.total_minor)?;
        let orig_gst = add_i64(add_i64(orig.cgst_minor, orig.sgst_minor)?, orig.igst_minor)?;
        let mut gst = mul_frac_half_up(orig_gst, target_total, orig.total_minor)?;
        let mut cs = mul_frac_half_up(orig.cess_minor, target_total, orig.total_minor)?;
        if input.note_kind == NoteKind::CreditNote {
            tx = tx.min(rem_taxable);
            gst = gst.min(add_i64(add_i64(rem_cgst, rem_sgst)?, rem_igst)?);
            cs = cs.min(rem_cess);
        }
        if orig.igst_minor > 0 {
            let ig = if input.note_kind == NoteKind::CreditNote { gst.min(rem_igst) } else { gst };
            (tx, 0, 0, ig, cs)
        } else {
            let (mut c, mut s, _) = Paise::split_equal_cgst_sgst(Paise(gst))?;
            if input.note_kind == NoteKind::CreditNote {
                c.0 = c.0.min(rem_cgst);
                s.0 = s.0.min(rem_sgst);
                let rem_pair = add_i64(rem_cgst, rem_sgst)?;
                let deficit = gst.min(rem_pair).saturating_sub(add_i64(c.0, s.0)?);
                if deficit > 0 {
                    let add_c = deficit.min(rem_cgst.saturating_sub(c.0));
                    c.0 = add_i64(c.0, add_c)?;
                    let add_s = (deficit - add_c).min(rem_sgst.saturating_sub(s.0));
                    s.0 = add_i64(s.0, add_s)?;
                }
            }
            (tx, c.0, s.0, 0, cs)
        }
    };

    let sum_comps = add_i64(add_i64(taxable, add_i64(cgst, sgst)?)?, add_i64(igst, cess)?)?;
    let round_off = target_total.checked_sub(sum_comps).ok_or(EngineError::MathOverflow)?;

    let mut rem_tx_w = Vec::with_capacity(orig_lines.len());
    let mut rem_cg_w = Vec::with_capacity(orig_lines.len());
    let mut rem_sg_w = Vec::with_capacity(orig_lines.len());
    let mut rem_ig_w = Vec::with_capacity(orig_lines.len());
    let mut rem_cs_w = Vec::with_capacity(orig_lines.len());
    let mut orig_hsn_qty: BTreeMap<(String, bool, i64), i64> = BTreeMap::new();

    for l in orig_lines {
        let used = if input.note_kind == NoteKind::CreditNote {
            credited_by_line.get(&l.source_line_id).copied().unwrap_or((0, 0, 0, 0, 0))
        } else {
            (0, 0, 0, 0, 0)
        };
        rem_tx_w.push(l.taxable_minor.saturating_sub(used.0));
        rem_cg_w.push(l.cgst_minor.saturating_sub(used.1));
        rem_sg_w.push(l.sgst_minor.saturating_sub(used.2));
        rem_ig_w.push(l.igst_minor.saturating_sub(used.3));
        rem_cs_w.push(l.cess_minor.saturating_sub(used.4));
        let h_slot = orig_hsn_qty.entry((l.hsn_code.clone(), l.is_service, l.gst_rate_ppm)).or_insert(0);
        *h_slot = add_i64(*h_slot, l.qty)?;
    }

    let line_tx_splits = split_or_drain(taxable, &rem_tx_w, is_final_exact_drain)?;
    let line_cg_splits = split_or_drain(cgst, &rem_cg_w, is_final_exact_drain)?;
    let line_sg_splits = split_or_drain(sgst, &rem_sg_w, is_final_exact_drain)?;
    let line_ig_splits = split_or_drain(igst, &rem_ig_w, is_final_exact_drain)?;
    let line_cs_splits = split_or_drain(cess, &rem_cs_w, is_final_exact_drain)?;

    let mut prev_hsn_qty: BTreeMap<(String, bool, i64), i64> = BTreeMap::new();
    if input.note_kind == NoteKind::CreditNote {
        for cn in prev_cns {
            for h in &cn.hsn_summary {
                let s = prev_hsn_qty.entry((h.hsn_code.clone(), h.is_service, h.gst_rate_ppm)).or_insert(0);
                *s = add_i64(*s, h.total_qty)?;
            }
        }
    }

    let mut share_lines = Vec::with_capacity(orig_lines.len());
    let mut hsn_map: BTreeMap<(String, bool, i64), HsnSummaryEntry> = BTreeMap::new();
    for (idx, ol) in orig_lines.iter().enumerate() {
        let lt = line_tx_splits.get(idx).copied().unwrap_or(0);
        let lc = line_cg_splits.get(idx).copied().unwrap_or(0);
        let ls = line_sg_splits.get(idx).copied().unwrap_or(0);
        let li = line_ig_splits.get(idx).copied().unwrap_or(0);
        let lcs = line_cs_splits.get(idx).copied().unwrap_or(0);
        share_lines.push(RecordedShareCreditLine {
            original_tax_line_id: None,
            source_line_id: ol.source_line_id.clone(),
            hsn_code: ol.hsn_code.clone(),
            taxable_minor: lt,
            cgst_minor: lc,
            sgst_minor: ls,
            igst_minor: li,
            cess_minor: lcs,
        });
        let he = hsn_map
            .entry((ol.hsn_code.clone(), ol.is_service, ol.gst_rate_ppm))
            .or_insert_with(|| HsnSummaryEntry {
                hsn_code: ol.hsn_code.clone(), is_service: ol.is_service, gst_rate_ppm: ol.gst_rate_ppm,
                total_qty: 0, taxable_minor: 0, cgst_minor: 0, sgst_minor: 0, igst_minor: 0, cess_minor: 0,
            });
        he.taxable_minor = add_i64(he.taxable_minor, lt)?;
        he.cgst_minor = add_i64(he.cgst_minor, lc)?;
        he.sgst_minor = add_i64(he.sgst_minor, ls)?;
        he.igst_minor = add_i64(he.igst_minor, li)?;
        he.cess_minor = add_i64(he.cess_minor, lcs)?;
    }

    if input.adjustment_kind != AdjustmentKind::PriceAdjustment {
        for (key, he) in &mut hsn_map {
            let orig_q = orig_hsn_qty.get(key).copied().unwrap_or(0);
            let prev_q = prev_hsn_qty.get(key).copied().unwrap_or(0);
            let rem_q = orig_q.saturating_sub(prev_q);
            he.total_qty = if is_final_exact_drain {
                rem_q
            } else if orig.total_minor == 0 {
                let q = mul_frac_half_up(orig_q, input.portion_numerator_minor, input.portion_denominator_minor)?;
                if input.note_kind == NoteKind::CreditNote { q.min(rem_q) } else { q }
            } else {
                let q = mul_frac_half_up(orig_q, target_total, orig.total_minor)?;
                if input.note_kind == NoteKind::CreditNote { q.min(rem_q) } else { q }
            };
        }
    }

    Ok((taxable, cgst, sgst, igst, cess, round_off, target_total, share_lines, hsn_map.into_values().collect()))
}

fn split_or_drain(target: i64, weights: &[i64], drain: bool) -> Result<Vec<i64>, EngineError> {
    let sum: i64 = weights.iter().try_fold(0_i64, |acc, &w| add_i64(acc, w))?;
    if drain && sum == target {
        return Ok(weights.to_vec());
    }
    largest_remainder_split(target, weights)
}
