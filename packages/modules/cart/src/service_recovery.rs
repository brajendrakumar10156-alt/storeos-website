//! Abandoned cart win-back discovery and scanner-safe 2-step cart recovery links (`storeos-cart`).

use crate::errors::CartModuleError;
use crate::inputs::IssueRecoveryTokenInput;
use crate::models::{CartRecordDto, CartStatus, HydratedCartDto};
use crate::models_ops::{CartRecoveryTokenDto, RecoveryChannel, RecoveryDecision};
use crate::repository::CartRepository;
use crate::repository_ops::CartOpsRepository;
use crate::validators::{
    shop_salted_sha256, validate_raw_token, DEFAULT_CART_TTL_MS, MAX_CART_TTL_MS,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CartId, CartRecoveryTokenId, EngineError, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

pub struct CartRecoveryService;

impl CartRecoveryService {
    pub async fn list_abandoned_candidates(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        idle_before_ms: i64,
        max_stage: u8,
        limit: i64,
    ) -> Result<Vec<CartRecordDto>, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "cart_recovery".to_string(),
                operation: "list_abandoned_candidates".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "cart_recovery", "read")?;
        CartOpsRepository::list_abandoned_candidates(store, &ctx.shop_id, idle_before_ms, max_stage, limit).await
    }

    pub async fn advance_winback_stage(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        next_stage: u8,
        channel: RecoveryChannel,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "cart_recovery".to_string(),
                operation: "advance_winback_stage".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "cart_recovery", "write")?;
        if !(1..=3).contains(&next_stage) {
            return Err(CartModuleError::Validation {
                code: "INVALID_WINBACK_STAGE",
                message: "Winback stage must be 1 (30m), 2 (2h), or 3 (6h)".to_string(),
            }
            .into());
        }
        let stmts = vec![SqlStmt::new(
            "UPDATE carts SET abandoned_winback_stage = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND status = 'ACTIVE' AND abandoned_winback_stage < ? AND deleted_at_ms IS NULL",
            vec![
                i64::from(next_stage).into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                i64::from(next_stage).into(),
            ],
        )];
        let mutation = OutboxMutation::from_event(DomainEvent::CartAbandonedWinbackAdvanced {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            stage: next_stage,
            channel: channel.to_string(),
        })?;
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(CartModuleError::Conflict {
                message: "Cart is inactive or winback stage already dispatched".to_string(),
            }
            .into());
        }
        Ok(())
    }

    pub async fn issue_recovery_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: IssueRecoveryTokenInput,
        now_ms: i64,
    ) -> Result<CartRecoveryTokenDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "cart_recovery".to_string(),
                operation: "issue_recovery_token".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "cart_recovery", "write")?;
        let clean_tok = validate_raw_token(&input.plain_token, "INVALID_RECOVERY_TOKEN", "Recovery token")?;
        if !(1..=3).contains(&input.stage) {
            return Err(CartModuleError::Validation {
                code: "INVALID_WINBACK_STAGE",
                message: "Recovery token stage must be 1..=3".to_string(),
            }
            .into());
        }
        let cart = CartRepository::find_cart_record(store, &ctx.shop_id, &input.cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: input.cart_id.to_string(),
            })?;
        if cart.status != CartStatus::Active {
            return Err(CartModuleError::InvalidState {
                entity: "cart",
                from: cart.status.to_string(),
                to: "RECOVERY_TOKEN".to_string(),
            }
            .into());
        }
        let ttl = if input.ttl_ms > 0 { input.ttl_ms } else { DEFAULT_CART_TTL_MS };
        if ttl > MAX_CART_TTL_MS {
            return Err(CartModuleError::Validation {
                code: "INVALID_RECOVERY_TTL",
                message: "Recovery token TTL cannot exceed 90 days".to_string(),
            }
            .into());
        }
        let expires = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        let tok_hash = shop_salted_sha256(&ctx.shop_id, "cart-recovery", &clean_tok);
        let id = CartRecoveryTokenId::new();
        CartOpsRepository::insert_recovery_token(
            store,
            &id,
            &ctx.shop_id,
            &cart.id,
            &tok_hash,
            input.stage,
            input.channel,
            expires,
            now_ms,
        )
        .await
    }

    pub async fn inspect_recovery_link(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        plain_token: &str,
        now_ms: i64,
    ) -> Result<RecoveryDecision, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_cart", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "cart_recovery", "read")?;
        }
        let Ok(clean_tok) = validate_raw_token(plain_token, "INVALID_RECOVERY_TOKEN", "Recovery token") else {
            return Ok(RecoveryDecision::Invalid);
        };
        let tok_hash = shop_salted_sha256(&ctx.shop_id, "cart-recovery", &clean_tok);
        let Some(rec) = CartOpsRepository::find_recovery_token_by_hash(store, &ctx.shop_id, &tok_hash).await? else {
            return Ok(RecoveryDecision::Invalid);
        };
        if now_ms > rec.expires_at_ms {
            return Ok(RecoveryDecision::Invalid);
        }
        let Some(hydrated) = CartRepository::hydrate_cart(store, &ctx.shop_id, &rec.cart_id).await? else {
            return Ok(RecoveryDecision::Invalid);
        };
        if hydrated.cart.status == CartStatus::Completed {
            return Ok(RecoveryDecision::Invalid);
        }
        if rec.consumed_at_ms.is_some() {
            return Ok(RecoveryDecision::AlreadyRestored { cart_id: rec.cart_id });
        }
        if let Some(owner_id) = hydrated.cart.customer_id
            && ctx.actor.customer_id() != Some(&owner_id)
            && is_storefront_actor(&ctx.actor)
        {
            return Ok(RecoveryDecision::LoginRequired {
                cart_id: rec.cart_id,
                expected_customer_id: owner_id,
            });
        }

        Ok(RecoveryDecision::Ready {
            cart_id: hydrated.cart.id,
            item_count: hydrated.totals.item_count,
            total_minor: hydrated.totals.total_minor,
            currency_code: hydrated.cart.currency_code,
        })
    }

    pub async fn confirm_restore_recovery_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        plain_token: &str,
        new_visitor_session_token: &str,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_cart", "write")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "cart_recovery", "write")?;
        }
        let clean_tok = validate_raw_token(plain_token, "INVALID_RECOVERY_TOKEN", "Recovery token")?;
        let new_sess = validate_raw_token(new_visitor_session_token, "INVALID_CART_TOKEN", "Session token")?;
        let tok_hash = shop_salted_sha256(&ctx.shop_id, "cart-recovery", &clean_tok);
        let rec = CartOpsRepository::find_recovery_token_by_hash(store, &ctx.shop_id, &tok_hash)
            .await?
            .ok_or_else(|| CartModuleError::Validation {
                code: "INVALID_RECOVERY_TOKEN",
                message: "Recovery token not found".to_string(),
            })?;
        if now_ms > rec.expires_at_ms {
            return Err(CartModuleError::Validation {
                code: "RECOVERY_TOKEN_EXPIRED",
                message: "Recovery link has expired".to_string(),
            }
            .into());
        }
        if rec.consumed_at_ms.is_some() {
            return Err(CartModuleError::Conflict {
                message: "Recovery token was already consumed".to_string(),
            }
            .into());
        }

        let cart = CartRepository::find_cart_record(store, &ctx.shop_id, &rec.cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: rec.cart_id.to_string(),
            })?;
        cart.status.ensure_mutable()?;
        if let Some(ref owner_id) = cart.customer_id
            && is_storefront_actor(&ctx.actor)
            && ctx.actor.customer_id() != Some(owner_id)
        {
            return Err(EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "recovery_requires_owning_customer_login".to_string(),
            });
        }

        let new_sess_hash = shop_salted_sha256(&ctx.shop_id, "cart-session", &new_sess);
        let op_id = CartRepository::new_op_id();
        let stmts = vec![
            SqlStmt::new(
                "UPDATE cart_recovery_tokens SET consumed_at_ms = ?, consumed_by_cart_id = ?
                 WHERE shop_id = ? AND id = ? AND consumed_at_ms IS NULL",
                vec![now_ms.into(), (&cart.id).into(), (&ctx.shop_id).into(), (&rec.id).into()],
            ),
            SqlStmt::new(
                "UPDATE carts SET session_token_sha256 = ?, last_op_id = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
                vec![
                    new_sess_hash.into(),
                    op_id.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&cart.id).into(),
                    cart.version.into(),
                ],
            ),
        ];
        let mutation = OutboxMutation::from_event(DomainEvent::CartRecoveryRestored {
            shop_id: ctx.shop_id.clone(),
            source_cart_id: cart.id.clone(),
            restored_cart_id: cart.id.clone(),
        })?;
        let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(CartModuleError::Conflict {
                message: "Concurrent recovery token consumption conflict".to_string(),
            }
            .into());
        }

        CartRepository::hydrate_cart(store, &ctx.shop_id, &cart.id)
            .await?
            .ok_or_else(|| {
                CartModuleError::NotFound {
                    entity: "cart",
                    id: cart.id.to_string(),
                }
                .into()
            })
    }
}
