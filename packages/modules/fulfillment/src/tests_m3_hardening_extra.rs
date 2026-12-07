//! Real SQLite (`rusqlite`) regression tests for M3 Iteration 2 remediation:
//! `submit_rvp_dispute` OCC rollback, multi-seller `issue_tracking_link` isolation,
//! and pre-commit `LinearizableLock` cleanup.
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations;
use crate::models::{CarrierMode, FulfillmentStatus};
use crate::models_inputs::{MarkFulfillmentTransitionInput, RegisterCarrierConfigInput};
use crate::models_tracking_v2::{RvpDisputeInput, RvpDisputeStatus};
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::test_sqlite::{
    owner_ctx, webhook_ctx, RaceSqlStore, RecordingEventSink, SqliteTestStore,
};
use crate::tests_m3_seller_isolation::sample_ful_input;
use crate::tracking_links::{IssueTrackingLinkInput, TrackingLinkService};
use crate::webhooks::TrackingWebhookProcessor;
use futures::executor::block_on;
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::locking::MemoryLockStore;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::tenant_dek::generate_sealed_tenant_dek;
use storeos_kernel::types::{BoxLocal, EngineError, OrderId, SecretString, SellerId, ShopId};

struct TransientReadFailStore {
    inner: SqliteTestStore,
    fail_sql_substr: &'static str,
    armed: Cell<bool>,
}

impl SqlStore for TransientReadFailStore {
    fn query_all<'a>(&'a self, sql: &'a str, params: Vec<SqlValue>) -> BoxLocal<'a, SqlQueryResult> {
        if self.armed.get() && sql.contains(self.fail_sql_substr) {
            self.armed.set(false);
            return Box::pin(async {
                Err(EngineError::Permanent("Simulated transient D1 read error".to_string()))
            });
        }
        self.inner.query_all(sql, params)
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<SqlValue>,
    ) -> BoxLocal<'a, Option<Map<String, Value>>> {
        if self.armed.get() && sql.contains(self.fail_sql_substr) {
            self.armed.set(false);
            return Box::pin(async {
                Err(EngineError::Permanent("Simulated transient D1 read error".to_string()))
            });
        }
        self.inner.query_one_opt(sql, params)
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        self.inner.exec_batch_atomic(stmts)
    }

    fn current_bookmark(&self) -> Option<String> {
        self.inner.current_bookmark()
    }
}

#[test]
fn submit_rvp_dispute_occ_conflict_aborts_outbox_and_event_publish() {
    let racer = RaceSqlStore::new(SqliteTestStore::new());
    block_on(apply_migrations(&racer.inner, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_rvp_dispute_occ_2026!!");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");
    let seller_a = SellerId::new();

    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &racer.inner,
        &owner,
        &kek,
        &dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "delhivery".into(),
            partner_sub_account_id: None,
            raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("sec_rvp_occ".into()),
            endpoint_url: None,
            priority_rank: 1,
            default_volumetric_divisor: 5000,
        },
        1_500,
    ))
    .expect("cfg");

    let rvp = block_on(FulfillmentLifecycleService::create_fulfillment(
        &racer.inner,
        &sink,
        &owner,
        sample_ful_input("delhivery", Some(seller_a.clone()), Some(OrderId::new()), true),
        2_000,
    ))
    .expect("rvp");
    let rvp_awb = rvp.awb_number.clone().expect("awb");
    let qc_body = serde_json::to_vec(&json!({
        "awb_number": rvp_awb,
        "status_code": "DELIVERED",
        "is_return": true,
        "qc_passed": false,
        "qc_failure_reason": "Wrong item returned",
        "event_time_ms": 2_500_000
    }))
    .expect("json");
    let qc_sig = compute_hmac_sha256_hex(b"sec_rvp_occ", &qc_body).expect("sig");
    block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook(
        &racer.inner,
        &sink,
        &wh_dlv,
        Some(&kek),
        Some(&dek),
        "delhivery",
        &qc_sig,
        2_500,
        &qc_body,
        2_500_000,
    ))
    .expect("rvp qc");

    let outbox_before = racer.inner.count_outbox(&shop);
    let events_before = sink.events.borrow().len();

    racer.arm_once(SqlStmt::new(
        "UPDATE fulfillments SET version = version + 1 WHERE shop_id = ? AND id = ?",
        vec![(&shop).into(), (&rvp.id).into()],
    ));
    let res = block_on(FulfillmentAnomalyService::submit_rvp_dispute(
        &racer,
        &sink,
        &owner,
        RvpDisputeInput {
            fulfillment_id: rvp.id.clone(),
            caller_seller_id: Some(seller_a.clone()),
            reason: "Unboxing video mismatch".into(),
            evidence_url: Some("https://cdn.storeos.invalid/vid.mp4".into()),
        },
        2_600_000,
    ));
    assert!(matches!(res, Err(EngineError::Conflict { .. })));
    assert_eq!(
        racer.inner.count_outbox(&shop),
        outbox_before,
        "OCC abort must roll back outbox_events insert"
    );
    assert_eq!(
        sink.events.borrow().len(),
        events_before,
        "OCC abort must not publish RvpQcRecorded"
    );

    let meta_after =
        block_on(FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(&racer.inner, &shop, &rvp.id))
            .expect("q")
            .expect("meta");
    assert_eq!(meta_after.rvp_dispute_status, RvpDisputeStatus::Open);

    let ok = block_on(FulfillmentAnomalyService::submit_rvp_dispute(
        &racer.inner,
        &sink,
        &owner,
        RvpDisputeInput {
            fulfillment_id: rvp.id,
            caller_seller_id: Some(seller_a),
            reason: "Unboxing video mismatch".into(),
            evidence_url: None,
        },
        2_610_000,
    ))
    .expect("retry ok");
    assert_eq!(ok.rvp_dispute_status, RvpDisputeStatus::Disputed);
}

#[test]
fn issue_tracking_link_multi_seller_group_isolation_and_lock_release_on_pre_commit_error() {
    let store = TransientReadFailStore {
        inner: SqliteTestStore::new(),
        fail_sql_substr: "FROM ndr_events",
        armed: Cell::new(false),
    };
    block_on(apply_migrations(&store.inner, 1_000)).expect("m");
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let wh_dlv = webhook_ctx(shop.clone(), "delhivery");
    let sink = RecordingEventSink::default();
    let kek = SecretString::new("master_kek_seller_lock_2026!!!!!");
    let dek = generate_sealed_tenant_dek(&kek, &shop).expect("dek");
    let seller_a = SellerId::new();
    let seller_b = SellerId::new();
    let oid_multi = OrderId::new();
    let secret = b"tracking_link_secret_m3_32bytes!";

    let mut in_a = sample_ful_input("delhivery", Some(seller_a.clone()), Some(oid_multi.clone()), false);
    in_a.order_group_id = Some("og_multi_seller".into());
    let mut in_b = sample_ful_input("delhivery", Some(seller_b.clone()), Some(oid_multi.clone()), false);
    in_b.order_group_id = Some("og_multi_seller".into());
    block_on(FulfillmentLifecycleService::create_fulfillment(&store.inner, &sink, &owner, in_a, 2_000))
        .expect("fa");
    block_on(FulfillmentLifecycleService::create_fulfillment(&store.inner, &sink, &owner, in_b, 2_010))
        .expect("fb");

    for caller in [&seller_a, &seller_b] {
        let err = block_on(TrackingLinkService::issue_tracking_link(
            &store.inner,
            &owner,
            secret,
            IssueTrackingLinkInput {
                order_id: oid_multi.clone(),
                order_group_id: Some("og_multi_seller".into()),
                fulfillment_id: None,
                caller_seller_id: Some(caller.clone()),
                ttl_secs: 600,
            },
            2_100,
        ));
        assert!(matches!(err, Err(EngineError::NotFound { .. })));
    }

    block_on(TrackingLinkService::issue_tracking_link(
        &store.inner,
        &owner,
        secret,
        IssueTrackingLinkInput {
            order_id: oid_multi,
            order_group_id: Some("og_multi_seller".into()),
            fulfillment_id: None,
            caller_seller_id: None,
            ttl_secs: 600,
        },
        2_150,
    ))
    .expect("admin group link");

    block_on(IndiaLogisticsOpsService::register_carrier_config(
        &store.inner,
        &owner,
        &kek,
        &dek,
        RegisterCarrierConfigInput {
            seller_id: None,
            mode: CarrierMode::Byo,
            provider_id: "delhivery".into(),
            partner_sub_account_id: None,
            raw_credentials_json: Some("{}".into()),
            raw_webhook_secret: Some("sec_lock_rel".into()),
            endpoint_url: None,
            priority_rank: 1,
            default_volumetric_divisor: 5000,
        },
        2_200,
    ))
    .expect("cfg");
    let f_ndr = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store.inner,
        &sink,
        &owner,
        sample_ful_input("delhivery", None, Some(OrderId::new()), false),
        2_300,
    ))
    .expect("f ndr");
    for st in [
        FulfillmentStatus::Picking,
        FulfillmentStatus::Packing,
        FulfillmentStatus::Packed,
        FulfillmentStatus::Manifested,
        FulfillmentStatus::PickedUp,
        FulfillmentStatus::OutForDelivery,
    ] {
        block_on(FulfillmentLifecycleService::transition_fulfillment(
            &store.inner,
            &sink,
            &owner,
            MarkFulfillmentTransitionInput {
                fulfillment_id: f_ndr.id.clone(),
                next_status: st,
                require_full_pack_before_ship: false,
                pod_signature_ref: None,
                pod_photo_url: None,
                pod_lat_e7: None,
                pod_lng_e7: None,
                delivery_otp_verified: false,
            },
            2_350,
        ))
        .expect("adv");
    }

    let body = serde_json::to_vec(&json!({
        "awb_number": f_ndr.awb_number.as_deref().expect("awb"),
        "status_code": "NDR",
        "status_label": "Door Locked",
        "event_time_ms": 3_000_000
    }))
    .expect("j");
    let sig = compute_hmac_sha256_hex(b"sec_lock_rel", &body).expect("sig");
    let headers = BTreeMap::from([
        ("X-Webhook-Signature".to_string(), format!("sha256={sig}")),
        ("X-Webhook-Timestamp".to_string(), "3000".to_string()),
    ]);
    let locks = MemoryLockStore::new();
    store.armed.set(true);

    let first = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook_with_headers(
        &store, &sink, Some(&locks), &wh_dlv, Some(&kek), Some(&dek),
        "delhivery", &headers, &body, 3_000_000,
    ));
    assert!(matches!(first, Err(EngineError::Permanent(_))));

    let retry = block_on(TrackingWebhookProcessor::ingest_verified_carrier_webhook_with_headers(
        &store, &sink, Some(&locks), &wh_dlv, Some(&kek), Some(&dek),
        "delhivery", &headers, &body, 3_000_000,
    ))
    .expect("retry after lock release must succeed");
    assert!(!retry.deduped_noop);
    assert!(retry.ndr_created);
}
