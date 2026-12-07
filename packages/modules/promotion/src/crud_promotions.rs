//! Optimistic-concurrency Promotion aggregate, StrategyRule, and catalog materializer CRUD.

use crate::catalog_materializer::sync_materialized_discounts_impl;
use crate::crud_promotions_sql::{
    build_app_method_from_input, build_insert_promo_stmt, push_rules_stmts, push_set_groups_stmts,
    push_tier_slabs_stmts,
};
use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{
    PromoStatus, PromotionAggregate, PromotionRecord, StoreStrategyRuleRecord,
};
use crate::models_requests::{CreatePromotionFullRequest, UpsertStrategyRuleRequest};
use crate::models_rules::RuleAstNode;
use crate::repository::PromotionRepository;
use crate::repository_hydrate::D1_IN_CHUNK;
use crate::validators::{
    hmac_code_hex, normalize_coupon_code, validate_ast_predicates_for_lane, validate_bps,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, PromotionId, RequestContext, StrategyRuleId};
use storeos_mod_common::entity_helpers::actor_label_for_audit;
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, validate_clean_metadata, OutboxMutation,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdatePromotionInput {
    pub status: Option<PromoStatus>,
    pub priority: Option<i32>,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: Option<i64>,
    pub rule_ast: Option<RuleAstNode>,
    pub expected_version: i64,
}

pub struct PromotionCrudOps;

impl PromotionCrudOps {
    pub async fn create_promotion_full(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreatePromotionFullRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<PromotionAggregate, EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion", "create")?;
        validate_bps(req.shared_platform_bps, "shared_platform_bps")?;
        if let Some(ast) = &req.rule_ast {
            validate_ast_predicates_for_lane(req.lane, ast)?;
        }
        if let (Some(s), Some(e)) = (req.starts_at_ms, req.ends_at_ms)
            && e <= s
        {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_SCHEDULE_WINDOW",
                message: "ends_at_ms must be greater than starts_at_ms".to_string(),
            }
            .into());
        }

        let (norm_code, code_hmac) = match req.code.as_deref() {
            Some(raw) if !raw.trim().is_empty() => {
                let c = normalize_coupon_code(raw)?;
                let h = hmac_code_hex(ctx.shop_id.as_str(), hmac_pepper, &c)?;
                (Some(c), Some(h))
            }
            _ => (None, None),
        };
        let shareable_path = if req.generate_shareable_path {
            norm_code.as_ref().map(|c| format!("/discount/{c}"))
        } else {
            None
        };

        let status = req.status.unwrap_or(PromoStatus::Draft);
        let meta_obj = req.metadata.as_object().cloned().unwrap_or_default();
        let meta_val = validate_clean_metadata(&meta_obj, "INVALID_METADATA")?;
        let pid = PromotionId::new();
        let created_by = actor_label_for_audit(&ctx.actor);

        let promo = PromotionRecord {
            id: pid.clone(),
            shop_id: ctx.shop_id.clone(),
            seller_id: req.seller_id,
            campaign_id: req.campaign_id,
            code: norm_code,
            promo_type: req.promo_type,
            status,
            is_automatic: req.is_automatic,
            is_tax_inclusive: req.is_tax_inclusive,
            gst_discount_mode: req.gst_discount_mode,
            lane: req.lane,
            stacking_mode: req.stacking_mode,
            exclusive_scope: req.exclusive_scope,
            selection_strategy: req.selection_strategy,
            priority: req.priority,
            prevent_combination: req.prevent_combination,
            exclusion_ids: req.exclusion_ids,
            bitmask: req.bitmask,
            allow_fx_conversion: req.allow_fx_conversion,
            allow_buy_item_as_target: req.allow_buy_item_as_target,
            usage_limit: req.usage_limit,
            usage_claims_count: 0,
            used_count: 0,
            per_customer_limit: req.per_customer_limit,
            per_card_alias_limit: req.per_card_alias_limit,
            only_for_staff: req.only_for_staff,
            skip_on_sale_items: req.skip_on_sale_items,
            stack_with_catalog_promos: req.stack_with_catalog_promos,
            skip_on_b2b_negotiated: req.skip_on_b2b_negotiated,
            block_quotes_and_rfp: req.block_quotes_and_rfp,
            payment_offer_mismatch_policy: req.payment_offer_mismatch_policy,
            cost_bearer: req.cost_bearer,
            shared_platform_bps: req.shared_platform_bps,
            shareable_path,
            channel_ids: req.channel_ids,
            country_codes: req.country_codes,
            currency_codes: req.currency_codes,
            customer_group_ids: req.customer_group_ids,
            customer_ids: req.customer_ids,
            localized_labels: req.localized_labels,
            schedules: req.schedules,
            starts_at_ms: req.starts_at_ms,
            ends_at_ms: req.ends_at_ms,
            rule_ast: req.rule_ast,
            metadata: meta_val,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };

        let mut stmts = vec![build_insert_promo_stmt(&promo, code_hmac.as_deref(), &created_by)?];
        let app_method = if let Some(am_in) = req.app_method {
            let (am, stmt) = build_app_method_from_input(&ctx.shop_id, &pid, am_in, now_ms)?;
            stmts.push(stmt);
            Some(am)
        } else {
            None
        };

        let rules = push_rules_stmts(&ctx.shop_id, &pid, req.rules, now_ms, &mut stmts)?;
        let set_groups =
            push_set_groups_stmts(&ctx.shop_id, &pid, req.set_groups, now_ms, &mut stmts)?;
        let tier_slabs =
            push_tier_slabs_stmts(&ctx.shop_id, &pid, req.tier_slabs, now_ms, &mut stmts)?;

        for chunk in stmts.chunks(D1_IN_CHUNK) {
            store.exec_batch_atomic(chunk.to_vec()).await?;
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            Vec::new(),
            OutboxMutation::named(
                "promotion.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": pid }),
            ),
            now_ms,
        )
        .await?;

        Ok(PromotionAggregate {
            promotion: promo,
            campaign_budget: None,
            campaign_restore_on_return: false,
            app_method,
            rules,
            set_groups,
            tier_slabs,
        })
    }

    pub async fn update_promotion_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        input: UpdatePromotionInput,
        now_ms: i64,
    ) -> Result<PromotionRecord, EngineError> {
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
        let mut p = agg.promotion;
        if p.version != input.expected_version {
            return Err(PromotionModuleError::Conflict {
                message: format!("Stale version for Promotion '{}'", promotion_id.as_str()),
            }
            .into());
        }
        if let Some(s) = input.status {
            p.status = s;
        }
        if let Some(pr) = input.priority {
            p.priority = pr;
        }
        if let Some(s) = input.starts_at_ms {
            p.starts_at_ms = Some(s);
        }
        if let Some(e) = input.ends_at_ms {
            p.ends_at_ms = Some(e);
        }
        crate::validators::validate_schedule_window(p.starts_at_ms, p.ends_at_ms)?;
        if let Some(ast) = input.rule_ast {
            validate_ast_predicates_for_lane(p.lane, &ast)?;
            p.rule_ast = Some(ast);
        }
        p.version = p.version.saturating_add(1);
        p.updated_at_ms = now_ms;
        let ast_json = p
            .rule_ast
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE promotions SET status = ?, priority = ?, starts_at_ms = ?, ends_at_ms = ?,
                        rule_ast_json = ?, version = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    p.status.to_string().into(),
                    i64::from(p.priority).into(),
                    p.starts_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    p.ends_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
                    ast_json.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    p.version.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    promotion_id.into(),
                    input.expected_version.into(),
                ],
            )],
            OutboxMutation::named(
                "promotion.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": promotion_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_occ_updated(
            res.first().map_or(0, |r| r.rows_affected),
            "Promotion",
            promotion_id.as_str(),
        )?;
        Ok(p)
    }

    pub async fn upsert_strategy_rule_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertStrategyRuleRequest,
        now_ms: i64,
    ) -> Result<StoreStrategyRuleRecord, EngineError> {
        let op = if req.id.is_some() { "update" } else { "create" };
        guard_write(ctx, &ctx.shop_id, "strategy_rule", op)?;
        let name = require_non_empty(&req.name, "EMPTY_RULE_NAME", "name", 160)?;
        let cond_json = serde_json::to_string(&req.conditions)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let ast_json = req
            .extended_ast
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let act_json = serde_json::to_string(&req.action)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let rk_str = match req.rule_kind {
            storeos_kernel::extensions::StrategyRuleKind::CartValidation => "CART_VALIDATION",
            storeos_kernel::extensions::StrategyRuleKind::PaymentCustomization => {
                "PAYMENT_CUSTOMIZATION"
            }
            storeos_kernel::extensions::StrategyRuleKind::DeliveryCustomization => {
                "DELIVERY_CUSTOMIZATION"
            }
        };
        let mm_str = match req.match_mode {
            storeos_kernel::extensions::StrategyMatchMode::All => "ALL",
            storeos_kernel::extensions::StrategyMatchMode::Any => "ANY",
        };

        if let Some(id) = req.id {
            let exp = req.expected_version.ok_or_else(|| PromotionModuleError::Validation {
                code: "EXPECTED_VERSION_REQUIRED",
                message: "expected_version required for StrategyRule update".to_string(),
            })?;
            let existing = store
                .query_one_opt(
                    "SELECT created_at_ms FROM store_strategy_rules
                     WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![(&ctx.shop_id).into(), (&id).into()],
                )
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "StoreStrategyRule".to_string(),
                    id: id.as_str().to_string(),
                })?;
            let orig_created = storeos_mod_common::rows::row_i64(&existing, "created_at_ms")?;
            let new_ver = exp.saturating_add(1);
            let res = commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(
                    "UPDATE store_strategy_rules SET name = ?, rule_kind = ?, match_mode = ?,
                            conditions_json = ?, extended_ast_json = ?, action_json = ?,
                            priority = ?, is_active = ?, version = ?, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                    vec![
                        name.clone().into(),
                        rk_str.into(),
                        mm_str.into(),
                        cond_json.into(),
                        ast_json.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                        act_json.into(),
                        i64::from(req.priority).into(),
                        i64::from(req.is_active).into(),
                        new_ver.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&id).into(),
                        exp.into(),
                    ],
                )],
                OutboxMutation::named(
                    "promotion.strategy_rule.updated",
                    serde_json::json!({ "shop_id": ctx.shop_id, "id": id }),
                ),
                now_ms,
            )
            .await?;
            ensure_occ_updated(
                res.first().map_or(0, |r| r.rows_affected),
                "StoreStrategyRule",
                id.as_str(),
            )?;
            return Ok(StoreStrategyRuleRecord {
                id,
                shop_id: ctx.shop_id.clone(),
                name,
                rule_kind: req.rule_kind,
                match_mode: req.match_mode,
                conditions: req.conditions,
                extended_ast: req.extended_ast,
                action: req.action,
                priority: req.priority,
                is_active: req.is_active,
                version: new_ver,
                created_at_ms: orig_created,
                updated_at_ms: now_ms,
            });
        }

        let id = StrategyRuleId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO store_strategy_rules (id, shop_id, name, rule_kind, match_mode, conditions_json, extended_ast_json, action_json, priority, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    name.clone().into(),
                    rk_str.into(),
                    mm_str.into(),
                    cond_json.into(),
                    ast_json.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    act_json.into(),
                    i64::from(req.priority).into(),
                    i64::from(req.is_active).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "promotion.strategy_rule.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": id }),
            ),
            now_ms,
        )
        .await?;
        Ok(StoreStrategyRuleRecord {
            id,
            shop_id: ctx.shop_id.clone(),
            name,
            rule_kind: req.rule_kind,
            match_mode: req.match_mode,
            conditions: req.conditions,
            extended_ast: req.extended_ast,
            action: req.action,
            priority: req.priority,
            is_active: req.is_active,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn sync_materialized_discounts(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &str,
        currency_code: &str,
        variants_unit_prices: &[(String, i64)],
        agg: &PromotionAggregate,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        sync_materialized_discounts_impl(
            store,
            sink,
            ctx,
            sales_channel_id,
            currency_code,
            variants_unit_prices,
            agg,
            now_ms,
        )
        .await
    }
}
