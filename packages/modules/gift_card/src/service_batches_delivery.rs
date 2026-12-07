//! Bulk Batch Minting (`<=500` cards in D1 chunks), Pending-Payment Activation &
//! Scheduled Delivery Dispatch (sealing + instant wipe) (`storeos-gift-card`).

use crate::crypto_codes::{
    compute_code_hmac, extract_last4, generate_crockford_code, hash_pin_phc, unseal_contact,
    unseal_scheduled_code, validate_crypto_config,
};
use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::errors::{not_found_err, val_err};
use crate::inputs::{CreateGiftCardBatchInput, GiftCardCryptoConfig};
use crate::models::{
    GiftCardDeliveryStatus, GiftCardDto, GiftCardStatus, GiftCardTxKind, IssuedGiftCardRevealDto,
};
use crate::models_ops::{DueScheduledDeliveryItem, GiftCardBatchMintOutcomeDto};
use crate::repository::GiftCardRepository;
use crate::service_issuance::{build_card_insert_stmt, CHUNK_CARDS_PER_BATCH, DAY_MS};
use crate::validators::{validate_clean_meta_and_text, validate_spv_gst_fields, MAX_BATCH_QTY};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::generate_6digit_otp;
use storeos_kernel::types::{
    EngineError, GiftCardBatchId, GiftCardId, OrderId, Paise, RequestContext, SecretString,
};
use storeos_mod_common::{actor_label_for_audit, commit_with_outbox, guard_write, OutboxMutation};

pub async fn create_batch(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: CreateGiftCardBatchInput,
    now_ms: i64,
) -> Result<GiftCardBatchMintOutcomeDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card_batch", "create")?;
    validate_crypto_config(cfg)?;
    if !(1..=MAX_BATCH_QTY).contains(&input.quantity) {
        return Err(val_err(
            "INVALID_BATCH_QTY",
            format!("Batch quantity must be 1..={MAX_BATCH_QTY}"),
        ));
    }
    if input.amount_per_card_minor <= 0 {
        return Err(val_err(
            "INVALID_BATCH_AMOUNT",
            "amount_per_card_minor must be > 0",
        ));
    }
    Paise(input.amount_per_card_minor).validate_d1_safe()?;
    let (clean_code, meta_json) =
        validate_clean_meta_and_text(&input.metadata, "SECRET_IN_BATCH_META", &input.batch_code, "batch_code", 64)?;
    let (clean_title, _) =
        validate_clean_meta_and_text(&input.metadata, "SECRET_IN_BATCH_META", &input.title, "title", 120)?;

    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    if policy.require_pin_for_storefront_redeem
        && !input.generate_random_pin_per_card
        && input.pin_for_all.is_none()
    {
        return Err(val_err(
            "PIN_REQUIRED_BY_POLICY",
            "Shop policy requires a PIN when generating a batch of gift cards",
        ));
    }
    let (clean_hsn, spv_gst, spv_cess) = validate_spv_gst_fields(
        &policy,
        input.voucher_kind,
        input.spv_hsn_sac.as_deref(),
        input.spv_gst_rate_ppm,
        input.spv_cess_ppm,
    )?;

    let batch_id = GiftCardBatchId::new();
    let actor = actor_label_for_audit(&ctx.actor);
    let card_status = if input.initial_inactive {
        GiftCardStatus::Inactive
    } else {
        GiftCardStatus::Active
    };
    let eff_exp = input.expires_at_ms.or_else(|| {
        policy
            .default_expiry_days
            .map(|d| now_ms.saturating_add(d.saturating_mul(DAY_MS)))
    });

    let batch_ins = SqlStmt::new(
        "INSERT INTO gift_card_batches (
            id, shop_id, batch_code, title, currency_code, voucher_kind, spv_hsn_sac,
            spv_gst_rate_ppm, spv_cess_ppm, amount_per_card_minor, requested_qty, issued_qty,
            design_id, expires_at_ms, status, created_by, metadata_json, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, 'MINTING', ?, ?, 1, ?, ?)",
        vec![
            (&batch_id).into(),
            (&ctx.shop_id).into(),
            clean_code.into(),
            clean_title.into(),
            input.currency_code.as_str().into(),
            input.voucher_kind.to_string().into(),
            opt_str_sql(clean_hsn.as_deref()),
            spv_gst.into(),
            spv_cess.into(),
            input.amount_per_card_minor.into(),
            input.quantity.into(),
            opt_str_sql(input.design_id.as_ref().map(|v| v.as_str())),
            opt_i64_sql(eff_exp),
            actor.clone().into(),
            meta_json.clone().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![batch_ins],
        OutboxMutation::named("gift_card_batch.started", json!({ "batch_id": batch_id })),
        now_ms,
    )
    .await?;

    let mut stmts = Vec::new();
    let mut revealed_ids = Vec::with_capacity(usize::try_from(input.quantity).unwrap_or(1));
    for _ in 0..input.quantity {
        let cid = GiftCardId::new();
        let (plain_display, canon) = generate_crockford_code(
            &policy.default_code_prefix,
            policy.default_code_segments,
            policy.default_segment_len,
        )?;
        let code_hmac = compute_code_hmac(cfg, &ctx.shop_id, &canon)?;
        let last4 = extract_last4(&canon);
        let rnd_pin = if input.generate_random_pin_per_card {
            Some(generate_6digit_otp()?)
        } else {
            input.pin_for_all.clone()
        };
        let pin_phc = match rnd_pin.as_ref() {
            Some(p) => Some(hash_pin_phc(cfg.kdf_profile, &ctx.shop_id, &cid, p)?),
            None => None,
        };
        stmts.push(build_card_insert_stmt(
            ctx,
            &cid,
            Some(&batch_id),
            input.design_id.as_ref(),
            &code_hmac,
            &policy.default_code_prefix,
            &last4,
            pin_phc.as_deref(),
            pin_phc.is_some(),
            input.currency_code,
            input.amount_per_card_minor,
            input.voucher_kind,
            clean_hsn.as_deref(),
            spv_gst,
            spv_cess,
            card_status,
            GiftCardDeliveryStatus::Immediate,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            eff_exp,
            &meta_json,
            now_ms,
        ));
        stmts.push(GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &cid,
            None,
            GiftCardTxKind::Issued,
            input.amount_per_card_minor,
            0,
            input.amount_per_card_minor,
            0,
            None,
            None,
            None,
            None,
            &actor,
            Some("Batch card issued"),
            &Map::new(),
            None,
            now_ms,
        ));
        revealed_ids.push((cid, SecretString::new(plain_display), rnd_pin));
    }

    for chunk in stmts.chunks(CHUNK_CARDS_PER_BATCH * 2) {
        let issued_in_chunk = i64::try_from(chunk.len() / 2).unwrap_or(0);
        let mut batch_stmts = chunk.to_vec();
        batch_stmts.push(SqlStmt::new(
            "UPDATE gift_card_batches SET issued_qty = issued_qty + ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ?",
            vec![issued_in_chunk.into(), now_ms.into(), (&ctx.shop_id).into(), (&batch_id).into()],
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            batch_stmts,
            OutboxMutation::named("gift_card_batch.chunk_issued", json!({ "batch_id": batch_id })),
            now_ms,
        )
        .await?;
    }

    store
        .exec_batch_atomic(vec![SqlStmt::new(
            "UPDATE gift_card_batches SET status = 'COMPLETED', updated_at_ms = ? WHERE shop_id = ? AND id = ?",
            vec![now_ms.into(), (&ctx.shop_id).into(), (&batch_id).into()],
        )])
        .await?;

    let batch = GiftCardRepository::find_batch_by_id(store, &ctx.shop_id, &batch_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_batch", batch_id.to_string()))?;
    let mut cards = Vec::with_capacity(revealed_ids.len());
    for (cid, plain_code, plain_pin) in revealed_ids {
        let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &cid)
            .await?
            .ok_or_else(|| not_found_err("gift_card", cid.to_string()))?;
        cards.push(IssuedGiftCardRevealDto { card, plain_code, plain_pin });
    }
    Ok(GiftCardBatchMintOutcomeDto { batch, cards })
}

pub async fn activate_purchased_gift_cards_for_order(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    order_id: &OrderId,
    now_ms: i64,
) -> Result<Vec<GiftCardDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let cards = GiftCardRepository::list_cards_by_order(store, &ctx.shop_id, order_id).await?;
    let actor = actor_label_for_audit(&ctx.actor);
    let mut stmts = Vec::new();
    for c in &cards {
        if matches!(c.status, GiftCardStatus::PendingPayment | GiftCardStatus::Inactive) {
            stmts.push(SqlStmt::new(
                "UPDATE gift_cards SET status = 'ACTIVE', version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND status IN ('PENDING_PAYMENT', 'INACTIVE')",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&c.id).into(), c.version.into()],
            ));
            stmts.push(GiftCardRepository::build_occ_abort_guard());
            stmts.push(GiftCardRepository::build_tx_insert_stmt(
                &ctx.shop_id,
                &c.id,
                None,
                GiftCardTxKind::Activated,
                0,
                0,
                c.remaining_amount_minor,
                c.held_amount_minor,
                Some(order_id),
                None,
                None,
                None,
                &actor,
                Some("Activated after prepaid order capture"),
                &Map::new(),
                None,
                now_ms,
            ));
        }
    }
    for chunk in stmts.chunks(CHUNK_CARDS_PER_BATCH * 3) {
        GiftCardRepository::commit_gc_occ(
            store,
            sink,
            ctx,
            chunk.to_vec(),
            OutboxMutation::named("gift_card.order_activated", json!({ "order_id": order_id, "count": chunk.len() / 3 })),
            now_ms,
            "Concurrent gift card conflict activating order cards",
        )
        .await?;
    }
    GiftCardRepository::list_cards_by_order(store, &ctx.shop_id, order_id).await
}

pub async fn dispatch_due_scheduled_deliveries(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    now_ms: i64,
    limit: i64,
) -> Result<Vec<DueScheduledDeliveryItem>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    validate_crypto_config(cfg)?;
    let due = GiftCardRepository::list_due_scheduled_stored(
        store,
        &ctx.shop_id,
        now_ms,
        limit.clamp(1, 50),
    )
    .await?;
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let mut candidates = Vec::with_capacity(due.len());
    let mut stmts = Vec::with_capacity(due.len());
    for rec in due {
        let Some(ref sealed_code) = rec.scheduled_code_sealed else {
            continue;
        };
        let revealed_code = unseal_scheduled_code(cfg, &ctx.shop_id, &rec.dto.id, sealed_code)?;
        let unsealed_contact = rec
            .recipient_contact_sealed
            .as_deref()
            .map(|c| unseal_contact(cfg, &ctx.shop_id, &rec.dto.id, c))
            .transpose()?;
        stmts.push(SqlStmt::new(
            "UPDATE gift_cards SET
                delivery_status = 'DELIVERED', delivered_at_ms = ?, scheduled_code_sealed = NULL,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND delivery_status = 'PENDING_SCHEDULE'",
            vec![
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&rec.dto.id).into(),
                rec.dto.version.into(),
            ],
        ));
        let mut updated_card = rec.dto;
        updated_card.delivery_status = GiftCardDeliveryStatus::Delivered;
        updated_card.delivered_at_ms = Some(now_ms);
        updated_card.version += 1;
        updated_card.updated_at_ms = now_ms;
        candidates.push(DueScheduledDeliveryItem {
            card: updated_card,
            revealed_code,
            unsealed_contact,
        });
    }
    if stmts.is_empty() {
        return Ok(Vec::new());
    }
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "gift_card.scheduled_deliveries_dispatched",
            json!({ "shop_id": ctx.shop_id, "attempted": candidates.len() }),
        ),
        now_ms,
    )
    .await?;
    let won = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            if res.get(idx).is_some_and(|r| r.rows_affected == 1) {
                Some(item)
            } else {
                None
            }
        })
        .collect();
    Ok(won)
}
