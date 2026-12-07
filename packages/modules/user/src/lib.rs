//! `storeos-user`: Global Users, multi-store `ShopMembership`, and Invite workflows.

pub mod invite_accept;
pub mod invite_service;
pub mod membership_service;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod service;
pub mod user_profile_service;
pub mod validators;

#[cfg(test)]
mod tests;

pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    AcceptInviteInput, AddMemberDirectInput, CreateInviteInput, CreateUserInput,
    InviteCreatedResult, ListPageFilter, ShopMemberViewDto, ShopMembershipDto,
    TransferOwnershipInput, UpdateMembershipInput, UpdateOwnProfileInput, UpdateUserInput,
    UserDto, UserInviteDto, UserVersionInput,
};
pub use service::UserService;
