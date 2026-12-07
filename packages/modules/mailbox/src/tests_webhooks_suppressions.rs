#![allow(clippy::expect_used)]

use crate::inputs::{DispatchTransactionalInput, RecordWebhookAttemptInput, RegisterWebhookInput};
use crate::models::{
    NotificationChannel, NotificationLane, NotificationProviderKind, NotificationStatus,
};
use crate::providers::traits::MemoryNotificationTransport;
use crate::service::MailboxService;
use crate::test_sqlite::{
    platform_ctx, test_master_key, test_platform_secret, webhook_verifier_ctx, RealSqliteStore,
    RecordingEventSink,
};
use crate::apply_migrations;
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_kernel::types::{EngineError, SecretString, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn otp_cooldown_idempotency_bounce_suppression_and_webhooks_work() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        *transport.next_external_id.borrow_mut() = Some("resend_ext_555".to_string());
        let master = test_master_key();
        let plat_sec = test_platform_secret();
        let now = 1_700_000_200_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let verifier = webhook_verifier_ctx(shop.clone(), "resend");

        let otp_input = || DispatchTransactionalInput {
            idempotency_key: "otp-k1".into(),
            lane: NotificationLane::PlatformTransactional,
            channel: NotificationChannel::Email,
            preferred_provider: Some(NotificationProviderKind::Resend),
            use_byo_if_configured: false,
            to_recipient: "rohan@gmail.com".into(),
            template_key: "auth_login_otp".into(),
            locale_code: None,
            variables: Map::from_iter([
                ("store_name".into(), json!("DesiKart")),
                ("otp_code".into(), json!("991122")),
            ]),
            from_email_override: None,
            reply_to_override: None,
            is_otp: true,
            attachments: Vec::new(),
        };

        let first = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            Some(&plat_sec),
            &master,
            otp_input(),
            now,
        )
        .await
        .expect("first otp");
        let replay = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            Some(&plat_sec),
            &master,
            otp_input(),
            now + 5_000,
        )
        .await
        .expect("idempotent replay");
        assert_eq!(first.id, replay.id);
        assert_eq!(transport.recorded.borrow().len(), 1);

        let mut quick_again = otp_input();
        quick_again.idempotency_key = "otp-k2".into();
        let rl_err = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            Some(&plat_sec),
            &master,
            quick_again.clone(),
            now + 30_000,
        )
        .await
        .expect_err("60s OTP cooldown must block");
        assert!(matches!(rl_err, EngineError::RateLimited { .. }));

        let bounce_payload = json!({
            "type": "email.bounced",
            "data": {
                "email_id": "resend_ext_555",
                "to": ["rohan@gmail.com"],
                "bounce": { "message": "550 5.1.1 User Unknown" }
            }
        });
        let _ = MailboxService::process_provider_feedback_webhook(
            &mail_db,
            &sink,
            &verifier,
            NotificationProviderKind::Resend,
            &bounce_payload,
            None,
            None,
            now + 40_000,
        )
        .await
        .expect("webhook bounce processed");

        let sup_rec = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            Some(&plat_sec),
            &master,
            quick_again,
            now + 61_000,
        )
        .await
        .expect("suppressed");
        assert_eq!(sup_rec.status, NotificationStatus::Suppressed);
        assert_eq!(transport.recorded.borrow().len(), 1);

        let ssrf = MailboxService::register_webhook_endpoint(
            &mail_db,
            &sink,
            &owner,
            &master,
            RegisterWebhookInput {
                target_url: "https://127.0.0.1/hook".into(),
                event_globs: vec!["*".into()],
                signing_secret: SecretString::new("whsec_super_secret_1234"),
                is_enabled: true,
            },
            now,
        )
        .await
        .expect_err("SSRF blocked");
        assert!(matches!(ssrf, EngineError::Validation { .. }));

        let _ep = MailboxService::register_webhook_endpoint(
            &mail_db,
            &sink,
            &owner,
            &master,
            RegisterWebhookInput {
                target_url: "https://hooks.merchantcrm.example.com/events".into(),
                event_globs: vec!["order.*".into()],
                signing_secret: SecretString::new("whsec_super_secret_1234"),
                is_enabled: true,
            },
            now,
        )
        .await
        .expect("public https endpoint");
        let deliveries = MailboxService::queue_webhook_delivery(
            &mail_db,
            &sink,
            &platform_ctx(shop),
            &master,
            "order.placed",
            Map::from_iter([("order_id".into(), json!("ord_1"))]),
            now,
        )
        .await
        .expect("queued");
        assert_eq!(deliveries.len(), 1);
        let d0 = deliveries.first().expect("delivery");
        assert!(d0.signature_header.contains(",v1="));

        let mut last_status = String::new();
        for attempt in 0..6 {
            let d = MailboxService::record_webhook_attempt(
                &mail_db,
                &sink,
                &owner,
                RecordWebhookAttemptInput {
                    delivery_id: d0.id.clone(),
                    http_status: Some(502),
                    error_message: Some("Bad gateway".into()),
                },
                now + attempt * 1000,
            )
            .await
            .expect("attempt");
            last_status = d.status;
        }
        assert_eq!(last_status, "DEAD_LETTER");
    });
}
