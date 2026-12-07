//! Cashfree PG Connector (`/pg/orders`, `/pg/orders/{id}/refunds`, `2023-08-01` API,
//! Base64 `HMAC-SHA256(timestamp + raw_body)` webhook signature & replay verification).

use crate::connectors::traits::{
    check_replay_window, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::integrity::parse_major_decimal_to_minor;
use crate::models::AttemptStatus;
use serde_json::{json, Value};
use storeos_kernel::security::hmac::verify_hmac_sha256_base64;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct CashfreeConnector;

impl CashfreeConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live("https://sandbox.cashfree.com", "https://api.cashfree.com")
    }

    fn auth_headers(creds: &ConnectorCredentials) -> Result<Vec<(String, String)>, EngineError> {
        let app_id = creds.require_non_empty_id("cashfree_app_id")?;
        let secret = creds.require_secret("cashfree_secret_key")?;
        Ok(vec![
            ("x-client-id".to_string(), app_id.to_string()),
            ("x-client-secret".to_string(), secret.to_string()),
            ("x-api-version".to_string(), "2023-08-01".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ])
    }
}

impl PaymentGatewayConnector for CashfreeConnector {
    fn id(&self) -> &'static str {
        "cashfree"
    }

    fn display_name(&self) -> &'static str {
        "Cashfree PG (UPI / Cards / NetBanking)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MajorDecimalString
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &["INR", "USD", "EUR", "GBP", "AED", "SGD"]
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
        let order_id = sanitize_gateway_id_segment(&req.reference_id, "cashfree order_id")?;
        let major_amount = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "order_id": order_id,
            "order_amount": major_amount,
            "order_currency": req.currency.as_str(),
            "customer_details": {
                "customer_id": req.customer_email.as_deref().unwrap_or("guest_buyer"),
                "customer_email": req.customer_email,
                "customer_phone": req.customer_phone.as_deref().unwrap_or("+919999999999"),
            },
            "order_meta": {
                "return_url": req.redirect_url,
                "notify_url": req.callback_url,
            }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/orders", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let order_id = sanitize_gateway_id_segment(&req.connector_payment_id, "cashfree order_id")?;
        let major_amount = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "action": "CAPTURE",
            "amount": major_amount,
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/orders/{order_id}/authorization", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_void(
        &self,
        req: &GatewayVoidRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let order_id = sanitize_gateway_id_segment(&req.connector_payment_id, "cashfree order_id")?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/orders/{order_id}/authorization", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: json!({ "action": "VOID" }).to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let order_id = sanitize_gateway_id_segment(&req.connector_payment_id, "cashfree order_id")?;
        let refund_id = sanitize_gateway_id_segment(&req.idempotency_key, "refund_id")?;
        let major_amount = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "refund_amount": major_amount,
            "refund_id": refund_id,
            "refund_note": req.reason.as_deref().unwrap_or("Merchant initiated refund"),
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/orders/{order_id}/refunds", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let order_id = sanitize_gateway_id_segment(&req.connector_payment_id, "cashfree order_id")?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}/pg/orders/{order_id}", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Cashfree")?;
        if let Some(msg) = json.get("message").and_then(Value::as_str)
            && json.get("cf_order_id").is_none()
            && json.get("order_status").is_none()
        {
            return Err(EngineError::Transient(format!("Cashfree error: {msg}")));
        }
        let status_str = json.get("order_status").and_then(Value::as_str).unwrap_or("ACTIVE");
        let status = match status_str {
            "PAID" => AttemptStatus::Charged,
            "AUTHORIZED" => AttemptStatus::Authorized,
            "EXPIRED" | "TERMINATED" | "FAILED" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        let curr = json
            .get("order_currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::INR);
        let amt = json
            .get("order_amount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, curr).ok())
            .map(|p| p.0);

        Ok(ParsedGatewayPayment {
            connector_order_id: json.get("order_id").and_then(Value::as_str).map(str::to_string),
            connector_payment_id: json
                .get("cf_order_id")
                .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()))),
            status,
            redirect_url: None,
            client_secret_or_token: json
                .get("payment_session_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            reported_amount_minor: amt,
            reported_currency: Some(curr),
            raw_status_label: status_str.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_secret("cashfree_secret_key")?.as_bytes();
        let ts = header_lookup(req.headers, "x-webhook-timestamp").ok_or_else(|| {
            EngineError::Unauthorized("Missing Cashfree x-webhook-timestamp header".into())
        })?;
        let sig = header_lookup(req.headers, "x-webhook-signature").ok_or_else(|| {
            EngineError::Unauthorized("Missing Cashfree x-webhook-signature header".into())
        })?;
        let ts_ms_or_sec = ts
            .parse::<i64>()
            .map_err(|_| EngineError::Unauthorized("Invalid Cashfree timestamp".into()))?;
        let ts_secs = if ts_ms_or_sec > 1_000_000_000_000 {
            ts_ms_or_sec / 1_000
        } else {
            ts_ms_or_sec
        };
        check_replay_window(req.now_secs, Some(ts_secs), req.max_skew_secs)?;

        let mut signed = Vec::with_capacity(ts.len() + req.raw_body.len());
        signed.extend_from_slice(ts.as_bytes());
        signed.extend_from_slice(req.raw_body);
        verify_hmac_sha256_base64(secret, &signed, sig)?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_CASHFREE_WEBHOOK",
            message: "Malformed Cashfree JSON".to_string(),
        })?;
        let event_type = json
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("PAYMENT_SUCCESS_WEBHOOK");
        let kind = match event_type {
            "PAYMENT_SUCCESS_WEBHOOK" => WebhookDomainKind::PaymentCaptured,
            "PAYMENT_FAILED_WEBHOOK" => WebhookDomainKind::PaymentFailed,
            "REFUND_STATUS_WEBHOOK" => WebhookDomainKind::RefundSucceeded,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let order_id = json
            .pointer("/data/order/order_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let cf_pay_id = json
            .pointer("/data/payment/cf_payment_id")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())));
        let curr = json
            .pointer("/data/order/order_currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::INR);
        let amt = json
            .pointer("/data/payment/payment_amount")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_f64().map(|f| format!("{f:.2}"))))
            .and_then(|s| parse_major_decimal_to_minor(&s, curr).ok())
            .map(|p| p.0);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "cashfree:{event_type}:{}",
                cf_pay_id.as_deref().or(order_id.as_deref()).unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: cf_pay_id,
            connector_order_id: order_id,
            connector_refund_id: None,
            amount_minor: amt,
            currency: Some(curr),
            raw_event_name: event_type.to_string(),
        })
    }
}
