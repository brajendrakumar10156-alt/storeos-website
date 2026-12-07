//! Bangladesh bKash Tokenized Checkout v1.2.0-beta Connector
//! (`/tokenized/checkout/create`, `/execute`, `/payment/refund`, `/payment/status`),
//! exact `BDT` minor-to-major formatting & constant-time HMAC webhook verification.

use crate::connectors::traits::{
    header_lookup, parse_json_response, sanitize_gateway_id_segment, validate_optional_redirect,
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

pub struct BkashConnector;

impl BkashConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live(
            "https://tokenized.sandbox.bka.sh/v1.2.0-beta",
            "https://tokenized.pay.bka.sh/v1.2.0-beta",
        )
    }

    fn auth_headers(creds: &ConnectorCredentials) -> Result<Vec<(String, String)>, EngineError> {
        let app_key = creds.require_non_empty_id("bkash_app_key")?;
        let token = creds
            .oauth_token
            .as_ref()
            .map(|t| t.expose_secret().trim())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| creds.api_secret.expose_secret().trim());
        if token.is_empty() {
            return Err(EngineError::Validation {
                code: "MISSING_BKASH_TOKEN",
                message: "bKash id_token / app credential is required".to_string(),
            });
        }
        Ok(vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Accept".to_string(), "application/json".to_string()),
            ("Authorization".to_string(), token.to_string()),
            ("X-APP-Key".to_string(), app_key.to_string()),
        ])
    }
}

impl PaymentGatewayConnector for BkashConnector {
    fn id(&self) -> &'static str {
        "bkash"
    }

    fn display_name(&self) -> &'static str {
        "bKash Tokenized Checkout (Bangladesh MFS)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MajorDecimalString
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &["BDT"]
    }

    fn supports_manual_capture(&self) -> bool {
        true // Two-step tokenized create -> execute workflow maps cleanly to capture!
    }

    fn supports_refund(&self) -> bool {
        true
    }

    fn prepare_create_payment(
        &self,
        req: &GatewayPaymentRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        if req.currency != CurrencyCode::BDT {
            return Err(EngineError::CurrencyMismatch {
                expected: "BDT".to_string(),
                got: req.currency.as_str().to_string(),
            });
        }
        let invoice_no = sanitize_gateway_id_segment(&req.reference_id, "merchantInvoiceNumber")?;
        let callback_url = validate_optional_redirect(
            req.callback_url
                .as_deref()
                .or(req.redirect_url.as_deref()),
        )?;
        let amount_str = req.currency.format_minor_amount(req.amount_minor.0)?;

        let payload = json!({
            "mode": "0011",
            "payerReference": req.customer_phone.as_deref().or(req.customer_email.as_deref()).unwrap_or("01700000000"),
            "callbackURL": callback_url,
            "amount": amount_str,
            "currency": "BDT",
            "intent": if req.manual_capture { "authorization" } else { "sale" },
            "merchantInvoiceNumber": invoice_no,
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/tokenized/checkout/create", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let payment_id = sanitize_gateway_id_segment(&req.connector_payment_id, "bkash paymentID")?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/tokenized/checkout/execute", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: json!({ "paymentID": payment_id }).to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "bKash uses refund endpoint after execution".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let payment_id = sanitize_gateway_id_segment(&req.connector_payment_id, "bkash paymentID")?;
        let trx_id = sanitize_gateway_id_segment(
            req.connector_capture_id
                .as_deref()
                .unwrap_or(&req.connector_payment_id),
            "bkash trxID",
        )?;
        let amount_str = req.currency.format_minor_amount(req.amount_minor.0)?;
        let payload = json!({
            "paymentID": payment_id,
            "trxID": trx_id,
            "amount": amount_str,
            "sku": "storeos-order",
            "reason": req.reason.as_deref().unwrap_or("Merchant refund"),
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/tokenized/checkout/payment/refund", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let payment_id = sanitize_gateway_id_segment(&req.connector_payment_id, "bkash paymentID")?;
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/tokenized/checkout/payment/status", Self::base_url(creds)),
            headers: Self::auth_headers(creds)?,
            body: json!({ "paymentID": payment_id }).to_string(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "bKash")?;
        let status_code = json.get("statusCode").and_then(Value::as_str).unwrap_or("0000");
        if status_code != "0000" {
            let msg = json
                .get("statusMessage")
                .and_then(Value::as_str)
                .unwrap_or("bKash error");
            return Err(EngineError::Transient(format!("bKash [{status_code}]: {msg}")));
        }
        let tx_status = json
            .get("transactionStatus")
            .and_then(Value::as_str)
            .unwrap_or("Initiated");
        let status = match tx_status {
            "Completed" => AttemptStatus::Charged,
            "Authorized" => AttemptStatus::Authorized,
            "Cancelled" | "Failed" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        let amt = json
            .get("amount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, CurrencyCode::BDT).ok())
            .map(|p| p.0);

        Ok(ParsedGatewayPayment {
            connector_order_id: json
                .get("merchantInvoiceNumber")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_payment_id: json.get("paymentID").and_then(Value::as_str).map(str::to_string),
            status,
            redirect_url: json.get("bkashURL").and_then(Value::as_str).map(str::to_string),
            client_secret_or_token: None,
            reported_amount_minor: amt,
            reported_currency: Some(CurrencyCode::BDT),
            raw_status_label: tx_status.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let secret = creds.require_webhook_secret()?;
        let sig = header_lookup(req.headers, "x-bkash-signature")
            .ok_or_else(|| EngineError::Unauthorized("Missing X-Bkash-Signature header".into()))?;
        verify_hmac_sha256_hex(secret, req.raw_body, sig)?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_BKASH_WEBHOOK",
            message: "Malformed bKash webhook JSON".to_string(),
        })?;
        let tx_status = json
            .get("transactionStatus")
            .and_then(Value::as_str)
            .unwrap_or("Completed");
        let kind = match tx_status {
            "Completed" => WebhookDomainKind::PaymentCaptured,
            "Authorized" => WebhookDomainKind::PaymentAuthorized,
            "Cancelled" | "Failed" => WebhookDomainKind::PaymentFailed,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let payment_id = json.get("paymentID").and_then(Value::as_str).map(str::to_string);
        let trx_id = json.get("trxID").and_then(Value::as_str).map(str::to_string);
        let amt = json
            .get("amount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, CurrencyCode::BDT).ok())
            .map(|p| p.0);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "bkash:{tx_status}:{}",
                trx_id.as_deref().or(payment_id.as_deref()).unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: payment_id,
            connector_order_id: json
                .get("merchantInvoiceNumber")
                .and_then(Value::as_str)
                .map(str::to_string),
            connector_refund_id: None,
            amount_minor: amt,
            currency: Some(CurrencyCode::BDT),
            raw_event_name: tx_status.to_string(),
        })
    }
}
