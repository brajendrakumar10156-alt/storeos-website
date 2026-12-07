//! Chunked (`<= 80`-param) D1 aggregate hydration helpers for `storeos-promotion`.

use crate::decoders::{
    decode_app_method_row, decode_campaign_budget_row, decode_campaign_row,
    decode_promotion_row,
};
use crate::decoders_rules::{decode_rule_row, decode_set_group_row, decode_tier_slab_row};
use crate::models::{
    CampaignBudgetRecord, PromotionAggregate, PromotionAppMethodRecord, PromotionRecord,
    PromotionRuleRecord, PromotionSetGroupDto, PromotionTierSlabDto,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{CampaignId, EngineError, PromotionId, ShopId};
use storeos_mod_common::rows::row_str;

pub const D1_IN_CHUNK: usize = 80;

pub async fn query_in_chunks(
    store: &dyn SqlStore,
    sql_prefix: &str,
    shop_id: &ShopId,
    in_column: &str,
    ids: &[String],
    sql_suffix: &str,
) -> Result<Vec<Map<String, Value>>, EngineError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    for chunk in ids.chunks(D1_IN_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "{sql_prefix} WHERE shop_id = ? AND {in_column} IN ({placeholders}) {sql_suffix}"
        );
        let mut params: Vec<SqlValue> = Vec::with_capacity(chunk.len() + 1);
        params.push(shop_id.into());
        for id in chunk {
            params.push(id.as_str().into());
        }
        let res = store.query_all(&sql, params).await?;
        rows.extend(res.rows);
    }
    Ok(rows)
}

pub async fn hydrate_aggregates(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    promos: Vec<PromotionRecord>,
) -> Result<Vec<PromotionAggregate>, EngineError> {
    if promos.is_empty() {
        return Ok(Vec::new());
    }
    let promo_ids: Vec<String> = promos.iter().map(|p| p.id.as_str().to_string()).collect();
    let mut campaign_id_set = HashSet::new();
    let mut campaign_ids = Vec::new();
    for p in &promos {
        if let Some(cid) = &p.campaign_id
            && campaign_id_set.insert(cid.as_str().to_string())
        {
            campaign_ids.push(cid.as_str().to_string());
        }
    }

    let mut camp_restore: HashMap<CampaignId, bool> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM campaigns",
        shop_id,
        "id",
        &campaign_ids,
        "AND deleted_at_ms IS NULL",
    )
    .await?
    {
        let c = decode_campaign_row(r)?;
        camp_restore.insert(c.id, c.restore_budget_on_return);
    }

    let mut budgets: HashMap<CampaignId, CampaignBudgetRecord> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM campaign_budgets",
        shop_id,
        "campaign_id",
        &campaign_ids,
        "AND deleted_at_ms IS NULL",
    )
    .await?
    {
        let b = decode_campaign_budget_row(r)?;
        budgets.insert(b.campaign_id.clone(), b);
    }

    let mut app_methods: HashMap<PromotionId, PromotionAppMethodRecord> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM promotion_application_methods",
        shop_id,
        "promotion_id",
        &promo_ids,
        "AND deleted_at_ms IS NULL",
    )
    .await?
    {
        let m = decode_app_method_row(r)?;
        app_methods.insert(m.promotion_id.clone(), m);
    }

    let raw_rule_rows = query_in_chunks(
        store,
        "SELECT * FROM promotion_rules",
        shop_id,
        "promotion_id",
        &promo_ids,
        "AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC, id ASC",
    )
    .await?;
    let mut rule_ids = Vec::with_capacity(raw_rule_rows.len());
    for r in &raw_rule_rows {
        rule_ids.push(row_str(r, "id")?);
    }
    let mut rule_vals_map: HashMap<String, Vec<String>> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM promotion_rule_values",
        shop_id,
        "promotion_rule_id",
        &rule_ids,
        "AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC, id ASC",
    )
    .await?
    {
        let rid = row_str(r, "promotion_rule_id")?;
        let val = row_str(r, "value")?;
        rule_vals_map.entry(rid).or_default().push(val);
    }
    let mut rules_by_promo: HashMap<PromotionId, Vec<PromotionRuleRecord>> = HashMap::new();
    for r in &raw_rule_rows {
        let rid = row_str(r, "id")?;
        let vals = rule_vals_map.remove(&rid).unwrap_or_default();
        let rec = decode_rule_row(r, vals)?;
        rules_by_promo
            .entry(rec.promotion_id.clone())
            .or_default()
            .push(rec);
    }

    let mut sets_by_promo: HashMap<PromotionId, Vec<PromotionSetGroupDto>> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM promotion_set_groups",
        shop_id,
        "promotion_id",
        &promo_ids,
        "AND deleted_at_ms IS NULL ORDER BY sort_order ASC, id ASC",
    )
    .await?
    {
        let sg = decode_set_group_row(r)?;
        sets_by_promo
            .entry(sg.promotion_id.clone())
            .or_default()
            .push(sg);
    }

    let mut slabs_by_promo: HashMap<PromotionId, Vec<PromotionTierSlabDto>> = HashMap::new();
    for r in &query_in_chunks(
        store,
        "SELECT * FROM promotion_tier_slabs",
        shop_id,
        "promotion_id",
        &promo_ids,
        "AND deleted_at_ms IS NULL ORDER BY sort_order ASC, min_val ASC",
    )
    .await?
    {
        let ts = decode_tier_slab_row(r)?;
        slabs_by_promo
            .entry(ts.promotion_id.clone())
            .or_default()
            .push(ts);
    }

    let mut out = Vec::with_capacity(promos.len());
    for p in promos {
        let cid = p.campaign_id.as_ref();
        let budget = cid.and_then(|id| budgets.get(id).cloned());
        let restore = cid.and_then(|id| camp_restore.get(id).copied()).unwrap_or(false);
        let pid = &p.id;
        out.push(PromotionAggregate {
            app_method: app_methods.remove(pid),
            rules: rules_by_promo.remove(pid).unwrap_or_default(),
            set_groups: sets_by_promo.remove(pid).unwrap_or_default(),
            tier_slabs: slabs_by_promo.remove(pid).unwrap_or_default(),
            campaign_budget: budget,
            campaign_restore_on_return: restore,
            promotion: p,
        });
    }
    Ok(out)
}

pub async fn load_promos_by_code_hmacs(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    code_hmacs: &[String],
    promos_by_id: &mut HashMap<PromotionId, PromotionRecord>,
    ordered_ids: &mut Vec<PromotionId>,
) -> Result<(), EngineError> {
    for row in &query_in_chunks(
        store,
        "SELECT * FROM promotions",
        shop_id,
        "code_hmac",
        code_hmacs,
        "AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
    )
    .await?
    {
        let rec = decode_promotion_row(row)?;
        if !promos_by_id.contains_key(&rec.id) {
            ordered_ids.push(rec.id.clone());
            promos_by_id.insert(rec.id.clone(), rec);
        }
    }

    let batch_rows = query_in_chunks(
        store,
        "SELECT DISTINCT promotion_id FROM promotion_codes",
        shop_id,
        "code_hmac",
        code_hmacs,
        "AND status != 'REVOKED'",
    )
    .await?;
    let mut missing_pids = Vec::new();
    let mut seen_pids = HashSet::new();
    for row in &batch_rows {
        let raw_pid = row_str(row, "promotion_id")?;
        let pid = PromotionId::parse(&raw_pid)?;
        if !promos_by_id.contains_key(&pid) && seen_pids.insert(raw_pid.clone()) {
            missing_pids.push(raw_pid);
        }
    }
    for row in &query_in_chunks(
        store,
        "SELECT * FROM promotions",
        shop_id,
        "id",
        &missing_pids,
        "AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
    )
    .await?
    {
        let rec = decode_promotion_row(row)?;
        if !promos_by_id.contains_key(&rec.id) {
            ordered_ids.push(rec.id.clone());
            promos_by_id.insert(rec.id.clone(), rec);
        }
    }
    Ok(())
}
