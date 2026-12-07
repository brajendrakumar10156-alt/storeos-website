//! Composable boolean Rule Builder AST (`And`, `Or`, `Xor`, `Not`, `MatchAllLineItems`, `FilterGoods`)
//! plus payment/temporal/customer/visit-path leaf predicates and evaluation hints.

use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, EnumString, Display)]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RuleOp {
    Eq,
    Ne,
    In,
    Nin,
    Gt,
    Gte,
    Lt,
    Lte,
    Between,
    Empty,
    Prefix,
    MatchesPattern,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, EnumString, Display)]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FilterAggregate {
    Count,
    Subtotal,
    TotalQuantity,
    TotalWeightGrams,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineFilterSpec {
    #[serde(default)]
    pub product_ids: Vec<String>,
    #[serde(default)]
    pub variant_ids: Vec<String>,
    #[serde(default)]
    pub category_ids: Vec<String>,
    #[serde(default)]
    pub collection_ids: Vec<String>,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default)]
    pub hsn_codes: Vec<String>,
    #[serde(default)]
    pub seller_ids: Vec<String>,
    #[serde(default)]
    pub min_unit_price_minor: Option<i64>,
    #[serde(default)]
    pub max_unit_price_minor: Option<i64>,
    #[serde(default)]
    pub exclude_sale_items: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RulePredicate {
    CartSubtotal { op: RuleOp, values: Vec<i64> },
    CartQuantity { op: RuleOp, values: Vec<i64> },
    CartWeightGrams { op: RuleOp, values: Vec<i64> },
    CartVolumeCm3 { op: RuleOp, values: Vec<i64> },
    CurrencyCodeIn { codes: Vec<String> },
    CountryCodeIn { codes: Vec<String> },
    ProvinceCodeIn { codes: Vec<String> },
    PostalPrefixIn { prefixes: Vec<String> },
    SalesChannelIn { channel_ids: Vec<String> },
    CustomerGroupIn { group_ids: Vec<String> },
    CustomerIdIn { customer_ids: Vec<String> },
    CustomerIsFirstOrder { expected: bool },
    CustomerCompletedOrders { op: RuleOp, values: Vec<i64> },
    CustomerDaysSinceLastOrder { op: RuleOp, values: Vec<i64> },
    CustomerLifetimeSpendMinor { op: RuleOp, values: Vec<i64> },
    CustomerIsStaff { expected: bool },
    LineHasProduct { op: RuleOp, ids: Vec<String> },
    LineHasVariant { op: RuleOp, ids: Vec<String> },
    LineHasCategory { op: RuleOp, ids: Vec<String> },
    LineHasCollection { op: RuleOp, ids: Vec<String> },
    LineHasTag { op: RuleOp, ids: Vec<String> },
    LineHasHsn { op: RuleOp, codes: Vec<String> },
    LineHasSeller { op: RuleOp, seller_ids: Vec<String> },
    LineMinQty { min_qty: i64 },
    PaymentMethodKindIn { kinds: Vec<String> },
    PaymentIsPrepaid { expected: bool },
    PaymentBinPrefixIn { prefixes: Vec<String> },
    PaymentCardNetworkIn { networks: Vec<String> },
    PaymentIssuerBankIn { banks: Vec<String> },
    PaymentCardTypeIn { types: Vec<String> },
    PaymentCardSegmentIn { segments: Vec<String> },
    PaymentUpiAppIn { apps: Vec<String> },
    PaymentUpiHandleIn { handles: Vec<String> },
    PaymentUpiSourceIn { sources: Vec<String> },
    PaymentWalletIn { providers: Vec<String> },
    PaymentEmiTenureIn { months: Vec<u16> },
    VisitPathMatches { patterns: Vec<String> },
    DateRangeMs { start_ms: Option<i64>, end_ms: Option<i64> },
    /// 1 = Monday ..= 7 = Sunday (ISO weekday in customer's offset).
    WeekdayIn { iso_weekdays: Vec<u8> },
    /// Minutes from midnight (`0..=1439`). Supports overnight wraparound (`from_min > to_min`).
    TimeOfDayBetween { from_min: u16, to_min: u16 },
    BitmaskRequired { flags: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum RuleAstNode {
    All {
        children: Vec<RuleAstNode>,
    },
    Any {
        children: Vec<RuleAstNode>,
    },
    /// Matches iff EXACTLY ONE child evaluates to `true`.
    Xor {
        children: Vec<RuleAstNode>,
    },
    Not {
        child: Box<RuleAstNode>,
    },
    MatchAllLineItems {
        min_should_match: usize,
        predicate: Box<RuleAstNode>,
    },
    FilterGoods {
        filter: LineFilterSpec,
        aggregate: FilterAggregate,
        op: RuleOp,
        values: Vec<i64>,
    },
    Predicate(RulePredicate),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewEligibilityHint {
    pub promotion_id: String,
    pub code: Option<String>,
    #[serde(default)]
    pub is_automatic: bool,
    pub hint_code: String,
    pub min_spent_gap_minor: Option<i64>,
    pub min_qty_gap: Option<i64>,
    pub requires_customer_identity: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchedRuleState {
    pub eligible_line_ids: Vec<String>,
    pub total_matched_qty: i64,
    pub total_matched_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleEvalOutcome {
    pub matched: bool,
    pub state: MatchedRuleState,
    pub rejection_reason: Option<String>,
    pub preview_hint: Option<PreviewEligibilityHint>,
}
