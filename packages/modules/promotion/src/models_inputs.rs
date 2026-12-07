//! Authoritative evaluation context, line/shipping/payment inputs, and return/export models.

use crate::models_enums::DocumentKind;
pub use crate::models_requests::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use storeos_currency::{CurrencyRateFactorDto, FxExchangeTable};
use storeos_kernel::types::{CurrencyCode, CustomerId, PromotionCodeBatchId};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionLineInput {
    pub line_id: String,
    pub product_id: String,
    pub variant_id: String,
    pub seller_id: Option<String>,
    pub product_type_id: Option<String>,
    #[serde(default)]
    pub category_ids: Vec<String>,
    #[serde(default)]
    pub collection_ids: Vec<String>,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    pub hsn_code: Option<String>,
    pub gst_rate_ppm: i64,
    pub is_discountable: bool,
    pub is_giftcard: bool,
    pub is_b2b_negotiated: bool,
    #[serde(default)]
    pub has_materialized_catalog_discount: bool,
    #[serde(default = "default_true_input")]
    pub catalog_stacks_with_cart: bool,
    pub compare_at_unit_minor: Option<i64>,
    pub unit_price_minor: i64,
    pub tax_inclusive_unit_minor: Option<i64>,
    pub quantity: i64,
    pub weight_grams: i64,
    pub volume_cm3: i64,
    pub free_shipping_ineligible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionShippingInput {
    pub shipping_method_id: String,
    pub shipping_option_id: Option<String>,
    pub courier_id: Option<String>,
    pub seller_id: Option<String>,
    pub amount_minor: i64,
    pub tax_inclusive_amount_minor: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromotionPaymentInput {
    pub method_kind: String,
    pub card_bin: Option<String>,
    pub card_network: Option<String>,
    pub issuer_bank_code: Option<String>,
    pub card_type: Option<String>,
    pub card_segment: Option<String>,
    pub card_country: Option<String>,
    pub card_alias_hmac: Option<String>,
    pub upi_app_name: Option<String>,
    pub upi_handle_suffix: Option<String>,
    pub upi_source: Option<String>,
    pub wallet_provider: Option<String>,
    pub emi_tenure_months: Option<u16>,
    pub gateway_fee_minor: i64,
}

impl PromotionPaymentInput {
    /// Server-derived prepaid flag from non-COD instrument kind (ignores any untrusted client flags).
    pub fn is_server_verified_prepaid(&self) -> bool {
        let kind = self.method_kind.trim().to_ascii_lowercase();
        !kind.is_empty() && kind != "cod" && kind != "cash_on_delivery"
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromoFxSnapshot {
    pub base_currency: CurrencyCode,
    #[serde(default)]
    pub rates: Vec<CurrencyRateFactorDto>,
    pub expires_at_ms: i64,
}

impl PromoFxSnapshot {
    pub fn to_fx_table(&self) -> FxExchangeTable {
        let mut map = HashMap::with_capacity(self.rates.len());
        for r in &self.rates {
            map.insert(r.currency, r.clone());
        }
        FxExchangeTable {
            base_currency: self.base_currency,
            rates: map,
            expires_at_ms: self.expires_at_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotionEvalContext {
    pub shop_id: String,
    pub order_or_cart_id: String,
    pub order_group_id: Option<String>,
    #[serde(default)]
    pub document_kind: DocumentKind,
    #[serde(default = "default_true_input")]
    pub recalculate_shipping_promotions: bool,
    pub sales_channel_id: Option<String>,
    pub country_code: Option<String>,
    pub province_code: Option<String>,
    pub postal_code: Option<String>,
    pub currency_code: CurrencyCode,
    pub fx_snapshot: Option<PromoFxSnapshot>,
    pub eval_time_ms: i64,
    pub timezone_offset_secs: i32,
    pub customer_id: Option<CustomerId>,
    #[serde(default)]
    pub customer_group_ids: Vec<String>,
    pub company_id: Option<String>,
    pub is_staff: bool,
    pub completed_orders_count: i64,
    pub days_since_last_completed_order: Option<i64>,
    pub lifetime_paid_spend_minor: i64,
    pub customer_identity_hmac: Option<String>,
    pub rto_risk_score: u8,
    pub disable_promotions: bool,
    pub locale: Option<String>,
    #[serde(default)]
    pub lines: Vec<PromotionLineInput>,
    #[serde(default)]
    pub shipping_methods: Vec<PromotionShippingInput>,
    pub payment: Option<PromotionPaymentInput>,
    #[serde(default)]
    pub entered_coupon_codes: Vec<String>,
    #[serde(default)]
    pub parked_coupon_codes: Vec<String>,
    pub visit_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnItemQtyInput {
    pub line_id: String,
    pub seller_id: Option<String>,
    pub quantity: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromoExportRow {
    pub promotion_code: String,
    pub promo_type: String,
    pub status: String,
    pub usage_limit: Option<i64>,
    pub used_count: i64,
    pub gst_mode: String,
    pub total_discount_minor: i64,
    pub batch_id: Option<PromotionCodeBatchId>,
}

const fn default_true_input() -> bool {
    true
}
