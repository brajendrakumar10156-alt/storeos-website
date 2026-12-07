//! Promotion & campaign CRUD management mutations:
//! cascading soft delete, granular rule add/update/remove, and campaign linking.

use crate::crud_promotions_sql::push_rules_stmts;
use crate::errors::{ensure_occ_updated, PromotionModuleError};
pub use crate::crud_queries::{ListCampaignsFilter, ListPromotionsFilter};
use crate::crud_queries::{
    list_campaigns_inner, list_promotions_inner, retrieve_campaign_impl, retrieve_promotion_impl,
};
use crate::models::{
    CampaignBudgetRecord, CampaignRecord, PromotionAggregate, PromotionRuleRecord, RuleMatchPolicy,
    RuleScope,
};
use crate::models_requests::CreateRuleInput;
use crate::repository::PromotionRepository;
use crate::repository_hydrate::D1_IN_CHUNK;
use crate::service::PromotionService;
use crate::validators::validate_flat_rule_input;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CampaignId, EngineError, PromotionId, PromotionRuleId, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdatePromotionRuleInput {
    pub id: PromotionRuleId,
    pub scope: Option<RuleScope>,
    pub match_policy: Option<RuleMatchPolicy>,
    pub attribute: Option<String>,
    pub operator: Option<String>,
    pub values: Option<Vec<String>>,
    pub description: Option<String>,
}

pub struct PromoManagementOps;

impl PromoManagementOps {
    pub async fn soft_delete_promotion(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion", "delete")?;
        let Some(agg) =
            PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, promotion_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: promotion_id.to_string(),
            }
            .into());
        };
        if agg.promotion.version != expected_version {
            return Err(PromotionModuleError::Conflict {
                message: format!("Optimistic concurrency conflict deleting Promotion '{promotion_id}'"),
            }
            .into());
        }

        let stmts = vec![
            SqlStmt::new(
                "UPDATE promotions SET deleted_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), promotion_id.into(), expected_version.into()],
            ),
            SqlStmt::new(
                "UPDATE promotion_application_methods SET deleted_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND promotion_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
            ),
            SqlStmt::new(
                "UPDATE promotion_rule_values SET deleted_at_ms = ?
                 WHERE shop_id = ? AND promotion_rule_id IN (SELECT id FROM promotion_rules WHERE shop_id = ? AND promotion_id = ?) AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&ctx.shop_id).into(), promotion_id.into()],
            ),
            SqlStmt::new(
                "UPDATE promotion_rules SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
            ),
            SqlStmt::new(
                "UPDATE promotion_set_groups SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
            ),
            SqlStmt::new(
                "UPDATE promotion_tier_slabs SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
            ),
        ];
        let res = commit_with_outbox(
            store, sink, ctx, stmts,
            OutboxMutation::named(
                "promotion.deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": promotion_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "Promotion", promotion_id.as_str())
    }

    pub async fn list_promotion_rules(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        scope: Option<RuleScope>,
    ) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "promotion", "read")?;
        let Some(agg) =
            PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, promotion_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: promotion_id.to_string(),
            }
            .into());
        };
        Ok(agg.rules.into_iter().filter(|r| scope.is_none_or(|s| r.scope == s)).collect())
    }

    pub async fn add_promotion_rules(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        rules: Vec<CreateRuleInput>,
        now_ms: i64,
    ) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion", "update")?;
        if PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, promotion_id)
            .await?
            .is_none()
        {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: promotion_id.to_string(),
            }
            .into());
        }
        let mut stmts = Vec::new();
        let created = push_rules_stmts(&ctx.shop_id, promotion_id, rules, now_ms, &mut stmts)?;
        if !stmts.is_empty() {
            for chunk in stmts.chunks(80) {
                store.exec_batch_atomic(chunk.to_vec()).await?;
            }
            commit_with_outbox(
                store, sink, ctx,
                vec![SqlStmt::new(
                    "UPDATE promotions SET version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
                )],
                OutboxMutation::named(
                    "promotion.rules.added",
                    serde_json::json!({ "shop_id": ctx.shop_id, "promotion_id": promotion_id, "count": created.len() }),
                ),
                now_ms,
            )
            .await?;
        }
        Ok(created)
    }

    pub async fn update_promotion_rules(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        updates: Vec<UpdatePromotionRuleInput>,
        now_ms: i64,
    ) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion", "update")?;
        let Some(agg) =
            PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, promotion_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: promotion_id.to_string(),
            }
            .into());
        };
        let mut existing: HashMap<PromotionRuleId, PromotionRuleRecord> =
            agg.rules.into_iter().map(|r| (r.id.clone(), r)).collect();
        let mut stmts = Vec::new();
        let mut out = Vec::with_capacity(updates.len());

        for u in updates {
            let Some(mut cur) = existing.remove(&u.id) else {
                return Err(PromotionModuleError::NotFound {
                    entity: "PromotionRule",
                    id: u.id.to_string(),
                }
                .into());
            };
            if let Some(s) = u.scope { cur.scope = s; }
            if let Some(mp) = u.match_policy { cur.match_policy = mp; }
            if let Some(attr) = u.attribute { cur.attribute = attr; }
            if let Some(op) = u.operator { cur.operator = op; }
            if let Some(desc) = u.description { cur.description = Some(desc); }
            validate_flat_rule_input(&cur.attribute, &cur.operator)?;
            stmts.push(SqlStmt::new(
                "UPDATE promotion_rules SET scope = ?, match_policy = ?, attribute = ?, operator = ?, description = ?
                 WHERE shop_id = ? AND promotion_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    cur.scope.to_string().into(), cur.match_policy.to_string().into(),
                    cur.attribute.clone().into(), cur.operator.clone().into(),
                    cur.description.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    (&ctx.shop_id).into(), promotion_id.into(), (&cur.id).into(),
                ],
            ));
            if let Some(vals) = u.values {
                stmts.push(SqlStmt::new(
                    "UPDATE promotion_rule_values SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_rule_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&cur.id).into()],
                ));
                for (idx, val) in vals.iter().enumerate() {
                    stmts.push(SqlStmt::new(
                        "INSERT INTO promotion_rule_values (id, shop_id, promotion_rule_id, value, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)",
                        vec![format!("prv:{}:{now_ms}:{idx}", cur.id.as_str()).into(), (&ctx.shop_id).into(), (&cur.id).into(), val.clone().into(), now_ms.into()],
                    ));
                }
                cur.values = vals;
            }
            out.push(cur);
        }

        if !stmts.is_empty() {
            for chunk in stmts.chunks(80) {
                store.exec_batch_atomic(chunk.to_vec()).await?;
            }
            commit_with_outbox(
                store, sink, ctx,
                vec![SqlStmt::new(
                    "UPDATE promotions SET version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()],
                )],
                OutboxMutation::named(
                    "promotion.rules.updated",
                    serde_json::json!({ "shop_id": ctx.shop_id, "promotion_id": promotion_id }),
                ),
                now_ms,
            )
            .await?;
        }
        Ok(out)
    }

    pub async fn remove_promotion_rules(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        rule_ids: &[PromotionRuleId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion", "update")?;
        if rule_ids.is_empty() {
            return Ok(0);
        }
        let mut removed = 0_usize;
        for chunk in rule_ids.chunks(D1_IN_CHUNK) {
            let ph = vec!["?"; chunk.len()].join(", ");
            let mut p_vals = vec![now_ms.into(), (&ctx.shop_id).into()];
            for id in chunk { p_vals.push(id.into()); }
            store
                .exec_batch_atomic(vec![SqlStmt::new(
                    format!("UPDATE promotion_rule_values SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_rule_id IN ({ph}) AND deleted_at_ms IS NULL"),
                    p_vals,
                )])
                .await?;
            let mut r_vals = vec![now_ms.into(), (&ctx.shop_id).into(), promotion_id.into()];
            for id in chunk { r_vals.push(id.into()); }
            let res = commit_with_outbox(
                store, sink, ctx,
                vec![SqlStmt::new(
                    format!("UPDATE promotion_rules SET deleted_at_ms = ? WHERE shop_id = ? AND promotion_id = ? AND id IN ({ph}) AND deleted_at_ms IS NULL"),
                    r_vals,
                )],
                OutboxMutation::named(
                    "promotion.rules.removed",
                    serde_json::json!({ "shop_id": ctx.shop_id, "promotion_id": promotion_id }),
                ),
                now_ms,
            )
            .await?;
            removed = removed.saturating_add(usize::try_from(res.first().map_or(0, |r| r.rows_affected)).unwrap_or(0));
        }
        Ok(removed)
    }

    pub async fn link_promotions_to_campaign(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        promotion_ids: &[PromotionId],
        attach: bool,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "campaign", "update")?;
        guard_write(ctx, &ctx.shop_id, "promotion", "update")?;
        if PromotionRepository::get_campaign_with_budget(store, &ctx.shop_id, campaign_id).await?.is_none() {
            return Err(PromotionModuleError::NotFound {
                entity: "Campaign",
                id: campaign_id.to_string(),
            }
            .into());
        }
        if promotion_ids.is_empty() {
            return Ok(0);
        }
        let mut updated = 0_usize;
        let evt = if attach { "promotion.campaign.promotions_linked" } else { "promotion.campaign.promotions_unlinked" };
        for chunk in promotion_ids.chunks(D1_IN_CHUNK) {
            let ph = vec!["?"; chunk.len()].join(", ");
            let mut params = vec![if attach { campaign_id.into() } else { SqlValue::Null }, now_ms.into(), (&ctx.shop_id).into()];
            for pid in chunk { params.push(pid.into()); }
            let extra = if attach { "" } else { " AND campaign_id = ?" };
            if !attach { params.push(campaign_id.into()); }
            let res = commit_with_outbox(
                store, sink, ctx,
                vec![SqlStmt::new(
                    format!("UPDATE promotions SET campaign_id = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id IN ({ph}) AND deleted_at_ms IS NULL{extra}"),
                    params,
                )],
                OutboxMutation::named(evt, serde_json::json!({ "shop_id": ctx.shop_id, "campaign_id": campaign_id })),
                now_ms,
            )
            .await?;
            updated = updated.saturating_add(usize::try_from(res.first().map_or(0, |r| r.rows_affected)).unwrap_or(0));
        }
        Ok(updated)
    }
}

impl PromotionService {
    pub async fn retrieve_campaign(store: &dyn SqlStore, ctx: &RequestContext, campaign_id: &CampaignId) -> Result<Option<(CampaignRecord, Option<CampaignBudgetRecord>)>, EngineError> {
        retrieve_campaign_impl(store, ctx, campaign_id).await
    }
    pub async fn list_campaigns(store: &dyn SqlStore, ctx: &RequestContext, filter: ListCampaignsFilter) -> Result<Vec<(CampaignRecord, Option<CampaignBudgetRecord>)>, EngineError> {
        list_campaigns_inner(store, ctx, filter, false).await.map(|x| x.0)
    }
    pub async fn list_and_count_campaigns(store: &dyn SqlStore, ctx: &RequestContext, filter: ListCampaignsFilter) -> Result<(Vec<(CampaignRecord, Option<CampaignBudgetRecord>)>, i64), EngineError> {
        list_campaigns_inner(store, ctx, filter, true).await
    }
    pub async fn retrieve_promotion(store: &dyn SqlStore, ctx: &RequestContext, promotion_id: &PromotionId) -> Result<Option<PromotionAggregate>, EngineError> {
        retrieve_promotion_impl(store, ctx, promotion_id).await
    }
    pub async fn list_promotions(store: &dyn SqlStore, ctx: &RequestContext, filter: ListPromotionsFilter) -> Result<Vec<PromotionAggregate>, EngineError> {
        list_promotions_inner(store, ctx, filter, false).await.map(|x| x.0)
    }
    pub async fn list_and_count_promotions(store: &dyn SqlStore, ctx: &RequestContext, filter: ListPromotionsFilter) -> Result<(Vec<PromotionAggregate>, i64), EngineError> {
        list_promotions_inner(store, ctx, filter, true).await
    }
    pub async fn soft_delete_promotion(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, promotion_id: &PromotionId, expected_version: i64, now_ms: i64) -> Result<(), EngineError> {
        PromoManagementOps::soft_delete_promotion(store, sink, ctx, promotion_id, expected_version, now_ms).await
    }
    pub async fn list_promotion_rules(store: &dyn SqlStore, ctx: &RequestContext, promotion_id: &PromotionId, scope: Option<RuleScope>) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        PromoManagementOps::list_promotion_rules(store, ctx, promotion_id, scope).await
    }
    pub async fn add_promotion_rules(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, promotion_id: &PromotionId, rules: Vec<CreateRuleInput>, now_ms: i64) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        PromoManagementOps::add_promotion_rules(store, sink, ctx, promotion_id, rules, now_ms).await
    }
    pub async fn update_promotion_rules(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, promotion_id: &PromotionId, updates: Vec<UpdatePromotionRuleInput>, now_ms: i64) -> Result<Vec<PromotionRuleRecord>, EngineError> {
        PromoManagementOps::update_promotion_rules(store, sink, ctx, promotion_id, updates, now_ms).await
    }
    pub async fn remove_promotion_rules(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, promotion_id: &PromotionId, rule_ids: &[PromotionRuleId], now_ms: i64) -> Result<usize, EngineError> {
        PromoManagementOps::remove_promotion_rules(store, sink, ctx, promotion_id, rule_ids, now_ms).await
    }
    pub async fn add_promotions_to_campaign(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, campaign_id: &CampaignId, promotion_ids: &[PromotionId], now_ms: i64) -> Result<usize, EngineError> {
        PromoManagementOps::link_promotions_to_campaign(store, sink, ctx, campaign_id, promotion_ids, true, now_ms).await
    }
    pub async fn remove_promotions_from_campaign(store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext, campaign_id: &CampaignId, promotion_ids: &[PromotionId], now_ms: i64) -> Result<usize, EngineError> {
        PromoManagementOps::link_promotions_to_campaign(store, sink, ctx, campaign_id, promotion_ids, false, now_ms).await
    }
}
