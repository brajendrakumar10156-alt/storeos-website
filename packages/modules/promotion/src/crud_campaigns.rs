//! Optimistic-concurrency Campaign and CampaignBudget CRUD operations for `storeos-promotion`.

use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{BudgetType, CampaignBudgetRecord, CampaignRecord};
use crate::models_requests::{CreateCampaignRequest, UpsertBudgetRequest};
use crate::repository::PromotionRepository;
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CampaignBudgetId, CampaignId, EngineError, RequestContext};
use storeos_mod_common::entity_helpers::actor_label_for_audit;
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, validate_clean_metadata, OutboxMutation,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCampaignInput {
    pub name: Option<String>,
    pub description: Option<String>,
    pub restore_budget_on_return: Option<bool>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub expected_version: i64,
}

pub struct CampaignCrudOps;

impl CampaignCrudOps {
    pub async fn create_campaign(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCampaignRequest,
        now_ms: i64,
    ) -> Result<(CampaignRecord, Option<CampaignBudgetRecord>), EngineError> {
        guard_write(ctx, &ctx.shop_id, "campaign", "create")?;
        let name = require_non_empty(&req.name, "EMPTY_CAMPAIGN_NAME", "name", 200)?;
        let identifier = require_non_empty(
            &req.campaign_identifier,
            "EMPTY_CAMPAIGN_IDENTIFIER",
            "campaign_identifier",
            120,
        )?;
        if let (Some(s), Some(e)) = (req.starts_at_ms, req.ends_at_ms)
            && e <= s
        {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_CAMPAIGN_WINDOW",
                message: "ends_at_ms must be after starts_at_ms".to_string(),
            }
            .into());
        }
        let meta_obj = req.metadata.as_object().cloned().unwrap_or_default();
        let meta_val = validate_clean_metadata(&meta_obj, "INVALID_METADATA")?;
        let meta_json =
            serde_json::to_string(&meta_val).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let cid = CampaignId::new();
        let created_by = actor_label_for_audit(&ctx.actor);
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO campaigns (
                id, shop_id, seller_id, name, description, campaign_identifier,
                restore_budget_on_return, starts_at_ms, ends_at_ms, metadata_json,
                created_by, version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&cid).into(),
                (&ctx.shop_id).into(),
                opt_str(req.seller_id.as_deref()),
                name.clone().into(),
                opt_str(req.description.as_deref()),
                identifier.clone().into(),
                i64::from(req.restore_budget_on_return).into(),
                opt_i64(req.starts_at_ms),
                opt_i64(req.ends_at_ms),
                meta_json.into(),
                created_by.clone().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        let mut budget_out = None;
        if let Some(b) = req.budget {
            let (rec, stmt) = build_insert_budget_stmt(&ctx.shop_id, &cid, &b, now_ms)?;
            stmts.push(stmt);
            budget_out = Some(rec);
        }

        let camp = CampaignRecord {
            id: cid.clone(),
            shop_id: ctx.shop_id.clone(),
            seller_id: req.seller_id,
            name,
            description: req.description,
            campaign_identifier: identifier,
            restore_budget_on_return: req.restore_budget_on_return,
            starts_at_ms: req.starts_at_ms,
            ends_at_ms: req.ends_at_ms,
            metadata: meta_val,
            created_by: Some(created_by),
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "promotion.campaign.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": cid }),
            ),
            now_ms,
        )
        .await?;

        Ok((camp, budget_out))
    }

    pub async fn update_campaign_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        input: UpdateCampaignInput,
        now_ms: i64,
    ) -> Result<CampaignRecord, EngineError> {
        guard_write(ctx, &ctx.shop_id, "campaign", "update")?;
        let Some((mut camp, _)) =
            PromotionRepository::get_campaign_with_budget(store, &ctx.shop_id, campaign_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Campaign",
                id: campaign_id.to_string(),
            }
            .into());
        };
        if camp.version != input.expected_version {
            return Err(PromotionModuleError::Conflict {
                message: format!("Stale version for Campaign '{}'", campaign_id.as_str()),
            }
            .into());
        }
        if let Some(n) = input.name {
            camp.name = require_non_empty(&n, "EMPTY_CAMPAIGN_NAME", "name", 200)?;
        }
        if let Some(desc) = input.description {
            camp.description = Some(desc);
        }
        if let Some(r) = input.restore_budget_on_return {
            camp.restore_budget_on_return = r;
        }
        if let Some(s) = input.starts_at_ms {
            camp.starts_at_ms = Some(s);
        }
        if let Some(e) = input.ends_at_ms {
            camp.ends_at_ms = Some(e);
        }
        crate::validators::validate_schedule_window(camp.starts_at_ms, camp.ends_at_ms)?;
        camp.version = camp.version.saturating_add(1);
        camp.updated_at_ms = now_ms;

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE campaigns SET name = ?, description = ?, restore_budget_on_return = ?,
                        starts_at_ms = ?, ends_at_ms = ?, version = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    camp.name.clone().into(),
                    opt_str(camp.description.as_deref()),
                    i64::from(camp.restore_budget_on_return).into(),
                    opt_i64(camp.starts_at_ms),
                    opt_i64(camp.ends_at_ms),
                    camp.version.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    campaign_id.into(),
                    input.expected_version.into(),
                ],
            )],
            OutboxMutation::named(
                "promotion.campaign.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": campaign_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "Campaign", campaign_id.as_str())?;
        Ok(camp)
    }

    pub async fn upsert_budget_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        expected_budget_version: Option<i64>,
        req: UpsertBudgetRequest,
        now_ms: i64,
    ) -> Result<CampaignBudgetRecord, EngineError> {
        guard_write(ctx, &ctx.shop_id, "campaign", "update")?;
        let Some((_, existing_budget)) =
            PromotionRepository::get_campaign_with_budget(store, &ctx.shop_id, campaign_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Campaign",
                id: campaign_id.to_string(),
            }
            .into());
        };
        validate_budget_req(&req)?;

        match (existing_budget, expected_budget_version) {
            (Some(mut cur), Some(exp)) => {
                if cur.version != exp {
                    return Err(PromotionModuleError::Conflict {
                        message: format!("Stale version for CampaignBudget '{}'", cur.id.as_str()),
                    }
                    .into());
                }
                cur.budget_type = req.budget_type;
                cur.currency_code = req.currency_code;
                cur.allow_fx_conversion = req.allow_fx_conversion;
                cur.attribute_key = req.attribute_key;
                cur.limit_minor = req.limit_minor;
                cur.limit_per_attr_minor = req.limit_per_attr_minor;
                cur.version = cur.version.saturating_add(1);
                cur.updated_at_ms = now_ms;

                let res = commit_with_outbox(
                    store,
                    sink,
                    ctx,
                    vec![SqlStmt::new(
                        "UPDATE campaign_budgets SET budget_type = ?, currency_code = ?,
                                allow_fx_conversion = ?, attribute_key = ?, limit_minor = ?,
                                limit_per_attr_minor = ?, version = ?, updated_at_ms = ?
                         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                        vec![
                            cur.budget_type.to_string().into(),
                            opt_str(cur.currency_code.as_deref()),
                            i64::from(cur.allow_fx_conversion).into(),
                            opt_str(cur.attribute_key.as_deref()),
                            opt_i64(cur.limit_minor),
                            opt_i64(cur.limit_per_attr_minor),
                            cur.version.into(),
                            now_ms.into(),
                            (&ctx.shop_id).into(),
                            (&cur.id).into(),
                            exp.into(),
                        ],
                    )],
                    OutboxMutation::named(
                        "promotion.campaign_budget.updated",
                        serde_json::json!({ "shop_id": ctx.shop_id, "id": cur.id }),
                    ),
                    now_ms,
                )
                .await?;
                ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "CampaignBudget", cur.id.as_str())?;
                Ok(cur)
            }
            (None, _) => {
                let (rec, stmt) = build_insert_budget_stmt(&ctx.shop_id, campaign_id, &req, now_ms)?;
                commit_with_outbox(
                    store,
                    sink,
                    ctx,
                    vec![stmt],
                    OutboxMutation::named(
                        "promotion.campaign_budget.created",
                        serde_json::json!({ "shop_id": ctx.shop_id, "id": rec.id }),
                    ),
                    now_ms,
                )
                .await?;
                Ok(rec)
            }
            (Some(_), None) => Err(PromotionModuleError::Validation {
                code: "EXPECTED_BUDGET_VERSION_REQUIRED",
                message: "expected_budget_version is required to update an existing budget"
                    .to_string(),
            }
            .into()),
        }
    }

    pub async fn soft_delete_campaign(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        campaign_id: &CampaignId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "campaign", "delete")?;
        let next_ver = expected_version.saturating_add(1);
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE campaigns SET deleted_at_ms = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        campaign_id.into(),
                        expected_version.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE campaign_budgets SET deleted_at_ms = ?, version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND campaign_id = ? AND deleted_at_ms IS NULL
                       AND EXISTS (SELECT 1 FROM campaigns c
                                   WHERE c.shop_id = campaign_budgets.shop_id
                                     AND c.id = campaign_budgets.campaign_id
                                     AND c.deleted_at_ms = ?
                                     AND c.version = ?)",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        campaign_id.into(),
                        now_ms.into(),
                        next_ver.into(),
                    ],
                ),
            ],
            OutboxMutation::named(
                "promotion.campaign.deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": campaign_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "Campaign", campaign_id.as_str())
    }
}

fn validate_budget_req(req: &UpsertBudgetRequest) -> Result<(), EngineError> {
    if let Some(lim) = req.limit_minor {
        crate::validators::validate_non_neg_safe_minor(lim, "limit_minor")?;
    }
    if let Some(attr_lim) = req.limit_per_attr_minor {
        crate::validators::validate_non_neg_safe_minor(attr_lim, "limit_per_attr_minor")?;
    }
    if matches!(
        req.budget_type,
        BudgetType::UseByAttribute | BudgetType::SpendByAttribute
    ) && req.attribute_key.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return Err(PromotionModuleError::Validation {
            code: "MISSING_BUDGET_ATTRIBUTE_KEY",
            message: "attribute_key is required for attribute-based budgets".to_string(),
        }
        .into());
    }
    Ok(())
}

fn build_insert_budget_stmt(
    shop_id: &storeos_kernel::types::ShopId,
    campaign_id: &CampaignId,
    req: &UpsertBudgetRequest,
    now_ms: i64,
) -> Result<(CampaignBudgetRecord, SqlStmt), EngineError> {
    validate_budget_req(req)?;
    let bid = CampaignBudgetId::new();
    let rec = CampaignBudgetRecord {
        id: bid.clone(),
        shop_id: shop_id.clone(),
        campaign_id: campaign_id.clone(),
        budget_type: req.budget_type,
        currency_code: req.currency_code.clone(),
        allow_fx_conversion: req.allow_fx_conversion,
        attribute_key: req.attribute_key.clone(),
        limit_minor: req.limit_minor,
        used_minor: 0,
        limit_per_attr_minor: req.limit_per_attr_minor,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let stmt = SqlStmt::new(
        "INSERT INTO campaign_budgets (
            id, shop_id, campaign_id, budget_type, currency_code, allow_fx_conversion,
            attribute_key, limit_minor, used_minor, limit_per_attr_minor,
            version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 1, ?, ?, NULL)",
        vec![
            (&bid).into(),
            shop_id.into(),
            campaign_id.into(),
            rec.budget_type.to_string().into(),
            opt_str(rec.currency_code.as_deref()),
            i64::from(rec.allow_fx_conversion).into(),
            opt_str(rec.attribute_key.as_deref()),
            opt_i64(rec.limit_minor),
            opt_i64(rec.limit_per_attr_minor),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    Ok((rec, stmt))
}

fn opt_str(v: Option<&str>) -> SqlValue {
    v.map(Into::into).unwrap_or(SqlValue::Null)
}

fn opt_i64(v: Option<i64>) -> SqlValue {
    v.map(Into::into).unwrap_or(SqlValue::Null)
}
