//! `RbacRole`, `RbacPolicy`, and `RbacRoleAssignment` DTOs + inputs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{RbacPolicyId, RbacRoleAssignmentId, RoleId, ShopId};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RbacPolicyDto {
    pub id: RbacPolicyId,
    pub shop_id: ShopId,
    pub key: String,
    pub resource: String,
    pub operation: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RbacRoleDto {
    pub id: RoleId,
    pub shop_id: ShopId,
    pub name: String,
    pub description: Option<String>,
    pub is_active: bool,
    pub metadata: Map<String, Value>,
    pub policies: Vec<RbacPolicyDto>,
    pub parent_role_ids: Vec<RoleId>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacRoleAssignmentDto {
    pub id: RbacRoleAssignmentId,
    pub shop_id: ShopId,
    pub role_id: RoleId,
    pub reference: String,
    pub reference_id: String,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateRbacPolicyInput {
    pub resource: String,
    pub operation: String,
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateRbacRoleInput {
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub policy_ids: Vec<RbacPolicyId>,
    #[serde(default)]
    pub parent_role_ids: Vec<RoleId>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateRbacRoleInput {
    pub expected_version: i64,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub is_active: Option<bool>,
    pub policy_ids: Option<Vec<RbacPolicyId>>,
    pub parent_role_ids: Option<Vec<RoleId>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachPoliciesInput {
    pub role_id: RoleId,
    pub policy_ids: Vec<RbacPolicyId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssignRoleInput {
    pub role_id: RoleId,
    pub reference: String,
    pub reference_id: String,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RoleAssignmentFilter {
    pub role_id: Option<RoleId>,
    pub reference: Option<String>,
    pub reference_id: Option<String>,
    pub take: Option<u32>,
    pub skip: u64,
}

/// Authorization context config resolving direct + fallback grantee permissions per actor type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorGranteeRef {
    pub entity: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorAuthzConfig {
    pub actor_entity: String,
    pub grantees: Vec<ActorGranteeRef>,
}
