//! Facade `UserService` composing global users, multi-store `ShopMembership`, and invites.

use crate::invite_service::InviteService;
use crate::membership_service::MembershipService;
use crate::models::{
    AcceptInviteInput, AddMemberDirectInput, CreateInviteInput, CreateUserInput,
    InviteCreatedResult, ListPageFilter, ShopMemberViewDto, ShopMembershipDto,
    TransferOwnershipInput, UpdateMembershipInput, UpdateOwnProfileInput, UpdateUserInput,
    UserDto, UserInviteDto, UserVersionInput,
};
use crate::user_profile_service::UserProfileService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, RequestContext, SecretString, ShopMembershipId, UserId,
    UserInviteId,
};

pub struct UserService;

impl UserService {
    pub async fn create_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateUserInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        UserProfileService::create_user(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_user(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        user_id: &UserId,
    ) -> Result<UserDto, EngineError> {
        UserProfileService::retrieve_user(store, ctx, user_id).await
    }

    pub async fn list_users(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<UserDto>, EngineError> {
        UserProfileService::list_users(store, ctx, filter).await
    }

    pub async fn list_and_count_users(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<UserDto>, EngineError> {
        UserProfileService::list_and_count_users(store, ctx, filter).await
    }

    pub async fn soft_delete_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UserVersionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        UserProfileService::soft_delete_user(store, sink, ctx, user_id, req, now_ms).await
    }

    pub async fn restore_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UserVersionInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        UserProfileService::restore_user(store, sink, ctx, user_id, req, now_ms).await
    }

    pub async fn update_user(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        user_id: &UserId,
        req: UpdateUserInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        UserProfileService::update_user(store, sink, ctx, user_id, req, now_ms).await
    }

    pub async fn update_own_profile(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateOwnProfileInput,
        now_ms: i64,
    ) -> Result<UserDto, EngineError> {
        UserProfileService::update_own_profile(store, sink, ctx, req, now_ms).await
    }

    pub async fn add_member_direct(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddMemberDirectInput,
        now_ms: i64,
    ) -> Result<ShopMemberViewDto, EngineError> {
        MembershipService::add_member_direct(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_members(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<ShopMemberViewDto>, EngineError> {
        MembershipService::list_members(store, ctx, filter).await
    }

    pub async fn list_and_count_members(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<ShopMemberViewDto>, EngineError> {
        MembershipService::list_and_count_members(store, ctx, filter).await
    }

    pub async fn retrieve_membership(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
    ) -> Result<ShopMembershipDto, EngineError> {
        MembershipService::retrieve_membership(store, ctx, membership_id).await
    }

    pub async fn update_membership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        req: UpdateMembershipInput,
        now_ms: i64,
    ) -> Result<ShopMembershipDto, EngineError> {
        MembershipService::update_membership(store, sink, ctx, membership_id, req, now_ms).await
    }

    pub async fn panic_revoke_member(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        MembershipService::panic_revoke_member(store, sink, ctx, membership_id, now_ms).await
    }

    pub async fn remove_membership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        membership_id: &ShopMembershipId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        MembershipService::remove_membership(store, sink, ctx, membership_id, now_ms).await
    }

    pub async fn transfer_ownership(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: TransferOwnershipInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        MembershipService::transfer_ownership(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateInviteInput,
        now_ms: i64,
    ) -> Result<InviteCreatedResult, EngineError> {
        InviteService::create_invite(store, sink, ctx, req, now_ms).await
    }

    pub async fn resend_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
        ttl_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<InviteCreatedResult, EngineError> {
        InviteService::resend_invite(store, sink, ctx, invite_id, ttl_ms, now_ms).await
    }

    pub async fn list_invites(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<Vec<UserInviteDto>, EngineError> {
        InviteService::list_invites(store, ctx, filter).await
    }

    pub async fn list_and_count_invites(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListPageFilter,
    ) -> Result<PaginatedResponse<UserInviteDto>, EngineError> {
        InviteService::list_and_count_invites(store, ctx, filter).await
    }

    pub async fn retrieve_invite(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
    ) -> Result<UserInviteDto, EngineError> {
        InviteService::retrieve_invite(store, ctx, invite_id).await
    }

    pub async fn validate_invite_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_token: &SecretString,
        now_ms: i64,
    ) -> Result<UserInviteDto, EngineError> {
        InviteService::validate_invite_token(store, ctx, raw_token, now_ms).await
    }

    pub async fn revoke_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        invite_id: &UserInviteId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        InviteService::revoke_invite(store, sink, ctx, invite_id, now_ms).await
    }

    pub async fn accept_invite(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AcceptInviteInput,
        now_ms: i64,
    ) -> Result<(UserDto, ShopMembershipDto), EngineError> {
        InviteService::accept_invite(store, sink, ctx, req, now_ms).await
    }
}
