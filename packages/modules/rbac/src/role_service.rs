//! Anti-escalation `RbacRole` lifecycle: create, retrieve, list, update, policy links & soft delete.

use crate::models::{
    AttachPoliciesInput, CreateRbacRoleInput, RbacRoleDto, UpdateRbacRoleInput,
};
use crate::repository::{clean_opt_text, opt_text, RbacRepository};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::rbac::enforce_subset_privilege;
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, PageSize, PaginatedResponse, RbacPolicyId,
    RequestContext, RoleId, UlidId, MAX_OFFSET,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, row_bool, row_i64, row_json_map, row_opt_str,
    row_str, row_typed_id, sanitize_slug, OutboxMutation,
};

pub struct RbacRoleService;

impl RbacRoleService {
    pub async fn create_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRbacRoleInput,
        now_ms: i64,
    ) -> Result<RbacRoleDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role", "create")?;
        let name = sanitize_slug(&req.name, "INVALID_ROLE_NAME", 64)?;
        let desc = clean_opt_text(req.description.as_deref());
        let meta_val = Value::Object(req.metadata.clone());
        reject_pci_or_bank_json(&meta_val)?;
        let metadata_json = serde_json::to_string(&meta_val)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let policies =
            RbacRepository::load_policies_by_ids(store, &ctx.shop_id, &req.policy_ids).await?;
        let role_id = RoleId::new();
        let parent_keys = RbacRepository::ensure_parents_valid_and_acyclic(
            store,
            &ctx.shop_id,
            &role_id,
            &req.parent_role_ids,
        )
        .await?;

        let mut all_keys: Vec<String> = policies.iter().map(|p| p.key.clone()).collect();
        all_keys.extend(parent_keys);
        enforce_subset_privilege(ctx, &all_keys)?;

        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO rbac_roles (id, shop_id, name, description, is_active, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, 1, ?, 1, ?, ?, NULL)",
            vec![
                (&role_id).into(),
                (&ctx.shop_id).into(),
                name.clone().into(),
                opt_text(&desc),
                metadata_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for p in &policies {
            stmts.push(SqlStmt::new(
                "INSERT INTO rbac_role_policies (id, shop_id, role_id, policy_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(shop_id, role_id, policy_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                vec![
                    UlidId::new().into(),
                    (&ctx.shop_id).into(),
                    (&role_id).into(),
                    (&p.id).into(),
                    now_ms.into(),
                ],
            ));
        }
        for parent_id in &req.parent_role_ids {
            stmts.push(SqlStmt::new(
                "INSERT INTO rbac_role_parents (id, shop_id, role_id, parent_role_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(shop_id, role_id, parent_role_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                vec![
                    UlidId::new().into(),
                    (&ctx.shop_id).into(),
                    (&role_id).into(),
                    parent_id.into(),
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
                "rbac.role.created",
                serde_json::json!({ "role_id": role_id }),
            ),
            now_ms,
        )
        .await?;

        Ok(RbacRoleDto {
            id: role_id,
            shop_id: ctx.shop_id.clone(),
            name,
            description: desc,
            is_active: true,
            metadata: req.metadata,
            policies,
            parent_role_ids: req.parent_role_ids,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn retrieve_role(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        role_id: &RoleId,
    ) -> Result<RbacRoleDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rbac_role", "read")?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, name, description, is_active, metadata_json, version, created_at_ms, updated_at_ms
                 FROM rbac_roles WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), role_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "rbac_role".to_string(),
                id: role_id.to_string(),
            })?;
        hydrate_role_slice(store, ctx, &[row])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| EngineError::NotFound {
                entity: "rbac_role".to_string(),
                id: role_id.to_string(),
            })
    }

    pub async fn list_roles(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<Vec<RbacRoleDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rbac_role", "read")?;
        if offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
            });
        }
        let page = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let res = store
            .query_all(
                "SELECT id, shop_id, name, description, is_active, metadata_json, version, created_at_ms, updated_at_ms
                 FROM rbac_roles WHERE shop_id = ? AND deleted_at_ms IS NULL
                 ORDER BY name ASC LIMIT ? OFFSET ?",
                vec![
                    (&ctx.shop_id).into(),
                    i64::from(page.get()).into(),
                    i64::try_from(offset)
                        .map_err(|_| EngineError::MathOverflow)?
                        .into(),
                ],
            )
            .await?;

        hydrate_role_slice(store, ctx, &res.rows).await
    }

    pub async fn list_and_count_roles(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<PaginatedResponse<RbacRoleDto>, EngineError> {
        let items = Self::list_roles(store, ctx, limit, offset).await?;
        let page = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM rbac_roles WHERE shop_id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        let count = match row {
            Some(r) => u64::try_from(row_i64(&r, "cnt")?)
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

    pub async fn update_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        req: UpdateRbacRoleInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role", "update")?;
        let mut sets = vec!["version = version + 1", "updated_at_ms = ?"];
        let mut params: Vec<SqlValue> = vec![now_ms.into()];
        if let Some(ref name) = req.name {
            sets.push("name = ?");
            params.push(sanitize_slug(name, "INVALID_ROLE_NAME", 64)?.into());
        }
        if let Some(ref desc) = req.description {
            sets.push("description = ?");
            params.push(opt_text(&clean_opt_text(desc.as_deref())));
        }
        if let Some(active) = req.is_active {
            if active && (req.policy_ids.is_none() || req.parent_role_ids.is_none()) {
                let existing_keys =
                    RbacRepository::load_role_effective_keys(store, &ctx.shop_id, role_id).await?;
                enforce_subset_privilege(ctx, &existing_keys)?;
            }
            sets.push("is_active = ?");
            params.push(active.into());
        }
        if let Some(ref meta) = req.metadata {
            let meta_val = Value::Object(meta.clone());
            reject_pci_or_bank_json(&meta_val)?;
            let serialized = serde_json::to_string(&meta_val)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            sets.push("metadata_json = ?");
            params.push(serialized.into());
        }
        params.push((&ctx.shop_id).into());
        params.push(role_id.into());
        params.push(req.expected_version.into());

        let sql = format!(
            "UPDATE rbac_roles SET {} WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            sets.join(", ")
        );
        let mut stmts = vec![SqlStmt::new(sql, params)];

        if let Some(ref new_policy_ids) = req.policy_ids {
            let policies =
                RbacRepository::load_policies_by_ids(store, &ctx.shop_id, new_policy_ids).await?;
            let keys: Vec<String> = policies.iter().map(|p| p.key.clone()).collect();
            enforce_subset_privilege(ctx, &keys)?;
            stmts.push(SqlStmt::new(
                "UPDATE rbac_role_policies SET deleted_at_ms = ? WHERE shop_id = ? AND role_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), role_id.into()],
            ));
            for p in policies {
                stmts.push(SqlStmt::new(
                    "INSERT INTO rbac_role_policies (id, shop_id, role_id, policy_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)
                     ON CONFLICT(shop_id, role_id, policy_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![
                        UlidId::new().into(),
                        (&ctx.shop_id).into(),
                        role_id.into(),
                        (&p.id).into(),
                        now_ms.into(),
                    ],
                ));
            }
        }

        if let Some(ref new_parents) = req.parent_role_ids {
            let parent_keys = RbacRepository::ensure_parents_valid_and_acyclic(
                store,
                &ctx.shop_id,
                role_id,
                new_parents,
            )
            .await?;
            enforce_subset_privilege(ctx, &parent_keys)?;
            stmts.push(SqlStmt::new(
                "UPDATE rbac_role_parents SET deleted_at_ms = ? WHERE shop_id = ? AND role_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), role_id.into()],
            ));
            for pid in new_parents {
                stmts.push(SqlStmt::new(
                    "INSERT INTO rbac_role_parents (id, shop_id, role_id, parent_role_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)
                     ON CONFLICT(shop_id, role_id, parent_role_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![
                        UlidId::new().into(),
                        (&ctx.shop_id).into(),
                        role_id.into(),
                        pid.into(),
                        now_ms.into(),
                    ],
                ));
            }
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "rbac.role.updated",
                serde_json::json!({ "role_id": role_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Role not found or stale OCC version".to_string(),
            });
        }
        Ok(())
    }

    pub async fn attach_policies(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AttachPoliciesInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role", "update")?;
        if req.policy_ids.is_empty() {
            return Ok(());
        }
        let _ = RbacRepository::load_role_effective_keys(store, &ctx.shop_id, &req.role_id).await?;
        let policies =
            RbacRepository::load_policies_by_ids(store, &ctx.shop_id, &req.policy_ids).await?;
        let keys: Vec<String> = policies.iter().map(|p| p.key.clone()).collect();
        enforce_subset_privilege(ctx, &keys)?;

        let mut stmts = Vec::with_capacity(policies.len());
        for p in policies {
            stmts.push(SqlStmt::new(
                "INSERT INTO rbac_role_policies (id, shop_id, role_id, policy_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(shop_id, role_id, policy_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                vec![
                    UlidId::new().into(),
                    (&ctx.shop_id).into(),
                    (&req.role_id).into(),
                    (&p.id).into(),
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
                "rbac.role.policies_attached",
                serde_json::json!({ "role_id": req.role_id }),
            ),
            now_ms,
        )
        .await
        .map(|_| ())
    }

    pub async fn detach_policies(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        policy_ids: &[RbacPolicyId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role", "update")?;
        let stmts: Vec<SqlStmt> = policy_ids
            .iter()
            .map(|pid| {
                SqlStmt::new(
                    "UPDATE rbac_role_policies SET deleted_at_ms = ? WHERE shop_id = ? AND role_id = ? AND policy_id = ? AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        role_id.into(),
                        pid.into(),
                    ],
                )
            })
            .collect();
        if stmts.is_empty() {
            return Ok(());
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "rbac.role.policies_detached",
                serde_json::json!({ "role_id": role_id }),
            ),
            now_ms,
        )
        .await
        .map(|_| ())
    }

    pub async fn delete_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role", "delete")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new(
                    "UPDATE rbac_roles SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        role_id.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE rbac_role_policies SET deleted_at_ms = ? WHERE shop_id = ? AND role_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), role_id.into()],
                ),
                SqlStmt::new(
                    "UPDATE rbac_role_parents SET deleted_at_ms = ? WHERE shop_id = ? AND (role_id = ? OR parent_role_id = ?) AND deleted_at_ms IS NULL",
                    vec![
                        now_ms.into(),
                        (&ctx.shop_id).into(),
                        role_id.into(),
                        role_id.into(),
                    ],
                ),
                SqlStmt::new(
                    "UPDATE rbac_role_assignments SET deleted_at_ms = ? WHERE shop_id = ? AND role_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), role_id.into()],
                ),
            ],
            OutboxMutation::named(
                "rbac.role.deleted",
                serde_json::json!({ "role_id": role_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "rbac_role".to_string(),
                id: role_id.to_string(),
            });
        }
        Ok(())
    }
}

async fn hydrate_role_slice(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    rows: &[Map<String, Value>],
) -> Result<Vec<RbacRoleDto>, EngineError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut role_ids = Vec::with_capacity(rows.len());
    let mut roles = Vec::with_capacity(rows.len());
    for row in rows {
        let rid: RoleId = row_typed_id(row, "id")?;
        role_ids.push(rid.clone());
        roles.push(RbacRoleDto {
            id: rid,
            shop_id: row_typed_id(row, "shop_id")?,
            name: row_str(row, "name")?,
            description: row_opt_str(row, "description"),
            is_active: row_bool(row, "is_active")?,
            metadata: row_json_map(row, "metadata_json")?,
            policies: Vec::new(),
            parent_role_ids: Vec::new(),
            version: row_i64(row, "version")?,
            created_at_ms: row_i64(row, "created_at_ms")?,
            updated_at_ms: row_i64(row, "updated_at_ms")?,
        });
    }
    let mut policies_by_role =
        RbacRepository::list_policies_for_roles(store, &ctx.shop_id, &role_ids).await?;
    let mut parents_by_role =
        RbacRepository::list_parents_for_roles(store, &ctx.shop_id, &role_ids).await?;
    for role in &mut roles {
        role.policies = policies_by_role.remove(&role.id).unwrap_or_default();
        role.parent_role_ids = parents_by_role.remove(&role.id).unwrap_or_default();
    }
    Ok(roles)
}
