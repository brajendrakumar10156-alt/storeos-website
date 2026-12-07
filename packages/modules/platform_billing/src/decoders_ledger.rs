//! Fail-closed row decoders for cycles, GST invoices, credit notes, partners, fees, LDCs,
//! payout batches, daily revenue snapshots & platform events.

use crate::decoders_plans::{row_json_typed, row_opt_paise, row_u32};
use crate::models::{
    PlatformChargeMode, PlatformCycleKind, PlatformCycleStatus, PlatformFeeMode, PlatformFeeScope,
    PlatformGstTreatment, PlatformLedgerStatus, PlatformPartnerKind, PlatformPayoutStatus,
};
use crate::models_ledger::{
    PlatformFeeLedgerEntryDto, PlatformFeeRuleDto, PlatformLowerDeductionCertDto,
    PlatformPartnerDto, PlatformPayoutBatchDto,
};
use crate::models_ops::{
    PlatformCreditNoteDto, PlatformCycleDto, PlatformEventDto, PlatformInvoiceDto,
    PlatformRevenueSnapshotDto,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{CurrencyCode, EngineError, Paise};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise,
    row_str, row_typed_id,
};

fn row_u64(row: &Map<String, Value>, key: &str) -> Result<u64, EngineError> {
    let v = row_i64(row, key)?;
    u64::try_from(v).map_err(|_| EngineError::Permanent(format!("Negative u64 in '{key}'")))
}

pub fn decode_cycle_row(row: &Map<String, Value>) -> Result<PlatformCycleDto, EngineError> {
    Ok(PlatformCycleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_typed_id(row, "subscription_id")?,
        cycle_number: row_i64(row, "cycle_number")?,
        cycle_kind: PlatformCycleKind::parse(&row_str(row, "cycle_kind")?)?,
        idempotency_key: row_str(row, "idempotency_key")?,
        status: PlatformCycleStatus::parse(&row_str(row, "status")?)?,
        period_start_ms: row_i64(row, "period_start_ms")?,
        period_end_ms: row_i64(row, "period_end_ms")?,
        due_at_ms: row_i64(row, "due_at_ms")?,
        pre_debit_notified_at_ms: row_opt_i64(row, "pre_debit_notified_at_ms"),
        charge_mode: PlatformChargeMode::parse(&row_str(row, "charge_mode")?)?,
        fallback_cit_reason: row_opt_str(row, "fallback_cit_reason"),
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        base_minor: row_paise(row, "base_minor")?,
        overage_minor: row_paise(row, "overage_minor")?,
        receivable_collected_minor: row_paise(row, "receivable_collected_minor")?,
        discount_minor: row_paise(row, "discount_minor")?,
        proration_credit_applied_minor: row_paise(row, "proration_credit_applied_minor")?,
        late_fee_minor: row_paise(row, "late_fee_minor")?,
        taxable_minor: row_paise(row, "taxable_minor")?,
        cgst_minor: row_paise(row, "cgst_minor")?,
        sgst_minor: row_paise(row, "sgst_minor")?,
        igst_minor: row_paise(row, "igst_minor")?,
        round_off_minor: row_i64(row, "round_off_minor")?,
        total_due_minor: row_paise(row, "total_due_minor")?,
        amount_paid_minor: row_paise(row, "amount_paid_minor")?,
        credit_generated_minor: row_paise(row, "credit_generated_minor")?,
        payment_collection_id: row_opt_str(row, "payment_collection_id"),
        provider_payment_ref: row_opt_str(row, "provider_payment_ref"),
        attempt_count: row_u32(row, "attempt_count")?,
        next_retry_at_ms: row_opt_i64(row, "next_retry_at_ms"),
        last_error_code: row_opt_str(row, "last_error_code"),
        paid_at_ms: row_opt_i64(row, "paid_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_invoice_row(row: &Map<String, Value>) -> Result<PlatformInvoiceDto, EngineError> {
    Ok(PlatformInvoiceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscription_id: row_opt_typed_id(row, "subscription_id")?,
        cycle_id: row_opt_typed_id(row, "cycle_id")?,
        wallet_entry_id: row_opt_str(row, "wallet_entry_id"),
        invoice_number: row_str(row, "invoice_number")?,
        doc_kind: row_str(row, "doc_kind")?,
        sac_code: row_str(row, "sac_code")?,
        gst_treatment: PlatformGstTreatment::parse(&row_str(row, "gst_treatment")?)?,
        supply_type: row_str(row, "supply_type")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        inr_equiv_total_paise: row_paise(row, "inr_equiv_total_paise")?,
        fx_rate_bps: row_u32(row, "fx_rate_bps")?,
        seller_state_code: row_str(row, "seller_state_code")?,
        seller_gstin: row_opt_str(row, "seller_gstin"),
        buyer_state_code: row_str(row, "buyer_state_code")?,
        buyer_country_code: row_str(row, "buyer_country_code")?,
        buyer_gstin: row_opt_str(row, "buyer_gstin"),
        lines: row_json_typed(row, "lines_json")?,
        taxable_minor: row_paise(row, "taxable_minor")?,
        cgst_minor: row_paise(row, "cgst_minor")?,
        sgst_minor: row_paise(row, "sgst_minor")?,
        igst_minor: row_paise(row, "igst_minor")?,
        round_off_minor: row_i64(row, "round_off_minor")?,
        late_fee_minor: row_paise(row, "late_fee_minor")?,
        total_minor: row_paise(row, "total_minor")?,
        outstanding_minor: row_paise(row, "outstanding_minor")?,
        credited_minor: row_paise(row, "credited_minor")?,
        status: row_str(row, "status")?,
        issued_at_ms: row_i64(row, "issued_at_ms")?,
        due_at_ms: row_i64(row, "due_at_ms")?,
        paid_at_ms: row_opt_i64(row, "paid_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_credit_note_row(
    row: &Map<String, Value>,
) -> Result<PlatformCreditNoteDto, EngineError> {
    Ok(PlatformCreditNoteDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        original_invoice_id: row_typed_id(row, "original_invoice_id")?,
        credit_note_number: row_str(row, "credit_note_number")?,
        adjustment_kind: row_str(row, "adjustment_kind")?,
        reason: row_str(row, "reason")?,
        refund_mode: row_str(row, "refund_mode")?,
        provider_refund_ref: row_opt_str(row, "provider_refund_ref"),
        taxable_minor: row_paise(row, "taxable_minor")?,
        cgst_minor: row_paise(row, "cgst_minor")?,
        sgst_minor: row_paise(row, "sgst_minor")?,
        igst_minor: row_paise(row, "igst_minor")?,
        round_off_minor: row_i64(row, "round_off_minor")?,
        total_minor: row_paise(row, "total_minor")?,
        netted_lines: row_json_typed(row, "netted_lines_json")?,
        issued_at_ms: row_i64(row, "issued_at_ms")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_partner_row(row: &Map<String, Value>) -> Result<PlatformPartnerDto, EngineError> {
    Ok(PlatformPartnerDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_opt_typed_id(row, "shop_id")?,
        partner_kind: PlatformPartnerKind::parse(&row_str(row, "partner_kind")?)?,
        slug: row_str(row, "slug")?,
        legal_name: row_str(row, "legal_name")?,
        default_share_bps: row_u32(row, "default_share_bps")?,
        platform_take_bps: row_u32(row, "platform_take_bps")?,
        min_payout_minor: row_paise(row, "min_payout_minor")?,
        receivable_balance_minor: row_paise(row, "receivable_balance_minor")?,
        tds_section: row_str(row, "tds_section")?,
        tds_rate_bps: row_u32(row, "tds_rate_bps")?,
        no_pan_tds_rate_bps: row_u32(row, "no_pan_tds_rate_bps")?,
        pan_masked: row_opt_str(row, "pan_masked"),
        pan_entity_kind: row_opt_str(row, "pan_entity_kind"),
        status: row_str(row, "status")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_partner_sensitive_fields(
    row: &Map<String, Value>,
) -> (Option<String>, Option<String>) {
    (
        row_opt_str(row, "pan_hmac"),
        row_opt_str(row, "payout_account_sealed"),
    )
}

pub fn decode_fee_rule_row(row: &Map<String, Value>) -> Result<PlatformFeeRuleDto, EngineError> {
    Ok(PlatformFeeRuleDto {
        id: row_str(row, "id")?,
        scope_kind: PlatformFeeScope::parse(&row_str(row, "scope_kind")?)?,
        shop_id: row_opt_typed_id(row, "shop_id")?,
        plan_key: row_opt_str(row, "plan_key"),
        gateway_id: row_opt_str(row, "gateway_id"),
        priority: row_i64(row, "priority")?,
        fee_mode: PlatformFeeMode::parse(&row_str(row, "fee_mode")?)?,
        fee_bps: row_u32(row, "fee_bps")?,
        flat_minor: row_paise(row, "flat_minor")?,
        min_fee_minor: row_opt_paise(row, "min_fee_minor")?,
        max_fee_minor: row_opt_paise(row, "max_fee_minor")?,
        tiers: row_json_typed(row, "tiers_json")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        basis_include_tax: row_bool(row, "basis_include_tax")?,
        basis_include_shipping: row_bool(row, "basis_include_shipping")?,
        promo_bearer: row_str(row, "promo_bearer")?,
        fee_gst_rate_bps: row_u32(row, "fee_gst_rate_bps")?,
        is_active: row_bool(row, "is_active")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_fee_ledger_row(
    row: &Map<String, Value>,
) -> Result<PlatformFeeLedgerEntryDto, EngineError> {
    Ok(PlatformFeeLedgerEntryDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        partner_id: row_opt_typed_id(row, "partner_id")?,
        entry_kind: row_str(row, "entry_kind")?,
        source_ref_type: row_str(row, "source_ref_type")?,
        source_ref_id: row_str(row, "source_ref_id")?,
        idempotency_key: row_str(row, "idempotency_key")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        gross_minor: row_i64(row, "gross_minor")?,
        platform_fee_minor: row_i64(row, "platform_fee_minor")?,
        partner_share_minor: row_i64(row, "partner_share_minor")?,
        fee_tax_minor: row_i64(row, "fee_tax_minor")?,
        fx_rate_bps: row_u32(row, "fx_rate_bps")?,
        payout_batch_id: row_opt_typed_id(row, "payout_batch_id")?,
        status: PlatformLedgerStatus::parse(&row_str(row, "status")?)?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_ldc_row(
    row: &Map<String, Value>,
) -> Result<PlatformLowerDeductionCertDto, EngineError> {
    Ok(PlatformLowerDeductionCertDto {
        id: row_typed_id(row, "id")?,
        partner_id: row_typed_id(row, "partner_id")?,
        fy_label: row_str(row, "fy_label")?,
        certificate_no: row_str(row, "certificate_no")?,
        tds_section: row_str(row, "tds_section")?,
        concessional_rate_bps: row_u32(row, "concessional_rate_bps")?,
        limit_minor: row_paise(row, "limit_minor")?,
        utilized_minor: row_paise(row, "utilized_minor")?,
        valid_from_ms: row_i64(row, "valid_from_ms")?,
        valid_until_ms: row_i64(row, "valid_until_ms")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_payout_batch_row(
    row: &Map<String, Value>,
) -> Result<PlatformPayoutBatchDto, EngineError> {
    Ok(PlatformPayoutBatchDto {
        id: row_typed_id(row, "id")?,
        partner_id: row_typed_id(row, "partner_id")?,
        shop_id: row_opt_typed_id(row, "shop_id")?,
        fy_label: row_str(row, "fy_label")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        gross_share_minor: row_paise(row, "gross_share_minor")?,
        reversal_offset_minor: row_paise(row, "reversal_offset_minor")?,
        fee_tax_deducted_minor: row_paise(row, "fee_tax_deducted_minor")?,
        tds_minor: row_paise(row, "tds_minor")?,
        ldc_id: row_opt_typed_id(row, "ldc_id")?,
        ldc_utilized_minor: row_paise(row, "ldc_utilized_minor")?,
        net_payout_minor: row_paise(row, "net_payout_minor")?,
        receivable_carried_minor: row_paise(row, "receivable_carried_minor")?,
        status: PlatformPayoutStatus::parse(&row_str(row, "status")?)?,
        provider_payout_ref: row_opt_str(row, "provider_payout_ref"),
        utr_reference: row_opt_str(row, "utr_reference"),
        idempotency_key: row_str(row, "idempotency_key")?,
        error_message: row_opt_str(row, "error_message"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        settled_at_ms: row_opt_i64(row, "settled_at_ms"),
    })
}

pub fn decode_revenue_snapshot_row(
    row: &Map<String, Value>,
) -> Result<PlatformRevenueSnapshotDto, EngineError> {
    Ok(PlatformRevenueSnapshotDto {
        day_key: row_str(row, "day_key")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        total_tenants: row_u64(row, "total_tenants")?,
        trial_tenants: row_u64(row, "trial_tenants")?,
        active_paid_tenants: row_u64(row, "active_paid_tenants")?,
        active_free_tenants: row_u64(row, "active_free_tenants")?,
        past_due_tenants: row_u64(row, "past_due_tenants")?,
        halted_tenants: row_u64(row, "halted_tenants")?,
        mrr_minor: Paise(row_i64(row, "mrr_minor")?),
        arr_minor: Paise(row_i64(row, "arr_minor")?),
        arpu_minor: Paise(row_i64(row, "arpu_minor")?),
        overage_rev_minor: row_paise(row, "overage_rev_minor")?,
        gmv_fee_rev_minor: row_paise(row, "gmv_fee_rev_minor")?,
        creator_rev_share_minor: row_paise(row, "creator_rev_share_minor")?,
        tds_withheld_minor: row_paise(row, "tds_withheld_minor")?,
        plan_breakdown: row_json_typed(row, "plan_breakdown_json")?,
        computed_at_ms: row_i64(row, "computed_at_ms")?,
    })
}

pub fn decode_event_row(row: &Map<String, Value>) -> Result<PlatformEventDto, EngineError> {
    Ok(PlatformEventDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        actor_label: row_str(row, "actor_label")?,
        event_kind: row_str(row, "event_kind")?,
        summary: row_str(row, "summary")?,
        payload: Value::Object(row_json_map(row, "payload_json")?),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
