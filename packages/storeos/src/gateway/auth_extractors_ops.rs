//! Typed Fail-Closed Operational Auth Extractors (`VendorCtx`, `RiderCtx`,
//! `PlatformAdminCtx`, `WebhookRawBytes`).

use crate::gateway::actor_helpers::{
    edge_from_parts, extract_bearer_or_cookie, header_str, load_store_tenant_meta,
    reject_spoofed_shop_header,
};
use crate::gateway::edge_guard::EdgeRequestContext;
use crate::gateway::envelope::{mask_cross_tenant_error, ApiError};
use crate::state::AppState;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use serde_json::Value;
use storeos_auth::verify_hs256_jwt;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, RequestContext, RiderId, RoleId, SecretString, ShopId,
    SubscriptionState, UserId,
};
use storeos_mod_common::guards::{guard_platform_read, guard_platform_write};

#[derive(Clone, Debug)]
pub struct VendorCtx {
    pub edge: EdgeRequestContext,
    pub ctx: RequestContext,
    pub vendor_id: String,
}

impl VendorCtx {
    pub fn mask_idor(&self, err: EngineError, entity: &str, id: &str) -> EngineError {
        mask_cross_tenant_error(err, entity, id)
    }
}

impl FromRequestParts<AppState> for VendorCtx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        let headers = parts.headers.clone();
        let jwt_secret = state.jwt_secret().clone();
        let (tok, _) = extract_bearer_or_cookie(&headers)
            .ok_or_else(|| ApiError::from(EngineError::Unauthorized("Missing vendor token".into())))?;
        let now_ms = edge.now_ms;

        let res = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let claims =
                        verify_hs256_jwt(&SecretString::new(tok), &jwt_secret, now_ms)?;
                    let shop_id = claims
                        .shop_id
                        .clone()
                        .ok_or_else(|| EngineError::Unauthorized("Vendor token missing shop_id".into()))?;
                    reject_spoofed_shop_header(&headers, &shop_id)?;

                    let member = env
                        .store()
                        .query_one_opt(
                            "SELECT vendor_id, member_state FROM orchestrator_vendor_members \
                             WHERE shop_id = ? AND user_id = ? AND member_state = 'ACTIVE' LIMIT 1",
                            vec![(&shop_id).into(), claims.actor_id.clone().into()],
                        )
                        .await?
                        .ok_or_else(|| EngineError::NotFound {
                            entity: "vendor_portal".to_string(),
                            id: "self".to_string(),
                        })?;

                    let vendor_id = member
                        .get("vendor_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(claimed_vid) = header_str(&headers, "x-vendor-id")
                        && claimed_vid != vendor_id
                    {
                        return Err(EngineError::NotFound {
                            entity: "vendor".to_string(),
                            id: claimed_vid.to_string(),
                        });
                    }

                    let (currency, sub_state) =
                        load_store_tenant_meta(env.store(), &shop_id).await?;
                    let actor = Actor::MerchantMember {
                        user_id: UserId::parse(&claims.actor_id)?,
                        shop_id: shop_id.clone(),
                        role_id: RoleId::new(),
                        is_owner: false,
                        permissions: vec![
                            "product:read".into(),
                            "product:write".into(),
                            "product:create".into(),
                            "product:update".into(),
                            "order:read".into(),
                            "fulfillment:read".into(),
                            "fulfillment:write".into(),
                            "fulfillment:update".into(),
                            "packing_slip:create".into(),
                            "shipment:create".into(),
                            "scan_anomaly:create".into(),
                            "ndr_event:update".into(),
                        ],
                    };
                    let ctx = RequestContext::try_new(shop_id, actor, currency, sub_state)?;
                    Ok((ctx, vendor_id))
                })
            })
            .await;

        let (ctx, vendor_id) = res.and_then(|r| r).map_err(ApiError::from)?;
        Ok(Self {
            edge,
            ctx,
            vendor_id,
        })
    }
}

#[derive(Clone, Debug)]
pub struct RiderCtx {
    pub edge: EdgeRequestContext,
    pub ctx: RequestContext,
    pub rider_id: RiderId,
}

impl FromRequestParts<AppState> for RiderCtx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        let headers = parts.headers.clone();
        let jwt_secret = state.jwt_secret().clone();
        let (tok, _) = extract_bearer_or_cookie(&headers)
            .ok_or_else(|| ApiError::from(EngineError::Unauthorized("Missing rider token".into())))?;
        let now_ms = edge.now_ms;

        let res = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let claims =
                        verify_hs256_jwt(&SecretString::new(tok), &jwt_secret, now_ms)?;
                    if claims.actor_type != "rider" {
                        return Err(EngineError::Forbidden {
                            resource: "rider_portal".to_string(),
                            operation: "rider_actor_required".to_string(),
                        });
                    }
                    let shop_id = claims
                        .shop_id
                        .clone()
                        .ok_or_else(|| EngineError::Unauthorized("Rider token missing shop_id".into()))?;
                    reject_spoofed_shop_header(&headers, &shop_id)?;
                    let rider_raw = claims.entity_id.unwrap_or_else(|| claims.actor_id.clone());
                    let rider_id = RiderId::parse(&rider_raw)?;
                    let (currency, sub_state) =
                        load_store_tenant_meta(env.store(), &shop_id).await?;
                    let actor = Actor::Rider {
                        rider_id: rider_id.clone(),
                        shop_id: shop_id.clone(),
                        user_id: UserId::parse(&claims.actor_id).ok(),
                        permissions: storeos_kernel::rbac::rider_default_permissions()
                            .iter()
                            .map(ToString::to_string)
                            .collect(),
                    };
                    let ctx = RequestContext::try_new(shop_id, actor, currency, sub_state)?;
                    Ok((ctx, rider_id))
                })
            })
            .await;

        let (ctx, rider_id) = res.and_then(|r| r).map_err(ApiError::from)?;
        Ok(Self {
            edge,
            ctx,
            rider_id,
        })
    }
}

#[derive(Clone, Debug)]
pub struct PlatformAdminCtx {
    pub edge: EdgeRequestContext,
    pub ctx: RequestContext,
}

impl PlatformAdminCtx {
    pub fn guard_platform_read(&self, resource: &str, op: &str) -> Result<(), EngineError> {
        guard_platform_read(&self.ctx, resource, op)
    }

    pub fn guard_platform_write(&self, resource: &str, op: &str) -> Result<(), EngineError> {
        guard_platform_write(&self.ctx, resource, op)
    }
}

impl FromRequestParts<AppState> for PlatformAdminCtx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        let headers = parts.headers.clone();
        let jwt_secret = state.jwt_secret().clone();
        let (tok, _) = extract_bearer_or_cookie(&headers)
            .ok_or_else(|| ApiError::from(EngineError::Unauthorized("Missing platform token".into())))?;
        let now_ms = edge.now_ms;

        let claims = verify_hs256_jwt(&SecretString::new(tok), &jwt_secret, now_ms)
            .map_err(ApiError::from)?;
        if claims.actor_type != "platform_admin" {
            return Err(ApiError::from(EngineError::Forbidden {
                resource: "platform_admin".to_string(),
                operation: "platform_role_required".to_string(),
            }));
        }

        let perms: Vec<String> = claims
            .app_metadata
            .get("platform_permissions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|p| *p != "*:*")
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        if perms.is_empty() {
            return Err(ApiError::from(EngineError::Forbidden {
                resource: "platform_admin".to_string(),
                operation: "scoped_platform_permission_required".to_string(),
            }));
        }

        let uid = UserId::parse(&claims.actor_id).map_err(ApiError::from)?;
        let anchor_shop = claims.shop_id.unwrap_or_else(ShopId::new);
        let ctx = RequestContext::try_new(
            anchor_shop,
            Actor::PlatformAdmin { user_id: uid },
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .map(|c| c.with_platform_permissions(perms))
        .map_err(ApiError::from)?;

        Ok(Self { edge, ctx })
    }
}

#[derive(Clone, Debug)]
pub struct WebhookRawBytes {
    pub edge: EdgeRequestContext,
    pub headers: HeaderMap,
    pub raw_body: Bytes,
}

impl FromRequest<AppState> for WebhookRawBytes {
    type Rejection = ApiError;

    async fn from_request(req: Request<Body>, _state: &AppState) -> Result<Self, Self::Rejection> {
        let (parts, _body) = req.into_parts();
        let edge = edge_from_parts(&parts)?;
        let raw_body = edge.body_bytes.clone();
        Ok(Self {
            edge,
            headers: parts.headers,
            raw_body,
        })
    }
}
