//! GiftCard single/multi-card Issuance & shared `build_card_insert_stmt` (`storeos-gift-card`).

use crate::crypto_codes::{
    compute_code_hmac, compute_email_hmac, extract_last4, generate_crockford_code, hash_pin_phc,
    normalize_code_for_hash, normalize_email_for_hmac, normalize_prefix, seal_contact,
    seal_scheduled_code, validate_crypto_config,
};
use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::errors::{not_found_err, val_err};
use crate::inputs::{GiftCardCryptoConfig, IssueGiftCardInput};
use crate::models::{
    GiftCardDeliveryStatus, GiftCardDesignDto, GiftCardStatus, GiftCardTxKind,
    IssuedGiftCardRevealDto,
};
use crate::repository::GiftCardRepository;
use crate::validators::validate_spv_gst_fields;
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CustomerId, EngineError, GiftCardBatchId, GiftCardId, OrderId, Paise, RequestContext,
    SecretString,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_write, validate_clean_metadata, OutboxMutation,
};

pub(crate) const DAY_MS: i64 = 86_400_000;
pub(crate) const CHUNK_CARDS_PER_BATCH: usize = 25;

pub async fn issue_gift_cards(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    input: IssueGiftCardInput,
    now_ms: i64,
) -> Result<Vec<IssuedGiftCardRevealDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "create")?;
    validate_crypto_config(cfg)?;
    if !(1..=100).contains(&input.quantity) {
        return Err(val_err("INVALID_GIFT_CARD_QTY", "Issue quantity must be 1..=100"));
    }
    if input.custom_code.is_some() && input.quantity != 1 {
        return Err(val_err(
            "CUSTOM_CODE_REQUIRES_QTY_1",
            "custom_code can only be provided when quantity == 1",
        ));
    }
    if input.initial_amount_minor <= 0 {
        return Err(val_err(
            "INVALID_GIFT_CARD_AMOUNT",
            "initial_amount_minor must be > 0",
        ));
    }
    Paise(input.initial_amount_minor).validate_d1_safe()?;
    let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_GC_META")?;
    let meta_json = serde_json::to_string(&input.metadata)
        .map_err(|e| EngineError::Permanent(format!("Failed to encode card metadata: {e}")))?;

    let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    if policy.require_pin_for_storefront_redeem && input.pin.is_none() {
        return Err(val_err(
            "PIN_REQUIRED_BY_POLICY",
            "Shop policy requires a PIN when issuing gift cards",
        ));
    }

    let design: Option<GiftCardDesignDto> = match input.design_id.as_ref() {
        Some(did) => {
            let d = GiftCardRepository::find_design_by_id(store, &ctx.shop_id, did)
                .await?
                .ok_or_else(|| not_found_err("gift_card_design", did.to_string()))?;
            if !d.is_active {
                return Err(val_err("DESIGN_INACTIVE", "Gift card design is inactive"));
            }
            if input.personal_message.is_some() && !d.allow_custom_message {
                return Err(val_err(
                    "CUSTOM_MESSAGE_DISABLED",
                    "Selected card design disallows personal messages",
                ));
            }
            if input.deliver_at_ms.is_some() && !d.allow_scheduled_delivery {
                return Err(val_err(
                    "SCHEDULED_DELIVERY_DISABLED",
                    "Selected card design disallows scheduled delivery",
                ));
            }
            Some(d)
        }
        None => None,
    };

    let (clean_hsn, spv_gst, spv_cess) = validate_spv_gst_fields(
        &policy,
        input.voucher_kind,
        input.spv_hsn_sac.as_deref(),
        input.spv_gst_rate_ppm,
        input.spv_cess_ppm,
    )?;

    let eff_prefix = match input.code_prefix_override.as_deref() {
        Some(p) => normalize_prefix(p)?,
        None => policy.default_code_prefix.clone(),
    };
    let eff_expires = input.expires_at_ms.or_else(|| {
        policy
            .default_expiry_days
            .map(|days| now_ms.saturating_add(days.saturating_mul(DAY_MS)))
    });
    let email_hmac = match input.assigned_email.as_ref() {
        Some(em) => Some(compute_email_hmac(cfg, &ctx.shop_id, &normalize_email_for_hmac(em)?)?),
        None => None,
    };
    let clean_recipient_name = input
        .recipient_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect::<String>());
    let clean_msg = input
        .personal_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>())
        .or_else(|| design.as_ref().and_then(|d| d.default_message.clone()));

    let status = if input.pending_payment_activation {
        GiftCardStatus::PendingPayment
    } else {
        GiftCardStatus::Active
    };
    let is_scheduled = input.deliver_at_ms.is_some_and(|t| t > now_ms);
    let delivery_status = if is_scheduled {
        GiftCardDeliveryStatus::PendingSchedule
    } else {
        GiftCardDeliveryStatus::Immediate
    };
    let actor = actor_label_for_audit(&ctx.actor);

    let mut prepared = Vec::with_capacity(usize::try_from(input.quantity).unwrap_or(1));
    for _ in 0..input.quantity {
        let card_id = GiftCardId::new();
        let (plain_display, canonical) = match input.custom_code.as_ref() {
            Some(c) => {
                let raw = c.expose_secret().trim().to_string();
                let canon = normalize_code_for_hash(&raw)?;
                (raw, canon)
            }
            None => generate_crockford_code(
                &eff_prefix,
                policy.default_code_segments,
                policy.default_segment_len,
            )?,
        };
        let code_hmac = compute_code_hmac(cfg, &ctx.shop_id, &canonical)?;
        let last4 = extract_last4(&canonical);
        let pin_phc = match input.pin.as_ref() {
            Some(p) => Some(hash_pin_phc(cfg.kdf_profile, &ctx.shop_id, &card_id, p)?),
            None => None,
        };
        let contact_sealed = match input.recipient_contact.as_ref() {
            Some(c) => Some(seal_contact(cfg, &ctx.shop_id, &card_id, c)?),
            None => None,
        };
        let sched_sealed = if is_scheduled {
            Some(seal_scheduled_code(
                cfg,
                &ctx.shop_id,
                &card_id,
                &SecretString::new(plain_display.clone()),
            )?)
        } else {
            None
        };
        prepared.push((
            card_id,
            plain_display,
            code_hmac,
            last4,
            pin_phc,
            contact_sealed,
            sched_sealed,
        ));
    }

    let mut stmts = Vec::new();
    let mut events = Vec::new();
    let mut revealed_ids = Vec::with_capacity(prepared.len());

    for (card_id, plain_display, code_hmac, last4, pin_phc, contact_sealed, sched_sealed) in prepared {
        stmts.push(build_card_insert_stmt(
            ctx,
            &card_id,
            None,
            input.design_id.as_ref(),
            &code_hmac,
            &eff_prefix,
            &last4,
            pin_phc.as_deref(),
            pin_phc.is_some(),
            input.currency_code,
            input.initial_amount_minor,
            input.voucher_kind,
            clean_hsn.as_deref(),
            spv_gst,
            spv_cess,
            status,
            delivery_status,
            input.deliver_at_ms,
            sched_sealed.as_deref(),
            input.assigned_customer_id.as_ref(),
            email_hmac.as_deref(),
            clean_recipient_name.as_deref(),
            contact_sealed.as_deref(),
            clean_msg.as_deref(),
            input.purchased_order_id.as_ref(),
            input.purchased_order_item_id.as_ref(),
            input.purchased_cart_id.as_ref(),
            eff_expires,
            &meta_json,
            now_ms,
        ));
        stmts.push(GiftCardRepository::build_tx_insert_stmt(
            &ctx.shop_id,
            &card_id,
            None,
            GiftCardTxKind::Issued,
            input.initial_amount_minor,
            0,
            input.initial_amount_minor,
            0,
            input.purchased_order_id.as_ref(),
            None,
            input.purchased_cart_id.as_ref(),
            None,
            &actor,
            Some("Gift card issued"),
            &Map::new(),
            None,
            now_ms,
        ));
        events.push(DomainEvent::GiftCardIssued {
            shop_id: ctx.shop_id.clone(),
            gift_card_id: card_id.clone(),
            initial_minor: Paise(input.initial_amount_minor),
            currency: input.currency_code,
        });
        let pin_secret = input.pin.clone();
        revealed_ids.push((card_id, SecretString::new(plain_display), pin_secret));
    }

    for (idx, chunk) in stmts.chunks(CHUNK_CARDS_PER_BATCH * 2).enumerate() {
        let mut mutation = OutboxMutation::named(
            "gift_card.issued",
            json!({ "shop_id": ctx.shop_id, "count": chunk.len() / 2 }),
        );
        if let Some(ev) = events.get(idx * CHUNK_CARDS_PER_BATCH).cloned() {
            mutation = mutation.with_event(ev);
        }
        commit_with_outbox(store, sink, ctx, chunk.to_vec(), mutation, now_ms).await?;
    }

    let mut out = Vec::with_capacity(revealed_ids.len());
    for (cid, plain_code, plain_pin) in revealed_ids {
        let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, &cid)
            .await?
            .ok_or_else(|| not_found_err("gift_card", cid.to_string()))?;
        out.push(IssuedGiftCardRevealDto { card, plain_code, plain_pin });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_card_insert_stmt(
    ctx: &RequestContext,
    card_id: &GiftCardId,
    batch_id: Option<&GiftCardBatchId>,
    design_id: Option<&storeos_kernel::types::GiftCardDesignId>,
    code_hmac: &str,
    code_prefix: &str,
    last4: &str,
    pin_hash_phc: Option<&str>,
    is_pin_required: bool,
    currency: storeos_kernel::types::CurrencyCode,
    initial_amount_minor: i64,
    voucher_kind: crate::models::GiftCardVoucherKind,
    spv_hsn_sac: Option<&str>,
    spv_gst_rate_ppm: i64,
    spv_cess_ppm: i64,
    status: GiftCardStatus,
    delivery_status: GiftCardDeliveryStatus,
    deliver_at_ms: Option<i64>,
    sched_sealed: Option<&str>,
    assigned_customer_id: Option<&CustomerId>,
    assigned_email_hmac: Option<&str>,
    recipient_name: Option<&str>,
    recipient_contact_sealed: Option<&str>,
    personal_message: Option<&str>,
    purchased_order_id: Option<&OrderId>,
    purchased_order_item_id: Option<&storeos_kernel::types::OrderItemId>,
    purchased_cart_id: Option<&storeos_kernel::types::CartId>,
    expires_at_ms: Option<i64>,
    meta_json: &str,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO gift_cards (
            id, shop_id, batch_id, design_id, code_hmac, code_prefix, last4, pin_hash_phc,
            is_pin_required, currency_code, initial_amount_minor, topped_up_amount_minor,
            remaining_amount_minor, held_amount_minor, voucher_kind, spv_hsn_sac, spv_gst_rate_ppm,
            spv_cess_ppm, status, delivery_status, deliver_at_ms, delivered_at_ms, scheduled_code_sealed,
            assigned_customer_id, assigned_email_hmac, recipient_name, recipient_contact_sealed,
            personal_message, purchased_order_id, purchased_order_item_id, purchased_cart_id,
            expires_at_ms, failed_pin_attempts, locked_until_ms, disable_reason, metadata_json,
            version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 0, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, NULL, NULL, ?, 1, ?, ?, NULL)",
        vec![
            card_id.into(),
            (&ctx.shop_id).into(),
            opt_str_sql(batch_id.map(|v| v.as_str())),
            opt_str_sql(design_id.map(|v| v.as_str())),
            code_hmac.to_string().into(),
            code_prefix.to_string().into(),
            last4.to_string().into(),
            opt_str_sql(pin_hash_phc),
            is_pin_required.into(),
            currency.as_str().into(),
            initial_amount_minor.into(),
            initial_amount_minor.into(),
            voucher_kind.to_string().into(),
            opt_str_sql(spv_hsn_sac),
            spv_gst_rate_ppm.into(),
            spv_cess_ppm.into(),
            status.to_string().into(),
            delivery_status.to_string().into(),
            opt_i64_sql(deliver_at_ms),
            opt_str_sql(sched_sealed),
            opt_str_sql(assigned_customer_id.map(|v| v.as_str())),
            opt_str_sql(assigned_email_hmac),
            opt_str_sql(recipient_name),
            opt_str_sql(recipient_contact_sealed),
            opt_str_sql(personal_message),
            opt_str_sql(purchased_order_id.map(|v| v.as_str())),
            opt_str_sql(purchased_order_item_id.map(|v| v.as_str())),
            opt_str_sql(purchased_cart_id.map(|v| v.as_str())),
            opt_i64_sql(expires_at_ms),
            meta_json.to_string().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
}
