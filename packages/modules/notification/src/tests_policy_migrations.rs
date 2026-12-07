#![allow(clippy::expect_used)]

use crate::inputs::{SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput};
use crate::migrations::apply_migrations;
use crate::models::{BridgePresetKind, EmailDeliveryMode};
use crate::service_policies::{
    get_policy, set_platform_notification_policy, update_merchant_policy,
};
use crate::test_sqlite::{platform_ctx, RealSqliteStore, RecordingEventSink};
use crate::validators::{
    is_trusted_bridge_delivery_response, validate_bridge_url_and_preset,
};
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn tdd_migrations_four_switch_authority_and_apps_script_validators() {
    block_on(async {
        let db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let now = 1_700_001_000_000_i64;
        apply_migrations(&db, now).await.expect("migrations");

        // Confirm all 15 notification tables exist with zero commerce/mailbox collisions
        let tables = db
            .query_all(
                "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
                Vec::new(),
            )
            .await
            .expect("sqlite_master");
        let names: Vec<&str> = tables
            .rows
            .iter()
            .filter_map(|r| r.get("name").and_then(|v| v.as_str()))
            .collect();
        for expected in [
            "store_notification_policies",
            "otp_shop_daily_counters",
            "notification_provider_routes",
            "custom_channel_bridges",
            "notification_dlt_and_wa_templates",
            "notification_rules",
            "notification_jobs",
            "notification_delivery_logs",
            "notification_preferences",
            "phone_suppressions",
            "whatsapp_session_windows",
            "in_app_notifications",
            "push_subscriptions",
            "marketplace_message_relays",
            "notification_digest_schedules",
        ] {
            assert!(names.contains(&expected), "missing table {expected}");
        }

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());

        // Default SaaS cost controls: OTP ALWAYS ON, Store Email & Branded Sender & Fallback OFF
        let pol = get_policy(&db, &owner, now).await.expect("default policy");
        assert!(pol.platform_otp_enabled);
        assert!(!pol.store_email_sending_enabled);
        assert!(!pol.branded_sender_enabled);
        assert!(!pol.allow_platform_email_fallback);
        assert_eq!(pol.email_delivery_mode, EmailDeliveryMode::PlatformOtpOnlySandbox);
        assert_eq!(pol.platform_otp_daily_cap, 250);
        assert_eq!(pol.otp_per_recipient_daily_limit, 15);
        assert_eq!(pol.otp_per_ip_10m_limit, 8);
        assert_eq!(pol.store_timezone, "Asia/Kolkata");

        // Merchant CANNOT flip PlatformAdmin switches OR unlock PlatformManaged mode
        let esc1 = update_merchant_policy(
            &db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: None,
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
                attempt_platform_otp_enabled: Some(false),
                attempt_store_email_sending_enabled: Some(true),
                attempt_branded_sender_enabled: None,
                attempt_allow_platform_email_fallback: None,
            },
            now + 1,
        )
        .await
        .expect_err("merchant cannot flip platform switches");
        assert!(matches!(esc1, EngineError::Forbidden { .. }));

        let esc2 = update_merchant_policy(
            &db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: Some(EmailDeliveryMode::PlatformManaged),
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
            now + 2,
        )
        .await
        .expect_err("merchant cannot unlock platform-managed email mode");
        assert!(matches!(esc2, EngineError::Forbidden { .. }));

        // Option A: Merchant CAN self-serve enable MerchantByoOnly + BYO SMS/WA + DLT
        let merchant_byo = update_merchant_policy(
            &db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: Some(EmailDeliveryMode::MerchantByoOnly),
                byo_sms_enabled: Some(true),
                byo_whatsapp_enabled: Some(true),
                india_dlt_enabled: Some(true),
                dlt_principal_entity_id: Some("110199998888777".into()),
                meta_whatsapp_24h_enforced: Some(true),
                quiet_hours_enabled: Some(true),
                quiet_hours_start_min: Some(1260),
                quiet_hours_end_min: Some(540),
                store_timezone: Some("Asia/Kolkata".into()),
                multiseller_dedup_enabled: Some(true),
                admin_failure_bell_enabled: Some(true),
                attempt_platform_otp_enabled: None,
                attempt_store_email_sending_enabled: None,
                attempt_branded_sender_enabled: None,
                attempt_allow_platform_email_fallback: None,
            },
            now + 3,
        )
        .await
        .expect("merchant self-serve BYO allowed");
        assert_eq!(merchant_byo.email_delivery_mode, EmailDeliveryMode::MerchantByoOnly);
        assert!(merchant_byo.byo_sms_enabled);
        assert!(merchant_byo.india_dlt_enabled);

        // PlatformAdmin CAN unlock paid store email + branded sender + fallback
        let unlocked = set_platform_notification_policy(
            &db,
            &sink,
            &plat,
            SetPlatformNotificationPolicyInput {
                platform_otp_enabled: Some(true),
                store_email_sending_enabled: Some(true),
                branded_sender_enabled: Some(true),
                allow_platform_email_fallback: Some(true),
                email_delivery_mode: Some(EmailDeliveryMode::ByoPreferredWithPlatformFallback),
                platform_otp_daily_cap: Some(1000),
                otp_per_recipient_daily_limit: None,
                otp_per_ip_10m_limit: None,
                platform_email_priority: None,
                high_bounce_pause_threshold_bps: None,
            },
            now + 4,
        )
        .await
        .expect("platform admin unlock");
        assert!(unlocked.store_email_sending_enabled);
        assert!(unlocked.branded_sender_enabled);
        assert!(unlocked.allow_platform_email_fallback);

        // Apps Script URL & trusted 302 script.googleusercontent.com vs untrusted/SSRF redirect
        assert!(validate_bridge_url_and_preset(
            BridgePresetKind::GoogleAppsScriptEmail,
            "https://script.google.com/macros/s/AKfycbxTest/exec",
        )
        .is_ok());
        assert!(validate_bridge_url_and_preset(
            BridgePresetKind::GoogleAppsScriptEmail,
            "https://evil.example.com/macros/s/abc/exec",
        )
        .is_err());
        assert!(is_trusted_bridge_delivery_response(
            BridgePresetKind::GoogleAppsScriptEmail,
            302,
            &json!({ "redirect_location": "https://script.googleusercontent.com/macros/echo?user_content_key=1" }),
        )
        .expect("trusted 302"));
        assert!(is_trusted_bridge_delivery_response(
            BridgePresetKind::GoogleAppsScriptEmail,
            302,
            &json!({ "redirect_location": "https://evil.example.com/steal" }),
        )
        .is_err());
    });
}
