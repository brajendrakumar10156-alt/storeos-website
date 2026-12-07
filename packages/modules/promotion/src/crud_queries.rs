//! Promotion & campaign read/list/count queries & mixed attribute budget loader.

use crate::decoders::{decode_campaign_budget_row, decode_campaign_row, decode_promotion_row};
use crate::models::{
    BudgetType, CampaignBudgetRecord, CampaignBudgetUsageRecord, CampaignRecord, PromoStatus,
    PromoType, PromotionAggregate, PromotionLane,
};
use crate::models_inputs::PromotionEvalContext;
use crate::redemption_ops_claim_sql::resolve_budget_attr_value;
use crate::repository::PromotionRepository;
use crate::repository_hydrate::{hydrate_aggregates, D1_IN_CHUNK};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{CampaignBudgetId, CampaignId, EngineError, PromotionId, RequestContext, ShopId};
use storeos_mod_common::guard_read;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListCampaignsFilter {
    pub q: Option<String>,
    pub seller_id: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListPromotionsFilter {
    pub q: Option<String>,
    pub status: Option<PromoStatus>,
    pub promo_type: Option<PromoType>,
    pub lane: Option<PromotionLane>,
    pub campaign_id: Option<CampaignId>,
    pub seller_id: Option<String>,
    pub is_automatic: Option<bool>,
    pub limit: i64,
    pub offset: i64,
}

pub async fn retrieve_campaign_impl(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    campaign_id: &CampaignId,
) -> Result<Option<(CampaignRecord, Option<CampaignBudgetRecord>)>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "campaign", "read")?;
    PromotionRepository::get_campaign_with_budget(store, &ctx.shop_id, campaign_id).await
}

pub async fn retrieve_promotion_impl(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    promotion_id: &PromotionId,
) -> Result<Option<PromotionAggregate>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "promotion", "read")?;
    PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, promotion_id).await
}

pub async fn list_campaigns_inner(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    filter: ListCampaignsFilter,
    with_count: bool,
) -> Result<(Vec<(CampaignRecord, Option<CampaignBudgetRecord>)>, i64), EngineError> {
    guard_read(ctx, &ctx.shop_id, "campaign", "read")?;
    let mut conds = vec!["shop_id = ?".to_string(), "deleted_at_ms IS NULL".to_string()];
    let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];
    if let Some(sel) = filter.seller_id.as_deref() {
        conds.push("seller_id = ?".to_string());
        params.push(sel.into());
    }
    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        conds.push("(name LIKE ? ESCAPE '\\' OR campaign_identifier LIKE ? ESCAPE '\\')".to_string());
        let pat = escape_like_contains(q);
        params.push(pat.clone().into());
        params.push(pat.into());
    }
    let where_sql = conds.join(" AND ");
    let total = if with_count {
        let row = store
            .query_one_opt(&format!("SELECT COUNT(*) AS cnt FROM campaigns WHERE {where_sql}"), params.clone())
            .await?;
        row.and_then(|r| r.get("cnt").and_then(|v| v.as_i64())).unwrap_or(0)
    } else {
        0
    };

    params.push(filter.limit.clamp(1, 100).into());
    params.push(filter.offset.max(0).into());
    let rows = store
        .query_all(
            &format!("SELECT * FROM campaigns WHERE {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"),
            params,
        )
        .await?;
    let camps: Vec<CampaignRecord> = rows.rows.iter().map(decode_campaign_row).collect::<Result<_, _>>()?;
    if camps.is_empty() {
        return Ok((Vec::new(), total));
    }

    let mut budgets: HashMap<CampaignId, CampaignBudgetRecord> = HashMap::new();
    for chunk in camps.chunks(D1_IN_CHUNK) {
        let ph = vec!["?"; chunk.len()].join(", ");
        let mut b_params = vec![(&ctx.shop_id).into()];
        for c in chunk {
            b_params.push((&c.id).into());
        }
        let b_res = store
            .query_all(
                &format!("SELECT * FROM campaign_budgets WHERE shop_id = ? AND deleted_at_ms IS NULL AND campaign_id IN ({ph})"),
                b_params,
            )
            .await?;
        for r in &b_res.rows {
            let b = decode_campaign_budget_row(r)?;
            budgets.insert(b.campaign_id.clone(), b);
        }
    }
    let merged = camps.into_iter().map(|c| { let b = budgets.remove(&c.id); (c, b) }).collect();
    Ok((merged, total))
}

pub async fn list_promotions_inner(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    filter: ListPromotionsFilter,
    with_count: bool,
) -> Result<(Vec<PromotionAggregate>, i64), EngineError> {
    guard_read(ctx, &ctx.shop_id, "promotion", "read")?;
    let mut conds = vec!["shop_id = ?".to_string(), "deleted_at_ms IS NULL".to_string()];
    let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];
    if let Some(st) = filter.status {
        conds.push("status = ?".to_string());
        params.push(st.to_string().into());
    }
    if let Some(pt) = filter.promo_type {
        conds.push("promo_type = ?".to_string());
        params.push(pt.to_string().into());
    }
    if let Some(ln) = filter.lane {
        conds.push("lane = ?".to_string());
        params.push(ln.to_string().into());
    }
    if let Some(cid) = filter.campaign_id.as_ref() {
        conds.push("campaign_id = ?".to_string());
        params.push(cid.into());
    }
    if let Some(sel) = filter.seller_id.as_deref() {
        conds.push("seller_id = ?".to_string());
        params.push(sel.into());
    }
    if let Some(auto) = filter.is_automatic {
        conds.push("is_automatic = ?".to_string());
        params.push(i64::from(auto).into());
    }
    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        conds.push("code LIKE ? ESCAPE '\\'".to_string());
        params.push(escape_like_contains(q).into());
    }
    let where_sql = conds.join(" AND ");
    let total = if with_count {
        let row = store
            .query_one_opt(&format!("SELECT COUNT(*) AS cnt FROM promotions WHERE {where_sql}"), params.clone())
            .await?;
        row.and_then(|r| r.get("cnt").and_then(|v| v.as_i64())).unwrap_or(0)
    } else {
        0
    };

    params.push(filter.limit.clamp(1, 100).into());
    params.push(filter.offset.max(0).into());
    let rows = store
        .query_all(
            &format!("SELECT * FROM promotions WHERE {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"),
            params,
        )
        .await?;
    let promos: Vec<_> = rows.rows.iter().map(decode_promotion_row).collect::<Result<_, _>>()?;
    let aggs = hydrate_aggregates(store, &ctx.shop_id, promos).await?;
    Ok((aggs, total))
}

/// Loads per-attribute campaign budget usage keyed strictly per each budget's `attribute_key`.
pub async fn load_eval_budget_usages(
    store: &dyn SqlStore,
    eval_ctx: &PromotionEvalContext,
    candidates: &[PromotionAggregate],
    card_alias_hmac: Option<&str>,
) -> Result<HashMap<CampaignBudgetId, CampaignBudgetUsageRecord>, EngineError> {
    let cust_id = eval_ctx.customer_id.as_ref().map(|c| c.as_str());
    let cust_hmac = eval_ctx.customer_identity_hmac.as_deref();
    let card_hmac = card_alias_hmac
        .or_else(|| eval_ctx.payment.as_ref().and_then(|p| p.card_alias_hmac.as_deref()));

    let mut by_key: HashMap<String, HashSet<CampaignBudgetId>> = HashMap::new();
    for c in candidates {
        if let Some(b) = &c.campaign_budget
            && matches!(b.budget_type, BudgetType::UseByAttribute | BudgetType::SpendByAttribute)
            && let Ok((attr_val, _)) =
                resolve_budget_attr_value(b.attribute_key.as_deref(), cust_id, cust_hmac, card_hmac)
        {
            by_key
                .entry(attr_val.to_string())
                .or_default()
                .insert(b.id.clone());
        }
    }
    let shop_id = ShopId::parse(&eval_ctx.shop_id)?;
    let mut out = HashMap::new();
    for (attr_val, bid_set) in by_key {
        let bids: Vec<CampaignBudgetId> = bid_set.into_iter().collect();
        let part =
            PromotionRepository::list_budget_usages_for_key(store, &shop_id, &bids, &attr_val).await?;
        out.extend(part);
    }
    Ok(out)
}

fn escape_like_contains(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    out.push('%');
    for ch in raw.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}
