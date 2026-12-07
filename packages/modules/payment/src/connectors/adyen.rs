//! Adyen Checkout v71 Connector (`/v71/sessions`, `/v71/payments/{psp}/captures|cancels|refunds`,
//! `X-API-Key` auth, and 8-field canonical Base64 HMAC-SHA256 webhook verification).

use crate::connectors::traits::{
    parse_json_response, sanitize_gateway_id_segment, validate_optional_redirect,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
use crate::models::AttemptStatus;
use serde_json::{json, Value};
use storeos_kernel::security::hmac::verify_adyen_hmac_signature;
use storeos_kernel::types::{CurrencyCode, EngineError};

pub struct AdyenConnector;

impl AdyenConnector {
    fn base_url(creds: &ConnectorCredentials) -> String {
        if let Some(prefix) = creds.extra_str("live_url_prefix")
            && matches!(creds.environment, crate::models::GatewayEnvironment::Live)
        {
            return format!("https://{prefix}-checkout-live.adyenpayments.com/checkout/v71");
        }
        "https://checkout-test.adyen.com/v71".to_string()
    }

    fn headers(creds: &ConnectorCredentials) -> Result<Vec<(String, String)>, EngineError> {
        let api_key = creds.require_secret("adyen_api_key")?;
        Ok(vec![
            ("X-API-Key".to_string(), api_key.to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ])
    }
}

impl PaymentGatewayConnector for AdyenConnector {
    fn id(&self) -> &'static str {
        "adyen"
    }

    fn display_name(&self) -> &'static str {
        "Adyen Checkout v71 (Global Enterprise)"
    }

    fn amount_format(&self) -> GatewayAmountFormat {
        GatewayAmountFormat::MinorInteger
    }

    fn supported_currencies(&self) -> &'static [&'static str] {
        &[]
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
        let merchant_acct = creds.require_non_empty_id("adyen_merchant_account")?;
        let return_url = validate_optional_redirect(req.redirect_url.as_deref())?;
        let ref_id = sanitize_gateway_id_segment(&req.reference_id, "adyen reference")?;
        let mut payload = json!({
            "merchantAccount": merchant_acct,
            "amount": {
                "currency": req.currency.as_str(),
                "value": req.amount_minor.0,
            },
            "reference": ref_id,
            "returnUrl": return_url,
        });
        if req.manual_capture
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("captureDelayHours".to_string(), json!(0));
        }
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/sessions", Self::base_url(creds)),
            headers: Self::headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_capture(
        &self,
        req: &GatewayCaptureRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_acct = creds.require_non_empty_id("adyen_merchant_account")?;
        let psp = sanitize_gateway_id_segment(&req.connector_payment_id, "adyen pspReference")?;
        let payload = json!({
            "merchantAccount": merchant_acct,
            "amount": {
                "currency": req.currency.as_str(),
                "value": req.amount_minor.0,
            },
            "reference": req.idempotency_key,
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/payments/{psp}/captures", Self::base_url(creds)),
            headers: Self::headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_void(
        &self,
        req: &GatewayVoidRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_acct = creds.require_non_empty_id("adyen_merchant_account")?;
        let psp = sanitize_gateway_id_segment(&req.connector_payment_id, "adyen pspReference")?;
        let payload = json!({
            "merchantAccount": merchant_acct,
            "reference": req.idempotency_key,
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/payments/{psp}/cancels", Self::base_url(creds)),
            headers: Self::headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_refund(
        &self,
        req: &GatewayRefundRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let merchant_acct = creds.require_non_empty_id("adyen_merchant_account")?;
        let psp = sanitize_gateway_id_segment(&req.connector_payment_id, "adyen pspReference")?;
        let payload = json!({
            "merchantAccount": merchant_acct,
            "amount": {
                "currency": req.currency.as_str(),
                "value": req.amount_minor.0,
            },
            "reference": req.idempotency_key,
        });
        Ok(GatewayHttpRequest {
            method: "POST".to_string(),
            url: format!("{}/payments/{psp}/refunds", Self::base_url(creds)),
            headers: Self::headers(creds)?,
            body: payload.to_string(),
        })
    }

    fn prepare_sync(
        &self,
        req: &GatewaySyncRequest,
        creds: &ConnectorCredentials,
    ) -> Result<GatewayHttpRequest, EngineError> {
        let sid = sanitize_gateway_id_segment(&req.connector_payment_id, "adyen session/psp id")?;
        Ok(GatewayHttpRequest {
            method: "GET".to_string(),
            url: format!("{}/sessions/{sid}", Self::base_url(creds)),
            headers: Self::headers(creds)?,
            body: String::new(),
        })
    }

    fn parse_payment_response(
        &self,
        res: &GatewayHttpResponse,
    ) -> Result<ParsedGatewayPayment, EngineError> {
        let json = parse_json_response(res, "Adyen")?;
        let result_code = json
            .get("resultCode")
            .or_else(|| json.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("active");
        let status = match result_code {
            "Authorised" | "Completed" | "received" => AttemptStatus::Charged,
            "Refused" | "Error" | "Cancelled" => AttemptStatus::Failure,
            "RedirectShopper" | "IdentifyShopper" | "ChallengeShopper" => {
                AttemptStatus::AuthenticationPending
            }
            _ => AttemptStatus::Started,
        };
        let psp = json
            .get("pspReference")
            .or_else(|| json.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let amt = json.pointer("/amount/value").and_then(Value::as_i64);
        let curr = json
            .pointer("/amount/currency")
            .and_then(Value::as_str)
            .and_then(|c| CurrencyCode::parse(c).ok());

        Ok(ParsedGatewayPayment {
            connector_order_id: json.get("reference").and_then(Value::as_str).map(str::to_string),
            connector_payment_id: psp,
            status,
            redirect_url: json.get("url").and_then(Value::as_str).map(str::to_string),
            client_secret_or_token: json
                .get("sessionData")
                .and_then(Value::as_str)
                .map(str::to_string),
            reported_amount_minor: amt,
            reported_currency: curr,
            raw_status_label: result_code.to_string(),
        })
    }

    fn verify_and_parse_webhook(
        &self,
        req: &IncomingWebhookInput<'_>,
        creds: &ConnectorCredentials,
    ) -> Result<VerifiedWebhookEvent, EngineError> {
        let hex_hmac_key = std::str::from_utf8(creds.require_webhook_secret()?)
            .map_err(|_| EngineError::Unauthorized("Adyen HMAC key must be UTF-8 hex".into()))?;
        let json: Value = serde_json::from_slice(req.raw_body).map_err(|_| EngineError::Validation {
            code: "INVALID_ADYEN_WEBHOOK",
            message: "Malformed Adyen notification JSON".to_string(),
        })?;
        let item = json
            .pointer("/notificationItems/0/NotificationRequestItem")
            .ok_or_else(|| EngineError::Validation {
                code: "MISSING_ADYEN_ITEM",
                message: "Missing NotificationRequestItem in Adyen webhook".to_string(),
            })?;

        let psp_ref = item.get("pspReference").and_then(Value::as_str).unwrap_or("");
        let orig_ref = item
            .get("originalReference")
            .and_then(Value::as_str)
            .unwrap_or("");
        let merchant_account = item
            .get("merchantAccountCode")
            .and_then(Value::as_str)
            .unwrap_or("");
        let merchant_ref = item
            .get("merchantReference")
            .and_then(Value::as_str)
            .unwrap_or("");
        let value_minor = item.pointer("/amount/value").and_then(Value::as_i64).unwrap_or(0);
        let currency_str = item
            .pointer("/amount/currency")
            .and_then(Value::as_str)
            .unwrap_or("EUR");
        let event_code = item.get("eventCode").and_then(Value::as_str).unwrap_or("");
        let success_str = match item.get("success") {
            Some(Value::Bool(true)) => "true",
            Some(Value::Bool(false)) => "false",
            Some(Value::String(s)) => s.as_str(),
            _ => "false",
        };
        let b64_sig = item
            .pointer("/additionalData/hmacSignature")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::Unauthorized("Missing Adyen additionalData.hmacSignature".into()))?;

        verify_adyen_hmac_signature(
            hex_hmac_key,
            psp_ref,
            orig_ref,
            merchant_account,
            merchant_ref,
            value_minor,
            currency_str,
            event_code,
            success_str,
            b64_sig,
        )?;

        let ok_flag = success_str.eq_ignore_ascii_case("true");
        let kind = match (event_code, ok_flag) {
            ("AUTHORISATION", true) => WebhookDomainKind::PaymentAuthorized,
            ("CAPTURE", true) => WebhookDomainKind::PaymentCaptured,
            ("AUTHORISATION" | "CAPTURE", false) => WebhookDomainKind::PaymentFailed,
            ("REFUND", true) => WebhookDomainKind::RefundSucceeded,
            ("REFUND", false) => WebhookDomainKind::RefundFailed,
            ("CHARGEBACK", _) => WebhookDomainKind::DisputeOpened,
            _ => WebhookDomainKind::IgnoredInfoEvent,
        };
        let curr = CurrencyCode::parse(currency_str).ok();

        Ok(VerifiedWebhookEvent {
            external_event_id: format!("adyen:{event_code}:{psp_ref}:{orig_ref}"),
            event_kind: kind,
            connector_payment_id: Some(if orig_ref.is_empty() { psp_ref } else { orig_ref }.to_string()),
            connector_order_id: Some(merchant_ref.to_string()),
            connector_refund_id: if event_code == "REFUND" {
                Some(psp_ref.to_string())
            } else {
                None
            },
            amount_minor: Some(value_minor),
            currency: curr,
            raw_event_name: event_code.to_string(),
        })
    }
}
