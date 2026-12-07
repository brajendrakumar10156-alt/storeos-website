//! Post-checkout cancellation & partial return reversal helper for `RedemptionOps`.

use crate::engine_gst_split::prorate_return_reversal_with_prior;
use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{
    BudgetType, PromotionRedemptionReversalRecord, RedemptionStatus, ReversalKind,
};
use crate::models_eval::{HsnGstDiscountShare, LineDiscountDelta, LineReversalDelta};
use crate::models_requests::ReverseRedemptionRequest;
use crate::redemption_ops_claim_sql::{compute_budget_minor_delta, resolve_budget_attr_value};
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::repository_quotes::QuoteRepository;
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, RedemptionReversalId, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_write, is_storefront_actor, OutboxMutation};

pub async fn reverse_or_cancel_redemption_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    req: ReverseRedemptionRequest,
    now_ms: i64,
) -> Result<PromotionRedemptionReversalRecord, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "promotion_redemption".to_string(),
            operation: "reverse".to_string(),
        });
    }
    guard_write(ctx, &ctx.shop_id, "promotion_redemption", "update")?;

    if let Some(existing) =
        QuoteRepository::find_reversal_by_idem_key(store, &ctx.shop_id, &req.reversal_id).await?
    {
        return Ok(existing);
    }

    let Some(red) = CodeRepository::find_redemption_by_id(store, &ctx.shop_id, &req.redemption_id)
        .await?
    else {
        return Err(PromotionModuleError::NotFound {
            entity: "PromotionRedemption",
            id: req.redemption_id.to_string(),
        }
        .into());
    };
    if red.status != RedemptionStatus::Committed {
        return Err(EngineError::InvalidStateTransition {
            entity: "promotion_redemption",
            from: red.status.to_string(),
            to: "REVERSED".to_string(),
        });
    }

    let Some(agg) =
        PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, &red.promotion_id).await?
    else {
        return Err(PromotionModuleError::NotFound {
            entity: "Promotion",
            id: red.promotion_id.to_string(),
        }
        .into());
    };

    let prior_rows = store
        .query_all(
            "SELECT line_reversals_json FROM promotion_redemption_reversals WHERE shop_id = ? AND redemption_id = ?",
            vec![(&ctx.shop_id).into(), (&red.id).into()],
        )
        .await?;
    let mut prior_line_reversed: HashMap<(String, Option<String>), i64> = HashMap::new();
    for pr in &prior_rows.rows {
        if let Some(raw) = pr.get("line_reversals_json").and_then(|v| v.as_str())
            && let Ok(deltas) = serde_json::from_str::<Vec<LineReversalDelta>>(raw)
        {
            for d in deltas {
                let e = prior_line_reversed
                    .entry((d.line_id, d.seller_id))
                    .or_insert(0);
                *e = e.saturating_add(d.reversed_discount_minor);
            }
        }
    }

    let claimed_lines: Vec<LineDiscountDelta> =
        serde_json::from_value(red.line_shares_json.clone()).unwrap_or_default();
    let hsn_shares: Vec<HsnGstDiscountShare> =
        serde_json::from_value(red.hsn_gst_shares_json.clone()).unwrap_or_default();

    let alloc = prorate_return_reversal_with_prior(
        &claimed_lines,
        &hsn_shares,
        agg.promotion.cost_bearer,
        agg.promotion.shared_platform_bps,
        &req.returned_items,
        red.reversed_discount_minor,
        red.claimed_discount_minor,
        &prior_line_reversed,
    )?;

    let should_restore =
        req.reversal_kind == ReversalKind::PreDispatchCancel || agg.campaign_restore_on_return;
    let new_reversed_total = red
        .reversed_discount_minor
        .saturating_add(alloc.total_reversed_minor);
    let new_status = if new_reversed_total >= red.claimed_discount_minor {
        "REVERSED"
    } else {
        "COMMITTED"
    };

    let rev_id = RedemptionReversalId::new();
    let lines_json = serde_json::to_string(&alloc.line_reversals)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let hsn_json = serde_json::to_string(&alloc.hsn_gst_reversals)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE promotion_redemptions
             SET reversed_discount_minor = ?, status = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'COMMITTED'
               AND (reversed_discount_minor + ?) <= claimed_discount_minor",
            vec![
                new_reversed_total.into(),
                new_status.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&red.id).into(),
                red.version.into(),
                alloc.total_reversed_minor.into(),
            ],
        ),
        SqlStmt::new(
            "INSERT INTO promotion_redemption_reversals (
                id, shop_id, redemption_id, promotion_id, reversal_idempotency_key,
                reversal_kind, seller_id, reversed_discount_minor, seller_reversed_minor,
                platform_reversed_minor, budget_restored, line_reversals_json,
                hsn_gst_reversals_json, created_at_ms
             ) VALUES (
                ?, ?, ?, ?, ?,
                (SELECT CASE WHEN changes() = 1 THEN ? ELSE NULL END),
                ?, ?, ?, ?, ?, ?, ?, ?
             )",
            vec![
                (&rev_id).into(),
                (&ctx.shop_id).into(),
                (&red.id).into(),
                (&red.promotion_id).into(),
                req.reversal_id.clone().into(),
                req.reversal_kind.to_string().into(),
                req.seller_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                alloc.total_reversed_minor.into(),
                alloc.seller_reversed_minor.into(),
                alloc.platform_reversed_minor.into(),
                i64::from(should_restore).into(),
                lines_json.into(),
                hsn_json.into(),
                now_ms.into(),
            ],
        ),
    ];

    if should_restore && let Some(budget) = &agg.campaign_budget {
        let restore_amt = match budget.budget_type {
            BudgetType::Usage | BudgetType::UseByAttribute => i64::from(new_status == "REVERSED"),
            BudgetType::Spend | BudgetType::SpendByAttribute => compute_budget_minor_delta(
                budget,
                &red.currency_code,
                alloc.total_reversed_minor,
                red.fx_rate_ppm,
            )?,
        };
        if restore_amt > 0 {
            stmts.push(SqlStmt::new(
                "UPDATE campaign_budgets
                 SET used_minor = MAX(0, used_minor - ?), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![restore_amt.into(), now_ms.into(), (&ctx.shop_id).into(), (&budget.id).into()],
            ));
            if matches!(budget.budget_type, BudgetType::UseByAttribute | BudgetType::SpendByAttribute)
                && let Some(ar) = store
                    .query_one_opt(
                        "SELECT customer_id, customer_identity_hmac, card_alias_hmac
                         FROM promotion_redemptions WHERE shop_id = ? AND id = ? LIMIT 1",
                        vec![(&ctx.shop_id).into(), (&red.id).into()],
                    )
                    .await?
                && let Ok((attr_val, _)) = resolve_budget_attr_value(
                    budget.attribute_key.as_deref(),
                    ar.get("customer_id").and_then(|v| v.as_str()),
                    ar.get("customer_identity_hmac").and_then(|v| v.as_str()),
                    ar.get("card_alias_hmac").and_then(|v| v.as_str()),
                )
            {
                stmts.push(SqlStmt::new(
                    "UPDATE campaign_budget_usages
                     SET used_minor = MAX(0, used_minor - ?), version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND budget_id = ? AND attribute_value_hmac = ? AND deleted_at_ms IS NULL",
                    vec![restore_amt.into(), now_ms.into(), (&ctx.shop_id).into(), (&budget.id).into(), attr_val.into()],
                ));
            }
        }
    }

    if req.reversal_kind == ReversalKind::PreDispatchCancel && new_status == "REVERSED" {
        stmts.push(SqlStmt::new(
            "UPDATE promotions
             SET used_count = MAX(0, used_count - 1), version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&red.promotion_id).into()],
        ));
        if let Some(pcid) = &red.promotion_code_id {
            stmts.push(SqlStmt::new(
                "UPDATE promotion_codes
                 SET used_count = MAX(0, used_count - 1),
                     status = CASE
                       WHEN MAX(0, used_count - 1) < usage_limit AND usage_claims_count = 0 AND held_cart_id IS NULL
                       THEN 'UNUSED' ELSE status END,
                     used_order_id = CASE WHEN MAX(0, used_count - 1) = 0 THEN NULL ELSE used_order_id END,
                     version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), pcid.into()],
            ));
        }
    }

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "promotion.redemption.reversed",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "redemption_id": red.id,
                "reversed_discount_minor": alloc.total_reversed_minor,
                "budget_restored": should_restore
            }),
        ),
        now_ms,
    )
    .await?;
    ensure_occ_updated(
        res.first().map_or(0, |r| r.rows_affected),
        "PromotionRedemption",
        red.id.as_str(),
    )?;

    Ok(PromotionRedemptionReversalRecord {
        id: rev_id,
        shop_id: ctx.shop_id.clone(),
        redemption_id: red.id,
        promotion_id: red.promotion_id,
        reversal_idempotency_key: req.reversal_id,
        reversal_kind: req.reversal_kind,
        seller_id: req.seller_id,
        reversed_discount_minor: alloc.total_reversed_minor,
        seller_reversed_minor: alloc.seller_reversed_minor,
        platform_reversed_minor: alloc.platform_reversed_minor,
        budget_restored: should_restore,
        created_at_ms: now_ms,
    })
}
