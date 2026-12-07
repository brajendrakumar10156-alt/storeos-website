//! Task 7 TDD (RED->GREEN): Bell Feed Cursor+RBAC Skip-Without-Loss, Admin Digests
//! (RBAC Filtering & Inactivity Backoff), Buyer-Seller Relay (Inbox Disabled), & Pure-Rust Web Push.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateInAppInput, ListInAppQuery, RegisterPushSubscriptionInput,
    SetPlatformNotificationPolicyInput, UpsertDigestScheduleInput,
};
use crate::migrations::apply_migrations;
use crate::models::EmailDeliveryMode;
use crate::models_ops::{DigestCadence, DigestDataProvider, DigestMetricsSnapshot};
use crate::service::NotificationModuleService;
use crate::test_sqlite::{platform_ctx, test_master_key, RealSqliteStore, RecordingEventSink};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures::executor::block_on;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(feature = "web-push")]
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    BoxLocal, CustomerId, EngineError, InAppNotificationId, SecretString, ShopId, UserId,
};
use storeos_mailbox::migrations::apply_migrations as apply_mail_migrations;
use storeos_mailbox::{
    NotificationHttpTransport, NotificationProviderKind, PlatformSecretsMap, PreparedHttpDispatch,
};
use storeos_mod_common::testing::test_owner_ctx;

struct MockDigestProvider;

impl DigestDataProvider for MockDigestProvider {
    fn fetch_shop_digest_metrics<'a>(
        &'a self,
        _shop_id: &'a ShopId,
        _since_ms: i64,
        _until_ms: i64,
    ) -> BoxLocal<'a, DigestMetricsSnapshot> {
        Box::pin(async move {
            Ok(DigestMetricsSnapshot {
                orders_count: 42,
                gross_revenue_display: Some("INR 1,25,000".into()),
                pending_fulfillments: 7,
                open_disputes: 1,
                new_customers: 9,
                low_stock_skus: 3,
            })
        })
    }
}

#[derive(Default)]
struct PushAwareTransport {
    pub recorded: RefCell<Vec<PreparedHttpDispatch>>,
    pub push_status: RefCell<u16>,
}

impl NotificationHttpTransport for PushAwareTransport {
    fn execute_json<'a>(&'a self, req: PreparedHttpDispatch) -> BoxLocal<'a, (u16, Value)> {
        Box::pin(async move {
            let st = if req.url.contains("push.example.com") {
                let s = *self.push_status.borrow();
                if s == 0 { 201 } else { s }
            } else {
                200
            };
            self.recorded.borrow_mut().push(req);
            Ok((st, serde_json::json!({ "id": "msg_01" })))
        })
    }
}

fn admin_bell_item(category: &str, title: &str, body: &str, req_priv: &str, admin_only: bool) -> CreateInAppInput {
    CreateInAppInput {
        surface: "ADMIN".into(),
        recipient_user_id: None,
        recipient_seller_id: None,
        recipient_customer_id: None,
        category: category.into(),
        title: title.into(),
        body: body.into(),
        action_url: None,
        required_privileges: vec![req_priv.into()],
        admin_only,
        failure_group_key: None,
    }
}

#[test]
fn tdd_bell_cursor_rbac_admin_digests_relay_and_vapid_web_push() {
    block_on(async {
        let store_db = RealSqliteStore::new();
        let mail_db = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let transport = PushAwareTransport::default();
        let master = test_master_key();
        let now = 1_786_000_000_000_i64;
        apply_migrations(&store_db, now).await.expect("notif mig");
        apply_mail_migrations(&mail_db, now).await.expect("mail mig");

        let shop = ShopId::new();
        let owner = test_owner_ctx(shop.clone());
        let plat = platform_ctx(shop.clone());
        let plat_map = PlatformSecretsMap::from(BTreeMap::from([
            (NotificationProviderKind::Brevo, SecretString::new("brevo_plat")),
        ]));
        let rt = crate::service_dispatch::NotificationRuntimeContext {
            store_db: &store_db,
            mail_db: &mail_db,
            sink: &sink,
            transport: &transport,
            platform_secrets: &plat_map,
            master_seal_key: &master,
            ip_bucket: None,
        };

        NotificationModuleService::set_platform_policy(
            &store_db,
            &sink,
            &plat,
            SetPlatformNotificationPolicyInput {
                platform_otp_enabled: Some(true),
                store_email_sending_enabled: Some(true),
                branded_sender_enabled: Some(false),
                allow_platform_email_fallback: None,
                email_delivery_mode: Some(EmailDeliveryMode::PlatformManaged),
                platform_otp_daily_cap: None,
                otp_per_recipient_daily_limit: None,
                otp_per_ip_10m_limit: None,
                platform_email_priority: None,
                high_bounce_pause_threshold_bps: None,
            },
            now,
        )
        .await
        .expect("plat unlock");

        // 1. In-App Bell Cursor + RBAC filtering (skipping hidden rows without losing cursor) + Seller isolation
        let b1 = NotificationModuleService::create_in_app_notification(
            &store_db, &sink, &owner, admin_bell_item("ORDER", "Public 1", "First order", "notification:read", false), now + 100,
        ).await.expect("b1");
        let b2_hidden = NotificationModuleService::create_in_app_notification(
            &store_db, &sink, &owner, admin_bell_item("PAYOUT", "Secret Payout", "INR 5L payout", "billing:payouts", true), now + 200,
        ).await.expect("b2");
        let _b3_hidden = NotificationModuleService::create_in_app_notification(
            &store_db, &sink, &owner, admin_bell_item("ANALYTICS", "Revenue Alert", "Revenue", "analytics:read", false), now + 300,
        ).await.expect("b3");
        let b4 = NotificationModuleService::create_in_app_notification(
            &store_db, &sink, &owner, admin_bell_item("ORDER", "Public 4", "Latest order", "notification:read", false), now + 400,
        ).await.expect("b4");
        let _seller_feed = NotificationModuleService::create_in_app_notification(
            &store_db,
            &sink,
            &owner,
            CreateInAppInput {
                surface: "SELLER".into(),
                recipient_user_id: None,
                recipient_seller_id: Some("seller_only_a".into()),
                recipient_customer_id: None,
                category: "ORDER".into(),
                title: "Seller A Order".into(),
                body: "Pack item".into(),
                action_url: None,
                required_privileges: Vec::new(),
                admin_only: false,
                failure_group_key: None,
            },
            now + 450,
        )
        .await
        .expect("seller bell");

        let viewer_privs = vec!["notification:read".to_string()];
        let page1 = NotificationModuleService::list_in_app_notifications(
            &store_db,
            &owner,
            ListInAppQuery {
                surface: "ADMIN".into(),
                cursor_created_at_ms: None,
                cursor_id: None,
                limit: 1,
            },
            &viewer_privs,
            false,
            None,
        )
        .await
        .expect("page1");
        assert_eq!(page1.unread_count, 2);
        assert_eq!(page1.items.len(), 1);
        assert_eq!(page1.items.first().expect("p1_0").id, b4.id);
        let (c_ts, c_id) = page1.next_cursor.expect("cursor to page 2");

        let page2 = NotificationModuleService::list_in_app_notifications(
            &store_db,
            &owner,
            ListInAppQuery {
                surface: "ADMIN".into(),
                cursor_created_at_ms: Some(c_ts),
                cursor_id: Some(InAppNotificationId::parse(&c_id).expect("cid")),
                limit: 5,
            },
            &viewer_privs,
            false,
            None,
        )
        .await
        .expect("page2");
        assert_eq!(page2.items.len(), 1);
        assert_eq!(page2.items.first().expect("p2_0").id, b1.id);
        assert!(page2.next_cursor.is_none());

        // Unprivileged viewer cannot read/mark hidden admin item
        let hide_err = NotificationModuleService::mark_in_app_read(
            &store_db,
            &sink,
            &owner,
            &b2_hidden.id,
            &viewer_privs,
            false,
            now + 500,
        )
        .await
        .expect_err("forbidden mark read");
        assert!(matches!(hide_err, EngineError::Forbidden { .. }));

        // 2. Admin Digests: RBAC section filtering + inactivity auto-backoff + activity reset
        let staff_a = UserId::new();
        let staff_b = UserId::new();
        NotificationModuleService::upsert_digest_schedule(
            &store_db,
            &sink,
            &owner,
            &master,
            UpsertDigestScheduleInput {
                recipient_user_id: staff_a.clone(),
                recipient_email: "ops_staff@shop.in".into(),
                recipient_role_permissions: vec!["orders:read".into()],
                cadence: DigestCadence::Daily,
                timezone: "Asia/Kolkata".into(),
                is_enabled: true,
            },
            now,
        )
        .await
        .expect("digest a");
        NotificationModuleService::upsert_digest_schedule(
            &store_db,
            &sink,
            &owner,
            &master,
            UpsertDigestScheduleInput {
                recipient_user_id: staff_b.clone(),
                recipient_email: "finance@shop.in".into(),
                recipient_role_permissions: vec!["orders:read".into(), "analytics:read".into()],
                cadence: DigestCadence::Daily,
                timezone: "Asia/Kolkata".into(),
                is_enabled: true,
            },
            now - 20 * 86_400_000,
        )
        .await
        .expect("digest b stale");
        // Keep staff_a active, leave staff_b stale
        NotificationModuleService::record_digest_user_activity(&store_db, &owner, &staff_a, now + 86_400_000)
            .await
            .expect("active");

        let digest_jobs = NotificationModuleService::run_due_digests(
            &rt,
            &owner,
            &MockDigestProvider,
            14 * 86_400_000,
            now + 86_400_000 + 1000,
        )
        .await
        .expect("run digests");
        assert_eq!(digest_jobs.len(), 1, "only active staff A receives digest; stale staff B backed off");
        let last_mail_body = { transport.recorded.borrow().last().expect("digest req").body_json.to_string() };
        assert!(last_mail_body.contains("42"), "orders_count present for orders:read");
        assert!(!last_mail_body.contains("1,25,000"), "revenue scrubbed without analytics:read");

        // 3. Buyer-Seller Anonymized Relay (works while store_mail_policies.inbox_enabled = false!) + expiry silent drop
        let cust = CustomerId::new();
        let relay = NotificationModuleService::create_or_get_relay_channel(
            &store_db,
            &sink,
            &owner,
            &master,
            "ord_rel_1",
            "seller_rel_1",
            cust,
            "real_buyer@gmail.com",
            "real_seller@shop.in",
            7 * 86_400_000,
            now,
        )
        .await
        .expect("relay created");
        let rel_job = NotificationModuleService::relay_anonymized_message(
            &rt,
            &owner,
            &relay.id,
            "BUYER",
            "Question about size",
            "Can you ship Size M?",
            now + 1000,
        )
        .await
        .expect("relayed")
        .expect("job created");
        assert_eq!(rel_job.recipient_masked, "r***@shop.in");
        let sent_json = { transport.recorded.borrow().last().expect("relay req").body_json.to_string() };
        assert!(!sent_json.contains("real_buyer@gmail.com"), "real buyer email NEVER exposed to seller");
        assert!(sent_json.contains(&relay.buyer_alias_email));

        let expired_drop = NotificationModuleService::relay_anonymized_message(
            &rt,
            &owner,
            &relay.id,
            "BUYER",
            "Late ping",
            "After window closed",
            now + 8 * 86_400_000,
        )
        .await
        .expect("silent drop ok");
        assert!(expired_drop.is_none(), "expired relay MUST silently drop");

        // 4. Web Push Registration + Feature-Flagged Pure-Rust RFC 8291/8292 Push + 410 Auto-Deactivate
        let sub_secret = SecretString::new("dGhpc2lzMTZieXRlc2Fh");
        let endpoint = "https://push.example.com/wp/sub_1";
        #[cfg(feature = "web-push")]
        let (p256dh_b64, vapid_priv_b64) = {
            use p256::elliptic_curve::sec1::ToEncodedPoint;
            let ua_sk = p256::SecretKey::from_slice(&[7_u8; 32]).expect("ua key");
            let ua_pk = URL_SAFE_NO_PAD.encode(ua_sk.public_key().to_encoded_point(false).as_bytes());
            let vapid_b64 = URL_SAFE_NO_PAD.encode([9_u8; 32]);
            (ua_pk, vapid_b64)
        };
        #[cfg(not(feature = "web-push"))]
        let (p256dh_b64, vapid_priv_b64) = (URL_SAFE_NO_PAD.encode([4_u8; 65]), URL_SAFE_NO_PAD.encode([9_u8; 32]));

        let sub = NotificationModuleService::register_push_subscription(
            &store_db,
            &sink,
            &owner,
            &master,
            RegisterPushSubscriptionInput {
                subscriber_type: "ADMIN".into(),
                subscriber_id: "usr_push".into(),
                endpoint_url: endpoint.into(),
                p256dh_key: p256dh_b64,
                auth_secret: sub_secret,
                user_agent: Some("StoreOS-Test/1.0".into()),
            },
            now,
        )
        .await
        .expect("push registered");
        assert!(sub.is_active);

        #[cfg(feature = "web-push")]
        {
            let vapid_sec = SecretString::new(&vapid_priv_b64);
            let out_ok = NotificationModuleService::dispatch_web_push_for_subscriber(
                &rt,
                &owner,
                "ADMIN",
                "usr_push",
                "mailto:alerts@storeos.in",
                &vapid_sec,
                "Order Ready",
                "Secret Order #101",
                now + 500,
            )
            .await
            .expect("push ok");
            assert_eq!(out_ok.len(), 1);
            assert!(out_ok.first().expect("po0").delivered);
            let push_req = { transport.recorded.borrow().last().expect("push req").clone() };
            assert!(push_req.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("Authorization") && v.starts_with("vapid t=")));
            assert!(!push_req.body_json.to_string().contains("Secret Order #101"), "payload must be RFC 8291 encrypted");

            // 410 Gone automatically deactivates subscription!
            *transport.push_status.borrow_mut() = 410;
            let out_410 = NotificationModuleService::dispatch_web_push_for_subscriber(
                &rt,
                &owner,
                "ADMIN",
                "usr_push",
                "mailto:alerts@storeos.in",
                &vapid_sec,
                "Order Gone",
                "Bye",
                now + 600,
            )
            .await
            .expect("push 410 handled");
            assert_eq!(out_410.len(), 1);
            assert!(!out_410.first().expect("p410").delivered);
            let sub_row = store_db
                .query_one_opt("SELECT is_active, failure_count FROM push_subscriptions WHERE id = ?", vec![(&sub.id).into()])
                .await
                .expect("qsub")
                .expect("sub row");
            assert_eq!(sub_row.get("is_active").and_then(Value::as_i64), Some(0));
            assert_eq!(sub_row.get("failure_count").and_then(Value::as_i64), Some(1));
        }
        #[cfg(not(feature = "web-push"))]
        {
            let vapid_sec = SecretString::new(&vapid_priv_b64);
            let _ = NotificationModuleService::dispatch_web_push_for_subscriber(
                &rt, &owner, "ADMIN", "usr_push", "mailto:alerts@storeos.in", &vapid_sec, "Hi", "Body", now + 500,
            ).await;
        }
    });
}
