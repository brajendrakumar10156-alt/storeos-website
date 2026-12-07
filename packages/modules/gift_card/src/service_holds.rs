//! Two-phase checkout Holds (`place_hold` -> `capture_hold` | `release_hold`) (`storeos-gift-card`).

use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::{
    CaptureGiftCardHoldInput, GiftCardCryptoConfig, PlaceGiftCardHoldInput,
    ReleaseGiftCardHoldInput,
};
use crate::models::{GiftCardHoldDto, GiftCardHoldStatus, GiftCardStatus, GiftCardTxKind};
use crate::repository::GiftCardRepository;
use crate::service_auth_quote::{authenticate_stored_card, sweep_expired_holds_for_card_internal};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, GiftCardHoldId, Paise, RequestContext};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{
    actor_label_for_audit, guard_write, is_storefront_actor, OutboxMutation,
};

pub async fn place_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: PlaceGiftCardHoldInput,
    now_ms: i64,
) -> Result<GiftCardHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_gift_card", "write")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "gift_card", "update"))?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    if input.amount_minor <= 0 {
        return Err(val_err("INVALID_HOLD_AMOUNT", "Hold amount must be > 0"));
    }
    Paise(input.amount_minor).validate_d1_safe()?;

    let rec = authenticate_stored_card(store, ctx, cfg, &input.code, input.pin.as_ref(), now_ms).await?;
    if rec.dto.currency_code != input.currency_code {
        return Err(val_err(
            "GIFT_CARD_CURRENCY_MISMATCH",
            "Gift card currency does not match hold currency",
        ));
    }
    if let Some(existing) = GiftCardRepository::find_hold_by_idem(store, &ctx.shop_id, &idem).await? {
        if existing.gift_card_id != rec.dto.id || existing.cart_id != input.cart_id {
            return Err(EngineError::Forbidden {
                resource: "store_gift_card".to_string(),
                operation: "hold_idem_mismatch_blocked".to_string(),
            });
        }
        return Ok(existing);
    }

    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    if !policy.allow_stacking && input.existing_cart_card_count >= 1 {
        return Err(val_err(
            "GIFT_CARD_STACKING_DISABLED",
            "Store policy allows only 1 gift card per checkout",
        ));
    }
    if input.existing_cart_card_count >= policy.max_cards_per_checkout {
        return Err(val_err(
            "MAX_GIFT_CARDS_PER_CHECKOUT",
            format!("Maximum {} gift cards allowed per checkout", policy.max_cards_per_checkout),
        ));
    }

    let _ = sweep_expired_holds_for_card_internal(store, sink, ctx, Some(&rec.dto.id), now_ms).await?;
    let fresh = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &rec.dto.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", rec.dto.id.to_string()))?;
    let available = fresh.remaining_amount_minor.saturating_sub(fresh.held_amount_minor);
    if input.amount_minor > available {
        return Err(val_err(
            "INSUFFICIENT_GIFT_CARD_BALANCE",
            format!("Requested hold {} exceeds available balance {available}", input.amount_minor),
        ));
    }

    let ttl = input.ttl_ms_override.unwrap_or(policy.hold_ttl_ms).clamp(1_000, 86_400_000);
    let exp_at = now_ms.saturating_add(ttl);
    let hold_id = GiftCardHoldId::new();
    let actor = actor_label_for_audit(&ctx.actor);
    let next_held = fresh.held_amount_minor.checked_add(input.amount_minor).ok_or(EngineError::MathOverflow)?;

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET held_amount_minor = held_amount_minor + ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND (remaining_amount_minor - held_amount_minor) >= ?",
            vec![
                input.amount_minor.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&fresh.id).into(),
                fresh.version.into(),
                input.amount_minor.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        SqlStmt::new(
            "INSERT INTO gift_card_holds (
                id, shop_id, gift_card_id, cart_id, order_id, currency_code, held_amount_minor,
                captured_amount_minor, released_amount_minor, status, expires_at_ms,
                idempotency_key, version, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, NULL, ?, ?, 0, 0, 'ACTIVE', ?, ?, 1, ?, ?)",
            vec![
                (&hold_id).into(),
                (&ctx.shop_id).into(),
                (&fresh.id).into(),
                (&input.cart_id).into(),
                input.currency_code.as_str().into(),
                input.amount_minor.into(),
                exp_at.into(),
                idem.clone().into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &fresh.id,
            Some(&hold_id),
            GiftCardTxKind::HoldPlaced,
            0,
            input.amount_minor,
            fresh.remaining_amount_minor,
            next_held,
            None,
            None,
            Some(&input.cart_id),
            None,
            &actor,
            Some("Cart hold placed"),
            &Map::new(),
            Some(&format!("hold_place:{idem}")),
            now_ms,
        ),
    ];

    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("gift_card.hold_placed", json!({ "hold_id": hold_id, "amount_minor": input.amount_minor })),
        now_ms,
        "Concurrent gift card modification conflicted while placing hold",
    )
    .await?;
    GiftCardRepository::find_hold_by_id(store, &ctx.shop_id, &hold_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_hold", hold_id.to_string()))
}

pub async fn capture_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CaptureGiftCardHoldInput,
    now_ms: i64,
) -> Result<GiftCardHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let hold = GiftCardRepository::find_hold_by_id(store, &ctx.shop_id, &input.hold_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_hold", input.hold_id.to_string()))?;
    if hold.status == GiftCardHoldStatus::Captured {
        return Ok(hold);
    }
    if hold.status != GiftCardHoldStatus::Active {
        return Err(conflict_err(format!("Cannot capture hold in status {:?}", hold.status)));
    }
    let cap_amt = input.capture_amount_minor.unwrap_or(hold.held_amount_minor);
    if cap_amt <= 0 || cap_amt > hold.held_amount_minor {
        return Err(val_err(
            "INVALID_CAPTURE_AMOUNT",
            "capture_amount_minor must be in 1..=held_amount_minor",
        ));
    }
    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &hold.gift_card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", hold.gift_card_id.to_string()))?;
    if !matches!(card.status, GiftCardStatus::Active | GiftCardStatus::PartiallyRedeemed)
        || card.expires_at_ms.is_some_and(|exp| now_ms > exp)
    {
        return Err(conflict_err(format!(
            "Cannot capture hold on gift card in status {:?}",
            card.status
        )));
    }
    if card.remaining_amount_minor < cap_amt || card.held_amount_minor < hold.held_amount_minor {
        return Err(conflict_err("Gift card balance/held state inconsistent for capture"));
    }

    let release_unspent = hold.held_amount_minor - cap_amt;
    let next_rem = card.remaining_amount_minor - cap_amt;
    let next_held = card.held_amount_minor - hold.held_amount_minor;
    let next_status = if next_rem == 0 {
        GiftCardStatus::Exhausted
    } else {
        GiftCardStatus::PartiallyRedeemed
    };
    let actor = actor_label_for_audit(&ctx.actor);

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET
                remaining_amount_minor = ?, held_amount_minor = ?, status = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_rem.into(),
                next_held.into(),
                next_status.to_string().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&card.id).into(),
                card.version.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        SqlStmt::new(
            "UPDATE gift_card_holds SET
                order_id = ?, captured_amount_minor = ?, released_amount_minor = ?,
                status = 'CAPTURED', version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND status = 'ACTIVE' AND version = ?",
            vec![
                (&input.order_id).into(),
                cap_amt.into(),
                release_unspent.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&hold.id).into(),
                hold.version.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &card.id,
            Some(&hold.id),
            GiftCardTxKind::HoldCaptured,
            -cap_amt,
            -hold.held_amount_minor,
            next_rem,
            next_held,
            Some(&input.order_id),
            None,
            Some(&hold.cart_id),
            None,
            &actor,
            Some("Order captured gift card hold"),
            &Map::new(),
            Some(&format!("hold_cap:{idem}")),
            now_ms,
        ),
    ];

    let mut mutation = OutboxMutation::named(
        "gift_card.hold_captured",
        json!({ "gift_card_id": card.id, "captured_minor": cap_amt }),
    );
    mutation = mutation.with_event(DomainEvent::GiftCardRedeemed {
        shop_id: ctx.shop_id.clone(),
        gift_card_id: card.id,
        amount_minor: Paise(cap_amt),
        order_id: Some(input.order_id),
    });
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        mutation,
        now_ms,
        "Concurrent gift card conflict during hold capture",
    )
    .await?;
    GiftCardRepository::find_hold_by_id(store, &ctx.shop_id, &hold.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_hold", hold.id.to_string()))
}

async fn release_hold_inner(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: Option<&GiftCardCryptoConfig>,
    input: ReleaseGiftCardHoldInput,
    now_ms: i64,
) -> Result<GiftCardHoldDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "store_gift_card", "write"))?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    let hold = GiftCardRepository::find_hold_by_id(store, &ctx.shop_id, &input.hold_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_hold", input.hold_id.to_string()))?;
    if is_storefront_actor(&ctx.actor) {
        if input.cart_id.as_ref() != Some(&hold.cart_id) {
            return Err(EngineError::Forbidden {
                resource: "store_gift_card".to_string(),
                operation: "release_hold_cart_mismatch".to_string(),
            });
        }
        let mut authorized = false;
        if let Some(auth_cfg) = cfg
            && let Some(ref code) = input.code
        {
            let rec = authenticate_stored_card(store, ctx, auth_cfg, code, input.pin.as_ref(), now_ms).await?;
            if rec.dto.id != hold.gift_card_id {
                return Err(EngineError::Forbidden {
                    resource: "store_gift_card".to_string(),
                    operation: "release_hold_card_mismatch".to_string(),
                });
            }
            authorized = true;
        }
        if !authorized {
            let card_chk = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &hold.gift_card_id)
                .await?
                .ok_or_else(|| not_found_err("gift_card", hold.gift_card_id.to_string()))?;
            if ctx.actor.customer_id().is_none() || card_chk.assigned_customer_id != ctx.actor.customer_id().cloned() {
                return Err(EngineError::Forbidden {
                    resource: "store_gift_card".to_string(),
                    operation: "release_hold_idor_blocked".to_string(),
                });
            }
        }
    }
    if hold.status == GiftCardHoldStatus::Released {
        return Ok(hold);
    }
    if hold.status != GiftCardHoldStatus::Active {
        return Err(conflict_err(format!("Cannot release hold in status {:?}", hold.status)));
    }
    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &hold.gift_card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", hold.gift_card_id.to_string()))?;
    let next_held = card.held_amount_minor.saturating_sub(hold.held_amount_minor);
    let actor = actor_label_for_audit(&ctx.actor);

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET held_amount_minor = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![next_held.into(), now_ms.into(), (&ctx.shop_id).into(), (&card.id).into(), card.version.into()],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        SqlStmt::new(
            "UPDATE gift_card_holds SET status = 'RELEASED', released_amount_minor = held_amount_minor, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND status = 'ACTIVE' AND version = ?",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&hold.id).into(), hold.version.into()],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &card.id,
            Some(&hold.id),
            GiftCardTxKind::HoldReleased,
            0,
            -hold.held_amount_minor,
            card.remaining_amount_minor,
            next_held,
            None,
            None,
            Some(&hold.cart_id),
            None,
            &actor,
            Some(input.reason.as_deref().unwrap_or("Hold released")),
            &Map::new(),
            Some(&format!("hold_rel:{idem}")),
            now_ms,
        ),
    ];
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("gift_card.hold_released", json!({ "hold_id": hold.id })),
        now_ms,
        "Concurrent gift card conflict during hold release",
    )
    .await?;
    GiftCardRepository::find_hold_by_id(store, &ctx.shop_id, &hold.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_hold", hold.id.to_string()))
}

pub async fn release_hold(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ReleaseGiftCardHoldInput,
    now_ms: i64,
) -> Result<GiftCardHoldDto, EngineError> {
    release_hold_inner(store, sink, ctx, None, input, now_ms).await
}

pub async fn release_hold_by_code(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: ReleaseGiftCardHoldInput,
    now_ms: i64,
) -> Result<GiftCardHoldDto, EngineError> {
    release_hold_inner(store, sink, ctx, Some(cfg), input, now_ms).await
}
