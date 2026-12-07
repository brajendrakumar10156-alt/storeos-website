//! Mutation & calculation I/O contracts for multi-jurisdiction tax rules and quotes (`storeos-tax`).

use crate::models::{
    RoundingMode, ShippingTaxStrategy, TaxLineTargetKind, TaxProviderCapabilities,
    TaxRateRuleReference, TaxScope, TaxabilityReason,
};
use crate::models_gst::{GstMode, TaxExemptionCertDto};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{CompanyId, CustomerId, ShopId, TaxRateId, TaxRegionId};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProviderConfigInput {
    pub provider_id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    #[serde(default)]
    pub capabilities: TaxProviderCapabilities,
    #[serde(default)]
    pub config_masked: Map<String, Value>,
    pub raw_credentials_json: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateTaxRegionInput {
    pub country_code: String,
    pub province_code: Option<String>,
    pub postal_pattern: Option<String>,
    pub postal_range_start: Option<i64>,
    pub postal_range_end: Option<i64>,
    pub parent_id: Option<TaxRegionId>,
    pub provider_id: Option<String>,
    #[serde(default)]
    pub default_combinable: bool,
    #[serde(default)]
    pub default_tax_rate_ppm: i64,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateTaxRegionInput {
    pub expected_version: i64,
    pub provider_id: Option<Option<String>>,
    pub default_combinable: Option<bool>,
    pub default_tax_rate_ppm: Option<i64>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTaxRateInput {
    pub tax_region_id: TaxRegionId,
    pub name: String,
    pub code: String,
    pub rate_ppm: i64,
    #[serde(default)]
    pub cess_ppm: i64,
    #[serde(default)]
    pub fixed_per_qty_minor: i64,
    #[serde(default)]
    pub tax_scope: TaxScope,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_combinable: bool,
    #[serde(default)]
    pub is_compound: bool,
    pub price_include_override: Option<bool>,
    pub customer_group_id: Option<String>,
    pub effective_from_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateTaxRateInput {
    pub expected_version: i64,
    pub name: Option<String>,
    pub code: Option<String>,
    pub rate_ppm: Option<i64>,
    pub cess_ppm: Option<i64>,
    pub is_default: Option<bool>,
    pub is_combinable: Option<bool>,
    pub is_compound: Option<bool>,
    pub price_include_override: Option<Option<bool>>,
    pub effective_from_ms: Option<Option<i64>>,
    pub expires_at_ms: Option<Option<i64>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateTaxRateRuleInput {
    pub tax_rate_id: TaxRateId,
    pub reference: TaxRateRuleReference,
    pub reference_id: String,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManualTaxLineInput {
    pub target_kind: TaxLineTargetKind,
    pub target_id: String,
    pub code: String,
    pub description: Option<String>,
    pub rate_ppm: i64,
    pub amount_minor: i64,
    pub is_inclusive: bool,
    pub taxability_reason: TaxabilityReason,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaxCalculationContext {
    pub shop_id: ShopId,
    pub order_or_cart_id: String,
    pub country_code: String,
    pub province_code: Option<String>,
    pub postal_code: Option<String>,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub customer_group_id: Option<String>,
    pub currency_decimal_digits: u8,
    pub automatic_taxes: bool,
    pub force_tax_calculation: bool,
    pub region_is_tax_inclusive: bool,
    pub india_gst_mode: Option<GstMode>,
    pub rounding_mode: RoundingMode,
    pub cash_rounding_interval_minor: i64,
    pub shipping_strategy: ShippingTaxStrategy,
    pub order_discount_minor: i64,
    pub is_buyer_exempt: bool,
    pub active_exemption_certs: Vec<TaxExemptionCertDto>,
    pub tax_date_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaxableLineInput {
    pub line_id: String,
    pub product_id: Option<String>,
    pub product_type_id: Option<String>,
    pub category_ids: Vec<String>,
    pub collection_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    pub hsn_code: Option<String>,
    pub is_service: bool,
    pub is_giftcard: bool,
    pub is_discountable: bool,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub line_discount_minor: i64,
    pub pref_is_tax_inclusive: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShippingTaxableInput {
    pub shipping_method_id: String,
    pub shipping_option_id: Option<String>,
    pub amount_minor: i64,
    pub pref_is_tax_inclusive: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CalculatedTaxLine {
    pub target_kind: TaxLineTargetKind,
    pub target_id: String,
    pub tax_rate_id: Option<TaxRateId>,
    pub provider_id: String,
    pub code: String,
    pub name: String,
    pub rate_ppm: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub gross_minor: i64,
    pub is_inclusive: bool,
    pub taxability_reason: TaxabilityReason,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CalculatedTaxSummary {
    pub preserve_existing_manual_only: bool,
    pub tax_lines: Vec<CalculatedTaxLine>,
    pub net_total_minor: i64,
    pub tax_total_minor: i64,
    pub round_off_minor: i64,
    pub grand_total_minor: i64,
}

const fn default_true() -> bool {
    true
}
