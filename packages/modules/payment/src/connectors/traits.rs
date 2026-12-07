//! Shared gateway connector trait, redacted credential containers, currency-safe amount formatters,
//! HTTP transport DTOs, and webhook payload contracts (`Zero duplication` base layer).

use crate::models::{AttemptStatus, GatewayEnvironment, PaymentMethodKind};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::security::hmac::encode_base64_standard;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, SecretString};
use url::form_urlencoded;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GatewayAmountFormat {
    MinorInteger,
    MinorString,
    MajorDecimalString,
}

#[derive(Clone, Debug)]
pub struct ConnectorCredentials {
    pub environment: GatewayEnvironment,
    pub key_id: String,
    pub api_secret: SecretString,
    pub secondary_secret: Option<SecretString>,
    pub webhook_secret: Option<SecretString>,
    pub oauth_token: Option<SecretString>,
    pub extra: Map<String, Value>,
}

impl ConnectorCredentials {
    pub fn sandbox_or_live<T>(&self, sandbox_val: T, live_val: T) -> T {
        match self.environment {
            GatewayEnvironment::Sandbox => sandbox_val,
            GatewayEnvironment::Live => live_val,
        }
    }

    pub fn require_non_empty_id(&self, label: &str) -> Result<&str, EngineError> {
        let trimmed = self.key_id.trim();
        if trimmed.is_empty() {
            return Err(EngineError::Validation {
                code: "MISSING_GATEWAY_KEY_ID",
                message: format!("Gateway credential '{label}' is required"),
            });
        }
        Ok(trimmed)
    }

    pub fn require_secret(&self, label: &str) -> Result<&str, EngineError> {
        let s = self.api_secret.expose_secret().trim();
        if s.is_empty() {
            return Err(EngineError::Validation {
                code: "MISSING_GATEWAY_SECRET",
                message: format!("Gateway secret '{label}' is required"),
            });
        }
        Ok(s)
    }

    pub fn require_secondary(&self, label: &str) -> Result<&str, EngineError> {
        self.secondary_secret
            .as_ref()
            .map(|s| s.expose_secret().trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::Validation {
                code: "MISSING_GATEWAY_SECONDARY_SECRET",
                message: format!("Secondary gateway credential '{label}' is required"),
            })
    }

    pub fn require_webhook_secret(&self) -> Result<&[u8], EngineError> {
        self.webhook_secret
            .as_ref()
            .map(|s| s.expose_secret().trim().as_bytes())
            .filter(|b| !b.is_empty())
            .ok_or_else(|| {
                EngineError::Unauthorized("Gateway webhook verification secret is not configured".into())
            })
    }

    pub fn extra_str(&self, key: &str) -> Option<&str> {
        self.extra
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayHttpResponse {
    pub status_code: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewayPaymentRequest {
    pub reference_id: String,
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
    pub manual_capture: bool,
    pub method_kind: PaymentMethodKind,
    pub idempotency_key: String,
    pub customer_email: Option<String>,
    pub customer_phone: Option<String>,
    pub redirect_url: Option<String>,
    pub callback_url: Option<String>,
    pub description: Option<String>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewayCaptureRequest {
    pub connector_payment_id: String,
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewayVoidRequest {
    pub connector_payment_id: String,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewayRefundRequest {
    pub connector_payment_id: String,
    pub connector_capture_id: Option<String>,
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
    pub reason: Option<String>,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewaySyncRequest {
    pub connector_payment_id: String,
    pub merchant_reference_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedGatewayPayment {
    pub connector_order_id: Option<String>,
    pub connector_payment_id: Option<String>,
    pub status: AttemptStatus,
    pub redirect_url: Option<String>,
    pub client_secret_or_token: Option<String>,
    pub reported_amount_minor: Option<i64>,
    pub reported_currency: Option<CurrencyCode>,
    pub raw_status_label: String,
}

#[derive(Clone, Debug)]
pub struct IncomingWebhookInput<'a> {
    pub headers: &'a [(String, String)],
    pub raw_body: &'a [u8],
    pub now_secs: i64,
    pub max_skew_secs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WebhookDomainKind {
    PaymentAuthorized,
    PaymentCaptured,
    PaymentFailed,
    RefundSucceeded,
    RefundFailed,
    DisputeOpened,
    IgnoredInfoEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedWebhookEvent {
    pub external_event_id: String,
    pub event_kind: WebhookDomainKind,
    pub connector_payment_id: Option<String>,
    pub connector_order_id: Option<String>,
    pub connector_refund_id: Option<String>,
    pub amount_minor: Option<i64>,
    pub currency: Option<CurrencyCode>,
    pub raw_event_name: String,
}

pub trait PaymentGatewayConnector {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn amount_format(&self) -> GatewayAmountFormat;
    fn supported_currencies(&self) -> &'static [&'static str];
    fn supports_manual_capture(&self) -> bool;
    fn supports_refund(&self) -> bool;

    fn prepare_create_payment(
        &self,
        req: &GatewayPaymentRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError>;

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError>;

    fn prepare_void(
        &self,
        req: &GatewayVoidRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError>;

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError>;

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError>;

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError>;

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError>;
}

pub fn basic_auth_header(username: &str, password: &str) -> String {
    let raw = format!("{}:{}", username.trim(), password.trim());
    format!("Basic {}", encode_base64_standard(raw.as_bytes()))
}

pub fn header_lookup<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

pub fn encode_form_urlencoded(pairs: &[(&str, String)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

pub fn sanitize_gateway_id_segment(raw: &str, label: &str) -> Result<String, EngineError> {
    let clean = raw.trim();
    if clean.is_empty()
        || clean.len() > 128
        || clean.contains("..")
        || clean.contains('/')
        || clean.contains('\\')
        || clean
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':')))
    {
        return Err(EngineError::Validation {
            code: "INVALID_CONNECTOR_REFERENCE_ID",
            message: format!("Malformed gateway {label} identifier"),
        });
    }
    Ok(clean.to_string())
}

pub fn parse_json_response(res: &GatewayHttpResponse, label: &str) -> Result<Value, EngineError> {
    if res.status_code >= 500 {
        return Err(EngineError::Transient(format!(
            "{label} upstream server returned HTTP {}",
            res.status_code
        )));
    }
    serde_json::from_str::<Value>(&res.body).map_err(|e| {
        EngineError::Permanent(format!("{label} returned invalid JSON (HTTP {}): {e}", res.status_code))
    })
}

pub fn validate_optional_redirect(raw: Option<&str>) -> Result<String, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(url) => validate_public_https_url(url),
        None => Err(EngineError::Validation {
            code: "MISSING_REDIRECT_URL",
            message: "Public HTTPS return/redirect URL is required by gateway".to_string(),
        }),
    }
}

pub fn check_replay_window(
    now_secs: i64,
    event_ts_secs: Option<i64>,
    max_skew_secs: i64,
) -> Result<(), EngineError> {
    let Some(ts) = event_ts_secs else {
        return Ok(());
    };
    let Ok(max_skew) = u64::try_from(max_skew_secs) else {
        return Err(EngineError::Unauthorized("Negative replay window".into()));
    };
    let skew = now_secs.abs_diff(ts);
    if skew > max_skew {
        return Err(EngineError::Unauthorized(format!(
            "Webhook timestamp outside replay window ({skew}s > {max_skew}s)"
        )));
    }
    Ok(())
}
