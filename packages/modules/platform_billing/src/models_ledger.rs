//! GMV Fee Rule, Partner/Creator Revenue Share, LDC (`194-O`) & Payout Batch DTOs.

use crate::models::{
    PlatformFeeMode, PlatformFeeScope, PlatformLedgerStatus, PlatformPartnerKind,
    PlatformPayoutStatus,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CurrencyCode, Paise, PlatformFeeLedgerId, PlatformLdcId, PlatformPartnerId,
    PlatformPayoutBatchId, ShopId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformFeeTierSlab {
    pub up_to_minor: Option<i64>,
    pub fee_bps: u32,
    pub flat_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformPartnerDto {
    pub id: PlatformPartnerId,
    pub shop_id: Option<ShopId>,
    pub partner_kind: PlatformPartnerKind,
    pub slug: String,
    pub legal_name: String,
    pub default_share_bps: u32,
    pub platform_take_bps: u32,
    pub min_payout_minor: Paise,
    pub receivable_balance_minor: Paise,
    pub tds_section: String,
    pub tds_rate_bps: u32,
    pub no_pan_tds_rate_bps: u32,
    pub pan_masked: Option<String>,
    pub pan_entity_kind: Option<String>,
    pub status: String,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformFeeRuleDto {
    pub id: String,
    pub scope_kind: PlatformFeeScope,
    pub shop_id: Option<ShopId>,
    pub plan_key: Option<String>,
    pub gateway_id: Option<String>,
    pub priority: i64,
    pub fee_mode: PlatformFeeMode,
    pub fee_bps: u32,
    pub flat_minor: Paise,
    pub min_fee_minor: Option<Paise>,
    pub max_fee_minor: Option<Paise>,
    pub tiers: Vec<PlatformFeeTierSlab>,
    pub currency_code: CurrencyCode,
    pub basis_include_tax: bool,
    pub basis_include_shipping: bool,
    pub promo_bearer: String,
    pub fee_gst_rate_bps: u32,
    pub is_active: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformFeeLedgerEntryDto {
    pub id: PlatformFeeLedgerId,
    pub shop_id: ShopId,
    pub partner_id: Option<PlatformPartnerId>,
    pub entry_kind: String,
    pub source_ref_type: String,
    pub source_ref_id: String,
    pub idempotency_key: String,
    pub currency_code: CurrencyCode,
    pub gross_minor: i64,
    pub platform_fee_minor: i64,
    pub partner_share_minor: i64,
    pub fee_tax_minor: i64,
    pub fx_rate_bps: u32,
    pub payout_batch_id: Option<PlatformPayoutBatchId>,
    pub status: PlatformLedgerStatus,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformLowerDeductionCertDto {
    pub id: PlatformLdcId,
    pub partner_id: PlatformPartnerId,
    pub fy_label: String,
    pub certificate_no: String,
    pub tds_section: String,
    pub concessional_rate_bps: u32,
    pub limit_minor: Paise,
    pub utilized_minor: Paise,
    pub valid_from_ms: i64,
    pub valid_until_ms: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformPayoutBatchDto {
    pub id: PlatformPayoutBatchId,
    pub partner_id: PlatformPartnerId,
    pub shop_id: Option<ShopId>,
    pub fy_label: String,
    pub currency_code: CurrencyCode,
    pub gross_share_minor: Paise,
    pub reversal_offset_minor: Paise,
    pub fee_tax_deducted_minor: Paise,
    pub tds_minor: Paise,
    pub ldc_id: Option<PlatformLdcId>,
    pub ldc_utilized_minor: Paise,
    pub net_payout_minor: Paise,
    pub receivable_carried_minor: Paise,
    pub status: PlatformPayoutStatus,
    pub provider_payout_ref: Option<String>,
    pub utr_reference: Option<String>,
    pub idempotency_key: String,
    pub error_message: Option<String>,
    pub version: i64,
    pub created_at_ms: i64,
    pub settled_at_ms: Option<i64>,
}
