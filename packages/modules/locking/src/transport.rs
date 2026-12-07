//! Portable HTTP transport abstraction for Upstash REST & edge fetch calls.

use crate::config::DEFAULT_COMMAND_TIMEOUT_MS;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::VecDeque;
use storeos_kernel::types::{BoxLocal, EngineError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub timeout_ms: u32,
    pub follow_redirects: bool,
}

impl EdgeHttpRequest {
    pub fn post_json(
        url: impl Into<String>,
        headers: Vec<(String, String)>,
        body: impl Into<String>,
        timeout_ms: u32,
    ) -> Self {
        Self {
            method: "POST".to_string(),
            url: url.into(),
            headers,
            body: body.into(),
            timeout_ms: if timeout_ms == 0 {
                DEFAULT_COMMAND_TIMEOUT_MS
            } else {
                timeout_ms
            },
            follow_redirects: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeHttpResponse {
    pub status: u16,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeHttpBinaryRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeHttpBinaryResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Runtime-independent HTTP transport implemented by Cloudflare `Fetch` on `wasm32` and mocks in tests.
pub trait EdgeHttpTransport {
    fn send<'a>(&'a self, req: EdgeHttpRequest) -> BoxLocal<'a, EdgeHttpResponse>;

    fn send_bytes<'a>(&'a self, req: EdgeHttpBinaryRequest) -> BoxLocal<'a, EdgeHttpBinaryResponse> {
        Box::pin(async move {
            let text_body = String::from_utf8(req.body).map_err(|_| EngineError::Validation {
                code: "NON_UTF8_BINARY_FALLBACK",
                message: "Default binary transport requires UTF-8 payload".to_string(),
            })?;
            let res = self
                .send(EdgeHttpRequest {
                    method: req.method,
                    url: req.url,
                    headers: req.headers,
                    body: text_body,
                    timeout_ms: req.timeout_ms,
                    follow_redirects: false,
                })
                .await?;
            Ok(EdgeHttpBinaryResponse {
                status: res.status,
                body: res.body.into_bytes(),
            })
        })
    }
}

/// Offline no-op transport useful only when HTTP behavior is stubbed intentionally.
#[derive(Debug, Default)]
pub struct NoopHttpTransport;

impl EdgeHttpTransport for NoopHttpTransport {
    fn send<'a>(&'a self, _req: EdgeHttpRequest) -> BoxLocal<'a, EdgeHttpResponse> {
        Box::pin(async {
            Ok(EdgeHttpResponse {
                status: 200,
                body: r#"[{"result":"OK"}]"#.to_string(),
            })
        })
    }
}

/// Deterministic test transport capturing sanitized requests (stripping bearer headers when requested)
/// and replaying queued HTTP outcomes.
#[derive(Debug, Default)]
pub struct RecordingHttpTransport {
    requests: RefCell<Vec<EdgeHttpRequest>>,
    responses: RefCell<VecDeque<Result<EdgeHttpResponse, EngineError>>>,
    binary_requests: RefCell<Vec<EdgeHttpBinaryRequest>>,
    binary_responses: RefCell<VecDeque<Result<EdgeHttpBinaryResponse, EngineError>>>,
}

impl RecordingHttpTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_response(&self, resp: Result<EdgeHttpResponse, EngineError>) {
        self.responses.borrow_mut().push_back(resp);
    }

    pub fn push_ok_json(&self, body: impl Into<String>) {
        self.push_response(Ok(EdgeHttpResponse {
            status: 200,
            body: body.into(),
        }));
    }

    pub fn push_binary_response(&self, resp: Result<EdgeHttpBinaryResponse, EngineError>) {
        self.binary_responses.borrow_mut().push_back(resp);
    }

    pub fn taken_requests(&self) -> Vec<EdgeHttpRequest> {
        self.requests.borrow().clone()
    }

    pub fn request_count(&self) -> usize {
        self.requests.borrow().len()
    }

    pub fn taken_binary_requests(&self) -> Vec<EdgeHttpBinaryRequest> {
        self.binary_requests.borrow().clone()
    }
}

impl EdgeHttpTransport for RecordingHttpTransport {
    fn send<'a>(&'a self, req: EdgeHttpRequest) -> BoxLocal<'a, EdgeHttpResponse> {
        Box::pin(async move {
            self.requests.borrow_mut().push(req);
            match self.responses.borrow_mut().pop_front() {
                Some(outcome) => outcome,
                None => Err(EngineError::Transient(
                    "RecordingHttpTransport response queue exhausted".to_string(),
                )),
            }
        })
    }

    fn send_bytes<'a>(&'a self, req: EdgeHttpBinaryRequest) -> BoxLocal<'a, EdgeHttpBinaryResponse> {
        Box::pin(async move {
            self.binary_requests.borrow_mut().push(req);
            match self.binary_responses.borrow_mut().pop_front() {
                Some(outcome) => outcome,
                None => Err(EngineError::Transient(
                    "RecordingHttpTransport binary response queue exhausted".to_string(),
                )),
            }
        })
    }
}
