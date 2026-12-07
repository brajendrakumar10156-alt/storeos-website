//! Customer `HttpOnly` trusted-device caching with fingerprint & `CF-IPCountry` swap revocation.

use crate::models::{
    AuthSubjectKind, IssuedTrustedDeviceResult, OtpTargetKind, TrustedDeviceVerifyOutcome,
};
use crate::otp_service::normalize_otp_target;
use crate::repository::{opt_text, AuthRepository};
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::security::hmac::{constant_time_eq, sha256_hex};
use storeos_kernel::types::{
    AuthIdentityId, EngineError, RequestContext, SecretString, ShopId, TrustedDeviceId,
};
use storeos_mod_common::{
    commit_with_outbox, require_non_empty, row_i64, row_opt_i64, row_opt_str, row_str,
    row_typed_id, OutboxMutation,
};

const DEFAULT_TRUSTED_DEVICE_TTL_MS: i64 = 90 * 86_400 * 1_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueTrustedDeviceInput {
    pub auth_identity_id: AuthIdentityId,
    pub subject_id: String,
    pub subject_kind: AuthSubjectKind,
    pub target_kind: OtpTargetKind,
    pub target_value: String,
    pub device_fp_hash: String,
    pub country_code: Option<String>,
    pub ttl_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyTrustedDeviceInput {
    pub subject_kind: AuthSubjectKind,
    pub target_kind: OtpTargetKind,
    pub target_value: String,
    pub raw_cookie_token: SecretString,
    pub device_fp_hash: String,
    pub country_code: Option<String>,
}

pub struct TrustedDeviceService;

impl TrustedDeviceService {
    pub async fn issue_trusted_device(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: IssueTrustedDeviceInput,
        now_ms: i64,
    ) -> Result<IssuedTrustedDeviceResult, EngineError> {
        if req.subject_kind != AuthSubjectKind::Customer {
            return Err(EngineError::Validation {
                code: "TRUSTED_DEVICE_CUSTOMER_ONLY",
                message: "Trusted device caching is only permitted for customer accounts".to_string(),
            });
        }
        let target_sha256 = otp_target_digest(req.target_kind, &req.target_value)?;
        let fp = require_non_empty(
            &req.device_fp_hash,
            "INVALID_DEVICE_FINGERPRINT",
            "Device fingerprint hash",
            128,
        )?;
        let subject_id = require_non_empty(&req.subject_id, "INVALID_SUBJECT_ID", "Subject ID", 64)?;
        let country_code = normalize_country(req.country_code.as_deref());
        let ttl_ms = req
            .ttl_ms
            .unwrap_or(DEFAULT_TRUSTED_DEVICE_TTL_MS)
            .clamp(300_000, DEFAULT_TRUSTED_DEVICE_TTL_MS);
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        let raw_cookie_token = random_hex(32)?;
        let token_sha256 = trusted_device_token_sha256(&ctx.shop_id, &raw_cookie_token);
        let device_id = TrustedDeviceId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE trusted_devices SET revoked_at_ms = ?
                     WHERE shop_id = ? AND subject_id = ? AND device_fp_hash = ? AND revoked_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        subject_id.clone().into(),
                        fp.clone().into(),
                    ],
                ),
                SqlStmt::new(
                    "INSERT INTO trusted_devices
                     (id, shop_id, auth_identity_id, subject_id, subject_kind, target_kind, target_sha256,
                      token_sha256, device_fp_hash, country_code, expires_at_ms, revoked_at_ms, last_used_at_ms, created_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)",
                    vec![
                        (&device_id).into(),
                        (&ctx.shop_id).into(),
                        (&req.auth_identity_id).into(),
                        subject_id.clone().into(),
                        req.subject_kind.as_str().into(),
                        req.target_kind.as_str().into(),
                        target_sha256.into(),
                        token_sha256.into(),
                        fp.into(),
                        opt_text(country_code.as_deref()),
                        expires_at_ms.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                ),
            ],
            OutboxMutation::named(
                "auth.trusted_device.issued",
                serde_json::json!({ "device_id": device_id, "subject_id": subject_id }),
            ),
            now_ms,
        )
        .await?;

        Ok(IssuedTrustedDeviceResult {
            device_id,
            raw_cookie_token: SecretString::new(raw_cookie_token),
            expires_at_ms,
        })
    }

    pub async fn verify_trusted_device(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: VerifyTrustedDeviceInput,
        now_ms: i64,
    ) -> Result<TrustedDeviceVerifyOutcome, EngineError> {
        let expected_target_sha = otp_target_digest(req.target_kind, &req.target_value)?;
        if req.subject_kind != AuthSubjectKind::Customer {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "customer_only",
            });
        }
        let raw_cookie = req.raw_cookie_token.expose_secret().trim();
        if raw_cookie.is_empty() || raw_cookie.len() > 256 {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "no_trusted_device_cookie",
            });
        }
        let token_sha = trusted_device_token_sha256(&ctx.shop_id, raw_cookie);
        let Some(row) = store
            .query_one_opt(
                "SELECT id, auth_identity_id, subject_kind, target_sha256, device_fp_hash, country_code, expires_at_ms, revoked_at_ms
                 FROM trusted_devices WHERE shop_id = ? AND token_sha256 = ?",
                vec![(&ctx.shop_id).into(), token_sha.into()],
            )
            .await?
        else {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "trusted_device_not_found",
            });
        };

        if row_opt_i64(&row, "revoked_at_ms").is_some() {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "trusted_device_revoked",
            });
        }
        if now_ms >= row_i64(&row, "expires_at_ms")? {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "trusted_device_expired",
            });
        }
        let device_id: TrustedDeviceId = row_typed_id(&row, "id")?;
        if AuthSubjectKind::parse(&row_str(&row, "subject_kind")?)? != AuthSubjectKind::Customer {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "customer_only",
            });
        }
        let stored_target_sha = row_str(&row, "target_sha256")?;
        if !constant_time_eq(stored_target_sha.as_bytes(), expected_target_sha.as_bytes()) {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "target_mismatch",
            });
        }
        let stored_fp = row_str(&row, "device_fp_hash")?;
        if !constant_time_eq(stored_fp.as_bytes(), req.device_fp_hash.as_bytes()) {
            revoke_device_by_id(store, sink, ctx, &device_id, "device_changed", now_ms).await?;
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "device_changed",
            });
        }
        let stored_country = normalize_country(row_opt_str(&row, "country_code").as_deref());
        let req_country = normalize_country(req.country_code.as_deref());
        if stored_country.is_some() && req_country != stored_country {
            revoke_device_by_id(store, sink, ctx, &device_id, "country_changed", now_ms).await?;
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "country_changed",
            });
        }

        let auth_identity_id: AuthIdentityId = row_typed_id(&row, "auth_identity_id")?;
        let Some(auth_identity) =
            AuthRepository::find_auth_identity(store, &auth_identity_id, false).await?
        else {
            return Ok(TrustedDeviceVerifyOutcome::OtpRequired {
                reason: "identity_not_found",
            });
        };

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE trusted_devices SET last_used_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&device_id).into()],
            )],
            OutboxMutation::named(
                "auth.trusted_device.verified",
                serde_json::json!({ "device_id": device_id, "auth_identity_id": auth_identity_id }),
            ),
            now_ms,
        )
        .await?;

        Ok(TrustedDeviceVerifyOutcome::Trusted {
            device_id,
            auth_identity,
        })
    }
}

async fn revoke_device_by_id(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    device_id: &TrustedDeviceId,
    reason: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE trusted_devices SET revoked_at_ms = ? WHERE shop_id = ? AND id = ? AND revoked_at_ms IS NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), device_id.into()],
        )],
        OutboxMutation::named(
            "auth.trusted_device.revoked",
            serde_json::json!({ "device_id": device_id, "reason": reason }),
        ),
        now_ms,
    )
    .await?;
    Ok(())
}

fn otp_target_digest(kind: OtpTargetKind, raw: &str) -> Result<String, EngineError> {
    let norm = normalize_otp_target(kind, raw)?;
    Ok(sha256_hex(format!("{}:{norm}", kind.as_str()).as_bytes()))
}

fn trusted_device_token_sha256(shop_id: &ShopId, raw_token: &str) -> String {
    sha256_hex(format!("{shop_id}:tdev:{}", raw_token.trim()).as_bytes())
}

fn normalize_country(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("XX") && !c.eq_ignore_ascii_case("T1"))
        .map(|c| c.to_ascii_uppercase())
}
