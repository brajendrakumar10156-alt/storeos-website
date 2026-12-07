//! Checkpoint 2 Security & Correctness Regression Suite (`storeos-notification`).
#![allow(clippy::expect_used)]

use crate::engine_quiet_hours::{compute_quiet_hours_deferral, parse_timezone_offset_secs};
use crate::engine_rules_glob::eval_transition_conditions;
use crate::engine_sms_dlt::validate_dlt_template_vars;
use crate::errors::FailureCode;
use crate::inputs::{
    RegisterCustomBridgeInput, SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput,
    UpsertDltOrWaTemplateInput,
};
use crate::migrations::apply_migrations;
use crate::models::{
    BridgePresetKind, EmailDeliveryMode, OrchestratorChannel, TemplateApprovalStatus,
};
use crate::models_ops::{CreateNotificationItemInput, NotificationJobStatus};
use crate::service_bridges_templates::{register_custom_bridge, upsert_dlt_or_wa_template};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use crate::service_policies::{
    get_policy, set_platform_notification_policy, update_merchant_policy,
};
use crate::test_sqlite::{
    customer_ctx, platform_ctx, test_master_key, RealSqliteStore, RecordingEventSink,
};
use crate::validators::{redact_sensitive_json, validate_bridge_url_and_preset};
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::gateway::InMemoryLeakyBucket;
use storeos_kernel::types::{BoxLocal, CustomerId, EngineError, SecretString, ShopId};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mailbox::{
    MailboxService, MemoryNotificationTransport, NotificationChannel, NotificationHttpTransport,
    NotificationProviderKind, PlatformSecretsMap, PreparedHttpDispatch, UpsertProviderConfigInput,
};
use storeos_mod_common::testing::test_owner_ctx;

#[derive(Default)]
struct CustomResponseTransport {
    pub recorded: RefCell<Vec<PreparedHttpDispatch>>,
    pub next_status: RefCell<u16>,
    pub next_body: RefCell<Value>,
}

impl NotificationHttpTransport for CustomResponseTransport {
    fn execute_json<'a>(&'a self, req: PreparedHttpDispatch) -> BoxLocal<'a, (u16, Value)> {
        Box::pin(async move {
            self.recorded.borrow_mut().push(req);
            Ok((*self.next_status.borrow(), self.next_body.borrow().clone()))
        })
    }
}

fn base_item(idem: &str, to: &str, ch: OrchestratorChannel, tpl: &str, is_otp: bool) -> CreateNotificationItemInput {
    CreateNotificationItemInput {
        idempotency_key: idem.into(),
        to_recipient: to.into(),
        channel: ch,
        template_key: tpl.into(),
        locale_code: Some("en-IN".into()),
        timezone: Some("Asia/Kolkata".into()),
        data: Map::new(),
        ephemeral_secrets: BTreeMap::new(),
        ephemeral_secrets_flag: false,
        trigger_type: None,
        resource_type: None,
        resource_id: None,
        receiver_id: None,
        order_group_id: None,
        seller_id: None,
        topic_key: if is_otp { "auth_otp".into() } else { "transactional".into() },
        is_marketing: false,
        is_otp,
        dpdp_marketing_consented: false,
        preferred_provider: None,
        bridge_id: None,
        rule_id: None,
        original_notification_id: None,
        delay_until_ms: None,
        client_ip_hash: Some("ip_1".into()),
        bot_challenge_verified: false,
        from_email_override: None,
        from_name_override: None,
    }
}

#[test]
fn cp2_storefront_otp_webhook_byo_fallback_isolation_and_redaction() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let now = 1_700_010_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let buyer = customer_ctx(shop.clone(), CustomerId::new());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat")),
            (NotificationProviderKind::Resend, SecretString::new("resend_plat")),
        ]));
        let rt = NotificationRuntimeContext {
            store_db: &store_db,
            mail_db: &mail_db,
            sink: &sink,
            transport: &transport,
            platform_secrets: &plat_map,
            master_seal_key: &master,
            ip_bucket: None,
        };

        // 1. PublishableStorefront blocks InApp bell injection, phishing template/HTML overrides, preferred_provider, missing IP
        let mut bad_bell = base_item("sf-bell", "admin", OrchestratorChannel::InApp, "auth_login_otp", true);
        bad_bell.data.insert("title".into(), json!("Fake Urgent"));
        assert!(matches!(create_notifications(&rt, &buyer, &[bad_bell], now).await, Err(EngineError::Forbidden { .. })));

        let bad_tpl = base_item("sf-tpl", "a@b.com", OrchestratorChannel::Email, "order_confirmed", true);
        assert!(matches!(create_notifications(&rt, &buyer, &[bad_tpl], now).await, Err(EngineError::Forbidden { .. })));

        let mut bad_html = base_item("sf-html", "a@b.com", OrchestratorChannel::Email, "auth_login_otp", true);
        bad_html.data.insert("html".into(), json!("<h1>Phish</h1>"));
        assert!(matches!(create_notifications(&rt, &buyer, &[bad_html], now).await, Err(EngineError::Forbidden { .. })));

        let mut bad_ip = base_item("sf-noip", "a@b.com", OrchestratorChannel::Email, "auth_login_otp", true);
        bad_ip.client_ip_hash = Some("   ".into());
        assert!(matches!(create_notifications(&rt, &buyer, &[bad_ip], now).await, Err(EngineError::Validation { .. })));

        // Valid storefront OTP routes via Brevo first (platform_email_priority) & never triggers phishing
        let mut ok_sf = base_item("sf-ok", "legit@example.com", OrchestratorChannel::Email, "auth_login_otp", true);
        ok_sf.ephemeral_secrets_flag = true;
        ok_sf.ephemeral_secrets.insert("otp_code".into(), SecretString::new("654321"));
        let ok_res = create_notifications(&rt, &buyer, &[ok_sf], now).await.expect("valid storefront otp");
        assert_eq!(ok_res.items.first().expect("ok0").status, NotificationJobStatus::Sent);
        assert_eq!(transport.recorded.borrow().first().expect("rec0").provider, NotificationProviderKind::Brevo);

        // 2. Webhook refuses email target & never touches platform Brevo secret
        let wh_email = base_item("wh-email", "victim@example.com", OrchestratorChannel::Webhook, "t", false);
        assert!(matches!(create_notifications(&rt, &owner, &[wh_email], now + 10).await, Err(EngineError::Validation { .. })));
        let wh_no_bridge = base_item("wh-nobridge", "https://hooks.shop.in/e", OrchestratorChannel::Webhook, "t", false);
        let wh_res = create_notifications(&rt, &owner, &[wh_no_bridge], now + 10).await.expect("fail closed");
        let wh_item = wh_res.items.first().expect("wh0");
        assert_eq!(wh_item.status, NotificationJobStatus::DeadLetter);
        assert_eq!(wh_item.failure_code, Some(FailureCode::MissingByoCredential));

        // 3. Dummy LocalStub BYO cannot escalate to ByoPreferredWithPlatformFallback or steal Platform secrets
        assert!(matches!(
            update_merchant_policy(&store_db, &sink, &owner, UpdateMerchantPolicyInput {
                email_delivery_mode: Some(EmailDeliveryMode::ByoPreferredWithPlatformFallback),
                byo_sms_enabled: None, byo_whatsapp_enabled: None, india_dlt_enabled: None,
                dlt_principal_entity_id: None, meta_whatsapp_24h_enforced: None,
                quiet_hours_enabled: None, quiet_hours_start_min: None, quiet_hours_end_min: None,
                store_timezone: None, multiseller_dedup_enabled: None, admin_failure_bell_enabled: None,
                attempt_platform_otp_enabled: None, attempt_store_email_sending_enabled: None,
                attempt_branded_sender_enabled: None, attempt_allow_platform_email_fallback: None,
            }, now + 20).await,
            Err(EngineError::Forbidden { .. })
        ));
        MailboxService::upsert_provider_config(
            &mail_db, &sink, &owner, &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::LocalStub, channel: NotificationChannel::Email,
                is_byo: true, is_platform_lane: false, is_enabled: true, from_email: None,
                from_name: None, region_or_endpoint: None, api_secret: None,
            },
            now + 25,
        ).await.expect("dummy stub");
        set_platform_notification_policy(&store_db, &sink, &plat, SetPlatformNotificationPolicyInput {
            platform_otp_enabled: None, store_email_sending_enabled: Some(false),
            branded_sender_enabled: Some(false), allow_platform_email_fallback: Some(true),
            email_delivery_mode: Some(EmailDeliveryMode::ByoPreferredWithPlatformFallback),
            platform_otp_daily_cap: None, otp_per_recipient_daily_limit: None,
            otp_per_ip_10m_limit: None, platform_email_priority: None, high_bounce_pause_threshold_bps: None,
        }, now + 30).await.expect("plat");
        let mut fake_byo = base_item("fake-byo", "b@example.com", OrchestratorChannel::Email, "order_confirmed", false);
        fake_byo.preferred_provider = Some(NotificationProviderKind::Brevo);
        let held = create_notifications(&rt, &owner, &[fake_byo], now + 35).await.expect("sandbox held");
        assert_eq!(held.items.first().expect("held0").status, NotificationJobStatus::SandboxHeld);

        // 4. Redaction catches compound keys & numeric PINs
        let rjson = redact_sensitive_json(
            &Map::from_iter([
                ("password_reset_url".into(), json!("https://x.in/r?t=1")),
                ("magic_link_url".into(), json!("https://x.in/m")),
                ("recovery_code".into(), json!("XYZ")),
                ("pin_num".into(), json!(998877)),
            ]),
            true,
        );
        let rs = rjson.to_string();
        assert!(!rs.contains("https://x.in") && !rs.contains("XYZ") && !rs.contains("998877"));
    });
}

#[test]
fn cp2_gmail_subaddress_10m_ip_retry_http_5xx_pause_multi_bridge_dlt_and_dst() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let now = 1_700_020_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat")),
        ]));
        // Note: large ip_bucket so we explicitly verify the 10-min DB counter after >8s!
        let ip_bucket = InMemoryLeakyBucket::new(100, 100);
        let rt = NotificationRuntimeContext {
            store_db: &store_db, mail_db: &mail_db, sink: &sink, transport: &transport,
            platform_secrets: &plat_map, master_seal_key: &master, ip_bucket: Some(&ip_bucket),
        };

        set_platform_notification_policy(&store_db, &sink, &plat, SetPlatformNotificationPolicyInput {
            platform_otp_enabled: Some(true), store_email_sending_enabled: Some(true),
            branded_sender_enabled: Some(false), allow_platform_email_fallback: None,
            email_delivery_mode: Some(EmailDeliveryMode::PlatformManaged),
            platform_otp_daily_cap: Some(50), otp_per_recipient_daily_limit: Some(2),
            otp_per_ip_10m_limit: Some(3), platform_email_priority: None,
            high_bounce_pause_threshold_bps: Some(1500),
        }, now).await.expect("pol");

        // Gmail dot + subaddress normalization share ONE counter across aliases
        let o1 = base_item("g-1", "a.l.i.c.e+one@gmail.com", OrchestratorChannel::Email, "auth_login_otp", true);
        assert_eq!(create_notifications(&rt, &owner, &[o1], now + 1_000).await.expect("g1").items.first().expect("g1_0").status, NotificationJobStatus::Sent);
        let mut o2 = base_item("g-2", "alice+two@googlemail.com", OrchestratorChannel::Email, "auth_login_otp", true);
        o2.client_ip_hash = Some("ip_other".into());
        assert_eq!(create_notifications(&rt, &owner, &[o2], now + 70_000).await.expect("g2").items.first().expect("g2_0").status, NotificationJobStatus::Sent);
        let mut o3 = base_item("g-3", "alice@gmail.com", OrchestratorChannel::Email, "auth_login_otp", true);
        o3.client_ip_hash = Some("ip_other_2".into());
        assert!(matches!(create_notifications(&rt, &owner, &[o3], now + 140_000).await, Err(EngineError::RateLimited { .. })));

        // Verify zero orphaned PENDING jobs & otp_shop_daily_counters stays pure YYYY-MM-DD
        let pending = store_db.query_all("SELECT id FROM notification_jobs WHERE status = 'PENDING'", vec![]).await.expect("q");
        assert!(pending.rows.is_empty());
        let counters = store_db.query_all("SELECT utc_day, sent_count FROM otp_shop_daily_counters WHERE shop_id = ?", vec![(&shop).into()]).await.expect("c");
        assert_eq!(counters.rows.len(), 1);
        assert_eq!(counters.rows.first().and_then(|r| r.get("sent_count")).and_then(Value::as_i64), Some(2));

        // 10-min IP sliding cap blocks 4th request even after 20s when ip_bucket refilled
        for idx in 1..=2 {
            let mut it = base_item(&format!("ip10m-{idx}"), &format!("u{idx}@example.com"), OrchestratorChannel::Email, "auth_login_otp", true);
            it.client_ip_hash = Some("ip_1".into());
            create_notifications(&rt, &owner, &[it], now + 20_000 * i64::from(idx)).await.expect("ip10m");
        }
        let it4 = base_item("ip10m-4", "u4@example.com", OrchestratorChannel::Email, "auth_login_otp", true);
        assert!(matches!(create_notifications(&rt, &owner, &[it4], now + 60_000).await, Err(EngineError::RateLimited { .. })));

        // Non-2xx HTTP 500 + 400 failures -> retries, max_attempts DeadLetter, AND auto-pause within batch!
        *transport.force_status.borrow_mut() = Some(500);
        let mut r_otp = base_item("retry-500", "r500@example.com", OrchestratorChannel::Email, "auth_login_otp", true);
        r_otp.client_ip_hash = Some("ip_retry".into());
        r_otp.ephemeral_secrets_flag = true;
        r_otp.ephemeral_secrets.insert("otp_code".into(), SecretString::new("777888"));
        let f1 = create_notifications(&rt, &owner, &[r_otp], now + 200_000).await.expect("f1");
        let f1_item = f1.items.first().expect("f1_0");
        assert_eq!(f1_item.status, NotificationJobStatus::FailedRetryable);
        assert!(f1_item.has_ephemeral_secret);

        *transport.force_status.borrow_mut() = Some(400);
        let batch_fail: Vec<CreateNotificationItemInput> = (1..=11)
            .map(|k| base_item(&format!("b400-{k}"), &format!("b{k}@example.com"), OrchestratorChannel::Email, "order_confirmed", false))
            .collect();
        let bf_res = create_notifications(&rt, &owner, &batch_fail, now + 300_000).await.expect("batch pause");
        assert_eq!(bf_res.items.get(9).expect("bf9").status, NotificationJobStatus::DeadLetter);
        assert_eq!(bf_res.items.get(10).expect("bf10").status, NotificationJobStatus::SandboxHeld, "11th item MUST see in-batch auto-pause!");
        assert!(!get_policy(&store_db, &owner, now + 300_000).await.expect("pol").store_email_sending_enabled);

        // Multi-bridge isolation + Apps Script 302 redirect handling
        let b1 = register_custom_bridge(
            &store_db, &mail_db, &sink, &owner, &master,
            RegisterCustomBridgeInput {
                name: "GAS One".into(), preset_kind: BridgePresetKind::GoogleAppsScriptEmail,
                channel: OrchestratorChannel::Email,
                endpoint_url: "https://script.google.com/macros/s/AKfycbOne/exec".into(),
                auth_token: SecretString::new("secret_one"), auth_header_name: None,
                hmac_header_name: None, body_auth_token_field: Some("secret".into()),
                custom_headers: Vec::new(), payload_template: None,
                dlt_pe_id: None, dlt_sender_id: None, dlt_template_id: None, is_enabled: true,
            },
            now + 400_000,
        ).await.expect("b1");
        let b2 = register_custom_bridge(
            &store_db, &mail_db, &sink, &owner, &master,
            RegisterCustomBridgeInput {
                name: "GAS Disabled".into(), preset_kind: BridgePresetKind::GoogleAppsScriptEmail,
                channel: OrchestratorChannel::Email,
                endpoint_url: "https://script.google.com/macros/s/AKfycbTwo/exec".into(),
                auth_token: SecretString::new("secret_two"), auth_header_name: None,
                hmac_header_name: None, body_auth_token_field: Some("secret".into()),
                custom_headers: Vec::new(), payload_template: None,
                dlt_pe_id: None, dlt_sender_id: None, dlt_template_id: None, is_enabled: false,
            },
            now + 400_010,
        ).await.expect("b2");
        assert_ne!(b1.id, b2.id);

        update_merchant_policy(&store_db, &sink, &owner, UpdateMerchantPolicyInput {
            email_delivery_mode: Some(EmailDeliveryMode::MerchantByoOnly),
            byo_sms_enabled: Some(true), byo_whatsapp_enabled: None, india_dlt_enabled: Some(true),
            dlt_principal_entity_id: Some("110100009999".into()), meta_whatsapp_24h_enforced: None,
            quiet_hours_enabled: None, quiet_hours_start_min: None, quiet_hours_end_min: None,
            store_timezone: None, multiseller_dedup_enabled: None, admin_failure_bell_enabled: None,
            attempt_platform_otp_enabled: None, attempt_store_email_sending_enabled: None,
            attempt_branded_sender_enabled: None, attempt_allow_platform_email_fallback: None,
        }, now + 400_020).await.expect("byo + dlt");

        let gas_tp = CustomResponseTransport::default();
        *gas_tp.next_status.borrow_mut() = 302;
        *gas_tp.next_body.borrow_mut() = json!({ "redirect_location": "https://script.googleusercontent.com/macros/echo?k=1" });
        let rt_gas = NotificationRuntimeContext {
            store_db: &store_db, mail_db: &mail_db, sink: &sink, transport: &gas_tp,
            platform_secrets: &plat_map, master_seal_key: &master, ip_bucket: None,
        };
        let mut use_b1 = base_item("gas-302-ok", "c@example.com", OrchestratorChannel::Email, "order_confirmed", false);
        use_b1.preferred_provider = None;
        use_b1.bridge_id = Some(b1.id);
        let gas_res = create_notifications(&rt_gas, &owner, &[use_b1], now + 400_030).await.expect("gas 302");
        assert_eq!(gas_res.items.first().expect("gas0").status, NotificationJobStatus::Sent);
        assert!(gas_tp.recorded.borrow().first().expect("grec0").body_json.to_string().contains("secret_one"));

        // Live India DLT SMS check + Hindi UCS2 segmentation via APPROVED template
        upsert_dlt_or_wa_template(&store_db, &sink, &owner, UpsertDltOrWaTemplateInput {
            template_key: "otp_sms_hi".into(), locale_code: Some("hi-IN".into()),
            channel: OrchestratorChannel::Sms, pe_id: Some("110100009999".into()),
            telemarketer_id: None, sender_id: Some("STOROS".into()), dlt_template_id: Some("1707100001".into()),
            dlt_category: Some("SERVICE_IMPLICIT".into()),
            body_text: "आपका ऑर्डर {#var#} OTP {#var#} है।".into(),
            wa_template_name: None, wa_category: None, approval_status: TemplateApprovalStatus::Approved,
            variables_sample: Map::new(),
        }, now + 400_040).await.expect("dlt tpl");
        MailboxService::upsert_provider_config(
            &mail_db, &sink, &owner, &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::Fast2Sms, channel: NotificationChannel::Sms,
                is_byo: true, is_platform_lane: false, is_enabled: true, from_email: None,
                from_name: Some("STOROS".into()), region_or_endpoint: None,
                api_secret: Some(SecretString::new("fast2_k")),
            },
            now + 400_042,
        ).await.expect("byo sms");
        let mut sms_bad_dlt = base_item("sms-dlt-miss", "+919876543210", OrchestratorChannel::Sms, "unapproved_tpl", false);
        sms_bad_dlt.preferred_provider = Some(NotificationProviderKind::Fast2Sms);
        assert!(matches!(create_notifications(&rt, &owner, &[sms_bad_dlt], now + 400_044).await, Err(EngineError::Validation { code: "DLT_TEMPLATE_NOT_APPROVED", .. })));

        *transport.force_status.borrow_mut() = None;
        let mut sms_ok = base_item("sms-dlt-ok", "+919876543210", OrchestratorChannel::Sms, "otp_sms_hi", false);
        sms_ok.locale_code = Some("hi-IN".into());
        sms_ok.preferred_provider = Some(NotificationProviderKind::Fast2Sms);
        sms_ok.data.insert("var1".into(), json!("ORD-99"));
        sms_ok.data.insert("var2".into(), json!(482910));
        let sms_res = create_notifications(&rt, &owner, &[sms_ok], now + 400_045).await.expect("live dlt sms");
        let sms_item = sms_res.items.first().expect("sms0");
        assert_eq!(sms_item.status, NotificationJobStatus::Sent);
        let sms_logs = store_db.query_all(
            "SELECT sms_encoding, sms_segments FROM notification_delivery_logs WHERE shop_id = ? AND job_id = ?",
            vec![(&shop).into(), (&sms_item.id).into()],
        ).await.expect("sms log");
        let sl0 = sms_logs.rows.first().expect("slog0");
        assert_eq!(sl0.get("sms_encoding").and_then(Value::as_str), Some("UCS2"));
        assert_eq!(sl0.get("sms_segments").and_then(Value::as_i64), Some(1));
        assert!(validate_dlt_template_vars("Order {#var#}!", None, None, &Map::from_iter([("var1".into(), json!("0123456789012345678901234567890"))])).is_err());
        assert!(validate_dlt_template_vars("Order {#var#}!", None, None, &Map::from_iter([("var1".into(), json!(123456_u64))])).is_ok());
        assert!(validate_bridge_url_and_preset(BridgePresetKind::GoogleAppsScriptEmail, "https://script.google.com/macros/s/abc/../exec").is_err());
        assert!(validate_bridge_url_and_preset(BridgePresetKind::GoogleAppsScriptEmail, "https://script.google.com/macros/s/%2e%2e/exec").is_err());

        // DST transition test: 2026-10-31 22:30 EDT -> 2026-11-01 09:00 EST (Fall-back: +1h gap -> 11.5h = 41_400s!)
        let ny_oct31_2230_edt = 1_793_500_200_000_i64; // 2026-11-01T02:30:00Z = 2026-10-31 22:30 EDT (-04:00)
        let ny_open = compute_quiet_hours_deferral(ny_oct31_2230_edt, "America/New_York", true, 1260, 540, true)
            .expect("dst").expect("deferred");
        assert_eq!(ny_open - ny_oct31_2230_edt, 41_400_000);
        assert_eq!(parse_timezone_offset_secs("Australia/Sydney", 1_768_478_400_000).expect("aedt"), 11 * 3600);
        assert!(parse_timezone_offset_secs("UTC+14:59", now).is_err());
        assert!(eval_transition_conditions(None, Some(r#"{"path":"missing","op":"neq","value":"x"}"#), &json!({}), &json!({})).expect("neq").eq(&false));
    });
}
