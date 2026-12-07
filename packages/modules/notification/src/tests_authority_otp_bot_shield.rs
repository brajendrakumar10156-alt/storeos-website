#![allow(clippy::expect_used)]

use crate::errors::FailureCode;
use crate::inputs::{
    SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput,
};
use crate::migrations::apply_migrations;
use crate::models::{EmailDeliveryMode, OrchestratorChannel};
use crate::models_ops::{CreateNotificationItemInput, NotificationJobStatus};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use crate::service_policies::{
    get_policy, set_platform_notification_policy, update_merchant_policy,
};
use crate::test_sqlite::{platform_ctx, test_master_key, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::gateway::InMemoryLeakyBucket;
use storeos_kernel::types::{SecretString, ShopId};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mailbox::{
    MailboxService, MemoryNotificationTransport, NotificationChannel, NotificationProviderKind,
    PlatformSecretsMap, UpsertProviderConfigInput,
};
use storeos_mod_common::testing::test_owner_ctx;

fn otp_item(idem: &str, to: &str, ip_hash: Option<&str>) -> CreateNotificationItemInput {
    CreateNotificationItemInput {
        idempotency_key: idem.into(),
        to_recipient: to.into(),
        channel: OrchestratorChannel::Email,
        template_key: "auth_login_otp".into(),
        locale_code: Some("en-IN".into()),
        timezone: Some("Asia/Kolkata".into()),
        data: Map::from_iter([("otp_expiry_mins".into(), json!("5"))]),
        ephemeral_secrets: BTreeMap::from([("otp_code".into(), SecretString::new("987654"))]),
        ephemeral_secrets_flag: true,
        trigger_type: Some("auth.otp".into()),
        resource_type: None,
        resource_id: None,
        receiver_id: None,
        order_group_id: None,
        seller_id: None,
        topic_key: "auth_otp".into(),
        is_marketing: false,
        is_otp: true,
        dpdp_marketing_consented: false,
        preferred_provider: Some(NotificationProviderKind::Brevo),
        bridge_id: None,
        rule_id: None,
        original_notification_id: None,
        delay_until_ms: None,
        client_ip_hash: ip_hash.map(ToString::to_string),
        bot_challenge_verified: false,
        from_email_override: None,
        from_name_override: Some("BrandLabel".into()),
    }
}

#[test]
fn tdd_four_switch_authority_ephemeral_wipe_and_3layer_otp_bot_shield() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let now = 1_700_005_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat_k")),
            (NotificationProviderKind::Resend, SecretString::new("resend_plat_k")),
        ]));
        let ip_bucket = InMemoryLeakyBucket::new(8, 1);
        let rt = NotificationRuntimeContext {
            store_db: &store_db,
            mail_db: &mail_db,
            sink: &sink,
            transport: &transport,
            platform_secrets: &plat_map,
            master_seal_key: &master,
            ip_bucket: Some(&ip_bucket),
        };

        // 1. Default Sandbox: OTP runs live + ephemeral secret delivered then WIPED; store email held as SANDBOX_HELD
        let res1 = create_notifications(
            &rt,
            &owner,
            &[
                otp_item("otp-live-1", "buyer1@example.com", Some("ip_hash_1")),
                CreateNotificationItemInput {
                    idempotency_key: "order-sandbox-1".into(),
                    to_recipient: "buyer1@example.com".into(),
                    channel: OrchestratorChannel::Email,
                    template_key: "order_confirmed".into(),
                    locale_code: None,
                    timezone: None,
                    data: Map::from_iter([("order_number".into(), json!("ORD-77"))]),
                    ephemeral_secrets: BTreeMap::new(),
                    ephemeral_secrets_flag: false,
                    trigger_type: Some("order.placed".into()),
                    resource_type: Some("order".into()),
                    resource_id: Some("ord_77".into()),
                    receiver_id: Some("cust_1".into()),
                    order_group_id: None,
                    seller_id: None,
                    topic_key: "transactional".into(),
                    is_marketing: false,
                    is_otp: false,
                    dpdp_marketing_consented: false,
                    preferred_provider: None,
                    bridge_id: None,
                    rule_id: None,
                    original_notification_id: None,
                    delay_until_ms: None,
                    client_ip_hash: None,
                    bot_challenge_verified: false,
                    from_email_override: Some("orders@mybrand.in".into()),
                    from_name_override: Some("MyBrand".into()),
                },
            ],
            now,
        )
        .await
        .expect("batch 1");
        assert_eq!(res1.items.len(), 2);
        let otp_job = res1.items.first().expect("otp item");
        let order_job = res1.items.get(1).expect("order item");
        assert_eq!(otp_job.status, NotificationJobStatus::Sent);
        assert!(!otp_job.has_ephemeral_secret, "ephemeral secret MUST be wiped after completion");
        assert_eq!(order_job.status, NotificationJobStatus::SandboxHeld);
        assert_eq!(order_job.failure_code, Some(FailureCode::SandboxHeld));
        assert_eq!(transport.recorded.borrow().len(), 1, "sandbox email MUST NOT hit provider");

        // Confirm delivery log redacted OTP while provider received real OTP
        {
            let guard = transport.recorded.borrow();
            let delivered_body = &guard.first().expect("recorded otp call").body_json;
            assert!(
                delivered_body.to_string().contains("987654"),
                "live transport payload must carry OTP code"
            );
        }
        let logs = store_db
            .query_all(
                "SELECT * FROM notification_delivery_logs WHERE shop_id = ? AND job_id = ?",
                vec![(&shop).into(), (&otp_job.id).into()],
            )
            .await
            .expect("logs");
        assert_eq!(logs.rows.len(), 1);
        let log_json = logs
            .rows
            .first()
            .and_then(|r| r.get("payload_redacted_json"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(!log_json.contains("987654"), "audit log must NEVER leak OTP code");
        assert!(log_json.contains("[REDACTED]"));

        // 2. MerchantByoOnly with NO BYO key MUST FAIL CLOSED without leaking platform secret
        update_merchant_policy(
            &store_db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: Some(EmailDeliveryMode::MerchantByoOnly),
                byo_sms_enabled: None,
                byo_whatsapp_enabled: None,
                india_dlt_enabled: None,
                dlt_principal_entity_id: None,
                meta_whatsapp_24h_enforced: None,
                quiet_hours_enabled: None,
                quiet_hours_start_min: None,
                quiet_hours_end_min: None,
                store_timezone: None,
                multiseller_dedup_enabled: None,
                admin_failure_bell_enabled: None,
                attempt_platform_otp_enabled: None,
                attempt_store_email_sending_enabled: None,
                attempt_branded_sender_enabled: None,
                attempt_allow_platform_email_fallback: None,
            },
            now + 10,
        )
        .await
        .expect("byo mode");

        let byo_missing = create_notifications(
            &rt,
            &owner,
            &[CreateNotificationItemInput {
                idempotency_key: "byo-missing-email".into(),
                to_recipient: "buyer2@example.com".into(),
                channel: OrchestratorChannel::Email,
                template_key: "order_confirmed".into(),
                locale_code: None,
                timezone: None,
                data: Map::new(),
                ephemeral_secrets: BTreeMap::new(),
                ephemeral_secrets_flag: false,
                trigger_type: None,
                resource_type: None,
                resource_id: None,
                receiver_id: None,
                order_group_id: None,
                seller_id: None,
                topic_key: "transactional".into(),
                is_marketing: false,
                is_otp: false,
                dpdp_marketing_consented: false,
                preferred_provider: None,
                bridge_id: None,
                rule_id: None,
                original_notification_id: None,
                delay_until_ms: None,
                client_ip_hash: None,
                bot_challenge_verified: false,
                from_email_override: None,
                from_name_override: None,
            }],
            now + 20,
        )
        .await
        .expect("byo fail closed job recorded");
        let byo_missing_item = byo_missing.items.first().expect("byo item");
        assert_eq!(byo_missing_item.status, NotificationJobStatus::DeadLetter);
        assert_eq!(byo_missing_item.failure_code, Some(FailureCode::MissingByoCredential));

        // Switch back to PlatformOtpOnlySandbox to test 3-Layer Anti-Bot OTP Bombing Shield
        update_merchant_policy(
            &store_db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: Some(EmailDeliveryMode::PlatformOtpOnlySandbox),
                byo_sms_enabled: None,
                byo_whatsapp_enabled: None,
                india_dlt_enabled: None,
                dlt_principal_entity_id: None,
                meta_whatsapp_24h_enforced: None,
                quiet_hours_enabled: None,
                quiet_hours_start_min: None,
                quiet_hours_end_min: None,
                store_timezone: None,
                multiseller_dedup_enabled: None,
                admin_failure_bell_enabled: None,
                attempt_platform_otp_enabled: None,
                attempt_store_email_sending_enabled: None,
                attempt_branded_sender_enabled: None,
                attempt_allow_platform_email_fallback: None,
            },
            now + 30,
        )
        .await
        .expect("sandbox back");

        // Layer 1: Per-IP bucket blocks 9th OTP from same IP across random emails
        for i in 1..=8 {
            let r = create_notifications(
                &rt,
                &owner,
                &[otp_item(&format!("ip-burst-{i}"), &format!("rand{i}@example.com"), Some("bot_ip_x"))],
                now + 40,
            )
            .await
            .expect("within ip burst");
            assert_eq!(r.items.first().expect("ip item").status, NotificationJobStatus::Sent);
        }
        let blocked_ip = create_notifications(
            &rt,
            &owner,
            &[otp_item("ip-burst-9", "rand9@example.com", Some("bot_ip_x"))],
            now + 40,
        )
        .await
        .expect_err("9th OTP from same IP MUST trigger bot shield");
        assert!(matches!(blocked_ip, storeos_kernel::types::EngineError::RateLimited { .. }));

        // Layer 2 & Layer 3: Tight per-recipient cap & platform_otp_daily_cap enforced in SQLite
        set_platform_notification_policy(
            &store_db,
            &sink,
            &plat,
            SetPlatformNotificationPolicyInput {
                platform_otp_enabled: Some(true),
                store_email_sending_enabled: Some(true),
                branded_sender_enabled: Some(false),
                allow_platform_email_fallback: None,
                email_delivery_mode: Some(EmailDeliveryMode::PlatformManaged),
                platform_otp_daily_cap: Some(12),
                otp_per_recipient_daily_limit: Some(2),
                otp_per_ip_10m_limit: None,
                platform_email_priority: None,
                high_bounce_pause_threshold_bps: None,
            },
            now + 50,
        )
        .await
        .expect("caps set");

        // Victim already got 0 today; 1st and 2nd succeed (>60s apart from mailbox cooldown, total shop OTP=11), 3rd blocked by per-recipient cap=2
        for k in 1..=2 {
            let ok = create_notifications(
                &rt,
                &owner,
                &[otp_item(&format!("vic-{k}"), "victim@example.com", Some(&format!("ip_v_{k}")))],
                now + 60 + i64::from(k - 1) * 65_000,
            )
            .await
            .expect("victim within cap 2");
            assert_eq!(ok.items.first().expect("vic item").status, NotificationJobStatus::Sent);
        }
        let err_recip = create_notifications(
            &rt,
            &owner,
            &[otp_item("vic-3", "victim@example.com", Some("ip_v_3"))],
            now + 130_000,
        )
        .await
        .expect_err("3rd OTP to same recipient exceeds cap=2");
        assert!(matches!(err_recip, storeos_kernel::types::EngineError::RateLimited { .. }));

        // Total shop OTPs sent so far today = 1 (otp-live-1) + 8 (ip-burst) + 2 (vic) = 11; 12th succeeds, 13th hits platform_otp_daily_cap=12!
        let last_ok = create_notifications(
            &rt,
            &owner,
            &[otp_item("cap-12", "other12@example.com", Some("ip_o_12"))],
            now + 131_000,
        )
        .await
        .expect("12th hits exact cap");
        assert_eq!(last_ok.items.first().expect("cap 12").status, NotificationJobStatus::Sent);
        let err_shop_cap = create_notifications(
            &rt,
            &owner,
            &[otp_item("cap-13", "other13@example.com", Some("ip_o_13"))],
            now + 132_000,
        )
        .await
        .expect_err("13th exceeds shop daily cap=12");
        assert!(matches!(err_shop_cap, storeos_kernel::types::EngineError::RateLimited { .. }));

        // Branded sender guard: when branded_sender_enabled = false, PlatformManaged sends via platform sender even if from_email_override is passed
        MailboxService::upsert_provider_config(
            &mail_db,
            &sink,
            &owner,
            &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::Resend,
                channel: NotificationChannel::Email,
                is_byo: true,
                is_platform_lane: false,
                is_enabled: true,
                from_email: None,
                from_name: Some("BYO".into()),
                region_or_endpoint: None,
                api_secret: Some(SecretString::new("re_byo_ok")),
            },
            now + 70,
        )
        .await
        .expect("byo resend");
        let managed = create_notifications(
            &rt,
            &owner,
            &[CreateNotificationItemInput {
                idempotency_key: "unbranded-check".into(),
                to_recipient: "buyer3@example.com".into(),
                channel: OrchestratorChannel::Email,
                template_key: "order_confirmed".into(),
                locale_code: None,
                timezone: None,
                data: Map::new(),
                ephemeral_secrets: BTreeMap::new(),
                ephemeral_secrets_flag: false,
                trigger_type: None,
                resource_type: None,
                resource_id: None,
                receiver_id: None,
                order_group_id: None,
                seller_id: None,
                topic_key: "transactional".into(),
                is_marketing: false,
                is_otp: false,
                dpdp_marketing_consented: false,
                preferred_provider: Some(NotificationProviderKind::Brevo),
                bridge_id: None,
                rule_id: None,
                original_notification_id: None,
                delay_until_ms: None,
                client_ip_hash: None,
                bot_challenge_verified: false,
                from_email_override: Some("orders@unbranded.in".into()),
                from_name_override: Some("SpoofedBrand".into()),
            }],
            now + 80,
        )
        .await
        .expect("managed sent");
        assert_eq!(managed.items.first().expect("managed item").status, NotificationJobStatus::Sent);
        let last_req = { transport.recorded.borrow().last().cloned().expect("recorded") };
        let body_str = last_req.body_json.to_string();
        assert!(
            !body_str.contains("orders@unbranded.in") && !body_str.contains("SpoofedBrand"),
            "branded_sender_enabled=false must block custom domain sender & name"
        );
        let pol_after = get_policy(&store_db, &owner, now + 80).await.expect("pol");
        assert!(!pol_after.branded_sender_enabled);
    });
}
