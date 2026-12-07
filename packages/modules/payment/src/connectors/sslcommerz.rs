//! SSLCommerz v4 Connector (Bangladesh Cards, Nagad, bKash, Rocket, Upay, Bank):
//! `/gwprocess/v4/api.php`, `/validator/api/validationserverAPI.php`, IPN verification & refund API.

use crate::connectors::traits::{
    encode_form_urlencoded, header_lookup, parse_json_response, sanitize_gateway_id_segment,
    validate_optional_redirect, ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest,
    GatewayHttpRequest, GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest,
    GatewaySyncRequest, GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment,
    PaymentGatewayConnector, VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::integrity::parse_major_decimal_to_minor;
use crate::models::AttemptStatus;
use serde_json::Value;
use storeos_kernel::security::hmac::verify_hmac_sha256_hex;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct SslCommerzConnector;

impl SslCommerzConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live(
            "https://sandbox.sslcommerz.com",
            "https://securepay.sslcommerz.com",
        )
    }
}

impl PaymentGatewayConnector for SslCommerzConnector {
    fn id(&self) -> &'static str {
        "sslcommerz"
    }

    fn display_name(&self) -> &'static str {
        "SSLCommerz v4 (Bangladesh Cards / MFS / NetBanking)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MajorDecimalString
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &["BDT", "USD", "EUR", "GBP", "INR", "AUD", "CAD", "SGD"]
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
        let store_id = creds.require_non_empty_id("sslcommerz_store_id")?;
        let store_passwd = creds.require_secret("sslcommerz_store_passwd")?;
        let tran_id = sanitize_gateway_id_segment(&req.reference_id, "sslcommerz tran_id")?;
        let amount_str = req.currency.format_minor_amount(req.amount_minor.0)?;
        let success_url = validate_optional_redirect(req.redirect_url.as_deref())?;
        let fail_url = validate_optional_redirect(req.redirect_url.as_deref())?;
        let cancel_url = validate_optional_redirect(req.redirect_url.as_deref())?;
        let ipn_url = validate_optional_redirect(
            req.callback_url
                .as_deref()
                .or(req.redirect_url.as_deref()),
        )?;

        let body = encode_form_urlencoded(&[
            ("store_id", store_id.to_string()),
            ("store_passwd", store_passwd.to_string()),
            ("total_amount", amount_str),
            ("currency", req.currency.as_str().to_string()),
            ("tran_id", tran_id),
            ("success_url", success_url),
            ("fail_url", fail_url),
            ("cancel_url", cancel_url),
            ("ipn_url", ipn_url),
            ("cus_name", "StoreOS Buyer".to_string()),
            (
                "cus_email",
                req.customer_email
                    .clone()
                    .unwrap_or_else(|| "buyer@example.com".to_string()),
            ),
            (
                "cus_phone",
                req.customer_phone
                    .clone()
                    .unwrap_or_else(|| "+8801700000000".to_string()),
            ),
            ("shipping_method", "NO".to_string()),
            (
                "product_name",
                req.description
                    .clone()
                    .unwrap_or_else(|| "StoreOS Order".to_string()),
            ),
            ("product_category", "Ecommerce".to_string()),
            ("product_profile", "general".to_string()),
        ]);

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/gwprocess/v4/api.php", Self::base_url(creds)),
            headers: vec![(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            )],
            body,
        })
    }

    fn prepare_capture(
        &self,
        _req: &GatewayCaptureRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_AUTO_CAPTURE_ONLY",
            message: "SSLCommerz settles via immediate charge and refund API".to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "SSLCommerz does not support void; initiate refund instead".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let store_id = creds.require_non_empty_id("sslcommerz_store_id")?;
        let store_passwd = creds.require_secret("sslcommerz_store_passwd")?;
        let bank_tran_id =
            sanitize_gateway_id_segment(&req.connector_payment_id, "sslcommerz bank_tran_id")?;
        let refe_id = sanitize_gateway_id_segment(&req.idempotency_key, "sslcommerz refe_id")?;
        let refund_amount = req.currency.format_minor_amount(req.amount_minor.0)?;

        let query = encode_form_urlencoded(&[
            ("bank_tran_id", bank_tran_id),
            ("refund_amount", refund_amount),
            (
                "refund_remarks",
                req.reason.clone().unwrap_or_else(|| "Merchant refund".to_string()),
            ),
            ("refe_id", refe_id),
            ("store_id", store_id.to_string()),
            ("store_passwd", store_passwd.to_string()),
            ("format", "json".to_string()),
        ]);

        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!(
                "{}/validator/api/merchantTransIDvalidationAPI.php?{query}",
                Self::base_url(creds)
            ),
            headers: vec![],
            body: String::new(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let store_id = creds.require_non_empty_id("sslcommerz_store_id")?;
        let store_passwd = creds.require_secret("sslcommerz_store_passwd")?;
        let val_id = sanitize_gateway_id_segment(&req.connector_payment_id, "sslcommerz val_id")?;
        let query = encode_form_urlencoded(&[
            ("val_id", val_id),
            ("store_id", store_id.to_string()),
            ("store_passwd", store_passwd.to_string()),
            ("format", "json".to_string()),
        ]);
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!(
                "{}/validator/api/validationserverAPI.php?{query}",
                Self::base_url(creds)
            ),
            headers: vec![],
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "SSLCommerz")?;
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("PENDING");
        let status = match status_str {
            "VALID" | "VALIDATED" => AttemptStatus::Charged,
            "FAILED" | "CANCELLED" => AttemptStatus::Failure,
            _ => AttemptStatus::AuthenticationPending,
        };
        let curr = json
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::BDT);
        let amt = json
            .get("amount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, curr).ok())
            .map(|p| p.0);

        Ok(ParsedGatewayPayment {
            connector_order_id: json.get("tran_id").and_then(Value::as_str).map(str::to_string),
            connector_payment_id: json
                .get("val_id")
                .or_else(|| json.get("sessionkey"))
                .and_then(Value::as_str)
                .map(str::to_string),
            status,
            redirect_url: json
                .get("GatewayPageURL")
                .and_then(Value::as_str)
                .map(str::to_string),
            client_secret_or_token: json
                .get("sessionkey")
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
        let secret = creds.require_webhook_secret()?;
        let sig = header_lookup(req.headers, "x-sslcommerz-signature").ok_or_else(|| {
            EngineError::Unauthorized("Missing X-SslCommerz-Signature IPN relay header".into())
        })?;
        verify_hmac_sha256_hex(secret, req.raw_body, sig)?;

        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_SSLCOMMERZ_IPN",
            message: "Malformed SSLCommerz webhook JSON".to_string(),
        })?;
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("FAILED");
        let kind = match status_str {
            "VALID" | "VALIDATED" => WebhookDomainKind::PaymentCaptured,
            "FAILED" | "CANCELLED" => WebhookDomainKind::PaymentFailed,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let val_id = json.get("val_id").and_then(Value::as_str).map(str::to_string);
        let tran_id = json.get("tran_id").and_then(Value::as_str).map(str::to_string);
        let curr = json
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok())
            .unwrap_or(CurrencyCode::BDT);
        let amt = json
            .get("amount")
            .and_then(Value::as_str)
            .and_then(|s| parse_major_decimal_to_minor(s, curr).ok())
            .map(|p| p.0);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "sslcommerz:{status_str}:{}",
                val_id.as_deref().or(tran_id.as_deref()).unwrap_or("evt")
            ),
            event_kind: kind,
            connector_payment_id: val_id,
            connector_order_id: tran_id,
            connector_refund_id: None,
            amount_minor: amt,
            currency: Some(curr),
            raw_event_name: status_str.to_string(),
        })
    }
}
