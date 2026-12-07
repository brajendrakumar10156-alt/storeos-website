//! Facade `RbacService` composing policy, role, and assignment services.

use crate::assignment_service::RbacAssignmentService;
use crate::models::{
    ActorAuthzConfig, AssignRoleInput, AttachPoliciesInput, CreateRbacPolicyInput,
    CreateRbacRoleInput, RbacPolicyDto, RbacRoleAssignmentDto, RbacRoleDto, RoleAssignmentFilter,
    UpdateRbacRoleInput,
};
use crate::policy_service::RbacPolicyService;
use crate::role_service::RbacRoleService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, RbacPolicyId, RbacRoleAssignmentId, RequestContext, RoleId,
    ShopId,
};

pub struct RbacService;

impl RbacService {
    pub async fn sync_core_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        RbacPolicyService::sync_core_policies(store, ctx, now_ms).await
    }

    pub async fn seed_owner_super_admin_role(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<(RoleId, RbacPolicyId), EngineError> {
        RbacPolicyService::seed_owner_super_admin_role(store, ctx, now_ms).await
    }

    pub async fn create_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRbacPolicyInput,
        now_ms: i64,
    ) -> Result<RbacPolicyDto, EngineError> {
        RbacPolicyService::create_policy(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy_id: &RbacPolicyId,
    ) -> Result<RbacPolicyDto, EngineError> {
        RbacPolicyService::retrieve_policy(store, ctx, policy_id).await
    }

    pub async fn list_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<Vec<RbacPolicyDto>, EngineError> {
        RbacPolicyService::list_policies(store, ctx, limit, offset).await
    }

    pub async fn list_and_count_policies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<PaginatedResponse<RbacPolicyDto>, EngineError> {
        RbacPolicyService::list_and_count_policies(store, ctx, limit, offset).await
    }

    pub async fn delete_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        policy_id: &RbacPolicyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacPolicyService::delete_policy(store, sink, ctx, policy_id, now_ms).await
    }

    pub async fn create_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateRbacRoleInput,
        now_ms: i64,
    ) -> Result<RbacRoleDto, EngineError> {
        RbacRoleService::create_role(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_role(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        role_id: &RoleId,
    ) -> Result<RbacRoleDto, EngineError> {
        RbacRoleService::retrieve_role(store, ctx, role_id).await
    }

    pub async fn list_roles(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<Vec<RbacRoleDto>, EngineError> {
        RbacRoleService::list_roles(store, ctx, limit, offset).await
    }

    pub async fn list_and_count_roles(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: Option<u32>,
        offset: u64,
    ) -> Result<PaginatedResponse<RbacRoleDto>, EngineError> {
        RbacRoleService::list_and_count_roles(store, ctx, limit, offset).await
    }

    pub async fn update_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        req: UpdateRbacRoleInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacRoleService::update_role(store, sink, ctx, role_id, req, now_ms).await
    }

    pub async fn attach_policies(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AttachPoliciesInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacRoleService::attach_policies(store, sink, ctx, req, now_ms).await
    }

    pub async fn detach_policies(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        policy_ids: &[RbacPolicyId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacRoleService::detach_policies(store, sink, ctx, role_id, policy_ids, now_ms).await
    }

    pub async fn delete_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        role_id: &RoleId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacRoleService::delete_role(store, sink, ctx, role_id, now_ms).await
    }

    pub async fn assign_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AssignRoleInput,
        now_ms: i64,
    ) -> Result<RbacRoleAssignmentId, EngineError> {
        RbacAssignmentService::assign_role(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_role_assignments(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RoleAssignmentFilter,
    ) -> Result<Vec<RbacRoleAssignmentDto>, EngineError> {
        RbacAssignmentService::list_role_assignments(store, ctx, filter).await
    }

    pub async fn list_and_count_role_assignments(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: RoleAssignmentFilter,
    ) -> Result<PaginatedResponse<RbacRoleAssignmentDto>, EngineError> {
        RbacAssignmentService::list_and_count_role_assignments(store, ctx, filter).await
    }

    pub fn retrieve_actor_authz_config(actor_type: &str) -> Option<ActorAuthzConfig> {
        RbacAssignmentService::retrieve_actor_authz_config(actor_type)
    }

    pub async fn load_actor_effective_permissions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        actor_type: &str,
        actor_id: &str,
        created_by_user_id: Option<&str>,
    ) -> Result<Vec<String>, EngineError> {
        RbacAssignmentService::load_actor_effective_permissions(
            store,
            shop_id,
            actor_type,
            actor_id,
            created_by_user_id,
        )
        .await
    }

    pub async fn unassign_role(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        assignment_id: &RbacRoleAssignmentId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        RbacAssignmentService::unassign_role(store, sink, ctx, assignment_id, now_ms).await
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::presets::StaffRolePreset;
    use futures::executor::block_on;
    use serde_json::{Map, Value};
    use storeos_kernel::db::SqlQueryResult;
    use storeos_kernel::events::MemoryEventSink;
    use storeos_kernel::types::{Actor, CurrencyCode, ShopId, SubscriptionState, UserId};
    use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

    #[test]
    fn anti_escalation_role_hierarchy_and_batch_sync_work() {
        assert!(StaffRolePreset::Packer.default_permissions().contains(&"order:read".to_string()));
        assert!(!StaffRolePreset::Packer.default_permissions().contains(&"orders:read".to_string()));

        let store = StubSqlStore::new();
        let sink = MemoryEventSink::default();
        let shop = ShopId::new();
        let ctx = test_owner_ctx(shop.clone());

        let synced = block_on(RbacService::sync_core_policies(&store, &ctx, 1_000)).expect("sync ok");
        assert!(synced > 150);
        assert!(store.executed_batches.borrow().len() >= 2);

        let escalated = block_on(RbacService::create_policy(
            &store,
            &sink,
            &ctx,
            CreateRbacPolicyInput {
                resource: "*".to_string(),
                operation: "*".to_string(),
                name: None,
                description: None,
                metadata: Map::new(),
            },
            1_001,
        ));
        assert!(matches!(escalated, Err(EngineError::Forbidden { .. })));

        // Non-owner delegated admin holding only `rbac_role:*` + `order:read` cannot create a role carrying `order:delete`.
        let manager = Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["rbac_role:create".to_string(), "order:read".to_string()],
        };
        let mgr_ctx =
            RequestContext::try_new(shop.clone(), manager, CurrencyCode::INR, SubscriptionState::Active)
                .expect("mgr ctx");
        let pid = RbacPolicyId::new();
        let mut pol_row = Map::new();
        pol_row.insert("id".to_string(), Value::String(pid.to_string()));
        pol_row.insert("shop_id".to_string(), Value::String(shop.to_string()));
        pol_row.insert("perm_key".to_string(), Value::String("order:delete".to_string()));
        pol_row.insert("resource".to_string(), Value::String("order".to_string()));
        pol_row.insert("operation".to_string(), Value::String("delete".to_string()));
        pol_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
        pol_row.insert("created_at_ms".to_string(), Value::Number(1000.into()));
        store.push_query_all(SqlQueryResult {
            rows: vec![pol_row],
            rows_affected: 1,
        });

        let blocked_role = block_on(RbacService::create_role(
            &store,
            &sink,
            &mgr_ctx,
            CreateRbacRoleInput {
                name: "elevated-mgr".to_string(),
                description: None,
                policy_ids: vec![pid],
                parent_role_ids: vec![],
                metadata: Map::new(),
            },
            1_002,
        ));
        assert!(matches!(blocked_role, Err(EngineError::Forbidden { .. })));

        // Assign role with active role verification + D1-safe list_roles hydration.
        let rid = RoleId::new();
        let mut active_row = Map::new();
        active_row.insert("id".to_string(), Value::String(rid.to_string()));
        store.push_query_one(Some(active_row));
        store.push_query_all(SqlQueryResult::default());
        let _aid = block_on(RbacService::assign_role(
            &store,
            &sink,
            &ctx,
            AssignRoleInput {
                role_id: rid,
                reference: "user".to_string(),
                reference_id: UserId::new().to_string(),
                scope: Some("shop".to_string()),
                scope_id: Some(shop.to_string()),
            },
            1_003,
        ))
        .expect("assign ok");

        store.push_query_all(SqlQueryResult::default());
        let roles = block_on(RbacService::list_roles(&store, &ctx, None, 0)).expect("list ok");
        assert!(roles.is_empty());

        // `api_key:<id>` created_by inherits from `"api_key"` grantee instead of mis-querying `"user"`
        store.push_query_all(SqlQueryResult::default());
        let mut parent_perm_row = Map::new();
        parent_perm_row.insert("perm_key".to_string(), Value::String("product:read".to_string()));
        store.push_query_all(SqlQueryResult {
            rows: vec![parent_perm_row],
            rows_affected: 1,
        });
        let inherited = block_on(RbacService::load_actor_effective_permissions(
            &store,
            &shop,
            "api_key",
            "01JCHILD000000000000000001",
            Some("api_key:01JPARENT00000000000000001"),
        ))
        .expect("inherited perms");
        assert_eq!(inherited, vec!["product:read".to_string()]);
    }
}
