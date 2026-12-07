#![allow(clippy::expect_used)]

use crate::inputs::{
    ConfigureForwardingInput, ConfirmDomainVerificationInput, GrantInboxCreditsInput,
    IngestInboundEmailInput, RegisterMailDomainInput, ReplyThreadInput,
    SetPlatformInboxPolicyInput, UpsertProviderConfigInput,
};
use crate::models::{
    IngestOutcome, MailMxMode, NotificationChannel, NotificationProviderKind,
};
use crate::providers::traits::MemoryNotificationTransport;
use crate::service::MailboxService;
use crate::test_sqlite::{
    platform_ctx, test_bridge_secret, test_master_key, test_platform_secret, RealSqliteStore,
    RecordingEventSink,
};
use crate::{apply_migrations, MemoryMailBlobStore};
use futures::executor::block_on;
use storeos_kernel::types::{SecretString, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn platform_gated_inbox_credit_metering_4096_floor_and_byo_bypass_work() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let vault = MemoryMailBlobStore::default();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let plat_sec = test_platform_secret();
        let bridge_sec = test_bridge_secret();
        let now = 1_700_000_000_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());

        let dom = MailboxService::register_domain(
            &mail_db,
            &sink,
            &owner,
            RegisterMailDomainInput {
                host: "craftstore.in".into(),
                email_provider: NotificationProviderKind::Resend,
                mx_mode: MailMxMode::ResendInbound,
                default_from_email: Some("support@craftstore.in".into()),
                reply_to_email: None,
            },
            now,
        )
        .await
        .expect("dom");
        MailboxService::confirm_domain_verification(
            &mail_db,
            &sink,
            &owner,
            ConfirmDomainVerificationInput {
                domain_id: dom.id,
                verify_website: false,
                verify_email: true,
                external_domain_id: None,
                dkim_value_override: None,
                observed_txt_records: vec![dom.website_txt_value.clone()],
            },
            now,
        )
        .await
        .expect("verify");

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
                from_email: Some("support@craftstore.in".into()),
                from_name: Some("CraftStore".into()),
                region_or_endpoint: None,
                api_secret: Some(SecretString::new("re_byo_secret_abc")),
            },
            now,
        )
        .await
        .expect("byo");

        // Platform Admin flips inbox switch ON and grants 5 credits
        let enabled = MailboxService::set_platform_inbox_policy(
            &mail_db,
            &sink,
            &plat,
            SetPlatformInboxPolicyInput {
                inbox_enabled: true,
                mail_pool_slot: Some("MAIL_POOL_PAID_02".into()),
                storage_quota_bytes: Some(10 * 1024 * 1024),
                min_msg_charge_bytes: Some(4096),
                max_stored_messages: Some(1000),
                otp_daily_limit: Some(500),
            },
            now,
        )
        .await
        .expect("enable inbox");
        assert!(enabled.inbox_enabled);
        assert_eq!(enabled.mail_pool_slot, "MAIL_POOL_PAID_02");

        let funded = MailboxService::grant_inbox_credits(
            &mail_db,
            &sink,
            &plat,
            GrantInboxCreditsInput {
                credits_delta: 5,
                reason: "TOPUP_PACK_5".into(),
                reference_id: Some("pay_topup_01".into()),
            },
            now,
        )
        .await
        .expect("grant credits");
        assert_eq!(funded.inbox_credits, 5);

        // Tiny customer inbound message still bills 4096 B fair-use floor & deducts 1 credit
        let attach_key = format!("tenants/{}/mailbox/attachments/inv.pdf", shop.as_str());
        let ingested = MailboxService::ingest_inbound_email(
            &mail_db,
            &sink,
            &vault,
            &owner,
            IngestInboundEmailInput {
                raw_mime_rfc5322: None,
                from_email: Some("priya@gmail.com".into()),
                to_email: Some("support@craftstore.in".into()),
                subject: Some("Order #ORD-9918 delayed?".into()),
                body_text: Some("Tiny ping".into()),
                body_html: Some("<p>Tiny ping</p><script>alert(1)</script>".into()),
                message_id_header: Some("msg-1@gmail.com".into()),
                in_reply_to: None,
                references_header: None,
                auto_submitted_header: None,
                attachment_keys: vec![attach_key],
                order_id_hint: None,
            },
            now,
        )
        .await
        .expect("ingested");
        let (thread, msg, credit_deducted, charged_bytes) = match ingested {
            IngestOutcome::StoredInVault {
                thread,
                message,
                credit_deducted,
                charged_b2_bytes,
            } => (*thread, *message, credit_deducted, charged_b2_bytes),
            other => {
                assert!(matches!(other, IngestOutcome::StoredInVault { .. }));
                return;
            }
        };
        assert_eq!(credit_deducted, 1);
        assert_eq!(charged_bytes, 4096);
        assert_eq!(thread.order_id.as_deref(), Some("ORD-9918"));
        assert!(msg.body_b2_key.starts_with(&format!("tenants/{}/mailbox/messages/", shop.as_str())));

        // Hydrated read unseals LZ4 B2 bundle, confirms sanitized HTML + private Worker stream path
        let hydrated = MailboxService::get_thread_messages_hydrated(
            &mail_db,
            &vault,
            &owner,
            &thread.id,
            now,
        )
        .await
        .expect("hydrate");
        assert_eq!(hydrated.len(), 1);
        let h0 = hydrated.first().expect("hydrated msg");
        assert_eq!(
            h0.attachment_stream_paths.first().map(String::as_str),
            Some(format!("/admin/v1/mailbox/attachments/tenants/{}/mailbox/attachments/inv.pdf", shop.as_str()).as_str())
        );
        let html_clean = h0.body_html_sanitized.as_deref().unwrap_or("");
        assert!(!html_clean.to_ascii_lowercase().contains("<script"));

        // Reply via BYO Resend deducts 0 credits (`inbox_credits` stays 4)
        let byo_reply = MailboxService::reply_to_thread(
            &mail_db,
            &sink,
            &vault,
            &transport,
            Some(&plat_sec),
            &master,
            &bridge_sec,
            &owner,
            ReplyThreadInput {
                thread_id: thread.id.clone(),
                from_alias_email: "support@craftstore.in".into(),
                body_text: "Dispatched via Delhivery!".into(),
                body_html: None,
                attachment_keys: Vec::new(),
                use_byo_provider: true,
                provider_id: None,
                reply_bridge_domain: Some("mail.storeos.in".into()),
            },
            now + 1000,
        )
        .await
        .expect("byo reply");
        assert!(matches!(
            byo_reply,
            IngestOutcome::StoredInVault {
                credit_deducted: 0,
                ..
            }
        ));
        let p_after_byo = MailboxService::get_mail_policy(&mail_db, &owner, now + 1000)
            .await
            .expect("policy");
        assert_eq!(p_after_byo.inbox_credits, 4);

        // Reply via Platform provider deducts 1 credit (`inbox_credits` becomes 3)
        let plat_reply = MailboxService::reply_to_thread(
            &mail_db,
            &sink,
            &vault,
            &transport,
            Some(&plat_sec),
            &master,
            &bridge_sec,
            &owner,
            ReplyThreadInput {
                thread_id: thread.id,
                from_alias_email: "support@craftstore.in".into(),
                body_text: "Tracking link sent!".into(),
                body_html: None,
                attachment_keys: Vec::new(),
                use_byo_provider: false,
                provider_id: None,
                reply_bridge_domain: None,
            },
            now + 2000,
        )
        .await
        .expect("plat reply");
        assert!(matches!(
            plat_reply,
            IngestOutcome::StoredInVault {
                credit_deducted: 1,
                ..
            }
        ));
        let p_final = MailboxService::get_mail_policy(&mail_db, &owner, now + 2000)
            .await
            .expect("policy");
        assert_eq!(p_final.inbox_credits, 3);
    });
}

#[test]
fn exhausted_credits_fallback_to_forwarding_with_zero_vault_write() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let vault = MemoryMailBlobStore::default();
        let sink = RecordingEventSink::default();
        let now = 1_700_000_000_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop);
        MailboxService::set_platform_inbox_policy(
            &mail_db,
            &sink,
            &plat,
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
        .expect("enable");
        MailboxService::configure_forwarding(
            &mail_db,
            &sink,
            &owner,
            ConfigureForwardingInput {
                forwarding_enabled: true,
                forwarding_fallback_on_exhausted: true,
                forwarding_target_email: Some("merchant.gmail@gmail.com".into()),
                mark_verified: true,
            },
            now,
        )
        .await
        .expect("forwarding fallback");

        let out = MailboxService::ingest_inbound_email(
            &mail_db,
            &sink,
            &vault,
            &owner,
            IngestInboundEmailInput {
                raw_mime_rfc5322: None,
                from_email: Some("cust@example.com".into()),
                to_email: Some("support@mail.storeos.in".into()),
                subject: Some("Need help".into()),
                body_text: Some("Body".into()),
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
        .expect("graceful forward fallback");
        assert_eq!(
            out,
            IngestOutcome::ForwardedFallback {
                forward_to_email: "merchant.gmail@gmail.com".to_string(),
                reason: "inbox_credits_exhausted".to_string(),
            }
        );
        assert!(vault.objects.borrow().is_empty());
    });
}
