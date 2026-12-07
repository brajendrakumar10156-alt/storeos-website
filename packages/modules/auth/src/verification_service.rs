//! Verification tokens (`auth_verifications`): single-use confirm, expiry enforcement,
//! and per-actor verification enforcement checks (`authVerificationsPerActor`).

use crate::identity_service::encode_safe_map;
use crate::models::{
    AuthIdentityDto, AuthModulePolicyConfig, AuthVerificationDto, RequestVerificationResult,
};
use crate::repository::decode_verification_row;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{AuthIdentityId, AuthVerificationId, EngineError, RequestContext, SecretString};
use storeos_mod_common::{
    commit_with_outbox, require_non_empty, row_i64, row_typed_id, OutboxMutation,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestVerificationInput {
    pub auth_identity_id: AuthIdentityId,
    pub entity_id: String,
    pub entity_type: String,
    pub code_provider: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

pub struct VerificationService;

impl VerificationService {
    pub async fn request_verification(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy: &AuthModulePolicyConfig,
        req: RequestVerificationInput,
        now_ms: i64,
    ) -> Result<RequestVerificationResult, EngineError> {
        let entity_id = require_non_empty(&req.entity_id, "INVALID_ENTITY_ID", "Verification entity_id", 256)?;
        let entity_type =
            require_non_empty(&req.entity_type, "INVALID_ENTITY_TYPE", "Verification entity_type", 64)?
                .to_ascii_lowercase();
        let code_provider = req
            .code_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("token")
            .to_ascii_lowercase();

        let ttl_secs = policy.verification_ttl_secs.max(60);
        let ttl_ms = i64::try_from(ttl_secs)
            .map_err(|_| EngineError::MathOverflow)?
            .saturating_mul(1_000);
        let expires_at_ms = now_ms.checked_add(ttl_ms).ok_or(EngineError::MathOverflow)?;

        let raw_code = random_hex(32)?;
        let token_hash = sha256_hex(raw_code.as_bytes());
        let mut prov_meta = Map::new();
        prov_meta.insert("token_hash".to_string(), Value::String(token_hash.clone()));
        let prov_json = serde_json::to_string(&Value::Object(prov_meta))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let meta_json = encode_safe_map(&req.metadata)?;

        let existing = store
            .query_one_opt(
                "SELECT id FROM auth_verifications
                 WHERE auth_identity_id = ? AND entity_id = ? AND entity_type = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&req.auth_identity_id).into(), entity_id.clone().into(), entity_type.clone().into()],
            )
            .await?;

        let vid = if let Some(row) = existing {
            let existing_id: AuthVerificationId = row_typed_id(&row, "id")?;
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(
                    "UPDATE auth_verifications
                     SET code_provider = ?, token_hash = ?, verified_at_ms = NULL, requested_at_ms = ?, expires_at_ms = ?,
                         provider_metadata_json = ?, metadata_json = ?, updated_at_ms = ?
                     WHERE id = ? AND deleted_at_ms IS NULL",
                    vec![
                        code_provider.clone().into(),
                        token_hash.clone().into(),
                        now_ms.into(),
                        expires_at_ms.into(),
                        prov_json.into(),
                        meta_json.into(),
                        now_ms.into(),
                        (&existing_id).into(),
                    ],
                )],
                OutboxMutation::named(
                    "auth.verification.requested",
                    serde_json::json!({
                        "auth_identity_id": req.auth_identity_id,
                        "entity_id": entity_id,
                        "entity_type": entity_type
                    }),
                ),
                now_ms,
            )
            .await?;
            existing_id
        } else {
            let new_id = AuthVerificationId::new();
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(
                    "INSERT INTO auth_verifications
                     (id, auth_identity_id, entity_id, entity_type, code_provider, token_hash, verified_at_ms,
                      requested_at_ms, expires_at_ms, provider_metadata_json, metadata_json,
                      created_at_ms, updated_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, NULL)",
                    vec![
                        (&new_id).into(),
                        (&req.auth_identity_id).into(),
                        entity_id.clone().into(),
                        entity_type.clone().into(),
                        code_provider.clone().into(),
                        token_hash.clone().into(),
                        now_ms.into(),
                        expires_at_ms.into(),
                        prov_json.into(),
                        meta_json.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                )],
                OutboxMutation::named(
                    "auth.verification.requested",
                    serde_json::json!({
                        "auth_identity_id": req.auth_identity_id,
                        "entity_id": entity_id,
                        "entity_type": entity_type
                    }),
                ),
                now_ms,
            )
            .await?;
            new_id
        };

        let row = store
            .query_one_opt(
                "SELECT id, auth_identity_id, entity_id, entity_type, code_provider,
                        verified_at_ms, requested_at_ms, expires_at_ms, metadata_json
                 FROM auth_verifications WHERE id = ? LIMIT 1",
                vec![(&vid).into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_verification".to_string(),
                id: vid.to_string(),
            })?;
        let verification = decode_verification_row(&row)?;
        Ok(RequestVerificationResult {
            verification,
            code: SecretString::new(raw_code),
            expires_at_ms,
        })
    }

    pub async fn confirm_verification(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        caller_auth_identity_id: Option<&AuthIdentityId>,
        code: &SecretString,
        expected_code_provider: Option<&str>,
        now_ms: i64,
    ) -> Result<AuthVerificationDto, EngineError> {
        let raw_trimmed = code.expose_secret().trim();
        if raw_trimmed.is_empty() {
            return Err(EngineError::Validation {
                code: "MISSING_VERIFICATION_CODE",
                message: "Verification code is required".to_string(),
            });
        }
        let token_hash = sha256_hex(raw_trimmed.as_bytes());
        let rows = store
            .query_all(
                "SELECT id, auth_identity_id, entity_id, entity_type, code_provider,
                        verified_at_ms, requested_at_ms, expires_at_ms, provider_metadata_json, metadata_json
                 FROM auth_verifications WHERE token_hash = ? AND deleted_at_ms IS NULL AND verified_at_ms IS NULL LIMIT 10",
                vec![token_hash.clone().into()],
            )
            .await?
            .rows;

        let mut matched: Option<(AuthVerificationId, AuthIdentityId, String, String, String, i64)> = None;
        for row in &rows {
            let pmeta = storeos_mod_common::row_json_map(row, "provider_metadata_json")?;
            if let Some(stored) = pmeta.get("token_hash").and_then(Value::as_str)
                && storeos_kernel::security::hmac::constant_time_eq(
                    stored.as_bytes(),
                    token_hash.as_bytes(),
                )
            {
                matched = Some((
                    row_typed_id(row, "id")?,
                    row_typed_id(row, "auth_identity_id")?,
                    storeos_mod_common::row_str(row, "entity_id")?,
                    storeos_mod_common::row_str(row, "entity_type")?,
                    storeos_mod_common::row_str(row, "code_provider")?,
                    row_i64(row, "expires_at_ms")?,
                ));
                break;
            }
        }
        let (vid, auth_id, entity_id, entity_type, code_provider, expires_at_ms) =
            matched.ok_or_else(|| {
                EngineError::Unauthorized("Verification code is invalid or already used".to_string())
            })?;

        if let Some(caller_id) = caller_auth_identity_id
            && caller_id != &auth_id
        {
            return Err(EngineError::Forbidden {
                resource: "auth_verification".to_string(),
                operation: "confirm_other_identity".to_string(),
            });
        }
        if let Some(expected) = expected_code_provider
            && !code_provider.eq_ignore_ascii_case(expected.trim())
        {
            return Err(EngineError::Forbidden {
                resource: "auth_verification".to_string(),
                operation: "code_provider_mismatch".to_string(),
            });
        }
        if expires_at_ms <= now_ms {
            return Err(EngineError::Unauthorized("Verification code has expired".to_string()));
        }

        let mut stmts = vec![SqlStmt::new(
            "UPDATE auth_verifications SET verified_at_ms = ?, updated_at_ms = ?
             WHERE id = ? AND verified_at_ms IS NULL AND deleted_at_ms IS NULL RETURNING id",
            vec![now_ms.into(), now_ms.into(), (&vid).into()],
        )];
        if entity_type == "email" {
            stmts.push(SqlStmt::new(
                "UPDATE provider_identities SET is_email_verified = 1, updated_at_ms = ?
                 WHERE auth_identity_id = ? AND entity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&auth_id).into(), entity_id.clone().into()],
            ));
        } else if entity_type == "phone" {
            stmts.push(SqlStmt::new(
                "UPDATE provider_identities SET is_phone_verified = 1, updated_at_ms = ?
                 WHERE auth_identity_id = ? AND entity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&auth_id).into(), entity_id.clone().into()],
            ));
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.verification.confirmed",
                serde_json::json!({
                    "auth_identity_id": auth_id,
                    "entity_id": entity_id,
                    "entity_type": entity_type
                }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows.is_empty() && r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Verification code already consumed".to_string(),
            });
        }

        let updated = store
            .query_one_opt(
                "SELECT id, auth_identity_id, entity_id, entity_type, code_provider,
                        verified_at_ms, requested_at_ms, expires_at_ms, metadata_json
                 FROM auth_verifications WHERE id = ? LIMIT 1",
                vec![(&vid).into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_verification".to_string(),
                id: vid.to_string(),
            })?;
        decode_verification_row(&updated)
    }

    pub async fn validate_verification_requirement(
        store: &dyn SqlStore,
        policy: &AuthModulePolicyConfig,
        actor_type: &str,
        auth_provider: &str,
        auth_identity: &AuthIdentityDto,
    ) -> Result<(bool, Option<AuthVerificationDto>), EngineError> {
        let clean_actor = actor_type.trim().to_ascii_lowercase();
        let Some(reqs) = policy.auth_verifications_per_actor.get(&clean_actor) else {
            return Ok((false, None));
        };
        let clean_provider = auth_provider.trim().to_ascii_lowercase();
        let Some(matched_req) = reqs
            .iter()
            .find(|r| r.auth_provider.trim().eq_ignore_ascii_case(&clean_provider))
        else {
            return Ok((false, None));
        };
        let pi = auth_identity
            .provider_identities
            .iter()
            .find(|p| p.provider.eq_ignore_ascii_case(&clean_provider))
            .ok_or_else(|| EngineError::NotFound {
                entity: "provider_identity".to_string(),
                id: clean_provider,
            })?;
        let row = store
            .query_one_opt(
                "SELECT id, auth_identity_id, entity_id, entity_type, code_provider,
                        verified_at_ms, requested_at_ms, expires_at_ms, metadata_json
                 FROM auth_verifications
                 WHERE auth_identity_id = ? AND entity_id = ? AND entity_type = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![
                    (&auth_identity.id).into(),
                    pi.entity_id.clone().into(),
                    matched_req.entity_type.trim().to_ascii_lowercase().into(),
                ],
            )
            .await?;
        let verification = row.as_ref().map(decode_verification_row).transpose()?;
        Ok((true, verification))
    }
}
