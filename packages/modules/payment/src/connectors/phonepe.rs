//! PhonePe PG v1 Connector (`/pg/v1/pay`, `/pg/v1/status`, `/pg/v1/refund`,
//! Base64 + `SHA-256(base64 + path + salt)###salt_index` `X-VERIFY` signing & webhook verification).

use crate::connectors::traits::{
    header_lookup, parse_json_response, sanitize_gateway_id_segment, validate_optional_redirect,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::models::AttemptStatus;
use serde_json::{json, Value};
use storeos_kernel::security::hmac::{
    decode_base64_standard, encode_base64_standard, sha256_hex, verify_phonepe_webhook_x_verify,
};
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct PhonePeConnector;

impl PhonePeConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live(
            "https://api-preprod.phonepe.com/apis/pg-sandbox",
            "https://api.phonepe.com/apis/hermes",
        )
    }

    fn salt_index(creds: &ConnectorCredentials) -> &str {
        creds.extra_str("salt_index").unwrap_or("1")
    }

    fn build_x_verify(payload_b64: &str, api_path: &str, salt_key: &str, salt_index: &str) -> String {
        let digest = sha256_hex(format!("{payload_b64}{api_path}{salt_key}").as_bytes());
        format!("{digest}###{salt_index}")
    }
}

impl PaymentGatewayConnector for PhonePeConnector {
    fn id(&self) -> &'static str {
        "phonepe"
    }

    fn display_name(&self) -> &'static str {
        "PhonePe PG (UPI Intent / QR / Cards)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MinorInteger
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &["INR"]
    }

    fn supports_manual_capture(&self) -> bool {
        false
    }

    fn supports_refund(&self) -> bool {
        true
    }

    fn prepare_create_payment(
        &self,
        req: &GatewayPaymentRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_id = creds.require_non_empty_id("phonepe_merchant_id")?;
        let salt_key = creds.require_secret("phonepe_salt_key")?;
        let redirect_url = validate_optional_redirect(req.redirect_url.as_deref())?;
        let callback_url = validate_optional_redirect(
            req.callback_url
                .as_deref()
                .or(req.redirect_url.as_deref()),
        )?;
        let tx_id = sanitize_gateway_id_segment(&req.reference_id, "merchantTransactionId")?;

        let raw_payload = json!({
            "merchantId": merchant_id,
            "merchantTransactionId": tx_id,
            "merchantUserId": req.customer_email.as_deref().unwrap_or("storeos_guest"),
            "amount": req.amount_minor.0,
            "redirectUrl": redirect_url,
            "redirectMode": "REDIRECT",
            "callbackUrl": callback_url,
            "mobileNumber": req.customer_phone,
            "paymentInstrument": { "type": "PAY_PAGE" }
        });
        let b64 = encode_base64_standard(raw_payload.to_string().as_bytes());
        let x_verify = Self::build_x_verify(&b64, "/pg/v1/pay", salt_key, Self::salt_index(creds));

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/v1/pay", Self::base_url(creds)),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("X-VERIFY".to_string(), x_verify),
            ],
            body: json!({ "request": b64 }).to_string(),
        })
    }

    fn prepare_capture(
        &self,
        _req: &GatewayCaptureRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_AUTO_CAPTURE_ONLY",
            message: "PhonePe transactions are auto-captured on buyer UPI/instrument confirmation"
                .to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "PhonePe does not support manual void; issue refund on captured tx".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_id = creds.require_non_empty_id("phonepe_merchant_id")?;
        let salt_key = creds.require_secret("phonepe_salt_key")?;
        let orig_tx = sanitize_gateway_id_segment(&req.connector_payment_id, "phonepe tx")?;
        let refund_tx = sanitize_gateway_id_segment(&req.idempotency_key, "phonepe refund id")?;

        let raw_payload = json!({
            "merchantId": merchant_id,
            "merchantUserId": "storeos_refund",
            "originalTransactionId": orig_tx,
            "merchantTransactionId": refund_tx,
            "amount": req.amount_minor.0,
        });
        let b64 = encode_base64_standard(raw_payload.to_string().as_bytes());
        let x_verify =
            Self::build_x_verify(&b64, "/pg/v1/refund", salt_key, Self::salt_index(creds));

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/pg/v1/refund", Self::base_url(creds)),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("X-VERIFY".to_string(), x_verify),
            ],
            body: json!({ "request": b64 }).to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_id = creds.require_non_empty_id("phonepe_merchant_id")?;
        let salt_key = creds.require_secret("phonepe_salt_key")?;
        let tx = sanitize_gateway_id_segment(
            req.merchant_reference_id
                .as_deref()
                .unwrap_or(&req.connector_payment_id),
            "merchantTransactionId",
        )?;
        let api_path = format!("/pg/v1/status/{merchant_id}/{tx}");
        let x_verify = Self::build_x_verify("", &api_path, salt_key, Self::salt_index(creds));

        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}{api_path}", Self::base_url(creds)),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("X-VERIFY".to_string(), x_verify),
                ("X-MERCHANT-ID".to_string(), merchant_id.to_string()),
            ],
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "PhonePe")?;
        let code = json.get("code").and_then(Value::as_str).unwrap_or("PAYMENT_PENDING");
        let status = match code {
            "PAYMENT_SUCCESS" => AttemptStatus::Charged,
            "PAYMENT_ERROR" | "PAYMENT_DECLINED" | "TRANSACTION_NOT_FOUND" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        let redirect_url = json
            .pointer("/data/instrumentResponse/redirectInfo/url")
            .and_then(Value::as_str)
            .map(str::to_string);
        let tx_id = json
            .pointer("/data/transactionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let merch_tx = json
            .pointer("/data/merchantTransactionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let amount = json.pointer("/data/amount").and_then(Value::as_i64);

        Ok(ParsedGatewayPayment {
            connector_order_id: merch_tx,
            connector_payment_id: tx_id,
            status,
            redirect_url,
            client_secret_or_token: None,
            reported_amount_minor: amount,
            reported_currency: Some(CurrencyCode::INR),
            raw_status_label: code.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let salt_key = creds.require_secret("phonepe_salt_key")?;
        let x_verify = header_lookup(req.headers, "x-verify")
            .ok_or_else(|| EngineError::Unauthorized("Missing PhonePe X-VERIFY header".into()))?;
        let outer: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_PHONEPE_WEBHOOK",
            message: "Malformed PhonePe webhook envelope JSON".to_string(),
        })?;
        let b64_resp = outer
            .get("response")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::Unauthorized("Missing PhonePe response base64".into()))?;

        verify_phonepe_webhook_x_verify(salt_key, Self::salt_index(creds), b64_resp, x_verify)?;

        let inner_bytes = decode_base64_standard(b64_resp)?;
        let inner: Value = serde_json::from_slice(&inner_bytes).map_err(|_| EngineError::Validation {
            code: "INVALID_PHONEPE_INNER",
            message: "Malformed PhonePe inner JSON".to_string(),
        })?;
        let code = inner.get("code").and_then(Value::as_str).unwrap_or("UNKNOWN");
        let kind = match code {
            "PAYMENT_SUCCESS" => WebhookDomainKind::PaymentCaptured,
            "PAYMENT_ERROR" | "PAYMENT_DECLINED" | "PAYMENT_CANCELLED" => {
                WebhookDomainKind::PaymentFailed
            }
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let tx_id = inner
            .pointer("/data/transactionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let merch_tx = inner
            .pointer("/data/merchantTransactionId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let amount = inner.pointer("/data/amount").and_then(Value::as_i64);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "phonepe:{code}:{}",
                tx_id.as_deref().or(merch_tx.as_deref()).unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: tx_id,
            connector_order_id: merch_tx,
            connector_refund_id: None,
            amount_minor: amount,
            currency: Some(CurrencyCode::INR),
            raw_event_name: code.to_string(),
        })
    }
}
