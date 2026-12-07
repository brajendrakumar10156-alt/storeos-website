//! AuthIdentity & ProviderIdentity lifecycle, app_metadata actor association,
//! and per-actor provider allowlists / association policies.

use crate::models::{
    AuthIdentityDto, AuthModulePolicyConfig, ListAuthFilter, ProviderIdentityDto, TenantScope,
};
use crate::repository::{decode_provider_identity_row, AuthRepository};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    reject_pci_or_bank_json, Actor, AuthIdentityId, EngineError, PaginatedResponse,
    ProviderIdentityId, RequestContext,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, row_json_map,
    row_opt_i64, row_typed_id, OutboxMutation,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateProviderIdentityInput {
    pub tenant_scope: Option<TenantScope>,
    pub provider: String,
    pub entity_id: String,
    #[serde(default)]
    pub user_metadata: Map<String, Value>,
    #[serde(default)]
    pub provider_metadata: Map<String, Value>,
    #[serde(default)]
    pub is_email_verified: bool,
    #[serde(default)]
    pub is_phone_verified: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateAuthIdentityInput {
    #[serde(default)]
    pub app_metadata: Map<String, Value>,
    #[serde(default)]
    pub provider_identities: Vec<CreateProviderIdentityInput>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateAuthIdentityInput {
    pub app_metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateProviderIdentityInput {
    pub user_metadata: Option<Map<String, Value>>,
    pub provider_metadata: Option<Map<String, Value>>,
    pub entity_id: Option<String>,
}

pub fn encode_safe_map(map: &Map<String, Value>) -> Result<String, EngineError> {
    let val = Value::Object(map.clone());
    reject_pci_or_bank_json(&val)?;
    serde_json::to_string(&val).map_err(|e| EngineError::Permanent(e.to_string()))
}

pub fn is_auth_provider_allowed_for_actor(
    policy: &AuthModulePolicyConfig,
    actor_type: &str,
    provider: &str,
) -> bool {
    let key = actor_type.trim().to_ascii_lowercase();
    let Some(allowed) = policy.auth_methods_per_actor.get(&key) else {
        return true;
    };
    let clean_provider = provider.trim().to_ascii_lowercase();
    allowed.iter().any(|p| p.trim().eq_ignore_ascii_case(&clean_provider))
}

pub fn is_actor_association_required(policy: &AuthModulePolicyConfig, provider: &str) -> bool {
    policy
        .require_actor_association
        .contains(&provider.trim().to_ascii_lowercase())
}

pub fn has_actor_association(auth_identity: &AuthIdentityDto, actor_type: &str) -> bool {
    let key = format!("{}_id", actor_type.trim().to_ascii_lowercase());
    auth_identity
        .app_metadata
        .get(&key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

pub struct AuthIdentityService;

impl AuthIdentityService {
    pub async fn create_auth_identity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateAuthIdentityInput,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        let auth_id = AuthIdentityId::new();
        let app_json = encode_safe_map(&req.app_metadata)?;
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO auth_identities (id, app_metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, NULL)",
            vec![(&auth_id).into(), app_json.into(), now_ms.into(), now_ms.into()],
        )];

        for pi in &req.provider_identities {
            let clean_provider =
                require_non_empty(&pi.provider, "INVALID_PROVIDER", "Auth provider", 64)?
                    .to_ascii_lowercase();
            let clean_entity =
                require_non_empty(&pi.entity_id, "INVALID_ENTITY_ID", "Auth entity_id", 256)?;
            let scope = pi
                .tenant_scope
                .clone()
                .unwrap_or(TenantScope::Global);
            if AuthRepository::find_provider_identity(store, &scope, &clean_provider, &clean_entity, false)
                .await?
                .is_some()
            {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Provider identity '{clean_entity}' already exists for '{clean_provider}'"
                    ),
                });
            }
            let pid = ProviderIdentityId::new();
            let user_json = encode_safe_map(&pi.user_metadata)?;
            let prov_json = encode_safe_map(&pi.provider_metadata)?;
            stmts.push(SqlStmt::new(
                "INSERT INTO provider_identities
                 (id, auth_identity_id, tenant_scope, provider, entity_id, user_metadata_json,
                  provider_metadata_json, password_updated_at_ms, is_email_verified, is_phone_verified,
                  failed_attempts, locked_until_ms, last_login_at_ms, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, 0, NULL, NULL, ?, ?, NULL)",
                vec![
                    (&pid).into(),
                    (&auth_id).into(),
                    scope.as_db_str().into(),
                    clean_provider.into(),
                    clean_entity.into(),
                    user_json.into(),
                    prov_json.into(),
                    pi.is_email_verified.into(),
                    pi.is_phone_verified.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.identity.created",
                serde_json::json!({ "auth_identity_id": auth_id }),
            ),
            now_ms,
        )
        .await?;

        AuthRepository::find_auth_identity(store, &auth_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_identity".to_string(),
                id: auth_id.to_string(),
            })
    }

    pub async fn retrieve_auth_identity(
        store: &dyn SqlStore,
        id: &AuthIdentityId,
    ) -> Result<AuthIdentityDto, EngineError> {
        AuthRepository::find_auth_identity(store, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "auth_identity".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_and_count_auth_identities(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListAuthFilter,
    ) -> Result<PaginatedResponse<AuthIdentityDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = filter.bounds()?;
        let mut clauses = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();
        if !filter.with_deleted {
            clauses.push("deleted_at_ms IS NULL".to_string());
        }
        let is_platform_admin = matches!(ctx.actor, Actor::PlatformAdmin { .. });
        let mut pi_sub = Vec::new();
        if !is_platform_admin {
            pi_sub.push("pi.tenant_scope = ?".to_string());
            params.push(TenantScope::Shop(ctx.shop_id.clone()).as_db_str().into());
        }
        if let Some(ref p) = filter.provider {
            pi_sub.push("pi.provider = ?".to_string());
            params.push(p.trim().to_ascii_lowercase().into());
        }
        if let Some(ref e) = filter.entity_id {
            pi_sub.push("pi.entity_id = ?".to_string());
            params.push(e.trim().into());
        }
        if !pi_sub.is_empty() {
            let del_pi = if filter.with_deleted { "" } else { " AND pi.deleted_at_ms IS NULL" };
            clauses.push(format!(
                "EXISTS (SELECT 1 FROM provider_identities pi WHERE pi.auth_identity_id = auth_identities.id{del_pi} AND {})",
                pi_sub.join(" AND ")
            ));
        }
        let where_sql = if clauses.is_empty() {
            "1=1".to_string()
        } else {
            clauses.join(" AND ")
        };

        let count_sql = format!("SELECT COUNT(*) AS cnt FROM auth_identities WHERE {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total_i64 = count_row
            .as_ref()
            .map(|r| row_i64(r, "cnt"))
            .transpose()?
            .unwrap_or(0);
        let total = u64::try_from(total_i64.max(0)).unwrap_or(0);

        let list_sql = format!(
            "SELECT id, app_metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             FROM auth_identities WHERE {where_sql}
             ORDER BY created_at_ms DESC, id DESC LIMIT ? OFFSET ?"
        );
        params.push(i64::from(limit).into());
        params.push(i64::try_from(offset).unwrap_or(i64::MAX).into());
        let rows = store.query_all(&list_sql, params).await?.rows;

        let mut ids = Vec::with_capacity(rows.len());
        for row in &rows {
            ids.push(row_typed_id::<storeos_kernel::types::ids::AuthIdentityTag>(
                row, "id",
            )?);
        }
        let grouped =
            AuthRepository::load_provider_identities_for_auth_ids(store, &ids, filter.with_deleted)
                .await?;
        let mut items = Vec::with_capacity(rows.len());
        for (row, id) in rows.iter().zip(ids) {
            let providers = grouped.get(&id).cloned().unwrap_or_default();
            items.push(AuthIdentityDto {
                id,
                app_metadata: row_json_map(row, "app_metadata_json")?,
                provider_identities: providers,
                created_at_ms: row_i64(row, "created_at_ms")?,
                updated_at_ms: row_i64(row, "updated_at_ms")?,
                deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
            });
        }
        Ok(PaginatedResponse {
            items,
            count: total,
            offset,
            limit,
            next_cursor: None,
        })
    }

    pub async fn update_auth_identity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &AuthIdentityId,
        req: UpdateAuthIdentityInput,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        let current = Self::retrieve_auth_identity(store, id).await?;
        if !matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            let expected_scope = TenantScope::Shop(ctx.shop_id.clone());
            let in_shop = current
                .provider_identities
                .iter()
                .any(|pi| pi.tenant_scope == expected_scope);
            if !in_shop {
                return Err(EngineError::Forbidden {
                    resource: "auth_identity".to_string(),
                    operation: "cross_tenant_update".to_string(),
                });
            }
        }
        let next_meta = req.app_metadata.unwrap_or(current.app_metadata);
        let meta_json = encode_safe_map(&next_meta)?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE auth_identities SET app_metadata_json = ?, updated_at_ms = ?
                 WHERE id = ? AND deleted_at_ms IS NULL",
                vec![meta_json.into(), now_ms.into(), id.into()],
            )],
            OutboxMutation::named(
                "auth.identity.updated",
                serde_json::json!({ "auth_identity_id": id }),
            ),
            now_ms,
        )
        .await?;
        Self::retrieve_auth_identity(store, id).await
    }

    /// Associates or unlinks `{actor_type}_id` in `app_metadata` safely without silent overwrite.
    pub async fn set_auth_app_metadata(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &AuthIdentityId,
        actor_type: &str,
        value: Option<&str>,
        now_ms: i64,
    ) -> Result<AuthIdentityDto, EngineError> {
        let clean_actor = require_non_empty(actor_type, "INVALID_ACTOR_TYPE", "Actor type", 32)?
            .to_ascii_lowercase();
        let key = format!("{clean_actor}_id");
        let mut current = Self::retrieve_auth_identity(store, id).await?;
        if let Some(new_val) = value.map(str::trim).filter(|s| !s.is_empty()) {
            if current
                .app_metadata
                .get(&key)
                .is_some_and(|v| !v.is_null())
            {
                return Err(EngineError::Conflict {
                    message: format!("Key '{key}' already exists in auth_identity app_metadata"),
                });
            }
            current
                .app_metadata
                .insert(key, Value::String(new_val.to_string()));
        } else {
            current.app_metadata.remove(&key);
        }
        Self::update_auth_identity(
            store,
            sink,
            ctx,
            id,
            UpdateAuthIdentityInput {
                app_metadata: Some(current.app_metadata),
            },
            now_ms,
        )
        .await
    }

    pub async fn update_provider_identity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProviderIdentityId,
        req: UpdateProviderIdentityInput,
        now_ms: i64,
    ) -> Result<ProviderIdentityDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "update")?;
        Self::update_provider_identity_inner(store, sink, ctx, id, req, now_ms, false).await
    }

    pub(crate) async fn update_provider_identity_oauth(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProviderIdentityId,
        req: UpdateProviderIdentityInput,
        now_ms: i64,
    ) -> Result<ProviderIdentityDto, EngineError> {
        storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
        Self::update_provider_identity_inner(store, sink, ctx, id, req, now_ms, true).await
    }

    async fn update_provider_identity_inner(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProviderIdentityId,
        req: UpdateProviderIdentityInput,
        now_ms: i64,
        oauth_only: bool,
    ) -> Result<ProviderIdentityDto, EngineError> {
        let current = AuthRepository::find_provider_identity_by_id(store, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "provider_identity".to_string(),
                id: id.to_string(),
            })?;
        if oauth_only && current.provider == "emailpass" {
            return Err(EngineError::Forbidden {
                resource: "provider_identity".to_string(),
                operation: "oauth_cannot_mutate_emailpass".to_string(),
            });
        }
        if let TenantScope::Shop(ref owner_shop) = current.tenant_scope
            && owner_shop != &ctx.shop_id
            && !matches!(ctx.actor, Actor::PlatformAdmin { .. })
        {
            return Err(EngineError::Forbidden {
                resource: "provider_identity".to_string(),
                operation: "cross_tenant_provider_identity_blocked".to_string(),
            });
        }
        let next_entity = match req.entity_id {
            Some(ref e) => require_non_empty(e, "INVALID_ENTITY_ID", "Auth entity_id", 256)?,
            None => current.entity_id,
        };
        let next_user_meta = encode_safe_map(&req.user_metadata.unwrap_or(current.user_metadata))?;
        let next_prov_meta =
            encode_safe_map(&req.provider_metadata.unwrap_or(current.provider_metadata))?;

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE provider_identities
                 SET entity_id = ?, user_metadata_json = ?, provider_metadata_json = ?, updated_at_ms = ?
                 WHERE id = ? AND deleted_at_ms IS NULL",
                vec![
                    next_entity.into(),
                    next_user_meta.into(),
                    next_prov_meta.into(),
                    now_ms.into(),
                    id.into(),
                ],
            )],
            OutboxMutation::named(
                "auth.provider_identity.updated",
                serde_json::json!({ "provider_identity_id": id }),
            ),
            now_ms,
        )
        .await?;
        AuthRepository::find_provider_identity_by_id(store, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "provider_identity".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_provider_identities(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListAuthFilter,
    ) -> Result<Vec<ProviderIdentityDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "user", "read")?;
        let (limit, offset) = filter.bounds()?;
        let mut clauses = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();
        if !matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            clauses.push("tenant_scope = ?".to_string());
            params.push(TenantScope::Shop(ctx.shop_id.clone()).as_db_str().into());
        }
        if !filter.with_deleted {
            clauses.push("deleted_at_ms IS NULL".to_string());
        }
        if let Some(ref p) = filter.provider {
            clauses.push("provider = ?".to_string());
            params.push(p.trim().to_ascii_lowercase().into());
        }
        if let Some(ref e) = filter.entity_id {
            clauses.push("entity_id = ?".to_string());
            params.push(e.trim().into());
        }
        let where_sql = if clauses.is_empty() {
            "1=1".to_string()
        } else {
            clauses.join(" AND ")
        };
        let sql = format!(
            "SELECT id, auth_identity_id, tenant_scope, provider, entity_id,
                    user_metadata_json, provider_metadata_json, password_updated_at_ms,
                    is_email_verified, is_phone_verified, failed_attempts, locked_until_ms,
                    last_login_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
             FROM provider_identities WHERE {where_sql}
             ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
        );
        params.push(i64::from(limit).into());
        params.push(i64::try_from(offset).unwrap_or(i64::MAX).into());
        let res = store.query_all(&sql, params).await?;
        res.rows.iter().map(decode_provider_identity_row).collect()
    }

    pub async fn delete_auth_identity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &AuthIdentityId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "user", "delete")?;
        let stmts = AuthRepository::cascade_soft_delete_stmts(id, now_ms);
        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "auth.identity.deleted",
                serde_json::json!({ "auth_identity_id": id }),
            ),
            now_ms,
        )
        .await?;
        if results.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "auth_identity".to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub async fn load_actor_membership_state(
        store: &dyn SqlStore,
        shop_id: &storeos_kernel::types::ShopId,
        user_id: &storeos_kernel::types::UserId,
    ) -> Result<Option<(bool, i64, Option<u8>, Option<u8>, HashMap<String, Value>)>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT is_active, token_version, allowed_shift_start_ist, allowed_shift_end_ist
                 FROM shop_memberships WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), user_id.into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let is_active = storeos_mod_common::row_bool(&row, "is_active")?;
        let token_ver = row_i64(&row, "token_version")?;
        let s_start = row_opt_i64(&row, "allowed_shift_start_ist")
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&v| v <= 23);
        let s_end = row_opt_i64(&row, "allowed_shift_end_ist")
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&v| v <= 23);
        Ok(Some((is_active, token_ver, s_start, s_end, HashMap::new())))
    }
}
