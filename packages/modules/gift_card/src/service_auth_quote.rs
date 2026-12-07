//! Zero-trust GiftCard verification with PIN KDF + dummy timing protection + exponential lockout,
//! quote preview, and stale abandoned hold sweeping (`storeos-gift-card`).

use crate::crypto_codes::{
    compute_code_hmac, normalize_code_for_hash, run_dummy_pin_verify, validate_crypto_config,
    verify_card_pin,
};
use crate::decoders::StoredGiftCardRecord;
use crate::errors::{invalid_card_or_pin_err, val_err};
use crate::inputs::{GiftCardCryptoConfig, VerifyGiftCardInput};
use crate::models::{GiftCardStatus, GiftCardTxKind};
use crate::models_ops::GiftCardSummaryQuoteDto;
use crate::repository::GiftCardRepository;
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, GiftCardId, RequestContext, SecretString};
use storeos_mod_common::{
    actor_label_for_audit, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

pub(crate) async fn authenticate_stored_card(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    code: &SecretString,
    pin: Option<&SecretString>,
    now_ms: i64,
) -> Result<StoredGiftCardRecord, EngineError> {
    validate_crypto_config(cfg)?;
    let Ok(canon) = normalize_code_for_hash(code.expose_secret()) else {
        run_dummy_pin_verify(cfg.kdf_profile);
        return Err(invalid_card_or_pin_err());
    };
    let code_hmac = compute_code_hmac(cfg, &ctx.shop_id, &canon)?;
    let Some(mut rec) =
        GiftCardRepository::find_stored_card_by_code_hmac(store, &ctx.shop_id, &code_hmac).await?
    else {
        run_dummy_pin_verify(cfg.kdf_profile);
        return Err(invalid_card_or_pin_err());
    };

    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    if rec.dto.locked_until_ms.is_some_and(|u| now_ms < u) {
        run_dummy_pin_verify(cfg.kdf_profile);
        return Err(invalid_card_or_pin_err());
    }

    let is_sf = is_storefront_actor(&ctx.actor);
    let pin_required = rec.dto.is_pin_required || (is_sf && policy.require_pin_for_storefront_redeem);
    let pin_ok = verify_card_pin(
        cfg.kdf_profile,
        &ctx.shop_id,
        &rec.dto.id,
        rec.pin_hash_phc.as_deref(),
        pin_required,
        pin,
    )?;

    if !pin_ok {
        let max_att = policy.max_failed_pin_attempts.max(1);
        let base_lock = policy.base_lockout_ms.max(1_000);
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE gift_cards SET
                    failed_pin_attempts = failed_pin_attempts + 1,
                    locked_until_ms = CASE
                        WHEN (failed_pin_attempts + 1) >= ? THEN
                            ? + MIN(86400000, ? * (1 << MIN(6, (failed_pin_attempts + 1) - ?)))
                        ELSE locked_until_ms
                    END,
                    updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND (locked_until_ms IS NULL OR locked_until_ms <= ?)",
                vec![
                    max_att.into(),
                    now_ms.into(),
                    base_lock.into(),
                    max_att.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&rec.dto.id).into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        return Err(invalid_card_or_pin_err());
    }

    if rec.dto.failed_pin_attempts > 0 || rec.dto.locked_until_ms.is_some() {
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE gift_cards SET failed_pin_attempts = 0, locked_until_ms = NULL, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&rec.dto.id).into()],
            )])
            .await?;
        rec.dto.failed_pin_attempts = 0;
        rec.dto.locked_until_ms = None;
    }

    if !matches!(rec.dto.status, GiftCardStatus::Active | GiftCardStatus::PartiallyRedeemed)
        || rec.dto.expires_at_ms.is_some_and(|exp| now_ms > exp)
    {
        return Err(invalid_card_or_pin_err());
    }
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id().is_none() && !policy.allow_guest_bearer_redeem {
            return Err(invalid_card_or_pin_err());
        }
        if let Some(ref assigned_cid) = rec.dto.assigned_customer_id
            && ctx.actor.customer_id() != Some(assigned_cid)
        {
            return Err(invalid_card_or_pin_err());
        }
    }
    Ok(rec)
}

pub async fn verify_and_quote(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: VerifyGiftCardInput,
    now_ms: i64,
) -> Result<GiftCardSummaryQuoteDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "store_gift_card", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "gift_card", "read"))?;
    let rec = authenticate_stored_card(store, ctx, cfg, &input.code, input.pin.as_ref(), now_ms).await?;
    if let Some(expected_curr) = input.currency_code
        && rec.dto.currency_code != expected_curr
    {
        return Err(val_err(
            "GIFT_CARD_CURRENCY_MISMATCH",
            format!(
                "Gift card currency {} does not match cart currency {}",
                rec.dto.currency_code, expected_curr
            ),
        ));
    }
    let design = match rec.dto.design_id.as_ref() {
        Some(did) => GiftCardRepository::find_design_by_id(store, &ctx.shop_id, did).await?,
        None => None,
    };
    Ok(GiftCardSummaryQuoteDto {
        gift_card_id: rec.dto.id,
        last4: rec.dto.last4,
        currency_code: rec.dto.currency_code,
        available_amount_minor: rec.dto.available_amount_minor,
        voucher_kind: rec.dto.voucher_kind,
        spv_hsn_sac: rec.dto.spv_hsn_sac,
        expires_at_ms: rec.dto.expires_at_ms,
        design,
    })
}

pub(crate) async fn sweep_expired_holds_for_card_internal(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    card_id: Option<&GiftCardId>,
    now_ms: i64,
) -> Result<i64, EngineError> {
    let exp_holds =
        GiftCardRepository::list_expired_active_holds(store, &ctx.shop_id, card_id, now_ms, 50)
            .await?;
    let mut released_count = 0_i64;
    let actor = actor_label_for_audit(&ctx.actor);

    for hold in exp_holds {
        let Some(card) =
            GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &hold.gift_card_id).await?
        else {
            continue;
        };
        let dec = hold.held_amount_minor.min(card.held_amount_minor).max(0);
        let next_held = card.held_amount_minor.saturating_sub(dec);
        let stmts = vec![
            SqlStmt::new(
                "UPDATE gift_cards SET held_amount_minor = MAX(0, held_amount_minor - ?), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![dec.into(), now_ms.into(), (&ctx.shop_id).into(), (&card.id).into(), card.version.into()],
            ),
            GiftCardRepository::build_occ_abort_guard(),
            SqlStmt::new(
                "UPDATE gift_card_holds SET status = 'EXPIRED', released_amount_minor = held_amount_minor, version = version + 1, updated_at_ms = ?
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
                -dec,
                card.remaining_amount_minor,
                next_held,
                None,
                None,
                Some(&hold.cart_id),
                None,
                &actor,
                Some("Expired cart hold auto-released"),
                &Map::new(),
                Some(&format!("exp_sweep:{}", hold.id)),
                now_ms,
            ),
        ];
        match GiftCardRepository::commit_gc_occ(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("gift_card.hold_expired", json!({ "hold_id": hold.id })),
            now_ms,
            "Concurrent modification during expired hold sweep",
        )
        .await
        {
            Ok(_) => released_count += 1,
            Err(EngineError::Conflict { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(released_count)
}

pub async fn sweep_expired_holds(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<i64, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    sweep_expired_holds_for_card_internal(store, sink, ctx, None, now_ms).await
}
