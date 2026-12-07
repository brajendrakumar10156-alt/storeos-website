//! BYO Email/SMS/WhatsApp OTP providers (`seal_secret_v2`) and atomic 6-digit OTP challenges.

use crate::identity_service::{
    AuthIdentityService, CreateAuthIdentityInput, CreateProviderIdentityInput,
};
use crate::models::{
    AuthIdentityDto, AuthSubjectKind, CreatedOtpChallengeResult, OtpChannel, OtpProviderConfigDto,
    OtpTargetKind, TenantScope,
};
use crate::repository::{opt_text, AuthRepository};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{
    compute_otp_digest_hex, generate_6digit_otp, seal_secret_v2, unseal_secret_v2,
    verify_otp_digest_hex,
};
use storeos_kernel::security::sanitize::{validate_e164_phone_basic, validate_public_https_url};
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, OtpChallengeId, RequestContext, SecretString, ShopId,
    UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, require_non_empty, row_bool, row_i64, row_opt_i64,
    row_opt_str, row_str, row_typed_id, validate_email_basic, OutboxMutation,
};

const DEFAULT_OTP_TTL_MS: i64 = 10 * 60 * 1_000;
const MAX_OTP_ATTEMPTS: i64 = 5;
const OTP_RESEND_COOLDOWN_MS: i64 = 60 * 1_000;
const OTP_HOURLY_WINDOW_MS: i64 = 3_600 * 1_000;
const OTP_MAX_PER_HOUR: i64 = 5;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigureOtpProviderInput {
    pub channel: OtpChannel,
    pub is_enabled: bool,
    pub sender_label: String,
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub config: Value,
    pub api_secret: Option<SecretString>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResolvedOtpProviderSecret {
    pub channel: OtpChannel,
    pub sender_label: String,
    pub endpoint_url: Option<String>,
    pub config: Value,
    pub api_secret: Option<SecretString>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateOtpChallengeInput {
    pub target_kind: OtpTargetKind,
    pub target_value: String,
    pub subject_kind: AuthSubjectKind,
    pub purpose: String,
    pub channel: OtpChannel,
    pub ttl_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyOtpChallengeInput {
    pub target_kind: OtpTargetKind,
    pub target_value: String,
    pub subject_kind: AuthSubjectKind,
    pub purpose: String,
    pub otp_code: SecretString,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedOtpResult {
    pub challenge_id: OtpChallengeId,
    pub auth_identity: AuthIdentityDto,
}

pub struct OtpService;

impl OtpService {
    pub async fn configure_otp_provider(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: ConfigureOtpProviderInput,
        sealing_key: &SecretString,
        now_ms: i64,
    ) -> Result<OtpProviderConfigDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "auth_provider", "write")?;
        let sender_label =
            require_non_empty(&req.sender_label, "INVALID_OTP_SENDER", "OTP sender label", 64)?;
        let endpoint_url = req
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(validate_public_https_url)
            .transpose()?;
        reject_pci_or_bank_json(&req.config)?;
        let config_json =
            serde_json::to_string(&req.config).map_err(|e| EngineError::Permanent(e.to_string()))?;

        let aad = format!("shop:{}:otp:{}", ctx.shop_id, req.channel.as_str());
        let sealed_secret = match req.api_secret.as_ref().filter(|s| !s.expose_secret().trim().is_empty()) {
            Some(sec) => Some(seal_secret_v2(sealing_key, &aad, sec)?),
            None => None,
        };
        let id = UlidId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO otp_provider_configs
                 (id, shop_id, channel, is_enabled, sender_label, endpoint_url, config_json, api_secret_sealed, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(shop_id, channel) DO UPDATE SET
                   is_enabled = excluded.is_enabled,
                   sender_label = excluded.sender_label,
                   endpoint_url = excluded.endpoint_url,
                   config_json = excluded.config_json,
                   api_secret_sealed = COALESCE(excluded.api_secret_sealed, otp_provider_configs.api_secret_sealed),
                   updated_at_ms = excluded.updated_at_ms",
                vec![
                    id.as_str().into(),
                    (&ctx.shop_id).into(),
                    req.channel.as_str().into(),
                    req.is_enabled.into(),
                    sender_label.clone().into(),
                    opt_text(endpoint_url.as_deref()),
                    config_json.into(),
                    opt_text(sealed_secret.as_deref()),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "auth.otp_provider.updated",
                serde_json::json!({ "channel": req.channel.as_str() }),
            ),
            now_ms,
        )
        .await?;

        let has_secret = sealed_secret.is_some()
            || store
                .query_one_opt(
                    "SELECT (api_secret_sealed IS NOT NULL AND api_secret_sealed != '') AS has_secret
                     FROM otp_provider_configs WHERE shop_id = ? AND channel = ?",
                    vec![(&ctx.shop_id).into(), req.channel.as_str().into()],
                )
                .await?
                .and_then(|r| row_bool(&r, "has_secret").ok())
                .unwrap_or(false);

        Ok(OtpProviderConfigDto {
            id,
            shop_id: ctx.shop_id.clone(),
            channel: req.channel,
            is_enabled: req.is_enabled,
            sender_label,
            endpoint_url,
            config: req.config,
            has_secret,
            updated_at_ms: now_ms,
        })
    }

    /// Strict v2-only unsealer for enabled OTP channel credentials (zero legacy fallback).
    pub async fn resolve_otp_provider_secret_internal(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        channel: OtpChannel,
        sealing_key: &SecretString,
    ) -> Result<Option<ResolvedOtpProviderSecret>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT sender_label, endpoint_url, config_json, api_secret_sealed
                 FROM otp_provider_configs WHERE shop_id = ? AND channel = ? AND is_enabled = 1",
                vec![shop_id.into(), channel.as_str().into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let aad = format!("shop:{shop_id}:otp:{}", channel.as_str());
        let api_secret = match row_opt_str(&row, "api_secret_sealed").filter(|s| !s.trim().is_empty()) {
            Some(sealed) => Some(unseal_secret_v2(sealing_key, &aad, &sealed)?),
            None => None,
        };
        let config_str = row_str(&row, "config_json")?;
        let config: Value = serde_json::from_str(&config_str).map_err(|e| {
            EngineError::Permanent(format!("Corrupt otp_provider_configs.config_json: {e}"))
        })?;
        Ok(Some(ResolvedOtpProviderSecret {
            channel,
            sender_label: row_str(&row, "sender_label")?,
            endpoint_url: row_opt_str(&row, "endpoint_url"),
            config,
            api_secret,
        }))
    }

    pub async fn list_otp_providers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<OtpProviderConfigDto>, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "auth_provider", "read")?;
        let res = store
            .query_all(
                "SELECT id, channel, is_enabled, sender_label, endpoint_url, config_json,
                        (api_secret_sealed IS NOT NULL AND api_secret_sealed != '') AS has_secret, updated_at_ms
                 FROM otp_provider_configs WHERE shop_id = ? ORDER BY channel ASC",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            let cfg_str = row_str(row, "config_json")?;
            let config: Value = serde_json::from_str(&cfg_str).map_err(|e| {
                EngineError::Permanent(format!("Corrupt otp_provider_configs.config_json: {e}"))
            })?;
            out.push(OtpProviderConfigDto {
                id: UlidId::parse(&row_str(row, "id")?)?,
                shop_id: ctx.shop_id.clone(),
                channel: OtpChannel::parse(&row_str(row, "channel")?)?,
                is_enabled: row_bool(row, "is_enabled")?,
                sender_label: row_str(row, "sender_label")?,
                endpoint_url: row_opt_str(row, "endpoint_url"),
                config,
                has_secret: row_bool(row, "has_secret")?,
                updated_at_ms: row_i64(row, "updated_at_ms")?,
            });
        }
        Ok(out)
    }

    pub async fn create_otp_challenge(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateOtpChallengeInput,
        pepper: &SecretString,
        now_ms: i64,
    ) -> Result<CreatedOtpChallengeResult, EngineError> {
        let normalized_target = normalize_otp_target(req.target_kind, &req.target_value)?;
        let purpose = require_non_empty(&req.purpose, "INVALID_OTP_PURPOSE", "OTP purpose", 48)?;

        if let Some(recent_row) = store
            .query_one_opt(
                "SELECT created_at_ms FROM otp_challenges
                 WHERE shop_id = ? AND target_kind = ? AND target_value = ? AND subject_kind = ? AND purpose = ?
                 ORDER BY created_at_ms DESC LIMIT 1",
                vec![
                    (&ctx.shop_id).into(),
                    req.target_kind.as_str().into(),
                    normalized_target.clone().into(),
                    req.subject_kind.as_str().into(),
                    purpose.clone().into(),
                ],
            )
            .await?
        {
            let prev_created = row_i64(&recent_row, "created_at_ms")?;
            let elapsed = now_ms.saturating_sub(prev_created);
            if elapsed < OTP_RESEND_COOLDOWN_MS {
                let remaining_ms = OTP_RESEND_COOLDOWN_MS.saturating_sub(elapsed);
                let retry_after_secs = u64::try_from((remaining_ms + 999) / 1_000).unwrap_or(60).max(1);
                return Err(EngineError::RateLimited { retry_after_secs });
            }
        }
        let hour_cutoff = now_ms.saturating_sub(OTP_HOURLY_WINDOW_MS);
        let hour_row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM otp_challenges
                 WHERE shop_id = ? AND target_kind = ? AND target_value = ? AND created_at_ms >= ?",
                vec![
                    (&ctx.shop_id).into(),
                    req.target_kind.as_str().into(),
                    normalized_target.clone().into(),
                    hour_cutoff.into(),
                ],
            )
            .await?;
        if hour_row
            .as_ref()
            .map(|r| row_i64(r, "cnt"))
            .transpose()?
            .unwrap_or(0)
            >= OTP_MAX_PER_HOUR
        {
            return Err(EngineError::RateLimited {
                retry_after_secs: 3_600,
            });
        }

        let otp_code = generate_6digit_otp()?;
        let digest_hex = compute_otp_digest_hex(&ctx.shop_id, &normalized_target, &otp_code, pepper)?;
        let ttl = req.ttl_ms.unwrap_or(DEFAULT_OTP_TTL_MS).clamp(60_000, 1_800_000);
        let expires_at_ms = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        let challenge_id = OtpChallengeId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE otp_challenges SET consumed_at_ms = ?
                     WHERE shop_id = ? AND target_kind = ? AND target_value = ? AND subject_kind = ? AND purpose = ? AND consumed_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        req.target_kind.as_str().into(),
                        normalized_target.clone().into(),
                        req.subject_kind.as_str().into(),
                        purpose.clone().into(),
                    ],
                ),
                SqlStmt::new(
                    "INSERT INTO otp_challenges
                     (id, shop_id, target_kind, target_value, subject_kind, purpose, channel, otp_sha256,
                      attempts, max_attempts, expires_at_ms, consumed_at_ms, created_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, NULL, ?)",
                    vec![
                        (&challenge_id).into(),
                        (&ctx.shop_id).into(),
                        req.target_kind.as_str().into(),
                        normalized_target.clone().into(),
                        req.subject_kind.as_str().into(),
                        purpose.into(),
                        req.channel.as_str().into(),
                        digest_hex.into(),
                        MAX_OTP_ATTEMPTS.into(),
                        expires_at_ms.into(),
                        now_ms.into(),
                    ],
                ),
            ],
            OutboxMutation::named(
                "auth.otp.requested",
                serde_json::json!({ "challenge_id": challenge_id, "channel": req.channel.as_str() }),
            ),
            now_ms,
        )
        .await?;

        Ok(CreatedOtpChallengeResult {
            challenge_id,
            target_kind: req.target_kind,
            target_value: normalized_target,
            channel: req.channel,
            expires_at_ms,
            otp_code,
        })
    }

    /// Atomically consumes a 6-digit OTP; auto-provisions verified customer identity when needed.
    pub async fn verify_otp_challenge(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: VerifyOtpChallengeInput,
        pepper: &SecretString,
        now_ms: i64,
    ) -> Result<VerifiedOtpResult, EngineError> {
        let normalized_target = normalize_otp_target(req.target_kind, &req.target_value)?;
        let purpose = require_non_empty(&req.purpose, "INVALID_OTP_PURPOSE", "OTP purpose", 48)?;
        let row = store
            .query_one_opt(
                "SELECT id, otp_sha256, attempts, max_attempts, expires_at_ms, consumed_at_ms
                 FROM otp_challenges
                 WHERE shop_id = ? AND target_kind = ? AND target_value = ? AND subject_kind = ? AND purpose = ?
                 ORDER BY created_at_ms DESC LIMIT 1",
                vec![
                    (&ctx.shop_id).into(),
                    req.target_kind.as_str().into(),
                    normalized_target.clone().into(),
                    req.subject_kind.as_str().into(),
                    purpose.into(),
                ],
            )
            .await?
            .ok_or_else(|| EngineError::Unauthorized("No active OTP challenge found".to_string()))?;

        let challenge_id: OtpChallengeId = row_typed_id(&row, "id")?;
        if row_opt_i64(&row, "consumed_at_ms").is_some() {
            return Err(EngineError::Unauthorized("OTP already used".to_string()));
        }
        if row_i64(&row, "expires_at_ms")? <= now_ms {
            return Err(EngineError::Unauthorized("OTP challenge expired".to_string()));
        }
        if row_i64(&row, "attempts")? >= row_i64(&row, "max_attempts")? {
            return Err(EngineError::RateLimited {
                retry_after_secs: 300,
            });
        }

        let claim = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE otp_challenges SET attempts = attempts + 1
                 WHERE shop_id = ? AND id = ? AND consumed_at_ms IS NULL AND attempts < max_attempts AND expires_at_ms > ?
                 RETURNING attempts",
                vec![(&ctx.shop_id).into(), (&challenge_id).into(), now_ms.into()],
            )])
            .await?;
        if claim.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::RateLimited {
                retry_after_secs: 300,
            });
        }

        let stored_hex = row_str(&row, "otp_sha256")?;
        verify_otp_digest_hex(&ctx.shop_id, &normalized_target, &req.otp_code, pepper, &stored_hex)?;

        let consume = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE otp_challenges SET consumed_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND consumed_at_ms IS NULL RETURNING id",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&challenge_id).into()],
            )])
            .await?;
        if consume.first().is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty()) {
            return Err(EngineError::Unauthorized("OTP already consumed".to_string()));
        }

        let scope = match req.subject_kind {
            AuthSubjectKind::Customer => TenantScope::Shop(ctx.shop_id.clone()),
            _ => TenantScope::Global,
        };
        let verified_col = match req.target_kind {
            OtpTargetKind::Email => "is_email_verified",
            OtpTargetKind::Phone => "is_phone_verified",
        };
        if let Some(pi) =
            AuthRepository::find_provider_identity(store, &scope, "otp", &normalized_target, false)
                .await?
        {
            let sql = format!(
                "UPDATE provider_identities SET {verified_col} = 1, last_login_at_ms = ?, updated_at_ms = ? WHERE id = ?"
            );
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(sql, vec![now_ms.into(), now_ms.into(), (&pi.id).into()])],
                OutboxMutation::named(
                    "auth.otp.verified",
                    serde_json::json!({ "auth_identity_id": pi.auth_identity_id }),
                ),
                now_ms,
            )
            .await?;
            let auth_identity =
                AuthIdentityService::retrieve_auth_identity(store, &pi.auth_identity_id).await?;
            return Ok(VerifiedOtpResult {
                challenge_id,
                auth_identity,
            });
        }

        if req.subject_kind != AuthSubjectKind::Customer {
            return Err(EngineError::NotFound {
                entity: "provider_identity".to_string(),
                id: normalized_target,
            });
        }

        let mut user_meta = Map::new();
        match req.target_kind {
            OtpTargetKind::Email => {
                user_meta.insert("email".to_string(), Value::String(normalized_target.clone()));
            }
            OtpTargetKind::Phone => {
                user_meta.insert("phone".to_string(), Value::String(normalized_target.clone()));
            }
        }
        let auth_identity = AuthIdentityService::create_auth_identity(
            store,
            sink,
            ctx,
            CreateAuthIdentityInput {
                app_metadata: Map::new(),
                provider_identities: vec![CreateProviderIdentityInput {
                    tenant_scope: Some(scope),
                    provider: "otp".to_string(),
                    entity_id: normalized_target,
                    user_metadata: user_meta,
                    provider_metadata: Map::new(),
                    is_email_verified: req.target_kind == OtpTargetKind::Email,
                    is_phone_verified: req.target_kind == OtpTargetKind::Phone,
                }],
            },
            now_ms,
        )
        .await?;
        Ok(VerifiedOtpResult {
            challenge_id,
            auth_identity,
        })
    }
}

pub(crate) fn normalize_otp_target(kind: OtpTargetKind, raw: &str) -> Result<String, EngineError> {
    match kind {
        OtpTargetKind::Email => validate_email_basic(raw, "INVALID_OTP_EMAIL"),
        OtpTargetKind::Phone => validate_e164_phone_basic(raw),
    }
}
