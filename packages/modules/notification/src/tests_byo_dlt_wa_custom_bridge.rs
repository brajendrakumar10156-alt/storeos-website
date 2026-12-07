#![allow(clippy::expect_used)]

use crate::engine_quiet_hours::{compute_quiet_hours_deferral, parse_timezone_offset_secs};
use crate::engine_rules_glob::{eval_transition_conditions, matches_event_glob_safe};
use crate::engine_sms_dlt::{
    analyze_sms_segments, truncate_graphemes_safe, validate_dlt_template_vars,
};
use crate::inputs::{RegisterCustomBridgeInput, UpsertDltOrWaTemplateInput};
use crate::migrations::apply_migrations;
use crate::models::{BridgePresetKind, OrchestratorChannel, TemplateApprovalStatus};
use crate::models_ops::SmsEncoding;
use crate::service_bridges_templates::{
    assert_whatsapp_window_or_template, record_whatsapp_inbound_ping, register_custom_bridge,
    upsert_dlt_or_wa_template,
};
use crate::test_sqlite::{test_master_key, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_kernel::types::{EngineError, SecretString, ShopId};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn tdd_sms_dlt_quiet_hours_rules_glob_wa_24h_and_custom_bridge() {
    // 1. GSM-7 (160/153 + 2-septet extended chars) vs Hindi Devanagari UCS-2 (70/67) & grapheme truncation
    let gsm1 = analyze_sms_segments("Your OTP is 482910. Valid for 5 minutes.");
    assert_eq!(gsm1.encoding, SmsEncoding::Gsm7);
    assert_eq!(gsm1.segments, 1);

    // 155 ASCII chars + 3 € symbols (3 * 2 = 6 septets) = 161 septets -> 2 GSM-7 segments!
    let ext_heavy = format!("{}{}", "A".repeat(155), "€€€");
    let gsm2 = analyze_sms_segments(&ext_heavy);
    assert_eq!(gsm2.encoding, SmsEncoding::Gsm7);
    assert_eq!(gsm2.segments, 2);

    // Hindi Devanagari triggers UCS-2 (70 single / 67 multi)
    let hindi_short = "नमस्ते ग्राहक, आपका ऑर्डर कन्फर्म हो गया है।";
    let ucs1 = analyze_sms_segments(hindi_short);
    assert_eq!(ucs1.encoding, SmsEncoding::Ucs2);
    assert_eq!(ucs1.segments, 1);
    let hindi_long = "नमस्ते ग्राहक! आपका ऑर्डर #1045 कन्फर्म हो गया है और आज शाम तक डिस्पैच किया जाएगा। धन्यवाद!";
    let ucs2 = analyze_sms_segments(hindi_long);
    assert_eq!(ucs2.encoding, SmsEncoding::Ucs2);
    assert_eq!(ucs2.segments, 2);
    // Grapheme-safe truncation never slices multi-codepoint emoji/matra
    let emoji_trunc = truncate_graphemes_safe("Hi🇮🇳👨‍👩‍👧‍👦Bye", 4);
    assert_eq!(emoji_trunc, "Hi🇮🇳👨‍👩‍👧‍👦");
    let hindi_trunc = truncate_graphemes_safe("नमस्ते", 2);
    assert_eq!(hindi_trunc, "नम");

    // 2. India DLT {#var#} 30-char limit & sender/PE ID validation
    let ok_vars = Map::from_iter([("var1".into(), json!("ORD-9921")), ("var2".into(), json!("482910"))]);
    assert!(validate_dlt_template_vars(
        "Dear customer, order {#var#} OTP is {#var#}. -STOROS",
        Some("110100001234"),
        Some("STOROS"),
        &ok_vars,
    )
    .is_ok());
    let long_vars = Map::from_iter([("var1".into(), json!("THIS_VARIABLE_EXCEEDS_THIRTY_CHARACTERS_DLT_LIMIT"))]);
    assert!(validate_dlt_template_vars(
        "Order {#var#} update",
        Some("110100001234"),
        Some("STOROS"),
        &long_vars,
    )
    .is_err());

    // 3. Pure-Rust Offline Quiet Hours (Asia/Kolkata 22:30 IST -> next morning 09:00 IST + America/New_York EDT/EST)
    // 2026-07-15T17:00:00Z == 2026-07-15 22:30:00 IST (+05:30)
    let july_2230_ist_ms = 1_784_134_800_000_i64;
    let deferred = compute_quiet_hours_deferral(july_2230_ist_ms, "Asia/Kolkata", true, 1260, 540, true)
        .expect("quiet calc");
    // 10.5 hours later = 2026-07-16 09:00:00 IST (03:30:00Z)
    assert_eq!(deferred, Some(july_2230_ist_ms + (10 * 3600 + 1800) * 1000));
    // Transactional/OTP ignores quiet hours
    assert_eq!(
        compute_quiet_hours_deferral(july_2230_ist_ms, "Asia/Kolkata", true, 1260, 540, false)
            .expect("non-promo"),
        None
    );
    // America/New_York summer EDT (-04:00) vs winter EST (-05:00)
    assert_eq!(parse_timezone_offset_secs("America/New_York", july_2230_ist_ms).expect("edt"), -4 * 3600);
    let jan_15_ms = 1_768_478_400_000_i64; // 2026-01-15T12:00:00Z
    assert_eq!(parse_timezone_offset_secs("America/New_York", jan_15_ms).expect("est"), -5 * 3600);

    // 4. Glob firewall + transition condition evaluator
    assert!(!matches_event_glob_safe("*", "auth.password_reset", true));
    assert!(matches_event_glob_safe("auth.password_reset", "auth.password_reset", true));
    assert!(matches_event_glob_safe("order.*", "order.placed", false));
    assert!(eval_transition_conditions(
        Some(r#"{"path":"inventory.available","op":"gt","value":5}"#),
        Some(r#"{"path":"inventory.available","op":"lte","value":5}"#),
        &json!({"inventory":{"available":8}}),
        &json!({"inventory":{"available":3}}),
    )
    .expect("threshold crossed"));

    // 5. Real SQLite CustomChannelBridge (Apps Script + SSRF) & Meta WA 24h Window
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let master = test_master_key();
        let now = 1_700_002_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());

        // SSRF blocked when registering bridge
        let ssrf_err = register_custom_bridge(
            &store_db,
            &mail_db,
            &sink,
            &owner,
            &master,
            RegisterCustomBridgeInput {
                name: "bad".into(),
                preset_kind: BridgePresetKind::GenericWebhook,
                channel: OrchestratorChannel::Webhook,
                endpoint_url: "https://169.254.169.254/latest/meta-data".into(),
                auth_token: SecretString::new("sec_1"),
                auth_header_name: None,
                hmac_header_name: None,
                body_auth_token_field: None,
                custom_headers: Vec::new(),
                payload_template: None,
                dlt_pe_id: None,
                dlt_sender_id: None,
                dlt_template_id: None,
                is_enabled: true,
            },
            now,
        )
        .await
        .expect_err("SSRF blocked");
        assert!(matches!(ssrf_err, EngineError::Validation { .. }));

        // Google Apps Script registered & synced cleanly to mailbox BYO
        let bridge = register_custom_bridge(
            &store_db,
            &mail_db,
            &sink,
            &owner,
            &master,
            RegisterCustomBridgeInput {
                name: "AppsScript Free Email".into(),
                preset_kind: BridgePresetKind::GoogleAppsScriptEmail,
                channel: OrchestratorChannel::Email,
                endpoint_url: "https://script.google.com/macros/s/AKfycbxBridgeTest/exec".into(),
                auth_token: SecretString::new("gas_tok_1"),
                auth_header_name: None,
                hmac_header_name: Some("X-Bridge-Sig".into()),
                body_auth_token_field: Some("secret".into()),
                custom_headers: Vec::new(),
                payload_template: None,
                dlt_pe_id: None,
                dlt_sender_id: None,
                dlt_template_id: None,
                is_enabled: true,
            },
            now,
        )
        .await
        .expect("apps script registered");
        assert_eq!(bridge.preset_kind, BridgePresetKind::GoogleAppsScriptEmail);

        // Meta WA 24h inbound window + template enforcement
        let phone = "+919876543210";
        assert!(assert_whatsapp_window_or_template(&store_db, &shop, phone, "order_ok", true, now)
            .await
            .is_err());
        record_whatsapp_inbound_ping(&store_db, &shop, phone, now)
            .await
            .expect("wa ping");
        assert!(assert_whatsapp_window_or_template(&store_db, &shop, phone, "order_ok", true, now + 3_600_000)
            .await
            .is_ok());

        // Expired window (> 24h) + PENDING WA template MUST remain blocked until APPROVED
        upsert_dlt_or_wa_template(
            &store_db,
            &sink,
            &owner,
            UpsertDltOrWaTemplateInput {
                template_key: "order_pending_tpl".into(),
                locale_code: Some("en-IN".into()),
                channel: OrchestratorChannel::Whatsapp,
                pe_id: None,
                telemarketer_id: None,
                sender_id: None,
                dlt_template_id: None,
                dlt_category: None,
                body_text: "Pending {{1}}".into(),
                wa_template_name: Some("order_pending_v1".into()),
                wa_category: Some("UTILITY".into()),
                approval_status: TemplateApprovalStatus::Pending,
                variables_sample: Map::new(),
            },
            now,
        )
        .await
        .expect("pending wa tpl");
        let after_25h = now + 25 * 3_600 * 1000;
        assert!(assert_whatsapp_window_or_template(&store_db, &shop, phone, "order_pending_tpl", true, after_25h)
            .await
            .is_err());

        // Expired window (> 24h) requires APPROVED WA template
        upsert_dlt_or_wa_template(
            &store_db,
            &sink,
            &owner,
            UpsertDltOrWaTemplateInput {
                template_key: "order_ok".into(),
                locale_code: Some("en-IN".into()),
                channel: OrchestratorChannel::Whatsapp,
                pe_id: None,
                telemarketer_id: None,
                sender_id: None,
                dlt_template_id: None,
                dlt_category: None,
                body_text: "Order {{1}} confirmed".into(),
                wa_template_name: Some("order_ok_v1".into()),
                wa_category: Some("UTILITY".into()),
                approval_status: TemplateApprovalStatus::Approved,
                variables_sample: Map::new(),
            },
            now,
        )
        .await
        .expect("wa template upsert");
        let after_25h = now + 25 * 3_600 * 1000;
        let tpl = assert_whatsapp_window_or_template(&store_db, &shop, phone, "order_ok", true, after_25h)
            .await
            .expect("approved template covers outside 24h");
        assert!(tpl.is_some());
    });
}
