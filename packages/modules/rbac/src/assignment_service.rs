//! Anti-escalation `RbacRoleAssignment` operations (assign, list, unassign).

use crate::models::{
    ActorAuthzConfig, ActorGranteeRef, AssignRoleInput, RbacRoleAssignmentDto,
    RoleAssignmentFilter,
};
use crate::repository::{clean_opt_text, opt_text, RbacRepository};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::rbac::enforce_subset_privilege;
use storeos_kernel::types::{
    EngineError, PageSize, PaginatedResponse, RbacRoleAssignmentId, RequestContext, ShopId,
    MAX_OFFSET,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, row_opt_str, row_str,
    row_typed_id, OutboxMutation,
};

pub struct RbacAssignmentService;

impl RbacAssignmentService {
    pub async fn assign_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AssignRoleInput,
        now_ms: i64,
    ) -> Result<RbacRoleAssignmentId, EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role_assignment", "create")?;
        let effective_keys =
            RbacRepository::load_role_effective_keys(store, &ctx.shop_id, &req.role_id).await?;
        enforce_subset_privilege(ctx, &effective_keys)?;

        let ref_clean =
            require_non_empty(&req.reference, "INVALID_ASSIGN_REF", "Reference", 32)?
                .to_ascii_lowercase();
        let ref_id =
            require_non_empty(&req.reference_id, "INVALID_ASSIGN_ID", "Reference ID", 64)?;
        let scope = clean_opt_text(req.scope.as_deref());
        let scope_id = clean_opt_text(req.scope_id.as_deref());
        if scope.is_some() != scope_id.is_some() {
            return Err(EngineError::Validation {
                code: "INCOMPLETE_ASSIGN_SCOPE",
                message: "Both scope and scope_id must be provided together".to_string(),
            });
        }
        let conflict_target = if scope.is_some() {
            "ON CONFLICT(shop_id, role_id, scope, scope_id, reference, reference_id) WHERE scope IS NOT NULL AND deleted_at_ms IS NULL DO NOTHING"
        } else {
            "ON CONFLICT(shop_id, role_id, reference, reference_id) WHERE scope IS NULL AND scope_id IS NULL AND deleted_at_ms IS NULL DO NOTHING"
        };
        let insert_sql = format!(
            "INSERT INTO rbac_role_assignments (id, shop_id, role_id, reference, reference_id, scope, scope_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL) {conflict_target}"
        );
        let aid = RbacRoleAssignmentId::new();

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                insert_sql,
                vec![
                    (&aid).into(),
                    (&ctx.shop_id).into(),
                    (&req.role_id).into(),
                    ref_clean.clone().into(),
                    ref_id.clone().into(),
                    opt_text(&scope),
                    opt_text(&scope_id),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "rbac.role.assigned",
                serde_json::json!({
                    "role_id": req.role_id,
                    "reference": ref_clean,
                    "reference_id": ref_id
                }),
            ),
            now_ms,
        )
        .await?;
        Ok(aid)
    }

    pub async fn list_role_assignments(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RoleAssignmentFilter,
    ) -> Result<Vec<RbacRoleAssignmentDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "rbac_role_assignment", "read")?;
        if filter.skip > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
            });
        }
        let limit = match filter.take {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let mut clauses = vec!["shop_id = ?", "deleted_at_ms IS NULL"];
        let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];

        if let Some(ref rid) = filter.role_id {
            clauses.push("role_id = ?");
            params.push(rid.into());
        }
        if let Some(ref rf) = filter.reference {
            clauses.push("reference = ?");
            params.push(rf.trim().to_ascii_lowercase().into());
        }
        if let Some(ref rf_id) = filter.reference_id {
            clauses.push("reference_id = ?");
            params.push(rf_id.trim().into());
        }
        params.push(i64::from(limit.get()).into());
        params.push(
            i64::try_from(filter.skip)
                .map_err(|_| EngineError::MathOverflow)?
                .into(),
        );
        let sql = format!(
            "SELECT id, shop_id, role_id, reference, reference_id, scope, scope_id, created_at_ms
             FROM rbac_role_assignments WHERE {} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?",
            clauses.join(" AND ")
        );
        let res = store.query_all(&sql, params).await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(RbacRoleAssignmentDto {
                id: row_typed_id(row, "id")?,
                shop_id: row_typed_id(row, "shop_id")?,
                role_id: row_typed_id(row, "role_id")?,
                reference: row_str(row, "reference")?,
                reference_id: row_str(row, "reference_id")?,
                scope: row_opt_str(row, "scope"),
                scope_id: row_opt_str(row, "scope_id"),
                created_at_ms: row_i64(row, "created_at_ms")?,
            });
        }
        Ok(out)
    }

    pub async fn list_and_count_role_assignments(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RoleAssignmentFilter,
    ) -> Result<PaginatedResponse<RbacRoleAssignmentDto>, EngineError> {
        let limit_opt = filter.take;
        let skip_val = filter.skip;
        let items = Self::list_role_assignments(store, ctx, filter.clone()).await?;
        let page = match limit_opt {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let mut clauses = vec!["shop_id = ?", "deleted_at_ms IS NULL"];
        let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];
        if let Some(ref rid) = filter.role_id {
            clauses.push("role_id = ?");
            params.push(rid.into());
        }
        if let Some(ref rf) = filter.reference {
            clauses.push("reference = ?");
            params.push(rf.trim().to_ascii_lowercase().into());
        }
        if let Some(ref rf_id) = filter.reference_id {
            clauses.push("reference_id = ?");
            params.push(rf_id.trim().into());
        }
        let sql = format!(
            "SELECT COUNT(*) AS cnt FROM rbac_role_assignments WHERE {}",
            clauses.join(" AND ")
        );
        let row = store.query_one_opt(&sql, params).await?;
        let count = match row {
            Some(r) => u64::try_from(row_i64(&r, "cnt")?)
                .map_err(|_| EngineError::MathOverflow)?,
            None => 0,
        };
        Ok(PaginatedResponse {
            items,
            count,
            offset: skip_val,
            limit: page.get(),
            next_cursor: None,
        })
    }

    /// Resolves authorization grantee config per actor type (`user`, `api_key`, etc.).
    pub fn retrieve_actor_authz_config(actor_type: &str) -> Option<ActorAuthzConfig> {
        match actor_type.trim().to_ascii_lowercase().as_str() {
            "user" => Some(ActorAuthzConfig {
                actor_entity: "user".to_string(),
                grantees: vec![ActorGranteeRef {
                    entity: "user".to_string(),
                    path: "id".to_string(),
                }],
            }),
            "api_key" | "api-key" => Some(ActorAuthzConfig {
                actor_entity: "api_key".to_string(),
                grantees: vec![ActorGranteeRef {
                    entity: "user".to_string(),
                    path: "created_by".to_string(),
                }],
            }),
            _ => None,
        }
    }

    /// Resolves effective permissions for `actor_type` + `actor_id`, merging configured grantee
    /// permissions (e.g., `api_key` inheriting its `created_by` user's RBAC assignments).
    pub async fn load_actor_effective_permissions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        actor_type: &str,
        actor_id: &str,
        created_by_user_id: Option<&str>,
    ) -> Result<Vec<String>, EngineError> {
        let norm_actor = actor_type.trim().to_ascii_lowercase();
        let mut merged = Vec::new();
        let mut seen = HashSet::new();

        for k in RbacRepository::load_effective_permissions(store, shop_id, &norm_actor, actor_id)
            .await?
        {
            if seen.insert(k.clone()) {
                merged.push(k);
            }
        }
        if let Some(cfg) = Self::retrieve_actor_authz_config(&norm_actor)
            && cfg.grantees.iter().any(|g| g.entity == "user")
            && let Some(uid) = created_by_user_id.map(str::trim).filter(|s| !s.is_empty())
        {
            let (grantee_type, grantee_id) = match uid.strip_prefix("api_key:").map(str::trim) {
                Some(parent_key_id) if !parent_key_id.is_empty() => ("api_key", parent_key_id),
                _ => ("user", uid),
            };
            for k in RbacRepository::load_effective_permissions(store, shop_id, grantee_type, grantee_id)
                .await?
            {
                if seen.insert(k.clone()) {
                    merged.push(k);
                }
            }
        }
        Ok(merged)
    }

    pub async fn unassign_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        assignment_id: &RbacRoleAssignmentId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "rbac_role_assignment", "delete")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE rbac_role_assignments SET deleted_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), assignment_id.into()],
            )],
            OutboxMutation::named(
                "rbac.role.unassigned",
                serde_json::json!({ "assignment_id": assignment_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "rbac_role_assignment".to_string(),
                id: assignment_id.to_string(),
            });
        }
        Ok(())
    }
}
