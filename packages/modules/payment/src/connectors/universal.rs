//! Declarative Universal Gateway Engine (`custom:*` slugs):
//! allows merchants to onboard any regional REST/JSON payment gateway (e.g. Nepal eSewa/Khalti,
//! Pakistan JazzCash/Safepay, local PSPs) via SSRF-checked HTTPS URLs, JSON template rendering,
//! dot-path response extraction, and HMAC-SHA256 / SHA-512 webhook verification.

use crate::connectors::traits::{
    basic_auth_header, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::models::{AttemptStatus, UniversalGatewayBlueprintDto};
use serde_json::Value;
use storeos_kernel::security::hmac::{
    verify_hmac_sha256_base64, verify_hmac_sha256_hex, verify_hmac_sha512_hex,
};
use storeos_kernel::security::sanitize::{
    validate_public_https_url, validate_safe_outbound_header_name,
};
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct UniversalConnector {
    pub blueprint: UniversalGatewayBlueprintDto,
}

impl UniversalConnector {
    pub fn from_blueprint(mut bp: UniversalGatewayBlueprintDto) -> Result<Self, EngineError> {
        bp.create_url = validate_public_https_url(&bp.create_url)?;
        if let Some(ref cap) = bp.capture_url {
            bp.capture_url = Some(validate_public_https_url(cap)?);
        }
        if let Some(ref rf) = bp.refund_url {
            bp.refund_url = Some(validate_public_https_url(rf)?);
        }
        if let Some(ref st) = bp.status_url {
            bp.status_url = Some(validate_public_https_url(st)?);
        }
        if let Some(ref hdr) = bp.auth_header_name
            && !hdr.trim().is_empty()
        {
            bp.auth_header_name = Some(validate_safe_outbound_header_name(hdr)?);
        }
        Ok(Self { blueprint: bp })
    }

    fn build_auth_headers(&self, creds: &ConnectorCredentials) -> Result<Vec<(String, String)>, EngineError> {
        let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        match self.blueprint.auth_scheme.trim().to_ascii_lowercase().as_str() {
            "bearer" => {
                let secret = creds.require_secret("universal_api_secret")?;
                headers.push(("Authorization".to_string(), format!("Bearer {secret}")));
            }
            "basic" => {
                let secret = creds.require_secret("universal_api_secret")?;
                let id = creds.require_non_empty_id("universal_key_id")?;
                headers.push(("Authorization".to_string(), basic_auth_header(id, secret)));
            }
            "header" => {
                let secret = creds.require_secret("universal_api_secret")?;
                let hdr_name = self
                    .blueprint
                    .auth_header_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("x-api-key");
                let safe_hdr = validate_safe_outbound_header_name(hdr_name)?;
                headers.push((safe_hdr, secret.to_string()));
            }
            "none" => {}
            other => {
                return Err(EngineError::Validation {
                    code: "UNSUPPORTED_UNIVERSAL_AUTH_SCHEME",
                    message: format!("Unsupported universal auth_scheme '{other}'"),
                });
            }
        }
        Ok(headers)
    }
}

impl PaymentGatewayConnector for UniversalConnector {
    fn id(&self) -> &'static str {
        "custom_universal"
    }

    fn display_name(&self) -> &'static str {
        "Universal Custom REST Payment Gateway"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MinorInteger
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &[]
    }

    fn supports_manual_capture(&self) -> bool {
        self.blueprint.capture_url.is_some()
    }

    fn supports_refund(&self) -> bool {
        self.blueprint.refund_url.is_some()
    }

    fn prepare_create_payment(
        &self,
        req: &GatewayPaymentRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let amount_major = req.currency.format_minor_amount(req.amount_minor.0)?;
        let rendered = render_template_value(&self.blueprint.payload_template, req, &amount_major, &creds.key_id);
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: self.blueprint.create_url.clone(),
            headers: self.build_auth_headers(creds)?,
            body: rendered.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let url_tmpl = self.blueprint.capture_url.as_deref().ok_or_else(|| {
            EngineError::Validation {
                code: "UNIVERSAL_CAPTURE_UNCONFIGURED",
                message: "Universal gateway blueprint has no capture_url".to_string(),
            }
        })?;
        let safe_pid = sanitize_gateway_id_segment(&req.connector_payment_id, "connector_payment_id")?;
        let url = validate_public_https_url(&url_tmpl.replace("{{payment_id}}", &safe_pid))?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url,
            headers: self.build_auth_headers(creds)?,
            body: serde_json::json!({
                "amount_minor": req.amount_minor.0,
                "currency": req.currency.as_str(),
            })
            .to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "UNIVERSAL_VOID_UNSUPPORTED",
            message: "Universal blueprint void requires explicit refund".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let url_tmpl = self.blueprint.refund_url.as_deref().ok_or_else(|| {
            EngineError::Validation {
                code: "UNIVERSAL_REFUND_UNCONFIGURED",
                message: "Universal gateway blueprint has no refund_url".to_string(),
            }
        })?;
        let safe_pid = sanitize_gateway_id_segment(&req.connector_payment_id, "connector_payment_id")?;
        let url = validate_public_https_url(&url_tmpl.replace("{{payment_id}}", &safe_pid))?;
        let major = req.currency.format_minor_amount(req.amount_minor.0)?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url,
            headers: self.build_auth_headers(creds)?,
            body: serde_json::json!({
                "payment_id": safe_pid,
                "amount_minor": req.amount_minor.0,
                "amount_major": major,
                "currency": req.currency.as_str(),
                "reason": req.reason,
            })
            .to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let url_tmpl = self.blueprint.status_url.as_deref().ok_or_else(|| {
            EngineError::Validation {
                code: "UNIVERSAL_STATUS_UNCONFIGURED",
                message: "Universal gateway blueprint has no status_url".to_string(),
            }
        })?;
        let safe_pid = sanitize_gateway_id_segment(&req.connector_payment_id, "connector_payment_id")?;
        let url = validate_public_https_url(&url_tmpl.replace("{{payment_id}}", &safe_pid))?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url,
            headers: self.build_auth_headers(creds)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "UniversalGateway")?;
        let order_id = extract_json_dot_path(&json, &self.blueprint.order_id_json_path);
        let token = self
            .blueprint
            .client_token_json_path
            .as_deref()
            .and_then(|p| extract_json_dot_path(&json, p));
        let status_raw = extract_json_dot_path(&json, "status").unwrap_or_else(|| "pending".to_string());
        let status = match status_raw.to_ascii_lowercase().as_str() {
            "paid" | "captured" | "succeeded" | "completed" => AttemptStatus::Charged,
            "authorized" => AttemptStatus::Authorized,
            "failed" | "declined" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        Ok(ParsedGatewayPayment {
            connector_order_id: order_id.clone(),
            connector_payment_id: order_id,
            status,
            redirect_url: extract_json_dot_path(&json, "payment_url")
                .or_else(|| extract_json_dot_path(&json, "redirect_url")),
            client_secret_or_token: token,
            reported_amount_minor: None,
            reported_currency: None,
            raw_status_label: status_raw,
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_webhook_secret()?;
        let sig = header_lookup(req.headers, &self.blueprint.webhook_sig_header).ok_or_else(|| {
            EngineError::Unauthorized(format!(
                "Missing universal webhook signature header '{}'",
                self.blueprint.webhook_sig_header
            ))
        })?;
        match self.blueprint.webhook_algorithm.trim().to_ascii_lowercase().as_str() {
            "hmac_sha256_hex" => verify_hmac_sha256_hex(secret, req.raw_body, sig)?,
            "hmac_sha256_base64" => verify_hmac_sha256_base64(secret, req.raw_body, sig)?,
            "hmac_sha512_hex" => verify_hmac_sha512_hex(secret, req.raw_body, sig)?,
            other => {
                return Err(EngineError::Unauthorized(format!(
                    "Unsupported universal webhook algorithm '{other}'"
                )));
            }
        }

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_UNIVERSAL_WEBHOOK",
            message: "Malformed webhook JSON".to_string(),
        })?;
        if let Some(raw_ts) = header_lookup(req.headers, "x-webhook-timestamp")
            .or_else(|| header_lookup(req.headers, "x-timestamp"))
        {
            let ts = raw_ts.trim().parse::<i64>().map_err(|_| {
                EngineError::Unauthorized("Malformed universal webhook timestamp header".into())
            })?;
            if (req.now_secs - ts).abs() > req.max_skew_secs {
                return Err(EngineError::Unauthorized(
                    "Universal webhook timestamp outside replay tolerance window".into(),
                ));
            }
        } else if let Some(ts) = json
            .get("timestamp")
            .or_else(|| json.get("created_at"))
            .and_then(Value::as_i64)
            && ts > 0
            && (req.now_secs - ts).abs() > req.max_skew_secs
        {
            return Err(EngineError::Unauthorized(
                "Universal webhook payload timestamp outside replay tolerance window".into(),
            ));
        }

        let status_raw = extract_json_dot_path(&json, "status")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::Validation {
                code: "INVALID_UNIVERSAL_WEBHOOK",
                message: "Universal webhook missing required non-empty 'status' field".to_string(),
            })?;
        let kind = match status_raw.to_ascii_lowercase().as_str() {
            "paid" | "captured" | "succeeded" | "completed" => WebhookDomainKind::PaymentCaptured,
            "authorized" => WebhookDomainKind::PaymentAuthorized,
            "failed" | "declined" => WebhookDomainKind::PaymentFailed,
            "refunded" => WebhookDomainKind::RefundSucceeded,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let pid = extract_json_dot_path(&json, "payment_id")
            .or_else(|| extract_json_dot_path(&json, "id"));
        let oid = extract_json_dot_path(&json, "order_id")
            .or_else(|| extract_json_dot_path(&json, &self.blueprint.order_id_json_path));
        let refund_id = extract_json_dot_path(&json, "refund_id");
        let evt_token = extract_json_dot_path(&json, "event_id")
            .or_else(|| extract_json_dot_path(&json, "id"));
        let amt = json.get("amount_minor").and_then(Value::as_i64);
        let curr = json
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());
        if matches!(
            kind,
            WebhookDomainKind::PaymentCaptured
                | WebhookDomainKind::PaymentAuthorized
                | WebhookDomainKind::RefundSucceeded
        ) && (amt.is_none_or(|a| a <= 0) || curr.is_none())
        {
            return Err(EngineError::Validation {
                code: "INVALID_UNIVERSAL_WEBHOOK",
                message: "Payment/refund webhook requires valid positive amount_minor and ISO currency"
                    .to_string(),
            });
        }

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "{}:{}:{}",
                self.blueprint.provider_slug,
                status_raw,
                evt_token
                    .as_deref()
                    .or(pid.as_deref())
                    .or(oid.as_deref())
                    .unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: pid,
            connector_order_id: oid,
            connector_refund_id: refund_id,
            amount_minor: amt,
            currency: curr,
            raw_event_name: status_raw,
        })
    }
}

pub fn extract_json_dot_path(root: &Value, dot_path: &str) -> Option<String> {
    let mut cur = root;
    for seg in dot_path.split('.').filter(|s| !s.is_empty()) {
        cur = if let Ok(idx) = seg.parse::<usize>() {
            cur.get(idx)?
        } else {
            cur.get(seg)?
        };
    }
    match cur {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn render_template_value(
    tmpl: &Value,
    req: &GatewayPaymentRequest,
    amount_major: &str,
    key_id: &str,
) -> Value {
    match tmpl {
        Value::String(s) => {
            if s == "{{amount_minor}}" {
                return Value::from(req.amount_minor.0);
            }
            let out = s
                .replace("{{amount_minor}}", &req.amount_minor.0.to_string())
                .replace("{{amount_major}}", amount_major)
                .replace("{{currency}}", req.currency.as_str())
                .replace("{{reference_id}}", &req.reference_id)
                .replace("{{customer_email}}", req.customer_email.as_deref().unwrap_or(""))
                .replace("{{customer_phone}}", req.customer_phone.as_deref().unwrap_or(""))
                .replace("{{key_id}}", key_id)
                .replace("{{redirect_url}}", req.redirect_url.as_deref().unwrap_or(""));
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| render_template_value(v, req, amount_major, key_id))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), render_template_value(v, req, amount_major, key_id));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}
