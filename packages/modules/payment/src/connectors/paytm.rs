//! Paytm PG v1/v3 Connector (`/theia/api/v1/initiateTransaction`, `/v3/order/status`,
//! `/refund/apply`) with HMAC-SHA256 body checksum signing & verification + major-unit decimals.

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
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, verify_hmac_sha256_hex};
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct PaytmConnector;

impl PaytmConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live("https://securegw-stage.paytm.in", "https://securegw.paytm.in")
    }

    fn website_name(creds: &ConnectorCredentials) -> &str {
        creds.extra_str("website").unwrap_or("DEFAULT")
    }
}

impl PaymentGatewayConnector for PaytmConnector {
    fn id(&self) -> &'static str {
        "paytm"
    }

    fn display_name(&self) -> &'static str {
        "Paytm PG (UPI / Wallet / Cards)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MajorDecimalString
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
        let mid = creds.require_non_empty_id("paytm_mid")?;
        let merchant_key = creds.require_secret("paytm_merchant_key")?;
        let order_id = sanitize_gateway_id_segment(&req.reference_id, "paytm orderId")?;
        let callback_url = validate_optional_redirect(
            req.callback_url
                .as_deref()
                .or(req.redirect_url.as_deref()),
        )?;
        let value_str = req.currency.format_minor_amount(req.amount_minor.0)?;

        let body_obj = json!({
            "requestType": "Payment",
            "mid": mid,
            "websiteName": Self::website_name(creds),
            "orderId": order_id,
            "callbackUrl": callback_url,
            "txnAmount": {
                "value": value_str,
                "currency": req.currency.as_str()
            },
            "userInfo": {
                "custId": req.customer_email.as_deref().unwrap_or("storeos_cust"),
                "mobile": req.customer_phone,
            }
        });
        let sig = compute_hmac_sha256_hex(merchant_key.as_bytes(), body_obj.to_string().as_bytes())?;
        let full = json!({
            "body": body_obj,
            "head": { "signature": sig }
        });

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!(
                "{}/theia/api/v1/initiateTransaction?mid={mid}&orderId={order_id}",
                Self::base_url(creds)
            ),
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: full.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        _req: &GatewayCaptureRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_AUTO_CAPTURE_ONLY",
            message: "Paytm transactions settle via immediate capture or refund".to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "Paytm does not support pre-auth void".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let mid = creds.require_non_empty_id("paytm_mid")?;
        let merchant_key = creds.require_secret("paytm_merchant_key")?;
        let order_id = sanitize_gateway_id_segment(&req.connector_payment_id, "paytm order/txn")?;
        let ref_id = sanitize_gateway_id_segment(&req.idempotency_key, "paytm refId")?;
        let amount_str = req.currency.format_minor_amount(req.amount_minor.0)?;

        let body_obj = json!({
            "mid": mid,
            "txnType": "REFUND",
            "orderId": order_id,
            "txnId": req.connector_capture_id.as_deref().unwrap_or(&order_id),
            "refId": ref_id,
            "refundAmount": amount_str,
        });
        let sig = compute_hmac_sha256_hex(merchant_key.as_bytes(), body_obj.to_string().as_bytes())?;
        let full = json!({
            "body": body_obj,
            "head": { "signature": sig }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/refund/apply", Self::base_url(creds)),
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: full.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let mid = creds.require_non_empty_id("paytm_mid")?;
        let merchant_key = creds.require_secret("paytm_merchant_key")?;
        let order_id = sanitize_gateway_id_segment(
            req.merchant_reference_id
                .as_deref()
                .unwrap_or(&req.connector_payment_id),
            "paytm orderId",
        )?;
        let body_obj = json!({ "mid": mid, "orderId": order_id });
        let sig = compute_hmac_sha256_hex(merchant_key.as_bytes(), body_obj.to_string().as_bytes())?;
        let full = json!({
            "body": body_obj,
            "head": { "signature": sig }
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/v3/order/status", Self::base_url(creds)),
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: full.to_string(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Paytm")?;
        let body = json.get("body").unwrap_or(&json);
        let result_status = body
            .pointer("/resultInfo/resultStatus")
            .and_then(Value::as_str)
            .unwrap_or("PENDING");
        let status = match result_status {
            "S" | "TXN_SUCCESS" => AttemptStatus::Charged,
            "F" | "TXN_FAILURE" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        let txn_token = body
            .get("txnToken")
            .and_then(Value::as_str)
            .map(str::to_string);
        let txn_id = body
            .get("txnId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let order_id = body
            .get("orderId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let curr = body
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::INR);
        let amt = body
            .get("txnAmount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, curr).ok())
            .map(|p| p.0);

        Ok(ParsedGatewayPayment {
            connector_order_id: order_id,
            connector_payment_id: txn_id,
            status,
            redirect_url: None,
            client_secret_or_token: txn_token,
            reported_amount_minor: amt,
            reported_currency: Some(curr),
            raw_status_label: result_status.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let merchant_key = creds.require_secret("paytm_merchant_key")?;
        let sig = header_lookup(req.headers, "x-paytm-signature")
            .ok_or_else(|| EngineError::Unauthorized("Missing X-Paytm-Signature webhook header".into()))?;
        verify_hmac_sha256_hex(merchant_key.as_bytes(), req.raw_body, sig)?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_PAYTM_WEBHOOK",
            message: "Malformed Paytm webhook JSON".to_string(),
        })?;
        let body = json.get("body").unwrap_or(&json);
        let raw_status = body
            .get("STATUS")
            .or_else(|| body.pointer("/resultInfo/resultStatus"))
            .and_then(Value::as_str)
            .unwrap_or("PENDING");
        let kind = match raw_status {
            "TXN_SUCCESS" => WebhookDomainKind::PaymentCaptured,
            "TXN_FAILURE" => WebhookDomainKind::PaymentFailed,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let txn_id = body
            .get("TXNID")
            .or_else(|| body.get("txnId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let order_id = body
            .get("ORDERID")
            .or_else(|| body.get("orderId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let curr = body
            .get("CURRENCY")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::INR);
        let amt = body
            .get("TXNAMOUNT")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, curr).ok())
            .map(|p| p.0);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "paytm:{raw_status}:{}",
                txn_id.as_deref().or(order_id.as_deref()).unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: txn_id,
            connector_order_id: order_id,
            connector_refund_id: None,
            amount_minor: amt,
            currency: Some(curr),
            raw_event_name: raw_status.to_string(),
        })
    }
}
