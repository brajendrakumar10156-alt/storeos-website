//! Stripe PaymentIntents Connector (`2022-11-15`, form-urlencoded API, manual/auto capture,
//! cancel, refunds, `Idempotency-Key`, and `Stripe-Signature` `t=...,v1=...` replay verification).

use crate::connectors::traits::{
    encode_form_urlencoded, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::models::AttemptStatus;
use serde_json::Value;
use storeos_kernel::security::hmac::verify_stripe_webhook_signature;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct StripeConnector;

impl StripeConnector {
    fn base_url() -> &'static str {
        "https://api.stripe.com"
    }

    fn headers(
        creds: &ConnectorCredentials,
        idempotency_key: Option<&str>,
    ) -> Result<Vec<(String, String)>, EngineError> {
        let secret = creds.require_secret("stripe_secret_key")?;
        let mut h = vec![
            ("Authorization".to_string(), format!("Bearer {secret}")),
            (
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("Stripe-Version".to_string(), "2022-11-15".to_string()),
        ];
        if let Some(idem) = idempotency_key.map(str::trim).filter(|s| !s.is_empty()) {
            h.push(("Idempotency-Key".to_string(), idem.to_string()));
        }
        Ok(h)
    }
}

impl PaymentGatewayConnector for StripeConnector {
    fn id(&self) -> &'static str {
        "stripe"
    }

    fn display_name(&self) -> &'static str {
        "Stripe (Global Cards / Apple Pay / Google Pay / Link)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MinorInteger
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &[] // Supports all ISO-4217 currencies via minor-unit precision table
    }

    fn supports_manual_capture(&self) -> bool {
        true
    }

    fn supports_refund(&self) -> bool {
        true
    }

    fn prepare_create_payment(
        &self,
        req: &GatewayPaymentRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let mut pairs = vec![
            ("amount", req.amount_minor.0.to_string()),
            ("currency", req.currency.as_str().to_ascii_lowercase()),
            (
                "capture_method",
                if req.manual_capture {
                    "manual".to_string()
                } else {
                    "automatic".to_string()
                },
            ),
            ("automatic_payment_methods[enabled]", "true".to_string()),
            ("metadata[reference_id]", req.reference_id.clone()),
        ];
        if let Some(email) = req.customer_email.as_deref().filter(|s| !s.is_empty()) {
            pairs.push(("receipt_email", email.to_string()));
        }
        if let Some(desc) = req.description.as_deref().filter(|s| !s.is_empty()) {
            pairs.push(("description", desc.to_string()));
        }

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/payment_intents", Self::base_url()),
            headers: Self::headers(creds, Some(&req.idempotency_key))?,
            body: encode_form_urlencoded(&pairs),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pi = sanitize_gateway_id_segment(&req.connector_payment_id, "stripe payment_intent")?;
        let pairs = vec![("amount_to_capture", req.amount_minor.0.to_string())];
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/payment_intents/{pi}/capture", Self::base_url()),
            headers: Self::headers(creds, Some(&req.idempotency_key))?,
            body: encode_form_urlencoded(&pairs),
        })
    }

    fn prepare_void(
        &self,
        req: &GatewayVoidRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pi = sanitize_gateway_id_segment(&req.connector_payment_id, "stripe payment_intent")?;
        let mut pairs = Vec::new();
        if let Some(reason) = req.reason.as_deref().filter(|s| !s.is_empty()) {
            pairs.push(("cancellation_reason", reason.to_string()));
        }
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/payment_intents/{pi}/cancel", Self::base_url()),
            headers: Self::headers(creds, Some(&req.idempotency_key))?,
            body: encode_form_urlencoded(&pairs),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pi = sanitize_gateway_id_segment(&req.connector_payment_id, "stripe payment_intent")?;
        let pairs = vec![
            ("payment_intent", pi),
            ("amount", req.amount_minor.0.to_string()),
        ];
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/refunds", Self::base_url()),
            headers: Self::headers(creds, Some(&req.idempotency_key))?,
            body: encode_form_urlencoded(&pairs),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pi = sanitize_gateway_id_segment(&req.connector_payment_id, "stripe payment_intent")?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}/v1/payment_intents/{pi}", Self::base_url()),
            headers: Self::headers(creds, None)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Stripe")?;
        if let Some(err) = json.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Stripe error");
            return Err(EngineError::Transient(format!("Stripe error: {msg}")));
        }
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("requires_payment_method");
        let status = match status_str {
            "succeeded" => AttemptStatus::Charged,
            "requires_capture" => AttemptStatus::Authorized,
            "canceled" => AttemptStatus::Voided,
            "requires_action" | "processing" => AttemptStatus::AuthenticationPending,
            "requires_payment_method" => AttemptStatus::Started,
            _ => AttemptStatus::Failure,
        };
        let pi_id = json.get("id").and_then(Value::as_str).map(str::to_string);
        let amt = json
            .get("amount_received")
            .and_then(Value::as_i64)
            .filter(|&v| v > 0)
            .or_else(|| json.get("amount").and_then(Value::as_i64));
        let curr = json
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());

        Ok(ParsedGatewayPayment {
            connector_order_id: json
                .pointer("/metadata/reference_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_payment_id: pi_id,
            status,
            redirect_url: json
                .pointer("/next_action/redirect_to_url/url")
                .and_then(Value::as_str)
                .map(str::to_string),
            client_secret_or_token: json
                .get("client_secret")
                .and_then(Value::as_str)
                .map(str::to_string),
            reported_amount_minor: amt,
            reported_currency: curr,
            raw_status_label: status_str.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_webhook_secret()?;
        let sig_hdr = header_lookup(req.headers, "stripe-signature")
            .ok_or_else(|| EngineError::Unauthorized("Missing Stripe-Signature header".into()))?;
        verify_stripe_webhook_signature(
            secret,
            req.raw_body,
            sig_hdr,
            req.now_secs,
            req.max_skew_secs,
        )?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_STRIPE_WEBHOOK",
            message: "Malformed Stripe event JSON".to_string(),
        })?;
        let evt_id = json
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("evt_unknown")
            .to_string();
        let evt_type = json
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let obj = json.pointer("/data/object").cloned().unwrap_or(Value::Null);
        let kind = match evt_type {
            "payment_intent.succeeded" => WebhookDomainKind::PaymentCaptured,
            "payment_intent.amount_capturable_updated" => WebhookDomainKind::PaymentAuthorized,
            "payment_intent.payment_failed" => WebhookDomainKind::PaymentFailed,
            "refund.failed" => WebhookDomainKind::RefundFailed,
            "charge.refunded" | "refund.updated" => {
                if obj.get("status").and_then(Value::as_str) == Some("failed") {
                    WebhookDomainKind::RefundFailed
                } else {
                    WebhookDomainKind::RefundSucceeded
                }
            }
            "charge.dispute.created" => WebhookDomainKind::DisputeOpened,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let pay_id = obj
            .get("payment_intent")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let is_refund_event = matches!(
            kind,
            WebhookDomainKind::RefundSucceeded | WebhookDomainKind::RefundFailed
        );
        let amt = if is_refund_event {
            obj.get("amount_refunded")
                .or_else(|| obj.get("amount"))
                .and_then(Value::as_i64)
        } else {
            obj.get("amount_received")
                .and_then(Value::as_i64)
                .filter(|&v| v > 0)
                .or_else(|| obj.get("amount").and_then(Value::as_i64))
        };
        let curr = obj
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());
        let connector_refund_id = if is_refund_event {
            obj.pointer("/refunds/data/0/id")
                .or_else(|| if evt_type.starts_with("refund.") { obj.get("id") } else { None })
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            None
        };

        Ok(VerifiedWebhookEvent {
            external_event_id: evt_id,
            event_kind: kind,
            connector_payment_id: pay_id,
            connector_order_id: obj
                .pointer("/metadata/reference_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_refund_id,
            amount_minor: amt,
            currency: curr,
            raw_event_name: evt_type.to_string(),
        })
    }
}
