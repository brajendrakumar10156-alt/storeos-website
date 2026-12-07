//! GiftCard Lifecycle Operations: Refund (w/ expired reactivation), TopUp & Deactivation (`storeos-gift-card`).

use crate::decoders::opt_i64_sql;
use crate::errors::{not_found_err, val_err};
use crate::inputs::{RefundToGiftCardInput, TopUpGiftCardInput};
use crate::models::{GiftCardDto, GiftCardStatus, GiftCardTxKind};
use crate::repository::GiftCardRepository;
use crate::service_issuance::DAY_MS;
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, GiftCardId, Paise, RequestContext};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{actor_label_for_audit, guard_write, OutboxMutation};

pub async fn refund_to_gift_card(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RefundToGiftCardInput,
    now_ms: i64,
) -> Result<GiftCardDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    if let Some(_prev) =
        GiftCardRepository::find_tx_by_idem(store, &ctx.shop_id, &input.gift_card_id, &idem).await?
    {
        return GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &input.gift_card_id)
            .await?
            .ok_or_else(|| not_found_err("gift_card", input.gift_card_id.to_string()));
    }
    if input.amount_minor <= 0 {
        return Err(val_err("INVALID_REFUND_AMOUNT", "Gift card refund amount must be > 0"));
    }
    Paise(input.amount_minor).validate_d1_safe()?;
    let reason = require_non_empty(&input.reason, "INVALID_REASON", "reason", 200)?;

    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &input.gift_card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", input.gift_card_id.to_string()))?;
    if matches!(
        card.status,
        GiftCardStatus::PendingPayment
            | GiftCardStatus::Inactive
            | GiftCardStatus::Voided
            | GiftCardStatus::Deactivated
    ) {
        return Err(val_err(
            "GIFT_CARD_NOT_REFUNDABLE_STATUS",
            format!("Cannot refund to gift card in status {:?}", card.status),
        ));
    }
    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    let is_expired = card.status == GiftCardStatus::Expired || card.expires_at_ms.is_some_and(|e| now_ms > e);
    if is_expired && !policy.reactivate_expired_on_refund {
        return Err(val_err(
            "GIFT_CARD_EXPIRED_NO_REFUND_REACTIVATE",
            "Store policy blocks refund reactivation of expired gift cards",
        ));
    }

    let next_rem = card
        .remaining_amount_minor
        .checked_add(input.amount_minor)
        .ok_or(EngineError::MathOverflow)?;
    Paise(next_rem).validate_d1_safe()?;
    let next_exp = if is_expired {
        let grace_exp = now_ms.saturating_add(policy.refund_expiry_grace_days.saturating_mul(DAY_MS));
        Some(card.expires_at_ms.map_or(grace_exp, |old| old.max(grace_exp)))
    } else {
        card.expires_at_ms
    };
    let max_loaded = card.initial_amount_minor.saturating_add(card.topped_up_amount_minor);
    let next_status = if next_rem < max_loaded {
        GiftCardStatus::PartiallyRedeemed
    } else {
        GiftCardStatus::Active
    };
    let actor = actor_label_for_audit(&ctx.actor);

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET
                remaining_amount_minor = ?, status = ?, expires_at_ms = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_rem.into(),
                next_status.to_string().into(),
                opt_i64_sql(next_exp),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&card.id).into(),
                card.version.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &card.id,
            None,
            GiftCardTxKind::Refunded,
            input.amount_minor,
            0,
            next_rem,
            card.held_amount_minor,
            Some(&input.order_id),
            input.return_id.as_ref(),
            None,
            None,
            &actor,
            Some(&reason),
            &Map::new(),
            Some(&idem),
            now_ms,
        ),
    ];

    let mut mutation = OutboxMutation::named(
        "gift_card.refunded",
        json!({ "gift_card_id": card.id, "amount_minor": input.amount_minor }),
    );
    mutation = mutation.with_event(DomainEvent::GiftCardRefunded {
        shop_id: ctx.shop_id.clone(),
        gift_card_id: card.id.clone(),
        amount_minor: Paise(input.amount_minor),
        order_id: Some(input.order_id),
    });
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        mutation,
        now_ms,
        "Concurrent gift card conflict during refund",
    )
    .await?;
    GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &card.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", card.id.to_string()))
}

pub async fn top_up_gift_card(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: TopUpGiftCardInput,
    now_ms: i64,
) -> Result<GiftCardDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let idem = require_non_empty(&input.idempotency_key, "INVALID_IDEM_KEY", "idempotency_key", 128)?;
    if let Some(_prev) =
        GiftCardRepository::find_tx_by_idem(store, &ctx.shop_id, &input.gift_card_id, &idem).await?
    {
        return GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &input.gift_card_id)
            .await?
            .ok_or_else(|| not_found_err("gift_card", input.gift_card_id.to_string()));
    }
    if input.amount_minor <= 0 {
        return Err(val_err("INVALID_TOP_UP_AMOUNT", "Top-up amount must be > 0"));
    }
    Paise(input.amount_minor).validate_d1_safe()?;
    let reason = require_non_empty(&input.reason, "INVALID_REASON", "reason", 200)?;

    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &input.gift_card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", input.gift_card_id.to_string()))?;
    if matches!(card.status, GiftCardStatus::PendingPayment | GiftCardStatus::Voided) {
        return Err(val_err("INVALID_TOP_UP_STATUS", "Cannot top up pending or voided gift card"));
    }

    let next_topped = card.topped_up_amount_minor.checked_add(input.amount_minor).ok_or(EngineError::MathOverflow)?;
    let next_rem = card.remaining_amount_minor.checked_add(input.amount_minor).ok_or(EngineError::MathOverflow)?;
    Paise(next_rem).validate_d1_safe()?;
    let next_status = if card.status == GiftCardStatus::Exhausted {
        GiftCardStatus::PartiallyRedeemed
    } else {
        card.status
    };
    let actor = actor_label_for_audit(&ctx.actor);

    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET
                topped_up_amount_minor = ?, remaining_amount_minor = ?, status = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                next_topped.into(),
                next_rem.into(),
                next_status.to_string().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&card.id).into(),
                card.version.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &card.id,
            None,
            GiftCardTxKind::TopUp,
            input.amount_minor,
            0,
            next_rem,
            card.held_amount_minor,
            None,
            None,
            None,
            None,
            &actor,
            Some(&reason),
            &Map::new(),
            Some(&idem),
            now_ms,
        ),
    ];
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("gift_card.topped_up", json!({ "gift_card_id": card.id, "amount_minor": input.amount_minor })),
        now_ms,
        "Concurrent gift card conflict during top-up",
    )
    .await?;
    GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &card.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", card.id.to_string()))
}

pub async fn deactivate_gift_card(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    card_id: &GiftCardId,
    reason: &str,
    now_ms: i64,
) -> Result<GiftCardDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let clean_reason = require_non_empty(reason, "INVALID_REASON", "reason", 200)?;
    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", card_id.to_string()))?;
    if card.status == GiftCardStatus::Deactivated {
        return Ok(card);
    }
    if card.status == GiftCardStatus::Voided {
        return Err(val_err("GIFT_CARD_VOIDED", "Voided card cannot be deactivated"));
    }
    let actor = actor_label_for_audit(&ctx.actor);
    let stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET status = 'DEACTIVATED', disable_reason = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![clean_reason.clone().into(), now_ms.into(), (&ctx.shop_id).into(), card_id.into(), card.version.into()],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            card_id,
            None,
            GiftCardTxKind::Deactivated,
            0,
            0,
            card.remaining_amount_minor,
            card.held_amount_minor,
            None,
            None,
            None,
            None,
            &actor,
            Some(&clean_reason),
            &Map::new(),
            None,
            now_ms,
        ),
    ];
    let mut mutation = OutboxMutation::named("gift_card.deactivated", json!({ "gift_card_id": card_id }));
    mutation = mutation.with_event(DomainEvent::GiftCardDeactivated {
        shop_id: ctx.shop_id.clone(),
        gift_card_id: card_id.clone(),
        reason: clean_reason,
    });
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        mutation,
        now_ms,
        "Concurrent gift card conflict during deactivation",
    )
    .await?;
    GiftCardRepository::find_card_by_id(store, &ctx.shop_id, card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", card_id.to_string()))
}
