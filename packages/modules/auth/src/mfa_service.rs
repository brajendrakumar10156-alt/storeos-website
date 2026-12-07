//! TOTP Authenticator factor enrollment, setup verification, recovery code generation, and disabling.

use crate::identity_service::encode_safe_map;
use crate::mfa_challenge_service::{
    consume_recovery_code, normalize_recovery_code, verify_totp_from_metadata, MfaChallengeService,
};
use crate::models::{
    AuthIdentityDto, AuthMfaChallengeDto, AuthMfaFactorDto, AuthModulePolicyConfig,
    MfaDisablePolicy, MfaFactorStatus, StartMfaEnrollmentResult,
};
use crate::repository::decode_mfa_factor_row;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::auth_tokens::{
    base32_encode, hash_password_with_profile, random_bytes, random_hex, seal_secret_v2,
};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    AuthIdentityId, AuthMfaFactorId, AuthMfaRecoveryCodeId, EngineError, RequestContext,
    SecretString,
};
use storeos_mod_common::{
    commit_with_outbox, require_non_empty, row_i64, row_json_map, row_opt_i64, row_str,
    row_typed_id, OutboxMutation,
};
use url::Url;

pub use crate::mfa_challenge_service::VerifyMfaChallengeInput;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartMfaInput {
    pub auth_identity_id: AuthIdentityId,
    pub provider: String,
    pub label: Option<String>,
    pub issuer: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DisableMfaInput {
    pub factor_id: AuthMfaFactorId,
    pub auth_identity_id: AuthIdentityId,
    pub method: Option<String>,
    pub code: Option<SecretString>,
}

pub struct MfaService;

impl MfaService {
    pub async fn list_factors(
        store: &dyn SqlStore,
        auth_identity_id: &AuthIdentityId,
    ) -> Result<Vec<AuthMfaFactorDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, auth_identity_id, provider, status, metadata_json, created_at_ms, updated_at_ms
                 FROM auth_mfa_factors
                 WHERE auth_identity_id = ? AND deleted_at_ms IS NULL AND status != 'disabled'
                 ORDER BY created_at_ms DESC",
                vec![auth_identity_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_mfa_factor_row).collect()
    }

    pub async fn retrieve_factor(
        store: &dyn SqlStore,
        factor_id: &AuthMfaFactorId,
        auth_identity_id: &AuthIdentityId,
    ) -> Result<AuthMfaFactorDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, auth_identity_id, provider, status, metadata_json, created_at_ms, updated_at_ms
                 FROM auth_mfa_factors
                 WHERE id = ? AND auth_identity_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![factor_id.into(), auth_identity_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_mfa_factor".to_string(),
                id: factor_id.to_string(),
            })?;
        decode_mfa_factor_row(&row)
    }

    pub async fn start_mfa_enrollment(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        req: StartMfaInput,
        mfa_key: &SecretString,
        now_ms: i64,
    ) -> Result<StartMfaEnrollmentResult, EngineError> {
        let clean_provider =
            require_non_empty(&req.provider, "INVALID_MFA_PROVIDER", "MFA provider", 32)?
                .to_ascii_lowercase();
        if clean_provider != "totp" {
            return Err(EngineError::Validation {
                code: "UNSUPPORTED_MFA_PROVIDER",
                message: format!("MFA provider '{clean_provider}' is not supported"),
            });
        }
        validate_totp_policy(policy)?;
        if !policy.mfa_enabled {
            return Err(EngineError::Forbidden {
                resource: "auth_mfa".to_string(),
                operation: "mfa_disabled".to_string(),
            });
        }

        let existing = store
            .query_one_opt(
                "SELECT id, status FROM auth_mfa_factors
                 WHERE auth_identity_id = ? AND provider = 'totp' AND deleted_at_ms IS NULL AND status IN ('pending', 'enabled') LIMIT 1",
                vec![(&req.auth_identity_id).into()],
            )
            .await?;
        let mut stmts = Vec::with_capacity(2);
        if let Some(row) = existing {
            let status = MfaFactorStatus::parse(&row_str(&row, "status")?)?;
            if status == MfaFactorStatus::Enabled {
                return Err(EngineError::Conflict {
                    message: "An active TOTP MFA factor is already enabled".to_string(),
                });
            }
            let pending_id: AuthMfaFactorId = row_typed_id(&row, "id")?;
            stmts.push(SqlStmt::new(
                "UPDATE auth_mfa_factors SET deleted_at_ms = ?, updated_at_ms = ? WHERE id = ?",
                vec![now_ms.into(), now_ms.into(), (&pending_id).into()],
            ));
        }

        let issuer = req
            .issuer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&policy.totp_issuer)
            .to_string();
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| req.auth_identity_id.to_string());

        let secret_bytes = random_bytes(20)?;
        let secret_b32 = base32_encode(&secret_bytes);
        let factor_id = AuthMfaFactorId::new();
        let aad = format!("mfa:totp:{}:{}", req.auth_identity_id, factor_id);
        let secret_sealed = seal_secret_v2(mfa_key, &aad, &SecretString::new(secret_b32.clone()))?;

        let mut prov_meta = Map::new();
        prov_meta.insert("secret".to_string(), Value::String(secret_sealed));
        prov_meta.insert("issuer".to_string(), Value::String(issuer.clone()));
        let prov_json = serde_json::to_string(&Value::Object(prov_meta))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut meta = req.metadata;
        if req.label.as_deref().is_some_and(|l| !l.trim().is_empty()) {
            meta.insert("label".to_string(), Value::String(label.clone()));
        }
        let meta_json = encode_safe_map(&meta)?;

        stmts.push(SqlStmt::new(
            "INSERT INTO auth_mfa_factors
             (id, auth_identity_id, provider, status, provider_metadata_json, metadata_json,
              last_used_step, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, 'totp', 'pending', ?, ?, NULL, ?, ?, NULL)",
            vec![
                (&factor_id).into(),
                (&req.auth_identity_id).into(),
                prov_json.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.mfa_enrollment_started",
                serde_json::json!({ "auth_identity_id": req.auth_identity_id, "mfa_id": factor_id }),
            ),
            now_ms,
        )
        .await?;

        let otpauth_url =
            build_totp_uri(&issuer, &label, &secret_b32, policy.totp_digits, policy.totp_period_secs)?;
        let factor = Self::retrieve_factor(store, &factor_id, &req.auth_identity_id).await?;
        Ok(StartMfaEnrollmentResult {
            mfa_factor: factor,
            secret: SecretString::new(secret_b32),
            otpauth_url: SecretString::new(otpauth_url),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn verify_mfa_setup(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        factor_id: &AuthMfaFactorId,
        auth_identity_id: &AuthIdentityId,
        code: &SecretString,
        mfa_key: &SecretString,
        now_ms: i64,
    ) -> Result<AuthMfaFactorDto, EngineError> {
        validate_totp_policy(policy)?;
        let row = store
            .query_one_opt(
                "SELECT id, auth_identity_id, provider, status, provider_metadata_json, metadata_json, last_used_step
                 FROM auth_mfa_factors WHERE id = ? AND auth_identity_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![factor_id.into(), auth_identity_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_mfa_factor".to_string(),
                id: factor_id.to_string(),
            })?;
        if row_str(&row, "provider")? != "totp" {
            return Err(EngineError::Validation {
                code: "INVALID_MFA_PROVIDER",
                message: "Only TOTP MFA factors can be verified with this method".to_string(),
            });
        }
        let status = MfaFactorStatus::parse(&row_str(&row, "status")?)?;
        if status == MfaFactorStatus::Disabled {
            return Err(EngineError::Forbidden {
                resource: "auth_mfa".to_string(),
                operation: "verify_disabled_factor".to_string(),
            });
        }

        let prov_meta = row_json_map(&row, "provider_metadata_json")?;
        let last_step = row_opt_i64(&row, "last_used_step");
        let matched_step = verify_totp_from_metadata(
            &prov_meta,
            auth_identity_id,
            factor_id,
            mfa_key,
            code,
            now_ms,
            policy,
            last_step,
        )?;

        let update_sql = if status == MfaFactorStatus::Pending {
            "UPDATE auth_mfa_factors SET status = 'enabled', last_used_step = ?, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL"
        } else {
            "UPDATE auth_mfa_factors SET last_used_step = ?, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL"
        };
        let stmts = vec![SqlStmt::new(
            update_sql,
            vec![matched_step.into(), now_ms.into(), factor_id.into()],
        )];
        if status == MfaFactorStatus::Pending {
            commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "auth.mfa_enabled",
                    serde_json::json!({
                        "auth_identity_id": auth_identity_id,
                        "mfa_id": factor_id,
                        "provider": "totp"
                    }),
                ),
                now_ms,
            )
            .await?;
        } else {
            store.exec_batch_atomic(stmts).await?;
        }

        Self::retrieve_factor(store, factor_id, auth_identity_id).await
    }

    pub async fn generate_recovery_codes(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        auth_identity_id: &AuthIdentityId,
        count: Option<u32>,
        now_ms: i64,
    ) -> Result<Vec<SecretString>, EngineError> {
        let enabled = Self::list_factors(store, auth_identity_id).await?;
        if !enabled.iter().any(|f| f.status == MfaFactorStatus::Enabled) {
            return Err(EngineError::Forbidden {
                resource: "auth_mfa".to_string(),
                operation: "recovery_codes_require_enabled_mfa".to_string(),
            });
        }
        let target_count = count.unwrap_or(10);
        if !(1..=50).contains(&target_count) {
            return Err(EngineError::Validation {
                code: "INVALID_RECOVERY_CODE_COUNT",
                message: "Recovery code count must be in 1..=50".to_string(),
            });
        }

        let mut plain_codes = Vec::with_capacity(target_count as usize);
        let mut stmts = vec![SqlStmt::new(
            "UPDATE auth_mfa_recovery_codes SET deleted_at_ms = ?, updated_at_ms = ?
             WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), auth_identity_id.into()],
        )];
        for _ in 0..target_count {
            let hex = random_hex(6)?.to_ascii_uppercase();
            let c0 = hex.get(0..4).unwrap_or(&hex);
            let c1 = hex.get(4..8).unwrap_or("");
            let c2 = hex.get(8..12).unwrap_or("");
            let formatted = format!("{c0}-{c1}-{c2}");
            let normalized = normalize_recovery_code(&formatted);
            let argon_hash =
                hash_password_with_profile(&SecretString::new(normalized.clone()), policy.password_kdf)?;
            let tag8_full = sha256_hex(format!("{}:{normalized}", auth_identity_id).as_bytes());
            let tag8 = tag8_full.get(..8).unwrap_or(&tag8_full);
            let code_hash = format!("t8:{tag8}:{argon_hash}");
            let rc_id = AuthMfaRecoveryCodeId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO auth_mfa_recovery_codes
                 (id, auth_identity_id, code_hash, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, NULL)",
                vec![(&rc_id).into(), auth_identity_id.into(), code_hash.into(), now_ms.into(), now_ms.into()],
            ));
            plain_codes.push(SecretString::new(formatted));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.mfa_recovery_codes_generated",
                serde_json::json!({ "auth_identity_id": auth_identity_id, "count": target_count }),
            ),
            now_ms,
        )
        .await?;
        Ok(plain_codes)
    }

    pub async fn apply_mfa_requirement(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        auth_identity: &AuthIdentityDto,
        auth_provider: Option<&str>,
        now_ms: i64,
    ) -> Result<Option<AuthMfaChallengeDto>, EngineError> {
        MfaChallengeService::apply_mfa_requirement(
            store,
            ctx,
            policy,
            auth_identity,
            auth_provider,
            now_ms,
        )
        .await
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
        MfaChallengeService::create_challenge(
            store,
            ctx,
            policy,
            auth_identity_id,
            auth_provider,
            methods,
            now_ms,
        )
        .await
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
        MfaChallengeService::verify_challenge(
            store, sink, lock_store, ctx, policy, req, mfa_key, now_ms,
        )
        .await
    }

    pub async fn disable_factor(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        req: DisableMfaInput,
        mfa_key: &SecretString,
        now_ms: i64,
    ) -> Result<AuthMfaFactorDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, auth_identity_id, provider, status, provider_metadata_json, metadata_json, last_used_step, created_at_ms, updated_at_ms
                 FROM auth_mfa_factors WHERE id = ? AND auth_identity_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&req.factor_id).into(), (&req.auth_identity_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_mfa_factor".to_string(),
                id: req.factor_id.to_string(),
            })?;
        let current_status = MfaFactorStatus::parse(&row_str(&row, "status")?)?;
        if current_status == MfaFactorStatus::Disabled {
            return decode_mfa_factor_row(&row);
        }

        if policy.mfa_disable_policy == MfaDisablePolicy::RequireCode
            && current_status == MfaFactorStatus::Enabled
        {
            let method = req
                .method
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("totp");
            let code = req.code.as_ref().ok_or_else(|| EngineError::Validation {
                code: "MFA_CODE_REQUIRED",
                message: "Verification code is required to disable active MFA factor".to_string(),
            })?;
            if method.eq_ignore_ascii_case("recovery-code")
                || method.eq_ignore_ascii_case("recovery_code")
            {
                consume_recovery_code(store, &req.auth_identity_id, code, now_ms).await?;
            } else {
                let prov_meta = row_json_map(&row, "provider_metadata_json")?;
                let last_step = row_opt_i64(&row, "last_used_step");
                let _ = verify_totp_from_metadata(
                    &prov_meta,
                    &req.auth_identity_id,
                    &req.factor_id,
                    mfa_key,
                    code,
                    now_ms,
                    policy,
                    last_step,
                )?;
            }
        }

        let provider = row_str(&row, "provider")?;
        let remaining = Self::list_factors(store, &req.auth_identity_id).await?;
        let has_other_enabled = remaining
            .iter()
            .any(|f| f.id != req.factor_id && f.status == MfaFactorStatus::Enabled);
        let mut stmts = vec![SqlStmt::new(
            "UPDATE auth_mfa_factors SET status = 'disabled', deleted_at_ms = ?, updated_at_ms = ?
             WHERE id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&req.factor_id).into()],
        )];
        if !has_other_enabled {
            stmts.push(SqlStmt::new(
                "UPDATE auth_mfa_recovery_codes SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&req.auth_identity_id).into()],
            ));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.mfa_disabled",
                serde_json::json!({
                    "auth_identity_id": req.auth_identity_id,
                    "mfa_id": req.factor_id,
                    "provider": provider
                }),
            ),
            now_ms,
        )
        .await?;

        Ok(AuthMfaFactorDto {
            id: req.factor_id,
            auth_identity_id: req.auth_identity_id,
            provider,
            status: MfaFactorStatus::Disabled,
            metadata: row_json_map(&row, "metadata_json")?,
            created_at_ms: row_i64(&row, "created_at_ms")?,
            updated_at_ms: now_ms,
        })
    }
}

fn build_totp_uri(
    issuer: &str,
    account_label: &str,
    secret_b32: &str,
    digits: u32,
    period_secs: u64,
) -> Result<String, EngineError> {
    let mut url = Url::parse("otpauth://totp/account")
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    url.set_path(&format!("{issuer}:{account_label}"));
    url.query_pairs_mut()
        .append_pair("secret", secret_b32)
        .append_pair("issuer", issuer)
        .append_pair("algorithm", "SHA1")
        .append_pair("digits", &digits.to_string())
        .append_pair("period", &period_secs.to_string());
    Ok(url.to_string())
}

fn validate_totp_policy(policy: &AuthModulePolicyConfig) -> Result<(), EngineError> {
    if !matches!(policy.totp_digits, 6..=8) {
        return Err(EngineError::Validation {
            code: "INVALID_TOTP_DIGITS",
            message: "TOTP digits must be 6, 7, or 8".to_string(),
        });
    }
    if policy.totp_period_secs == 0 {
        return Err(EngineError::Validation {
            code: "INVALID_TOTP_PERIOD",
            message: "TOTP period must be a positive integer".to_string(),
        });
    }
    Ok(())
}
