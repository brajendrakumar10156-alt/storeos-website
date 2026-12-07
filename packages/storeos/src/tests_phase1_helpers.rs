#![allow(clippy::expect_used)]

use crate::state::AppState;
#[cfg(feature = "surface-commerce")]
use crate::tests_fixtures::mint_test_jwt;
#[cfg(feature = "surface-commerce")]
use storeos_customer::{CreateCustomerInput, CustomerPiiKeys, CustomerService};
use storeos_kernel::db::SqlStmt;
#[cfg(feature = "surface-commerce")]
use storeos_kernel::types::{CustomerId, EngineError, SecretString};
use storeos_kernel::types::{
    Actor, CurrencyCode, RequestContext, RoleId, ShopId, SubscriptionState, UlidId, UserId,
};

#[cfg(feature = "surface-commerce")]
pub fn test_pii_keys() -> CustomerPiiKeys {
    CustomerPiiKeys::try_new(
        SecretString::new("storeos_cust_seal_key_32bytes_min!"),
        SecretString::new("storeos_cust_hmac_key_32bytes_min!"),
    )
    .expect("pii keys")
}

pub fn owner_ctx(shop: &ShopId, uid: &UserId) -> RequestContext {
    RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: uid.clone(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec![],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner_ctx")
}

pub async fn seed_owner_membership(state: &AppState, shop: &ShopId, uid: &UserId, now: i64) {
    seed_membership_with_role(state, shop, uid, "owner", r#"["*:*"]"#, true, now).await;
}

pub async fn seed_staff_membership(
    state: &AppState,
    shop: &ShopId,
    uid: &UserId,
    role_preset: &str,
    perms_json: &str,
    now: i64,
) {
    seed_membership_with_role(state, shop, uid, role_preset, perms_json, false, now).await;
}

async fn seed_membership_with_role(
    state: &AppState,
    shop: &ShopId,
    uid: &UserId,
    role_preset: &str,
    perms_json: &str,
    is_owner: bool,
    now: i64,
) {
    let shop_c = shop.clone();
    let uid_c = uid.clone();
    let preset_c = role_preset.to_string();
    let perms_c = perms_json.to_string();
    state
        .try_run_local(move |env| {
            Box::pin(async move {
                let mem_id = UlidId::new().to_string();
                let role_id = RoleId::new().to_string();
                let email = format!("member+{}@example.in", uid_c.as_str().to_ascii_lowercase());
                env.store()
                    .exec_batch_atomic(vec![
                        SqlStmt::new(
                            "INSERT OR IGNORE INTO users (id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                             VALUES (?, ?, 'Store', 'Member', NULL, '{}', 1, ?, ?, NULL)",
                            vec![(&uid_c).into(), email.into(), now.into(), now.into()],
                        ),
                        SqlStmt::new(
                            "INSERT OR IGNORE INTO shop_memberships (id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, allowed_shift_start_ist, allowed_shift_end_ist, version, created_at_ms, updated_at_ms, deleted_at_ms)
                             VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, NULL, NULL, 1, ?, ?, NULL)",
                            vec![mem_id.into(), (&shop_c).into(), (&uid_c).into(), role_id.into(), preset_c.into(), perms_c.into(), is_owner.into(), now.into(), now.into()],
                        ),
                    ])
                    .await
                    .map(|_| ())
            })
        })
        .await
        .expect("run local")
        .expect("seed membership");
}

#[cfg(feature = "surface-commerce")]
pub async fn seed_test_customer(state: &AppState, shop: &ShopId, uid: &UserId, email: &str, now: i64) -> (CustomerId, String) {
    let shop_c = shop.clone();
    let ctx = owner_ctx(shop, uid);
    let em = email.to_string();
    let cid = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let keys = test_pii_keys();
                let dto = CustomerService::create_customer(
                    env.store(), &env.event_sink, &ctx, &keys,
                    CreateCustomerInput { email: Some(em), first_name: Some("Asha".into()), ..Default::default() },
                    now,
                )
                .await?;
                Ok::<_, EngineError>(dto.id)
            })
        })
        .await
        .expect("run local")
        .expect("create customer");
    let jwt = mint_test_jwt(state, "customer", cid.as_str(), Some(cid.as_str()), Some(&shop_c), now);
    (cid, jwt)
}
