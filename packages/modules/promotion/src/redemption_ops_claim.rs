//! Atomic single-batch checkout promotion claim orchestrator (`<= 12` items per batch).

use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{PromoBitmask, PromoStatus, PromotionRedemptionRecord, RedemptionStatus};
use crate::models_requests::ClaimCheckoutRequest;
use crate::redemption_ops_claim_sql::{
    append_budget_and_promo_stmts, append_quote_lock_stmts, validate_and_resolve_claim_code,
};
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::validators::{hmac_identity_hex, parse_json_array_str, validate_non_neg_safe_minor};
use std::collections::HashSet;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, PromotionRedemptionId, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};

const MAX_ITEMS_PER_CLAIM_BATCH: usize = 12;

pub fn guard_claim_write(ctx: &RequestContext, op: &str) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_cart", "write")
    } else {
        guard_write(ctx, &ctx.shop_id, "promotion_redemption", op)
    }
}

pub async fn claim_promotions_for_checkout_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: ClaimCheckoutRequest,
    hmac_pepper: &[u8],
    now_ms: i64,
) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
    guard_claim_write(ctx, "create")?;
    let cart_or_order =
        require_non_empty(&req.order_or_cart_id, "INVALID_CART_ID", "order_or_cart_id", 128)?;
    let currency_code =
        require_non_empty(&req.currency_code, "INVALID_CURRENCY", "currency_code", 8)?
            .to_ascii_uppercase();
    if req.items.is_empty() {
        return Ok(Vec::new());
    }
    if req.items.len() > MAX_ITEMS_PER_CLAIM_BATCH {
        return Err(PromotionModuleError::Validation {
            code: "TOO_MANY_CLAIM_ITEMS",
            message: format!("At most {MAX_ITEMS_PER_CLAIM_BATCH} promotions may be claimed in one batch"),
        }
        .into());
    }

    let cust_id_str = req.customer_id.as_ref().map(|c| c.as_str().to_string());
    let cust_hmac = match req.customer_identity_raw.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(hmac_identity_hex(ctx.shop_id.as_str(), hmac_pepper, raw)?)
        }
        _ => None,
    };
    let dedup_prefix = req.order_group_id.as_deref().unwrap_or(&cart_or_order);

    let mut out = Vec::with_capacity(req.items.len());
    let mut stmts = Vec::new();
    let mut must_affect_one = Vec::new();
    let mut pending = Vec::new();
    let mut seen_keys = HashSet::with_capacity(req.items.len());

    for item in req.items {
        validate_non_neg_safe_minor(item.claimed_discount_minor, "claimed_discount_minor")?;
        validate_non_neg_safe_minor(item.seller_cost_minor, "seller_cost_minor")?;
        validate_non_neg_safe_minor(item.platform_cost_minor, "platform_cost_minor")?;
        if item.fx_rate_ppm < 1 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_FX_RATE",
                message: "fx_rate_ppm must be >= 1".to_string(),
            }
            .into());
        }
        let seller_shares_val = parse_json_array_str(&item.seller_shares_json, "seller_shares_json")?;
        let hsn_gst_shares_val =
            parse_json_array_str(&item.hsn_gst_shares_json, "hsn_gst_shares_json")?;
        let line_shares_val = parse_json_array_str(&item.line_shares_json, "line_shares_json")?;

        let deduction_key = format!("{dedup_prefix}:{}", item.promotion_id.as_str());
        if !seen_keys.insert(deduction_key.clone()) {
            return Err(PromotionModuleError::Validation {
                code: "DUPLICATE_CLAIM_ITEM",
                message: format!("Duplicate promotion '{}' in checkout claim", item.promotion_id),
            }
            .into());
        }

        let mut retry_released = None;
        if let Some(ex) =
            CodeRepository::find_redemption_by_deduction_key(store, &ctx.shop_id, &deduction_key)
                .await?
        {
            if matches!(ex.status, RedemptionStatus::Claimed | RedemptionStatus::Committed) {
                out.push(ex);
                continue;
            }
            if ex.status == RedemptionStatus::Reversed {
                return Err(EngineError::InvalidStateTransition {
                    entity: "promotion_redemption",
                    from: "REVERSED".to_string(),
                    to: "CLAIMED".to_string(),
                });
            }
            retry_released = Some(ex);
        }

        let Some(agg) = PromotionRepository::get_promotion_aggregate(
            store,
            &ctx.shop_id,
            &item.promotion_id,
        )
        .await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: item.promotion_id.to_string(),
            }
            .into());
        };
        let p = &agg.promotion;
        if p.status != PromoStatus::Active {
            return Err(PromotionModuleError::Validation {
                code: "PROMOTION_NOT_ACTIVE",
                message: "Promotion is not active".to_string(),
            }
            .into());
        }
        if (p.bitmask.contains(PromoBitmask::FIRST_ORDER) || p.per_customer_limit.is_some())
            && cust_id_str.is_none()
            && cust_hmac.is_none()
        {
            return Err(PromotionModuleError::Validation {
                code: "CUSTOMER_IDENTITY_REQUIRED",
                message: "Customer identity required at checkout for first-order or limited promos"
                    .to_string(),
            }
            .into());
        }
        if p.per_card_alias_limit.is_some() && req.card_alias_hmac.is_none() {
            return Err(PromotionModuleError::Validation {
                code: "CARD_ALIAS_REQUIRED",
                message: "Card alias required for velocity-limited payment promo".to_string(),
            }
            .into());
        }

        let code_rec = validate_and_resolve_claim_code(
            store,
            ctx,
            p,
            item.promotion_code.as_deref(),
            &cart_or_order,
            hmac_pepper,
            now_ms,
        )
        .await?;

        append_quote_lock_stmts(
            store,
            ctx,
            p,
            &item,
            &cart_or_order,
            &currency_code,
            now_ms,
            &mut stmts,
            &mut must_affect_one,
        )
        .await?;

        let rid = retry_released.as_ref().map_or_else(PromotionRedemptionId::new, |ex| ex.id.clone());
        let rec_ver = retry_released.as_ref().map_or(1, |ex| ex.version.saturating_add(1));

        append_budget_and_promo_stmts(
            ctx,
            p,
            agg.campaign_budget.as_ref(),
            code_rec.as_ref(),
            retry_released.as_ref(),
            &rid,
            &item,
            &cart_or_order,
            req.order_group_id.as_deref(),
            &deduction_key,
            cust_id_str.as_deref(),
            cust_hmac.as_deref(),
            req.card_alias_hmac.as_deref(),
            &currency_code,
            now_ms,
            &mut stmts,
            &mut must_affect_one,
        )?;

        pending.push(PromotionRedemptionRecord {
            id: rid,
            shop_id: ctx.shop_id.clone(),
            promotion_id: p.id.clone(),
            campaign_id: p.campaign_id.clone(),
            promotion_code_id: code_rec.map(|c| c.id),
            order_or_cart_id: cart_or_order.clone(),
            order_group_id: req.order_group_id.clone(),
            deduction_key,
            customer_id: cust_id_str.clone(),
            currency_code: currency_code.clone(),
            fx_rate_ppm: item.fx_rate_ppm,
            status: RedemptionStatus::Claimed,
            claimed_discount_minor: item.claimed_discount_minor,
            reversed_discount_minor: 0,
            seller_cost_minor: item.seller_cost_minor,
            platform_cost_minor: item.platform_cost_minor,
            seller_shares_json: seller_shares_val,
            hsn_gst_shares_json: hsn_gst_shares_val,
            line_shares_json: line_shares_val,
            version: rec_ver,
        });
    }

    if !stmts.is_empty() {
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "promotion.redemption.claimed",
                serde_json::json!({
                    "shop_id": ctx.shop_id,
                    "order_or_cart_id": cart_or_order,
                    "count": pending.len()
                }),
            ),
            now_ms,
        )
        .await?;
        for idx in must_affect_one {
            let rows = res.get(idx).map_or(0, |r| r.rows_affected);
            ensure_occ_updated(rows, "PromotionClaim", &cart_or_order)?;
        }
        out.extend(pending);
    }
    Ok(out)
}
