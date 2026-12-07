//! Unified public `PromotionService` orchestrating RBAC guards, anti-oracle masking,
//! authoritative cart evaluation, campaign/promo CRUD, code batches, redemptions, quotes & export.

use crate::catalog_materializer::sync_materialized_discounts_impl;
use crate::code_batch_ops::CodeBatchOps;
use crate::crud_campaigns::{CampaignCrudOps, UpdateCampaignInput};
use crate::crud_promotions::{PromotionCrudOps, UpdatePromotionInput};
use crate::engine_calc::evaluate_promotions_pipeline_with_codes;
use crate::engine_rules::EvalWorkingLine;
use crate::engine_strategy::evaluate_post_promo_strategy_rules as eval_post_promo_strategy;
use crate::export_xlsx::export_promotions_ledger_xlsx;
use crate::crud_queries::load_eval_budget_usages;
use crate::models::{
    CampaignBudgetRecord, CampaignBudgetUsageRecord, CampaignRecord, PaymentOfferQuoteRecord,
    PromotionAggregate, PromotionCodeBatchRecord, PromotionCodeRecord, PromotionRecord,
    PromotionRedemptionRecord, PromotionRedemptionReversalRecord, StoreStrategyRuleRecord,
};
use crate::models_eval::{PromotionEvalResult, RejectionCode};
use crate::models_inputs::{PromoExportRow, PromotionEvalContext};
use crate::models_requests::{
    ClaimCheckoutRequest, CreateCampaignRequest, CreateCodeBatchRequest,
    CreatePaymentOfferQuoteRequest, CreatePromotionFullRequest, ReverseRedemptionRequest,
    UpsertBudgetRequest, UpsertStrategyRuleRequest,
};
use crate::payment_quote_ops::{PaymentQuoteOps, VerifiedPaymentOfferDecision};
use crate::redemption_ops::RedemptionOps;
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::validators::{hmac_code_hex, normalize_coupon_code};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::extensions::{
    CartSnapshot, CourierRateView, PaymentOptionView, ValidationIssue,
};
use storeos_kernel::types::{
    CampaignBudgetId, CampaignId, EngineError, PaymentOfferQuoteId, PromotionCodeBatchId,
    PromotionId, RequestContext, SecretString,
};
use storeos_mod_common::guards::to_filtered_json;
use storeos_mod_common::{guard_read, is_storefront_actor};

pub struct PromotionService;

impl PromotionService {
    /// Authoritatively loads active & entered promotions from D1, evaluates 5-lane rules/budgets,
    /// and sanitizes storefront oracle signals cleanly (`PromotionNotApplicable`).
    pub async fn evaluate_cart_authoritative(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        eval_ctx: &PromotionEvalContext,
        avail_stock: &HashMap<String, i64>,
        card_alias_hmac: Option<&str>,
        hmac_pepper: &[u8],
    ) -> Result<PromotionEvalResult, EngineError> {
        let is_sf = is_storefront_actor(&ctx.actor);
        if is_sf {
            guard_read(ctx, &ctx.shop_id, "store_promotion", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "promotion", "read")?;
        }

        for line in &eval_ctx.lines {
            if line.quantity < 0
                || line.unit_price_minor < 0
                || line.tax_inclusive_unit_minor.is_some_and(|v| v < 0)
            {
                return Err(crate::errors::PromotionModuleError::Validation {
                    code: "NEGATIVE_LINE_VALUE",
                    message: format!("Line '{}' has negative quantity or unit price", line.line_id),
                }
                .into());
            }
        }
        let mut eval_owned = eval_ctx.clone();
        if is_sf {
            eval_owned.is_staff = false;
            eval_owned.customer_id = match &ctx.actor {
                storeos_kernel::types::Actor::PublishableStorefront { customer_id, .. } => {
                    customer_id.clone()
                }
                _ => None,
            };
        }

        let mut code_hmacs = Vec::new();
        let mut hmac_to_norm: HashMap<String, String> = HashMap::new();
        for raw in eval_owned
            .entered_coupon_codes
            .iter()
            .chain(&eval_owned.parked_coupon_codes)
        {
            if let Ok(norm) = normalize_coupon_code(raw)
                && let Ok(h) = hmac_code_hex(ctx.shop_id.as_str(), hmac_pepper, &norm)
                && hmac_to_norm.insert(h.clone(), norm).is_none()
            {
                code_hmacs.push(h);
            }
        }

        let matched_batch_codes: Vec<(String, PromotionCodeRecord)> =
            if code_hmacs.is_empty() {
                Vec::new()
            } else {
                CodeRepository::find_codes_by_hmacs(store, &ctx.shop_id, &code_hmacs)
                    .await?
                    .into_iter()
                    .filter_map(|(h, rec)| hmac_to_norm.get(&h).map(|n| (n.clone(), rec)))
                    .collect()
            };

        let candidates = PromotionRepository::list_active_candidates_for_eval(
            store,
            &ctx.shop_id,
            eval_owned.eval_time_ms,
            &code_hmacs,
        )
        .await?;

        let mut per_cust_redemptions = HashMap::new();
        let cust_id_str = eval_owned.customer_id.as_ref().map(|c| c.as_str().to_string());
        if cust_id_str.is_some() || eval_owned.customer_identity_hmac.is_some() {
            for c in &candidates {
                if c.promotion.per_customer_limit.is_some() {
                    let cnt = CodeRepository::count_customer_redemptions(
                        store,
                        &ctx.shop_id,
                        &c.promotion.id,
                        cust_id_str.as_deref(),
                        eval_owned.customer_identity_hmac.as_deref(),
                    )
                    .await?;
                    per_cust_redemptions.insert(c.promotion.id.clone(), cnt);
                }
            }
        }

        let mut budget_usages: HashMap<CampaignBudgetId, CampaignBudgetUsageRecord> =
            HashMap::new();
        let attr_key = eval_owned
            .customer_identity_hmac
            .as_deref()
            .or(card_alias_hmac)
            .or(cust_id_str.as_deref());
        if let Some(attr) = attr_key {
            let bids: Vec<CampaignBudgetId> = candidates
                .iter()
                .filter_map(|c| c.campaign_budget.as_ref().map(|b| b.id.clone()))
                .collect();
            if !bids.is_empty() {
                budget_usages = PromotionRepository::list_budget_usages_for_key(
                    store,
                    &ctx.shop_id,
                    &bids,
                    attr,
                )
                .await?;
            }
        }
        let mixed_usages = load_eval_budget_usages(store, &eval_owned, &candidates, card_alias_hmac).await?;
        budget_usages.retain(|_, _| false);
        budget_usages.extend(mixed_usages);

        if let Some(alias) = card_alias_hmac
            && let Some(pay) = &mut eval_owned.payment
            && pay.card_alias_hmac.is_none()
        {
            pay.card_alias_hmac = Some(alias.to_string());
        }

        let mut res = evaluate_promotions_pipeline_with_codes(
            &eval_owned,
            &candidates,
            avail_stock,
            &budget_usages,
            &per_cust_redemptions,
            hmac_pepper,
            &matched_batch_codes,
        )?;

        if is_sf {
            res.preview_hints.retain(|h| h.is_automatic);
            for diag in &mut res.diagnostics {
                diag.rejection_code = RejectionCode::PromotionNotApplicable;
                diag.detail = None;
            }
        }
        Ok(res)
    }

    pub fn redact_for_actor<T: Serialize>(
        ctx: &RequestContext,
        payload: &T,
    ) -> Result<Value, EngineError> {
        to_filtered_json(ctx, payload)
    }

    pub async fn create_campaign(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCampaignRequest,
        now_ms: i64,
    ) -> Result<(CampaignRecord, Option<CampaignBudgetRecord>), EngineError> {
        CampaignCrudOps::create_campaign(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_campaign_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        input: UpdateCampaignInput,
        now_ms: i64,
    ) -> Result<CampaignRecord, EngineError> {
        CampaignCrudOps::update_campaign_occ(store, sink, ctx, campaign_id, input, now_ms).await
    }

    pub async fn upsert_budget_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        expected_version: Option<i64>,
        req: UpsertBudgetRequest,
        now_ms: i64,
    ) -> Result<CampaignBudgetRecord, EngineError> {
        CampaignCrudOps::upsert_budget_occ(store, sink, ctx, campaign_id, expected_version, req, now_ms)
            .await
    }

    pub async fn create_promotion_full(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreatePromotionFullRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<PromotionAggregate, EngineError> {
        PromotionCrudOps::create_promotion_full(store, sink, ctx, req, hmac_pepper, now_ms).await
    }

    pub async fn update_promotion_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        input: UpdatePromotionInput,
        now_ms: i64,
    ) -> Result<PromotionRecord, EngineError> {
        PromotionCrudOps::update_promotion_occ(store, sink, ctx, promotion_id, input, now_ms).await
    }

    pub async fn upsert_strategy_rule_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertStrategyRuleRequest,
        now_ms: i64,
    ) -> Result<StoreStrategyRuleRecord, EngineError> {
        PromotionCrudOps::upsert_strategy_rule_occ(store, sink, ctx, req, now_ms).await
    }

    pub async fn generate_code_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCodeBatchRequest,
        hmac_pepper: &[u8],
        master_secret: &SecretString,
        now_ms: i64,
    ) -> Result<PromotionCodeBatchRecord, EngineError> {
        CodeBatchOps::generate_code_batch(store, sink, ctx, req, hmac_pepper, master_secret, now_ms)
            .await
    }

    pub async fn export_batch_codes_unsealed(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        batch_id: &PromotionCodeBatchId,
        master_secret: &SecretString,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<(PromotionCodeRecord, String)>, EngineError> {
        CodeBatchOps::export_batch_codes_unsealed(store, ctx, batch_id, master_secret, limit, offset)
            .await
    }

    pub async fn claim_promotions_for_checkout(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ClaimCheckoutRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
        RedemptionOps::claim_promotions_for_checkout(store, sink, ctx, req, hmac_pepper, now_ms).await
    }

    pub async fn commit_claimed_promotions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_or_cart_id: &str,
        order_id: &str,
        now_ms: i64,
    ) -> Result<Vec<PromotionRedemptionRecord>, EngineError> {
        RedemptionOps::commit_claimed_promotions(store, sink, ctx, order_or_cart_id, order_id, now_ms)
            .await
    }

    pub async fn release_or_revoke_promotions(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_or_cart_id: &str,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        RedemptionOps::release_or_revoke_promotions(store, sink, ctx, order_or_cart_id, now_ms).await
    }

    pub async fn reverse_or_cancel_redemption(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ReverseRedemptionRequest,
        now_ms: i64,
    ) -> Result<PromotionRedemptionReversalRecord, EngineError> {
        RedemptionOps::reverse_or_cancel_redemption(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_payment_offer_quote(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreatePaymentOfferQuoteRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<PaymentOfferQuoteRecord, EngineError> {
        PaymentQuoteOps::create_payment_offer_quote(store, sink, ctx, req, hmac_pepper, now_ms)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn verify_and_lock_payment_offer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        quote_id: &PaymentOfferQuoteId,
        actual_instrument_fingerprint_raw: &str,
        card_alias_hmac: Option<&str>,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<VerifiedPaymentOfferDecision, EngineError> {
        PaymentQuoteOps::verify_and_lock_payment_offer(
            store,
            sink,
            ctx,
            quote_id,
            actual_instrument_fingerprint_raw,
            card_alias_hmac,
            hmac_pepper,
            now_ms,
        )
        .await
    }

    pub fn export_ledger_xlsx(
        ctx: &RequestContext,
        title: &str,
        rows: &[PromoExportRow],
    ) -> Result<Vec<u8>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "promotion", "read")?;
        export_promotions_ledger_xlsx(title, rows)
    }

    pub async fn soft_delete_campaign(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, campaign_id: &CampaignId, expected_version: i64, now_ms: i64) -> Result<(), EngineError> {
        CampaignCrudOps::soft_delete_campaign(store, sink, ctx, campaign_id, expected_version, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn hold_batch_code_for_cart(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, promotion_id: &PromotionId, normalized_code: &str, cart_id: &str, hold_ttl_ms: i64, hmac_pepper: &[u8], now_ms: i64) -> Result<PromotionCodeRecord, EngineError> {
        CodeBatchOps::hold_batch_code_for_cart(store, sink, ctx, promotion_id, normalized_code, cart_id, hold_ttl_ms, hmac_pepper, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn sync_materialized_discounts(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, sales_channel_id: &str, currency_code: &str, variants_unit_prices: &[(String, i64)], agg: &PromotionAggregate, now_ms: i64) -> Result<usize, EngineError> {
        sync_materialized_discounts_impl(store, sink, ctx, sales_channel_id, currency_code, variants_unit_prices, agg, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_post_promo_strategy_rules(req_ctx: &RequestContext, eval_ctx: &PromotionEvalContext, cart_post_promo_subtotal: i64, base_cart: &CartSnapshot, working_lines: &[EvalWorkingLine<'_>], db_rules: &[StoreStrategyRuleRecord], payment_opts: &mut Vec<PaymentOptionView>, rates: &mut Vec<CourierRateView>) -> Vec<ValidationIssue> {
        eval_post_promo_strategy(req_ctx, eval_ctx, cart_post_promo_subtotal, base_cart, working_lines, db_rules, payment_opts, rates)
    }
}
