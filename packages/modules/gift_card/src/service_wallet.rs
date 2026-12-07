//! Gift Card Wallet Pass Manifest (Apple `.pkpass` & Google Pass) + DPDP PII Scrub (`storeos-gift-card`).

use crate::crypto_codes::build_wallet_pass_manifest;
use crate::errors::not_found_err;
use crate::inputs::GiftCardCryptoConfig;
use crate::models_ops::WalletPassManifestDto;
use crate::repository::GiftCardRepository;
use crate::service_auth_quote::authenticate_stored_card;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CustomerId, EngineError, GiftCardId, RequestContext, SecretString};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation};

pub async fn get_wallet_pass_manifest(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    card_id: &GiftCardId,
    shop_display_name: &str,
) -> Result<WalletPassManifestDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "gift_card", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "store_gift_card", "read"))?;
    let card = GiftCardRepository::find_card_by_id(store, &ctx.shop_id, card_id)
        .await?
        .ok_or_else(|| not_found_err("gift_card", card_id.to_string()))?;
    if is_storefront_actor(&ctx.actor)
        && (ctx.actor.customer_id().is_none()
            || card.assigned_customer_id != ctx.actor.customer_id().cloned())
    {
        return Err(EngineError::Forbidden {
            resource: "store_gift_card".to_string(),
            operation: "wallet_pass_idor_blocked".to_string(),
        });
    }
    let design = match card.design_id.as_ref() {
        Some(did) => GiftCardRepository::find_design_by_id(store, &ctx.shop_id, did).await?,
        None => None,
    };
    Ok(build_wallet_pass_manifest(&card, design.as_ref(), shop_display_name))
}

pub async fn get_wallet_pass_manifest_by_code(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    cfg: &GiftCardCryptoConfig,
    code: &SecretString,
    pin: Option<&SecretString>,
    shop_display_name: &str,
    now_ms: i64,
) -> Result<WalletPassManifestDto, EngineError> {
    guard_read(ctx, &ctx.shop_id, "store_gift_card", "read")
        .or_else(|_| guard_read(ctx, &ctx.shop_id, "gift_card", "read"))?;
    let rec = authenticate_stored_card(store, ctx, cfg, code, pin, now_ms).await?;
    let design = match rec.dto.design_id.as_ref() {
        Some(did) => GiftCardRepository::find_design_by_id(store, &ctx.shop_id, did).await?,
        None => None,
    };
    Ok(build_wallet_pass_manifest(&rec.dto, design.as_ref(), shop_display_name))
}

/// DPDP/GDPR erasure hook: strips purchaser/recipient PII WITHOUT forfeiting paid gift card balances.
pub async fn scrub_customer_pii_for_dpdp(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    customer_id: &CustomerId,
    now_ms: i64,
) -> Result<i64, EngineError> {
    guard_write(ctx, &ctx.shop_id, "gift_card", "update")
        .or_else(|_| guard_write(ctx, &ctx.shop_id, "customer", "delete"))?;
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE gift_cards SET
                assigned_customer_id = NULL, assigned_email_hmac = NULL,
                recipient_name = NULL, recipient_contact_sealed = NULL, personal_message = NULL,
                updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND assigned_customer_id = ?",
            vec![now_ms.into(), (&ctx.shop_id).into(), customer_id.into()],
        )],
        OutboxMutation::named("gift_card.customer_pii_scrubbed", json!({ "customer_id": customer_id })),
        now_ms,
    )
    .await?;
    Ok(i64::try_from(res.first().map_or(0, |r| r.rows_affected)).unwrap_or(0))
}
