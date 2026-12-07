//! GiftCard Policy & Visual Craft Design Template CRUD (`storeos-gift-card`).

use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::errors::not_found_err;
use crate::inputs::{UpdateGiftCardPolicyInput, UpsertGiftCardDesignInput};
use crate::models::{GiftCardDesignDto, GiftCardPolicyDto};
use crate::repository::GiftCardRepository;
use crate::validators::{merge_policy_updates, validate_clean_meta_and_text, validate_hex_color};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, GiftCardDesignId, RequestContext};
use storeos_mod_common::validators::sanitize_safe_image_url;
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub async fn get_policy(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<GiftCardPolicyDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gift_card", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "store_gift_card", "read"))?;
    GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await
}

pub async fn update_policy(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdateGiftCardPolicyInput,
    now_ms: i64,
) -> Result<GiftCardPolicyDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")?;
    let current = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
    let next = merge_policy_updates(current, input, now_ms)?;

    let stmt = SqlStmt::new(
        "INSERT INTO gift_card_policies (
            shop_id, allow_mpv_zero_gst, allow_spv, allow_cod_for_digital_gift_card,
            require_pin_for_storefront_redeem, max_failed_pin_attempts, base_lockout_ms,
            hold_ttl_ms, default_expiry_days, reactivate_expired_on_refund,
            refund_expiry_grace_days, allow_stacking, max_cards_per_checkout,
            allow_store_credit_claim, allow_guest_bearer_redeem, default_code_prefix,
            default_code_segments, default_segment_len, version, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)
         ON CONFLICT(shop_id) DO UPDATE SET
            allow_mpv_zero_gst = excluded.allow_mpv_zero_gst,
            allow_spv = excluded.allow_spv,
            allow_cod_for_digital_gift_card = excluded.allow_cod_for_digital_gift_card,
            require_pin_for_storefront_redeem = excluded.require_pin_for_storefront_redeem,
            max_failed_pin_attempts = excluded.max_failed_pin_attempts,
            base_lockout_ms = excluded.base_lockout_ms,
            hold_ttl_ms = excluded.hold_ttl_ms,
            default_expiry_days = excluded.default_expiry_days,
            reactivate_expired_on_refund = excluded.reactivate_expired_on_refund,
            refund_expiry_grace_days = excluded.refund_expiry_grace_days,
            allow_stacking = excluded.allow_stacking,
            max_cards_per_checkout = excluded.max_cards_per_checkout,
            allow_store_credit_claim = excluded.allow_store_credit_claim,
            allow_guest_bearer_redeem = excluded.allow_guest_bearer_redeem,
            default_code_prefix = excluded.default_code_prefix,
            default_code_segments = excluded.default_code_segments,
            default_segment_len = excluded.default_segment_len,
            version = gift_card_policies.version + 1,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&ctx.shop_id).into(),
            next.allow_mpv_zero_gst.into(),
            next.allow_spv.into(),
            next.allow_cod_for_digital_gift_card.into(),
            next.require_pin_for_storefront_redeem.into(),
            next.max_failed_pin_attempts.into(),
            next.base_lockout_ms.into(),
            next.hold_ttl_ms.into(),
            opt_i64_sql(next.default_expiry_days),
            next.reactivate_expired_on_refund.into(),
            next.refund_expiry_grace_days.into(),
            next.allow_stacking.into(),
            next.max_cards_per_checkout.into(),
            next.allow_store_credit_claim.into(),
            next.allow_guest_bearer_redeem.into(),
            next.default_code_prefix.clone().into(),
            next.default_code_segments.into(),
            next.default_segment_len.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "gift_card.policy_updated",
            json!({ "shop_id": ctx.shop_id }),
        ),
        now_ms,
    )
    .await?;
    GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await
}

pub async fn upsert_design(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertGiftCardDesignInput,
    now_ms: i64,
) -> Result<GiftCardDesignDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card_design", "create")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "gift_card", "update"))?;

    let (clean_name, meta_json) =
        validate_clean_meta_and_text(&input.metadata, "SECRET_IN_DESIGN_META", &input.name, "design name", 80)?;
    let _ = validate_clean_meta_and_text(&input.custom_fonts, "SECRET_IN_DESIGN_FONTS", "fonts", "fonts", 16)?;
    let fonts_json = serde_json::to_string(&input.custom_fonts)
        .map_err(|e| EngineError::Permanent(format!("Failed to encode custom fonts: {e}")))?;

    let bg = validate_hex_color(&input.background_color, "background_color")?;
    let fg = validate_hex_color(&input.text_color, "text_color")?;
    let ac = validate_hex_color(&input.accent_color, "accent_color")?;
    let bg_img = input
        .background_image_url
        .as_deref()
        .map(|u| sanitize_safe_image_url(u, "INVALID_DESIGN_BG_URL"))
        .transpose()?;
    let logo_img = input
        .logo_url
        .as_deref()
        .map(|u| sanitize_safe_image_url(u, "INVALID_DESIGN_LOGO_URL"))
        .transpose()?;
    let def_msg = input
        .default_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(280).collect::<String>());

    let (id, is_update, expected_ver) = match input.id {
        Some(existing_id) => {
            let prev = GiftCardRepository::find_design_by_id(store, &ctx.shop_id, &existing_id)
                .await?
                .ok_or_else(|| not_found_err("gift_card_design", existing_id.to_string()))?;
            (existing_id, true, input.expected_version.unwrap_or(prev.version))
        }
        None => (GiftCardDesignId::new(), false, 1),
    };

    let stmt = if is_update {
        SqlStmt::new(
            "UPDATE gift_card_designs SET
                name = ?, theme_preset = ?, background_color = ?, text_color = ?, accent_color = ?,
                background_image_url = ?, logo_url = ?, default_message = ?, custom_fonts_json = ?,
                allow_custom_message = ?, allow_scheduled_delivery = ?, is_active = ?, metadata_json = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                clean_name.into(),
                input.theme_preset.to_string().into(),
                bg.into(),
                fg.into(),
                ac.into(),
                opt_str_sql(bg_img.as_deref()),
                opt_str_sql(logo_img.as_deref()),
                opt_str_sql(def_msg.as_deref()),
                fonts_json.into(),
                input.allow_custom_message.into(),
                input.allow_scheduled_delivery.into(),
                input.is_active.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&id).into(),
                expected_ver.into(),
            ],
        )
    } else {
        SqlStmt::new(
            "INSERT INTO gift_card_designs (
                id, shop_id, name, theme_preset, background_color, text_color, accent_color,
                background_image_url, logo_url, default_message, custom_fonts_json,
                allow_custom_message, allow_scheduled_delivery, is_active, metadata_json,
                version, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                clean_name.into(),
                input.theme_preset.to_string().into(),
                bg.into(),
                fg.into(),
                ac.into(),
                opt_str_sql(bg_img.as_deref()),
                opt_str_sql(logo_img.as_deref()),
                opt_str_sql(def_msg.as_deref()),
                fonts_json.into(),
                input.allow_custom_message.into(),
                input.allow_scheduled_delivery.into(),
                input.is_active.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )
    };

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("gift_card_design.upserted", json!({ "id": id })),
        now_ms,
    )
    .await?;
    if is_update && res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(crate::errors::conflict_err("Gift card design version conflict"));
    }
    GiftCardRepository::find_design_by_id(store, &ctx.shop_id, &id)
        .await?
        .ok_or_else(|| not_found_err("gift_card_design", id.to_string()))
}

pub async fn list_designs(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    active_only: bool,
) -> Result<Vec<GiftCardDesignDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gift_card_design", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "store_gift_card", "read"))?;
    GiftCardRepository::list_designs(store, &ctx.shop_id, active_only).await
}
