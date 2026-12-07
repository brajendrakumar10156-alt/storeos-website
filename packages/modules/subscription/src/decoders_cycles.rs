//! Fail-closed row decoders for `subscription_cycles`, `subscription_invoices`, and `subscription_events`.

use crate::models::{CycleKind, CycleStatus};
use crate::models_ops::{
    ChargeMode, HsnInvoiceSummaryEntry, SubscriptionCycleDto, SubscriptionEventDto,
    SubscriptionInvoiceDto, SubscriptionInvoiceLineSnapshot, SubscriptionInvoiceStatus,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{
    row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise, row_str,
    row_typed_id,
};

fn row_u32(row: &Map<String, Value>, key: &str) -> Result<u32, EngineError> {
    let val = row_i64(row, key)?;
    u32::try_from(val).map_err(|_| EngineError::Permanent(format!("Negative u32 in '{key}'")))
}

pub fn decode_cycle_row(row: &Map<String, Value>) -> Result<SubscriptionCycleDto, EngineError> {
    Ok(SubscriptionCycleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_typed_id(row, "subscription_id")?,
        cycle_number: row_i64(row, "cycle_number")?,
        cycle_kind: CycleKind::parse(&row_str(row, "cycle_kind")?)?,
        idempotency_key: row_str(row, "idempotency_key")?,
        status: CycleStatus::parse(&row_str(row, "status")?)?,
        period_start_ms: row_i64(row, "period_start_ms")?,
        period_end_ms: row_i64(row, "period_end_ms")?,
        due_at_ms: row_i64(row, "due_at_ms")?,
        pre_debit_notified_at_ms: row_opt_i64(row, "pre_debit_notified_at_ms"),
        pre_debit_notification_id: row_opt_str(row, "pre_debit_notification_id"),
        charge_mode: ChargeMode::parse(&row_str(row, "charge_mode")?)?,
        fallback_cit_reason: row_opt_str(row, "fallback_cit_reason"),
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        subtotal_minor: row_paise(row, "subtotal_minor")?,
        discount_minor: row_paise(row, "discount_minor")?,
        proration_credit_applied_minor: row_paise(row, "proration_credit_applied_minor")?,
        late_fee_minor: row_paise(row, "late_fee_minor")?,
        taxable_minor: row_paise(row, "taxable_minor")?,
        cgst_minor: row_paise(row, "cgst_minor")?,
        sgst_minor: row_paise(row, "sgst_minor")?,
        igst_minor: row_paise(row, "igst_minor")?,
        cess_minor: row_paise(row, "cess_minor")?,
        round_off_minor: row_i64(row, "round_off_minor")?,
        total_due_minor: row_paise(row, "total_due_minor")?,
        amount_paid_minor: row_paise(row, "amount_paid_minor")?,
        credit_generated_minor: row_paise(row, "credit_generated_minor")?,
        payment_collection_id: row_opt_typed_id(row, "payment_collection_id")?,
        payment_session_id: row_opt_typed_id(row, "payment_session_id")?,
        payment_id: row_opt_typed_id(row, "payment_id")?,
        provider_payment_ref: row_opt_str(row, "provider_payment_ref"),
        external_invoice_id: row_opt_str(row, "external_invoice_id"),
        order_id: row_opt_typed_id(row, "order_id")?,
        gst_invoice_id: row_opt_typed_id(row, "gst_invoice_id")?,
        attempt_count: row_u32(row, "attempt_count")?,
        next_retry_at_ms: row_opt_i64(row, "next_retry_at_ms"),
        last_error_code: row_opt_str(row, "last_error_code"),
        last_error_message: row_opt_str(row, "last_error_message"),
        paid_at_ms: row_opt_i64(row, "paid_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_invoice_row(row: &Map<String, Value>) -> Result<SubscriptionInvoiceDto, EngineError> {
    let lines_raw = row_str(row, "lines_json")?;
    let lines: Vec<SubscriptionInvoiceLineSnapshot> = serde_json::from_str(&lines_raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupt lines_json in invoice: {e}")))?;
    let hsn_raw = row_str(row, "hsn_summary_json")?;
    let hsn_summary: Vec<HsnInvoiceSummaryEntry> = serde_json::from_str(&hsn_raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupt hsn_summary_json in invoice: {e}")))?;
    Ok(SubscriptionInvoiceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_typed_id(row, "subscription_id")?,
        cycle_id: row_typed_id(row, "cycle_id")?,
        invoice_number: row_str(row, "invoice_number")?,
        status: SubscriptionInvoiceStatus::parse(&row_str(row, "status")?)?,
        issued_at_ms: row_i64(row, "issued_at_ms")?,
        due_at_ms: row_i64(row, "due_at_ms")?,
        paid_at_ms: row_opt_i64(row, "paid_at_ms"),
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        supply_type: row_str(row, "supply_type")?,
        seller_state_code: row_str(row, "seller_state_code")?,
        buyer_state_code: row_str(row, "buyer_state_code")?,
        seller_gstin: row_opt_str(row, "seller_gstin"),
        buyer_gstin: row_opt_str(row, "buyer_gstin"),
        lines,
        hsn_summary,
        taxable_minor: row_paise(row, "taxable_minor")?,
        cgst_minor: row_paise(row, "cgst_minor")?,
        sgst_minor: row_paise(row, "sgst_minor")?,
        igst_minor: row_paise(row, "igst_minor")?,
        cess_minor: row_paise(row, "cess_minor")?,
        round_off_minor: row_i64(row, "round_off_minor")?,
        late_fee_minor: row_paise(row, "late_fee_minor")?,
        total_minor: row_paise(row, "total_minor")?,
        outstanding_minor: row_paise(row, "outstanding_minor")?,
        credit_note_total_minor: row_paise(row, "credit_note_total_minor")?,
        order_id: row_opt_typed_id(row, "order_id")?,
        gst_invoice_id: row_opt_typed_id(row, "gst_invoice_id")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_event_row(row: &Map<String, Value>) -> Result<SubscriptionEventDto, EngineError> {
    Ok(SubscriptionEventDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_typed_id(row, "subscription_id")?,
        cycle_id: row_opt_typed_id(row, "cycle_id")?,
        event_kind: row_str(row, "event_kind")?,
        actor_label: row_str(row, "actor_label")?,
        summary: row_str(row, "summary")?,
        payload: row_json_map(row, "payload_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
