//! Task 6 TDD (RED->GREEN): Rules Engine, Multi-Seller OrderGroup Dedup,
//! Quiet Hours Drain, and RFC 8058 One-Click POST-Only Unsubscribe.
#![allow(clippy::expect_used)]

use crate::errors::FailureCode;
use crate::inputs::{
    SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput, UpsertNotificationRuleInput,
    UpsertPreferenceInput,
};
use crate::migrations::apply_migrations;
use crate::models::{EmailDeliveryMode, OrchestratorChannel, RuleAudienceType};
use crate::models_ops::{
    CreateNotificationItemInput, EventAudienceTarget, NotificationEventEnvelope,
    NotificationJobStatus,
};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use crate::service_policies::{set_platform_notification_policy, update_merchant_policy};
use crate::service_preferences::{
    build_list_unsubscribe_headers, handle_rfc8058_unsubscribe, sign_unsubscribe_token,
    upsert_notification_preference,
};
use crate::service_queue_dlr::drain_due_notification_jobs;
use crate::service_rules::{evaluate_event_and_enqueue, upsert_notification_rule};
use crate::test_sqlite::{platform_ctx, test_master_key, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use storeos_kernel::events::DomainEvent;
use storeos_kernel::types::{CustomerId, EngineError, NotificationRuleId, SecretString, ShopId};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mailbox::{MemoryNotificationTransport, NotificationProviderKind, PlatformSecretsMap};
use storeos_mod_common::testing::test_owner_ctx;

#[allow(clippy::too_many_arguments)]
fn rule_input(
    rule_id: Option<NotificationRuleId>,
    name: &str,
    glob: &str,
    cred_safe: bool,
    sort_order: i64,
    stop: bool,
    enabled: bool,
    pre: Option<&str>,
    post: Option<&str>,
    aud: RuleAudienceType,
    ch: Vec<OrchestratorChannel>,
    tpl: &str,
    topic: &str,
    cooldown: i64,
    og_dedup: bool,
) -> UpsertNotificationRuleInput {
    UpsertNotificationRuleInput {
        rule_id, name: name.into(), event_glob: glob.into(), is_credential_safe: cred_safe,
        sort_order, stop_processing: stop, is_enabled: enabled,
        pre_condition_json: pre.map(ToString::to_string), post_condition_json: post.map(ToString::to_string),
        audience_type: aud, audience_role_key: None, channel_cascade: ch,
        template_key: tpl.into(), topic_key: Some(topic.into()),
        delay_secs: 0, cooldown_secs: cooldown, order_group_dedup: og_dedup,
    }
}

fn promo_item(idem: &str, to: &str, cid: &CustomerId) -> CreateNotificationItemInput {
    CreateNotificationItemInput {
        idempotency_key: idem.into(), to_recipient: to.into(), channel: OrchestratorChannel::Email,
        template_key: "order_confirmed".into(), locale_code: Some("en-IN".into()),
        timezone: Some("Asia/Kolkata".into()),
        data: Map::from_iter([("order_number".into(), json!("PROMO-1")), ("total_display".into(), json!("10% OFF"))]),
        ephemeral_secrets: BTreeMap::new(), ephemeral_secrets_flag: false,
        trigger_type: None, resource_type: None, resource_id: None,
        receiver_id: Some(cid.as_str().to_string()), order_group_id: None, seller_id: None,
        topic_key: "marketing".into(), is_marketing: true, is_otp: false,
        dpdp_marketing_consented: true, preferred_provider: None, bridge_id: None,
        rule_id: None, original_notification_id: None, delay_until_ms: None,
        client_ip_hash: None, bot_challenge_verified: false,
        from_email_override: None, from_name_override: None,
    }
}

#[test]
fn tdd_rules_order_group_dedup_quiet_hours_drain_and_rfc8058_unsubscribe() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        // 2026-07-15 22:30 IST (+05:30) = 1_784_134_800_000 ms
        let july_2230_ist = 1_784_134_800_000_i64;
        apply_migrations(&store_db, july_2230_ist).await.expect("notif mig");
        apply_mail_migrations(&mail_db, july_2230_ist).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat")),
            (NotificationProviderKind::Resend, SecretString::new("resend_plat")),
        ]));
        let rt = NotificationRuntimeContext {
            store_db: &store_db, mail_db: &mail_db, sink: &sink, transport: &transport,
            platform_secrets: &plat_map, master_seal_key: &master, ip_bucket: None,
        };

        set_platform_notification_policy(
            &store_db, &sink, &plat,
            SetPlatformNotificationPolicyInput {
                platform_otp_enabled: Some(true), store_email_sending_enabled: Some(true),
                branded_sender_enabled: Some(false), allow_platform_email_fallback: None,
                email_delivery_mode: Some(EmailDeliveryMode::PlatformManaged),
                platform_otp_daily_cap: Some(500), otp_per_recipient_daily_limit: None,
                otp_per_ip_10m_limit: None, platform_email_priority: None, high_bounce_pause_threshold_bps: None,
            },
            july_2230_ist,
        ).await.expect("plat unlock");

        // 1. Rules: credential event wildcard firewall + stop_processing
        let wildcard_rule = upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(None, "CatchAllNonCred", "*", false, 50, false, true, None, None, RuleAudienceType::Buyer, vec![OrchestratorChannel::Email], "order_confirmed", "transactional", 0, false),
            july_2230_ist,
        ).await.expect("wildcard rule");
        let exact_cred = upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(None, "ExactReset", "auth.password_reset", true, 10, true, true, None, None, RuleAudienceType::Buyer, vec![OrchestratorChannel::Email], "auth_password_reset", "auth_otp", 0, false),
            july_2230_ist,
        ).await.expect("cred rule");
        assert_ne!(wildcard_rule.id, exact_cred.id);

        let buyer_cid = CustomerId::new();
        let cred_env = NotificationEventEnvelope {
            event_name: "auth.password_reset".into(),
            pre_snapshot: json!({}),
            post_snapshot: json!({ "otp_code": "123456" }),
            order_group_id: None,
            seller_targets: Vec::new(),
            buyer_target: Some(EventAudienceTarget {
                audience_type: RuleAudienceType::Buyer, receiver_id: buyer_cid.as_str().to_string(),
                role_key: None, seller_id: None, email: Some("buyer_reset@example.com".into()), phone: None,
            }),
            admin_targets: Vec::new(),
            no_notification: true,
            dpdp_marketing_consented: false,
            locale_code: Some("en-IN".into()),
            timezone: Some("Asia/Kolkata".into()),
        };
        let cred_res = evaluate_event_and_enqueue(&rt, &owner, &cred_env, july_2230_ist).await.expect("cred eval");
        assert_eq!(cred_res.items.len(), 1);
        assert_eq!(cred_res.items.first().expect("c0").template_key, "auth_password_reset");

        // Disable wildcard before testing threshold & order_group_dedup cleanly
        upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(Some(wildcard_rule.id), "CatchAllNonCred", "*", false, 50, false, false, None, None, RuleAudienceType::Buyer, vec![OrchestratorChannel::Email], "order_confirmed", "transactional", 0, false),
            july_2230_ist + 5,
        ).await.expect("disable wildcard");

        // 2. Threshold crossing rule (inventory <= 5 from > 5)
        let _low_stock = upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(
                None, "LowStockCross", "inventory.updated", false, 5, true, true,
                Some(r#"{"path":"available","op":"gt","value":5}"#),
                Some(r#"{"path":"available","op":"lte","value":5}"#),
                RuleAudienceType::AdminUser, vec![OrchestratorChannel::InApp], "low_stock", "inventory", 3600, false,
            ),
            july_2230_ist + 8,
        ).await.expect("low stock");
        let admin_t = vec![EventAudienceTarget {
            audience_type: RuleAudienceType::AdminUser, receiver_id: "usr_ops".into(),
            role_key: Some("ops".into()), seller_id: None, email: Some("ops@shop.in".into()), phone: None,
        }];
        let already_low = evaluate_event_and_enqueue(&rt, &owner, &NotificationEventEnvelope {
            event_name: "inventory.updated".into(),
            pre_snapshot: json!({ "available": 4 }), post_snapshot: json!({ "available": 2 }),
            order_group_id: None, seller_targets: Vec::new(), buyer_target: None, admin_targets: admin_t.clone(),
            no_notification: false, dpdp_marketing_consented: false, locale_code: None, timezone: None,
        }, july_2230_ist + 10).await.expect("already low");
        assert!(already_low.items.is_empty(), "must NOT fire when already below threshold");

        let crossed = evaluate_event_and_enqueue(&rt, &owner, &NotificationEventEnvelope {
            event_name: "inventory.updated".into(),
            pre_snapshot: json!({ "available": 8 }), post_snapshot: json!({ "available": 3 }),
            order_group_id: None, seller_targets: Vec::new(), buyer_target: None, admin_targets: admin_t,
            no_notification: false, dpdp_marketing_consented: false, locale_code: None, timezone: None,
        }, july_2230_ist + 20).await.expect("threshold crossed");
        assert_eq!(crossed.items.len(), 1);

        // 3. Multi-seller OrderGroup dedup: Buyer gets 1 across events sharing order_group_id, while both sellers receive!
        upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(None, "OrderGroupBuyerOnce", "order.group.*", false, 20, false, true, None, None, RuleAudienceType::Buyer, vec![OrchestratorChannel::Email], "order_confirmed", "transactional", 0, true),
            july_2230_ist + 30,
        ).await.expect("buyer og rule");
        upsert_notification_rule(
            &store_db, &sink, &owner,
            rule_input(None, "OrderGroupEachSeller", "order.group.*", false, 21, true, true, None, None, RuleAudienceType::Seller, vec![OrchestratorChannel::SellerFeed], "seller_new_order", "seller_orders", 0, false),
            july_2230_ist + 31,
        ).await.expect("seller og rule");

        let og_env = NotificationEventEnvelope {
            event_name: "order.group.created".into(),
            pre_snapshot: json!({}), post_snapshot: json!({ "order_number": "OG-500", "total_display": "INR 999" }),
            order_group_id: Some("og_500".into()),
            buyer_target: Some(EventAudienceTarget {
                audience_type: RuleAudienceType::Buyer, receiver_id: buyer_cid.as_str().to_string(),
                role_key: None, seller_id: None, email: Some("buyer_og@example.com".into()), phone: None,
            }),
            seller_targets: vec![
                EventAudienceTarget { audience_type: RuleAudienceType::Seller, receiver_id: "seller_a".into(), role_key: None, seller_id: Some("seller_a".into()), email: None, phone: None },
                EventAudienceTarget { audience_type: RuleAudienceType::Seller, receiver_id: "seller_b".into(), role_key: None, seller_id: Some("seller_b".into()), email: None, phone: None },
            ],
            admin_targets: Vec::new(), no_notification: false, dpdp_marketing_consented: false, locale_code: None, timezone: None,
        };
        let og1 = evaluate_event_and_enqueue(&rt, &owner, &og_env, july_2230_ist + 40).await.expect("og1");
        assert_eq!(og1.items.len(), 3, "1 buyer email + 2 seller feeds");
        let mut og2_env = og_env.clone();
        og2_env.event_name = "order.group.updated".into();
        og2_env.seller_targets.clear();
        let og2 = evaluate_event_and_enqueue(&rt, &owner, &og2_env, july_2230_ist + 50).await.expect("og2");
        assert!(og2.items.is_empty(), "buyer duplicate order_group notification suppressed");

        // 4. Quiet hours promo deferred at 22:30 IST -> NOT drained at 08:00 IST -> drained at 09:05 IST!
        update_merchant_policy(
            &store_db, &sink, &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: None, byo_sms_enabled: None, byo_whatsapp_enabled: None,
                india_dlt_enabled: None, dlt_principal_entity_id: None, meta_whatsapp_24h_enforced: None,
                quiet_hours_enabled: Some(true), quiet_hours_start_min: Some(1260), quiet_hours_end_min: Some(540),
                store_timezone: Some("Asia/Kolkata".into()), multiseller_dedup_enabled: None, admin_failure_bell_enabled: None,
                attempt_platform_otp_enabled: None, attempt_store_email_sending_enabled: None,
                attempt_branded_sender_enabled: None, attempt_allow_platform_email_fallback: None,
            },
            july_2230_ist + 60,
        ).await.expect("quiet enabled");

        let promo = promo_item("promo-night", "a.l.i.c.e+promo@gmail.com", &buyer_cid);
        let q_res = create_notifications(&rt, &owner, &[promo], july_2230_ist + 100).await.expect("promo deferred");
        assert_eq!(q_res.items.first().expect("q0").status, NotificationJobStatus::DeferredQuiet);

        let eight_am_ist = july_2230_ist + (9 * 3600 + 1800) * 1000;
        assert!(drain_due_notification_jobs(&rt, &owner, None, 20, eight_am_ist).await.expect("early").is_empty());

        let nine_05_ist = july_2230_ist + (10 * 3600 + 2100) * 1000;
        let drained_morning = drain_due_notification_jobs(&rt, &owner, None, 20, nine_05_ist).await.expect("morning");
        assert_eq!(drained_morning.len(), 1);
        assert_eq!(drained_morning.first().expect("dm0").status, NotificationJobStatus::Sent);

        // 5. RFC 8058 One-Click Unsubscribe: GET rejected, POST opts out + emits NotificationConsentChanged
        let unsub_secret = SecretString::new("unsub_hmac_secret_1");
        let hdrs = build_list_unsubscribe_headers("https://storeos.in", &unsub_secret, &shop, "alice@gmail.com", OrchestratorChannel::Email, "marketing", nine_05_ist + 86_400_000).expect("hdrs");
        assert_eq!(hdrs.len(), 2);
        let tok = sign_unsubscribe_token(&unsub_secret, &shop, "alice@gmail.com", OrchestratorChannel::Email, "marketing", nine_05_ist + 86_400_000);
        upsert_notification_preference(&store_db, &sink, &owner, UpsertPreferenceInput {
            customer_id: Some(buyer_cid.clone()), target_recipient: "alice@gmail.com".into(),
            channel: OrchestratorChannel::Email, topic_key: "marketing".into(), opted_in: true,
            locale_code: Some("en-IN".into()), timezone: Some("Asia/Kolkata".into()),
        }, nine_05_ist + 100).await.expect("pref opt in");

        let get_err = handle_rfc8058_unsubscribe(&store_db, &sink, &owner, &unsub_secret, "GET", &tok, nine_05_ist + 200)
            .await.expect_err("GET must NOT unsubscribe");
        assert!(matches!(get_err, EngineError::Validation { code: "UNSUBSCRIBE_REQUIRES_POST", .. }));

        let post_ok = handle_rfc8058_unsubscribe(&store_db, &sink, &owner, &unsub_secret, "POST", &tok, nine_05_ist + 300)
            .await.expect("POST unsubscribes");
        assert!(!post_ok.opted_in);
        assert!(sink.events.borrow().iter().any(|e| matches!(e, DomainEvent::NotificationConsentChanged { opted_in: false, .. })));

        let blocked = create_notifications(&rt, &owner, &[promo_item("promo-after-unsub", "alice+spam@googlemail.com", &buyer_cid)], nine_05_ist + 400).await.expect("suppressed");
        assert_eq!(blocked.items.first().expect("bu0").status, NotificationJobStatus::Suppressed);
        assert_eq!(blocked.items.first().expect("bu0f").failure_code, Some(FailureCode::OptedOut));
    });
}
