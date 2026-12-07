//! Offline unit tests for `storeos-api-key` covering secret redaction (`omitToken`),
//! salted constant-time verification, unrevoked delete block, `revoke_in` grace period,
//! publishable origin enforcement, and PCI metadata guard.

#![allow(clippy::expect_used)]

use crate::token::{
    generate_token_material_for_env, redact_key, validate_allowed_origins,
    validate_allowed_origins_for_env,
};
use crate::{
    ApiKeyService, ApiKeyType, CreateApiKeyInput, ResolvedPublishableKey, RevokeApiKeyInput,
};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, SalesChannelId, SecretString, ShopId, StoreDomainId,
};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

#[test]
fn secret_keys_redact_verify_ct_and_block_unrevoked_deletes() {
    let sample_redacted = redact_key("sk_live_0123456789abcdef");
    assert_eq!(sample_redacted, "sk_liv***def");

    assert!(validate_allowed_origins(&["https://Shop.IN".to_string()]).is_ok());
    assert!(validate_allowed_origins(&["http://localhost:3000".to_string()]).is_ok());
    assert!(validate_allowed_origins(&["http://[::1]:5173".to_string()]).is_ok());
    assert!(matches!(
        validate_allowed_origins_for_env(&["http://localhost:3000".to_string()], true),
        Err(EngineError::Validation { code: "INSECURE_ALLOWED_ORIGIN", .. })
    ));
    assert!(validate_allowed_origins_for_env(&["https://shop.in".to_string()], true).is_ok());
    assert!(validate_allowed_origins(&["*".to_string()]).is_err());
    assert!(validate_allowed_origins(&["http://evil.com".to_string()]).is_err());

    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    // PCI/Bank metadata blocked on key creation.
    let mut bad_meta = Map::new();
    bad_meta.insert("cvv".to_string(), Value::String("123".to_string()));
    let rejected = block_on(ApiKeyService::create_api_key(
        &store,
        &sink,
        &ctx,
        CreateApiKeyInput {
            title: "Bad Key".to_string(),
            key_type: ApiKeyType::Secret,
            created_by: "usr_01".to_string(),
            is_live: Some(true),
            allowed_origins: vec![],
            allowed_domain_ids: vec![],
            sales_channel_ids: vec![],
            metadata: bad_meta,
        },
        1_000,
    ));
    assert!(matches!(
        rejected,
        Err(EngineError::Validation { code: "PCI_BANK_FORBIDDEN", .. })
    ));

    // Secret key creation returns one-time raw token while DTO hides `token` (`omitToken`).
    let created = block_on(ApiKeyService::create_api_key(
        &store,
        &sink,
        &ctx,
        CreateApiKeyInput {
            title: "ERP Sync".to_string(),
            key_type: ApiKeyType::Secret,
            created_by: "usr_01".to_string(),
            is_live: Some(true),
            allowed_origins: vec![],
            allowed_domain_ids: vec![],
            sales_channel_ids: vec![SalesChannelId::new()],
            metadata: Map::new(),
        },
        1_000,
    ))
    .expect("create secret");
    assert!(created.api_key.token.is_none());
    assert!(created.raw_token.expose_secret().starts_with("sk_live_"));
    assert!(created.api_key.redacted.starts_with("sk_liv***"));
    // Forged `req.created_by` cannot spoof key ownership or inherit another user's RBAC permissions.
    assert_ne!(created.api_key.created_by, "usr_01");

    // Deleting an unrevoked key MUST fail cleanly.
    let mut unrevoked_row = Map::new();
    unrevoked_row.insert("id".to_string(), Value::String(created.api_key.id.to_string()));
    unrevoked_row.insert("shop_id".to_string(), Value::String(shop.to_string()));
    unrevoked_row.insert("token_hash".to_string(), Value::String("hashed".to_string()));
    unrevoked_row.insert("redacted".to_string(), Value::String(created.api_key.redacted.clone()));
    unrevoked_row.insert("title".to_string(), Value::String("ERP Sync".to_string()));
    unrevoked_row.insert("type".to_string(), Value::String("secret".to_string()));
    unrevoked_row.insert("allowed_origins_json".to_string(), Value::String("[]".to_string()));
    unrevoked_row.insert("created_by".to_string(), Value::String("usr_01".to_string()));
    unrevoked_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    unrevoked_row.insert("version".to_string(), Value::Number(1.into()));
    unrevoked_row.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    unrevoked_row.insert("updated_at_ms".to_string(), Value::Number(1_000.into()));
    store.push_query_one(Some(unrevoked_row.clone()));
    store.push_query_all(SqlQueryResult::default());
    let del_blocked = block_on(ApiKeyService::delete_api_key(
        &store,
        &sink,
        &ctx,
        &created.api_key.id,
        2_000,
    ));
    assert!(matches!(
        del_blocked,
        Err(EngineError::Forbidden {
            operation,
            ..
        }) if operation == "cannot_delete_unrevoked_key"
    ));

    // Constant-time authentication succeeds for generated secret material & rejects wrong secret.
    let mat = generate_token_material_for_env(ApiKeyType::Secret, true).expect("mat");
    assert_eq!(mat.lookup_sha256.len(), 64);
    let mut cand_row = Map::new();
    cand_row.insert("id".to_string(), Value::String(ApiKeyId::new().to_string()));
    cand_row.insert("shop_id".to_string(), Value::String(shop.to_string()));
    cand_row.insert("title".to_string(), Value::String("Worker".to_string()));
    cand_row.insert("created_by".to_string(), Value::String("usr_01".to_string()));
    cand_row.insert("salt".to_string(), Value::String(mat.salt.clone()));
    cand_row.insert("token_hash".to_string(), Value::String(mat.stored_token_or_hash));
    store.push_query_all(SqlQueryResult {
        rows: vec![cand_row.clone()],
        rows_affected: 1,
    });
    let matched = block_on(ApiKeyService::authenticate_secret_key(
        &store,
        Some(&shop),
        &mat.raw_token,
        2_500,
    ))
    .expect("auth query ok");
    assert!(matched.is_some());

    store.push_query_all(SqlQueryResult {
        rows: vec![cand_row],
        rows_affected: 1,
    });
    let wrong = block_on(ApiKeyService::authenticate_secret_key(
        &store,
        Some(&shop),
        &SecretString::new("sk_live_tampered"),
        2_500,
    ))
    .expect("wrong check ok");
    assert!(wrong.is_none());

    // Scheduled `revoke_in_secs` sets future `revoked_at_ms`.
    store.push_query_one(Some(unrevoked_row));
    store.push_query_all(SqlQueryResult::default());
    let revoked = block_on(ApiKeyService::revoke_api_key(
        &store,
        &sink,
        &ctx,
        &created.api_key.id,
        RevokeApiKeyInput {
            revoked_by: "usr_01".to_string(),
            revoke_in_secs: Some(60),
        },
        3_000,
    ))
    .expect("revoke ok");
    assert_eq!(revoked.revoked_at_ms, Some(63_000));

    // Edge-host pinning + test key (`pk_test_`) localhost support.
    let dom_ok = StoreDomainId::new();
    let dom_other = StoreDomainId::new();
    let test_pk = block_on(ApiKeyService::create_api_key(
        &store,
        &sink,
        &ctx,
        CreateApiKeyInput {
            title: "Local Dev Storefront".to_string(),
            key_type: ApiKeyType::Publishable,
            created_by: "usr_01".to_string(),
            is_live: Some(false),
            allowed_origins: vec!["http://localhost:3000".to_string()],
            allowed_domain_ids: vec![dom_ok.clone()],
            sales_channel_ids: vec![],
            metadata: Map::new(),
        },
        3_500,
    ))
    .expect("create pk_test");
    assert!(test_pk.raw_token.expose_secret().starts_with("pk_test_"));

    let resolved = ResolvedPublishableKey {
        id: test_pk.api_key.id,
        shop_id: shop,
        allowed_origins: vec!["http://localhost:3000".to_string()],
        allowed_domain_ids: vec![dom_ok.clone()],
        sales_channel_ids: vec![],
    };
    assert!(ApiKeyService::assert_publishable_key_matches_edge_host(
        &resolved,
        Some(&dom_ok),
        Some("http://localhost:3000"),
    )
    .is_ok());
    assert!(matches!(
        ApiKeyService::assert_publishable_key_matches_edge_host(
            &resolved,
            Some(&dom_other),
            Some("http://localhost:3000"),
        ),
        Err(EngineError::Forbidden { operation, .. }) if operation == "edge_domain_not_allowed"
    ));
}
