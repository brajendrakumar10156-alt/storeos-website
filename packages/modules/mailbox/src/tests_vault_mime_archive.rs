#![allow(clippy::expect_used)]

use crate::blob_vault::{
    assert_private_mail_b2_config, build_worker_stream_path, fetch_and_unseal_mail_bundle,
};
use crate::inputs::{
    GrantInboxCreditsInput, IngestInboundEmailInput, SetPlatformInboxPolicyInput,
    UpdateThreadStatusInput,
};
use crate::models::{IngestOutcome, MailThreadStatus};
use crate::service::MailboxService;
use crate::test_sqlite::{
    platform_ctx, staff_restricted_ctx, test_bridge_secret, RealSqliteStore, RecordingEventSink,
};
use crate::{apply_migrations, MailBlobStore, MemoryMailBlobStore};
use futures::executor::block_on;
use storeos_file::B2S3Config;
use storeos_kernel::db::SqlStore;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn mime_xss_rfc2047_loop_blocker_reply_bridge_archive_and_xlsx_rbac_work() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let vault = MemoryMailBlobStore::default();
        let sink = RecordingEventSink::default();
        let bridge_sec = test_bridge_secret();
        let now = 1_700_000_000_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let staff_no_pii = staff_restricted_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());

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
        MailboxService::grant_inbox_credits(
            &mail_db,
            &sink,
            &plat,
            GrantInboxCreditsInput {
                credits_delta: 10,
                reason: "TEST_CREDITS".into(),
                reference_id: None,
            },
            now,
        )
        .await
        .expect("grant");

        let auto_raw = "From: mailer@gmail.com\r\nTo: support@shop.in\r\nAuto-Submitted: auto-replied\r\nSubject: Out of Office\r\n\r\nAway";
        let loop_res = MailboxService::ingest_inbound_email(
            &mail_db,
            &sink,
            &vault,
            &owner,
            IngestInboundEmailInput {
                raw_mime_rfc5322: Some(auto_raw.into()),
                from_email: None,
                to_email: None,
                subject: None,
                body_text: None,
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
        .expect("auto loop dropped");
        assert!(matches!(loop_res, IngestOutcome::AutoReplyLoopDropped { .. }));
        assert_eq!(
            MailboxService::get_mail_policy(&mail_db, &owner, now)
                .await
                .expect("policy")
                .inbox_credits,
            10
        );

        let mime_xss = "From: Buyer <ravi@gmail.com>\r\n\
            To: support@shop.in\r\n\
            Subject: =?UTF-8?Q?Return_#ORD-777_broken_item?=\r\n\
            Message-ID: <root-777@gmail.com>\r\n\
            Content-Type: text/html; charset=utf-8\r\n\r\n\
            <p>Help #ORD-777</p>&lt;script&gt;stealCookie()&lt;/script&gt;<img src=x onerror=\"pwn()\"><a href=\"&#106;avascript:alert(1)\">click</a>";
        let ok_res = MailboxService::ingest_inbound_email(
            &mail_db,
            &sink,
            &vault,
            &owner,
            IngestInboundEmailInput {
                raw_mime_rfc5322: Some(mime_xss.into()),
                from_email: None,
                to_email: None,
                subject: None,
                body_text: None,
                body_html: None,
                message_id_header: None,
                in_reply_to: None,
                references_header: None,
                auto_submitted_header: None,
                attachment_keys: Vec::new(),
                order_id_hint: None,
            },
            now - 100 * 86_400_000,
        )
        .await
        .expect("ingest mime");
        let thread = match ok_res {
            IngestOutcome::StoredInVault { thread, .. } => *thread,
            other => {
                assert!(matches!(other, IngestOutcome::StoredInVault { .. }));
                return;
            }
        };
        assert_eq!(thread.order_id.as_deref(), Some("ORD-777"));

        let hydrated = MailboxService::get_thread_messages_hydrated(
            &mail_db,
            &vault,
            &owner,
            &thread.id,
            now,
        )
        .await
        .expect("hydrated");
        let h0 = hydrated.first().expect("hydrated");
        let h_html = h0.body_html_sanitized.as_deref().unwrap_or("");
        assert!(!h_html.to_ascii_lowercase().contains("<script"));
        assert!(!h_html.to_ascii_lowercase().contains("javascript:"));
        assert!(!h_html.to_ascii_lowercase().contains("onerror"));

        let bridge_addr = MailboxService::compute_reply_bridge_address(
            &bridge_sec,
            &shop,
            &thread.id,
            "mail.storeos.in",
        )
        .expect("bridge");
        let verified_tid =
            MailboxService::verify_reply_bridge_address(&bridge_sec, &shop, &bridge_addr)
                .expect("valid bridge");
        assert_eq!(verified_tid, thread.id);
        let tampered_bridge = bridge_addr.replacen('.', ".f0000", 1);
        let tamper_err =
            MailboxService::verify_reply_bridge_address(&bridge_sec, &shop, &tampered_bridge)
                .expect_err("tampered bridge must fail");
        assert!(matches!(tamper_err, EngineError::Unauthorized(_)));

        let bad_b2 = B2S3Config {
            endpoint_host: "s3.us-west-004.backblazeb2.com".into(),
            region: "us-west-004".into(),
            bucket: "private-mail-vault".into(),
            backup_bucket: Some("private-mail-backup".into()),
            library_bucket: Some("private-mail-vault".into()),
            key_id: "k".into(),
            app_key: "s".into(),
            public_cdn_host: Some("cdn.example.com".into()),
            mirror_config: None,
            omit_flexible_checksums: false,
        };
        assert!(assert_private_mail_b2_config(&bad_b2).is_err());
        assert!(build_worker_stream_path(&shop, "tenants/other_shop/mailbox/messages/a.lz4").is_err());

        let bomb_key = format!("tenants/{}/mailbox/messages/bomb.lz4", shop.as_str());
        let mut fake_lz4 = (20_u32 * 1024 * 1024).to_le_bytes().to_vec();
        fake_lz4.extend_from_slice(&[0_u8; 16]);
        let bomb_sha = sha256_hex(&fake_lz4);
        vault.put_compressed(&bomb_key, &fake_lz4).await.expect("put bomb");
        let bomb_err = fetch_and_unseal_mail_bundle(&vault, &shop, &bomb_key, &bomb_sha)
            .await
            .expect_err("bomb blocked");
        assert!(matches!(
            bomb_err,
            EngineError::Validation {
                code: "MAIL_DECOMPRESSION_BOMB_BLOCKED",
                ..
            }
        ));

        let threads = MailboxService::list_threads(&mail_db, &owner, None, 20, now)
            .await
            .expect("list");
        let xlsx_owner = MailboxService::export_threads_xlsx(&owner, &threads).expect("owner xlsx");
        assert_eq!(xlsx_owner.get(..4), Some([0x50, 0x4B, 0x03, 0x04].as_slice()));
        let xlsx_staff =
            MailboxService::export_threads_xlsx(&staff_no_pii, &threads).expect("staff xlsx");
        assert_eq!(xlsx_staff.get(..4), Some([0x50, 0x4B, 0x03, 0x04].as_slice()));

        let _ = MailboxService::update_thread_status(
            &mail_db,
            &sink,
            &owner,
            UpdateThreadStatusInput {
                thread_id: thread.id.clone(),
                status: MailThreadStatus::Closed,
                assigned_staff_id: Some("staff_1".into()),
            },
            now - 100 * 86_400_000,
        )
        .await
        .expect("close old thread");
        let archived_cnt = MailboxService::archive_closed_threads_to_b2(
            &mail_db,
            &sink,
            &vault,
            &owner,
            now - 90 * 86_400_000,
            now,
        )
        .await
        .expect("archive");
        assert_eq!(archived_cnt, 1);

        let left_msgs = mail_db
            .query_all(
                "SELECT id FROM mail_messages WHERE shop_id = ?",
                vec![(&shop).into()],
            )
            .await
            .expect("count")
            .rows
            .len();
        assert_eq!(left_msgs, 0);
        assert!(vault
            .objects
            .borrow()
            .keys()
            .any(|k| k.contains("/mailbox/archives/")));
    });
}
