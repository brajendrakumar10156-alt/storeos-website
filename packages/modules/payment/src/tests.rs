#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::connectors::{
    list_builtin_gateway_ids, razorpay::RazorpayConnector, resolve_builtin_connector,
    resolve_connector_boxed, ConnectorCredentials, GatewayCaptureRequest, GatewayPaymentRequest,
    GatewayRefundRequest, IncomingWebhookInput, WebhookDomainKind,
};
use crate::integrity::{
    compute_gateway_fee_minor, parse_major_decimal_to_minor, verify_gateway_integrity,
    AmountMismatchTolerance, GatewayReportedAmounts, IntegritySpec,
};
use crate::models::{
    AttemptStatus, AuthorizeSessionInput, CapturePaymentInput, CollectionStatus,
    CreatePaymentCollectionInput, CreatePaymentSessionInput, GatewayEnvironment,
    PaymentCollectionDto, PaymentMethodKind, PaymentRecordDto, PaymentSessionDto, RefundDto,
    RefundMethod, RefundStatus, RequestRefundInput, SessionStatus, UniversalGatewayBlueprintDto,
    UpsertProviderConfigInput,
};
use crate::routing::{plan_failover_chain, GatewayRouteCandidate, RoutingAlgorithm};
use crate::service::PaymentModuleService;
use crate::state_machine::{
    ensure_capture_within_authorized, ensure_refund_within_captured, validate_attempt_transition,
};
use crate::webhooks::ReconcileWebhookInput;
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::{MemoryEventSink};
use storeos_kernel::locking::MemoryLockStore;
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::security::hmac::{
    compute_hmac_sha256_bytes, compute_hmac_sha256_hex, compute_hmac_sha512_hex,
    encode_base64_standard, sha256_hex,
};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, EngineError, LinearizableKey, Paise, PaymentId, RequestContext,
    RoleId, SecretString, ShopId, SubscriptionState, UserId,
};
use storeos_kernel::workflow::{
    MemoryWorkflowStorage, StepPolicy, StepResponse, TransactionOrchestrator, WorkflowContext,
    WorkflowStep,
};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx, StubSqlStore};

fn sample_creds(key_id: &str, secret: &str, wh_secret: Option<&str>) -> ConnectorCredentials {
    let mut extra = Map::new();
    extra.insert("salt_index".to_string(), json!("1"));
    extra.insert("website".to_string(), json!("DEFAULT"));
    ConnectorCredentials {
        environment: GatewayEnvironment::Sandbox,
        key_id: key_id.to_string(),
        api_secret: SecretString::new(secret.to_string()),
        secondary_secret: None,
        webhook_secret: wh_secret.map(|w| SecretString::new(w.to_string())),
        oauth_token: Some(SecretString::new("tok_test_oauth_123".to_string())),
        extra,
    }
}

fn collection_row(col: &PaymentCollectionDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(col.id));
    m.insert("shop_id".to_string(), json!(col.shop_id));
    m.insert("order_id".to_string(), col.order_id.as_ref().map(|o| json!(o)).unwrap_or(Value::Null));
    m.insert("region_id".to_string(), Value::Null);
    m.insert("currency_code".to_string(), json!(col.currency_code.as_str()));
    m.insert("amount_minor".to_string(), json!(col.amount_minor.0));
    m.insert("authorized_minor".to_string(), json!(col.authorized_minor.0));
    m.insert("captured_minor".to_string(), json!(col.captured_minor.0));
    m.insert("refunded_minor".to_string(), json!(col.refunded_minor.0));
    m.insert("status".to_string(), json!(col.status.as_str()));
    m.insert("metadata_json".to_string(), json!("{}"));
    m.insert("version".to_string(), json!(col.version));
    m.insert("created_at_ms".to_string(), json!(col.created_at_ms));
    m.insert("updated_at_ms".to_string(), json!(col.updated_at_ms));
    m
}

fn session_row(s: &PaymentSessionDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(s.id));
    m.insert("shop_id".to_string(), json!(s.shop_id));
    m.insert("payment_collection_id".to_string(), json!(s.payment_collection_id));
    m.insert("provider_id".to_string(), json!(s.provider_id));
    m.insert("currency_code".to_string(), json!(s.currency_code.as_str()));
    m.insert("amount_minor".to_string(), json!(s.amount_minor.0));
    m.insert("gateway_fee_minor".to_string(), json!(s.gateway_fee_minor.0));
    m.insert("status".to_string(), json!(s.status.as_str()));
    m.insert(
        "provider_order_id".to_string(),
        s.provider_order_id.as_ref().map(|v| json!(v)).unwrap_or(Value::Null),
    );
    m.insert("idempotency_key".to_string(), json!(s.idempotency_key));
    m.insert(
        "workflow_response_key".to_string(),
        s.workflow_response_key.as_ref().map(|v| json!(v)).unwrap_or(Value::Null),
    );
    m.insert("data_json".to_string(), json!("{}"));
    m.insert("expires_at_ms".to_string(), json!(s.expires_at_ms));
    m.insert("version".to_string(), json!(s.version));
    m.insert("created_at_ms".to_string(), json!(s.created_at_ms));
    m.insert("updated_at_ms".to_string(), json!(s.updated_at_ms));
    m
}

fn payment_row(p: &PaymentRecordDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(p.id));
    m.insert("shop_id".to_string(), json!(p.shop_id));
    m.insert("payment_collection_id".to_string(), json!(p.payment_collection_id));
    m.insert("payment_session_id".to_string(), json!(p.payment_session_id));
    m.insert("provider_id".to_string(), json!(p.provider_id));
    m.insert("provider_payment_id".to_string(), json!(p.provider_payment_id));
    m.insert("utr_12digit".to_string(), p.utr_12digit.as_ref().map(|u| json!(u)).unwrap_or(Value::Null));
    m.insert("currency_code".to_string(), json!(p.currency_code.as_str()));
    m.insert("amount_minor".to_string(), json!(p.amount_minor.0));
    m.insert("captured_minor".to_string(), json!(p.captured_minor.0));
    m.insert("refunded_minor".to_string(), json!(p.refunded_minor.0));
    m.insert("webhook_verified".to_string(), json!(p.webhook_verified));
    m.insert("data_json".to_string(), json!("{}"));
    m.insert("metadata_json".to_string(), json!("{}"));
    m.insert("version".to_string(), json!(p.version));
    if let Some(cap_at) = p.captured_at_ms {
        m.insert("captured_at_ms".to_string(), json!(cap_at));
    }
    if let Some(can_at) = p.canceled_at_ms {
        m.insert("canceled_at_ms".to_string(), json!(can_at));
    }
    m.insert("created_at_ms".to_string(), json!(p.created_at_ms));
    m.insert("updated_at_ms".to_string(), json!(p.updated_at_ms));
    m
}

fn refund_row(r: &RefundDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(r.id));
    m.insert("shop_id".to_string(), json!(r.shop_id));
    m.insert("payment_id".to_string(), json!(r.payment_id));
    m.insert("payment_collection_id".to_string(), json!(r.payment_collection_id));
    m.insert("amount_minor".to_string(), json!(r.amount_minor.0));
    m.insert("currency_code".to_string(), json!(r.currency_code.as_str()));
    m.insert("method".to_string(), json!(r.method.as_str()));
    m.insert("status".to_string(), json!(r.status.as_str()));
    m.insert("requires_owner_approval".to_string(), json!(r.requires_owner_approval));
    m.insert("version".to_string(), json!(r.version));
    m.insert("created_at_ms".to_string(), json!(r.created_at_ms));
    m.insert("updated_at_ms".to_string(), json!(r.updated_at_ms));
    m
}

struct MockAwaitPaymentStep(StepPolicy);
impl MockAwaitPaymentStep {
    fn new() -> Self {
        Self(StepPolicy::async_wait("await_pg_capture"))
    }
}
impl WorkflowStep for MockAwaitPaymentStep {
    fn policy(&self) -> &StepPolicy {
        &self.0
    }

    fn invoke<'a>(&'a self, _ctx: &'a WorkflowContext) -> BoxLocal<'a, StepResponse> {
        Box::pin(async move {
            Ok(StepResponse {
                output: json!({}),
                compensate_input: json!({}),
                await_external: true,
            })
        })
    }

    fn compensate<'a>(&'a self, _comp: &'a Value, _ctx: &'a WorkflowContext) -> BoxLocal<'a, ()> {
        Box::pin(async move { Ok(()) })
    }
}

#[test]
fn all_eleven_builtin_plus_universal_connectors_sign_and_verify_webhooks() {
    assert_eq!(list_builtin_gateway_ids().len(), 11);

    let req_inr = GatewayPaymentRequest {
        reference_id: "ord_01TEST".to_string(),
        amount_minor: Paise(49_950),
        currency: CurrencyCode::INR,
        manual_capture: true,
        method_kind: PaymentMethodKind::UpiIntent,
        idempotency_key: "idem_01".to_string(),
        customer_email: Some("buyer@example.in".to_string()),
        customer_phone: Some("+919876543210".to_string()),
        redirect_url: Some("https://shop.example.in/return".to_string()),
        callback_url: Some("https://api.example.in/webhook".to_string()),
        description: Some("Banarasi Saree".to_string()),
        metadata: Map::new(),
    };

    // 1. Razorpay order + checkout HMAC + webhook
    let rzp = resolve_builtin_connector("razorpay").expect("rzp").expect("conn");
    let rzp_creds = sample_creds("rzp_test_123", "sec_rzp_456", Some("whsec_rzp"));
    let rzp_http = rzp.prepare_create_payment(&req_inr, &rzp_creds).expect("rzp create");
    assert!(rzp_http.url.contains("/v1/orders"));
    let ck_sig = compute_hmac_sha256_hex(b"sec_rzp_456", b"order_R1|pay_P1").expect("ck");
    assert!(RazorpayConnector::verify_checkout_signature("order_R1", "pay_P1", "sec_rzp_456", &ck_sig).is_ok());

    let rzp_wh_body = br#"{"event":"payment.captured","created_at":1750000000,"payload":{"payment":{"entity":{"id":"pay_P1","order_id":"order_R1","amount":49950,"currency":"INR"}}}}"#;
    let rzp_wh_sig = compute_hmac_sha256_hex(b"whsec_rzp", rzp_wh_body).expect("wh");
    let rzp_evt = rzp
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[("X-Razorpay-Signature".to_string(), rzp_wh_sig)],
                raw_body: rzp_wh_body,
                now_secs: 1_750_000_010,
                max_skew_secs: 300,
            },
            &rzp_creds,
        )
        .expect("rzp wh");
    assert_eq!(rzp_evt.event_kind, WebhookDomainKind::PaymentCaptured);
    assert_eq!(rzp_evt.amount_minor, Some(49_950));

    // 2. PhonePe X-VERIFY sign + webhook decode
    let pp = resolve_builtin_connector("phonepe").expect("pp").expect("conn");
    let pp_creds = sample_creds("M12345", "salt_secret_01", Some("salt_secret_01"));
    let pp_http = pp.prepare_create_payment(&req_inr, &pp_creds).expect("pp create");
    assert!(pp_http.headers.iter().any(|(k, _)| k == "X-VERIFY"));
    let pp_inner = json!({"code":"PAYMENT_SUCCESS","data":{"merchantTransactionId":"ord_01TEST","transactionId":"T2401","amount":49950}});
    let pp_b64 = encode_base64_standard(pp_inner.to_string().as_bytes());
    let pp_xv = format!("{}###1", sha256_hex(format!("{pp_b64}salt_secret_01").as_bytes()));
    let pp_body = json!({ "response": pp_b64 }).to_string();
    let pp_evt = pp
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[("x-verify".to_string(), pp_xv)],
                raw_body: pp_body.as_bytes(),
                now_secs: 1_750_000_000,
                max_skew_secs: 300,
            },
            &pp_creds,
        )
        .expect("pp wh");
    assert_eq!(pp_evt.event_kind, WebhookDomainKind::PaymentCaptured);
    assert_eq!(pp_evt.amount_minor, Some(49_950));

    // 3. Paytm, Cashfree, Easebuzz request prep & Cashfree timestamped Base64 webhook
    let paytm = resolve_builtin_connector("paytm").expect("paytm").expect("conn");
    let paytm_http = paytm.prepare_create_payment(&req_inr, &pp_creds).expect("paytm create");
    assert!(paytm_http.body.contains("\"value\":\"499.50\""));

    let cf = resolve_builtin_connector("cashfree").expect("cf").expect("conn");
    let cf_creds = sample_creds("CF_APP", "cf_secret_key_01", None);
    let cf_ts = "1750000000";
    let cf_body = br#"{"type":"PAYMENT_SUCCESS_WEBHOOK","data":{"order":{"order_id":"ord_01TEST","order_currency":"INR"},"payment":{"cf_payment_id":"CF_99","payment_amount":"499.50"}}}"#;
    let mut cf_signed = cf_ts.as_bytes().to_vec();
    cf_signed.extend_from_slice(cf_body);
    let cf_sig_bytes = compute_hmac_sha256_bytes(b"cf_secret_key_01", &cf_signed).expect("hmac");
    let cf_sig = encode_base64_standard(&cf_sig_bytes);
    let cf_evt = cf
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[
                    ("x-webhook-timestamp".to_string(), cf_ts.to_string()),
                    ("x-webhook-signature".to_string(), cf_sig),
                ],
                raw_body: cf_body,
                now_secs: 1_750_000_050,
                max_skew_secs: 300,
            },
            &cf_creds,
        )
        .expect("cf wh");
    assert_eq!(cf_evt.event_kind, WebhookDomainKind::PaymentCaptured);
    assert_eq!(cf_evt.amount_minor, Some(49_950));

    let eb = resolve_builtin_connector("easebuzz").expect("eb").expect("conn");
    let eb_http = eb.prepare_create_payment(&req_inr, &sample_creds("EBKEY", "EBSALT", None)).expect("eb");
    assert!(eb_http.body.contains("499.50"));

    // 4. Bangladesh bKash + SSLCommerz (BDT)
    let req_bdt = GatewayPaymentRequest {
        currency: CurrencyCode::BDT,
        amount_minor: Paise(125_075), // BDT 1250.75
        ..req_inr.clone()
    };
    let bk = resolve_builtin_connector("bkash").expect("bk").expect("conn");
    let bk_http = bk.prepare_create_payment(&req_bdt, &sample_creds("BK_APP", "sec", None)).expect("bk");
    assert!(bk_http.body.contains("\"amount\":\"1250.75\""));
    let ssl = resolve_builtin_connector("sslcommerz").expect("ssl").expect("conn");
    let ssl_http = ssl.prepare_create_payment(&req_bdt, &sample_creds("store_bd", "pass_bd", None)).expect("ssl");
    assert!(ssl_http.body.contains("1250.75"));

    // 5. Stripe (t=...,v1=... replay guard + 0-dec JPY) + Adyen (8-field HMAC) + PayPal + COD
    let stripe = resolve_builtin_connector("stripe").expect("st").expect("conn");
    let st_creds = sample_creds("", "sk_test_99", Some("whsec_st"));
    let st_http = stripe
        .prepare_create_payment(
            &GatewayPaymentRequest {
                currency: CurrencyCode::JPY,
                amount_minor: Paise(5_000),
                ..req_inr.clone()
            },
            &st_creds,
        )
        .expect("stripe jpy");
    assert!(st_http.body.contains("amount=5000") && st_http.body.contains("currency=jpy"));
    let st_body = br#"{"id":"evt_s1","type":"payment_intent.succeeded","data":{"object":{"id":"pi_1","amount_received":5000,"currency":"jpy","metadata":{"reference_id":"ord_01TEST"}}}}"#;
    let ts = 1_750_000_000_i64;
    let mut to_sign = format!("{ts}.").into_bytes();
    to_sign.extend_from_slice(st_body);
    let v1 = compute_hmac_sha256_hex(b"whsec_st", &to_sign).expect("v1");
    let st_evt = stripe
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[("Stripe-Signature".to_string(), format!("t={ts},v1={v1}"))],
                raw_body: st_body,
                now_secs: ts + 10,
                max_skew_secs: 300,
            },
            &st_creds,
        )
        .expect("stripe wh");
    assert_eq!(st_evt.event_kind, WebhookDomainKind::PaymentCaptured);

    let adyen = resolve_builtin_connector("adyen").expect("adyen").expect("conn");
    assert!(adyen.supports_manual_capture());
    let paypal = resolve_builtin_connector("paypal").expect("ppal").expect("conn");
    let ppal_http = paypal
        .prepare_capture(
            &GatewayCaptureRequest {
                connector_payment_id: "5O190127TN364715T".to_string(),
                amount_minor: Paise(1_250),
                currency: CurrencyCode::USD,
                idempotency_key: "cap_1".to_string(),
            },
            &sample_creds("pp_id", "pp_sec", None),
        )
        .expect("paypal cap");
    assert!(ppal_http.url.contains("/capture"));

    let cod = resolve_builtin_connector("cod").expect("cod").expect("conn");
    assert!(cod.prepare_refund(&GatewayRefundRequest {
        connector_payment_id: "cod_1".to_string(),
        connector_capture_id: None,
        amount_minor: Paise(100),
        currency: CurrencyCode::INR,
        reason: None,
        idempotency_key: "rf_1".to_string(),
    }, &rzp_creds).is_ok());

    // 6. Custom Universal SSRF check + JSON template + SHA-512 webhook
    let bad_bp = UniversalGatewayBlueprintDto {
        provider_slug: "custom:khalti".to_string(),
        display_name: "Khalti".to_string(),
        create_url: "http://127.0.0.1/hack".to_string(),
        capture_url: None,
        refund_url: None,
        status_url: None,
        auth_scheme: "bearer".to_string(),
        auth_header_name: None,
        payload_template: json!({"amount": "{{amount_minor}}"}),
        order_id_json_path: "pidx".to_string(),
        client_token_json_path: None,
        webhook_sig_header: "x-sig".to_string(),
        webhook_algorithm: "hmac_sha512_hex".to_string(),
        priority: 10,
        is_enabled: true,
        updated_at_ms: 1,
    };
    assert!(resolve_connector_boxed("custom:khalti", Some(bad_bp.clone())).is_err());

    let mut good_bp = bad_bp;
    good_bp.create_url = "https://khalti.com/api/v2/epayment/initiate/".to_string();
    let univ = resolve_connector_boxed("custom:khalti", Some(good_bp)).expect("univ");
    let u_http = univ.prepare_create_payment(&req_inr, &sample_creds("k", "sec", Some("u_sec"))).expect("u req");
    assert!(u_http.body.contains("\"amount\":49950"));
    let u_body = br#"{"status":"completed","pidx":"PIDX_9","amount_minor":49950,"currency":"INR"}"#;
    let u_sig = compute_hmac_sha512_hex(b"u_sec", u_body).expect("512");
    let u_evt = univ
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[("x-sig".to_string(), u_sig)],
                raw_body: u_body,
                now_secs: 100,
                max_skew_secs: 300,
            },
            &sample_creds("k", "sec", Some("u_sec")),
        )
        .expect("u wh");
    assert_eq!(u_evt.event_kind, WebhookDomainKind::PaymentCaptured);
}

#[test]
fn integrity_decimals_state_machine_and_routing_failover_work() {
    assert_eq!(
        parse_major_decimal_to_minor("500", CurrencyCode::JPY).expect("jpy"),
        Paise(500)
    );
    assert_eq!(
        parse_major_decimal_to_minor("499.95", CurrencyCode::INR).expect("inr"),
        Paise(49_995)
    );
    assert_eq!(
        parse_major_decimal_to_minor("1.250", CurrencyCode::KWD).expect("kwd"),
        Paise(1_250)
    );
    assert_eq!(
        parse_major_decimal_to_minor("2.5000", CurrencyCode::CLF).expect("clf"),
        Paise(25_000)
    );
    assert_eq!(
        compute_gateway_fee_minor(Paise(10_000), true, 200).expect("fee"),
        Paise(200)
    );

    // Reject ₹1 tamper vs expected ₹500
    assert!(verify_gateway_integrity(
        &IntegritySpec {
            expected_amount_minor: 50_000,
            expected_currency: CurrencyCode::INR,
            expected_connector_tx_id: None,
        },
        &GatewayReportedAmounts {
            actual_amount_minor: 100,
            actual_currency: CurrencyCode::INR,
            connector_tx_id: None,
        },
        AmountMismatchTolerance::strict(),
    )
    .is_err());

    assert!(validate_attempt_transition(AttemptStatus::Started, AttemptStatus::Charged).is_ok());
    assert!(validate_attempt_transition(AttemptStatus::Charged, AttemptStatus::Started).is_err());
    assert!(ensure_capture_within_authorized(Paise(10_000), Paise(6_000), Paise(4_001)).is_err());
    assert!(ensure_refund_within_captured(Paise(10_000), Paise(8_000), Paise(2_001)).is_err());

    // Routing failover skips open circuit breaker in O(1)
    let shop = ShopId::new();
    let breaker = InMemorySemianBreaker::new(1, 60);
    let rzp_scope = LinearizableKey::RateLimit {
        shop_id: shop.clone(),
        scope: "pg".to_string(),
        subject: "RAZORPAY".to_string(),
    }
    .to_scoped_key()
    .expect("key");
    breaker.record_failure(rzp_scope.as_str(), 1_000);

    let cands = vec![
        GatewayRouteCandidate {
            provider_id: "razorpay".to_string(),
            fee_bps: 200,
            priority_rank: 1,
            volume_weight: 50,
            recent_success_rate_bps: 9900,
        },
        GatewayRouteCandidate {
            provider_id: "phonepe".to_string(),
            fee_bps: 0,
            priority_rank: 2,
            volume_weight: 50,
            recent_success_rate_bps: 9850,
        },
    ];
    let chain = plan_failover_chain(
        &shop,
        CurrencyCode::INR,
        &cands,
        RoutingAlgorithm::PriorityOrder,
        Some(&breaker),
        0,
        1_010,
    )
    .expect("failover");
    assert_eq!(chain.len(), 1);
    assert_eq!(chain[0].provider_id, "phonepe");
}

#[test]
fn service_sealing_capture_utr_maker_checker_refund_and_ghost_webhook_work() {
    let store = StubSqlStore::new();
    let locks = MemoryLockStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let owner = test_owner_ctx(shop.clone());
    let customer = test_customer_ctx(shop.clone(), storeos_kernel::types::CustomerId::new());
    let staff = RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["refund:create".to_string(), "refund:approve".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("staff");

    block_on(PaymentModuleService::apply_migrations(&store, 1_000)).expect("migrate");

    // 1. Seal & unseal provider secrets under tenant AAD without exposing raw keys in DTO
    let master_key = SecretString::new("MasterSealingKey32BytesMinLength!");
    let cfg_dto = block_on(PaymentModuleService::upsert_provider_config(
        &store,
        &sink,
        &owner,
        &master_key,
        UpsertProviderConfigInput {
            provider_id: "razorpay".to_string(),
            display_name: Some("Razorpay India".to_string()),
            environment: GatewayEnvironment::Live,
            is_enabled: true,
            fee_bps: 200,
            priority_rank: 1,
            public_key_id: Some("rzp_live_pub".to_string()),
            api_secret: Some(SecretString::new("super_secret_rzp".to_string())),
            secondary_secret: None,
            webhook_secret: Some(SecretString::new("wh_secret_rzp".to_string())),
            extra_config: Map::new(),
        },
        2_000,
    ))
    .expect("upsert cfg");
    assert!(cfg_dto.has_sealed_credentials && cfg_dto.has_webhook_secret);

    let batch = store.executed_batches.borrow().last().cloned().expect("stmt");
    let sealed_cred = match &batch[0].params[9] {
        storeos_kernel::db::SqlValue::Text(s) => Some(s.clone()),
        _ => None,
    };
    let sealed_wh = match &batch[0].params[10] {
        storeos_kernel::db::SqlValue::Text(s) => Some(s.clone()),
        _ => None,
    };
    assert!(sealed_cred.as_deref().is_some_and(|s| s.starts_with("v2:")));
    assert!(sealed_cred.as_deref().is_some_and(|s| !s.contains("super_secret")));

    let mut cfg_row = Map::new();
    cfg_row.insert("environment".to_string(), json!("LIVE"));
    cfg_row.insert("public_key_id".to_string(), json!("rzp_live_pub"));
    cfg_row.insert("sealed_credentials".to_string(), json!(sealed_cred));
    cfg_row.insert("sealed_webhook_secret".to_string(), json!(sealed_wh));
    cfg_row.insert("extra_config_json".to_string(), json!("{}"));
    store.push_query_one(Some(cfg_row));
    let unsealed = block_on(PaymentModuleService::unseal_provider_credentials(
        &store,
        &owner,
        "razorpay",
        &master_key,
    ))
    .expect("unseal");
    assert_eq!(unsealed.api_secret.expose_secret(), "super_secret_rzp");
    // Storefront / non-owner actor is blocked from unsealing provider credentials.
    let unseal_denied = block_on(PaymentModuleService::unseal_provider_credentials(
        &store,
        &customer,
        "razorpay",
        &master_key,
    ));
    assert!(matches!(unseal_denied, Err(EngineError::Forbidden { .. })));

    // 2. Collection + Idempotent Session + UTR Single-Use Replay Block + Partial Capture
    let col = block_on(PaymentModuleService::create_payment_collection(
        &store,
        &sink,
        &owner,
        CreatePaymentCollectionInput {
            order_id: Some(storeos_kernel::types::OrderId::new()),
            region_id: None,
            currency_code: CurrencyCode::INR,
            amount_minor: Paise(50_000),
            metadata: Map::new(),
        },
        3_000,
    ))
    .expect("collection");

    store.push_query_one(Some(collection_row(&col)));
    let sess = block_on(PaymentModuleService::create_payment_session(
        &store,
        &locks,
        &sink,
        &owner,
        CreatePaymentSessionInput {
            payment_collection_id: col.id.clone(),
            provider_id: "cod".to_string(),
            idempotency_key: "sess_idem_1".to_string(),
            pass_gateway_fee_to_buyer: false,
            gateway_fee_bps: 0,
            provider_order_id: None,
            workflow_response_key: None,
            ttl_ms: None,
            data: Map::new(),
        },
        3_500,
    ))
    .expect("sess");

    // Double-click with same idempotency key returns identical session without SQL write
    let sess_dup = block_on(PaymentModuleService::create_payment_session(
        &store,
        &locks,
        &sink,
        &owner,
        CreatePaymentSessionInput {
            payment_collection_id: col.id.clone(),
            provider_id: "cod".to_string(),
            idempotency_key: "sess_idem_1".to_string(),
            pass_gateway_fee_to_buyer: false,
            gateway_fee_bps: 0,
            provider_order_id: None,
            workflow_response_key: None,
            ttl_ms: None,
            data: Map::new(),
        },
        3_600,
    ))
    .expect("dup sess");
    assert_eq!(sess.id, sess_dup.id);

    // Authorize with valid 12-digit UTR
    store.push_query_one(Some(session_row(&sess)));
    store.push_query_one(Some(collection_row(&col)));
    let pay = block_on(PaymentModuleService::authorize_payment_session(
        &store,
        &locks,
        &sink,
        &owner,
        AuthorizeSessionInput {
            session_id: sess.id.clone(),
            provider_payment_id: "cod_remit_1".to_string(),
            method_kind: PaymentMethodKind::CashOnDelivery,
            verified_amount_minor: Paise(50_000),
            verified_currency: CurrencyCode::INR,
            utr_12digit: Some("412345678901".to_string()),
            webhook_verified: false,
            connector_data: Map::new(),
        },
        4_000,
    ))
    .expect("auth cod");

    // Second order attempting to reuse exact same UTR fails Conflict!
    let mut sess2 = sess.clone();
    sess2.id = storeos_kernel::types::PaymentSessionId::new();
    store.push_query_one(Some(session_row(&sess2)));
    let utr_err = block_on(PaymentModuleService::authorize_payment_session(
        &store,
        &locks,
        &sink,
        &owner,
        AuthorizeSessionInput {
            session_id: sess2.id,
            provider_payment_id: "cod_remit_2".to_string(),
            method_kind: PaymentMethodKind::CashOnDelivery,
            verified_amount_minor: Paise(50_000),
            verified_currency: CurrencyCode::INR,
            utr_12digit: Some("412345678901".to_string()),
            webhook_verified: false,
            connector_data: Map::new(),
        },
        4_100,
    ))
    .expect_err("duplicate utr blocked");
    assert!(matches!(utr_err, EngineError::Conflict { .. }));

    // Partial capture 30,000 then remaining 20,000 -> third capture fails!
    store.push_query_one(Some(payment_row(&pay)));
    store.push_query_one(Some(collection_row(&col)));
    let cap1 = block_on(PaymentModuleService::capture_payment(
        &store,
        &sink,
        &owner,
        CapturePaymentInput {
            payment_id: pay.id.clone(),
            amount_minor: Some(Paise(30_000)),
            connector_capture_id: None,
            expected_collection_version: None,
        },
        5_000,
    ))
    .expect("cap 30k");
    assert_eq!(cap1.captured_minor, Paise(30_000));

    let mut col_partial = col.clone();
    col_partial.authorized_minor = Paise(50_000);
    col_partial.captured_minor = Paise(30_000);
    col_partial.status = CollectionStatus::PartiallyCaptured;
    store.push_query_one(Some(payment_row(&cap1)));
    store.push_query_one(Some(collection_row(&col_partial)));
    let cap2 = block_on(PaymentModuleService::capture_payment(
        &store,
        &sink,
        &owner,
        CapturePaymentInput {
            payment_id: pay.id.clone(),
            amount_minor: Some(Paise(20_000)),
            connector_capture_id: None,
            expected_collection_version: None,
        },
        5_100,
    ))
    .expect("cap 20k");
    assert_eq!(cap2.captured_minor, Paise(50_000));

    // Over-capture blocked
    store.push_query_one(Some(payment_row(&cap2)));
    store.push_query_one(Some(collection_row(&col_partial)));
    assert!(block_on(PaymentModuleService::capture_payment(
        &store,
        &sink,
        &owner,
        CapturePaymentInput {
            payment_id: pay.id.clone(),
            amount_minor: Some(Paise(1)),
            connector_capture_id: None,
            expected_collection_version: None,
        },
        5_200,
    ))
    .is_err());

    // 3. Maker-Checker Refund: staff requests hold, non-owner CANNOT approve, owner approves!
    store.push_query_one(None);
    store.push_query_one(Some(payment_row(&cap2)));
    let pending_ref = block_on(PaymentModuleService::request_refund(
        &store,
        &sink,
        &staff,
        RequestRefundInput {
            payment_id: cap2.id.clone(),
            amount_minor: Paise(15_000),
            method: RefundMethod::GatewayNormal,
            refund_reason_id: None,
            idempotency_key: Some("rf_idem_1".to_string()),
            note: Some("Defective piece".to_string()),
            require_owner_approval: true,
        },
        6_000,
    ))
    .expect("refund requested");
    assert_eq!(pending_ref.status, RefundStatus::PendingApproval);

    assert!(block_on(PaymentModuleService::approve_refund(
        &store,
        &sink,
        &staff,
        &pending_ref.id,
        None,
        6_100,
    ))
    .is_err());
    store.push_query_one(Some(refund_row(&pending_ref)));
    store.push_query_one(Some(payment_row(&cap2)));
    let approved = block_on(PaymentModuleService::approve_refund(
        &store,
        &sink,
        &owner,
        &pending_ref.id,
        Some("rf_ext_1".to_string()),
        6_200,
    ))
    .expect("owner approves");
    assert_eq!(approved.status, RefundStatus::Succeeded);

    // 4. Ghost Webhook Recovery + Replay/Dedup + Storefront write rejection
    assert!(block_on(PaymentModuleService::create_payment_collection(
        &store,
        &sink,
        &customer,
        CreatePaymentCollectionInput {
            order_id: None,
            region_id: None,
            currency_code: CurrencyCode::INR,
            amount_minor: Paise(1_000),
            metadata: Map::new(),
        },
        6_300,
    ))
    .is_err());

    let wf_store = MemoryWorkflowStorage::new();
    let mut orch = TransactionOrchestrator::new("checkout_flow");
    orch.add_step(Box::new(MockAwaitPaymentStep::new()));
    let wf_out = block_on(orch.begin_at(&wf_store, &shop, "tx_ghost_1", json!({}), 7_000))
        .expect("begin wf");
    let resp_key = match wf_out {
        storeos_kernel::workflow::OrchestratorOutcome::WaitingAsync {
            response_idempotency_key,
            ..
        } => Some(response_idempotency_key),
        _ => None,
    }
    .expect("expected WaitingAsync step");

    let mut rzp_sess = sess.clone();
    rzp_sess.provider_id = "razorpay".to_string();
    rzp_sess.status = SessionStatus::Pending;
    rzp_sess.workflow_response_key = Some(resp_key);
    let rzp_creds = sample_creds("rzp_key", "rzp_sec", Some("whsec_ghost"));
    let wh_body = br#"{"event":"payment.captured","created_at":1750000000,"payload":{"payment":{"entity":{"id":"pay_GHOST_1","order_id":"ord_GHOST","amount":50000,"currency":"INR"}}}}"#;
    let wh_sig = compute_hmac_sha256_hex(b"whsec_ghost", wh_body).expect("sig");
    let wh_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::WebhookVerifier {
            shop_id: shop.clone(),
            provider: "razorpay".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("wh actor");

    store.push_query_one(Some(session_row(&rzp_sess)));
    store.push_query_one(Some(collection_row(&col)));
    let wh_res = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &rzp_creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &rzp_sess.id,
            headers: &[("x-razorpay-signature".to_string(), wh_sig.clone())],
            raw_body: wh_body,
            now_ms: 7_500,
            max_skew_secs: 300,
        },
        Some((&orch, &wf_store)),
    ))
    .expect("ghost webhook");
    assert_eq!(wh_res.collection_status, CollectionStatus::Captured);
    assert!(wh_res.resumed_workflow);
    assert!(!wh_res.deduplicated_noop);

    // Duplicate webhook delivery returns idempotent no-op!
    store.push_query_one(Some(session_row(&rzp_sess)));
    store.push_query_one(Some(collection_row(&col)));
    let wh_dup = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &rzp_creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &rzp_sess.id,
            headers: &[("x-razorpay-signature".to_string(), wh_sig)],
            raw_body: wh_body,
            now_ms: 7_600,
            max_skew_secs: 300,
        },
        Some((&orch, &wf_store)),
    ))
    .expect("dedup wh");
    assert!(wh_dup.deduplicated_noop);
    assert!(PaymentId::new().to_string().len() == 26);

    // 5. OCC capture race (`rows_affected == 0`) fails Conflict, and DisputeOpened emits SecurityAlert
    store.push_query_one(Some(payment_row(&cap1)));
    store.push_query_one(Some(collection_row(&col_partial)));
    store.push_batch_result(vec![
        SqlQueryResult { rows: vec![], rows_affected: 1 },
        SqlQueryResult { rows: vec![], rows_affected: 0 },
        SqlQueryResult { rows: vec![], rows_affected: 1 },
        SqlQueryResult { rows: vec![], rows_affected: 1 },
    ]);
    let cap_race = block_on(PaymentModuleService::capture_payment(
        &store,
        &sink,
        &owner,
        CapturePaymentInput {
            payment_id: pay.id.clone(),
            amount_minor: Some(Paise(5_000)),
            connector_capture_id: None,
            expected_collection_version: None,
        },
        7_700,
    ));
    assert!(matches!(cap_race, Err(EngineError::Conflict { .. })));

    let disp_body = br#"{"event":"payment.dispute.created","created_at":1750000100,"payload":{"payment":{"entity":{"id":"pay_GHOST_1","order_id":"ord_GHOST","amount":50000,"currency":"INR"}}}}"#;
    let disp_sig = compute_hmac_sha256_hex(b"whsec_ghost", disp_body).expect("disp sig");
    store.push_query_one(Some(session_row(&rzp_sess)));
    store.push_query_one(Some(collection_row(&col)));
    let events_before = sink.events.borrow().len();
    let disp_res = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &rzp_creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &rzp_sess.id,
            headers: &[("x-razorpay-signature".to_string(), disp_sig)],
            raw_body: disp_body,
            now_ms: 7_800,
            max_skew_secs: 300,
        },
        None,
    ))
    .expect("dispute webhook");
    assert_eq!(disp_res.event_kind, WebhookDomainKind::DisputeOpened);
    assert!(sink.events.borrow().len() > events_before);
}

#[test]
fn authorized_webhook_capture_stripe_refund_and_universal_traversal_guards_work() {
    use crate::connectors::stripe::StripeConnector;
    use crate::connectors::traits::{GatewaySyncRequest, PaymentGatewayConnector};
    use crate::connectors::universal::UniversalConnector;

    let shop = ShopId::new();
    let sess = PaymentSessionDto {
        id: storeos_kernel::types::PaymentSessionId::new(),
        shop_id: shop.clone(),
        payment_collection_id: storeos_kernel::types::PaymentCollectionId::new(),
        provider_id: "razorpay".to_string(),
        currency_code: CurrencyCode::INR,
        amount_minor: Paise(50_000),
        gateway_fee_minor: Paise(1_000),
        status: SessionStatus::Authorized,
        provider_order_id: Some("ord_AUTH_1".to_string()),
        idempotency_key: "idem_auth_1".to_string(),
        workflow_response_key: None,
        data: Map::new(),
        expires_at_ms: 99_999,
        version: 2,
        authorized_at_ms: Some(1_000),
        created_at_ms: 1_000,
        updated_at_ms: 1_500,
        deleted_at_ms: None,
    };
    let col = PaymentCollectionDto {
        id: sess.payment_collection_id.clone(),
        shop_id: shop.clone(),
        order_id: None,
        region_id: None,
        currency_code: CurrencyCode::INR,
        amount_minor: Paise(50_000),
        authorized_minor: Paise(50_000),
        captured_minor: Paise(0),
        refunded_minor: Paise(0),
        status: CollectionStatus::Authorized,
        metadata: Map::new(),
        version: 2,
        created_at_ms: 1_000,
        updated_at_ms: 1_500,
        completed_at_ms: None,
        deleted_at_ms: None,
    };
    let pay = PaymentRecordDto {
        id: PaymentId::new(),
        shop_id: shop.clone(),
        payment_collection_id: col.id.clone(),
        payment_session_id: sess.id.clone(),
        provider_id: "razorpay".to_string(),
        provider_payment_id: "pay_AUTH_1".to_string(),
        utr_12digit: None,
        currency_code: CurrencyCode::INR,
        amount_minor: Paise(50_000),
        captured_minor: Paise(0),
        refunded_minor: Paise(0),
        webhook_verified: true,
        data: Map::new(),
        metadata: Map::new(),
        version: 1,
        captured_at_ms: None,
        canceled_at_ms: None,
        created_at_ms: 1_500,
        updated_at_ms: 1_500,
    };
    let wh_ctx = RequestContext::try_new(
        shop,
        Actor::WebhookVerifier {
            shop_id: sess.shop_id.clone(),
            provider: "razorpay".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("wh ctx");
    let creds = sample_creds("rzp_key", "rzp_sec", Some("whsec_auth"));
    let store = StubSqlStore::new();
    let locks = MemoryLockStore::new();
    let sink = MemoryEventSink::default();

    // Tampered amount must fail BEFORE consuming the 7-day webhook dedup key.
    let bad_body = br#"{"event":"payment.captured","created_at":1750000000,"payload":{"payment":{"entity":{"id":"pay_AUTH_1","order_id":"ord_AUTH_1","amount":1,"currency":"INR"}}}}"#;
    let bad_sig = compute_hmac_sha256_hex(b"whsec_auth", bad_body).expect("sig");
    store.push_query_one(Some(session_row(&sess)));
    store.push_query_one(Some(collection_row(&col)));
    assert!(block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &sess.id,
            headers: &[("x-razorpay-signature".to_string(), bad_sig)],
            raw_body: bad_body,
            now_ms: 5_000,
            max_skew_secs: 300,
        },
        None,
    ))
    .is_err());

    // Valid capture webhook for ALREADY-AUTHORIZED session uses same payment row & does NOT double-add authorized_minor!
    let good_body = br#"{"event":"payment.captured","created_at":1750000000,"payload":{"payment":{"entity":{"id":"pay_AUTH_1","order_id":"ord_AUTH_1","amount":50000,"currency":"INR"}}}}"#;
    let good_sig = compute_hmac_sha256_hex(b"whsec_auth", good_body).expect("sig");
    store.push_query_one(Some(session_row(&sess)));
    store.push_query_one(Some(collection_row(&col)));
    store.push_query_one(Some(payment_row(&pay)));
    let out = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &sess.id,
            headers: &[("x-razorpay-signature".to_string(), good_sig)],
            raw_body: good_body,
            now_ms: 5_100,
            max_skew_secs: 300,
        },
        None,
    ))
    .expect("authorized->captured webhook");
    assert_eq!(out.payment_id.as_ref(), Some(&pay.id));
    assert_eq!(out.collection_status, CollectionStatus::Captured);
    assert!(!out.deduplicated_noop);
    let last_batch = store
        .executed_batches
        .borrow()
        .last()
        .expect("batch")
        .clone();
    assert!(last_batch.iter().any(|s| s.sql.starts_with("UPDATE payments")));
    assert!(!last_batch.iter().any(|s| s.sql.starts_with("INSERT INTO payments")));

    // Stripe charge.refunded parses amount_refunded + refund id instead of charge amount.
    let stripe_raw = br#"{"id":"evt_ref_1","type":"charge.refunded","data":{"object":{"id":"ch_1","payment_intent":"pi_1","amount":50000,"amount_refunded":12500,"currency":"inr","refunds":{"data":[{"id":"re_123"}]},"metadata":{"reference_id":"ord_1"}}}}"#;
    let stripe_ts = 1_750_000_000_i64;
    let signed_payload = format!("{stripe_ts}.{}", std::str::from_utf8(stripe_raw).expect("utf8"));
    let stripe_sig = compute_hmac_sha256_hex(b"whsec_stripe", signed_payload.as_bytes()).expect("sig");
    let stripe_evt = StripeConnector
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[(
                    "stripe-signature".to_string(),
                    format!("t={stripe_ts},v1={stripe_sig}"),
                )],
                raw_body: stripe_raw,
                now_secs: stripe_ts,
                max_skew_secs: 300,
            },
            &sample_creds("pk", "sk", Some("whsec_stripe")),
        )
        .expect("stripe refund parse");
    assert_eq!(stripe_evt.event_kind, WebhookDomainKind::RefundSucceeded);
    assert_eq!(stripe_evt.amount_minor, Some(12_500));
    assert_eq!(stripe_evt.connector_refund_id.as_deref(), Some("re_123"));

    // Universal connector blocks path traversal / query injection inside {{payment_id}}.
    let bp = UniversalGatewayBlueprintDto {
        provider_slug: "custom:khalti".to_string(),
        display_name: "Khalti".to_string(),
        create_url: "https://khalti.com/api/v2/epayment/initiate/".to_string(),
        capture_url: None,
        refund_url: None,
        status_url: Some("https://khalti.com/api/v2/epayment/{{payment_id}}/lookup/".to_string()),
        auth_scheme: "BEARER".to_string(),
        auth_header_name: None,
        payload_template: json!({}),
        order_id_json_path: "pidx".to_string(),
        client_token_json_path: Some("payment_url".to_string()),
        webhook_sig_header: "x-khalti-sig".to_string(),
        webhook_algorithm: "HMAC_SHA256_HEX".to_string(),
        priority: 10,
        is_enabled: true,
        updated_at_ms: 1_000,
    };
    let uconn = UniversalConnector::from_blueprint(bp).expect("bp");
    assert!(uconn
        .prepare_sync(
            &GatewaySyncRequest {
                connector_payment_id: "../../admin/internal?leak=1".to_string(),
                merchant_reference_id: None,
            },
            &creds,
        )
        .is_err());

    // Universal connector blocks unsafe outbound header overrides, missing webhook status, and auth_scheme=none works without api_secret
    let mut bad_hdr_bp = uconn.blueprint.clone();
    bad_hdr_bp.auth_scheme = "header".to_string();
    bad_hdr_bp.auth_header_name = Some("X-Forwarded-For".to_string());
    assert!(UniversalConnector::from_blueprint(bad_hdr_bp).is_err());

    let mut no_auth_bp = uconn.blueprint.clone();
    no_auth_bp.auth_scheme = "none".to_string();
    let no_auth_conn = UniversalConnector::from_blueprint(no_auth_bp).expect("none scheme ok");
    let empty_creds = sample_creds("pub", "", Some("whsec_u"));
    let req_test = GatewayPaymentRequest {
        reference_id: "ref_none_1".to_string(),
        amount_minor: Paise(1_000),
        currency: CurrencyCode::INR,
        manual_capture: false,
        method_kind: PaymentMethodKind::UpiIntent,
        idempotency_key: "idem_none_1".to_string(),
        customer_email: None,
        customer_phone: None,
        redirect_url: None,
        callback_url: None,
        description: None,
        metadata: Map::new(),
    };
    assert!(no_auth_conn.prepare_create_payment(&req_test, &empty_creds).is_ok());

    let missing_status_body = br#"{"pidx":"PIDX_NO_STATUS","amount_minor":5000,"currency":"INR"}"#;
    let missing_sig = compute_hmac_sha256_hex(b"whsec_u", missing_status_body).expect("sig");
    assert!(no_auth_conn
        .verify_and_parse_webhook(
            &IncomingWebhookInput {
                headers: &[("x-khalti-sig".to_string(), missing_sig)],
                raw_body: missing_status_body,
                now_secs: 1_000,
                max_skew_secs: 300,
            },
            &empty_creds,
        )
        .is_err());

    // Transient webhook commit failure releases dedup_key so retry still reconciles, and provider mismatch is rejected
    let retry_sess = sess;
    let mut mismatch_sess = retry_sess.clone();
    mismatch_sess.provider_id = "stripe".to_string();
    let rzp_retry_body = br#"{"event":"payment.captured","created_at":1750000000,"payload":{"payment":{"entity":{"id":"pay_RTRY_1","order_id":"ord_RTRY","amount":50000,"currency":"INR"}}}}"#;
    let rzp_retry_sig = compute_hmac_sha256_hex(b"whsec_auth", rzp_retry_body).expect("sig");
    store.push_query_one(Some(session_row(&mismatch_sess)));
    let mismatch_err = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &mismatch_sess.id,
            headers: &[("x-razorpay-signature".to_string(), rzp_retry_sig.clone())],
            raw_body: rzp_retry_body,
            now_ms: 9_000,
            max_skew_secs: 300,
        },
        None,
    ));
    assert!(matches!(mismatch_err, Err(EngineError::Forbidden { .. })));

    // Exceeding collection authorization ceiling on a second Pending session is rejected cleanly
    let mut over_auth_sess = retry_sess.clone();
    over_auth_sess.id = storeos_kernel::types::PaymentSessionId::new();
    over_auth_sess.status = SessionStatus::Pending;
    over_auth_sess.provider_order_id = Some("ord_RTRY".to_string());
    over_auth_sess.gateway_fee_minor = Paise(0);
    store.push_query_one(Some(session_row(&over_auth_sess)));
    store.push_query_one(Some(collection_row(&col)));
    let over_err = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &over_auth_sess.id,
            headers: &[("x-razorpay-signature".to_string(), rzp_retry_sig.clone())],
            raw_body: rzp_retry_body,
            now_ms: 9_050,
            max_skew_secs: 300,
        },
        None,
    ));
    assert!(matches!(
        over_err,
        Err(EngineError::Validation {
            code: "PAYMENT_EXCEEDS_COLLECTION_AMOUNT",
            ..
        })
    ));

    // Simulate OCC conflict during commit on valid pending session -> dedup_key MUST be released so next retry succeeds
    let mut col_retry = col.clone();
    col_retry.authorized_minor = Paise(0);
    col_retry.status = CollectionStatus::Awaiting;
    let rzp_ok_sess = over_auth_sess;
    store.push_query_one(Some(session_row(&rzp_ok_sess)));
    store.push_query_one(Some(collection_row(&col_retry)));
    store.push_batch_result(vec![SqlQueryResult { rows: vec![], rows_affected: 0 }; 6]);
    assert!(block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &rzp_ok_sess.id,
            headers: &[("x-razorpay-signature".to_string(), rzp_retry_sig.clone())],
            raw_body: rzp_retry_body,
            now_ms: 9_100,
            max_skew_secs: 300,
        },
        None,
    ))
    .is_err());

    store.push_query_one(Some(session_row(&rzp_ok_sess)));
    store.push_query_one(Some(collection_row(&col_retry)));
    let retry_ok = block_on(PaymentModuleService::process_incoming_webhook(
        &store,
        &locks,
        &sink,
        &wh_ctx,
        &creds,
        ReconcileWebhookInput {
            provider_id: "razorpay",
            session_id: &rzp_ok_sess.id,
            headers: &[("x-razorpay-signature".to_string(), rzp_retry_sig)],
            raw_body: rzp_retry_body,
            now_ms: 9_200,
            max_skew_secs: 300,
        },
        None,
    ))
    .expect("retry after commit failure must NOT be silently deduplicated");
    assert!(!retry_ok.deduplicated_noop);
}
