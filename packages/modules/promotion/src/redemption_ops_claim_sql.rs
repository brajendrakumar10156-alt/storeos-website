//! Pure FX/attribute-budget math, coupon resolution, and SQL statement builders for checkout claims.

use crate::errors::PromotionModuleError;
use crate::models::{
    BudgetType, CampaignBudgetRecord, PaymentQuoteStatus, PromotionCodeRecord, PromotionRecord,
    PromotionRedemptionRecord,
};
use crate::models_requests::ClaimCheckoutPromoItem;
use crate::repository_codes::CodeRepository;
use crate::repository_quotes::QuoteRepository;
use crate::validators::{hmac_code_hex, mask_code_display, normalize_coupon_code};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CampaignBudgetUsageId, D1_MAX_SAFE_INT, EngineError, PromotionRedemptionId, RequestContext,
};

/// Resolves an attribute budget lookup key and display mask strictly by `budget.attribute_key`.
pub fn resolve_budget_attr_value<'a>(
    attr_key: Option<&str>,
    customer_id: Option<&'a str>,
    customer_identity_hmac: Option<&'a str>,
    card_alias_hmac: Option<&'a str>,
) -> Result<(&'a str, String), EngineError> {
    let raw_key = attr_key.map(str::trim).unwrap_or("");
    let val = match raw_key.to_ascii_lowercase().as_str() {
        "customer_id" => customer_id.filter(|s| !s.is_empty()),
        "customer_identity_hmac" | "customer_identity" | "email" | "phone" => {
            customer_identity_hmac.filter(|s| !s.is_empty())
        }
        "card_alias_hmac" | "card_alias" => card_alias_hmac.filter(|s| !s.is_empty()),
        _ => {
            return Err(PromotionModuleError::Validation {
                code: "UNSUPPORTED_BUDGET_ATTRIBUTE",
                message: format!("Unsupported budget attribute_key '{raw_key}'"),
            }
            .into());
        }
    };
    let some_val = val.ok_or_else(|| PromotionModuleError::Validation {
        code: "BUDGET_ATTRIBUTE_REQUIRED",
        message: format!("Attribute '{raw_key}' is required for attribute-scoped campaign budget"),
    })?;
    Ok((some_val, mask_code_display(some_val)))
}

/// Converts a cart-currency discount amount into campaign budget currency using `fx_rate_ppm`.
pub fn compute_budget_minor_delta(
    budget: &CampaignBudgetRecord,
    cart_currency: &str,
    cart_minor: i64,
    fx_rate_ppm: i64,
) -> Result<i64, EngineError> {
    match budget.budget_type {
        BudgetType::Usage | BudgetType::UseByAttribute => Ok(1),
        BudgetType::Spend | BudgetType::SpendByAttribute => {
            let clean_minor = cart_minor.max(0);
            let same_cur = budget
                .currency_code
                .as_deref()
                .is_none_or(|c| c.eq_ignore_ascii_case(cart_currency));
            if same_cur {
                return Ok(clean_minor);
            }
            if !budget.allow_fx_conversion {
                return Err(PromotionModuleError::Validation {
                    code: "CURRENCY_MISMATCH",
                    message: "Campaign budget currency differs and FX conversion is disabled"
                        .to_string(),
                }
                .into());
            }
            if fx_rate_ppm <= 0 {
                return Err(PromotionModuleError::Validation {
                    code: "INVALID_FX_RATE",
                    message: "fx_rate_ppm must be positive when converting budget currency"
                        .to_string(),
                }
                .into());
            }
            let num = i128::from(clean_minor)
                .checked_mul(i128::from(fx_rate_ppm))
                .and_then(|v| v.checked_add(500_000))
                .ok_or(EngineError::MathOverflow)?;
            let scaled = num / 1_000_000_i128;
            if scaled > i128::from(D1_MAX_SAFE_INT) {
                return Err(EngineError::MathOverflow);
            }
            i64::try_from(scaled).map_err(|_| EngineError::MathOverflow)
        }
    }
}

pub async fn validate_and_resolve_claim_code(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    p: &PromotionRecord,
    provided_code: Option<&str>,
    cart_or_order: &str,
    hmac_pepper: &[u8],
    now_ms: i64,
) -> Result<Option<PromotionCodeRecord>, EngineError> {
    if let Some(raw_code) = provided_code {
        let norm = normalize_coupon_code(raw_code)?;
        if let Some(static_code) = p.code.as_deref()
            && static_code.eq_ignore_ascii_case(&norm)
        {
            return Ok(None);
        }
        let chmac = hmac_code_hex(ctx.shop_id.as_str(), hmac_pepper, &norm)?;
        let Some(cr) = CodeRepository::find_code_by_hmac(store, &ctx.shop_id, &chmac).await? else {
            return Err(PromotionModuleError::Validation {
                code: "PROMOTION_CODE_NOT_FOUND",
                message: "Provided coupon code does not belong to this promotion".to_string(),
            }
            .into());
        };
        if cr.promotion_id != p.id {
            return Err(PromotionModuleError::Validation {
                code: "CODE_PROMOTION_MISMATCH",
                message: "Coupon code does not belong to target promotion".to_string(),
            }
            .into());
        }
        let held_by_other = cr.held_cart_id.as_deref().is_some_and(|h| h != cart_or_order)
            && cr.held_until_ms.is_some_and(|until| until > now_ms);
        if cr.usage_limit == 1 && held_by_other {
            return Err(PromotionModuleError::Conflict {
                message: "Coupon code is currently held by another checkout".to_string(),
            }
            .into());
        }
        return Ok(Some(cr));
    }
    if !p.is_automatic {
        return Err(PromotionModuleError::Validation {
            code: "PROMOTION_CODE_REQUIRED",
            message: "Coupon code is required for non-automatic promotion".to_string(),
        }
        .into());
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub async fn append_quote_lock_stmts(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    p: &PromotionRecord,
    item: &ClaimCheckoutPromoItem,
    cart_or_order: &str,
    currency_code: &str,
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
    must_affect_one: &mut Vec<usize>,
) -> Result<(), EngineError> {
    let Some(qid) = &item.quote_id else {
        return Ok(());
    };
    let Some(quote) = QuoteRepository::find_quote_by_id(store, &ctx.shop_id, qid).await? else {
        return Err(PromotionModuleError::NotFound {
            entity: "PaymentOfferQuote",
            id: qid.to_string(),
        }
        .into());
    };
    if quote.promotion_id != p.id
        || quote.order_or_cart_id != cart_or_order
        || !quote.currency_code.eq_ignore_ascii_case(currency_code)
        || quote.offer_discount_minor != item.claimed_discount_minor
        || now_ms > quote.expires_at_ms
        || !matches!(quote.status, PaymentQuoteStatus::Quoted | PaymentQuoteStatus::Locked)
    {
        return Err(PromotionModuleError::Validation {
            code: "PAYMENT_QUOTE_MISMATCH",
            message: "Payment offer quote does not match checkout claim".to_string(),
        }
        .into());
    }
    stmts.push(SqlStmt::new(
        "UPDATE payment_offer_quotes
         SET status = 'VOID', version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND order_or_cart_id = ? AND promotion_id = ? AND status = 'LOCKED' AND id != ?",
        vec![now_ms.into(), (&ctx.shop_id).into(), cart_or_order.into(), (&p.id).into(), qid.into()],
    ));
    let q_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE payment_offer_quotes
         SET status = CASE WHEN status IN ('QUOTED', 'LOCKED') AND version = ? AND expires_at_ms >= ? THEN 'LOCKED' ELSE NULL END,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ?",
        vec![quote.version.into(), now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), qid.into()],
    ));
    must_affect_one.push(q_idx);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn append_budget_and_promo_stmts(
    ctx: &RequestContext,
    p: &PromotionRecord,
    budget: Option<&CampaignBudgetRecord>,
    code_rec: Option<&PromotionCodeRecord>,
    retry_released: Option<&PromotionRedemptionRecord>,
    rid: &PromotionRedemptionId,
    item: &ClaimCheckoutPromoItem,
    cart_or_order: &str,
    order_group_id: Option<&str>,
    deduction_key: &str,
    cust_id_str: Option<&str>,
    cust_hmac: Option<&str>,
    card_alias_hmac: Option<&str>,
    currency_code: &str,
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
    must_affect_one: &mut Vec<usize>,
) -> Result<(), EngineError> {
    if let Some(b) = budget {
        let debit = compute_budget_minor_delta(b, currency_code, item.claimed_discount_minor, item.fx_rate_ppm)?;
        if matches!(b.budget_type, BudgetType::UseByAttribute | BudgetType::SpendByAttribute) {
            let (attr_val, attr_masked) =
                resolve_budget_attr_value(b.attribute_key.as_deref(), cust_id_str, cust_hmac, card_alias_hmac)?;
            let uid = CampaignBudgetUsageId::new();
            stmts.push(SqlStmt::new(
                "INSERT OR IGNORE INTO campaign_budget_usages (id, shop_id, budget_id, attribute_value_hmac, attribute_value_masked, used_minor, version, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, 0, 1, ?, NULL)",
                vec![(&uid).into(), (&ctx.shop_id).into(), (&b.id).into(), attr_val.into(), attr_masked.into(), now_ms.into()],
            ));
            let u_idx = stmts.len();
            stmts.push(SqlStmt::new(
                "UPDATE campaign_budget_usages
                 SET used_minor = CASE
                       WHEN (SELECT limit_per_attr_minor FROM campaign_budgets WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL) IS NULL
                         OR (used_minor + ?) <= (SELECT limit_per_attr_minor FROM campaign_budgets WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL)
                       THEN used_minor + ? ELSE NULL END,
                     version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND budget_id = ? AND attribute_value_hmac = ? AND deleted_at_ms IS NULL",
                vec![
                    (&ctx.shop_id).into(), (&b.id).into(), debit.into(),
                    (&ctx.shop_id).into(), (&b.id).into(), debit.into(), now_ms.into(),
                    (&ctx.shop_id).into(), (&b.id).into(), attr_val.into(),
                ],
            ));
            must_affect_one.push(u_idx);
        }
        let b_idx = stmts.len();
        stmts.push(SqlStmt::new(
            "UPDATE campaign_budgets
             SET used_minor = CASE WHEN (limit_minor IS NULL OR (used_minor + ?) <= limit_minor) THEN used_minor + ? ELSE NULL END,
                 version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![debit.into(), debit.into(), now_ms.into(), (&ctx.shop_id).into(), (&b.id).into()],
        ));
        must_affect_one.push(b_idx);
    }

    let p_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE promotions
         SET usage_claims_count = CASE
               WHEN status = 'ACTIVE' AND deleted_at_ms IS NULL
                AND (usage_limit IS NULL OR (used_count + usage_claims_count) < usage_limit)
                AND (? IS NULL OR (SELECT COUNT(*) FROM promotion_redemptions r WHERE r.shop_id = ? AND r.promotion_id = ? AND r.status IN ('CLAIMED', 'COMMITTED') AND ((? IS NOT NULL AND r.customer_id = ?) OR (? IS NOT NULL AND r.customer_identity_hmac = ?))) < ?)
                AND (? IS NULL OR (SELECT COUNT(*) FROM promotion_redemptions r WHERE r.shop_id = ? AND r.promotion_id = ? AND r.status IN ('CLAIMED', 'COMMITTED') AND r.card_alias_hmac = ?) < ?)
               THEN usage_claims_count + 1 ELSE NULL END,
             version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ?",
        vec![
            opt_i64(p.per_customer_limit), (&ctx.shop_id).into(), (&p.id).into(),
            opt_str(cust_id_str), opt_str(cust_id_str), opt_str(cust_hmac), opt_str(cust_hmac),
            opt_i64(p.per_customer_limit), opt_i64(p.per_card_alias_limit),
            (&ctx.shop_id).into(), (&p.id).into(), opt_str(card_alias_hmac),
            opt_i64(p.per_card_alias_limit), now_ms.into(), (&ctx.shop_id).into(), (&p.id).into(),
        ],
    ));
    must_affect_one.push(p_idx);

    if let Some(cr) = code_rec {
        let c_idx = stmts.len();
        stmts.push(SqlStmt::new(
            "UPDATE promotion_codes
             SET status = CASE
                   WHEN status NOT IN ('REVOKED', 'USED')
                    AND (usage_limit > 1 OR status = 'UNUSED' OR (status = 'HELD' AND (held_cart_id = ? OR held_until_ms IS NULL OR held_until_ms <= ?)))
                    AND (used_count + usage_claims_count) < usage_limit
                   THEN CASE WHEN usage_limit = 1 THEN 'CLAIMED' ELSE status END
                   ELSE NULL END,
                 usage_claims_count = usage_claims_count + 1,
                 claimed_by_customer_id = COALESCE(claimed_by_customer_id, ?),
                 version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![cart_or_order.into(), now_ms.into(), opt_str(cust_id_str), now_ms.into(), (&ctx.shop_id).into(), (&cr.id).into()],
        ));
        must_affect_one.push(c_idx);
    }

    let r_idx = stmts.len();
    if let Some(ex) = retry_released {
        stmts.push(SqlStmt::new(
            "UPDATE promotion_redemptions
             SET promotion_code_id = ?, customer_id = ?, customer_identity_hmac = ?, card_alias_hmac = ?,
                 currency_code = ?, fx_rate_ppm = ?,
                 status = CASE WHEN status = 'RELEASED' AND version = ? THEN 'CLAIMED' ELSE NULL END,
                 claimed_discount_minor = ?, reversed_discount_minor = 0, seller_cost_minor = ?, platform_cost_minor = ?,
                 seller_shares_json = ?, hsn_gst_shares_json = ?, line_shares_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![
                code_rec.map(|c| (&c.id).into()).unwrap_or(SqlValue::Null),
                opt_str(cust_id_str), opt_str(cust_hmac), opt_str(card_alias_hmac),
                currency_code.into(), item.fx_rate_ppm.into(), ex.version.into(),
                item.claimed_discount_minor.into(), item.seller_cost_minor.into(), item.platform_cost_minor.into(),
                item.seller_shares_json.clone().into(), item.hsn_gst_shares_json.clone().into(), item.line_shares_json.clone().into(),
                now_ms.into(), (&ctx.shop_id).into(), (&ex.id).into(),
            ],
        ));
    } else {
        stmts.push(SqlStmt::new(
            "INSERT INTO promotion_redemptions (id, shop_id, promotion_id, campaign_id, promotion_code_id, order_or_cart_id, order_group_id, deduction_key, customer_id, customer_identity_hmac, card_alias_hmac, currency_code, fx_rate_ppm, status, claimed_discount_minor, reversed_discount_minor, seller_cost_minor, platform_cost_minor, seller_shares_json, hsn_gst_shares_json, line_shares_json, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'CLAIMED', ?, 0, ?, ?, ?, ?, ?, 1, ?, ?)",
            vec![
                rid.into(), (&ctx.shop_id).into(), (&p.id).into(),
                p.campaign_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                code_rec.map(|c| (&c.id).into()).unwrap_or(SqlValue::Null),
                cart_or_order.into(), opt_str(order_group_id), deduction_key.into(),
                opt_str(cust_id_str), opt_str(cust_hmac), opt_str(card_alias_hmac),
                currency_code.into(), item.fx_rate_ppm.into(), item.claimed_discount_minor.into(),
                item.seller_cost_minor.into(), item.platform_cost_minor.into(),
                item.seller_shares_json.clone().into(), item.hsn_gst_shares_json.clone().into(), item.line_shares_json.clone().into(),
                now_ms.into(), now_ms.into(),
            ],
        ));
    }
    must_affect_one.push(r_idx);
    Ok(())
}

fn opt_str(v: Option<&str>) -> SqlValue {
    v.map(Into::into).unwrap_or(SqlValue::Null)
}

fn opt_i64(v: Option<i64>) -> SqlValue {
    v.map(Into::into).unwrap_or(SqlValue::Null)
}
