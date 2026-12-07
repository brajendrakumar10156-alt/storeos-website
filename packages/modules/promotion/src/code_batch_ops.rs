//! CSPRNG coupon batch generator (`getrandom`), cart code hold/theft protection,
//! and Owner/Manager-only unsealed batch code export.

use crate::decoders_rules::decode_promo_code_row;
use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{PromoCodeStatus, PromotionCodeBatchRecord, PromotionCodeRecord};
use crate::models_requests::CreateCodeBatchRequest;
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::repository_hydrate::D1_IN_CHUNK;
use crate::validators::{
    hmac_code_hex, mask_code_display, validate_code_pattern, ParsedCodePattern,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::types::{
    EngineError, PromotionCodeBatchId, PromotionCodeId, PromotionId, RequestContext, SecretString,
};
use storeos_mod_common::entity_helpers::actor_label_for_audit;
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

pub struct CodeBatchOps;

impl CodeBatchOps {
    pub async fn generate_code_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCodeBatchRequest,
        hmac_pepper: &[u8],
        master_secret: &SecretString,
        now_ms: i64,
    ) -> Result<PromotionCodeBatchRecord, EngineError> {
        guard_write(ctx, &ctx.shop_id, "promotion_code", "create")?;
        if req.requested_count <= 0 || req.requested_count > 10_000 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_BATCH_COUNT",
                message: "requested_count must be in 1..=10000".to_string(),
            }
            .into());
        }
        if req.per_code_usage_limit < 1 || req.hold_ttl_ms < 0 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_CODE_LIMIT_OR_TTL",
                message: "per_code_usage_limit >= 1 and hold_ttl_ms >= 0 required".to_string(),
            }
            .into());
        }
        if PromotionRepository::get_promotion_aggregate(store, &ctx.shop_id, &req.promotion_id)
            .await?
            .is_none()
        {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: req.promotion_id.to_string(),
            }
            .into());
        }

        let parsed = validate_code_pattern(&req.pattern, req.requested_count, 0)?;
        let batch_id = PromotionCodeBatchId::new();
        let count_usize = usize::try_from(req.requested_count).map_err(|_| EngineError::MathOverflow)?;
        let codes = generate_unique_codes_csprng(&parsed, count_usize)?;

        let created_by = actor_label_for_audit(&ctx.actor);
        let batch_stmt = SqlStmt::new(
            "INSERT INTO promotion_code_batches (
                id, shop_id, promotion_id, pattern, requested_count, generated_count,
                per_code_usage_limit, hold_ttl_ms, status, created_by, created_at_ms
             ) VALUES (?, ?, ?, ?, ?, 0, ?, ?, 'PENDING', ?, ?)",
            vec![
                (&batch_id).into(),
                (&ctx.shop_id).into(),
                (&req.promotion_id).into(),
                req.pattern.clone().into(),
                req.requested_count.into(),
                req.per_code_usage_limit.into(),
                req.hold_ttl_ms.into(),
                created_by.into(),
                now_ms.into(),
            ],
        );
        store.exec_batch_atomic(vec![batch_stmt]).await?;

        let seal_ctx = format!("{}:{}", ctx.shop_id.as_str(), batch_id.as_str());
        let mut insert_stmts = Vec::with_capacity(codes.len());
        for raw in &codes {
            let cid = PromotionCodeId::new();
            let hmac = hmac_code_hex(ctx.shop_id.as_str(), hmac_pepper, raw)?;
            let masked = mask_code_display(raw);
            let sealed = seal_secret_v2(master_secret, &seal_ctx, &SecretString::new(raw.clone()))?;
            insert_stmts.push(SqlStmt::new(
                "INSERT INTO promotion_codes (
                    id, shop_id, promotion_id, batch_id, code_hmac, code_masked, code_sealed,
                    status, usage_limit, usage_claims_count, used_count,
                    held_cart_id, held_until_ms, claimed_by_customer_id, used_order_id,
                    version, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, 'UNUSED', ?, 0, 0, NULL, NULL, NULL, NULL, 1, ?, ?)",
                vec![
                    (&cid).into(),
                    (&ctx.shop_id).into(),
                    (&req.promotion_id).into(),
                    (&batch_id).into(),
                    hmac.into(),
                    masked.into(),
                    sealed.into(),
                    req.per_code_usage_limit.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        for chunk in insert_stmts.chunks(D1_IN_CHUNK) {
            if let Err(err) = store.exec_batch_atomic(chunk.to_vec()).await {
                let _ = store
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "UPDATE promotion_code_batches SET status = 'FAILED' WHERE shop_id = ? AND id = ?",
                        vec![(&ctx.shop_id).into(), (&batch_id).into()],
                    )])
                    .await;
                return Err(err);
            }
        }

        let complete_stmt = SqlStmt::new(
            "UPDATE promotion_code_batches SET status = 'COMPLETED', generated_count = ?
             WHERE shop_id = ? AND id = ? AND status = 'PENDING'",
            vec![req.requested_count.into(), (&ctx.shop_id).into(), (&batch_id).into()],
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![complete_stmt],
            OutboxMutation::named(
                "promotion.code_batch.generated",
                serde_json::json!({
                    "shop_id": ctx.shop_id,
                    "batch_id": batch_id,
                    "count": req.requested_count
                }),
            ),
            now_ms,
        )
        .await?;

        Ok(PromotionCodeBatchRecord {
            id: batch_id,
            shop_id: ctx.shop_id.clone(),
            promotion_id: req.promotion_id,
            pattern: req.pattern,
            requested_count: req.requested_count,
            generated_count: req.requested_count,
            per_code_usage_limit: req.per_code_usage_limit,
            hold_ttl_ms: req.hold_ttl_ms,
            status: "COMPLETED".to_string(),
            created_at_ms: now_ms,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn hold_batch_code_for_cart(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        promotion_id: &PromotionId,
        normalized_code: &str,
        cart_id: &str,
        hold_ttl_ms: i64,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<PromotionCodeRecord, EngineError> {
        let hmac = hmac_code_hex(ctx.shop_id.as_str(), hmac_pepper, normalized_code)?;
        let Some(mut rec) = CodeRepository::find_code_by_hmac(store, &ctx.shop_id, &hmac).await?
        else {
            return Err(PromotionModuleError::Validation {
                code: "PROMOTION_NOT_APPLICABLE",
                message: "Coupon code is not applicable".to_string(),
            }
            .into());
        };
        if rec.promotion_id != *promotion_id
            || matches!(rec.status, PromoCodeStatus::Revoked | PromoCodeStatus::Used)
            || rec.used_count >= rec.usage_limit
        {
            return Err(PromotionModuleError::Validation {
                code: "PROMOTION_NOT_APPLICABLE",
                message: "Coupon code is exhausted or invalid".to_string(),
            }
            .into());
        }

        if rec.usage_limit == 1 {
            let is_sf = is_storefront_actor(&ctx.actor);
            if rec.status == PromoCodeStatus::Claimed {
                if is_sf {
                    return Err(PromotionModuleError::Validation {
                        code: "PROMOTION_NOT_APPLICABLE",
                        message: "Coupon code is not applicable".to_string(),
                    }
                    .into());
                }
                return Err(PromotionModuleError::Conflict {
                    message: "Single-use coupon code is currently claimed in checkout".to_string(),
                }
                .into());
            }
            if rec.status == PromoCodeStatus::Held
                && rec.held_cart_id.as_deref() != Some(cart_id)
                && rec.held_until_ms.is_some_and(|exp| exp > now_ms)
            {
                if is_sf {
                    return Err(PromotionModuleError::Validation {
                        code: "PROMOTION_NOT_APPLICABLE",
                        message: "Coupon code is not applicable".to_string(),
                    }
                    .into());
                }
                return Err(PromotionModuleError::Conflict {
                    message: "Single-use coupon code is currently held by another cart".to_string(),
                }
                .into());
            }

            let new_until = now_ms.saturating_add(hold_ttl_ms.max(0));
            let res = store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE promotion_codes
                     SET status = 'HELD', held_cart_id = ?, held_until_ms = ?,
                         version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ?
                       AND (status = 'UNUSED' OR held_cart_id = ?
                            OR (status = 'HELD' AND (held_until_ms IS NULL OR held_until_ms <= ?)))",
                    vec![
                        cart_id.into(),
                        new_until.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        (&rec.id).into(),
                        rec.version.into(),
                        cart_id.into(),
                        now_ms.into(),
                    ],
                )])
                .await?;
            let rows = res.first().map_or(0, |r| r.rows_affected);
            if rows == 0 && is_sf {
                return Err(PromotionModuleError::Validation {
                    code: "PROMOTION_NOT_APPLICABLE",
                    message: "Coupon code is not applicable".to_string(),
                }
                .into());
            }
            ensure_occ_updated(rows, "PromotionCode", rec.id.as_str())?;
            rec.status = PromoCodeStatus::Held;
            rec.held_cart_id = Some(cart_id.to_string());
            rec.held_until_ms = Some(new_until);
            rec.version = rec.version.saturating_add(1);
        }

        let _ = sink;
        Ok(rec)
    }

    pub async fn export_batch_codes_unsealed(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        batch_id: &PromotionCodeBatchId,
        master_secret: &SecretString,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<(PromotionCodeRecord, String)>, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "promotion_code".to_string(),
                operation: "export".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "promotion_code", "export")?;

        let clamped_limit = limit.clamp(1, 100);
        let safe_offset = offset.max(0);
        let res = store
            .query_all(
                "SELECT id, shop_id, promotion_id, batch_id, code_masked, code_sealed, status,
                        usage_limit, usage_claims_count, used_count, held_cart_id, held_until_ms,
                        claimed_by_customer_id, used_order_id, version
                 FROM promotion_codes
                 WHERE shop_id = ? AND batch_id = ?
                 ORDER BY created_at_ms ASC, id ASC
                 LIMIT ? OFFSET ?",
                vec![
                    (&ctx.shop_id).into(),
                    batch_id.into(),
                    clamped_limit.into(),
                    safe_offset.into(),
                ],
            )
            .await?;

        let seal_ctx = format!("{}:{}", ctx.shop_id.as_str(), batch_id.as_str());
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            let rec = decode_promo_code_row(row)?;
            let sealed = row
                .get("code_sealed")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    EngineError::Permanent("Missing code_sealed column for batch export".to_string())
                })?;
            let plain = unseal_secret_v2(master_secret, &seal_ctx, sealed)?;
            out.push((rec, plain.expose_secret().to_string()));
        }
        Ok(out)
    }
}

fn generate_unique_codes_csprng(
    parsed: &ParsedCodePattern,
    count: usize,
) -> Result<Vec<String>, EngineError> {
    let mut seen = HashSet::with_capacity(count);
    let mut out = Vec::with_capacity(count);
    let max_attempts = count.saturating_mul(25).max(1_000);
    let mut rng_pool = [0_u8; 256];
    let mut rng_pos = rng_pool.len();

    let mut next_byte = || -> Result<u8, EngineError> {
        if rng_pos >= rng_pool.len() {
            getrandom::getrandom(&mut rng_pool)
                .map_err(|e| EngineError::Permanent(format!("CSPRNG error: {e}")))?;
            rng_pos = 0;
        }
        let b = rng_pool.get(rng_pos).copied().unwrap_or(0);
        rng_pos += 1;
        Ok(b)
    };

    for _ in 0..max_attempts {
        if out.len() >= count {
            break;
        }
        let mut s = String::with_capacity(
            parsed.prefix.len() + parsed.tokens.len() + parsed.suffix.len(),
        );
        s.push_str(&parsed.prefix);
        for &tok in &parsed.tokens {
            match tok {
                's' => {
                    let ch = loop {
                        let b = next_byte()?;
                        // 26 * 9 = 234 -> unbiased rejection below 234
                        if b < 234 {
                            break char::from(b'A' + (b % 26));
                        }
                    };
                    s.push(ch);
                }
                'd' => {
                    let ch = loop {
                        let b = next_byte()?;
                        // 10 * 25 = 250 -> unbiased rejection below 250
                        if b < 250 {
                            break char::from(b'0' + (b % 10));
                        }
                    };
                    s.push(ch);
                }
                lit => s.push(lit),
            }
        }
        s.push_str(&parsed.suffix);
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }

    if out.len() < count {
        return Err(PromotionModuleError::Internal {
            message: "Unable to generate sufficient unique batch codes without collision"
                .to_string(),
        }
        .into());
    }
    Ok(out)
}
