//! Primary Typed Fail-Closed Axum Request Extractors (`PublicRoute`, `StorefrontCtx`,
//! `MerchantAdminCtx`), re-exporting all 7 extractors uniformly.

use crate::gateway::actor_helpers::{
    edge_from_parts, extract_bearer_or_cookie, header_str, load_store_tenant_meta,
    reject_spoofed_shop_header, resolve_merchant_membership,
};
use crate::gateway::edge_guard::{enforce_cookie_csrf_guard, EdgeRequestContext};
use crate::gateway::envelope::ApiError;
use crate::state::AppState;
use axum::extract::FromRequestParts;
use axum::http::header;
use axum::http::request::Parts;
use storeos_api_key::ApiKeyService;
use storeos_auth::verify_hs256_jwt;
use storeos_kernel::types::{
    Actor, CustomerId, EngineError, PublishableKeyId, RequestContext, SecretString,
};
use storeos_mod_common::guards::{guard_read, guard_self_serve_billing, guard_write};
use storeos_rbac::assignment_service::RbacAssignmentService;

pub use crate::gateway::auth_extractors_ops::{
    PlatformAdminCtx, RiderCtx, VendorCtx, WebhookRawBytes,
};

#[derive(Clone, Debug)]
pub struct PublicRoute {
    pub edge: EdgeRequestContext,
}

impl FromRequestParts<AppState> for PublicRoute {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        Ok(Self { edge })
    }
}

#[derive(Clone, Debug)]
pub struct StorefrontCtx {
    pub edge: EdgeRequestContext,
    pub ctx: RequestContext,
}

impl FromRequestParts<AppState> for StorefrontCtx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        let req_id = edge.request_id.clone();
        let headers = parts.headers.clone();
        let pk_raw = header_str(&headers, "x-publishable-key")
            .ok_or_else(|| EngineError::Unauthorized("Missing x-publishable-key header".into()))
            .map_err(ApiError::from)?
            .to_string();
        let origin_opt = headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bearer_opt = extract_bearer_or_cookie(&headers).map(|(t, _)| t);

        let now_secs = u64::try_from(edge.now_ms.div_euclid(1_000).max(0)).unwrap_or(0);
        if state.is_negative_auth_cached(&pk_raw, now_secs) {
            return Err(ApiError::from(EngineError::Unauthorized(
                "Invalid publishable API key".into(),
            )));
        }

        let jwt_secret = state.jwt_secret().clone();
        let now_ms = edge.now_ms;
        let state_clone = state.clone();
        let pk_for_cache = pk_raw.clone();

        let res = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let resolved = match ApiKeyService::resolve_publishable_key(
                        env.store(),
                        &pk_raw,
                        origin_opt.as_deref(),
                        now_ms,
                    )
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            state_clone.record_negative_auth(&pk_for_cache, now_secs);
                            return Err(e);
                        }
                    };
                    reject_spoofed_shop_header(&headers, &resolved.shop_id)?;
                    let (currency, sub_state) =
                        load_store_tenant_meta(env.store(), &resolved.shop_id).await?;

                    let mut customer_id: Option<CustomerId> = None;
                    if let Some(tok) = bearer_opt {
                        let claims =
                            verify_hs256_jwt(&SecretString::new(tok), &jwt_secret, now_ms)?;
                        if claims.actor_type == "customer" {
                            if let Some(claim_shop) = &claims.shop_id
                                && claim_shop != &resolved.shop_id
                            {
                                return Err(EngineError::Forbidden {
                                    resource: "customer_session".to_string(),
                                    operation: "cross_shop_token".to_string(),
                                });
                            }
                            let cid_raw = claims.entity_id.unwrap_or(claims.actor_id);
                            customer_id = Some(CustomerId::parse(&cid_raw)?);
                        }
                    }

                    let actor = Actor::PublishableStorefront {
                        key_id: PublishableKeyId::parse(resolved.id.as_str())?,
                        shop_id: resolved.shop_id.clone(),
                        customer_id,
                        sales_channel_id: resolved.sales_channel_ids.into_iter().next(),
                        origin: origin_opt.unwrap_or_else(|| "https://localhost".to_string()),
                    };
                    RequestContext::try_new(resolved.shop_id, actor, currency, sub_state)
                })
            })
            .await;

        let ctx = res.and_then(|r| r).map_err(|e| {
            let mut api_err = ApiError::from(e);
            api_err.public_message = format!("[{req_id}] {}", api_err.public_message);
            api_err
        })?;
        Ok(Self { edge, ctx })
    }
}

#[derive(Clone, Debug)]
pub struct MerchantAdminCtx {
    pub edge: EdgeRequestContext,
    pub ctx: RequestContext,
}

impl MerchantAdminCtx {
    pub fn guard_read(&self, resource: &str, op: &str) -> Result<(), EngineError> {
        guard_read(&self.ctx, &self.ctx.shop_id, resource, op)
    }

    pub fn guard_write(&self, resource: &str, op: &str) -> Result<(), EngineError> {
        guard_write(&self.ctx, &self.ctx.shop_id, resource, op)
    }

    pub fn guard_self_serve_billing(&self, resource: &str, op: &str) -> Result<(), EngineError> {
        guard_self_serve_billing(&self.ctx, &self.ctx.shop_id, resource, op)
    }
}

impl FromRequestParts<AppState> for MerchantAdminCtx {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let edge = edge_from_parts(parts)?;
        let headers = parts.headers.clone();
        let method = parts.method.as_str().to_string();
        let now_secs = u64::try_from(edge.now_ms.div_euclid(1_000).max(0)).unwrap_or(0);
        let now_ms = edge.now_ms;
        let secret_key_opt = header_str(&headers, "x-api-key")
            .filter(|s| s.starts_with("sk_"))
            .map(ToString::to_string);
        let bearer_cookie = extract_bearer_or_cookie(&headers);
        let jwt_secret = state.jwt_secret().clone();
        let state_clone = state.clone();
        let host = edge.hostname.clone();

        let res = state
            .try_run_local(move |env| {
                Box::pin(async move {
                    let (shop_id, actor) = if let Some(raw_sk) = secret_key_opt {
                        if state_clone.is_negative_auth_cached(&raw_sk, now_secs) {
                            return Err(EngineError::Unauthorized("Invalid API key".into()));
                        }
                        let authed = match ApiKeyService::authenticate_secret_key(
                            env.store(),
                            None,
                            &SecretString::new(raw_sk.clone()),
                            now_ms,
                        )
                        .await?
                        {
                            Some(k) => k,
                            None => {
                                state_clone.record_negative_auth(&raw_sk, now_secs);
                                return Err(EngineError::Unauthorized(
                                    "Invalid or revoked secret key".into(),
                                ));
                            }
                        };
                        reject_spoofed_shop_header(&headers, &authed.shop_id)?;
                        if state_clone.should_touch_api_key_last_used(authed.id.as_str(), now_ms) {
                            let _ = ApiKeyService::touch_last_used(
                                env.store(),
                                &authed.shop_id,
                                &authed.id,
                                now_ms,
                            )
                            .await;
                        }
                        let perms = RbacAssignmentService::load_actor_effective_permissions(
                            env.store(),
                            &authed.shop_id,
                            "api_key",
                            authed.id.as_str(),
                            Some(authed.created_by.as_str()),
                        )
                        .await?;
                        let s_id = authed.shop_id.clone();
                        (
                            s_id.clone(),
                            Actor::SecretApiKey {
                                key_id: authed.id,
                                shop_id: s_id,
                                permissions: perms,
                            },
                        )
                    } else if let Some((tok, from_cookie)) = bearer_cookie {
                        let claims =
                            verify_hs256_jwt(&SecretString::new(tok), &jwt_secret, now_ms)?;
                        if from_cookie {
                            enforce_cookie_csrf_guard(
                                &method,
                                &headers,
                                &host,
                                &jwt_secret,
                                &claims.actor_id,
                                now_ms,
                            )?;
                        }
                        resolve_merchant_membership(&env, &claims, &headers).await?
                    } else {
                        return Err(EngineError::Unauthorized(
                            "Missing merchant Bearer token or secret API key".into(),
                        ));
                    };

                    let (currency, sub_state) =
                        load_store_tenant_meta(env.store(), &shop_id).await?;
                    RequestContext::try_new(shop_id, actor, currency, sub_state)
                })
            })
            .await;

        let ctx = res.and_then(|r| r).map_err(ApiError::from)?;
        Ok(Self { edge, ctx })
    }
}
