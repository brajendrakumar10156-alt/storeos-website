//! Admin Users, Shop Memberships, Invites, RBAC Policies/Roles & API Key Routes (ungated, both surfaces).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_api_key::{
    ApiKeyService, ApiKeyType, CreateApiKeyInput, ListApiKeysFilter, RevokeApiKeyInput,
    UpdateApiKeyInput,
};
use storeos_kernel::types::{
    ApiKeyId, RbacPolicyId, RbacRoleAssignmentId, RoleId, SalesChannelId, ShopMembershipId,
    StoreDomainId, UserId, UserInviteId,
};
use storeos_mod_common::actor_label_for_audit;
use storeos_rbac::{
    AssignRoleInput, AttachPoliciesInput, CreateRbacPolicyInput, CreateRbacRoleInput, RbacService,
    RoleAssignmentFilter, StaffRolePreset, UpdateRbacRoleInput,
};
use storeos_user::{
    AddMemberDirectInput, CreateInviteInput, CreateUserInput, ListPageFilter,
    TransferOwnershipInput, UpdateMembershipInput, UpdateUserInput, UserService, UserVersionInput,
};

const INVITE_REDACT: &[&str] = &["token_hash", "raw_token"];
const API_KEY_REDACT: &[&str] = &["token_hash", "salt", "lookup_sha256", "raw_token", "token"];

pub fn admin_access_router() -> Router<AppState> {
    Router::new()
        .route("/admin/users", get(list_users_h).post(create_user_h))
        .route("/admin/users/{id}", get(get_user_h).patch(update_user_h).delete(delete_user_h))
        .route("/admin/users/{id}/restore", post(restore_user_h))
        .route("/admin/memberships", get(list_members_h).post(add_member_h))
        .route("/admin/memberships/{id}", axum::routing::patch(update_member_h).delete(remove_member_h))
        .route("/admin/memberships/{id}/panic-revoke", post(panic_revoke_h))
        .route("/admin/memberships/transfer-ownership", post(transfer_owner_h))
        .route("/admin/invites", get(list_invites_h).post(create_invite_h))
        .route("/admin/invites/{id}", get(get_invite_h).delete(revoke_invite_h))
        .route("/admin/invites/{id}/resend", post(resend_invite_h))
        .route("/admin/rbac/policies", get(list_policies_h).post(create_policy_h))
        .route("/admin/rbac/policies/{id}", delete(delete_policy_h))
        .route("/admin/rbac/roles", get(list_roles_h).post(create_role_h))
        .route("/admin/rbac/roles/{id}", get(get_role_h).patch(update_role_h).delete(delete_role_h))
        .route("/admin/rbac/roles/{id}/policies", post(attach_policies_h).delete(detach_policies_h))
        .route("/admin/rbac/assignments", get(list_assignments_h).post(assign_role_h))
        .route("/admin/rbac/assignments/{id}", delete(unassign_role_h))
        .route("/admin/api-keys", get(list_keys_h).post(create_key_h))
        .route("/admin/api-keys/{id}", get(get_key_h).patch(update_key_h).delete(delete_key_h))
        .route("/admin/api-keys/{id}/revoke", post(revoke_key_h))
        .route("/admin/api-keys/{id}/channels", post(link_channels_h).delete(unlink_channels_h))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PageListQ { take: Option<u32>, skip: Option<u64>, include_inactive: Option<bool>, with_deleted: Option<bool> }
impl From<PageListQ> for ListPageFilter {
    fn from(q: PageListQ) -> Self {
        Self { take: q.take, skip: q.skip.unwrap_or(0), include_inactive: q.include_inactive.unwrap_or(false), with_deleted: q.with_deleted.unwrap_or(false) }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct VersionReq { expected_version: Option<i64> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdateUserReq { expected_version: Option<i64>, first_name: Option<Option<String>>, last_name: Option<Option<String>>, avatar_url: Option<Option<String>>, metadata: Option<Map<String, Value>> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdateMemberReq { expected_version: Option<i64>, role_id: Option<Option<RoleId>>, role_preset: Option<StaffRolePreset>, custom_permissions: Option<Vec<String>>, is_active: Option<bool>, allowed_shift_start_ist: Option<Option<u8>>, allowed_shift_end_ist: Option<Option<u8>> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ResendInviteReq { ttl_ms: Option<i64> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdateRoleReq { expected_version: Option<i64>, name: Option<String>, description: Option<Option<String>>, is_active: Option<bool>, policy_ids: Option<Vec<RbacPolicyId>>, parent_role_ids: Option<Vec<RoleId>>, metadata: Option<Map<String, Value>> }

#[derive(Debug, Deserialize)]
struct PolicyIdsReq { #[serde(default)] policy_ids: Vec<RbacPolicyId> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AssignFilterQ { role_id: Option<RoleId>, reference: Option<String>, reference_id: Option<String>, take: Option<u32>, skip: Option<u64> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct KeyListQ { #[serde(alias = "type")] key_type: Option<ApiKeyType>, include_revoked: Option<bool>, take: Option<u32>, skip: Option<u64> }

#[derive(Debug, Deserialize)]
struct CreateKeyReq {
    title: String, #[serde(alias = "type")] key_type: ApiKeyType, #[serde(default)] is_live: Option<bool>,
    #[serde(default)] allowed_origins: Vec<String>, #[serde(default)] allowed_domain_ids: Vec<StoreDomainId>,
    #[serde(default)] sales_channel_ids: Vec<SalesChannelId>, #[serde(default)] metadata: Map<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UpdateKeyReq { expected_version: Option<i64>, title: Option<String>, allowed_origins: Option<Vec<String>>, allowed_domain_ids: Option<Vec<StoreDomainId>>, sales_channel_ids: Option<Vec<SalesChannelId>>, metadata: Option<Map<String, Value>> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RevokeKeyReq { revoked_by: Option<String>, revoke_in_secs: Option<u64> }

#[derive(Debug, Deserialize)]
struct ChannelIdsReq { #[serde(default)] sales_channel_ids: Vec<SalesChannelId> }

async fn list_users_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PageListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &UserService::list_and_count_users(env.store(), &admin.ctx, q.into()).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateUserReq {
    email: String, #[serde(default)] first_name: Option<String>,
    #[serde(default)] last_name: Option<String>, #[serde(default)] avatar_url: Option<String>,
    #[serde(default)] metadata: Map<String, Value>,
}

async fn create_user_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateUserReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateUserInput { email: req.email, first_name: req.first_name, last_name: req.last_name, avatar_url: req.avatar_url, metadata: req.metadata };
        to_filtered_api_value(&admin.ctx, &UserService::create_user(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn get_user_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let uid = UserId::parse(&id)?;
        to_filtered_api_value(&admin.ctx, &UserService::retrieve_user(env.store(), &admin.ctx, &uid).await?, &[])
    })).await
}

async fn update_user_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<UpdateUserReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let uid = UserId::parse(&id)?;
        let expected_version = match req.expected_version { Some(v) => v, None => UserService::retrieve_user(env.store(), &admin.ctx, &uid).await?.version };
        let inp = UpdateUserInput { expected_version, first_name: req.first_name, last_name: req.last_name, avatar_url: req.avatar_url, metadata: req.metadata };
        to_filtered_api_value(&admin.ctx, &UserService::update_user(env.store(), &env.event_sink, &admin.ctx, &uid, inp, env.now_ms()).await?, &[])
    })).await
}

async fn delete_user_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, body: Option<Json<VersionReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let uid = UserId::parse(&id)?;
        let v = body.and_then(|b| b.0.expected_version);
        let expected_version = match v { Some(v) => v, None => UserService::retrieve_user(env.store(), &admin.ctx, &uid).await?.version };
        UserService::soft_delete_user(env.store(), &env.event_sink, &admin.ctx, &uid, UserVersionInput { expected_version }, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": uid }))
    })).await
}

async fn restore_user_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, body: Option<Json<VersionReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let uid = UserId::parse(&id)?;
        let expected_version = match body.and_then(|b| b.0.expected_version) {
            Some(v) => v,
            None => env.store().query_one_opt("SELECT version FROM users WHERE id = ? LIMIT 1", vec![(&uid).into()]).await?.and_then(|r| r.get("version").and_then(Value::as_i64)).unwrap_or(1),
        };
        to_filtered_api_value(&admin.ctx, &UserService::restore_user(env.store(), &env.event_sink, &admin.ctx, &uid, UserVersionInput { expected_version }, env.now_ms()).await?, &[])
    })).await
}

async fn list_members_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PageListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &UserService::list_and_count_members(env.store(), &admin.ctx, q.into()).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddMemberReq {
    email: String, #[serde(default)] first_name: Option<String>, #[serde(default)] last_name: Option<String>,
    #[serde(default)] role_id: Option<RoleId>, role_preset: StaffRolePreset,
    #[serde(default)] custom_permissions: Vec<String>, #[serde(default)] is_owner: bool,
    #[serde(default)] allowed_shift_start_ist: Option<u8>, #[serde(default)] allowed_shift_end_ist: Option<u8>,
}

async fn add_member_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<AddMemberReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = AddMemberDirectInput {
            email: req.email, first_name: req.first_name, last_name: req.last_name, role_id: req.role_id,
            role_preset: req.role_preset, custom_permissions: req.custom_permissions, is_owner: req.is_owner,
            allowed_shift_start_ist: req.allowed_shift_start_ist, allowed_shift_end_ist: req.allowed_shift_end_ist,
        };
        to_filtered_api_value(&admin.ctx, &UserService::add_member_direct(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn update_member_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<UpdateMemberReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = ShopMembershipId::parse(&id)?;
        let expected_version = match req.expected_version {
            Some(v) => v,
            None => {
                let row = env.store().query_one_opt("SELECT version FROM shop_memberships WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1", vec![(&admin.ctx.shop_id).into(), (&mid).into()]).await?;
                row.and_then(|r| r.get("version").and_then(Value::as_i64)).unwrap_or(1)
            }
        };
        let inp = UpdateMembershipInput { expected_version, role_id: req.role_id, role_preset: req.role_preset, custom_permissions: req.custom_permissions, is_active: req.is_active, allowed_shift_start_ist: req.allowed_shift_start_ist, allowed_shift_end_ist: req.allowed_shift_end_ist };
        to_filtered_api_value(&admin.ctx, &UserService::update_membership(env.store(), &env.event_sink, &admin.ctx, &mid, inp, env.now_ms()).await?, &[])
    })).await
}

async fn panic_revoke_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = ShopMembershipId::parse(&id)?;
        let token_version = UserService::panic_revoke_member(env.store(), &env.event_sink, &admin.ctx, &mid, env.now_ms()).await?;
        Ok(json!({ "revoked": true, "membership_id": mid, "token_version": token_version }))
    })).await
}

async fn remove_member_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let mid = ShopMembershipId::parse(&id)?;
        UserService::remove_membership(env.store(), &env.event_sink, &admin.ctx, &mid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": mid }))
    })).await
}

async fn transfer_owner_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<TransferOwnershipInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        UserService::transfer_ownership(env.store(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?;
        Ok(json!({ "transferred": true }))
    })).await
}

async fn list_invites_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PageListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &UserService::list_and_count_invites(env.store(), &admin.ctx, q.into()).await?, INVITE_REDACT)
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateInviteReq {
    email: String, #[serde(default)] role_id: Option<RoleId>, role_preset: StaffRolePreset,
    #[serde(default)] custom_permissions: Vec<String>, #[serde(default)] ttl_ms: Option<i64>,
    #[serde(default)] metadata: Map<String, Value>,
}

async fn create_invite_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateInviteReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateInviteInput { email: req.email, role_id: req.role_id, role_preset: req.role_preset, custom_permissions: req.custom_permissions, ttl_ms: req.ttl_ms, metadata: req.metadata };
        let out = UserService::create_invite(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        Ok(json!({ "invite": to_filtered_api_value(&admin.ctx, &out.invite, INVITE_REDACT)? }))
    })).await
}

async fn get_invite_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let iid = UserInviteId::parse(&id)?;
        to_filtered_api_value(&admin.ctx, &UserService::retrieve_invite(env.store(), &admin.ctx, &iid).await?, INVITE_REDACT)
    })).await
}

async fn resend_invite_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, body: Option<Json<ResendInviteReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let iid = UserInviteId::parse(&id)?;
        let out = UserService::resend_invite(env.store(), &env.event_sink, &admin.ctx, &iid, body.and_then(|b| b.0.ttl_ms), env.now_ms()).await?;
        Ok(json!({ "invite": to_filtered_api_value(&admin.ctx, &out.invite, INVITE_REDACT)? }))
    })).await
}

async fn revoke_invite_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let iid = UserInviteId::parse(&id)?;
        UserService::revoke_invite(env.store(), &env.event_sink, &admin.ctx, &iid, env.now_ms()).await?;
        Ok(json!({ "revoked": true, "id": iid }))
    })).await
}

async fn list_policies_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PageListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &RbacService::list_and_count_policies(env.store(), &admin.ctx, q.take, q.skip.unwrap_or(0)).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreatePolicyReq { resource: String, operation: String, #[serde(default)] name: Option<String>, #[serde(default)] description: Option<String>, #[serde(default)] metadata: Map<String, Value> }

async fn create_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreatePolicyReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateRbacPolicyInput { resource: req.resource, operation: req.operation, name: req.name, description: req.description, metadata: req.metadata };
        to_filtered_api_value(&admin.ctx, &RbacService::create_policy(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn delete_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let pid = RbacPolicyId::parse(&id)?;
        RbacService::delete_policy(env.store(), &env.event_sink, &admin.ctx, &pid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": pid }))
    })).await
}

async fn list_roles_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<PageListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &RbacService::list_and_count_roles(env.store(), &admin.ctx, q.take, q.skip.unwrap_or(0)).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateRoleReq {
    name: String, #[serde(default)] description: Option<String>, #[serde(default)] policy_ids: Vec<RbacPolicyId>,
    #[serde(default)] parent_role_ids: Vec<RoleId>, #[serde(default)] metadata: Map<String, Value>,
}

async fn create_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateRoleReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateRbacRoleInput { name: req.name, description: req.description, policy_ids: req.policy_ids, parent_role_ids: req.parent_role_ids, metadata: req.metadata };
        to_filtered_api_value(&admin.ctx, &RbacService::create_role(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn get_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &RbacService::retrieve_role(env.store(), &admin.ctx, &RoleId::parse(&id)?).await?, &[])
    })).await
}

async fn update_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<UpdateRoleReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RoleId::parse(&id)?;
        let expected_version = match req.expected_version { Some(v) => v, None => RbacService::retrieve_role(env.store(), &admin.ctx, &rid).await?.version };
        let inp = UpdateRbacRoleInput { expected_version, name: req.name, description: req.description, is_active: req.is_active, policy_ids: req.policy_ids, parent_role_ids: req.parent_role_ids, metadata: req.metadata };
        RbacService::update_role(env.store(), &env.event_sink, &admin.ctx, &rid, inp, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &RbacService::retrieve_role(env.store(), &admin.ctx, &rid).await?, &[])
    })).await
}

async fn delete_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RoleId::parse(&id)?;
        RbacService::delete_role(env.store(), &env.event_sink, &admin.ctx, &rid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": rid }))
    })).await
}

async fn attach_policies_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<PolicyIdsReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RoleId::parse(&id)?;
        RbacService::attach_policies(env.store(), &env.event_sink, &admin.ctx, AttachPoliciesInput { role_id: rid.clone(), policy_ids: req.policy_ids }, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &RbacService::retrieve_role(env.store(), &admin.ctx, &rid).await?, &[])
    })).await
}

async fn detach_policies_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<PolicyIdsReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let rid = RoleId::parse(&id)?;
        RbacService::detach_policies(env.store(), &env.event_sink, &admin.ctx, &rid, &req.policy_ids, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &RbacService::retrieve_role(env.store(), &admin.ctx, &rid).await?, &[])
    })).await
}

async fn list_assignments_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<AssignFilterQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = RoleAssignmentFilter { role_id: q.role_id, reference: q.reference, reference_id: q.reference_id, take: q.take, skip: q.skip.unwrap_or(0) };
        to_filtered_api_value(&admin.ctx, &RbacService::list_and_count_role_assignments(env.store(), &admin.ctx, f).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AssignRoleReq { role_id: RoleId, reference: String, reference_id: String, #[serde(default)] scope: Option<String>, #[serde(default)] scope_id: Option<String> }

async fn assign_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<AssignRoleReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = AssignRoleInput { role_id: req.role_id, reference: req.reference, reference_id: req.reference_id, scope: req.scope, scope_id: req.scope_id };
        Ok(json!({ "id": RbacService::assign_role(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await? }))
    })).await
}

async fn unassign_role_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let aid = RbacRoleAssignmentId::parse(&id)?;
        RbacService::unassign_role(env.store(), &env.event_sink, &admin.ctx, &aid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": aid }))
    })).await
}

async fn list_keys_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<KeyListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let f = ListApiKeysFilter { key_type: q.key_type, include_revoked: q.include_revoked.unwrap_or(false), take: q.take, skip: q.skip.unwrap_or(0) };
        to_filtered_api_value(&admin.ctx, &ApiKeyService::list_and_count_api_keys(env.store(), &admin.ctx, f, env.now_ms()).await?, API_KEY_REDACT)
    })).await
}

async fn create_key_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateKeyReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateApiKeyInput { title: req.title, key_type: req.key_type, created_by: actor_label_for_audit(&admin.ctx.actor), is_live: req.is_live, allowed_origins: req.allowed_origins, allowed_domain_ids: req.allowed_domain_ids, sales_channel_ids: req.sales_channel_ids, metadata: req.metadata };
        let out = ApiKeyService::create_api_key(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?;
        Ok(json!({ "api_key": to_filtered_api_value(&admin.ctx, &out.api_key, API_KEY_REDACT)?, "token": out.raw_token.expose_secret() }))
    })).await
}

async fn get_key_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &ApiKeyService::retrieve_api_key(env.store(), &admin.ctx, &ApiKeyId::parse(&id)?).await?, API_KEY_REDACT)
    })).await
}

async fn update_key_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<UpdateKeyReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let kid = ApiKeyId::parse(&id)?;
        let expected_version = match req.expected_version { Some(v) => v, None => ApiKeyService::retrieve_api_key(env.store(), &admin.ctx, &kid).await?.version };
        let inp = UpdateApiKeyInput { expected_version, title: req.title, allowed_origins: req.allowed_origins, allowed_domain_ids: req.allowed_domain_ids, sales_channel_ids: req.sales_channel_ids, metadata: req.metadata };
        to_filtered_api_value(&admin.ctx, &ApiKeyService::update_api_key(env.store(), &env.event_sink, &admin.ctx, &kid, inp, env.now_ms()).await?, API_KEY_REDACT)
    })).await
}

async fn revoke_key_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, body: Option<Json<RevokeKeyReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (kid, b) = (ApiKeyId::parse(&id)?, body.map(|j| j.0).unwrap_or_default());
        let inp = RevokeApiKeyInput { revoked_by: b.revoked_by.unwrap_or_else(|| actor_label_for_audit(&admin.ctx.actor)), revoke_in_secs: b.revoke_in_secs };
        to_filtered_api_value(&admin.ctx, &ApiKeyService::revoke_api_key(env.store(), &env.event_sink, &admin.ctx, &kid, inp, env.now_ms()).await?, API_KEY_REDACT)
    })).await
}

async fn delete_key_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let kid = ApiKeyId::parse(&id)?;
        ApiKeyService::delete_api_key(env.store(), &env.event_sink, &admin.ctx, &kid, env.now_ms()).await?;
        Ok(json!({ "deleted": true, "id": kid }))
    })).await
}

async fn link_channels_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<ChannelIdsReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let kid = ApiKeyId::parse(&id)?;
        ApiKeyService::link_sales_channels(env.store(), &env.event_sink, &admin.ctx, &kid, &req.sales_channel_ids, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ApiKeyService::retrieve_api_key(env.store(), &admin.ctx, &kid).await?, API_KEY_REDACT)
    })).await
}

async fn unlink_channels_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<ChannelIdsReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let kid = ApiKeyId::parse(&id)?;
        ApiKeyService::unlink_sales_channels(env.store(), &env.event_sink, &admin.ctx, &kid, &req.sales_channel_ids, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &ApiKeyService::retrieve_api_key(env.store(), &admin.ctx, &kid).await?, API_KEY_REDACT)
    })).await
}
