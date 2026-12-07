//! D1-safe batch queries, role-hierarchy cycle checks, and strict decoders for `storeos-rbac`.

use crate::models::RbacPolicyDto;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::query::GraphQueryPlanner;
use storeos_kernel::types::{EngineError, RbacPolicyId, RoleId, ShopId};
use storeos_mod_common::{row_i64, row_json_map, row_opt_str, row_str, row_typed_id};

pub struct RbacRepository;

impl RbacRepository {
    /// Loads and verifies every requested `RbacPolicyId` exists inside `shop_id` (non-deleted).
    pub async fn load_policies_by_ids(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        policy_ids: &[RbacPolicyId],
    ) -> Result<Vec<RbacPolicyDto>, EngineError> {
        if policy_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut dedup = Vec::with_capacity(policy_ids.len());
        let mut seen = HashSet::with_capacity(policy_ids.len());
        for pid in policy_ids {
            if seen.insert(pid.clone()) {
                dedup.push(pid.as_str().to_string());
            }
        }

        let mut policies = Vec::with_capacity(dedup.len());
        let mut found_ids = HashSet::with_capacity(dedup.len());
        for chunk in dedup.chunks(85) {
            for batch in GraphQueryPlanner::chunk_ids_for_in_query(chunk) {
                if batch.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; batch.len()].join(",");
                let sql = format!(
                    "SELECT id, shop_id, perm_key, resource, operation, name, description, metadata_json, created_at_ms
                     FROM rbac_policies WHERE shop_id = ? AND id IN ({placeholders}) AND deleted_at_ms IS NULL"
                );
                let mut params: Vec<SqlValue> = Vec::with_capacity(1 + batch.len());
                params.push(shop_id.into());
                for id in batch {
                    params.push(id.into());
                }
                let res = store.query_all(&sql, params).await?;
                for row in &res.rows {
                    let dto = decode_policy_row(row)?;
                    found_ids.insert(dto.id.clone());
                    policies.push(dto);
                }
            }
        }

        for pid in policy_ids {
            if !found_ids.contains(pid) {
                return Err(EngineError::NotFound {
                    entity: "rbac_policy".to_string(),
                    id: pid.to_string(),
                });
            }
        }
        Ok(policies)
    }

    pub async fn list_policies_for_roles(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        role_ids: &[RoleId],
    ) -> Result<HashMap<RoleId, Vec<RbacPolicyDto>>, EngineError> {
        if role_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut map: HashMap<RoleId, Vec<RbacPolicyDto>> = HashMap::with_capacity(role_ids.len());
        let raw_ids: Vec<String> = role_ids.iter().map(|id| id.as_str().to_string()).collect();

        for chunk in raw_ids.chunks(85) {
            for batch in GraphQueryPlanner::chunk_ids_for_in_query(chunk) {
                if batch.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; batch.len()].join(",");
                let sql = format!(
                    "SELECT DISTINCT rp.role_id AS role_id, p.id, p.shop_id, p.perm_key, p.resource, p.operation, p.name, p.description, p.metadata_json, p.created_at_ms
                     FROM rbac_policies p
                     INNER JOIN rbac_role_policies rp ON rp.policy_id = p.id AND rp.shop_id = p.shop_id
                     INNER JOIN rbac_roles r ON r.id = rp.role_id AND r.shop_id = rp.shop_id
                     WHERE p.shop_id = ? AND rp.role_id IN ({placeholders})
                       AND r.deleted_at_ms IS NULL AND p.deleted_at_ms IS NULL AND rp.deleted_at_ms IS NULL
                     ORDER BY p.resource ASC, p.operation ASC, p.perm_key ASC"
                );
                let mut params: Vec<SqlValue> = Vec::with_capacity(1 + batch.len());
                params.push(shop_id.into());
                for id in batch {
                    params.push(id.into());
                }
                let res = store.query_all(&sql, params).await?;
                for row in &res.rows {
                    let rid: RoleId = row_typed_id(row, "role_id")?;
                    let dto = decode_policy_row(row)?;
                    map.entry(rid).or_default().push(dto);
                }
            }
        }
        Ok(map)
    }

    pub async fn list_parents_for_roles(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        role_ids: &[RoleId],
    ) -> Result<HashMap<RoleId, Vec<RoleId>>, EngineError> {
        if role_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut map: HashMap<RoleId, Vec<RoleId>> = HashMap::with_capacity(role_ids.len());
        let raw_ids: Vec<String> = role_ids.iter().map(|id| id.as_str().to_string()).collect();

        for chunk in raw_ids.chunks(85) {
            for batch in GraphQueryPlanner::chunk_ids_for_in_query(chunk) {
                if batch.is_empty() {
                    continue;
                }
                let placeholders = vec!["?"; batch.len()].join(",");
                let sql = format!(
                    "SELECT role_id, parent_role_id FROM rbac_role_parents
                     WHERE shop_id = ? AND role_id IN ({placeholders}) AND deleted_at_ms IS NULL
                     ORDER BY parent_role_id ASC"
                );
                let mut params: Vec<SqlValue> = Vec::with_capacity(1 + batch.len());
                params.push(shop_id.into());
                for id in batch {
                    params.push(id.into());
                }
                let res = store.query_all(&sql, params).await?;
                for row in &res.rows {
                    let rid: RoleId = row_typed_id(row, "role_id")?;
                    let pid: RoleId = row_typed_id(row, "parent_role_id")?;
                    map.entry(rid).or_default().push(pid);
                }
            }
        }
        Ok(map)
    }

    /// Validates that every parent role exists & is active in `shop_id` and creates zero cycles.
    pub async fn ensure_parents_valid_and_acyclic(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        role_id: &RoleId,
        parent_ids: &[RoleId],
    ) -> Result<Vec<String>, EngineError> {
        if parent_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut effective_keys = Vec::new();
        let mut seen_keys = HashSet::new();

        for pid in parent_ids {
            if pid == role_id {
                return Err(EngineError::Validation {
                    code: "ROLE_CYCLE_DETECTED",
                    message: "Role cannot inherit from itself".to_string(),
                });
            }
            let keys = Self::load_role_effective_keys(store, shop_id, pid).await?;
            for k in keys {
                if seen_keys.insert(k.clone()) {
                    effective_keys.push(k);
                }
            }
            if Self::has_ancestor(store, shop_id, pid, role_id).await? {
                return Err(EngineError::Validation {
                    code: "ROLE_CYCLE_DETECTED",
                    message: format!("Cyclic role inheritance involving parent role '{pid}'"),
                });
            }
        }
        Ok(effective_keys)
    }

    /// Returns effective permission keys of `role_id` + all active ancestor roles (fail-closed if inactive/missing).
    pub async fn load_role_effective_keys(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        role_id: &RoleId,
    ) -> Result<Vec<String>, EngineError> {
        let active_row = store
            .query_one_opt(
                "SELECT id FROM rbac_roles WHERE shop_id = ? AND id = ? AND is_active = 1 AND deleted_at_ms IS NULL",
                vec![shop_id.into(), role_id.into()],
            )
            .await?;
        if active_row.is_none() {
            return Err(EngineError::NotFound {
                entity: "rbac_role".to_string(),
                id: role_id.to_string(),
            });
        }

        let res = store
            .query_all(
                "WITH RECURSIVE role_tree(rid) AS (
                    SELECT ?
                    UNION
                    SELECT p.parent_role_id FROM rbac_role_parents p
                    INNER JOIN role_tree rt ON rt.rid = p.role_id
                    INNER JOIN rbac_roles r ON r.id = p.parent_role_id AND r.shop_id = p.shop_id
                    WHERE p.shop_id = ? AND p.deleted_at_ms IS NULL AND r.deleted_at_ms IS NULL AND r.is_active = 1
                 )
                 SELECT DISTINCT pol.perm_key AS perm_key
                 FROM role_tree rt
                 INNER JOIN rbac_role_policies rp ON rp.role_id = rt.rid AND rp.shop_id = ? AND rp.deleted_at_ms IS NULL
                 INNER JOIN rbac_policies pol ON pol.id = rp.policy_id AND pol.shop_id = rp.shop_id AND pol.deleted_at_ms IS NULL
                 ORDER BY pol.perm_key ASC",
                vec![role_id.into(), shop_id.into(), shop_id.into()],
            )
            .await?;
        let mut keys = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            keys.push(row_str(row, "perm_key")?);
        }
        Ok(keys)
    }

    pub async fn load_effective_permissions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        reference: &str,
        reference_id: &str,
    ) -> Result<Vec<String>, EngineError> {
        let res = store
            .query_all(
                "WITH RECURSIVE assigned_tree(rid) AS (
                    SELECT a.role_id FROM rbac_role_assignments a
                    INNER JOIN rbac_roles r ON r.id = a.role_id AND r.shop_id = a.shop_id
                    WHERE a.shop_id = ? AND a.reference = ? AND a.reference_id = ?
                      AND a.deleted_at_ms IS NULL AND r.deleted_at_ms IS NULL AND r.is_active = 1
                    UNION
                    SELECT p.parent_role_id FROM rbac_role_parents p
                    INNER JOIN assigned_tree at ON at.rid = p.role_id
                    INNER JOIN rbac_roles pr ON pr.id = p.parent_role_id AND pr.shop_id = p.shop_id
                    WHERE p.shop_id = ? AND p.deleted_at_ms IS NULL AND pr.deleted_at_ms IS NULL AND pr.is_active = 1
                 )
                 SELECT DISTINCT pol.perm_key AS perm_key
                 FROM assigned_tree t
                 INNER JOIN rbac_role_policies rp ON rp.role_id = t.rid AND rp.shop_id = ? AND rp.deleted_at_ms IS NULL
                 INNER JOIN rbac_policies pol ON pol.id = rp.policy_id AND pol.shop_id = rp.shop_id AND pol.deleted_at_ms IS NULL
                 ORDER BY pol.perm_key ASC",
                vec![
                    shop_id.into(),
                    reference.into(),
                    reference_id.into(),
                    shop_id.into(),
                    shop_id.into(),
                ],
            )
            .await?;

        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(row_str(row, "perm_key")?);
        }
        Ok(out)
    }

    async fn has_ancestor(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        start_role: &RoleId,
        target_ancestor: &RoleId,
    ) -> Result<bool, EngineError> {
        let mut visited: HashSet<RoleId> = HashSet::new();
        let mut queue: VecDeque<RoleId> = VecDeque::new();
        queue.push_back(start_role.clone());

        while let Some(curr) = queue.pop_front() {
            if !visited.insert(curr.clone()) {
                continue;
            }
            if &curr == target_ancestor {
                return Ok(true);
            }
            let parents = Self::list_parents_for_roles(store, shop_id, &[curr]).await?;
            for parent in parents.into_values().flatten() {
                if !visited.contains(&parent) {
                    queue.push_back(parent);
                }
            }
        }
        Ok(false)
    }
}

pub(crate) fn decode_policy_row(row: &Map<String, Value>) -> Result<RbacPolicyDto, EngineError> {
    Ok(RbacPolicyDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        key: row_str(row, "perm_key")?,
        resource: row_str(row, "resource")?,
        operation: row_str(row, "operation")?,
        name: row_opt_str(row, "name"),
        description: row_opt_str(row, "description"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub(crate) fn clean_opt_text(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(crate) fn opt_text(val: &Option<String>) -> SqlValue {
    match val {
        Some(s) => SqlValue::Text(s.clone()),
        None => SqlValue::Null,
    }
}
