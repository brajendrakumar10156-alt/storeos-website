//! Shared DB/JWT resolution helpers for typed gateway auth extractors (`<= 180` lines).

use crate::gateway::edge_guard::{extract_cookie_value, EdgeRequestContext};
use crate::gateway::envelope::ApiError;
use crate::state::LocalEnv;
use axum::http::request::Parts;
use axum::http::HeaderMap;
use serde_json::Value;
use storeos_auth::AuthJwtClaims;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RoleId, ShopId, SubscriptionState, UserId,
};
use storeos_rbac::assignment_service::RbacAssignmentService;

pub(crate) fn edge_from_parts(parts: &Parts) -> Result<EdgeRequestContext, ApiError> {
    parts
        .extensions
        .get::<EdgeRequestContext>()
        .cloned()
        .ok_or_else(|| {
            ApiError::from(EngineError::Permanent(
                "Missing EdgeRequestContext extension".to_string(),
            ))
        })
}

pub(crate) fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn extract_bearer_or_cookie(headers: &HeaderMap) -> Option<(String, bool)> {
    if let Some(auth) = header_str(headers, "authorization")
        && let Some(tok) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    {
        let clean = tok.trim();
        if !clean.is_empty() {
            return Some((clean.to_string(), false));
        }
    }
    if let Some(cookie) = extract_cookie_value(headers, "storeos_session")
        && !cookie.is_empty()
    {
        return Some((cookie, true));
    }
    None
}

pub(crate) fn reject_spoofed_shop_header(
    headers: &HeaderMap,
    verified_shop: &ShopId,
) -> Result<(), EngineError> {
    if let Some(claimed_shop) = header_str(headers, "x-shop-id")
        && claimed_shop != verified_shop.as_str()
    {
        return Err(EngineError::Forbidden {
            resource: "tenant_header".to_string(),
            operation: "forged_shop_id_header".to_string(),
        });
    }
    Ok(())
}

pub(crate) async fn load_store_tenant_meta(
    store: &dyn SqlStore,
    shop_id: &ShopId,
) -> Result<(CurrencyCode, SubscriptionState), EngineError> {
    let row = store
        .query_one_opt(
            "SELECT subscription_state FROM stores WHERE id = ? AND deleted_at_ms IS NULL",
            vec![shop_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "store".to_string(),
            id: shop_id.to_string(),
        })?;

    let sub_str = row
        .get("subscription_state")
        .and_then(Value::as_str)
        .unwrap_or("TRIAL");
    let sub_state = match sub_str.to_ascii_uppercase().as_str() {
        "ACTIVE" => SubscriptionState::Active,
        "PAST_DUE_GRACE" => SubscriptionState::PastDueGrace,
        "HALTED" => SubscriptionState::Halted,
        _ => SubscriptionState::Trial,
    };

    let cur_row = store
        .query_one_opt(
            "SELECT currency_code FROM store_currencies WHERE shop_id = ? ORDER BY is_default DESC LIMIT 1",
            vec![shop_id.into()],
        )
        .await?;
    let currency = cur_row
        .and_then(|r| r.get("currency_code").and_then(Value::as_str).map(ToString::to_string))
        .and_then(|c| CurrencyCode::parse(&c).ok())
        .unwrap_or(CurrencyCode::INR);

    Ok((currency, sub_state))
}

pub(crate) async fn resolve_merchant_membership(
    env: &LocalEnv,
    claims: &AuthJwtClaims,
    headers: &HeaderMap,
) -> Result<(ShopId, Actor), EngineError> {
    if !matches!(claims.actor_type.as_str(), "user" | "merchant" | "admin") {
        return Err(EngineError::Forbidden {
            resource: "merchant_admin".to_string(),
            operation: "non_merchant_actor_blocked".to_string(),
        });
    }
    let user_id = UserId::parse(&claims.actor_id)?;
    let target_shop = claims
        .shop_id
        .clone()
        .ok_or_else(|| EngineError::Unauthorized("Token missing tenant shop_id scope".into()))?;
    reject_spoofed_shop_header(headers, &target_shop)?;

    let row = env
        .store()
        .query_one_opt(
            "SELECT role_id, custom_permissions_json, is_owner, is_active, token_version \
             FROM shop_memberships WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL",
            vec![(&target_shop).into(), (&user_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::Forbidden {
            resource: "shop_membership".to_string(),
            operation: "membership_required".to_string(),
        })?;

    if row.get("is_active").and_then(Value::as_i64).unwrap_or(0) == 0 {
        return Err(EngineError::Forbidden {
            resource: "shop_membership".to_string(),
            operation: "membership_inactive".to_string(),
        });
    }
    let db_ver = row.get("token_version").and_then(Value::as_i64).unwrap_or(1);
    if claims.token_version < db_ver {
        return Err(EngineError::Unauthorized("Session token version revoked".into()));
    }

    let is_owner = row.get("is_owner").and_then(Value::as_i64).unwrap_or(0) != 0;
    let role_id = row
        .get("role_id")
        .and_then(Value::as_str)
        .and_then(|s| RoleId::parse(s).ok())
        .unwrap_or_else(RoleId::new);

    let mut perms: Vec<String> = row
        .get("custom_permissions_json")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();
    let rbac_perms = RbacAssignmentService::load_actor_effective_permissions(
        env.store(),
        &target_shop,
        "user",
        user_id.as_str(),
        None,
    )
    .await?;
    for p in rbac_perms {
        if !perms.contains(&p) {
            perms.push(p);
        }
    }

    Ok((
        target_shop.clone(),
        Actor::MerchantMember {
            user_id,
            shop_id: target_shop,
            role_id,
            is_owner,
            permissions: perms,
        },
    ))
}
