//! Razorpay Connector (`/v1/orders`, `/v1/payments/{id}/capture|refund`, Basic Auth,
//! checkout signature verification & `X-Razorpay-Signature` HMAC-SHA256 webhook verification).

use crate::connectors::traits::{
    basic_auth_header, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::models::AttemptStatus;
use serde_json::{json, Value};
use storeos_kernel::security::hmac::verify_hmac_sha256_hex;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct RazorpayConnector;

impl RazorpayConnector {
    fn base_url() -> &'static str {
        "https://api.razorpay.com"
    }

    fn auth_headers(creds: &ConnectorCredentials) -> Result<Vec<(String, String)>, EngineError> {
        let key_id = creds.require_non_empty_id("razorpay_key_id")?;
        let secret = creds.require_secret("razorpay_key_secret")?;
        Ok(vec![
            ("Authorization".to_string(), basic_auth_header(key_id, secret)),
            ("Content-Type".to_string(), "application/json".to_string()),
        ])
    }

    /// Verifies client checkout callback signature: `HMAC-SHA256(secret, "order_id|payment_id")`.
    pub fn verify_checkout_signature(
        order_id: &str,
        payment_id: &str,
        key_secret: &str,
        submitted_sig_hex: &str,
    ) -> Result<(), EngineError> {
        let signed = format!("{order_id}|{payment_id}");
        verify_hmac_sha256_hex(key_secret.trim().as_bytes(), signed.as_bytes(), submitted_sig_hex)
    }
}

impl PaymentGatewayConnector for RazorpayConnector {
    fn id(&self) -> &'static str {
        "razorpay"
    }

    fn display_name(&self) -> &'static str {
        "Razorpay (UPI / Cards / NetBanking)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MinorInteger
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &["INR", "USD", "EUR", "GBP", "SGD", "AED", "AUD", "CAD"]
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
        let receipt = sanitize_gateway_id_segment(&req.reference_id, "receipt")?;
        let payload = json!({
            "amount": req.amount_minor.0,
            "currency": req.currency.as_str(),
            "receipt": receipt,
            "payment_capture": if req.manual_capture { 0 } else { 1 },
            "notes": {
                "shop_ref": req.reference_id,
            }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/orders", Self::base_url()),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pid = sanitize_gateway_id_segment(&req.connector_payment_id, "razorpay payment_id")?;
        let payload = json!({
            "amount": req.amount_minor.0,
            "currency": req.currency.as_str(),
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/payments/{pid}/capture", Self::base_url()),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "Razorpay voids uncaptured payments automatically after timeout or via refund"
                .to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pid = sanitize_gateway_id_segment(&req.connector_payment_id, "razorpay payment_id")?;
        let mut headers = Self::auth_headers(creds)?;
        if !req.idempotency_key.trim().is_empty() {
            headers.push(("X-Razorpay-Idempotency".to_string(), req.idempotency_key.clone()));
        }
        let payload = json!({
            "amount": req.amount_minor.0,
            "speed": "normal",
            "notes": {
                "reason": req.reason.as_deref().unwrap_or("merchant_refund"),
            }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v1/payments/{pid}/refund", Self::base_url()),
            headers,
            body: payload.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let pid = sanitize_gateway_id_segment(&req.connector_payment_id, "razorpay payment_id")?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}/v1/payments/{pid}", Self::base_url()),
            headers: Self::auth_headers(creds)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Razorpay")?;
        if let Some(err) = json.get("error") {
            let desc = err
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Razorpay gateway error");
            return Err(EngineError::Transient(format!("Razorpay error: {desc}")));
        }
        let id = json.get("id").and_then(Value::as_str).map(str::to_string);
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("created");
        let status = match status_str {
            "captured" => AttemptStatus::Charged,
            "authorized" => AttemptStatus::Authorized,
            "failed" => AttemptStatus::Failure,
            "refunded" => AttemptStatus::AutoRefunded,
            _ => AttemptStatus::AuthenticationPending,
        };
        let (order_id, payment_id) = match id.as_deref() {
            Some(s) if s.starts_with("order_") => (id, None),
            _ => (
                json.get("order_id").and_then(Value::as_str).map(str::to_string),
                id,
            ),
        };
        let amount = json.get("amount").and_then(Value::as_i64);
        let currency = json
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());

        Ok(ParsedGatewayPayment {
            connector_order_id: order_id,
            connector_payment_id: payment_id,
            status,
            redirect_url: None,
            client_secret_or_token: None,
            reported_amount_minor: amount,
            reported_currency: currency,
            raw_status_label: status_str.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_webhook_secret()?;
        let sig = header_lookup(req.headers, "x-razorpay-signature").ok_or_else(|| {
            EngineError::Unauthorized("Missing X-Razorpay-Signature webhook header".into())
        })?;
        verify_hmac_sha256_hex(secret, req.raw_body, sig)?;

        let payload: Value = serde_json::from_slice(req.raw_body)
            .map_err(|_| EngineError::Validation { code: "INVALID_WEBHOOK_JSON", message: "Malformed Razorpay JSON".to_string() })?;
        let event_name = payload
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");

        let payment_entity = payload
            .pointer("/payload/payment/entity")
            .cloned()
            .unwrap_or(Value::Null);
        let refund_entity = payload
            .pointer("/payload/refund/entity")
            .cloned()
            .unwrap_or(Value::Null);

        let kind = match event_name {
            "payment.captured" | "order.paid" => WebhookDomainKind::PaymentCaptured,
            "payment.authorized" => WebhookDomainKind::PaymentAuthorized,
            "payment.failed" => WebhookDomainKind::PaymentFailed,
            "refund.processed" => WebhookDomainKind::RefundSucceeded,
            "refund.failed" => WebhookDomainKind::RefundFailed,
            "payment.dispute.created" => WebhookDomainKind::DisputeOpened,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };

        let pay_id = payment_entity
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let ord_id = payment_entity
            .get("order_id")
            .and_then(Value::as_str)
            .or_else(|| payload.pointer("/payload/order/entity/id").and_then(Value::as_str))
            .map(str::to_string);
        let ref_id = refund_entity
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let amt = payment_entity
            .get("amount")
            .and_then(Value::as_i64)
            .or_else(|| refund_entity.get("amount").and_then(Value::as_i64));
        let curr = payment_entity
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());
        let event_ts = payload.get("created_at").and_then(Value::as_i64).unwrap_or(0);
        let dedup_id = format!(
            "{event_name}:{}:{event_ts}",
            ref_id.as_deref().or(pay_id.as_deref()).unwrap_or("evt")
        );

        Ok(VerifiedWebhookEvent {
            external_event_id: dedup_id,
            event_kind: kind,
            connector_payment_id: pay_id,
            connector_order_id: ord_id,
            connector_refund_id: ref_id,
            amount_minor: amt,
            currency: curr,
            raw_event_name: event_name.to_string(),
        })
    }
}
