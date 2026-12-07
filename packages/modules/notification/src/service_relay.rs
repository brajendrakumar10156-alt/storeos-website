//! Marketplace Buyer-Seller Anonymized Relay (independent of gated CRM Inbox!) (`service_relay.rs`).

use crate::decoders_ops::decode_relay_row;
use crate::models::OrchestratorChannel;
use crate::models_ops::{CreateNotificationItemInput, MessageRelayDto, NotificationJobDto};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    Actor, CustomerId, EngineError, MessageRelayId, RequestContext, SecretString, ShopId, UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, row_str, validate_email_basic,
    OutboxMutation,
};

fn relay_aad(shop_id: &ShopId, relay_id: &MessageRelayId, role: &str) -> String {
    format!("relay:{}:{}:{role}", shop_id.as_str(), relay_id.as_str())
}

#[allow(clippy::too_many_arguments)]
pub async fn create_or_get_relay_channel(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    order_id: &str,
    seller_id: &str,
    customer_id: CustomerId,
    buyer_email: &str,
    seller_email: &str,
    ttl_ms: i64,
    now_ms: i64,
) -> Result<MessageRelayDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }
    let clean_ord = require_non_empty(order_id, "INVALID_ORDER_ID", "order_id", 80)?;
    let clean_seller = require_non_empty(seller_id, "INVALID_SELLER_ID", "seller_id", 80)?;
    if let Some(existing) = store_db
        .query_one_opt(
            "SELECT * FROM marketplace_message_relays WHERE shop_id = ? AND order_id = ? AND seller_id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), clean_ord.as_str().into(), clean_seller.as_str().into()],
        )
        .await?
    {
        return decode_relay_row(&existing);
    }

    let b_email = validate_email_basic(buyer_email, "INVALID_BUYER_EMAIL")?;
    let s_email = validate_email_basic(seller_email, "INVALID_SELLER_EMAIL")?;
    let id = MessageRelayId::new();
    let tok_seed = format!("{}:{}:{}", ctx.shop_id.as_str(), clean_ord, clean_seller);
    let short_hex: String = sha256_hex(tok_seed.as_bytes()).chars().take(12).collect();
    let tok_hash = sha256_hex(format!("{}:{}", id.as_str(), short_hex).as_bytes());
    let buyer_alias = format!("buyer+{short_hex}@relay.storeos.in");
    let seller_alias = format!("seller+{short_hex}@relay.storeos.in");
    let buyer_sealed = seal_secret_v2(
        master_seal_key,
        &relay_aad(&ctx.shop_id, &id, "buyer"),
        &SecretString::new(&b_email),
    )?;
    let seller_sealed = seal_secret_v2(
        master_seal_key,
        &relay_aad(&ctx.shop_id, &id, "seller"),
        &SecretString::new(&s_email),
    )?;
    let closes_at = now_ms.saturating_add(ttl_ms.clamp(3_600_000, 90 * 86_400_000));

    let stmt = SqlStmt::new(
        "INSERT INTO marketplace_message_relays (
            id, shop_id, order_id, seller_id, customer_id, relay_token_sha256,
            buyer_alias_email, seller_alias_email, buyer_email_sealed, seller_email_sealed,
            closes_at_ms, is_closed, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            clean_ord.as_str().into(),
            clean_seller.as_str().into(),
            (&customer_id).into(),
            tok_hash.as_str().into(),
            buyer_alias.as_str().into(),
            seller_alias.as_str().into(),
            buyer_sealed.as_str().into(),
            seller_sealed.as_str().into(),
            closes_at.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named(
        "notification.relay.created",
        json!({ "shop_id": ctx.shop_id.as_str(), "relay_id": id.as_str(), "order_id": clean_ord }),
    );
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt(
            "SELECT * FROM marketplace_message_relays WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "marketplace_message_relays".into(),
            id: id.as_str().to_string(),
        })?;
    decode_relay_row(&row)
}

pub async fn relay_anonymized_message(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    relay_id: &MessageRelayId,
    sender_role: &str,
    subject: &str,
    body_text: &str,
    now_ms: i64,
) -> Result<Option<NotificationJobDto>, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    let row = rt
        .store_db
        .query_one_opt(
            "SELECT * FROM marketplace_message_relays WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), relay_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "marketplace_message_relays".into(),
            id: relay_id.as_str().to_string(),
        })?;
    let dto = decode_relay_row(&row)?;
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } => {}
        Actor::PublishableStorefront { customer_id: Some(cid), .. } if cid == &dto.customer_id => {}
        _ => guard_write(ctx, &ctx.shop_id, "notification", "write")?,
    }

    if dto.is_closed || now_ms > dto.closes_at_ms {
        if !dto.is_closed {
            let _ = rt
                .store_db
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE marketplace_message_relays SET is_closed = 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), relay_id.into()],
                )])
                .await?;
        }
        return Ok(None);
    }

    let role_up = sender_role.trim().to_ascii_uppercase();
    let (target_sealed_col, aad_role, from_alias) = if role_up == "BUYER" {
        ("seller_email_sealed", "seller", dto.buyer_alias_email.clone())
    } else if role_up == "SELLER" {
        ("buyer_email_sealed", "buyer", dto.seller_alias_email.clone())
    } else {
        return Err(EngineError::Validation {
            code: "INVALID_RELAY_SENDER_ROLE",
            message: "Relay sender_role must be BUYER or SELLER".into(),
        });
    };
    let enc_email = row_str(&row, target_sealed_col)?;
    let target_email = unseal_secret_v2(
        rt.master_seal_key,
        &relay_aad(&ctx.shop_id, relay_id, aad_role),
        &enc_email,
    )?
    .expose_secret()
    .to_string();

    let clean_sub = require_non_empty(subject, "INVALID_RELAY_SUBJECT", "subject", 160)?;
    let clean_body = require_non_empty(body_text, "INVALID_RELAY_BODY", "body_text", 4000)?;
    let msg_id = UlidId::new();
    let wrapped_text = format!("[Order #{} via {from_alias}]\n\n{clean_body}", dto.order_id);
    let batch = create_notifications(
        rt,
        ctx,
        &[CreateNotificationItemInput {
            idempotency_key: format!("relay:{}:{}", relay_id.as_str(), msg_id.as_str()),
            to_recipient: target_email,
            channel: OrchestratorChannel::Email,
            template_key: "support_reply".into(),
            locale_code: Some("en-IN".into()),
            timezone: None,
            data: Map::from_iter([
                ("subject".into(), json!(format!("[Order #{}] {clean_sub}", dto.order_id))),
                ("text".into(), json!(wrapped_text)),
                ("html".into(), json!(format!("<p><strong>Reply via {from_alias}</strong></p><p>{clean_body}</p>"))),
                ("thread_id".into(), json!(dto.order_id)),
                ("reply_alias".into(), json!(from_alias)),
            ]),
            ephemeral_secrets: BTreeMap::new(),
            ephemeral_secrets_flag: false,
            trigger_type: Some("marketplace.relay_message".into()),
            resource_type: Some("order".into()),
            resource_id: Some(dto.order_id),
            receiver_id: Some(dto.seller_id),
            order_group_id: None,
            seller_id: None,
            topic_key: "marketplace_relay".into(),
            is_marketing: false,
            is_otp: false,
            dpdp_marketing_consented: true,
            preferred_provider: None,
            bridge_id: None,
            rule_id: None,
            original_notification_id: None,
            delay_until_ms: None,
            client_ip_hash: None,
            bot_challenge_verified: false,
            from_email_override: None,
            from_name_override: None,
        }],
        now_ms,
    )
    .await?;
    Ok(batch.items.into_iter().next())
}
