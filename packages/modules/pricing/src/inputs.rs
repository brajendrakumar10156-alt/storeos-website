//! Request & evaluation context DTOs for `storeos-pricing`.

use crate::models::{
    FormulaMode, InheritanceStopLevel, PriceListStatus, PriceListType, PriceRuleOperator,
    RulePrecedenceMode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerId, PriceId, PriceListId, PriceSetId, ProductId, RegionId,
    SalesChannelId, SellerId, VariantId,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePriceSetInput {
    pub variant_id: VariantId,
    pub title: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    #[serde(default)]
    pub prices: Vec<UpsertPriceInput>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPriceRuleInput {
    pub attribute: String,
    pub value: String,
    pub operator: PriceRuleOperator,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPriceInput {
    pub id: Option<PriceId>,
    pub expected_version: Option<i64>,
    pub price_list_id: Option<PriceListId>,
    pub title: Option<String>,
    pub currency_code: CurrencyCode,
    /// Authoritative decimal string (e.g. `"499.00"`, `"1.250"` for KWD, `"500"` for JPY). If omitted, `amount_minor` is used.
    pub amount_major_str: Option<String>,
    pub amount_minor: Option<i64>,
    pub compare_at_minor: Option<i64>,
    pub cost_minor: Option<i64>,
    pub min_margin_minor: Option<i64>,
    pub max_margin_minor: Option<i64>,
    pub max_discount_bps: Option<i64>,
    #[serde(default)]
    pub formula_mode: FormulaMode,
    #[serde(default)]
    pub formula_bps: i64,
    pub formula_round_multiple: Option<i64>,
    #[serde(default)]
    pub formula_surcharge_minor: i64,
    #[serde(default = "default_min_qty")]
    pub min_quantity: i64,
    pub max_quantity: Option<i64>,
    pub seller_id: Option<SellerId>,
    #[serde(default)]
    pub rules: Vec<UpsertPriceRuleInput>,
    #[serde(default)]
    pub enforce_cost_floor: bool,
}

const fn default_min_qty() -> i64 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePriceListRuleInput {
    pub attribute: String,
    pub values: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePriceListInput {
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub list_type: PriceListType,
    #[serde(default = "default_draft_status")]
    pub status: PriceListStatus,
    #[serde(default)]
    pub precedence_priority: i64,
    #[serde(default = "default_true")]
    pub merge_allowed: bool,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    #[serde(default)]
    pub rules: Vec<CreatePriceListRuleInput>,
    #[serde(default)]
    pub product_ids: Vec<ProductId>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

const fn default_draft_status() -> PriceListStatus {
    PriceListStatus::Draft
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdatePriceListInput {
    pub price_list_id: PriceListId,
    pub expected_version: i64,
    pub title: Option<String>,
    pub description: Option<String>,
    pub list_type: Option<PriceListType>,
    pub status: Option<PriceListStatus>,
    pub precedence_priority: Option<i64>,
    pub merge_allowed: Option<bool>,
    pub starts_at_ms: Option<Option<i64>>,
    pub ends_at_ms: Option<Option<i64>>,
    pub rules: Option<Vec<CreatePriceListRuleInput>>,
    pub product_ids: Option<Vec<ProductId>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPricePreferenceInput {
    pub attribute: String,
    pub value: Option<String>,
    pub is_tax_inclusive: bool,
    #[serde(default)]
    pub default_tax_bps: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertCurrencyPricingRuleInput {
    pub currency_code: CurrencyCode,
    pub charm_ending_minor: Option<i64>,
    #[serde(default)]
    pub fx_margin_bps: i64,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PriceSetFilter {
    #[serde(default)]
    pub price_set_ids: Vec<PriceSetId>,
    #[serde(default)]
    pub variant_ids: Vec<VariantId>,
    pub with_deleted: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PricingEvaluationContext {
    pub currency_code: CurrencyCode,
    #[serde(default = "default_min_qty")]
    pub quantity: i64,
    pub region_id: Option<RegionId>,
    pub country_code: Option<String>,
    pub customer_id: Option<CustomerId>,
    #[serde(default)]
    pub customer_group_ids: Vec<String>,
    pub company_id: Option<CompanyId>,
    pub sales_channel_id: Option<SalesChannelId>,
    pub offer_id: Option<String>,
    pub product_id: Option<ProductId>,
    #[serde(default)]
    pub precedence_mode: RulePrecedenceMode,
    #[serde(default)]
    pub inheritance_stop: InheritanceStopLevel,
    pub active_tax_bps: Option<i64>,
    pub default_tax_bps: Option<i64>,
    #[serde(default)]
    pub custom_attributes: Map<String, Value>,
    #[serde(default)]
    pub enforce_max_discount_guard: bool,
    #[serde(default)]
    pub enforce_below_cost_guard: bool,
}
