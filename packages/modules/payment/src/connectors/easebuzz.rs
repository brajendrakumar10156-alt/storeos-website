//! Easebuzz India PG Connector (`/payment/initiateLink`, SHA-512 pipe-delimited hash
//! & reverse-hash constant-time webhook verification).

use crate::connectors::traits::{
    encode_form_urlencoded, parse_json_response, sanitize_gateway_id_segment,
    validate_optional_redirect, ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest,
    GatewayHttpRequest, GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest,
    GatewaySyncRequest, GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment,
    PaymentGatewayConnector, VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::integrity::parse_major_decimal_to_minor;
use crate::models::AttemptStatus;
use serde_json::Value;
use sha2::{Digest, Sha512};
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct EasebuzzConnector;

impl EasebuzzConnector {
    fn base_url(creds: &ConnectorCredentials) -> &'static str {
        creds.sandbox_or_live("https://testpay.easebuzz.in", "https://pay.easebuzz.in")
    }

    fn sha512_hex(input: &str) -> String {
        let mut h = Sha512::new();
        h.update(input.as_bytes());
        hex::encode(h.finalize())
    }
}

impl PaymentGatewayConnector for EasebuzzConnector {
    fn id(&self) -> &'static str {
        "easebuzz"
    }

    fn display_name(&self) -> &'static str {
        "Easebuzz (UPI / Cards / Instant Settlement)"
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
        let key = creds.require_non_empty_id("easebuzz_key")?;
        let salt = creds.require_secret("easebuzz_salt")?;
        let txnid = sanitize_gateway_id_segment(&req.reference_id, "easebuzz txnid")?;
        let amount = req.currency.format_minor_amount(req.amount_minor.0)?;
        let surl = validate_optional_redirect(req.redirect_url.as_deref())?;
        let furl = validate_optional_redirect(
            req.callback_url
                .as_deref()
                .or(req.redirect_url.as_deref()),
        )?;
        let productinfo = req.description.as_deref().unwrap_or("StoreOS Order");
        let firstname = req.customer_email.as_deref().unwrap_or("Buyer");
        let email = req.customer_email.as_deref().unwrap_or("buyer@example.com");
        let phone = req.customer_phone.as_deref().unwrap_or("9999999999");

        // Official forward SHA-512 hash formula:
        // key|txnid|amount|productinfo|firstname|email|udf1|udf2|udf3|udf4|udf5|udf6|udf7|udf8|udf9|udf10|salt
        let hash_input =
            format!("{key}|{txnid}|{amount}|{productinfo}|{firstname}|{email}|||||||||||{salt}");
        let hash = Self::sha512_hex(&hash_input);

        let body = encode_form_urlencoded(&[
            ("key", key.to_string()),
            ("txnid", txnid),
            ("amount", amount),
            ("productinfo", productinfo.to_string()),
            ("firstname", firstname.to_string()),
            ("phone", phone.to_string()),
            ("email", email.to_string()),
            ("surl", surl),
            ("furl", furl),
            ("hash", hash),
        ]);

        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/payment/initiateLink", Self::base_url(creds)),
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
            message: "Easebuzz auto-captures payments immediately".to_string(),
        })
    }

    fn prepare_void(
        &self,
        _req: &GatewayVoidRequest,
        _creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        Err(EngineError::Validation {
            code: "GATEWAY_VOID_UNSUPPORTED",
            message: "Easebuzz uses refund API instead of void".to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let key = creds.require_non_empty_id("easebuzz_key")?;
        let salt = creds.require_secret("easebuzz_salt")?;
        let easepayid = sanitize_gateway_id_segment(&req.connector_payment_id, "easepayid")?;
        let amount = req.currency.format_minor_amount(req.amount_minor.0)?;
        let hash = Self::sha512_hex(&format!("{key}|{easepayid}|{amount}|{salt}"));

        let body = encode_form_urlencoded(&[
            ("key", key.to_string()),
            ("txnid", easepayid),
            ("refund_amount", amount),
            ("hash", hash),
        ]);
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: "https://dashboard.easebuzz.in/transaction/v2/refund".to_string(),
            headers: vec![(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            )],
            body,
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let key = creds.require_non_empty_id("easebuzz_key")?;
        let salt = creds.require_secret("easebuzz_salt")?;
        let txnid = sanitize_gateway_id_segment(
            req.merchant_reference_id
                .as_deref()
                .unwrap_or(&req.connector_payment_id),
            "txnid",
        )?;
        let hash = Self::sha512_hex(&format!("{key}|{txnid}|{salt}"));
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: "https://dashboard.easebuzz.in/transaction/v2.1/retrieve".to_string(),
            headers: vec![(
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            )],
            body: encode_form_urlencoded(&[
                ("key", key.to_string()),
                ("txnid", txnid),
                ("hash", hash),
            ]),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Easebuzz")?;
        let status_num = json.get("status").and_then(Value::as_i64).unwrap_or(0);
        let status = if status_num == 1 {
            AttemptStatus::AuthenticationPending
        } else {
            AttemptStatus::Failure
        };
        let token = json.get("data").and_then(Value::as_str).map(str::to_string);
        Ok(ParsedGatewayPayment {
            connector_order_id: None,
            connector_payment_id: None,
            status,
            redirect_url: token.as_ref().map(|t| format!("https://pay.easebuzz.in/pay/{t}")),
            client_secret_or_token: token,
            reported_amount_minor: None,
            reported_currency: Some(CurrencyCode::INR),
            raw_status_label: status_num.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let key = creds.require_non_empty_id("easebuzz_key")?;
        let salt = creds.require_secret("easebuzz_salt")?;
        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_EASEBUZZ_WEBHOOK",
            message: "Malformed Easebuzz webhook JSON".to_string(),
        })?;
        let status_str = json.get("status").and_then(Value::as_str).unwrap_or("failure");
        let email = json.get("email").and_then(Value::as_str).unwrap_or("");
        let firstname = json.get("firstname").and_then(Value::as_str).unwrap_or("");
        let productinfo = json.get("productinfo").and_then(Value::as_str).unwrap_or("");
        let amount_str = json.get("amount").and_then(Value::as_str).unwrap_or("0.00");
        let txnid = json.get("txnid").and_then(Value::as_str).unwrap_or("");
        let submitted_hash = json
            .get("hash")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::Unauthorized("Missing Easebuzz reverse hash".into()))?;

        let reverse_input = format!(
            "{salt}|{status_str}|||||||||||{email}|{firstname}|{productinfo}|{amount_str}|{txnid}|{key}"
        );
        let expected_hash = Self::sha512_hex(&reverse_input);
        if !constant_time_eq(
            expected_hash.as_bytes(),
            submitted_hash.trim().to_ascii_lowercase().as_bytes(),
        ) {
            return Err(EngineError::Unauthorized("Invalid Easebuzz webhook hash".into()));
        }

        let kind = if status_str.eq_ignore_ascii_case("success") {
            WebhookDomainKind::PaymentCaptured
        } else {
            WebhookDomainKind::PaymentFailed
        };
        let easepayid = json.get("easepayid").and_then(Value::as_str).map(str::to_string);
        let amt = parse_major_decimal_to_minor(amount_str, CurrencyCode::INR)
            .ok()
            .map(|p| p.0);

        Ok(VerifiedWebhookEvent {
            external_event_id: format!(
                "easebuzz:{status_str}:{}",
                easepayid.as_deref().unwrap_or(txnid)
            ),
            event_kind: kind,
            connector_payment_id: easepayid,
            connector_order_id: Some(txnid.to_string()),
            connector_refund_id: None,
            amount_minor: amt,
            currency: Some(CurrencyCode::INR),
            raw_event_name: status_str.to_string(),
        })
    }
}
