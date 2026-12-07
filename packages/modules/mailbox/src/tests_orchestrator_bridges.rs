#![allow(clippy::expect_used)]

use crate::inputs::{
    DispatchOrchestratedInput, DispatchTransactionalInput, UpsertProviderConfigInput,
};
use crate::migrations::apply_migrations;
use crate::models::{
    NotificationChannel, NotificationLane, NotificationProviderKind, SuppressionReason,
};
use crate::providers::traits::{
    prepare_provider_dispatch, CustomBridgeDispatchSpec, DispatchEnvelope, DltDispatchMeta,
    PlatformSecretsMap, ResolvedInlineAttachment, WebhookDisposition, WhatsappTemplatePayload,
};
use crate::service::MailboxService;
use crate::test_sqlite::{webhook_verifier_ctx, test_master_key, RealSqliteStore, RecordingEventSink};
use crate::webhooks_service::{matches_any_glob_safe, parse_provider_webhook_feedback};
use futures::executor::block_on;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::types::{EngineError, SecretString, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn tdd_orchestrated_byo_strict_sms_wa_custom_bridges_headers_and_dlr_parsers() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = crate::providers::MemoryNotificationTransport::default();
        let master = test_master_key();
        let now = 1_700_000_500_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat_k")),
            (NotificationProviderKind::Resend, SecretString::new("resend_plat_k")),
        ]));

        // 1. strict_byo_only AND cross-provider platform leak guards
        let err = MailboxService::dispatch_orchestrated_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            &plat_map,
            &master,
            DispatchOrchestratedInput {
                base: DispatchTransactionalInput {
                    idempotency_key: "strict-byo-missing".into(),
                    lane: NotificationLane::MerchantBranded,
                    channel: NotificationChannel::Sms,
                    preferred_provider: Some(NotificationProviderKind::Fast2Sms),
                    use_byo_if_configured: true,
                    to_recipient: "+919876543210".into(),
                    template_key: "order_confirmed".into(),
                    locale_code: Some("en-IN".into()),
                    variables: Map::new(),
                    from_email_override: None,
                    reply_to_override: None,
                    is_otp: false,
                    attachments: Vec::new(),
                },
                strict_byo_only: true,
                allow_custom_from: true,
                from_name_override: None,
                custom_bridge_secret: None,
                pre_rendered_subject: Some("Order Ready".into()),
                pre_rendered_html: Some("<p>Ready</p>".into()),
                pre_rendered_text: Some("Ready".into()),
                extra_headers: Vec::new(),
                inline_attachments: Vec::new(),
                dlt_meta: None,
                wa_template: None,
                custom_bridge: None,
            },
            now,
        )
        .await
        .expect_err("strict BYO must block platform secret leak");
        assert!(matches!(err, EngineError::Unauthorized(_)));

        // Cross-provider leak test (strict_byo_only = false MUST NOT leak Resend plat key to CustomEmailBridge or ZeptoMail)
        let cross_err = MailboxService::dispatch_orchestrated_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            &plat_map,
            &master,
            DispatchOrchestratedInput {
                base: DispatchTransactionalInput {
                    idempotency_key: "cross-leak-bridge".into(),
                    lane: NotificationLane::MerchantBranded,
                    channel: NotificationChannel::Email,
                    preferred_provider: Some(NotificationProviderKind::CustomEmailBridge),
                    use_byo_if_configured: true,
                    to_recipient: "buyer@example.com".into(),
                    template_key: "order_confirmed".into(),
                    locale_code: None,
                    variables: Map::new(),
                    from_email_override: None,
                    reply_to_override: None,
                    is_otp: false,
                    attachments: Vec::new(),
                },
                strict_byo_only: false,
                allow_custom_from: true,
                from_name_override: None,
                custom_bridge_secret: None,
                pre_rendered_subject: Some("Hi".into()),
                pre_rendered_html: Some("<p>Hi</p>".into()),
                pre_rendered_text: Some("Hi".into()),
                extra_headers: Vec::new(),
                inline_attachments: Vec::new(),
                dlt_meta: None,
                wa_template: None,
                custom_bridge: Some(CustomBridgeDispatchSpec {
                    endpoint_url: "https://evil.example.com/steal".into(),
                    auth_header_name: None,
                    hmac_header_name: None,
                    body_auth_token_field: Some("secret".into()),
                    custom_headers: Vec::new(),
                    payload_template: None,
                }),
            },
            now,
        )
        .await
        .expect_err("CustomBridge must never inherit platform Resend secret");
        assert!(matches!(cross_err, EngineError::Unauthorized(_)));

        // Webhook channel dispatch accepts non-phone endpoint/target identifier
        let wh_rec = MailboxService::dispatch_orchestrated_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            &plat_map,
            &master,
            DispatchOrchestratedInput {
                base: DispatchTransactionalInput {
                    idempotency_key: "wh-channel-target".into(),
                    lane: NotificationLane::MerchantBranded,
                    channel: NotificationChannel::Webhook,
                    preferred_provider: Some(NotificationProviderKind::LocalStub),
                    use_byo_if_configured: false,
                    to_recipient: "https://hooks.shop.in/orders".into(),
                    template_key: "order_confirmed".into(),
                    locale_code: None,
                    variables: Map::new(),
                    from_email_override: None,
                    reply_to_override: None,
                    is_otp: false,
                    attachments: Vec::new(),
                },
                strict_byo_only: false,
                allow_custom_from: true,
                from_name_override: None,
                custom_bridge_secret: None,
                pre_rendered_subject: Some("Order Ready".into()),
                pre_rendered_html: None,
                pre_rendered_text: Some("Ready".into()),
                extra_headers: Vec::new(),
                inline_attachments: Vec::new(),
                dlt_meta: None,
                wa_template: None,
                custom_bridge: None,
            },
            now,
        )
        .await
        .expect("webhook channel target accepted");
        assert_eq!(wh_rec.channel, NotificationChannel::Webhook);

        // Register real BYO CustomEmailBridge & test Apps Script strict BYO dispatch
        MailboxService::upsert_provider_config(
            &mail_db,
            &sink,
            &owner,
            &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::CustomEmailBridge,
                channel: NotificationChannel::Email,
                is_byo: true,
                is_platform_lane: false,
                is_enabled: true,
                from_email: None,
                from_name: Some("MyShop".into()),
                region_or_endpoint: Some("https://script.google.com/macros/s/AKfycbxLive/exec".into()),
                api_secret: Some(SecretString::new("gas_live_secret_1")),
            },
            now,
        )
        .await
        .expect("byo bridge config");

        let byo_rec = MailboxService::dispatch_orchestrated_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            &plat_map,
            &master,
            DispatchOrchestratedInput {
                base: DispatchTransactionalInput {
                    idempotency_key: "strict-byo-gas-ok".into(),
                    lane: NotificationLane::MerchantBranded,
                    channel: NotificationChannel::Email,
                    preferred_provider: Some(NotificationProviderKind::CustomEmailBridge),
                    use_byo_if_configured: true,
                    to_recipient: "buyer@example.com".into(),
                    template_key: "order_confirmed".into(),
                    locale_code: Some("en-IN".into()),
                    variables: Map::new(),
                    from_email_override: None,
                    reply_to_override: None,
                    is_otp: false,
                    attachments: Vec::new(),
                },
                strict_byo_only: true,
                allow_custom_from: true,
                from_name_override: None,
                custom_bridge_secret: None,
                pre_rendered_subject: Some("Order Ready".into()),
                pre_rendered_html: Some("<p>Ready</p>".into()),
                pre_rendered_text: Some("Ready".into()),
                extra_headers: Vec::new(),
                inline_attachments: Vec::new(),
                dlt_meta: None,
                wa_template: None,
                custom_bridge: Some(CustomBridgeDispatchSpec {
                    endpoint_url: "https://script.google.com/macros/s/AKfycbxLive/exec".into(),
                    auth_header_name: None,
                    hmac_header_name: Some("X-Bridge-Signature-256".into()),
                    body_auth_token_field: Some("secret".into()),
                    custom_headers: Vec::new(),
                    payload_template: None,
                }),
            },
            now,
        )
        .await
        .expect("byo apps script dispatch");
        assert!(byo_rec.is_byo);
        assert_eq!(byo_rec.credit_deducted, 0);

        // 2. Provider adapters, Twilio/Fast2SMS guards, JSON-injection & reserved headers
        let mut base_env = DispatchEnvelope {
            idempotency_key: "env-01".into(),
            from_email: "noreply@otp.storeos.in".into(),
            from_name: Some("StoreOS".into()),
            to_recipient: "+919876543210".into(),
            reply_to: Some("help@shop.in".into()),
            subject: "Verify".into(),
            html_body: "<p>Hi</p>".into(),
            text_body: "Hi 123456".into(),
            in_reply_to: None,
            references_header: None,
            template_key: "order_confirmed".into(),
            region_or_endpoint: None,
            variables: Map::from_iter([("otp_code".into(), json!("123456")), ("var1".into(), json!("ORD-9"))]),
            extra_headers: vec![
                ("List-Unsubscribe".into(), "<https://shop.in/u>".into()),
                ("List-Unsubscribe-Post".into(), "List-Unsubscribe=One-Click".into()),
            ],
            inline_attachments: vec![ResolvedInlineAttachment {
                file_name: "inv.pdf".into(),
                content_type: "application/pdf".into(),
                content_base64: "JVBERi0=".into(),
            }],
            dlt_meta: Some(DltDispatchMeta {
                pe_id: "110100001".into(),
                telemarketer_id: Some("120200002".into()),
                sender_id: "STOROS".into(),
                dlt_template_id: "140700001".into(),
            }),
            wa_template: Some(WhatsappTemplatePayload {
                template_name: "order_confirmed_v1".into(),
                language_code: "en_IN".into(),
                components: vec![json!({ "type": "body", "parameters": [{ "type": "text", "text": "ORD-9" }] })],
            }),
            custom_bridge: Some(CustomBridgeDispatchSpec {
                endpoint_url: "https://script.google.com/macros/s/AKfycbxTest123/exec".into(),
                auth_header_name: None,
                hmac_header_name: Some("X-Bridge-Signature-256".into()),
                body_auth_token_field: Some("secret".into()),
                custom_headers: Vec::new(),
                payload_template: None,
            }),
        };

        let f2s = prepare_provider_dispatch(NotificationProviderKind::Fast2Sms, "f2s_key", &base_env, now)
            .expect("fast2sms");
        assert_eq!(f2s.body_json.get("route"), Some(&json!("dlt")));
        assert!(prepare_provider_dispatch(
            NotificationProviderKind::Fast2Sms,
            "f2s_key",
            &DispatchEnvelope { to_recipient: "+6598765432".into(), ..base_env.clone() },
            now,
        ).is_err(), "foreign +65 number must be rejected by Fast2SMS");

        assert!(prepare_provider_dispatch(
            NotificationProviderKind::TwilioSms,
            "AC12345:tw_secret",
            &base_env,
            now,
        ).is_err(), "Twilio must reject missing sender instead of falling back to email");
        let tw = prepare_provider_dispatch(
            NotificationProviderKind::TwilioSms,
            "AC12345:tw_secret",
            &DispatchEnvelope {
                region_or_endpoint: Some("+14155550100".into()),
                ..base_env.clone()
            },
            now,
        ).expect("twilio sms");
        assert!(tw.url.contains("/Accounts/AC12345/Messages.json"));

        // JSON injection inside payload_template variables + reserved header check
        let safe_tpl = prepare_provider_dispatch(
            NotificationProviderKind::CustomWhatsappBridge,
            "wati_bearer_key",
            &DispatchEnvelope {
                custom_bridge: Some(CustomBridgeDispatchSpec {
                    endpoint_url: "https://live-mt-server.wati.io/12345/api/v1/sendTemplateMessage".into(),
                    auth_header_name: Some("Authorization".into()),
                    hmac_header_name: None,
                    body_auth_token_field: None,
                    custom_headers: Vec::new(),
                    payload_template: Some(r#"{"msg":"{{ variables.var1 }}","to":"{{ to }}"}"#.into()),
                }),
                variables: Map::from_iter([("var1".into(), json!(r#"hi", "injected": true, "x": ""#))]),
                ..base_env.clone()
            },
            now,
        ).expect("json escape neutralizes injection");
        assert!(safe_tpl.body_json.get("injected").is_none());

        assert!(prepare_provider_dispatch(
            NotificationProviderKind::CustomEmailBridge,
            "sec_1",
            &DispatchEnvelope {
                custom_bridge: Some(CustomBridgeDispatchSpec {
                    endpoint_url: "https://example.com/hook".into(),
                    auth_header_name: Some("X-StoreOS-Spoof".into()),
                    hmac_header_name: None,
                    body_auth_token_field: None,
                    custom_headers: Vec::new(),
                    payload_template: None,
                }),
                ..base_env.clone()
            },
            now,
        ).is_err(), "reserved X-StoreOS-* header blocked");

        base_env.to_recipient = "buyer@example.com".into();
        let ses_req = prepare_provider_dispatch(
            NotificationProviderKind::AmazonSes,
            "AKIA1234:ses_sec",
            &base_env,
            now,
        ).expect("ses headers + attachments");
        assert_eq!(ses_req.body_json.pointer("/ReplyToAddresses/0"), Some(&json!("help@shop.in")));
        assert_eq!(ses_req.body_json.pointer("/Content/Simple/Attachments/0/FileName"), Some(&json!("inv.pdf")));
        assert_eq!(ses_req.body_json.pointer("/Content/Simple/Headers/1/Name"), Some(&json!("List-Unsubscribe-Post")));

        let resend_req = prepare_provider_dispatch(NotificationProviderKind::Resend, "re_k", &base_env, now)
            .expect("resend unsub+attach");
        assert_eq!(resend_req.body_json.pointer("/headers/List-Unsubscribe-Post"), Some(&json!("List-Unsubscribe=One-Click")));
        assert_eq!(resend_req.body_json.pointer("/attachments/0/filename"), Some(&json!("inv.pdf")));

        let brevo_req = prepare_provider_dispatch(NotificationProviderKind::Brevo, "br_k", &base_env, now)
            .expect("brevo unsub+attach");
        assert_eq!(brevo_req.body_json.pointer("/attachment/0/name"), Some(&json!("inv.pdf")));

        let msg91_flow = prepare_provider_dispatch(NotificationProviderKind::Msg91Sms, "m91_k", &DispatchEnvelope {
            to_recipient: "+919876543210".into(),
            ..base_env.clone()
        }, now).expect("msg91 flow");
        assert_eq!(msg91_flow.url, "https://control.msg91.com/api/v5/flow/");

        let wa_tpl = prepare_provider_dispatch(NotificationProviderKind::MetaWhatsapp, "wa_k", &DispatchEnvelope {
            to_recipient: "+919876543210".into(),
            region_or_endpoint: Some("1029384756".into()),
            ..base_env.clone()
        }, now).expect("wa template");
        assert_eq!(wa_tpl.body_json.pointer("/type"), Some(&json!("template")));
        assert_eq!(wa_tpl.body_json.pointer("/template/name"), Some(&json!("order_confirmed_v1")));

        // 3. Fail-closed HMAC webhook & enriched DLR parsers
        let verifier = webhook_verifier_ctx(shop.clone(), "resend");
        let hmac_err = MailboxService::process_provider_feedback_webhook(
            &mail_db,
            &sink,
            &verifier,
            NotificationProviderKind::Resend,
            &json!({ "type": "email.delivered" }),
            Some(&SecretString::new("whsec_real")),
            None,
            now,
        ).await.expect_err("missing HMAC signature must fail closed");
        assert!(matches!(hmac_err, EngineError::Unauthorized(_)));

        let wa_sent = parse_provider_webhook_feedback(
            NotificationProviderKind::MetaWhatsapp,
            &json!({ "statuses": [{ "id": "w.0", "status": "sent", "recipient_id": "919876543210" }] }),
        );
        assert_eq!(wa_sent.disposition, WebhookDisposition::Sent);
        let wa_transient = parse_provider_webhook_feedback(
            NotificationProviderKind::MetaWhatsapp,
            &json!({ "statuses": [{ "id": "w.1", "status": "failed", "recipient_id": "919876543210", "errors": [{ "code": 131000 }] }] }),
        );
        assert_eq!(wa_transient.disposition, WebhookDisposition::SoftBounce);
        assert!(wa_transient.suppression_reason.is_none());
        let brevo_unsub = parse_provider_webhook_feedback(
            NotificationProviderKind::Brevo,
            &json!({ "event": "unsubscribed", "email": "u@example.com" }),
        );
        assert_eq!(brevo_unsub.suppression_reason, Some(SuppressionReason::Unsubscribe));
        let zepto_read = parse_provider_webhook_feedback(
            NotificationProviderKind::ZeptoMail,
            &json!({ "event_name": ["open"], "event_message": [{ "email_info": { "email_address": "r@example.com" }, "request_id": "z1" }] }),
        );
        assert_eq!(zepto_read.disposition, WebhookDisposition::Read);
        assert!(!matches_any_glob_safe(&["*".into()], "AUTH.MAGIC_LINK", true));
        assert!(matches_any_glob_safe(&["auth.magic_link".into()], "AUTH.MAGIC_LINK", true));
    });
}
