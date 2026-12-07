//! SQLite / D1 persistence helpers for `storeos-auth` identities, providers, MFA, and tokens.

use crate::models::{
    AuthIdentityDto, AuthMfaFactorDto, AuthVerificationDto, MfaFactorStatus, ProviderIdentityDto,
    TenantScope,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{AuthIdentityId, EngineError, ProviderIdentityId, ShopId};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_typed_id,
};

pub(crate) fn opt_text(value: Option<&str>) -> SqlValue {
    match value {
        Some(v) => SqlValue::Text(v.to_string()),
        None => SqlValue::Null,
    }
}

pub(crate) fn decode_provider_identity_row(
    row: &Map<String, Value>,
) -> Result<ProviderIdentityDto, EngineError> {
    Ok(ProviderIdentityDto {
        id: row_typed_id(row, "id")?,
        auth_identity_id: row_typed_id(row, "auth_identity_id")?,
        tenant_scope: TenantScope::parse(
            &row_opt_str(row, "tenant_scope").unwrap_or_else(|| "global".to_string()),
        )?,
        provider: storeos_mod_common::row_str(row, "provider")?,
        entity_id: storeos_mod_common::row_str(row, "entity_id")?,
        user_metadata: row_json_map(row, "user_metadata_json")?,
        provider_metadata: row_json_map(row, "provider_metadata_json")?,
        password_updated_at_ms: row_opt_i64(row, "password_updated_at_ms"),
        is_email_verified: row_bool(row, "is_email_verified")?,
        is_phone_verified: row_bool(row, "is_phone_verified")?,
        failed_attempts: row_i64(row, "failed_attempts")?,
        locked_until_ms: row_opt_i64(row, "locked_until_ms"),
        last_login_at_ms: row_opt_i64(row, "last_login_at_ms"),
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub(crate) fn decode_mfa_factor_row(
    row: &Map<String, Value>,
) -> Result<AuthMfaFactorDto, EngineError> {
    Ok(AuthMfaFactorDto {
        id: row_typed_id(row, "id")?,
        auth_identity_id: row_typed_id(row, "auth_identity_id")?,
        provider: storeos_mod_common::row_str(row, "provider")?,
        status: MfaFactorStatus::parse(&storeos_mod_common::row_str(row, "status")?)?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub(crate) fn decode_verification_row(
    row: &Map<String, Value>,
) -> Result<AuthVerificationDto, EngineError> {
    Ok(AuthVerificationDto {
        id: row_typed_id(row, "id")?,
        auth_identity_id: row_typed_id(row, "auth_identity_id")?,
        entity_id: storeos_mod_common::row_str(row, "entity_id")?,
        entity_type: storeos_mod_common::row_str(row, "entity_type")?,
        code_provider: storeos_mod_common::row_str(row, "code_provider")?,
        verified_at_ms: row_opt_i64(row, "verified_at_ms"),
        requested_at_ms: row_i64(row, "requested_at_ms")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        metadata: row_json_map(row, "metadata_json")?,
    })
}

pub struct AuthRepository;

impl AuthRepository {
    pub async fn find_provider_identity(
        store: &dyn SqlStore,
        scope: &TenantScope,
        provider: &str,
        entity_id: &str,
        with_deleted: bool,
    ) -> Result<Option<ProviderIdentityDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT id, auth_identity_id, tenant_scope, provider, entity_id,
                    user_metadata_json, provider_metadata_json, password_updated_at_ms,
                    is_email_verified, is_phone_verified, failed_attempts, locked_until_ms,
                    last_login_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
             FROM provider_identities
             WHERE tenant_scope = ? AND provider = ? AND entity_id = ?{deleted_clause}
             LIMIT 1"
        );
        let row = store
            .query_one_opt(
                &sql,
                vec![
                    scope.as_db_str().into(),
                    provider.trim().to_ascii_lowercase().into(),
                    entity_id.trim().into(),
                ],
            )
            .await?;
        row.as_ref().map(decode_provider_identity_row).transpose()
    }

    pub async fn find_provider_identity_by_id(
        store: &dyn SqlStore,
        id: &ProviderIdentityId,
        with_deleted: bool,
    ) -> Result<Option<ProviderIdentityDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT id, auth_identity_id, tenant_scope, provider, entity_id,
                    user_metadata_json, provider_metadata_json, password_updated_at_ms,
                    is_email_verified, is_phone_verified, failed_attempts, locked_until_ms,
                    last_login_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
             FROM provider_identities WHERE id = ?{deleted_clause} LIMIT 1"
        );
        let row = store.query_one_opt(&sql, vec![id.into()]).await?;
        row.as_ref().map(decode_provider_identity_row).transpose()
    }

    pub async fn load_provider_identities_for_auth_ids(
        store: &dyn SqlStore,
        auth_ids: &[AuthIdentityId],
        with_deleted: bool,
    ) -> Result<HashMap<AuthIdentityId, Vec<ProviderIdentityDto>>, EngineError> {
        let mut grouped: HashMap<AuthIdentityId, Vec<ProviderIdentityDto>> = HashMap::new();
        if auth_ids.is_empty() {
            return Ok(grouped);
        }
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        for chunk in auth_ids.chunks(80) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT id, auth_identity_id, tenant_scope, provider, entity_id,
                        user_metadata_json, provider_metadata_json, password_updated_at_ms,
                        is_email_verified, is_phone_verified, failed_attempts, locked_until_ms,
                        last_login_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
                 FROM provider_identities
                 WHERE auth_identity_id IN ({placeholders}){deleted_clause}
                 ORDER BY created_at_ms ASC"
            );
            let params: Vec<SqlValue> = chunk.iter().map(Into::into).collect();
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let pi = decode_provider_identity_row(row)?;
                grouped.entry(pi.auth_identity_id.clone()).or_default().push(pi);
            }
        }
        Ok(grouped)
    }

    pub async fn find_auth_identity(
        store: &dyn SqlStore,
        id: &AuthIdentityId,
        with_deleted: bool,
    ) -> Result<Option<AuthIdentityDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT id, app_metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             FROM auth_identities WHERE id = ?{deleted_clause} LIMIT 1"
        );
        let Some(row) = store.query_one_opt(&sql, vec![id.into()]).await? else {
            return Ok(None);
        };
        let providers_map =
            Self::load_provider_identities_for_auth_ids(store, std::slice::from_ref(id), with_deleted)
                .await?;
        Ok(Some(AuthIdentityDto {
            id: id.clone(),
            app_metadata: row_json_map(&row, "app_metadata_json")?,
            provider_identities: providers_map.get(id).cloned().unwrap_or_default(),
            created_at_ms: row_i64(&row, "created_at_ms")?,
            updated_at_ms: row_i64(&row, "updated_at_ms")?,
            deleted_at_ms: row_opt_i64(&row, "deleted_at_ms"),
        }))
    }

    pub async fn find_auth_identity_by_provider(
        store: &dyn SqlStore,
        scope: &TenantScope,
        provider: &str,
        entity_id: &str,
    ) -> Result<Option<AuthIdentityDto>, EngineError> {
        let Some(pi) = Self::find_provider_identity(store, scope, provider, entity_id, false).await?
        else {
            return Ok(None);
        };
        Self::find_auth_identity(store, &pi.auth_identity_id, false).await
    }

    pub fn cascade_soft_delete_stmts(id: &AuthIdentityId, now_ms: i64) -> Vec<SqlStmt> {
        vec![
            SqlStmt::new(
                "UPDATE auth_identities SET deleted_at_ms = ?, updated_at_ms = ? WHERE id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
            SqlStmt::new(
                "UPDATE provider_identities SET deleted_at_ms = ?, updated_at_ms = ? WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
            SqlStmt::new(
                "UPDATE auth_mfa_factors SET deleted_at_ms = ?, updated_at_ms = ? WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
            SqlStmt::new(
                "UPDATE auth_mfa_recovery_codes SET deleted_at_ms = ?, updated_at_ms = ? WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
            SqlStmt::new(
                "UPDATE auth_verifications SET deleted_at_ms = ?, updated_at_ms = ? WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
            SqlStmt::new(
                "UPDATE auth_password_reset_tokens SET deleted_at_ms = ?, updated_at_ms = ? WHERE auth_identity_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), id.into()],
            ),
        ]
    }

    pub async fn get_live_token_version(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        subject_id: &str,
        subject_kind: &str,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT token_version FROM auth_token_versions WHERE shop_id = ? AND subject_id = ? AND subject_kind = ?",
                vec![shop_id.into(), subject_id.into(), subject_kind.into()],
            )
            .await?;
        let auth_ver = row.and_then(|r| row_i64(&r, "token_version").ok()).unwrap_or(1);
        if !subject_kind.eq_ignore_ascii_case("customer")
            && let Some(m_row) = store
                .query_one_opt(
                    "SELECT token_version FROM shop_memberships WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL",
                    vec![shop_id.into(), subject_id.into()],
                )
                .await?
        {
            return Ok(auth_ver.max(row_i64(&m_row, "token_version")?));
        }
        Ok(auth_ver)
    }
}
