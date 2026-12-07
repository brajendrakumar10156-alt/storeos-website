//! Self-healing boot policy sync + CRUD for `rbac_policies`.

use crate::models::{CreateRbacPolicyInput, RbacPolicyDto};
use crate::presets::core_policy_definitions;
use crate::repository::{clean_opt_text, decode_policy_row, opt_text};
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::EventSink;
use storeos_kernel::rbac::validate_policy_permission_key;
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, PageSize, PaginatedResponse, RbacPolicyId,
    RequestContext, MAX_OFFSET,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, require_non_empty, OutboxMutation,
};

pub struct RbacPolicyService;

impl RbacPolicyService {
    /// Idempotent self-healing seed of `(CORE_POLICY_RESOURCES x 4)` chunked `<= 100` D1 statements.
    /// Restores soft-deleted core policies first so boot sync stays self-healing.
    pub async fn sync_core_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "rbac_policy", "sync")?;
        let defs = core_policy_definitions();
        let all_keys: Vec<String> = defs.iter().map(|(k, _, _, _)| k.clone()).collect();
        for chunk in all_keys.chunks(85) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let restore_sql = format!(
                "UPDATE rbac_policies SET deleted_at_ms = NULL
                 WHERE shop_id = ? AND perm_key IN ({placeholders}) AND deleted_at_ms IS NOT NULL"
            );
            let mut params = Vec::with_capacity(1 + chunk.len());
            params.push((&ctx.shop_id).into());
            for key in chunk {
                params.push(key.into());
            }
            store
                .exec_batch_atomic(vec![SqlStmt::new(restore_sql, params)])
                .await?;
        }

        let mut stmts = Vec::with_capacity(defs.len());

        for (key, res, op, name) in defs {
            let pid = RbacPolicyId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO rbac_policies (id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, NULL, '{}', ?, NULL)
                 ON CONFLICT(shop_id, perm_key) WHERE deleted_at_ms IS NULL DO UPDATE SET name = excluded.name",
                vec![
                    (&pid).into(),
                    (&ctx.shop_id).into(),
                    key.into(),
                    res.into(),
                    op.into(),
                    name.into(),
                    now_ms.into(),
                ],
            ));
        }

        let synced = stmts.len();
        for chunk in stmts.chunks(MAX_D1_BATCH_STATEMENTS) {
            store.exec_batch_atomic(chunk.to_vec()).await?;
        }
        Ok(synced)
    }

    /// Boot initializer: idempotently provisions the tenant's
    /// Super Admin owner role + wildcard policy inside `rbac_roles` / `rbac_policies`.
    pub async fn seed_owner_super_admin_role(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<(storeos_kernel::types::RoleId, RbacPolicyId), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "rbac_role", "create")?;
        let role_id = storeos_kernel::types::RoleId::new();
        let policy_id = RbacPolicyId::new();
        let link_id = storeos_kernel::types::UlidId::new();
        store
            .exec_batch_atomic(vec![
                SqlStmt::new(
                    "INSERT INTO rbac_roles (id, shop_id, name, description, is_active, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                     VALUES (?, ?, 'super-admin', 'Super admin role with full access inside store', 1, '{}', 1, ?, ?, NULL)
                     ON CONFLICT(shop_id, name) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![(&role_id).into(), (&ctx.shop_id).into(), now_ms.into(), now_ms.into()],
                ),
                SqlStmt::new(
                    "INSERT INTO rbac_policies (id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms, deleted_at_ms)
                     VALUES (?, ?, '*:*', '*', '*', 'Super Admin', 'Full access to store resources and operations', '{}', ?, NULL)
                     ON CONFLICT(shop_id, perm_key) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![(&policy_id).into(), (&ctx.shop_id).into(), now_ms.into()],
                ),
                SqlStmt::new(
                    "INSERT INTO rbac_role_policies (id, shop_id, role_id, policy_id, created_at_ms, deleted_at_ms)
                     SELECT ?, ?, r.id, p.id, ?, NULL FROM rbac_roles r INNER JOIN rbac_policies p ON p.shop_id = r.shop_id
                     WHERE r.shop_id = ? AND r.name = 'super-admin' AND r.deleted_at_ms IS NULL AND p.perm_key = '*:*' AND p.deleted_at_ms IS NULL
                     ON CONFLICT(shop_id, role_id, policy_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![(&link_id).into(), (&ctx.shop_id).into(), now_ms.into(), (&ctx.shop_id).into()],
                ),
            ])
            .await?;
        Ok((role_id, policy_id))
    }

    pub async fn create_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRbacPolicyInput,
        now_ms: i64,
    ) -> Result<RbacPolicyDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "rbac_policy", "create")?;
        let key = validate_policy_permission_key(&req.resource, &req.operation)?;
        let res_clean = req.resource.trim().to_ascii_lowercase();
        let op_clean = req.operation.trim().to_ascii_lowercase();
        let name = req
            .name
            .as_deref()
            .map(|n| require_non_empty(n, "INVALID_POLICY_NAME", "Policy name", 80))
            .transpose()?;
        let desc = clean_opt_text(req.description.as_deref());
        let meta_val = Value::Object(req.metadata.clone());
        reject_pci_or_bank_json(&meta_val)?;
        let metadata_json = serde_json::to_string(&meta_val)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let id = RbacPolicyId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO rbac_policies (id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    key.clone().into(),
                    res_clean.clone().into(),
                    op_clean.clone().into(),
                    opt_text(&name),
                    opt_text(&desc),
                    metadata_json.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "rbac.policy.created",
                serde_json::json!({ "id": id, "key": key }),
            ),
            now_ms,
        )
        .await?;

        Ok(RbacPolicyDto {
            id,
            shop_id: ctx.shop_id.clone(),
            key,
            resource: res_clean,
            operation: op_clean,
            name,
            description: desc,
            metadata: req.metadata,
            created_at_ms: now_ms,
        })
    }

    pub async fn retrieve_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy_id: &RbacPolicyId,
    ) -> Result<RbacPolicyDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rbac_policy", "read")?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms
                 FROM rbac_policies WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), policy_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "rbac_policy".to_string(),
                id: policy_id.to_string(),
            })?;
        decode_policy_row(&row)
    }

    pub async fn list_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<Vec<RbacPolicyDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rbac_policy", "read")?;
        if offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
            });
        }
        let page = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::MAX,
        };
        let res = store
            .query_all(
                "SELECT id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms
                 FROM rbac_policies WHERE shop_id = ? AND deleted_at_ms IS NULL
                 ORDER BY resource ASC, operation ASC LIMIT ? OFFSET ?",
                vec![
                    (&ctx.shop_id).into(),
                    i64::from(page.get()).into(),
                    i64::try_from(offset)
                        .map_err(|_| EngineError::MathOverflow)?
                        .into(),
                ],
            )
            .await?;

        res.rows.iter().map(decode_policy_row).collect()
    }

    pub async fn list_and_count_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<PaginatedResponse<RbacPolicyDto>, EngineError> {
        let items = Self::list_policies(store, ctx, limit, offset).await?;
        let page = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::MAX,
        };
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM rbac_policies WHERE shop_id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        let count = match row {
            Some(r) => u64::try_from(storeos_mod_common::row_i64(&r, "cnt")?)
                .map_err(|_| EngineError::MathOverflow)?,
            None => 0,
        };
        Ok(PaginatedResponse {
            items,
            count,
            offset,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn delete_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy_id: &RbacPolicyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "rbac_policy", "delete")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE rbac_policies SET deleted_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), policy_id.into()],
                ),
                SqlStmt::new(
                    "UPDATE rbac_role_policies SET deleted_at_ms = ? WHERE shop_id = ? AND policy_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), policy_id.into()],
                ),
            ],
            OutboxMutation::named(
                "rbac.policy.deleted",
                serde_json::json!({ "id": policy_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "rbac_policy".to_string(),
                id: policy_id.to_string(),
            });
        }
        Ok(())
    }
}
