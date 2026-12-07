//! `storeos-rbac`: Modular RBAC + Role Inheritance + India D2C Presets.

pub mod assignment_service;
pub mod migrations;
pub mod models;
pub mod policy_service;
pub mod presets;
pub mod repository;
pub mod role_service;
pub mod service;

pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    ActorAuthzConfig, ActorGranteeRef, AssignRoleInput, AttachPoliciesInput, CreateRbacPolicyInput,
    CreateRbacRoleInput, RbacPolicyDto, RbacRoleAssignmentDto, RbacRoleDto, RoleAssignmentFilter,
    UpdateRbacRoleInput,
};
pub use presets::{core_policy_definitions, StaffRolePreset};
pub use service::RbacService;
