//! Top-level `TaxService` Facade unifying Multi-Jurisdiction Tax Rules, Providers,
//! Sealed Identifiers, Exemptions, India Multi-Branch GST, e-Invoice, e-Waybill, TDS/TCS, PDF & CA Packs (`storeos-tax`).

use crate::ca_export::build_and_persist_ca_monthly_pack;
use crate::calculation_service::TaxCalculationService;
use crate::compliance::ComplianceService;
use crate::einvoice::{
    build_nic_einvoice_json_v1_1, mark_irn_pending, record_irn_generated, recover_duplicate_irn_2150,
};
use crate::gst_service::GstService;
use crate::models::{
    ReplacementPolicy, TaxLineDto, TaxProviderDto, TaxRateDto, TaxRateRuleDto, TaxRegionDto,
};
use crate::models_gst::{
    GstCreditNoteDto, GstInvoiceDto, GstInvoiceLineDto, TaxConfigDto, TaxExemptionCertDto,
    TaxGstinProfileDto, TaxIdentifierDto, TaxIdentifierKind,
};
use crate::models_gst_inputs::{
    CaMonthlyPackDto, CreateEwayBillInput, CreateTaxExemptionCertInput, EwayBillDto,
    GenerateGstInvoiceInput, HsnGstRateDiscount, IssueCreditOrDebitNoteInput, LowerDeductionCertDto,
    ReviewTaxExemptionCertInput, SaveTaxConfigInput, TaxWithholdingEntryDto,
    UpsertGstinProfileInput, UpsertTaxIdentifierInput, WithholdingRuleConfig,
};
use crate::models_inputs::{
    CalculatedTaxSummary, CreateTaxRateInput, CreateTaxRateRuleInput, CreateTaxRegionInput,
    ManualTaxLineInput, ProviderConfigInput, ShippingTaxableInput, TaxCalculationContext,
    TaxableLineInput, UpdateTaxRateInput, UpdateTaxRegionInput,
};
use crate::pdf_invoice::{render_a4_gst_invoice_pdf, render_thermal_80mm_pos_pdf};
use crate::region_rate_service::TaxRegionRateService;
use crate::tax_identity_service::ResolvedTaxIdentifier;
use serde_json::Value;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CompanyId, CustomerId, EngineError, GstCreditNoteId, GstInvoiceId, RequestContext,
    SecretString, TaxRateId, TaxRateRuleId, TaxRegionId,
};

pub struct TaxService;

impl TaxService {
    // ---- Provider & Region/Rate CRUD ----
    pub async fn upsert_tax_provider_config(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        master_key: &SecretString, input: ProviderConfigInput, now_ms: i64,
    ) -> Result<TaxProviderDto, EngineError> {
        TaxRegionRateService::upsert_tax_provider_config(store, sink, ctx, master_key, input, now_ms).await
    }

    pub async fn list_tax_providers(store: &dyn SqlStore, ctx: &RequestContext) -> Result<Vec<TaxProviderDto>, EngineError> {
        TaxRegionRateService::list_tax_providers(store, ctx).await
    }

    pub async fn create_tax_region(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: CreateTaxRegionInput, now_ms: i64,
    ) -> Result<TaxRegionDto, EngineError> {
        TaxRegionRateService::create_tax_region(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_tax_region(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, region_id: &TaxRegionId, input: UpdateTaxRegionInput, now_ms: i64,
    ) -> Result<TaxRegionDto, EngineError> {
        TaxRegionRateService::update_tax_region(store, sink, ctx, region_id, input, now_ms).await
    }

    pub async fn delete_tax_region(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, region_id: &TaxRegionId, now_ms: i64,
    ) -> Result<(), EngineError> {
        TaxRegionRateService::delete_tax_region(store, sink, ctx, region_id, now_ms).await
    }

    pub async fn list_tax_regions(
        store: &dyn SqlStore, ctx: &RequestContext, limit: Option<u32>, offset: Option<u32>,
    ) -> Result<Vec<TaxRegionDto>, EngineError> {
        TaxRegionRateService::list_tax_regions(store, ctx, limit, offset).await
    }

    pub async fn create_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: CreateTaxRateInput, now_ms: i64,
    ) -> Result<TaxRateDto, EngineError> {
        TaxRegionRateService::create_tax_rate(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, input: UpdateTaxRateInput, now_ms: i64,
    ) -> Result<TaxRateDto, EngineError> {
        TaxRegionRateService::update_tax_rate(store, sink, ctx, rate_id, input, now_ms).await
    }

    pub async fn delete_tax_rate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, now_ms: i64,
    ) -> Result<(), EngineError> {
        TaxRegionRateService::delete_tax_rate(store, sink, ctx, rate_id, now_ms).await
    }

    pub async fn create_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, inputs: Vec<CreateTaxRateRuleInput>, now_ms: i64,
    ) -> Result<Vec<TaxRateRuleDto>, EngineError> {
        TaxRegionRateService::create_tax_rate_rules(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn delete_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rule_ids: &[TaxRateRuleId], now_ms: i64,
    ) -> Result<(), EngineError> {
        TaxRegionRateService::delete_tax_rate_rules(store, sink, ctx, rule_ids, now_ms).await
    }

    pub async fn set_tax_rate_rules(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, rate_id: &TaxRateId, inputs: Vec<CreateTaxRateRuleInput>, now_ms: i64,
    ) -> Result<Vec<TaxRateRuleDto>, EngineError> {
        TaxRegionRateService::set_tax_rate_rules(store, sink, ctx, rate_id, inputs, now_ms).await
    }

    // ---- Calculation, TaxLine Sync, Identities & Exemptions ----
    #[allow(clippy::too_many_arguments)]
    pub async fn calculate_and_sync_tax_lines(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, calc_ctx: &TaxCalculationContext,
        items: &[TaxableLineInput], shipping: &[ShippingTaxableInput], policy: ReplacementPolicy, now_ms: i64,
    ) -> Result<CalculatedTaxSummary, EngineError> {
        TaxCalculationService::calculate_and_sync_tax_lines(store, sink, ctx, calc_ctx, items, shipping, policy, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn apply_manual_tax_lines(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, order_or_cart_id: &str,
        country_code: &str, state_code: Option<&str>, provider_id: &str, lines: Vec<ManualTaxLineInput>, now_ms: i64,
    ) -> Result<Vec<TaxLineDto>, EngineError> {
        TaxCalculationService::apply_manual_tax_lines(store, sink, ctx, order_or_cart_id, country_code, state_code, provider_id, lines, now_ms).await
    }

    pub async fn freeze_order_tax_lines(
        store: &dyn SqlStore, ctx: &RequestContext, order_or_cart_id: &str, now_ms: i64,
    ) -> Result<(), EngineError> {
        TaxCalculationService::freeze_order_tax_lines(store, ctx, order_or_cart_id, now_ms).await
    }

    pub async fn upsert_tax_identifier(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, master_key: &SecretString,
        input: UpsertTaxIdentifierInput, now_ms: i64,
    ) -> Result<TaxIdentifierDto, EngineError> {
        TaxCalculationService::upsert_tax_identifier(store, sink, ctx, master_key, input, now_ms).await
    }

    pub async fn resolve_tax_identifier(
        store: &dyn SqlStore, ctx: &RequestContext, master_key: &SecretString, cart_override_id: Option<&str>,
        company_id: Option<&CompanyId>, customer_id: Option<&CustomerId>, kind: TaxIdentifierKind,
    ) -> Result<Option<ResolvedTaxIdentifier>, EngineError> {
        TaxCalculationService::resolve_tax_identifier(store, ctx, master_key, cart_override_id, company_id, customer_id, kind).await
    }

    pub async fn create_tax_exemption_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: CreateTaxExemptionCertInput, now_ms: i64,
    ) -> Result<TaxExemptionCertDto, EngineError> {
        TaxCalculationService::create_tax_exemption_cert(store, sink, ctx, input, now_ms).await
    }

    pub async fn review_tax_exemption_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: ReviewTaxExemptionCertInput, now_ms: i64,
    ) -> Result<TaxExemptionCertDto, EngineError> {
        TaxCalculationService::review_tax_exemption_cert(store, sink, ctx, input, now_ms).await
    }

    // ---- India GST, NIC e-Invoice, e-Waybill, TDS/TCS, PDF & CA Monthly Pack ----
    pub async fn save_tax_config(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: SaveTaxConfigInput, now_ms: i64,
    ) -> Result<TaxConfigDto, EngineError> {
        GstService::save_tax_config(store, sink, ctx, input, now_ms).await
    }

    pub async fn upsert_gstin_profile(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: UpsertGstinProfileInput, now_ms: i64,
    ) -> Result<TaxGstinProfileDto, EngineError> {
        GstService::upsert_gstin_profile(store, sink, ctx, input, now_ms).await
    }

    pub async fn generate_gst_invoice(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: GenerateGstInvoiceInput, now_ms: i64,
    ) -> Result<(GstInvoiceDto, Vec<GstInvoiceLineDto>), EngineError> {
        GstService::generate_gst_invoice(store, sink, ctx, input, now_ms).await
    }

    pub async fn cancel_gst_invoice(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, invoice_id: &GstInvoiceId, reason: &str, now_ms: i64,
    ) -> Result<GstInvoiceDto, EngineError> {
        GstService::cancel_gst_invoice(store, sink, ctx, invoice_id, reason, now_ms).await
    }

    pub async fn issue_credit_or_debit_note(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: IssueCreditOrDebitNoteInput, now_ms: i64,
    ) -> Result<GstCreditNoteDto, EngineError> {
        GstService::issue_credit_or_debit_note(store, sink, ctx, input, now_ms).await
    }

    pub fn build_nic_einvoice_json_v1_1(
        invoice: &GstInvoiceDto, lines: &[GstInvoiceLineDto], promo_discounts: &[HsnGstRateDiscount],
    ) -> Result<Value, EngineError> {
        build_nic_einvoice_json_v1_1(invoice, lines, promo_discounts)
    }

    pub async fn mark_irn_pending(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, inv_id: &GstInvoiceId, now_ms: i64,
    ) -> Result<GstInvoiceDto, EngineError> {
        mark_irn_pending(store, sink, ctx, inv_id, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_irn_generated(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, inv_id: &GstInvoiceId,
        irn: &str, ack_no: &str, ack_dt: &str, signed_qr_code: &str, signed_invoice_jwt: Option<&str>, now_ms: i64,
    ) -> Result<GstInvoiceDto, EngineError> {
        record_irn_generated(store, sink, ctx, inv_id, irn, ack_no, ack_dt, signed_qr_code, signed_invoice_jwt, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn recover_duplicate_irn_2150(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, inv_id: &GstInvoiceId,
        decoded_jwt_buyer_gstin: Option<&str>, decoded_jwt_total_minor: i64, irn: &str, ack_no: &str,
        ack_dt: &str, signed_qr_code: &str, now_ms: i64,
    ) -> Result<GstInvoiceDto, EngineError> {
        recover_duplicate_irn_2150(store, sink, ctx, inv_id, decoded_jwt_buyer_gstin, decoded_jwt_total_minor, irn, ack_no, ack_dt, signed_qr_code, now_ms).await
    }

    pub async fn create_eway_bill(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, input: CreateEwayBillInput, now_ms: i64,
    ) -> Result<EwayBillDto, EngineError> {
        ComplianceService::create_eway_bill(store, sink, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_lower_deduction_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, master_key: &SecretString,
        pan_raw: &str, section_code: &str, certificate_no: &str, reduced_rate_ppm: i64,
        limit_minor: i64, valid_from_ms: i64, valid_to_ms: i64, now_ms: i64,
    ) -> Result<LowerDeductionCertDto, EngineError> {
        ComplianceService::upsert_lower_deduction_cert(store, sink, ctx, master_key, pan_raw, section_code, certificate_no, reduced_rate_ppm, limit_minor, valid_from_ms, valid_to_ms, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_and_record_withholding(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, master_key: &SecretString,
        financial_year: &str, invoice_id: &GstInvoiceId, pan_raw: Option<&str>,
        rule: &WithholdingRuleConfig, now_ms: i64,
    ) -> Result<TaxWithholdingEntryDto, EngineError> {
        ComplianceService::evaluate_and_record_withholding(store, sink, ctx, master_key, financial_year, invoice_id, pan_raw, rule, now_ms).await
    }

    pub async fn reverse_withholding_on_credit_note(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, credit_note_id: &GstCreditNoteId, now_ms: i64,
    ) -> Result<Vec<TaxWithholdingEntryDto>, EngineError> {
        ComplianceService::reverse_withholding_on_credit_note(store, sink, ctx, credit_note_id, now_ms).await
    }

    pub fn render_a4_gst_invoice_pdf(
        ctx: &RequestContext, invoice: &GstInvoiceDto, lines: &[GstInvoiceLineDto], copy_legend: &str,
    ) -> Result<Vec<u8>, EngineError> {
        render_a4_gst_invoice_pdf(ctx, invoice, lines, copy_legend)
    }

    pub fn render_thermal_80mm_pos_pdf(
        ctx: &RequestContext, invoice: &GstInvoiceDto, lines: &[GstInvoiceLineDto],
    ) -> Result<Vec<u8>, EngineError> {
        render_thermal_80mm_pos_pdf(ctx, invoice, lines)
    }

    pub async fn build_and_persist_ca_monthly_pack(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, period_yyyymm: &str, now_ms: i64,
    ) -> Result<CaMonthlyPackDto, EngineError> {
        build_and_persist_ca_monthly_pack(store, sink, ctx, period_yyyymm, now_ms).await
    }
}
