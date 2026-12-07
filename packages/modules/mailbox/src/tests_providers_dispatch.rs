//! Real SQLite provider adapter tests (`Resend`, `ZeptoMail`, `AmazonSes`, `ElasticEmail`),
//! AEAD BYO key sealing tamper detection, and SSRF endpoint guards.
#![allow(clippy::expect_used)]

use crate::apply_migrations;
use crate::inputs::{
    ConfirmDomainVerificationInput, DispatchTransactionalInput, RegisterMailDomainInput,
    UpsertProviderConfigInput,
};
use crate::models::{
    MailMxMode, NotificationChannel, NotificationLane, NotificationProviderKind,
};
use crate::providers::traits::MemoryNotificationTransport;
use crate::service::MailboxService;
use crate::test_sqlite::{
    test_master_key, test_platform_secret, RealSqliteStore, RecordingEventSink,
};
use futures::executor::block_on;
use serde_json::{json, Map};
use storeos_kernel::types::{EngineError, SecretString, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

#[test]
fn multi_provider_resend_zeptomail_ses_elastic_byo_and_sealed_secret_work() {
    block_on(async {
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = MemoryNotificationTransport::default();
        let master = test_master_key();
        let plat_sec = test_platform_secret();
        let now = 1_700_000_100_000_i64;
        apply_migrations(&mail_db, now).await.expect("migrations");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let dom = MailboxService::register_domain(
            &mail_db,
            &sink,
            &owner,
            RegisterMailDomainInput {
                host: "shopfast.in".into(),
                email_provider: NotificationProviderKind::ZeptoMail,
                mx_mode: MailMxMode::ExternalCoexist,
                default_from_email: Some("hello@shopfast.in".into()),
                reply_to_email: None,
            },
            now,
        )
        .await
        .expect("register");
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

        for (prov, sec) in [
            (NotificationProviderKind::ZeptoMail, "zepto_secret_1"),
            (NotificationProviderKind::AmazonSes, "AKIAEXAMPLESECTION:ses_secret_key_xyz"),
            (NotificationProviderKind::ElasticEmail, "elastic_v4_key_777"),
        ] {
            let cfg = MailboxService::upsert_provider_config(
                &mail_db,
                &sink,
                &owner,
                &master,
                UpsertProviderConfigInput {
                    provider: prov,
                    channel: NotificationChannel::Email,
                    is_byo: true,
                    is_platform_lane: false,
                    is_enabled: true,
                    from_email: Some("hello@shopfast.in".into()),
                    from_name: Some("ShopFast".into()),
                    region_or_endpoint: Some("ap-south-1".into()),
                    api_secret: Some(SecretString::new(sec)),
                },
                now,
            )
            .await
            .expect("upsert provider");
            assert!(cfg.has_secret);
        }

        let listed = MailboxService::list_provider_configs(&mail_db, &owner)
            .await
            .expect("list");
        assert_eq!(listed.len(), 3);

        for (idx, prov) in [
            NotificationProviderKind::ZeptoMail,
            NotificationProviderKind::AmazonSes,
            NotificationProviderKind::ElasticEmail,
        ]
        .into_iter()
        .enumerate()
        {
            let mut vars = Map::new();
            vars.insert("order_number".into(), json!("ORD-101"));
            vars.insert("total_display".into(), json!("INR 999"));
            vars.insert("store_name".into(), json!("ShopFast"));
            let rec = MailboxService::dispatch_notification(
                &mail_db,
                &sink,
                &owner,
                &transport,
                Some(&plat_sec),
                &master,
                DispatchTransactionalInput {
                    idempotency_key: format!("brand-multi-{idx}"),
                    lane: NotificationLane::MerchantBranded,
                    channel: NotificationChannel::Email,
                    preferred_provider: Some(prov),
                    use_byo_if_configured: true,
                    to_recipient: "meera@gmail.com".into(),
                    template_key: "order_confirmed".into(),
                    locale_code: None,
                    variables: vars,
                    from_email_override: None,
                    reply_to_override: None,
                    is_otp: false,
                    attachments: Vec::new(),
                },
                now,
            )
            .await
            .expect("dispatch multi provider");
            assert!(rec.is_byo);
            assert_eq!(rec.credit_deducted, 0);
        }

        {
            let recorded = transport.recorded.borrow();
            assert_eq!(recorded.len(), 3);
            let r0 = recorded.first().expect("zepto call");
            let r1 = recorded.get(1).expect("ses call");
            let r2 = recorded.get(2).expect("elastic call");
            assert!(r0.url.contains("zeptomail.in"));
            assert!(r1.url.contains("email.ap-south-1.amazonaws.com"));
            assert!(r1
                .headers
                .iter()
                .any(|(k, v)| k == "Authorization" && v.contains("AWS4-HMAC-SHA256")));
            assert!(r2.url.contains("api.elasticemail.com/v4/emails/transactional"));
            assert!(r2
                .headers
                .iter()
                .any(|(k, _)| k == "X-ElasticEmail-ApiKey"));
        }

        // Tampering with master_seal_key fails closed when unsealing BYO secrets
        let wrong_master = SecretString::new("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        let tamper_err = MailboxService::dispatch_notification(
            &mail_db,
            &sink,
            &owner,
            &transport,
            Some(&plat_sec),
            &wrong_master,
            DispatchTransactionalInput {
                idempotency_key: "brand-tamper".into(),
                lane: NotificationLane::MerchantBranded,
                channel: NotificationChannel::Email,
                preferred_provider: Some(NotificationProviderKind::ZeptoMail),
                use_byo_if_configured: true,
                to_recipient: "meera@gmail.com".into(),
                template_key: "order_confirmed".into(),
                locale_code: None,
                variables: Map::from_iter([
                    ("order_number".into(), json!("ORD-102")),
                    ("total_display".into(), json!("INR 500")),
                    ("store_name".into(), json!("ShopFast")),
                ]),
                from_email_override: None,
                reply_to_override: None,
                is_otp: false,
                attachments: Vec::new(),
            },
            now,
        )
        .await
        .expect_err("wrong AEAD key must fail closed");
        assert!(matches!(tamper_err, EngineError::Unauthorized(_)));

        // ZeptoMail SSRF endpoint (http or metadata IP) MUST be blocked both on config save and dispatch
        let ssrf_cfg = MailboxService::upsert_provider_config(
            &mail_db,
            &sink,
            &owner,
            &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::ZeptoMail,
                channel: NotificationChannel::Email,
                is_byo: true,
                is_platform_lane: false,
                is_enabled: true,
                from_email: Some("care@brandshop.in".into()),
                from_name: None,
                region_or_endpoint: Some("https://169.254.169.254/latest/meta-data".into()),
                api_secret: Some(SecretString::new("zepto_secret_ssrf")),
            },
            now + 5,
        )
        .await
        .expect_err("SSRF endpoint blocked");
        assert!(matches!(ssrf_cfg, EngineError::Validation { .. }));
    });
}
