//! Kong + APISIX + Hyperswitch + OwnPay Edge API Gateway Pipeline,
//! Typed Auth Extractors, Idempotency Guard, Rate Limiter/Circuit Breaker, and Error Envelopes.

pub mod actor_helpers;
pub mod auth_extractors;
pub mod auth_extractors_ops;
pub mod edge_guard;
pub mod envelope;
pub mod idempotency;
pub mod pre_ingress;
pub mod rate_limit_breaker;

use crate::state::AppState;
use axum::body::Body;
use axum::http::Request;
use axum::response::Response;
use axum::Router;
use edge_guard::GatewayService;

pub use edge_guard::GatewayConfig;

/// Wraps an `axum::Router<AppState>` OUTSIDE its routing table with `GatewayService`
/// so malformed URIs (`;`, `%2e`), duplicate headers, CORS `OPTIONS`, rate limits, and
/// `ControlFlow` response security headers + audit logs ALWAYS run on every request.
pub fn build_gateway_router(
    state: AppState,
    inner: Router<AppState>,
    cfg: GatewayConfig,
) -> GatewayService<Router> {
    let stateful_router = inner.with_state(state.clone());
    GatewayService::new(stateful_router, state, cfg)
}

pub type GatewayRequest = Request<Body>;
pub type GatewayResponse = Response<Body>;
