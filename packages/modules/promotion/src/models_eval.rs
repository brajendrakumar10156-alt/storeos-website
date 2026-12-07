//! Calculation outputs, India GST Sec 15(3) HSN buckets, marketplace shares, and anti-oracle diagnostics.

use crate::models::{CostBearer, GstDiscountMode, PaymentOfferMismatchPolicy, PromotionLane};
use crate::models_rules::PreviewEligibilityHint;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{PaymentOfferQuoteId, PromotionId};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineDiscountDelta {
    pub line_id: String,
    pub seller_id: Option<String>,
    pub promotion_id: PromotionId,
    pub payable_discount_minor: i64,
    pub ex_tax_discount_minor: i64,
    pub discounted_qty: i64,
    pub free_shipping_granted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingDiscountDelta {
    pub shipping_method_id: String,
    pub promotion_id: PromotionId,
    pub discount_minor: i64,
    pub ex_tax_discount_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiftLineRecommendation {
    pub promotion_id: PromotionId,
    pub variant_id: String,
    pub requested_qty: i64,
    pub granted_qty: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HsnGstDiscountShare {
    pub hsn_code: String,
    pub gst_rate_ppm: i64,
    pub discount_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerShareAllocation {
    pub seller_id: String,
    pub total_discount_minor: i64,
    pub seller_cost_minor: i64,
    pub platform_cost_minor: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerAttributionSummary {
    pub cost_bearer: CostBearer,
    pub shared_platform_bps: u16,
    pub total_discount_minor: i64,
    pub seller_cost_minor: i64,
    pub platform_cost_minor: i64,
    pub seller_shares: Vec<SellerShareAllocation>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GstDiscountBreakdown {
    pub gst_mode: GstDiscountMode,
    pub pre_supply_hsn_discounts: Vec<HsnGstDiscountShare>,
    pub post_tax_cash_discount_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOfferOutcome {
    pub promotion_id: PromotionId,
    pub quote_id: Option<PaymentOfferQuoteId>,
    pub instant_discount_minor: i64,
    pub cashback_minor: i64,
    pub mismatch_policy: PaymentOfferMismatchPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RejectionCode {
    /// Storefront anti-oracle uniform response masking unknown/expired/exhausted/ineligible codes.
    PromotionNotApplicable,
    DocumentsPromotionsDisabled,
    BudgetOrUsageExhausted,
    CurrencyMismatch,
    ChannelOrCountryMismatch,
    CustomerLimitOrIdentityRequired,
    RuleConditionUnmet,
    ExcludedOrOutbidInLane,
    ZeroBenefitPruned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectionDiagnostic {
    pub code_or_promo: String,
    pub rejection_code: RejectionCode,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedPromotionBreakdown {
    pub promotion_id: PromotionId,
    pub code: Option<String>,
    pub lane: PromotionLane,
    pub is_tax_inclusive: bool,
    pub payable_discount_minor: i64,
    pub ex_tax_discount_minor: i64,
    pub cashback_minor: i64,
    pub free_shipping_granted: bool,
    pub fx_rate_ppm: i64,
    pub gst_breakdown: GstDiscountBreakdown,
    pub seller_attribution: SellerAttributionSummary,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PromotionEvalResult {
    pub applied_promotions: Vec<AppliedPromotionBreakdown>,
    pub line_deltas: Vec<LineDiscountDelta>,
    pub shipping_deltas: Vec<ShippingDiscountDelta>,
    pub gift_recommendations: Vec<GiftLineRecommendation>,
    pub payment_offer: Option<PaymentOfferOutcome>,
    pub hsn_gst_discounts: Vec<HsnGstDiscountShare>,
    pub post_tax_cash_discount_minor: i64,
    pub total_merchandise_discount_minor: i64,
    pub total_shipping_discount_minor: i64,
    pub total_payment_discount_minor: i64,
    pub total_cashback_minor: i64,
    pub post_promo_subtotal_minor: i64,
    pub parked_valid_codes: Vec<String>,
    pub preview_hints: Vec<PreviewEligibilityHint>,
    pub diagnostics: Vec<RejectionDiagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineReversalDelta {
    pub line_id: String,
    pub seller_id: Option<String>,
    pub reversed_discount_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnReversalAllocation {
    pub total_reversed_minor: i64,
    pub seller_reversed_minor: i64,
    pub platform_reversed_minor: i64,
    pub line_reversals: Vec<LineReversalDelta>,
    pub hsn_gst_reversals: Vec<HsnGstDiscountShare>,
}
