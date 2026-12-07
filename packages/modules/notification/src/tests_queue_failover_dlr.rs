//! Task 6 TDD (RED->GREEN): Ordered Multi-Provider Failover, Semian Breaker,
//! Aggregated Failure Bell, Out-of-Order DLR Rank Guard & Meta `131026` Fallback.
#![allow(clippy::expect_used)]

use crate::inputs::{SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput, UpsertProviderRouteInput};
use crate::migrations::apply_migrations;
use crate::models::{EmailDeliveryMode, OrchestratorChannel};
use crate::models_ops::{CreateNotificationItemInput, NotificationJobStatus};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use crate::service_policies::{set_platform_notification_policy, update_merchant_policy};
use crate::service_queue_dlr::{
    drain_due_notification_jobs, ingest_provider_dlr_webhook, upsert_provider_route,
};
use crate::test_sqlite::{platform_ctx, test_master_key, RealSqliteStore, RecordingEventSink};
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, RequestContext, SecretString, ShopId, SubscriptionState,
};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mailbox::{
    MailboxService, NotificationChannel, NotificationHttpTransport, NotificationProviderKind,
    PlatformSecretsMap, PreparedHttpDispatch, UpsertProviderConfigInput,
};
use storeos_mod_common::testing::test_owner_ctx;

#[derive(Default)]
struct FailoverScriptedTransport {
    pub recorded: RefCell<Vec<PreparedHttpDispatch>>,
    pub status_by_provider: RefCell<BTreeMap<NotificationProviderKind, u16>>,
}

impl NotificationHttpTransport for FailoverScriptedTransport {
    fn execute_json<'a>(&'a self, req: PreparedHttpDispatch) -> BoxLocal<'a, (u16, Value)> {
        Box::pin(async move {
            let status = *self
                .status_by_provider
                .borrow()
                .get(&req.provider)
                .unwrap_or(&200);
            let ext_id = format!("ext_{}", req.provider.as_str().to_ascii_lowercase());
            self.recorded.borrow_mut().push(req);
            Ok((status, json!({ "id": ext_id })))
        })
    }
}

fn webhook_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::WebhookVerifier {
            shop_id,
            provider: "RESEND".into(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("webhook ctx")
}

#[test]
fn tdd_failover_semian_breaker_failure_bell_dlr_monotonic_rank_and_wa_131026() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = FailoverScriptedTransport::default();
        let master = test_master_key();
        let now = 1_785_000_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let verifier = webhook_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_k")),
            (NotificationProviderKind::Resend, SecretString::new("resend_k")),
            (NotificationProviderKind::ZeptoMail, SecretString::new("zepto_k")),
        ]));
        let breaker = InMemorySemianBreaker::new(1, 300)
            .with_healthy_threshold(1)
            .with_max_entries(64);
        let rt = NotificationRuntimeContext {
            store_db: &store_db,
            mail_db: &mail_db,
            sink: &sink,
            transport: &transport,
            platform_secrets: &plat_map,
            master_seal_key: &master,
            ip_bucket: None,
        };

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
                platform_otp_daily_cap: Some(500),
                otp_per_recipient_daily_limit: None,
                otp_per_ip_10m_limit: None,
                platform_email_priority: None,
                high_bounce_pause_threshold_bps: Some(9000),
            },
            now,
        )
        .await
        .expect("plat unlock");

        // Configure ordered failover routes: Brevo (10) -> Resend (20) -> ZeptoMail (30)
        for (handle, prov, rank) in [
            ("brevo_primary", NotificationProviderKind::Brevo, 10_i64),
            ("resend_secondary", NotificationProviderKind::Resend, 20_i64),
            ("zepto_tertiary", NotificationProviderKind::ZeptoMail, 30_i64),
        ] {
            upsert_provider_route(
                &store_db,
                &sink,
                &plat,
                UpsertProviderRouteInput {
                    channel: OrchestratorChannel::Email,
                    provider_handle: handle.into(),
                    mailbox_provider: prov,
                    is_byo: false,
                    priority_rank: rank,
                    is_enabled: true,
                    rate_per_min_cap: 120,
                },
                now,
            )
            .await
            .expect("route");
        }

        // 1. Brevo returns 500 on initial dispatch -> parked FailedRetryable (keeping ephemeral OTP!)
        transport
            .status_by_provider
            .borrow_mut()
            .insert(NotificationProviderKind::Brevo, 500);
        let otp_job = CreateNotificationItemInput {
            idempotency_key: "failover-otp-1".into(),
            to_recipient: "buyer_fo@example.com".into(),
            channel: OrchestratorChannel::Email,
            template_key: "auth_login_otp".into(),
            locale_code: Some("en-IN".into()),
            timezone: Some("Asia/Kolkata".into()),
            data: Map::new(),
            ephemeral_secrets: BTreeMap::from([("otp_code".into(), SecretString::new("334455"))]),
            ephemeral_secrets_flag: true,
            trigger_type: None,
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
            client_ip_hash: Some("ip_fo".into()),
            bot_challenge_verified: false,
            from_email_override: None,
            from_name_override: None,
        };
        let r1 = create_notifications(&rt, &owner, &[otp_job], now).await.expect("r1");
        let job1 = r1.items.first().expect("j1");
        assert_eq!(job1.status, NotificationJobStatus::FailedRetryable);
        assert!(job1.has_ephemeral_secret);

        // Drain after 35s backoff -> Brevo still 500, fails over to Resend -> Sent & wiped!
        let drained = drain_due_notification_jobs(&rt, &owner, Some(&breaker), 20, now + 35_000)
            .await
            .expect("failover drain");
        assert_eq!(drained.len(), 1);
        let d0 = drained.first().expect("d0");
        assert_eq!(d0.status, NotificationJobStatus::Sent);
        assert!(!d0.has_ephemeral_secret);
        assert_eq!(d0.external_id.as_deref(), Some("ext_resend"));

        // 2. Aggregated Failure Bell when multiple permanent DeadLetters hit same failure_group_key
        transport
            .status_by_provider
            .borrow_mut()
            .insert(NotificationProviderKind::Resend, 422);
        let perm_items: Vec<CreateNotificationItemInput> = (1..=2)
            .map(|k| CreateNotificationItemInput {
                idempotency_key: format!("perm-err-{k}"),
                to_recipient: format!("perm{k}@example.com"),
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
                preferred_provider: Some(NotificationProviderKind::Resend),
                bridge_id: None,
                rule_id: None,
                original_notification_id: None,
                delay_until_ms: None,
                client_ip_hash: None,
                bot_challenge_verified: false,
                from_email_override: None,
                from_name_override: None,
            })
            .collect();
        create_notifications(&rt, &owner, &perm_items, now + 40_000).await.expect("perm");
        // Check failure bell grouped cleanly
        let bells = store_db
            .query_all(
                "SELECT occurrence_count FROM in_app_notifications WHERE shop_id = ? AND is_failure_group = 1",
                vec![(&shop).into()],
            )
            .await
            .expect("failure bells");
        assert_eq!(bells.rows.len(), 1);
        assert_eq!(bells.rows.first().and_then(|r| r.get("occurrence_count")).and_then(Value::as_i64), Some(2));

        // 3. Monotonic DLR Webhook rank guard: Delivered(4) MUST NOT regress on stale Sent(2)
        let wh_secret = SecretString::new("dlr_wh_sec_1");
        let deliv_payload = json!({
            "type": "email.delivered",
            "data": { "email_id": "ext_resend", "to": ["buyer_fo@example.com"] }
        });
        let raw_deliv = serde_json::to_vec(&deliv_payload).expect("json");
        let sig_deliv = compute_hmac_sha256_hex(wh_secret.expose_secret().as_bytes(), &raw_deliv)
            .expect("hmac deliv");
        let j_deliv = ingest_provider_dlr_webhook(
            &rt,
            &verifier,
            NotificationProviderKind::Resend,
            &deliv_payload,
            Some(&wh_secret),
            Some((&raw_deliv, &sig_deliv)),
            None,
            now + 50_000,
        )
        .await
        .expect("dlr delivered")
        .expect("found job");
        assert_eq!(j_deliv.status, NotificationJobStatus::Delivered);
        assert_eq!(j_deliv.delivery_rank, NotificationJobStatus::Delivered.delivery_rank());

        let sent_payload = json!({
            "type": "email.sent",
            "data": { "email_id": "ext_resend", "to": ["buyer_fo@example.com"] }
        });
        let raw_sent = serde_json::to_vec(&sent_payload).expect("json");
        let sig_sent = compute_hmac_sha256_hex(wh_secret.expose_secret().as_bytes(), &raw_sent)
            .expect("hmac sent");
        let j_stale = ingest_provider_dlr_webhook(
            &rt,
            &verifier,
            NotificationProviderKind::Resend,
            &sent_payload,
            Some(&wh_secret),
            Some((&raw_sent, &sig_sent)),
            None,
            now + 51_000,
        )
        .await
        .expect("stale ok")
        .expect("found");
        assert_eq!(j_stale.status, NotificationJobStatus::Delivered, "stale Sent(2) MUST NOT downgrade Delivered(4)");

        // 4. Meta WhatsApp 131026 webhook fallback -> automatically creates linked Email job!
        transport.status_by_provider.borrow_mut().clear();
        MailboxService::upsert_provider_config(
            &mail_db,
            &sink,
            &owner,
            &master,
            UpsertProviderConfigInput {
                provider: NotificationProviderKind::MetaWhatsapp,
                channel: NotificationChannel::Whatsapp,
                is_byo: true,
                is_platform_lane: false,
                is_enabled: true,
                from_email: None,
                from_name: None,
                region_or_endpoint: Some("998877665544".into()),
                api_secret: Some(SecretString::new("wa_tok_1")),
            },
            now + 60_000,
        )
        .await
        .expect("byo wa");
        // Send WA notification without 24h enforcement for test convenience
        let wa_job = CreateNotificationItemInput {
            idempotency_key: "wa-to-email-131026".into(),
            to_recipient: "+919876543210".into(),
            channel: OrchestratorChannel::Whatsapp,
            template_key: "order_confirmed".into(),
            locale_code: None,
            timezone: None,
            data: Map::from_iter([("order_number".into(), json!("ORD-131")), ("total_display".into(), json!("500"))]),
            ephemeral_secrets: BTreeMap::new(),
            ephemeral_secrets_flag: false,
            trigger_type: None,
            resource_type: None,
            resource_id: None,
            receiver_id: Some("cust_131".into()),
            order_group_id: None,
            seller_id: None,
            topic_key: "transactional".into(),
            is_marketing: false,
            is_otp: false,
            dpdp_marketing_consented: false,
            preferred_provider: Some(NotificationProviderKind::MetaWhatsapp),
            bridge_id: None,
            rule_id: None,
            original_notification_id: None,
            delay_until_ms: None,
            client_ip_hash: None,
            bot_challenge_verified: false,
            from_email_override: None,
            from_name_override: None,
        };
        // Enable merchant BYO WhatsApp self-serve toggle & ping 24h session window
        update_merchant_policy(
            &store_db,
            &sink,
            &owner,
            UpdateMerchantPolicyInput {
                email_delivery_mode: None,
                byo_sms_enabled: None,
                byo_whatsapp_enabled: Some(true),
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
            now + 60_050,
        )
        .await
        .expect("byo wa toggle");
        crate::service_bridges_templates::record_whatsapp_inbound_ping(&store_db, &shop, "+919876543210", now + 60_000)
            .await
            .expect("wa ping");
        let wa_res = create_notifications(&rt, &owner, &[wa_job], now + 60_100)
            .await
            .expect("wa sent");
        let wa_item = wa_res.items.first().expect("wa0");
        assert_eq!(wa_item.external_id.as_deref(), Some("ext_meta_whatsapp"));

        let meta_131026 = json!({
            "entry": [{
                "changes": [{
                    "value": {
                        "statuses": [{
                            "id": "ext_meta_whatsapp",
                            "recipient_id": "919876543210",
                            "status": "failed",
                            "errors": [{ "code": 131026, "title": "User is not registered on WhatsApp" }]
                        }]
                    }
                }]
            }]
        });
        let raw_wa = serde_json::to_vec(&meta_131026).expect("wa json");
        let sig_wa = format!(
            "sha256={}",
            compute_hmac_sha256_hex(wh_secret.expose_secret().as_bytes(), &raw_wa).expect("hmac wa")
        );
        let _ = ingest_provider_dlr_webhook(
            &rt,
            &verifier,
            NotificationProviderKind::MetaWhatsapp,
            &meta_131026,
            Some(&wh_secret),
            Some((&raw_wa, &sig_wa)),
            Some("fallback131@example.com"),
            now + 61_000,
        )
        .await
        .expect("wa 131026 fallback");
        let fb_jobs = store_db
            .query_all(
                "SELECT * FROM notification_jobs WHERE shop_id = ? AND original_notification_id = ?",
                vec![(&shop).into(), (&wa_item.id).into()],
            )
            .await
            .expect("fb jobs");
        assert_eq!(fb_jobs.rows.len(), 1);
    });
}
