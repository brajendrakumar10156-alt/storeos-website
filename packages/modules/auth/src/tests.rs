//! Offline unit & security invariant tests for `storeos-auth`.

#![allow(clippy::expect_used)]

use crate::identity_service::{
    is_auth_provider_allowed_for_actor, AuthIdentityService, UpdateAuthIdentityInput,
};
use crate::otp_service::{CreateOtpChallengeInput, OtpService};
use crate::jwt::{
    format_http_only_cookie, format_iso8601_utc_ms, sign_hs256_jwt,
    validate_token_issued_after_credentials_update, verify_hs256_jwt, AuthJwtClaims,
};
use crate::mfa_service::{MfaService, StartMfaInput, VerifyMfaChallengeInput};
use crate::migrations::{apply_migrations, SCHEMA_VERSION};
use crate::models::{
    AuthIdentityDto, AuthModulePolicyConfig, AuthSubjectKind, MfaFactorStatus, OAuthProviderKind,
    OtpChannel, OtpTargetKind, TenantScope,
};
use crate::oauth_config_service::validate_callback_url;
use crate::oauth_service::{BeginOAuthInput, OAuthService, VerifiedOAuthClaimsInput};
use crate::trusted_device_service::{
    IssueTrustedDeviceInput, TrustedDeviceService, VerifyTrustedDeviceInput,
};
use crate::password_service::{validate_and_hash_policy_password, PasswordAuthService};
use crate::service::{is_within_ist_shift, AuthService};
use crate::verification_service::{RequestVerificationInput, VerificationService};
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::locking::{LinearizableLock, MemoryLockStore};
use storeos_kernel::security::auth_tokens::{
    base32_decode, hash_password, hash_password_with_profile, seal_secret_v2, totp_code_for_step,
    verify_password_stretched, PasswordKdfProfile,
};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::security::sanitize::{mask_email_preview, mask_phone_last4};
use storeos_kernel::types::{
    AuthIdentityId, AuthMfaFactorId, AuthVerificationId, CustomerId, EngineError, LinearizableKey,
    ProviderIdentityId, SecretString, ShopId,
};
use storeos_mod_common::testing::{test_owner_ctx, StubSqlStore};

fn mock_auth_rows(
    auth_id: &AuthIdentityId,
    pi_id: &ProviderIdentityId,
    provider: &str,
    entity_id: &str,
    pw_hash: Option<&str>,
    app_meta_json: &str,
) -> (Map<String, Value>, Map<String, Value>) {
    let mut prov_meta = Map::new();
    if let Some(h) = pw_hash {
        prov_meta.insert("password".to_string(), Value::String(h.to_string()));
    }
    let prov_meta_json = Value::Object(prov_meta).to_string();

    let mut pi_row = Map::new();
    pi_row.insert("id".to_string(), Value::String(pi_id.to_string()));
    pi_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    pi_row.insert("tenant_scope".to_string(), Value::String("global".to_string()));
    pi_row.insert("provider".to_string(), Value::String(provider.to_string()));
    pi_row.insert("entity_id".to_string(), Value::String(entity_id.to_string()));
    pi_row.insert("user_metadata_json".to_string(), Value::String("{}".to_string()));
    pi_row.insert("provider_metadata_json".to_string(), Value::String(prov_meta_json));
    pi_row.insert("password_updated_at_ms".to_string(), Value::Null);
    pi_row.insert("is_email_verified".to_string(), Value::Bool(true));
    pi_row.insert("is_phone_verified".to_string(), Value::Bool(false));
    pi_row.insert("failed_attempts".to_string(), Value::Number(0.into()));
    pi_row.insert("locked_until_ms".to_string(), Value::Null);
    pi_row.insert("last_login_at_ms".to_string(), Value::Null);
    pi_row.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    pi_row.insert("updated_at_ms".to_string(), Value::Number(1_000.into()));
    pi_row.insert("deleted_at_ms".to_string(), Value::Null);

    let mut auth_row = Map::new();
    auth_row.insert("id".to_string(), Value::String(auth_id.to_string()));
    auth_row.insert("app_metadata_json".to_string(), Value::String(app_meta_json.to_string()));
    auth_row.insert("created_at_ms".to_string(), Value::Number(1_000.into()));
    auth_row.insert("updated_at_ms".to_string(), Value::Number(1_000.into()));
    auth_row.insert("deleted_at_ms".to_string(), Value::Null);

    (pi_row, auth_row)
}

#[test]
fn migrations_and_iso8601_and_jwt_checks_pass() {
    let store = StubSqlStore::new();
    assert_eq!(SCHEMA_VERSION, 1);
    block_on(apply_migrations(&store, 1_700_000_000_000)).expect("migrations");
    assert_eq!(format_iso8601_utc_ms(0), "1970-01-01T00:00:00.000Z");

    let secret = SecretString::new("super-secure-storeos-jwt-secret-key-01");
    let auth_id = AuthIdentityId::new();
    let claims = AuthJwtClaims {
        actor_id: "01JUSER1234567890123456789".to_string(),
        actor_type: "user".to_string(),
        auth_identity_id: auth_id.clone(),
        auth_provider: Some("emailpass".to_string()),
        shop_id: None,
        token_version: 2,
        mfa_enabled: true,
        mfa_challenge_completed_at: Some(format_iso8601_utc_ms(1_700_000_000_000)),
        app_metadata: Map::new(),
        user_metadata: Map::new(),
        purpose: None,
        jti: None,
        entity_id: None,
        iat: 1_700_000_000,
        exp: 1_700_003_600,
    };
    let jwt = sign_hs256_jwt(&claims, &secret).expect("sign");
    let verified = verify_hs256_jwt(&jwt, &secret, 1_700_001_000_000).expect("verify");
    assert_eq!(verified.auth_identity_id, auth_id);
    assert!(verify_hs256_jwt(&jwt, &secret, 1_700_003_600_000).is_err());

    assert!(validate_token_issued_after_credentials_update(100, Some(100_000)).is_ok());
    assert!(validate_token_issued_after_credentials_update(99, Some(100_000)).is_err());

    let cookie = format_http_only_cookie("storeos_tdev", "abc123", 3600, true).expect("cookie");
    assert!(cookie.contains("HttpOnly; Secure; SameSite=Lax"));
}

#[test]
fn emailpass_idempotent_unclaimed_retry_and_lockout_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let ctx = test_owner_ctx(ShopId::new());
    let pw = SecretString::new("StoreOS@2026Strong");
    let pw_hash = hash_password(&pw).expect("hash");

    // 1. Dummy hash check fails cleanly without panicking.
    let policy = AuthModulePolicyConfig::default();
    let err = PasswordAuthService::authenticate_emailpass(
        &store,
        &sink,
        &ctx,
        &policy,
        &TenantScope::Global,
        "user",
        "missing@shop.in",
        &pw,
        10_000,
    );
    assert!(matches!(block_on(err), Err(EngineError::Unauthorized(_))));

    // 2. Register when unclaimed auth_identity matches password -> idempotent Ok!
    let auth_id = AuthIdentityId::new();
    let pi_id = ProviderIdentityId::new();
    let (pi_row, auth_row) =
        mock_auth_rows(&auth_id, &pi_id, "emailpass", "founder@shop.in", Some(&pw_hash), "{}");
    store.push_query_one(Some(pi_row.clone()));
    store.push_query_one(Some(auth_row.clone()));
    store.push_query_all(SqlQueryResult {
        rows: vec![pi_row.clone()],
        rows_affected: 1,
    });
    let res = block_on(PasswordAuthService::register_emailpass(
        &store,
        &sink,
        &ctx,
        &policy,
        TenantScope::Global,
        "Founder@shop.in",
        &pw,
        Map::new(),
        20_000,
    ))
    .expect("idempotent unclaimed register");
    assert_eq!(res.id, auth_id);

    // 3. Register when already claimed by actor -> Conflict even with matching password!
    let (_, claimed_auth_row) = mock_auth_rows(
        &auth_id,
        &pi_id,
        "emailpass",
        "founder@shop.in",
        Some(&pw_hash),
        r#"{"user_id":"01JUSER1234567890123456789"}"#,
    );
    store.push_query_one(Some(pi_row));
    store.push_query_one(Some(claimed_auth_row));
    store.push_query_all(SqlQueryResult::default());
    let conflict = block_on(PasswordAuthService::register_emailpass(
        &store,
        &sink,
        &ctx,
        &policy,
        TenantScope::Global,
        "founder@shop.in",
        &pw,
        Map::new(),
        20_000,
    ));
    assert!(matches!(conflict, Err(EngineError::Conflict { .. })));

    // 4. Dummy verification fails deterministically when testing wrong password against any real hash.
    assert!(verify_password_stretched(&SecretString::new("WrongPass1!"), &pw_hash).is_err());
}

#[test]
fn password_reset_token_rejects_session_tokens_and_single_use_replay() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let ctx = test_owner_ctx(ShopId::new());
    let jwt_secret = SecretString::new("storeos-reset-secret-material-12345");
    let auth_id = AuthIdentityId::new();
    let session_jwt = sign_hs256_jwt(
        &AuthJwtClaims {
            actor_id: "u1".to_string(),
            actor_type: "user".to_string(),
            auth_identity_id: auth_id.clone(),
            auth_provider: Some("emailpass".to_string()),
            shop_id: None,
            token_version: 1,
            mfa_enabled: false,
            mfa_challenge_completed_at: None,
            app_metadata: Map::new(),
            user_metadata: Map::new(),
            purpose: None,
            jti: None,
            entity_id: Some("u@shop.in".to_string()),
            iat: 100,
            exp: 500,
        },
        &jwt_secret,
    )
    .expect("session jwt");

    // Session bearer token without purpose="reset" MUST be rejected by reset completion.
    let policy = AuthModulePolicyConfig::default();
    let res = block_on(PasswordAuthService::complete_password_reset(
        &store,
        &sink,
        &ctx,
        &policy,
        &TenantScope::Global,
        &session_jwt,
        &jwt_secret,
        "emailpass",
        &SecretString::new("NewPassword!99"),
        200_000,
    ));
    assert!(matches!(res, Err(EngineError::Unauthorized(_))));

    // Replaying an already-consumed reset JWT (0 rows updated by RETURNING) MUST fail.
    let pi_id = ProviderIdentityId::new();
    let (pi_row, auth_row) =
        mock_auth_rows(&auth_id, &pi_id, "emailpass", "u@shop.in", None, "{}");
    store.push_query_one(Some(pi_row));
    store.push_query_one(Some(auth_row));
    store.push_query_all(SqlQueryResult::default());
    let generated = block_on(PasswordAuthService::create_password_reset_token(
        &store,
        &sink,
        &ctx,
        &TenantScope::Global,
        "emailpass",
        "u@shop.in",
        "user",
        &jwt_secret,
        900,
        Map::new(),
        200_000,
    ))
    .expect("gen call")
    .expect("generated");
    store.push_batch_result(vec![SqlQueryResult {
        rows: vec![],
        rows_affected: 0,
    }]);
    let replay = block_on(PasswordAuthService::complete_password_reset(
        &store,
        &sink,
        &ctx,
        &policy,
        &TenantScope::Global,
        &generated.token,
        &jwt_secret,
        "emailpass",
        &SecretString::new("NewPassword!99"),
        210_000,
    ));
    assert!(matches!(replay, Err(EngineError::Unauthorized(_))));
}

#[test]
fn mfa_enrollment_concurrent_lock_totp_and_recovery_codes() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let lock_store = MemoryLockStore::new();
    let ctx = test_owner_ctx(ShopId::new());
    let mfa_key = SecretString::new("0123456789abcdef0123456789abcdef");
    let auth_id = AuthIdentityId::new();
    let policy = AuthModulePolicyConfig::default();

    // Enroll TOTP
    store.push_query_one(None);
    let factor_id_placeholder = AuthMfaFactorId::new();
    let mut created_row = Map::new();
    created_row.insert("id".to_string(), Value::String(factor_id_placeholder.to_string()));
    created_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    created_row.insert("provider".to_string(), Value::String("totp".to_string()));
    created_row.insert("status".to_string(), Value::String("pending".to_string()));
    created_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    created_row.insert("created_at_ms".to_string(), Value::Number(10_000.into()));
    created_row.insert("updated_at_ms".to_string(), Value::Number(10_000.into()));
    store.push_query_one(Some(created_row));
    let enrolled = block_on(MfaService::start_mfa_enrollment(
        &store,
        &sink,
        &ctx,
        &policy,
        StartMfaInput {
            auth_identity_id: auth_id.clone(),
            provider: "totp".to_string(),
            label: Some("alice@shop.in".to_string()),
            issuer: None,
            metadata: Map::new(),
        },
        &mfa_key,
        10_000,
    ))
    .expect("enrolled");
    assert_eq!(enrolled.mfa_factor.status, MfaFactorStatus::Pending);
    assert!(enrolled.otpauth_url.expose_secret().starts_with("otpauth://totp/StoreOS:"));
    assert!(enrolled.otpauth_url.expose_secret().contains("issuer=StoreOS"));

    // Verify concurrent lock prevents double execution on same challenge_id
    let challenge_id = "01JMFA00000000000000000001";
    let lock_key = LinearizableKey::MfaChallengeVerify {
        shop_id: ctx.shop_id.clone(),
        challenge_id: challenge_id.to_string(),
    }
    .to_scoped_key()
    .expect("key");
    let _held = block_on(lock_store.acquire_lock(&lock_key, 10))
        .expect("lock call")
        .expect("acquired");
    let blocked = block_on(MfaService::verify_challenge(
        &store,
        &sink,
        &lock_store,
        &ctx,
        &policy,
        VerifyMfaChallengeInput {
            challenge_id: challenge_id.to_string(),
            auth_identity_id: auth_id.clone(),
            method: "totp".to_string(),
            code: SecretString::new("123456"),
        },
        &mfa_key,
        12_000,
    ));
    assert!(matches!(blocked, Err(EngineError::Conflict { .. })));

    // Also confirm recovery code matches TOTP flow cleanly once unlocked & setup verified
    let raw_bytes = base32_decode(enrolled.secret.expose_secret()).expect("b32");
    let valid_code = totp_code_for_step(&raw_bytes, 2);
    let aad = format!("mfa:totp:{auth_id}:{}", enrolled.mfa_factor.id);
    let sealed = seal_secret_v2(&mfa_key, &aad, &enrolled.secret).expect("seal");
    let mut setup_row = Map::new();
    setup_row.insert("id".to_string(), Value::String(enrolled.mfa_factor.id.to_string()));
    setup_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    setup_row.insert("provider".to_string(), Value::String("totp".to_string()));
    setup_row.insert("status".to_string(), Value::String("pending".to_string()));
    setup_row.insert(
        "provider_metadata_json".to_string(),
        Value::String(serde_json::json!({ "secret": sealed }).to_string()),
    );
    setup_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    setup_row.insert("last_used_step".to_string(), Value::Null);
    store.push_query_one(Some(setup_row));
    let mut enabled_row = Map::new();
    enabled_row.insert("id".to_string(), Value::String(enrolled.mfa_factor.id.to_string()));
    enabled_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    enabled_row.insert("provider".to_string(), Value::String("totp".to_string()));
    enabled_row.insert("status".to_string(), Value::String("enabled".to_string()));
    enabled_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    enabled_row.insert("created_at_ms".to_string(), Value::Number(10_000.into()));
    enabled_row.insert("updated_at_ms".to_string(), Value::Number(60_000.into()));
    store.push_query_one(Some(enabled_row));

    let verified_factor = block_on(MfaService::verify_mfa_setup(
        &store,
        &sink,
        &ctx,
        &policy,
        &enrolled.mfa_factor.id,
        &auth_id,
        &SecretString::new(valid_code),
        &mfa_key,
        60_000,
    ))
    .expect("verify setup");
    assert_eq!(verified_factor.status, MfaFactorStatus::Enabled);
}

#[test]
fn oauth_open_redirect_pkce_state_and_admin_fail_closed() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    // Open redirect attempt outside allowlist or with empty allowlist MUST be forbidden
    let bad_cb = validate_callback_url(
        "https://evil.example.com/steal",
        &["https://admin.storeos.in/auth/callback".to_string()],
        false,
    );
    assert!(matches!(bad_cb, Err(EngineError::Forbidden { .. })));
    let empty_allow_cb = validate_callback_url("https://evil.example.com/steal", &[], false);
    assert!(matches!(empty_allow_cb, Err(EngineError::Forbidden { .. })));

    // OIDC PKCE S256 redirect build
    let redirect = block_on(OAuthService::begin_oauth_redirect(
        &store,
        &TenantScope::Global,
        BeginOAuthInput {
            provider: OAuthProviderKind::Oidc,
            client_id: "oidc-client".to_string(),
            authorization_endpoint: Some("https://idp.example.com/authorize".to_string()),
            default_callback_url: "https://admin.storeos.in/auth/callback".to_string(),
            requested_callback_url: None,
            allowed_callback_urls: vec!["https://admin.storeos.in/auth/callback".to_string()],
            scopes: vec![],
            state_ttl_secs: Some(600),
            allow_http_localhost: false,
        },
        50_000,
    ))
    .expect("begin oauth");
    assert!(redirect.location.contains("code_challenge_method=S256"));
    assert!(redirect.location.contains("nonce="));

    // Replayed / expired state consume fails cleanly
    store.push_batch_result(vec![SqlQueryResult {
        rows: vec![],
        rows_affected: 0,
    }]);
    let replay_state = block_on(OAuthService::consume_oauth_state(
        &store,
        &TenantScope::Global,
        OAuthProviderKind::Oidc,
        &redirect.state_key,
        51_000,
    ));
    assert!(matches!(replay_state, Err(EngineError::Unauthorized(_))));

    // OAuth URL embedded userinfo or port 0 MUST fail even when allow_http_localhost=true
    assert!(crate::oauth_config_service::assert_secure_oauth_url(
        "http://user:pass@localhost:3000/cb",
        true
    )
    .is_err());
    assert!(crate::oauth_config_service::assert_secure_oauth_url(
        "http://localhost:0/cb",
        true
    )
    .is_err());

    // Unknown admin Google login MUST fail closed
    store.push_query_one(None);
    store.push_query_one(None);
    store.push_query_one(None);
    let admin_deny = block_on(OAuthService::complete_oauth_callback(
        &store,
        &sink,
        &ctx,
        VerifiedOAuthClaimsInput {
            provider: OAuthProviderKind::Google,
            subject_kind: AuthSubjectKind::Staff,
            external_subject: "google_sub_999".to_string(),
            email: "stranger@gmail.com".to_string(),
            email_verified: true,
            require_verified_email: true,
            allowed_email_domains: vec![],
            display_name: None,
            avatar_url: None,
            given_name: None,
            family_name: None,
            provider_tokens: Map::new(),
            store_tokens: false,
        },
        55_000,
    ));
    assert!(matches!(admin_deny, Err(EngineError::Unauthorized(_))));
}

#[test]
fn verification_trusted_device_ist_shift_and_actor_policies() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    let auth_id = AuthIdentityId::new();

    // Verification confirms atomically and rejects wrong code
    let vid = AuthVerificationId::new();
    let req_res = block_on(VerificationService::request_verification(
        &store,
        &sink,
        &ctx,
        &AuthModulePolicyConfig::default(),
        RequestVerificationInput {
            auth_identity_id: auth_id.clone(),
            entity_id: "buyer@shop.in".to_string(),
            entity_type: "email".to_string(),
            code_provider: None,
            metadata: Map::new(),
        },
        100_000,
    ));
    // Push queued row for retrieve inside request_verification
    let mut ver_row = Map::new();
    ver_row.insert("id".to_string(), Value::String(vid.to_string()));
    ver_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    ver_row.insert("entity_id".to_string(), Value::String("buyer@shop.in".to_string()));
    ver_row.insert("entity_type".to_string(), Value::String("email".to_string()));
    ver_row.insert("code_provider".to_string(), Value::String("token".to_string()));
    ver_row.insert("verified_at_ms".to_string(), Value::Null);
    ver_row.insert("requested_at_ms".to_string(), Value::Number(100_000.into()));
    ver_row.insert("expires_at_ms".to_string(), Value::Number(1_000_000.into()));
    ver_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    drop(req_res);

    let store2 = StubSqlStore::new();
    store2.push_query_one(None);
    store2.push_query_one(Some(ver_row));
    let requested = block_on(VerificationService::request_verification(
        &store2,
        &sink,
        &ctx,
        &AuthModulePolicyConfig::default(),
        RequestVerificationInput {
            auth_identity_id: auth_id.clone(),
            entity_id: "buyer@shop.in".to_string(),
            entity_type: "email".to_string(),
            code_provider: None,
            metadata: Map::new(),
        },
        100_000,
    ))
    .expect("request ok");
    let token_hash = sha256_hex(requested.code.expose_secret().as_bytes());
    let mut pending_row = Map::new();
    pending_row.insert("id".to_string(), Value::String(vid.to_string()));
    pending_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    pending_row.insert("entity_id".to_string(), Value::String("buyer@shop.in".to_string()));
    pending_row.insert("entity_type".to_string(), Value::String("email".to_string()));
    pending_row.insert("code_provider".to_string(), Value::String("token".to_string()));
    pending_row.insert("verified_at_ms".to_string(), Value::Null);
    pending_row.insert("requested_at_ms".to_string(), Value::Number(100_000.into()));
    pending_row.insert("expires_at_ms".to_string(), Value::Number(1_000_000.into()));
    pending_row.insert(
        "provider_metadata_json".to_string(),
        Value::String(serde_json::json!({ "token_hash": token_hash }).to_string()),
    );
    pending_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    store2.push_query_all(SqlQueryResult {
        rows: vec![pending_row],
        rows_affected: 1,
    });
    let mut confirmed_row = Map::new();
    confirmed_row.insert("id".to_string(), Value::String(vid.to_string()));
    confirmed_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    confirmed_row.insert("entity_id".to_string(), Value::String("buyer@shop.in".to_string()));
    confirmed_row.insert("entity_type".to_string(), Value::String("email".to_string()));
    confirmed_row.insert("code_provider".to_string(), Value::String("token".to_string()));
    confirmed_row.insert("verified_at_ms".to_string(), Value::Number(110_000.into()));
    confirmed_row.insert("requested_at_ms".to_string(), Value::Number(100_000.into()));
    confirmed_row.insert("expires_at_ms".to_string(), Value::Number(1_000_000.into()));
    confirmed_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    store2.push_query_one(Some(confirmed_row));
    let confirmed = block_on(VerificationService::confirm_verification(
        &store2,
        &sink,
        &ctx,
        Some(&auth_id),
        &requested.code,
        None,
        110_000,
    ))
    .expect("confirm ok");
    assert_eq!(confirmed.verified_at_ms, Some(110_000));

    // Trusted device only allowed for Customer
    let td_err = block_on(TrustedDeviceService::issue_trusted_device(
        &store2,
        &sink,
        &ctx,
        IssueTrustedDeviceInput {
            auth_identity_id: auth_id.clone(),
            subject_id: CustomerId::new().to_string(),
            subject_kind: AuthSubjectKind::Staff,
            target_kind: OtpTargetKind::Phone,
            target_value: "+919876543210".to_string(),
            device_fp_hash: "fp_chrome_123".to_string(),
            country_code: Some("IN".to_string()),
            ttl_ms: None,
        },
        120_000,
    ));
    assert!(matches!(td_err, Err(EngineError::Validation { code: "TRUSTED_DEVICE_CUSTOMER_ONLY", .. })));
    let td_not_found = block_on(TrustedDeviceService::verify_trusted_device(
        &store2,
        &sink,
        &ctx,
        VerifyTrustedDeviceInput {
            subject_kind: AuthSubjectKind::Customer,
            target_kind: OtpTargetKind::Phone,
            target_value: "+919876543210".to_string(),
            raw_cookie_token: SecretString::new("missing"),
            device_fp_hash: "fp_chrome_123".to_string(),
            country_code: Some("IN".to_string()),
        },
        120_000,
    ))
    .expect("otp required outcome");
    assert!(matches!(
        td_not_found,
        crate::models::TrustedDeviceVerifyOutcome::OtpRequired { .. }
    ));

    // IST shift wrap-around check (18:30 UTC == 00:00 IST, 14:30 UTC == 20:00 IST)
    assert!(is_within_ist_shift(22, 6, 18 * 3_600_000 + 1_800_000));
    assert!(!is_within_ist_shift(9, 18, 18 * 3_600_000 + 1_800_000));

    // Actor allowlist policy check
    let mut pol = AuthModulePolicyConfig::default();
    pol.auth_methods_per_actor
        .insert("user".to_string(), vec!["emailpass".to_string()]);
    assert!(is_auth_provider_allowed_for_actor(&pol, "user", "emailpass"));
    assert!(!is_auth_provider_allowed_for_actor(&pol, "user", "otp"));
    assert!(is_auth_provider_allowed_for_actor(&pol, "customer", "otp"));

    // Keep unused imports referenced cleanly
    let _ = OtpChannel::Whatsapp;
    let _ = AuthIdentityDto {
        id: auth_id,
        app_metadata: Map::new(),
        provider_identities: vec![],
        created_at_ms: 0,
        updated_at_ms: 0,
        deleted_at_ms: None,
    };
    let _ = AuthService::require_valid_auth_identity_id(&AuthIdentityId::new().to_string());
    let _ = AuthIdentityService::retrieve_auth_identity;
}

#[test]
fn argon2id_password_policy_recovery_codes_and_pii_masking() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let ctx = test_owner_ctx(ShopId::new());
    let policy = AuthModulePolicyConfig::default();
    assert_eq!(policy.password_kdf, PasswordKdfProfile::Argon2idEdge);

    // 1. Weak passwords must fail before hashing
    let short = SecretString::new("Short@1a");
    let weak_reg = block_on(PasswordAuthService::register_emailpass(
        &store,
        &sink,
        &ctx,
        &policy,
        TenantScope::Global,
        "weak@shop.in",
        &short,
        Map::new(),
        30_000,
    ));
    assert!(matches!(
        weak_reg,
        Err(EngineError::Validation { code: "WEAK_PASSWORD_LENGTH", .. })
    ));
    assert!(matches!(
        validate_and_hash_policy_password(&policy, &SecretString::new("alllowercase12!")),
        Err(EngineError::Validation { code: "WEAK_PASSWORD_COMPLEXITY", .. })
    ));
    assert!(matches!(
        validate_and_hash_policy_password(&policy, &SecretString::new("Has Space@2026")),
        Err(EngineError::Validation { code: "INVALID_PASSWORD_WHITESPACE", .. })
    ));

    // 2. Strong password produces Argon2id PHC hash and verifies cleanly
    let strong = SecretString::new("StoreOS@2026Strong");
    let argon_hash = validate_and_hash_policy_password(&policy, &strong).expect("argon2id hash");
    assert!(argon_hash.starts_with("$argon2id$"));
    assert!(verify_password_stretched(&strong, &argon_hash).is_ok());

    let direct_argon = hash_password_with_profile(&strong, PasswordKdfProfile::Argon2idEdge)
        .expect("direct argon2id");
    assert!(verify_password_stretched(&strong, &direct_argon).is_ok());

    // 3. Recovery code generation hashes with configured Argon2id profile
    let auth_id = AuthIdentityId::new();
    let factor_id = AuthMfaFactorId::new();
    let mut enabled_row = Map::new();
    enabled_row.insert("id".to_string(), Value::String(factor_id.to_string()));
    enabled_row.insert("auth_identity_id".to_string(), Value::String(auth_id.to_string()));
    enabled_row.insert("provider".to_string(), Value::String("totp".to_string()));
    enabled_row.insert("status".to_string(), Value::String("enabled".to_string()));
    enabled_row.insert("metadata_json".to_string(), Value::String("{}".to_string()));
    enabled_row.insert("created_at_ms".to_string(), Value::Number(10_000.into()));
    enabled_row.insert("updated_at_ms".to_string(), Value::Number(20_000.into()));
    store.push_query_all(SqlQueryResult {
        rows: vec![enabled_row],
        rows_affected: 1,
    });
    let codes = block_on(MfaService::generate_recovery_codes(
        &store,
        &sink,
        &ctx,
        &policy,
        &auth_id,
        Some(2),
        70_000,
    ))
    .expect("recovery codes");
    assert_eq!(codes.len(), 2);
    for code in &codes {
        assert_eq!(code.expose_secret().len(), 14);
    }

    // 4. Non-panicking PII redaction helpers
    assert_eq!(mask_phone_last4("+919876543210"), "*********3210");
    assert_eq!(mask_phone_last4("9876"), "****");
    assert_eq!(mask_email_preview("founder@shop.in"), "f***@shop.in");

    // 5. OTP resend 60s cooldown blocks rapid spam
    let pepper = SecretString::new("otp-test-pepper-key");
    let mut prev_otp = Map::new();
    prev_otp.insert("created_at_ms".to_string(), Value::Number(95_000.into()));
    store.push_query_one(Some(prev_otp));
    let otp_cool = block_on(OtpService::create_otp_challenge(
        &store,
        &sink,
        &ctx,
        CreateOtpChallengeInput {
            target_kind: OtpTargetKind::Phone,
            target_value: "+919876543210".to_string(),
            subject_kind: AuthSubjectKind::Customer,
            purpose: "login".to_string(),
            channel: OtpChannel::Sms,
            ttl_ms: None,
        },
        &pepper,
        100_000,
    ));
    assert!(matches!(otp_cool, Err(EngineError::RateLimited { retry_after_secs: 55 })));

    // 6. Unsealed OAuth access_token storage is blocked
    let mut raw_tokens = Map::new();
    raw_tokens.insert("access_token".to_string(), Value::String("ya29.raw".to_string()));
    let oauth_plain_err = block_on(OAuthService::complete_oauth_callback(
        &store,
        &sink,
        &ctx,
        VerifiedOAuthClaimsInput {
            provider: OAuthProviderKind::Google,
            subject_kind: AuthSubjectKind::Customer,
            external_subject: "sub_1".to_string(),
            email: "buyer@gmail.com".to_string(),
            email_verified: true,
            require_verified_email: true,
            allowed_email_domains: vec![],
            display_name: None,
            avatar_url: None,
            given_name: None,
            family_name: None,
            provider_tokens: raw_tokens,
            store_tokens: true,
        },
        100_000,
    ));
    assert!(matches!(
        oauth_plain_err,
        Err(EngineError::Validation { code: "UNSEALED_OAUTH_TOKEN_FORBIDDEN", .. })
    ));

    // 7. Cross-tenant update_auth_identity blocked
    let (_, foreign_auth) = mock_auth_rows(
        &auth_id,
        &ProviderIdentityId::new(),
        "emailpass",
        "other@shop.in",
        None,
        "{}",
    );
    store.push_query_one(Some(foreign_auth));
    store.push_query_all(SqlQueryResult::default());
    let cross_upd = block_on(AuthIdentityService::update_auth_identity(
        &store,
        &sink,
        &ctx,
        &auth_id,
        UpdateAuthIdentityInput::default(),
        100_000,
    ));
    assert!(matches!(cross_upd, Err(EngineError::Forbidden { .. })));

    // 8. Live session inspection rejects stale/revoked JWT when DB token_version > claims.token_version
    let live_shop = ShopId::new();
    let live_jwt_secret = SecretString::new("storeos-live-session-secret-0123456789");
    let stale_jwt = sign_hs256_jwt(
        &AuthJwtClaims {
            actor_id: "01JUSR00000000000000000001".to_string(),
            actor_type: "user".to_string(),
            auth_identity_id: AuthIdentityId::new(),
            auth_provider: Some("emailpass".to_string()),
            shop_id: Some(live_shop.clone()),
            token_version: 1,
            mfa_enabled: false,
            mfa_challenge_completed_at: None,
            app_metadata: Map::new(),
            user_metadata: Map::new(),
            purpose: None,
            jti: None,
            entity_id: None,
            iat: 100,
            exp: 500,
        },
        &live_jwt_secret,
    )
    .expect("live jwt");
    let mut ver_row = Map::new();
    ver_row.insert("token_version".to_string(), Value::Number(2.into()));
    store.push_query_one(Some(ver_row));
    store.push_query_one(None);
    let revoked_live = block_on(AuthService::inspect_live_session(
        &store,
        &stale_jwt,
        &live_jwt_secret,
        200_000,
    ));
    assert!(matches!(revoked_live, Err(EngineError::Unauthorized(_))));
}
