//! Checkout preview, locked completion claim/finalize/release saga hooks (`storeos-cart`).

use crate::decoders::opt_str_sql;
use crate::engine_context_hash::compute_cart_context_hash;
use crate::engine_splits::evaluate_checkout_readiness;
use crate::engine_totals_cart::{compute_cod_advance_split, seal_authoritative_cart_amount};
use crate::errors::CartModuleError;
use crate::inputs::{CompleteCartValidationInput, EvaluatePreviewInput};
use crate::models::{CartStatus, HydratedCartDto};
use crate::models_ops::{
    CartCheckoutPreviewDto, CartCompletionClaimOutcome, CheckoutReadinessStatus,
};
use crate::repository::CartRepository;
use crate::repository_ops::CartOpsRepository;
use crate::service_crud::guard_cart_write;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, normalize_postal_for_currency_and_country,
    DEFAULT_COMPLETION_FENCE_MS, DEFAULT_LOCK_TTL_MS,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::extensions::{CartLineSnapshot, CartSnapshot, ExtensionRegistry};
use storeos_kernel::types::{
    CartId, EngineError, OrderGroupId, OrderId, Paise, RequestContext, ShopId,
};
use storeos_mod_common::{guard_read, is_storefront_actor, OutboxMutation};

pub struct CartOrchestrationService;

impl CartOrchestrationService {
    pub async fn evaluate_checkout_preview(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: EvaluatePreviewInput,
        extensions: Option<&ExtensionRegistry>,
        guest_session_token: Option<&str>,
    ) -> Result<CartCheckoutPreviewDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_cart", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "cart", "read")?;
        }
        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, &input.cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: input.cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &hydrated.cart, guest_session_token, "checkout_preview")?;
        let _verified_amt = seal_authoritative_cart_amount(
            &hydrated,
            &input.client_submitted_line_prices,
            input.client_submitted_total_minor,
        )?;

        let eff_pin = input
            .customer_pincode
            .as_deref()
            .or_else(|| {
                hydrated
                    .shipping_address
                    .as_ref()
                    .and_then(|a| a.postal_code.as_deref())
            })
            .or(hydrated.cart.shipping_pincode.as_deref());
        let country_hint = hydrated
            .shipping_address
            .as_ref()
            .map(|a| a.country_code.as_str());
        if let Some(pin) = eff_pin
            && !pin.trim().is_empty()
        {
            let _ = normalize_postal_for_currency_and_country(
                hydrated.cart.currency_code,
                country_hint,
                pin,
                input.is_cod_payment,
                &input.cod_blocked_pins,
            )?;
        }

        let (adv_prepaid, cod_rem) = compute_cod_advance_split(
            hydrated.totals.total_minor,
            input.is_cod_payment,
            input.prepaid_advance_bps,
        )?;

        let ext_issues = match extensions {
            Some(reg) => {
                let snap = CartSnapshot {
                    cart_id: hydrated.cart.id.clone(),
                    subtotal: Paise(hydrated.totals.item_subtotal_minor),
                    pincode: eff_pin.map(ToString::to_string),
                    lines: hydrated
                        .items
                        .iter()
                        .map(|li| CartLineSnapshot {
                            sku: li.variant_sku.clone().unwrap_or_else(|| li.id.to_string()),
                            variant_id: li.variant_id.clone(),
                            qty: u32::try_from(li.quantity.clamp(0, i64::from(u32::MAX))).unwrap_or(1),
                            unit_price: Paise(li.unit_price_minor),
                        })
                        .collect(),
                };
                reg.validate_cart(ctx, &snap)
                    .into_iter()
                    .map(|i| format!("{}: {}", i.target, i.message))
                    .collect()
            }
            None => Vec::new(),
        };

        Ok(CartCheckoutPreviewDto {
            cart_id: hydrated.cart.id.clone(),
            totals: hydrated.totals.clone(),
            advance_prepaid_required_minor: adv_prepaid,
            cod_collect_minor: cod_rem,
            context_hash_sha256: compute_cart_context_hash(&hydrated),
            extension_issues: ext_issues,
        })
    }

    pub async fn validate_and_claim_completion(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CompleteCartValidationInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<CartCompletionClaimOutcome, EngineError> {
        guard_cart_write(ctx)?;

        let precheck = CartRepository::find_cart_record(store, &ctx.shop_id, &input.cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: input.cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &precheck, guest_session_token, "claim_completion")?;
        if precheck.status == CartStatus::Completed {
            return Ok(CartCompletionClaimOutcome {
                cart_id: precheck.id,
                already_completed: true,
                completed_order_id: precheck.completed_order_id,
                completed_order_group_id: precheck.completed_order_group_id,
                readiness: None,
                lock_owner_token: None,
            });
        }

        let lock_owner = CartOpsRepository::acquire_cart_lock(
            store,
            &ctx.shop_id,
            &input.cart_id,
            DEFAULT_LOCK_TTL_MS,
            now_ms,
        )
        .await?;

        let result = Self::validate_and_claim_locked(
            store,
            &ctx.shop_id,
            &input,
            &lock_owner,
            now_ms,
        )
        .await;
        if result.is_err() {
            let _ = CartOpsRepository::release_cart_lock(
                store,
                &ctx.shop_id,
                &input.cart_id,
                &lock_owner,
            )
            .await;
        }
        result
    }

    async fn validate_and_claim_locked(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        input: &CompleteCartValidationInput,
        lock_owner: &str,
        now_ms: i64,
    ) -> Result<CartCompletionClaimOutcome, EngineError> {
        let hydrated = CartRepository::hydrate_cart(store, shop_id, &input.cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: input.cart_id.to_string(),
            })?;
        if hydrated.cart.status == CartStatus::Completed {
            return Ok(CartCompletionClaimOutcome {
                cart_id: hydrated.cart.id,
                already_completed: true,
                completed_order_id: hydrated.cart.completed_order_id,
                completed_order_group_id: hydrated.cart.completed_order_group_id,
                readiness: None,
                lock_owner_token: None,
            });
        }
        hydrated.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&hydrated.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;
        if hydrated.cart.version != input.expected_version {
            return Err(CartModuleError::Conflict {
                message: format!(
                    "Cart version mismatch: expected {}, actual {}",
                    input.expected_version, hydrated.cart.version
                ),
            }
            .into());
        }

        if let Some(pin) = hydrated
            .shipping_address
            .as_ref()
            .and_then(|a| a.postal_code.as_deref())
            .or(hydrated.cart.shipping_pincode.as_deref())
        {
            let country = hydrated
                .shipping_address
                .as_ref()
                .map(|a| a.country_code.as_str());
            let _ = normalize_postal_for_currency_and_country(
                hydrated.cart.currency_code,
                country,
                pin,
                input.is_cod_payment,
                &input.cod_blocked_pins,
            )?;
        }

        let readiness = evaluate_checkout_readiness(&hydrated, input)?;
        if readiness.status == CheckoutReadinessStatus::Blocked {
            return Err(CartModuleError::Validation {
                code: "CHECKOUT_NOT_READY",
                message: readiness.blocking_issues.join("; "),
            }
            .into());
        }

        let claim_res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE carts SET completion_claimed_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    shop_id.into(),
                    (&input.cart_id).into(),
                    input.expected_version.into(),
                ],
            )])
            .await?;
        if claim_res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(CartModuleError::Conflict {
                message: format!("Concurrent update detected claiming cart '{}'", input.cart_id),
            }
            .into());
        }

        Ok(CartCompletionClaimOutcome {
            cart_id: hydrated.cart.id,
            already_completed: false,
            completed_order_id: None,
            completed_order_group_id: None,
            readiness: Some(readiness),
            lock_owner_token: Some(lock_owner.to_string()),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn finalize_cart_completed_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        completed_order_id: Option<OrderId>,
        completed_order_group_id: Option<OrderGroupId>,
        lock_owner_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_write(ctx)?;
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        existing.cart.status.ensure_mutable()?;

        let op_id = CartRepository::new_op_id();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE carts SET
                status = 'COMPLETED',
                completed_at_ms = ?,
                completed_order_id = ?,
                completed_order_group_id = ?,
                completion_claimed_at_ms = NULL,
                session_token_sha256 = NULL,
                last_op_id = ?,
                version = version + 1,
                updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![
                now_ms.into(),
                opt_str_sql(completed_order_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(completed_order_group_id.as_ref().map(|v| v.as_str())),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                expected_version.into(),
            ],
        )];
        if let Some(tok) = lock_owner_token {
            stmts.push(SqlStmt::new(
                "DELETE FROM cart_locks WHERE shop_id = ? AND cart_id = ? AND owner_token = ?",
                vec![(&ctx.shop_id).into(), cart_id.into(), tok.into()],
            ));
        }
        stmts.push(CartRepository::build_occ_abort_guard(&ctx.shop_id, cart_id, &op_id));

        let mutation = OutboxMutation::from_event(DomainEvent::CartCompleted {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            order_id: completed_order_id,
            total_minor: Paise(existing.totals.total_minor),
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, cart_id, now_ms).await?;

        CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| {
                CartModuleError::NotFound {
                    entity: "cart",
                    id: cart_id.to_string(),
                }
                .into()
            })
    }

    pub async fn release_completion_claim(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        lock_owner_token: Option<&str>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_cart_write(ctx)?;
        let mut stmts = vec![SqlStmt::new(
            "UPDATE carts SET completion_claimed_at_ms = NULL, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), cart_id.into()],
        )];
        if let Some(tok) = lock_owner_token {
            stmts.push(SqlStmt::new(
                "DELETE FROM cart_locks WHERE shop_id = ? AND cart_id = ? AND owner_token = ?",
                vec![(&ctx.shop_id).into(), cart_id.into(), tok.into()],
            ));
        }
        let _ = store.exec_batch_atomic(stmts).await?;
        Ok(())
    }
}
