//! Concurrency-locked MFA challenge lifecycle, single-use recovery code consumption,
//! and RFC 6238 TOTP cryptographic verification with replay protection.

use crate::mfa_service::MfaService;
use crate::models::{
    AuthIdentityDto, AuthMfaChallengeDto, AuthModulePolicyConfig, MfaFactorStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::auth_tokens::{
    base32_decode, hmac_sha1_raw, unseal_secret_v2, verify_password_stretched,
};
use storeos_kernel::security::hmac::{constant_time_eq, sha256_hex};
use storeos_kernel::types::{
    AuthIdentityId, AuthMfaFactorId, AuthMfaRecoveryCodeId, EngineError, LinearizableKey,
    RequestContext, SecretString, UlidId,
};
use storeos_mod_common::{
    commit_with_outbox, row_i64, row_json_map, row_opt_i64, row_str, row_typed_id, OutboxMutation,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifyMfaChallengeInput {
    pub challenge_id: String,
    pub auth_identity_id: AuthIdentityId,
    pub method: String,
    pub code: SecretString,
}

pub struct MfaChallengeService;

impl MfaChallengeService {
    pub async fn apply_mfa_requirement(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        auth_identity: &AuthIdentityDto,
        auth_provider: Option<&str>,
        now_ms: i64,
    ) -> Result<Option<AuthMfaChallengeDto>, EngineError> {
        if !policy.mfa_enabled {
            return Ok(None);
        }
        let factors = MfaService::list_factors(store, &auth_identity.id).await?;
        let methods: Vec<String> = factors
            .into_iter()
            .filter(|f| f.status == MfaFactorStatus::Enabled)
            .map(|f| f.provider)
            .collect();
        if methods.is_empty() {
            return Ok(None);
        }
        let challenge = Self::create_challenge(
            store,
            ctx,
            policy,
            &auth_identity.id,
            auth_provider,
            methods,
            now_ms,
        )
        .await?;
        Ok(Some(challenge))
    }

    pub async fn create_challenge(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        auth_identity_id: &AuthIdentityId,
        auth_provider: Option<&str>,
        methods: Vec<String>,
        now_ms: i64,
    ) -> Result<AuthMfaChallengeDto, EngineError> {
        let mut available_methods = methods;
        if available_methods.is_empty() {
            available_methods = MfaService::list_factors(store, auth_identity_id)
                .await?
                .into_iter()
                .filter(|f| f.status == MfaFactorStatus::Enabled)
                .map(|f| f.provider)
                .collect();
        }
        if available_methods.is_empty() {
            return Err(EngineError::Validation {
                code: "NO_ACTIVE_MFA_FACTOR",
                message: "No enabled MFA factors found for auth identity".to_string(),
            });
        }
        let has_recovery = store
            .query_one_opt(
                "SELECT id FROM auth_mfa_recovery_codes WHERE auth_identity_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![auth_identity_id.into()],
            )
            .await?
            .is_some();
        if has_recovery && !available_methods.iter().any(|m| m == "recovery-code") {
            available_methods.push("recovery-code".to_string());
        }

        let cid = UlidId::new().to_string();
        let ttl_secs = policy.mfa_challenge_ttl_secs.clamp(30, 3_600);
        let ttl_ms = i64::try_from(ttl_secs)
            .map_err(|_| EngineError::MathOverflow)?
            .saturating_mul(1_000);
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;
        let max_attempts = policy.mfa_max_attempts.clamp(1, 20);

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO auth_mfa_challenges
                 (id, tenant_scope, auth_identity_id, auth_provider, attempts, max_attempts,
                  expires_at_ms, completed_at_ms, created_at_ms)
                 VALUES (?, ?, ?, ?, 0, ?, ?, NULL, ?)",
                vec![
                    cid.clone().into(),
                    ctx.shop_id.to_string().into(),
                    auth_identity_id.into(),
                    crate::repository::opt_text(auth_provider),
                    i64::from(max_attempts).into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        Ok(AuthMfaChallengeDto {
            id: cid,
            auth_identity_id: auth_identity_id.clone(),
            auth_provider: auth_provider.map(ToOwned::to_owned),
            available_methods,
            attempts: 0,
            max_attempts,
            expires_at_ms,
            completed_at_ms: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn verify_challenge(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        lock_store: &dyn LinearizableLock,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        req: VerifyMfaChallengeInput,
        mfa_key: &SecretString,
        now_ms: i64,
    ) -> Result<AuthMfaChallengeDto, EngineError> {
        let lock_key = LinearizableKey::MfaChallengeVerify {
            shop_id: ctx.shop_id.clone(),
            challenge_id: req.challenge_id.clone(),
        }
        .to_scoped_key()?;
        let owner = lock_store
            .acquire_lock(&lock_key, 10)
            .await?
            .ok_or_else(|| EngineError::Conflict {
                message: "Concurrent MFA challenge verification already in progress".to_string(),
            })?;

        let result =
            verify_challenge_locked(store, sink, ctx, policy, &req, mfa_key, now_ms).await;
        let _ = lock_store.release_lock(&lock_key, &owner).await;
        result
    }
}

async fn verify_challenge_locked(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    policy: &AuthModulePolicyConfig,
    req: &VerifyMfaChallengeInput,
    mfa_key: &SecretString,
    now_ms: i64,
) -> Result<AuthMfaChallengeDto, EngineError> {
    let ch_row = store
        .query_one_opt(
            "SELECT id, auth_identity_id, auth_provider, attempts, max_attempts, expires_at_ms, completed_at_ms
             FROM auth_mfa_challenges WHERE id = ? AND auth_identity_id = ? LIMIT 1",
            vec![req.challenge_id.trim().into(), (&req.auth_identity_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::Unauthorized("MFA challenge not found or expired".to_string()))?;

    if row_opt_i64(&ch_row, "completed_at_ms").is_some() {
        return Err(EngineError::Conflict {
            message: "MFA challenge has already been completed".to_string(),
        });
    }
    let expires_at_ms = row_i64(&ch_row, "expires_at_ms")?;
    if expires_at_ms <= now_ms {
        return Err(EngineError::Unauthorized("MFA challenge expired".to_string()));
    }
    let attempts = u32::try_from(row_i64(&ch_row, "attempts")?.max(0)).unwrap_or(u32::MAX);
    let max_attempts = u32::try_from(row_i64(&ch_row, "max_attempts")?.max(1)).unwrap_or(5);
    if attempts >= max_attempts {
        return Err(EngineError::RateLimited {
            retry_after_secs: 300,
        });
    }

    let method = req.method.trim().to_ascii_lowercase();
    let verification_res: Result<Option<(AuthMfaFactorId, i64)>, EngineError> =
        if method == "recovery-code" || method == "recovery_code" {
            consume_recovery_code(store, &req.auth_identity_id, &req.code, now_ms)
                .await
                .map(|()| None)
        } else if method == "totp" {
            let f_row = store
                .query_one_opt(
                    "SELECT id, provider_metadata_json, last_used_step FROM auth_mfa_factors
                     WHERE auth_identity_id = ? AND provider = 'totp' AND status = 'enabled' AND deleted_at_ms IS NULL LIMIT 1",
                    vec![(&req.auth_identity_id).into()],
                )
                .await?
                .ok_or_else(|| EngineError::Unauthorized("Enabled TOTP factor missing".to_string()))?;
            let fid: AuthMfaFactorId = row_typed_id(&f_row, "id")?;
            let prov_meta = row_json_map(&f_row, "provider_metadata_json")?;
            let last_step = row_opt_i64(&f_row, "last_used_step");
            let step = verify_totp_from_metadata(
                &prov_meta,
                &req.auth_identity_id,
                &fid,
                mfa_key,
                &req.code,
                now_ms,
                policy,
                last_step,
            )?;
            Ok(Some((fid, step)))
        } else {
            return Err(EngineError::Validation {
                code: "UNSUPPORTED_MFA_METHOD",
                message: format!("MFA method '{method}' is not supported"),
            });
        };

    match verification_res {
        Err(err) => {
            store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE auth_mfa_challenges SET attempts = attempts + 1 WHERE id = ? AND completed_at_ms IS NULL",
                    vec![req.challenge_id.trim().into()],
                )])
                .await?;
            Err(err)
        }
        Ok(totp_step_update) => {
            let mut stmts = vec![SqlStmt::new(
                "UPDATE auth_mfa_challenges SET completed_at_ms = ?
                 WHERE id = ? AND auth_identity_id = ? AND completed_at_ms IS NULL",
                vec![now_ms.into(), req.challenge_id.trim().into(), (&req.auth_identity_id).into()],
            )];
            if let Some((fid, step)) = totp_step_update {
                stmts.push(SqlStmt::new(
                    "UPDATE auth_mfa_factors SET last_used_step = ?, updated_at_ms = ? WHERE id = ?",
                    vec![step.into(), now_ms.into(), (&fid).into()],
                ));
            }
            commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "auth.mfa_challenge_verified",
                    serde_json::json!({ "auth_identity_id": req.auth_identity_id, "method": method }),
                ),
                now_ms,
            )
            .await?;

            Ok(AuthMfaChallengeDto {
                id: req.challenge_id.clone(),
                auth_identity_id: req.auth_identity_id.clone(),
                auth_provider: row_str(&ch_row, "auth_provider").ok(),
                available_methods: vec![method],
                attempts,
                max_attempts,
                expires_at_ms,
                completed_at_ms: Some(now_ms),
            })
        }
    }
}

pub(crate) async fn consume_recovery_code(
    store: &dyn SqlStore,
    auth_identity_id: &AuthIdentityId,
    submitted: &SecretString,
    now_ms: i64,
) -> Result<(), EngineError> {
    let norm_str = normalize_recovery_code(submitted.expose_secret());
    let expected_tag_full = sha256_hex(format!("{auth_identity_id}:{norm_str}").as_bytes());
    let expected_tag = expected_tag_full.get(..8).unwrap_or(&expected_tag_full);
    let normalized = SecretString::new(norm_str);
    let rows = store
        .query_all(
            "SELECT id, code_hash FROM auth_mfa_recovery_codes
             WHERE auth_identity_id = ? AND deleted_at_ms IS NULL LIMIT 100",
            vec![auth_identity_id.into()],
        )
        .await?
        .rows;
    let mut matched_id: Option<AuthMfaRecoveryCodeId> = None;
    for r in &rows {
        let hash = row_str(r, "code_hash")?;
        let phc_slice = if let Some(rest) = hash.strip_prefix("t8:")
            && let Some((row_tag, phc)) = rest.split_once(':')
        {
            if !constant_time_eq(row_tag.as_bytes(), expected_tag.as_bytes()) {
                continue;
            }
            phc
        } else {
            hash.as_str()
        };
        if verify_password_stretched(&normalized, phc_slice).is_ok() {
            matched_id = Some(row_typed_id(r, "id")?);
            break;
        }
    }
    let Some(rc_id) = matched_id else {
        return Err(EngineError::Unauthorized("Invalid MFA recovery code".to_string()));
    };
    let consumed = store
        .exec_batch_atomic(vec![SqlStmt::new(
            "UPDATE auth_mfa_recovery_codes SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL RETURNING id",
            vec![now_ms.into(), now_ms.into(), (&rc_id).into()],
        )])
        .await?;
    if consumed.first().is_none_or(|r| r.rows.is_empty() && r.rows_affected == 0) {
        return Err(EngineError::Unauthorized("Recovery code already used".to_string()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_totp_from_metadata(
    prov_meta: &Map<String, Value>,
    auth_identity_id: &AuthIdentityId,
    factor_id: &AuthMfaFactorId,
    mfa_key: &SecretString,
    submitted: &SecretString,
    now_ms: i64,
    policy: &AuthModulePolicyConfig,
    last_used_step: Option<i64>,
) -> Result<i64, EngineError> {
    let sealed = prov_meta
        .get("secret")
        .and_then(Value::as_str)
        .ok_or_else(|| EngineError::Unauthorized("MFA secret missing".to_string()))?;
    let aad = format!("mfa:totp:{auth_identity_id}:{factor_id}");
    let secret_b32 = unseal_secret_v2(mfa_key, &aad, sealed)?;
    let secret_bytes = base32_decode(secret_b32.expose_secret())?;
    verify_totp_custom(
        &secret_bytes,
        submitted.expose_secret(),
        now_ms.div_euclid(1_000),
        policy.totp_digits,
        policy.totp_period_secs,
        policy.totp_window_steps,
        last_used_step,
    )
}

fn verify_totp_custom(
    secret: &[u8],
    submitted: &str,
    unix_secs: i64,
    digits: u32,
    period_secs: u64,
    window_steps: u8,
    last_used_step: Option<i64>,
) -> Result<i64, EngineError> {
    let clean = submitted.trim();
    if clean.len() != digits as usize || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Unauthorized("Invalid TOTP code".to_string()));
    }
    let period_i64 = i64::try_from(period_secs).map_err(|_| EngineError::MathOverflow)?;
    let current_step = unix_secs.div_euclid(period_i64);
    let span = i64::from(window_steps.min(3));
    let modulus = 10_u32.pow(digits);
    for delta in -span..=span {
        let step = current_step + delta;
        let digest = hmac_sha1_raw(secret, &step.to_be_bytes());
        let offset = usize::from(digest.last().copied().unwrap_or(0) & 0x0f);
        let slice: [u8; 4] = digest
            .get(offset..offset + 4)
            .and_then(|s| s.try_into().ok())
            .unwrap_or([0; 4]);
        let binary = u32::from_be_bytes(slice) & 0x7fff_ffff;
        let expected = format!("{:0width$}", binary % modulus, width = digits as usize);
        if constant_time_eq(clean.as_bytes(), expected.as_bytes()) {
            if let Some(last) = last_used_step
                && step <= last
            {
                return Err(EngineError::Unauthorized("TOTP code already used".to_string()));
            }
            return Ok(step);
        }
    }
    Err(EngineError::Unauthorized("Invalid TOTP code".to_string()))
}

pub(crate) fn normalize_recovery_code(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}
