//! Global `User`, multi-store `ShopMembership`, and `UserInvite` DTOs + inputs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    RoleId, SecretString, ShopId, ShopMembershipId, UserId, UserInviteId,
};
use storeos_rbac::StaffRolePreset;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserDto {
    pub id: UserId,
    pub email: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub avatar_url: Option<String>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopMembershipDto {
    pub id: ShopMembershipId,
    pub shop_id: ShopId,
    pub user_id: UserId,
    pub role_id: Option<RoleId>,
    pub role_preset: StaffRolePreset,
    pub permissions: Vec<String>,
    pub is_owner: bool,
    pub is_active: bool,
    pub token_version: i64,
    pub allowed_shift_start_ist: Option<u8>,
    pub allowed_shift_end_ist: Option<u8>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShopMemberViewDto {
    pub membership: ShopMembershipDto,
    pub user: UserDto,
}

/// Public invite DTO: NEVER contains `token_hash` or raw invite secret.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserInviteDto {
    pub id: UserInviteId,
    pub shop_id: ShopId,
    pub email: String,
    pub role_id: Option<RoleId>,
    pub role_preset: StaffRolePreset,
    pub permissions: Vec<String>,
    pub invited_by: String,
    pub accepted_at_ms: Option<i64>,
    pub expires_at_ms: i64,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct InviteCreatedResult {
    pub invite: UserInviteDto,
    /// Single-reveal raw secret token wrapped in `SecretString` for delivery email/link.
    pub raw_token: SecretString,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateUserInput {
    pub email: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateUserInput {
    pub expected_version: i64,
    pub first_name: Option<Option<String>>,
    pub last_name: Option<Option<String>>,
    pub avatar_url: Option<Option<String>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateOwnProfileInput {
    pub first_name: Option<Option<String>>,
    pub last_name: Option<Option<String>>,
    pub avatar_url: Option<Option<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateInviteInput {
    pub email: String,
    pub role_id: Option<RoleId>,
    pub role_preset: StaffRolePreset,
    #[serde(default)]
    pub custom_permissions: Vec<String>,
    pub ttl_ms: Option<i64>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct AcceptInviteInput {
    pub raw_token: SecretString,
    pub caller_user_id: Option<UserId>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub allowed_shift_start_ist: Option<u8>,
    pub allowed_shift_end_ist: Option<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddMemberDirectInput {
    pub email: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub role_id: Option<RoleId>,
    pub role_preset: StaffRolePreset,
    #[serde(default)]
    pub custom_permissions: Vec<String>,
    pub is_owner: bool,
    pub allowed_shift_start_ist: Option<u8>,
    pub allowed_shift_end_ist: Option<u8>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateMembershipInput {
    pub expected_version: i64,
    pub role_id: Option<Option<RoleId>>,
    pub role_preset: Option<StaffRolePreset>,
    pub custom_permissions: Option<Vec<String>>,
    pub is_active: Option<bool>,
    pub allowed_shift_start_ist: Option<Option<u8>>,
    pub allowed_shift_end_ist: Option<Option<u8>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ListPageFilter {
    pub take: Option<u32>,
    pub skip: u64,
    pub include_inactive: bool,
    #[serde(default)]
    pub with_deleted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserVersionInput {
    pub expected_version: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferOwnershipInput {
    pub target_membership_id: ShopMembershipId,
}
