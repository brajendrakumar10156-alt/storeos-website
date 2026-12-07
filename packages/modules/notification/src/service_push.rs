//! Feature-Flagged Pure-Rust RFC 8291 (`aes128gcm`) + RFC 8292 (VAPID ES256) Web Push (`service_push.rs`).

use crate::decoders_ops::decode_push_sub_row;
use crate::inputs::RegisterPushSubscriptionInput;
use crate::models_ops::PushSubscriptionDto;
use crate::service_dispatch::NotificationRuntimeContext;
use serde::{Deserialize, Serialize};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{
    Actor, EngineError, PushSubscriptionId, RequestContext, SecretString,
};
use storeos_mod_common::{commit_with_outbox, guard_write, require_non_empty, OutboxMutation};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PushDeliveryOutcome {
    pub subscription_id: PushSubscriptionId,
    pub delivered: bool,
    pub http_status: u16,
    pub deactivated: bool,
}

pub async fn register_push_subscription(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_seal_key: &SecretString,
    input: RegisterPushSubscriptionInput,
    now_ms: i64,
) -> Result<PushSubscriptionDto, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    let sub_type = input.subscriber_type.trim().to_ascii_uppercase();
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } => {}
        Actor::PublishableStorefront { customer_id: Some(cid), .. }
            if sub_type == "BUYER" && input.subscriber_id.trim() == cid.as_str() => {}
        _ => guard_write(ctx, &ctx.shop_id, "notification", "write")?,
    }
    let clean_sub_id = require_non_empty(&input.subscriber_id, "INVALID_SUBSCRIBER_ID", "subscriber_id", 100)?;
    let safe_ep = validate_public_https_url(&input.endpoint_url)?;
    let clean_p256 = require_non_empty(&input.p256dh_key, "INVALID_P256DH", "p256dh_key", 200)?;
    if input.auth_secret.expose_secret().trim().is_empty() {
        return Err(EngineError::Validation {
            code: "INVALID_PUSH_AUTH",
            message: "Web push auth_secret cannot be empty".into(),
        });
    }

    let ep_hash = sha256_hex(safe_ep.as_bytes());
    let id = PushSubscriptionId::new();
    let existing = store_db
        .query_one_opt(
            "SELECT id FROM push_subscriptions WHERE shop_id = ? AND subscriber_type = ? AND subscriber_id = ? AND endpoint_sha256 = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), sub_type.as_str().into(), clean_sub_id.as_str().into(), ep_hash.as_str().into()],
        )
        .await?;
    let target_id = match existing {
        Some(ref r) => storeos_mod_common::row_typed_id::<storeos_kernel::types::ids::PushSubscriptionTag>(r, "id")?,
        None => id,
    };
    let aad = format!("push:{}:{}", ctx.shop_id.as_str(), target_id.as_str());
    let sealed_auth = seal_secret_v2(master_seal_key, &aad, &input.auth_secret)?;

    let stmt = SqlStmt::new(
        "INSERT INTO push_subscriptions (
            id, shop_id, subscriber_type, subscriber_id, endpoint_url, endpoint_sha256,
            p256dh_key, auth_secret_sealed, user_agent, is_active, last_success_at_ms,
            failure_count, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, NULL, 0, ?, ?)
         ON CONFLICT(shop_id, subscriber_type, subscriber_id, endpoint_sha256) DO UPDATE SET
            p256dh_key = excluded.p256dh_key,
            auth_secret_sealed = excluded.auth_secret_sealed,
            user_agent = COALESCE(excluded.user_agent, push_subscriptions.user_agent),
            is_active = 1,
            failure_count = 0,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&target_id).into(),
            (&ctx.shop_id).into(),
            sub_type.as_str().into(),
            clean_sub_id.as_str().into(),
            safe_ep.as_str().into(),
            ep_hash.as_str().into(),
            clean_p256.as_str().into(),
            sealed_auth.as_str().into(),
            input.user_agent.as_deref().map(|s| s.chars().take(180).collect::<String>()).map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    let ev = OutboxMutation::named("notification.push_sub.registered", json!({ "id": target_id.as_str() }));
    commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;

    let row = store_db
        .query_one_opt("SELECT * FROM push_subscriptions WHERE shop_id = ? AND id = ? LIMIT 1", vec![(&ctx.shop_id).into(), (&target_id).into()])
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "push_subscriptions".into(),
            id: target_id.as_str().to_string(),
        })?;
    decode_push_sub_row(&row)
}

#[cfg(feature = "web-push")]
fn encrypt_and_sign_web_push(
    endpoint_url: &str,
    ua_p256dh_b64: &str,
    auth_secret_b64: &str,
    vapid_subject: &str,
    vapid_priv_b64: &str,
    payload_bytes: &[u8],
    now_ms: i64,
) -> Result<(String, String, String), EngineError> {
    use aes_gcm::{aead::Aead, Aes128Gcm, KeyInit, Nonce};
    use base64::{engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD}, Engine as _};
    use hkdf::Hkdf;
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    use sha2::{Digest, Sha256};

    let ua_pub_bytes = URL_SAFE_NO_PAD
        .decode(ua_p256dh_b64.trim().as_bytes())
        .or_else(|_| STANDARD.decode(ua_p256dh_b64.trim().as_bytes()))
        .map_err(|_| EngineError::Validation {
            code: "INVALID_P256DH",
            message: "Malformed p256dh base64 key".into(),
        })?;
    let ua_pub = p256::PublicKey::from_sec1_bytes(&ua_pub_bytes).map_err(|_| EngineError::Validation {
        code: "INVALID_P256DH",
        message: "Malformed P-256 public key bytes".into(),
    })?;
    let auth_bytes = URL_SAFE_NO_PAD
        .decode(auth_secret_b64.trim().as_bytes())
        .or_else(|_| STANDARD.decode(auth_secret_b64.trim().as_bytes()))
        .unwrap_or_else(|_| auth_secret_b64.as_bytes().to_vec());

    let parsed_ep = url::Url::parse(endpoint_url).map_err(|_| EngineError::Validation {
        code: "INVALID_HTTPS_URL",
        message: "Invalid push endpoint URL".into(),
    })?;
    let origin = format!("{}://{}", parsed_ep.scheme(), parsed_ep.host_str().unwrap_or(""));
    let vapid_raw = URL_SAFE_NO_PAD
        .decode(vapid_priv_b64.trim().as_bytes())
        .map_err(|_| EngineError::Unauthorized("Invalid VAPID private key base64".into()))?;
    let vapid_key = SigningKey::from_slice(&vapid_raw)
        .map_err(|_| EngineError::Unauthorized("Invalid P-256 VAPID scalar".into()))?;
    let vapid_pub_b64 = URL_SAFE_NO_PAD.encode(vapid_key.verifying_key().to_encoded_point(false).as_bytes());

    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let exp_secs = (now_ms / 1000).saturating_add(43_200);
    let claims_json = json!({ "aud": origin, "exp": exp_secs, "sub": vapid_subject }).to_string();
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");
    let sig: Signature = vapid_key.sign(signing_input.as_bytes());
    let jwt = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()));

    let nonce_seed = format!("{}:{}:{}", storeos_kernel::types::UlidId::new().as_str(), endpoint_url, now_ms);
    let salt_full: [u8; 32] = Sha256::digest(nonce_seed.as_bytes()).into();
    let mut salt = [0_u8; 16];
    let salt_head = salt_full
        .get(..16)
        .ok_or_else(|| EngineError::Permanent("Invalid salt digest length".into()))?;
    salt.copy_from_slice(salt_head);
    let as_scalar_bytes: [u8; 32] = Sha256::digest(format!("eph:{nonce_seed}").as_bytes()).into();
    let as_secret = p256::SecretKey::from_slice(&as_scalar_bytes)
        .map_err(|_| EngineError::Permanent("Failed ephemeral P-256 scalar generation".into()))?;
    let as_pub_bytes = as_secret.public_key().to_encoded_point(false).as_bytes().to_vec();
    let ecdh = p256::ecdh::diffie_hellman(as_secret.to_nonzero_scalar(), ua_pub.as_affine());

    let mut key_info = Vec::with_capacity(14 + ua_pub_bytes.len() + as_pub_bytes.len());
    key_info.extend_from_slice(b"WebPush: info\x00");
    key_info.extend_from_slice(&ua_pub_bytes);
    key_info.extend_from_slice(&as_pub_bytes);
    let hk_auth = Hkdf::<Sha256>::new(Some(&auth_bytes), ecdh.raw_secret_bytes().as_slice());
    let mut ikm = [0_u8; 32];
    hk_auth
        .expand(&key_info, &mut ikm)
        .map_err(|_| EngineError::Permanent("HKDF expand ikm failed".into()))?;

    let hk_cek = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let mut cek = [0_u8; 16];
    let mut gcm_nonce = [0_u8; 12];
    hk_cek
        .expand(b"Content-Encoding: aes128gcm\x00", &mut cek)
        .map_err(|_| EngineError::Permanent("HKDF expand cek failed".into()))?;
    hk_cek
        .expand(b"Content-Encoding: nonce\x00", &mut gcm_nonce)
        .map_err(|_| EngineError::Permanent("HKDF expand nonce failed".into()))?;

    let mut pt = Vec::with_capacity(payload_bytes.len() + 1);
    pt.extend_from_slice(payload_bytes);
    pt.push(0x02);
    let cipher = Aes128Gcm::new_from_slice(&cek)
        .map_err(|_| EngineError::Permanent("AES-128-GCM init failed".into()))?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&gcm_nonce), pt.as_ref())
        .map_err(|_| EngineError::Permanent("AES-128-GCM encrypt failed".into()))?;

    let mut record = Vec::with_capacity(16 + 4 + 1 + as_pub_bytes.len() + ciphertext.len());
    record.extend_from_slice(&salt);
    record.extend_from_slice(&4096_u32.to_be_bytes());
    record.push(u8::try_from(as_pub_bytes.len()).unwrap_or(65));
    record.extend_from_slice(&as_pub_bytes);
    record.extend_from_slice(&ciphertext);

    Ok((jwt, vapid_pub_b64, URL_SAFE_NO_PAD.encode(record)))
}

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_web_push_for_subscriber(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    subscriber_type: &str,
    subscriber_id: &str,
    vapid_subject: &str,
    vapid_private_key: &SecretString,
    title: &str,
    body: &str,
    now_ms: i64,
) -> Result<Vec<PushDeliveryOutcome>, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }
    #[cfg(not(feature = "web-push"))]
    {
        let _ = (rt, subscriber_type, subscriber_id, vapid_subject, vapid_private_key, title, body, now_ms);
        Err(EngineError::Validation {
            code: "WEBPUSH_FEATURE_DISABLED",
            message: "Enable Cargo feature 'web-push' for RFC 8291/8292 Web Push encryption".into(),
        })
    }
    #[cfg(feature = "web-push")]
    {
        let rows = rt
            .store_db
            .query_all(
                "SELECT * FROM push_subscriptions
                 WHERE shop_id = ? AND subscriber_type = ? AND subscriber_id = ? AND is_active = 1 LIMIT 20",
                vec![(&ctx.shop_id).into(), subscriber_type.trim().to_ascii_uppercase().into(), subscriber_id.trim().into()],
            )
            .await?;
        let payload_bytes = json!({ "title": title, "body": body }).to_string().into_bytes();
        let mut outcomes = Vec::with_capacity(rows.rows.len());

        for r in &rows.rows {
            let sub = decode_push_sub_row(r)?;
            let auth_enc = storeos_mod_common::row_str(r, "auth_secret_sealed")?;
            let aad = format!("push:{}:{}", ctx.shop_id.as_str(), sub.id.as_str());
            let auth_plain = storeos_kernel::security::auth_tokens::unseal_secret_v2(rt.master_seal_key, &aad, &auth_enc)?;
            let (jwt, vapid_pub, record_b64) = encrypt_and_sign_web_push(
                &sub.endpoint_url,
                &sub.p256dh_key,
                auth_plain.expose_secret(),
                vapid_subject,
                vapid_private_key.expose_secret(),
                &payload_bytes,
                now_ms,
            )?;
            let req = storeos_mailbox::PreparedHttpDispatch {
                provider: storeos_mailbox::NotificationProviderKind::CustomEmailBridge,
                method: "POST".into(),
                url: sub.endpoint_url.clone(),
                headers: vec![
                    ("Authorization".into(), format!("vapid t={jwt}, k={vapid_pub}")),
                    ("Content-Encoding".into(), "aes128gcm".into()),
                    ("Content-Type".into(), "application/octet-stream".into()),
                    ("TTL".into(), "86400".into()),
                ],
                body_json: json!({ "payload_aes128gcm_b64": record_b64 }),
            };
            let (status, _) = rt.transport.execute_json(req).await?;
            let ok = (200..300).contains(&status);
            let dead = matches!(status, 404 | 410);
            let stmt = if ok {
                SqlStmt::new(
                    "UPDATE push_subscriptions SET last_success_at_ms = ?, failure_count = 0, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&sub.id).into()],
                )
            } else if dead {
                SqlStmt::new(
                    "UPDATE push_subscriptions SET is_active = 0, failure_count = failure_count + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&sub.id).into()],
                )
            } else {
                SqlStmt::new(
                    "UPDATE push_subscriptions SET failure_count = failure_count + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), (&sub.id).into()],
                )
            };
            let _ = rt.store_db.exec_batch_atomic(vec![stmt]).await?;
            outcomes.push(PushDeliveryOutcome {
                subscription_id: sub.id,
                delivered: ok,
                http_status: status,
                deactivated: dead,
            });
        }
        Ok(outcomes)
    }
}
