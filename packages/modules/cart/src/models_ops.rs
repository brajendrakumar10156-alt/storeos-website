//! Operational DTOs: recovery tokens, reorder links, split checkout plans, readiness,
//! quote exports, checkout preview, and returning-shopper health sweep warnings.

use crate::models::{CartCreditLineDto, CartTotalsBreakdown, CreditLineKind};
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CartId, CartLineItemId, CartRecoveryTokenId, CompanyId, CurrencyCode, CustomerId,
    OrderGroupId, OrderId, ProductId, ReorderLinkId, SellerId, ShopId, VariantId,
};
use strum::{Display, EnumString};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum RecoveryChannel {
    Email,
    Whatsapp,
    Sms,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecoveryDecision {
    Invalid,
    AlreadyRestored { cart_id: CartId },
    LoginRequired { cart_id: CartId, expected_customer_id: CustomerId },
    Ready { cart_id: CartId, item_count: i64, total_minor: i64, currency_code: CurrencyCode },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartRecoveryTokenDto {
    pub id: CartRecoveryTokenId,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub token_sha256: String,
    pub stage: u8,
    pub channel: RecoveryChannel,
    pub expires_at_ms: i64,
    pub consumed_at_ms: Option<i64>,
    pub consumed_by_cart_id: Option<CartId>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderSnapshotItem {
    pub product_id: Option<ProductId>,
    pub variant_id: Option<VariantId>,
    pub seller_id: Option<SellerId>,
    pub sku: Option<String>,
    pub title: String,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub line_checksum_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderCartLinkDto {
    pub id: ReorderLinkId,
    pub shop_id: ShopId,
    pub source_order_id: OrderId,
    pub customer_id: Option<CustomerId>,
    pub relative_path: String,
    pub items: Vec<ReorderSnapshotItem>,
    pub max_uses: i64,
    pub used_count: i64,
    pub expires_at_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum PaymentCoverageStatus {
    None,
    Partial,
    Full,
    Overcharged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CheckoutReadinessStatus {
    Ready,
    PendingApproval,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatedSellerCreditLine {
    pub seller_key: String,
    pub seller_id: Option<SellerId>,
    pub kind: CreditLineKind,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub code_or_label: String,
    pub amount_minor: i64,
    pub source_credit_line_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerSplitSummary {
    pub seller_key: String,
    pub seller_id: Option<SellerId>,
    pub line_item_ids: Vec<CartLineItemId>,
    pub shipping_method_ids: Vec<String>,
    pub subtotal_before_credit_minor: i64,
    pub item_total_minor: i64,
    pub shipping_total_minor: i64,
    pub tax_total_minor: i64,
    pub discount_total_minor: i64,
    pub allocated_credits: Vec<AllocatedSellerCreditLine>,
    pub allocated_credit_total_minor: i64,
    pub payable_total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiSellerSplitPlan {
    pub cart_id: CartId,
    pub is_split_checkout: bool,
    pub seller_splits: Vec<SellerSplitSummary>,
    pub totals: CartTotalsBreakdown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutReadinessReport {
    pub cart_id: CartId,
    pub status: CheckoutReadinessStatus,
    pub payment_coverage_status: PaymentCoverageStatus,
    pub payable_total_minor: i64,
    pub payment_covered_minor: i64,
    pub advance_required_minor: i64,
    pub cod_remaining_minor: i64,
    pub requires_b2b_approval: bool,
    pub approval_reasons: Vec<String>,
    pub blocking_issues: Vec<String>,
    pub context_hash_sha256: String,
    pub split_plan: MultiSellerSplitPlan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartCheckoutPreviewDto {
    pub cart_id: CartId,
    pub totals: CartTotalsBreakdown,
    pub advance_prepaid_required_minor: i64,
    pub cod_collect_minor: i64,
    pub context_hash_sha256: String,
    pub extension_issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartCompletionClaimOutcome {
    pub cart_id: CartId,
    pub already_completed: bool,
    pub completed_order_id: Option<OrderId>,
    pub completed_order_group_id: Option<OrderGroupId>,
    pub readiness: Option<CheckoutReadinessReport>,
    pub lock_owner_token: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE", ascii_case_insensitive)]
pub enum CartSweepWarningKind {
    RemovedUnbuyableItem,
    CappedItemQuantity,
    RemovedInvalidCoupon,
    ClearedInvalidCollectionPoint,
    RemovedOrphanShippingMethod,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartSweepWarning {
    pub kind: CartSweepWarningKind,
    pub reference_id: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartSweepReport {
    pub cart_id: CartId,
    pub mutated: bool,
    pub warnings: Vec<CartSweepWarning>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct B2bQuoteLineSnapshot {
    pub line_item_id: CartLineItemId,
    pub variant_id: Option<VariantId>,
    pub sku: Option<String>,
    pub title: String,
    pub hsn_code: Option<String>,
    pub quantity: i64,
    pub unit_price_minor: i64,
    pub subtotal_minor: i64,
    pub tax_total_minor: i64,
    pub total_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct B2bQuoteExportDto {
    pub quote_reference: String,
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub customer_id: Option<CustomerId>,
    pub company_id: Option<CompanyId>,
    pub po_number: Option<String>,
    pub tax_identifier_kind: Option<String>,
    pub tax_identifier_value: Option<String>,
    pub currency_code: CurrencyCode,
    pub lines: Vec<B2bQuoteLineSnapshot>,
    pub totals: CartTotalsBreakdown,
    pub credit_lines: Vec<CartCreditLineDto>,
    pub context_hash_sha256: String,
    pub valid_until_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLockRecord {
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub owner_token: String,
    pub acquired_at_ms: i64,
    pub expires_at_ms: i64,
}
