//! PayPal Orders v2 Connector (`/v2/checkout/orders`, `/capture`, `/v2/payments/captures/{id}/refund`),
//! `PayPal-Request-Id` idempotency, exact currency-safe major decimal amounts, & webhook parse.

use crate::connectors::traits::{
    basic_auth_header, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::integrity::parse_major_decimal_to_minor;
use crate::models::AttemptStatus;
use serde_json::{json, Value};
use storeos_kernel::security::hmac::verify_hmac_sha256_hex;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct PayPalConnector;

impl PayPalConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live("https://api-m.sandbox.paypal.com", "https://api-m.paypal.com")
    }

    fn auth_headers(
        creds: &ConnectorCredentials,
        idem_key: Option<&str>,
    ) -> Result<Vec<(String, String)>, EngineError> {
        let auth = if let Some(tok) = creds
            .oauth_token
            .as_ref()
            .map(|t| t.expose_secret().trim())
            .filter(|t| !t.is_empty())
        {
            format!("Bearer {tok}")
        } else {
            let cid = creds.require_non_empty_id("paypal_client_id")?;
            let sec = creds.require_secret("paypal_client_secret")?;
            basic_auth_header(cid, sec)
        };
        let mut h = vec![
            ("Authorization".to_string(), auth),
            ("Content-Type".to_string(), "application/json".to_string()),
        ];
        if let Some(idem) = idem_key.map(str::trim).filter(|s| !s.is_empty()) {
            h.push(("PayPal-Request-Id".to_string(), idem.to_string()));
        }
        Ok(h)
    }
}

impl PaymentGatewayConnector for PayPalConnector {
    fn id(&self) -> &'static str {
        "paypal"
    }

    fn display_name(&self) -> &'static str {
        "PayPal Commerce Orders v2 (International)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MajorDecimalString
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &[
            "USD", "EUR", "GBP", "AUD", "CAD", "JPY", "SGD", "HKD", "CHF", "SEK", "NZD", "MXN",
        ]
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
        let value_str = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "intent": if req.manual_capture { "AUTHORIZE" } else { "CAPTURE" },
            "purchase_units": [{
                "reference_id": req.reference_id,
                "amount": {
                    "currency_code": req.currency.as_str(),
                    "value": value_str,
                }
            }],
            "application_context": {
                "return_url": req.redirect_url,
                "cancel_url": req.redirect_url,
            }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v2/checkout/orders", Self::base_url(creds)),
            headers: Self::auth_headers(creds, Some(&req.idempotency_key))?,
            body: payload.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let oid = sanitize_gateway_id_segment(&req.connector_payment_id, "paypal order_id")?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v2/checkout/orders/{oid}/capture", Self::base_url(creds)),
            headers: Self::auth_headers(creds, Some(&req.idempotency_key))?,
            body: "{}".to_string(),
        })
    }

    fn prepare_void(
        &self,
        req: &GatewayVoidRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let auth_id = sanitize_gateway_id_segment(&req.connector_payment_id, "paypal auth_id")?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v2/payments/authorizations/{auth_id}/void", Self::base_url(creds)),
            headers: Self::auth_headers(creds, Some(&req.idempotency_key))?,
            body: String::new(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let cap_id = sanitize_gateway_id_segment(
            req.connector_capture_id
                .as_deref()
                .unwrap_or(&req.connector_payment_id),
            "paypal capture_id",
        )?;
        let value_str = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "amount": {
                "currency_code": req.currency.as_str(),
                "value": value_str,
            },
            "note_to_payer": req.reason.as_deref().unwrap_or("Merchant refund"),
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v2/payments/captures/{cap_id}/refund", Self::base_url(creds)),
            headers: Self::auth_headers(creds, Some(&req.idempotency_key))?,
            body: payload.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let oid = sanitize_gateway_id_segment(&req.connector_payment_id, "paypal order_id")?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}/v2/checkout/orders/{oid}", Self::base_url(creds)),
            headers: Self::auth_headers(creds, None)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "PayPal")?;
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("CREATED");
        let status = match status_str {
            "COMPLETED" => AttemptStatus::Charged,
            "APPROVED" => AttemptStatus::Authorized,
            "VOIDED" => AttemptStatus::Voided,
            "PAYER_ACTION_REQUIRED" | "CREATED" => AttemptStatus::AuthenticationPending,
            _ => AttemptStatus::Failure,
        };
        let approve_url = json
            .get("links")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|l| {
                    l.get("rel").and_then(Value::as_str) == Some("approve")
                        || l.get("rel").and_then(Value::as_str) == Some("payer-action")
                })
            })
            .and_then(|l| l.get("href"))
            .and_then(Value::as_str)
            .map(str::to_string);

        Ok(ParsedGatewayPayment {
            connector_order_id: json.get("id").and_then(Value::as_str).map(str::to_string),
            connector_payment_id: json.get("id").and_then(Value::as_str).map(str::to_string),
            status,
            redirect_url: approve_url,
            client_secret_or_token: None,
            reported_amount_minor: None,
            reported_currency: None,
            raw_status_label: status_str.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_webhook_secret()?;
        let sig = header_lookup(req.headers, "x-paypal-webhook-hmac")
            .ok_or_else(|| EngineError::Unauthorized("Missing PayPal verified webhook HMAC".into()))?;
        verify_hmac_sha256_hex(secret, req.raw_body, sig)?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_PAYPAL_WEBHOOK",
            message: "Malformed PayPal webhook JSON".to_string(),
        })?;
        let evt_id = json
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("WH-UNKNOWN")
            .to_string();
        let evt_type = json.get("event_type").and_then(Value::as_str).unwrap_or("");
        let kind = match evt_type {
            "PAYMENT.CAPTURE.COMPLETED" | "CHECKOUT.ORDER.COMPLETED" => {
                WebhookDomainKind::PaymentCaptured
            }
            "CHECKOUT.ORDER.APPROVED" => WebhookDomainKind::PaymentAuthorized,
            "PAYMENT.CAPTURE.DENIED" | "PAYMENT.CAPTURE.DECLINED" => {
                WebhookDomainKind::PaymentFailed
            }
            "PAYMENT.CAPTURE.REFUNDED" => WebhookDomainKind::RefundSucceeded,
            "CUSTOMER.DISPUTE.CREATED" => WebhookDomainKind::DisputeOpened,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let curr = json
            .pointer("/resource/amount/currency_code")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());
        let amt = match (
            json.pointer("/resource/amount/value").and_then(Value::as_str),
            curr,
        ) {
            (Some(v), Some(c)) => parse_major_decimal_to_minor(v, c).ok().map(|p| p.0),
            _ => None,
        };

        Ok(VerifiedWebhookEvent {
            external_event_id: evt_id,
            event_kind: kind,
            connector_payment_id: json
                .pointer("/resource/id")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_order_id: json
                .pointer("/resource/supplementary_data/related_ids/order_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_refund_id: None,
            amount_minor: amt,
            currency: curr,
            raw_event_name: evt_type.to_string(),
        })
    }
}
