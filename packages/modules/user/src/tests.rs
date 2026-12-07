//! Offline unit tests for `storeos-user` covering multi-store invites, anti-hijack,
//! owner protection, IST shift hours, PCI metadata guard, and secret redaction.

#![allow(clippy::expect_used)]

use crate::validators::{is_hour_within_ist_shift, validate_ist_shift_hours};
use crate::{
    AcceptInviteInput, CreateInviteInput, CreateUserInput, UserService,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, RiderId, SecretString, ShopId,
    ShopMembershipId, SubscriptionState, UserId, UserInviteId,
};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};
use storeos_rbac::StaffRolePreset;

fn invite_row(shop_id: &ShopId, email: &str, token_hash: &str) -> Map<String, Value> {
    let mut r = Map::new();
    r.insert("id".to_string(), Value::String(UserInviteId::new().to_string()));
    r.insert("shop_id".to_string(), Value::String(shop_id.to_string()));
    r.insert("email".to_string(), Value::String(email.to_string()));
    r.insert("role_preset".to_string(), Value::String("packer".to_string()));
    r.insert(
        "permissions_json".to_string(),
        Value::String("[\"order:read\"]".to_string()),
    );
    r.insert("token_hash".to_string(), Value::String(token_hash.to_string()));
    r.insert("invited_by".to_string(), Value::String(UserId::new().to_string()));
    r.insert("expires_at_ms".to_string(), Value::Number(9_000_000.into()));
    r.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    r.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    r
}

fn membership_row(shop_id: &ShopId, user_id: &UserId, is_owner: bool) -> (ShopMembershipId, Map<String, Value>) {
    let mid = ShopMembershipId::new();
    let mut r = Map::new();
    r.insert("id".to_string(), Value::String(mid.to_string()));
    r.insert("shop_id".to_string(), Value::String(shop_id.to_string()));
    r.insert("user_id".to_string(), Value::String(user_id.to_string()));
    r.insert(
        "role_preset".to_string(),
        Value::String(if is_owner { "owner" } else { "packer" }.to_string()),
    );
    r.insert(
        "custom_permissions_json".to_string(),
        Value::String("[\"order:read\"]".to_string()),
    );
    r.insert("is_owner".to_string(), Value::Bool(is_owner));
    r.insert("is_active".to_string(), Value::Bool(true));
    r.insert("token_version".to_string(), Value::Number(1.into()));
    r.insert("version".to_string(), Value::Number(1.into()));
    r.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    r.insert("updated_at_ms".to_string(), Value::Number(1_000.into()));
    (mid, r)
}

#[test]
fn invite_hides_hash_blocks_hijack_and_protects_owner() {
    assert!(validate_ist_shift_hours(Some(9), Some(18)).is_ok());
    assert!(validate_ist_shift_hours(Some(22), None).is_err());
    assert!(is_hour_within_ist_shift(23, 22, 6));
    assert!(is_hour_within_ist_shift(5, 22, 6));
    assert!(!is_hour_within_ist_shift(12, 22, 6));

    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    // PCI/Bank metadata blocked on create_user.
    let mut bad_meta = Map::new();
    bad_meta.insert("bankAccountNumber".to_string(), Value::String("123456".to_string()));
    let rejected = block_on(UserService::create_user(
        &store,
        &sink,
        &ctx,
        CreateUserInput {
            email: "staff@shop.in".to_string(),
            first_name: Some("Ravi".to_string()),
            last_name: None,
            avatar_url: None,
            metadata: bad_meta,
        },
        1_000,
    ));
    assert!(matches!(
        rejected,
        Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
    ));

    // Create invite returns single-reveal SecretString while SQL stores SHA-256 hash.
    store.push_query_one(None); // find_user_by_email
    store.push_query_one(None); // no pending invite
    let created = block_on(UserService::create_invite(
        &store,
        &sink,
        &ctx,
        CreateInviteInput {
            email: "Packer@Shop.IN ".to_string(),
            role_id: None,
            role_preset: StaffRolePreset::Packer,
            custom_permissions: vec![],
            ttl_ms: None,
            metadata: Map::new(),
        },
        1_000,
    ))
    .expect("invite created");
    assert_eq!(created.invite.email, "packer@shop.in");
    assert!(!created.raw_token.expose_secret().is_empty());

    // Logged-out accept when global user already exists MUST return Conflict (anti-hijack).
    let raw = created.raw_token.expose_secret().to_string();
    let hash = sha256_hex(raw.as_bytes());
    let mut existing_u = Map::new();
    existing_u.insert("id".to_string(), Value::String(UserId::new().to_string()));
    existing_u.insert("email".to_string(), Value::String("packer@shop.in".to_string()));
    existing_u.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    existing_u.insert("version".to_string(), Value::Number(1.into()));
    existing_u.insert("created_at_ms".to_string(), Value::Number(500.into()));
    existing_u.insert("updated_at_ms".to_string(), Value::Number(500.into()));
    store.push_query_one(Some(invite_row(&shop, "packer@shop.in", &hash)));
    store.push_query_one(Some(existing_u));
    let hijack_blocked = block_on(UserService::accept_invite(
        &store,
        &sink,
        &ctx,
        AcceptInviteInput {
            raw_token: SecretString::new(raw),
            caller_user_id: None,
            first_name: None,
            last_name: None,
            allowed_shift_start_ist: Some(9),
            allowed_shift_end_ist: Some(18),
        },
        2_000,
    ));
    assert!(matches!(hijack_blocked, Err(EngineError::Conflict { .. })));

    // Owner membership cannot be removed or panic-revoked directly.
    let (owner_mid, owner_row) = membership_row(&shop, &UserId::new(), true);
    store.push_query_one(Some(owner_row));
    let remove_owner =
        block_on(UserService::remove_membership(&store, &sink, &ctx, &owner_mid, 3_000));
    assert!(matches!(remove_owner, Err(EngineError::Forbidden { .. })));

    // Cross-tenant retrieve_user without shop_membership in ctx.shop_id fails NotFound.
    store.push_query_one(None);
    let foreign_user = UserId::new();
    let cross_read = block_on(UserService::retrieve_user(&store, &ctx, &foreign_user));
    assert!(matches!(cross_read, Err(EngineError::NotFound { .. })));

    // Pending invite duplicate check rejects with Conflict.
    store.push_query_one(None); // find_user_by_email
    let mut pending_row = Map::new();
    pending_row.insert("id".to_string(), Value::String(UserInviteId::new().to_string()));
    store.push_query_one(Some(pending_row));
    let dup_invite = block_on(UserService::create_invite(
        &store,
        &sink,
        &ctx,
        CreateInviteInput {
            email: "packer@shop.in".to_string(),
            role_id: None,
            role_preset: StaffRolePreset::Packer,
            custom_permissions: vec![],
            ttl_ms: None,
            metadata: Map::new(),
        },
        4_000,
    ));
    assert!(matches!(dup_invite, Err(EngineError::Conflict { .. })));

    // Actor::Rider audit label and fail-closed rejection on user/invite mutations
    let rider_id = RiderId::new();
    let rider_actor = Actor::Rider {
        rider_id: rider_id.clone(),
        shop_id: shop.clone(),
        user_id: None,
        permissions: vec!["user:create".to_string()],
    };
    assert_eq!(
        crate::invite_service::actor_label(&rider_actor),
        format!("rider:{rider_id}")
    );
    let rider_ctx = RequestContext::try_new(
        shop,
        rider_actor,
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("rider ctx");
    let rider_invite = block_on(UserService::create_invite(
        &store,
        &sink,
        &rider_ctx,
        CreateInviteInput {
            email: "blocked@shop.in".to_string(),
            role_id: None,
            role_preset: StaffRolePreset::Packer,
            custom_permissions: vec![],
            ttl_ms: None,
            metadata: Map::new(),
        },
        4_500,
    ));
    assert!(matches!(rider_invite, Err(EngineError::Forbidden { .. })));
}
