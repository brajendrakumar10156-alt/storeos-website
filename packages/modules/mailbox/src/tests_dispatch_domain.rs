#![allow(clippy::expect_used)]

use crate::inputs::{
    ConfigureForwardingInput, ConfirmDomainVerificationInput, DispatchTransactionalInput,
    GrantInboxCreditsInput, RegisterMailDomainInput, SetPlatformInboxPolicyInput,
    UpsertMailAliasInput,
};
use crate::models::{
    DnsVerificationStatus, IngestOutcome, MailMxMode, NotificationChannel, NotificationLane,
    NotificationProviderKind, NotificationStatus,
};
use crate::providers::traits::MemoryNotificationTransport;
use crate::service::MailboxService;
use crate::test_sqlite::{
    test_master_key, test_platform_secret, RealSqliteStore, RecordingEventSink,
};
use crate::{apply_migrations, MemoryMailBlobStore};
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn mail_db_pool_stays_physically_separated_from_commerce_db() {
    block_on(async {
        let commerce_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let now = 1_700_000_000_000_i64;

        storeos_store::apply_migrations(&commerce_db, now)
            .await
            .expect("commerce migrations");
        apply_migrations(&mail_db, now)
            .await
            .expect("mail migrations");

        let commerce_tables = commerce_db.table_names();
        let mail_tables = mail_db.table_names();
        assert!(commerce_tables.iter().any(|t| t == "stores"));
        assert!(!commerce_tables.iter().any(|t| t == "mail_threads"));
        assert!(mail_tables.iter().any(|t| t == "store_mail_policies"));
        assert!(mail_tables.iter().any(|t| t == "mail_threads"));
        assert!(!mail_tables.iter().any(|t| t == "stores"));
    });
}

#[test]
fn day1_otp_gst_invoice_domain_verify_and_forwarding_work_while_inbox_disabled() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let vault = MemoryMailBlobStore::default();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let plat_sec = test_platform_secret();
        let now = 1_700_000_000_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop_a = ShopId::new();
        let owner_a = test_owner_ctx(shop_a.clone());

        let policy = MailboxService::get_mail_policy(&mail_db, &owner_a, now)
            .await
            .expect("get policy");
        assert!(!policy.inbox_enabled);
        assert_eq!(policy.inbox_credits, 0);
        assert_eq!(policy.mail_pool_slot, "MAIL_POOL_001");

        // Merchant CANNOT self-enable Inbox or self-grant credits
        let self_enable_err = MailboxService::set_platform_inbox_policy(
            &mail_db,
            &sink,
            &owner_a,
            SetPlatformInboxPolicyInput {
                inbox_enabled: true,
                mail_pool_slot: None,
                storage_quota_bytes: None,
                min_msg_charge_bytes: None,
                max_stored_messages: None,
                otp_daily_limit: None,
            },
            now,
        )
        .await
        .expect_err("merchant must be rejected by guard_platform");
        assert!(matches!(self_enable_err, EngineError::Forbidden { .. }));

        let self_grant_err = MailboxService::grant_inbox_credits(
            &mail_db,
            &sink,
            &owner_a,
            GrantInboxCreditsInput {
                credits_delta: 500,
                reason: "hack".to_string(),
                reference_id: None,
            },
            now,
        )
        .await
        .expect_err("merchant cannot mint credits");
        assert!(matches!(self_grant_err, EngineError::Forbidden { .. }));

        // Lane 1: Platform OTP + GST Invoice succeed while inbox_enabled == false (0 credits spent)
        let mut otp_vars = Map::new();
        otp_vars.insert("store_name".into(), json!("Kala Crafts"));
        otp_vars.insert("otp_code".into(), json!("482910"));
        let otp_rec = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner_a,
            &transport,
            Some(&plat_sec),
            &master,
            DispatchTransactionalInput {
                idempotency_key: "otp-login-1".into(),
                lane: NotificationLane::PlatformTransactional,
                channel: NotificationChannel::Email,
                preferred_provider: Some(NotificationProviderKind::Resend),
                use_byo_if_configured: false,
                to_recipient: "aarav@gmail.com".into(),
                template_key: "auth_login_otp".into(),
                locale_code: None,
                variables: otp_vars,
                from_email_override: None,
                reply_to_override: None,
                is_otp: true,
                attachments: Vec::new(),
            },
            now,
        )
        .await
        .expect("platform OTP succeeds");
        assert_eq!(otp_rec.status, NotificationStatus::Success);
        assert_eq!(otp_rec.credit_deducted, 0);
        assert_eq!(otp_rec.to_masked, "a***@gmail.com");

        // Verify raw OTP never leaked into notifications table SQL
        let row = mail_db
            .query_one_opt(
                "SELECT * FROM notifications WHERE id = ?",
                vec![(&otp_rec.id).into()],
            )
            .await
            .expect("query notif")
            .expect("row present");
        let serialized_row = serde_json::to_string(&row).expect("json");
        assert!(!serialized_row.contains("482910"));
        assert!(!serialized_row.contains("aarav@gmail.com"));

        // Reserved platform domain (`spoof.storeos.in`) blocked cleanly by shared kernel host guard!
        let reserved_err = MailboxService::register_domain(
            &mail_db,
            &sink,
            &owner_a,
            RegisterMailDomainInput {
                host: "spoof.storeos.in".into(),
                email_provider: NotificationProviderKind::Resend,
                mx_mode: MailMxMode::ExternalCoexist,
                default_from_email: None,
                reply_to_email: None,
            },
            now,
        )
        .await
        .expect_err("reserved host rejected");
        assert!(matches!(
            reserved_err,
            EngineError::Validation { code: "RESERVED_PLATFORM_DOMAIN", .. }
        ));

        // Unified Custom Domain + Verification + Day-1 Gmail Forwarding ALL work while inbox_enabled == false
        let dom = MailboxService::register_domain(
            &mail_db,
            &sink,
            &owner_a,
            RegisterMailDomainInput {
                host: "kalacrafts.in".into(),
                email_provider: NotificationProviderKind::Resend,
                mx_mode: MailMxMode::ExternalCoexist,
                default_from_email: Some("orders@kalacrafts.in".into()),
                reply_to_email: Some("care@gmail.com".into()),
            },
            now,
        )
        .await
        .expect("register domain");

        // Self-verification without valid DNS TXT token proof MUST fail closed!
        let bad_proof = MailboxService::confirm_domain_verification(
            &mail_db,
            &sink,
            &owner_a,
            ConfirmDomainVerificationInput {
                domain_id: dom.id.clone(),
                verify_website: true,
                verify_email: true,
                external_domain_id: Some("res_dom_99".into()),
                dkim_value_override: Some("p=MIGfMA0...".into()),
                observed_txt_records: vec!["wrong-token".into()],
            },
            now,
        )
        .await
        .expect_err("self-confirm without matching TXT rejected");
        assert!(matches!(
            bad_proof,
            EngineError::Validation { code: "DOMAIN_DNS_PROOF_REQUIRED", .. }
        ));

        let dom_v = MailboxService::confirm_domain_verification(
            &mail_db,
            &sink,
            &owner_a,
            ConfirmDomainVerificationInput {
                domain_id: dom.id.clone(),
                verify_website: true,
                verify_email: true,
                external_domain_id: Some("res_dom_99".into()),
                dkim_value_override: Some("p=MIGfMA0...".into()),
                observed_txt_records: vec![dom.website_txt_value.clone()],
            },
            now,
        )
        .await
        .expect("verify domain");
        assert_eq!(dom_v.email_status, DnsVerificationStatus::Verified);
        assert_eq!(dom_v.website_status, DnsVerificationStatus::Verified);

        // Cross-tenant domain hijack blocked
        let shop_b = ShopId::new();
        let owner_b = test_owner_ctx(shop_b);
        let hijack_err = MailboxService::register_domain(
            &mail_db,
            &sink,
            &owner_b,
            RegisterMailDomainInput {
                host: "kalacrafts.in".into(),
                email_provider: NotificationProviderKind::Resend,
                mx_mode: MailMxMode::ExternalCoexist,
                default_from_email: None,
                reply_to_email: None,
            },
            now,
        )
        .await
        .expect_err("other shop cannot hijack verified domain");
        assert!(matches!(hijack_err, EngineError::Conflict { .. }));

        // Configure Gmail Forwarding Day 1 + Alias
        let _ = MailboxService::upsert_alias(
            &mail_db,
            &sink,
            &owner_a,
            UpsertMailAliasInput {
                alias_email: "support@kalacrafts.in".into(),
                display_name: "Kala Support".into(),
                domain_id: Some(dom_v.id),
                forward_to_email: Some("owner.kala@gmail.com".into()),
                auto_reply_text: None,
                is_enabled: true,
            },
            now,
        )
        .await
        .expect("alias saved");
        let _ = MailboxService::configure_forwarding(
            &mail_db,
            &sink,
            &owner_a,
            ConfigureForwardingInput {
                forwarding_enabled: true,
                forwarding_fallback_on_exhausted: true,
                forwarding_target_email: Some("owner.kala@gmail.com".into()),
                mark_verified: true,
            },
            now,
        )
        .await
        .expect("forwarding enabled");

        // Inbound with inbox_enabled == false + forwarding_enabled == true routes ForwardedFallback with 0 Vault writes!
        let outcome = MailboxService::ingest_inbound_email(
            &mail_db,
            &sink,
            &vault,
            &owner_a,
            crate::inputs::IngestInboundEmailInput {
                raw_mime_rfc5322: None,
                from_email: Some("buyer@yahoo.com".into()),
                to_email: Some("support@kalacrafts.in".into()),
                subject: Some("Order query".into()),
                body_text: Some("Hi!".into()),
                body_html: None,
                message_id_header: None,
                in_reply_to: None,
                references_header: None,
                auto_submitted_header: None,
                attachment_keys: Vec::new(),
                order_id_hint: None,
            },
            now,
        )
        .await
        .expect("forward only");
        assert!(matches!(outcome, IngestOutcome::ForwardedFallback { .. }));
        assert!(vault.objects.borrow().is_empty());

        // Reading CRM inbox threads MUST fail closed while inbox_enabled == false
        let list_err = MailboxService::list_threads(&mail_db, &owner_a, None, 20, now)
            .await
            .expect_err("inbox read fail closed");
        assert!(matches!(list_err, EngineError::Forbidden { .. }));
    });
}
