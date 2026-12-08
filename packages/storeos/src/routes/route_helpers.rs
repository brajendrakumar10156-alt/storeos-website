//! Shared zero-boilerplate JSON handler executors and cursor helpers for orchestrator routes.

use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse, CursorPageParams};
use crate::state::{AppState, LocalEnv};
use axum::http::StatusCode;
use axum::response::Response;
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use storeos_kernel::types::{EngineError, PageSize, PaginatedResponse, RequestContext};

pub(crate) async fn exec_json<F>(
    state: &AppState,
    req_id: String,
    status: StatusCode,
    job: F,
) -> Response
where
    F: FnOnce(Rc<LocalEnv>) -> Pin<Box<dyn Future<Output = Result<Value, EngineError>>>>
        + Send
        + 'static,
{
    let res = state.try_run_local(job).await.and_then(|r| r);
    match res {
        Ok(v) => ApiResponse::with_status(status, req_id, v, None, false, false),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

pub(crate) fn filtered_page_json<T: Serialize>(
    ctx: &RequestContext,
    page: &PaginatedResponse<T>,
    disallowed: &[&str],
) -> Result<Value, EngineError> {
    to_filtered_api_value(ctx, page, disallowed)
}

pub(crate) fn clamp_page_size(raw: Option<u32>) -> Result<PageSize, EngineError> {
    let n = raw.unwrap_or(20).clamp(1, 100);
    PageSize::try_new(n)
}

#[allow(dead_code)]
pub(crate) fn clamp_cursor_limit(q: &CursorPageParams) -> Result<PageSize, EngineError> {
    PageSize::try_new(q.clamped_limit())
}
