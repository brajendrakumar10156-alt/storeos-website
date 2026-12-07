//! GiftCard Voiding for canceled orders and Atomic Customer StoreCredit Wallet Claim
//! (`storeos-gift-card` + `storeos-customer` single D1 batch).

use crate::crypto_codes::{compute_email_hmac, normalize_email_for_hmac};
use crate::errors::{invalid_card_or_pin_err, not_found_err, val_err};
use crate::inputs::{ClaimGiftCardToWalletInput, GiftCardCryptoConfig};
use crate::models::{GiftCardDto, GiftCardStatus, GiftCardTxKind};
use crate::repository::GiftCardRepository;
use crate::service_auth_quote::authenticate_stored_card;
use crate::service_issuance::CHUNK_CARDS_PER_BATCH;
use serde_json::{json, Map};
use storeos_customer::inputs::AdjustStoreCreditInput;
use storeos_customer::models::StoreCreditTxKind;
use storeos_customer::CustomerService;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, OrderId, Paise, RequestContext};
use storeos_mod_common::validators::require_non_empty;
use storeos_mod_common::{actor_label_for_audit, guard_write, is_storefront_actor, OutboxMutation};

pub async fn void_purchased_gift_cards_for_order(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    order_id: &OrderId,
    reason: &str,
    now_ms: i64,
) -> Result<Vec<GiftCardDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let clean_reason = require_non_empty(reason, "INVALID_REASON", "reason", 200)?;
    let cards = GiftCardRepository::list_cards_by_order(store, &ctx.shop_id, order_id).await?;
    let actor = actor_label_for_audit(&ctx.actor);
    let mut stmts = Vec::new();
    for c in &cards {
        if c.status == GiftCardStatus::Voided {
            continue;
        }
        if c.remaining_amount_minor != c.initial_amount_minor || c.held_amount_minor > 0 || c.topped_up_amount_minor > 0 {
            return Err(val_err(
                "GIFT_CARD_ALREADY_USED",
                format!("Gift card {} already has redemptions or holds and cannot be voided", c.id),
            ));
        }
        stmts.push(SqlStmt::new(
            "UPDATE gift_cards SET
                status = 'VOIDED', delivery_status = 'CANCELED', scheduled_code_sealed = NULL,
                remaining_amount_minor = 0, disable_reason = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![clean_reason.clone().into(), now_ms.into(), (&ctx.shop_id).into(), (&c.id).into(), c.version.into()],
        ));
        stmts.push(GiftCardRepository::build_occ_abort_guard());
        stmts.push(GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &c.id,
            None,
            GiftCardTxKind::Voided,
            -c.remaining_amount_minor,
            0,
            0,
            0,
            Some(order_id),
            None,
            None,
            None,
            &actor,
            Some(&clean_reason),
            &Map::new(),
            None,
            now_ms,
        ));
    }
    for chunk in stmts.chunks(CHUNK_CARDS_PER_BATCH * 3) {
        GiftCardRepository::commit_gc_occ(
            store,
            sink,
            ctx,
            chunk.to_vec(),
            OutboxMutation::named("gift_card.order_voided", json!({ "order_id": order_id, "count": chunk.len() / 3 })),
            now_ms,
            "Concurrent gift card conflict while voiding order",
        )
        .await?;
    }
    GiftCardRepository::list_cards_by_order(store, &ctx.shop_id, order_id).await
}

/// Atomically claims entire remaining gift card balance into the customer's StoreCredit wallet in 1 D1 batch.
pub async fn claim_gift_card_to_store_credit(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: ClaimGiftCardToWalletInput,
    now_ms: i64,
) -> Result<GiftCardDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_gift_card", "claim")?;
        if ctx.actor.customer_id() != Some(&input.customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_gift_card".to_string(),
                operation: "cross_customer_claim_blocked".to_string(),
            });
        }
    } else {
        guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
        guard_write(ctx, &ctx.shop_id, "store_credit", "update")?;
    }
    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    if !policy.allow_store_credit_claim {
        return Err(val_err(
            "STORE_CREDIT_CLAIM_DISABLED",
            "Claiming gift card balance into StoreCredit is disabled by policy",
        ));
    }
    let rec = authenticate_stored_card(store, ctx, cfg, &input.code, input.pin.as_ref(), now_ms).await?;
    if rec.dto.currency_code != input.currency_code {
        return Err(val_err(
            "GIFT_CARD_CURRENCY_MISMATCH",
            "Gift card currency does not match StoreCredit account currency",
        ));
    }
    if rec.dto.held_amount_minor > 0 {
        return Err(val_err(
            "CANNOT_CLAIM_WITH_ACTIVE_HOLDS",
            "Gift card has active checkout holds and cannot be claimed right now",
        ));
    }
    if let Some(ref card_email_hmac) = rec.assigned_email_hmac {
        let Some(ref claim_em) = input.claim_email else {
            return Err(val_err("CLAIM_EMAIL_REQUIRED", "Assigned gift card requires claim_email verification"));
        };
        let norm_claim = normalize_email_for_hmac(claim_em)?;
        let claim_hmac = compute_email_hmac(cfg, &ctx.shop_id, &norm_claim)?;
        if !constant_time_eq::constant_time_eq(card_email_hmac.as_bytes(), claim_hmac.as_bytes()) {
            return Err(invalid_card_or_pin_err());
        }
    }
    let claim_amt = rec.dto.remaining_amount_minor;
    if claim_amt <= 0 {
        return Err(val_err("ZERO_CLAIM_BALANCE", "Gift card has 0 remaining balance to claim"));
    }

    let (_acct_id, sc_stmts, _sc_mut, _new_bal) = CustomerService::build_store_credit_stmts(
        store,
        ctx,
        &AdjustStoreCreditInput {
            customer_id: input.customer_id.clone(),
            currency_code: input.currency_code,
            tx_kind: StoreCreditTxKind::Credit,
            amount_minor: claim_amt,
            reference_id: Some(rec.dto.id.to_string()),
            reason: format!("Claimed gift card ****{}", rec.dto.last4),
            expires_at_ms: None,
        },
        now_ms,
    )
    .await?;

    let actor = actor_label_for_audit(&ctx.actor);
    let mut stmts = vec![
        SqlStmt::new(
            "UPDATE gift_cards SET
                remaining_amount_minor = 0, status = 'EXHAUSTED', assigned_customer_id = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND held_amount_minor = 0 AND remaining_amount_minor = ?",
            vec![
                (&input.customer_id).into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&rec.dto.id).into(),
                rec.dto.version.into(),
                claim_amt.into(),
            ],
        ),
        GiftCardRepository::build_occ_abort_guard(),
        GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &rec.dto.id,
            None,
            GiftCardTxKind::ClaimedToWallet,
            -claim_amt,
            0,
            0,
            0,
            None,
            None,
            None,
            Some(input.customer_id.as_str()),
            &actor,
            Some("Claimed gift card balance to customer StoreCredit"),
            &Map::new(),
            None,
            now_ms,
        ),
    ];
    stmts.extend(sc_stmts);

    let mut mutation = OutboxMutation::named(
        "gift_card.claimed_to_wallet",
        json!({ "gift_card_id": rec.dto.id, "customer_id": input.customer_id, "amount_minor": claim_amt }),
    );
    mutation = mutation.with_event(DomainEvent::GiftCardRedeemed {
        shop_id: ctx.shop_id.clone(),
        gift_card_id: rec.dto.id.clone(),
        amount_minor: Paise(claim_amt),
        order_id: None,
    });
    GiftCardRepository::commit_gc_occ(
        store,
        sink,
        ctx,
        stmts,
        mutation,
        now_ms,
        "Concurrent gift card conflict during StoreCredit claim",
    )
    .await?;
    GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &rec.dto.id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", rec.dto.id.to_string()))
}
