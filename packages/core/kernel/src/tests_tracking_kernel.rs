//! TDD tests for R2 Kernel tracking primitives: 6 Typed IDs, `Actor::Rider`,
//! `LinearizableKey` namespaces, `mask_india_phone_display`, `rbac_filter` Rider/POD/terminal
//! redaction, and the 9 tracking/sync `DomainEvent` variants.

#![allow(clippy::expect_used)]

use crate::events::DomainEvent;
use crate::rbac::{
    enforce_permission, strip_restricted_fields, FieldFilterPolicy, CORE_POLICY_RESOURCES,
};
use crate::rbac_filter::redact_terminal_tracking_json;
use crate::security::sanitize::mask_india_phone_display;
use crate::types::{
    Actor, CurrencyCode, DeliveryTaskId, EngineError, FulfillmentId, GeofenceZoneId, GpsPingId,
    LinearizableKey, OrderGroupId, OrderId, Paise, PublishableKeyId, RequestContext, RiderId,
    RiderShiftId, ShopId, SubscriptionState, TrackingLinkId, UserId,
};
use serde_json::json;

#[test]
fn logistics_typed_ids_and_actor_rider_context_work() {
    let shop = ShopId::new();
    let other_shop = ShopId::new();
    let rider_id = RiderId::new();
    let _shift = RiderShiftId::new();
    let _task = DeliveryTaskId::new();
    let _zone = GeofenceZoneId::new();
    let _link = TrackingLinkId::new();
    let _ping = GpsPingId::new();

    let rider_actor = Actor::Rider {
        rider_id: rider_id.clone(),
        shop_id: shop.clone(),
        user_id: Some(UserId::new()),
        permissions: vec![],
    };
    assert_eq!(rider_actor.shop_id(), Some(&shop));
    assert!(!rider_actor.is_merchant_or_admin());
    assert!(!rider_actor.is_authenticated_customer());

    // Cross-tenant Rider actor MUST fail closed.
    assert!(matches!(
        RequestContext::try_new(
            other_shop,
            rider_actor.clone(),
            CurrencyCode::INR,
            SubscriptionState::Active
        ),
        Err(EngineError::Forbidden { .. })
    ));

    let ctx = RequestContext::try_new(
        shop,
        rider_actor,
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("same-shop rider ctx");
    assert!(matches!(
        ctx.require_admin_or_staff_write("delivery_task"),
        Err(EngineError::Forbidden { .. })
    ));
}

#[test]
fn tracking_linearizable_keys_have_exact_v2_prefixes() {
    let shop = ShopId::new();
    let task_id = DeliveryTaskId::new();
    let rider_id = RiderId::new();

    let keys = [
        (
            LinearizableKey::DeliveryTaskDispatch {
                shop_id: shop.clone(),
                task_id: task_id.clone(),
            },
            format!("storeos:v2:dtk:{shop}:{task_id}"),
        ),
        (
            LinearizableKey::RiderActiveClaim {
                shop_id: shop.clone(),
                rider_id: rider_id.clone(),
            },
            format!("storeos:v2:rdr:{shop}:{rider_id}"),
        ),
        (
            LinearizableKey::TrackingWebhookDedup {
                shop_id: shop.clone(),
                provider: "delhivery".to_string(),
                dedup_key: "hash123".to_string(),
            },
            format!("storeos:v2:twd:{shop}:delhivery:hash123"),
        ),
        (
            LinearizableKey::PhoneRelaySession {
                shop_id: shop.clone(),
                session_id: "sess01".to_string(),
            },
            format!("storeos:v2:phrel:{shop}:sess01"),
        ),
        (
            LinearizableKey::GpsPingRateLimit {
                shop_id: shop.clone(),
                rider_id: rider_id.clone(),
            },
            format!("storeos:v2:gpsrl:{shop}:{rider_id}"),
        ),
    ];

    for (key, expected) in keys {
        assert!(key.requires_linearizable_store());
        assert_eq!(key.to_scoped_key().expect("valid key").as_str(), expected);
    }

    let bad = LinearizableKey::TrackingWebhookDedup {
        shop_id: shop,
        provider: "bad:prov".to_string(),
        dedup_key: "ok".to_string(),
    };
    assert!(matches!(
        bad.to_scoped_key(),
        Err(EngineError::Validation { code: "INVALID_KEY_SEGMENT", .. })
    ));
}

#[test]
fn mask_india_phone_display_formats_or_fails_safe() {
    assert_eq!(mask_india_phone_display("+919876543210"), "+91-XXXXXX3210");
    assert_eq!(mask_india_phone_display("9876543210"), "+91-XXXXXX3210");
    assert_eq!(mask_india_phone_display("+91 98765-43210"), "+91-XXXXXX3210");
    assert_eq!(mask_india_phone_display("09876543210"), "+91-XXXXXX3210");
    assert_eq!(mask_india_phone_display("9876+543210"), "****");
    assert_eq!(mask_india_phone_display("12345"), "****");
    assert_eq!(mask_india_phone_display(""), "****");
    assert_eq!(mask_india_phone_display("not-a-phone"), "****");
}

#[test]
fn rider_and_public_rbac_filter_and_terminal_redaction_strip_sensitive_fields() {
    let shop = ShopId::new();
    let rider = Actor::Rider {
        rider_id: RiderId::new(),
        shop_id: shop.clone(),
        user_id: None,
        permissions: vec![],
    };

    let mut rider_payload = json!({
        "task_id": "dtk_1",
        "drop_pin": "560001",
        "supplier_cost_minor": 45000,
        "margin_minor": 12000,
        "freight_cost_minor": 5500,
        "seller_payout_minor": 39000,
        "utr_12digit": "123456789012",
        "rto_risk_score": 88,
        "billed_weight_grams": 1200,
        "weight_discrepancy_grams": 700,
        "open_box_otp_sha256": "abc123",
        "device_hmac_secret_sealed": "v2:1:2",
        "relay_bridge_token": "tok_secret",
        "tracking_token_hmac": "hmac_secret",
        "phone_sealed": "v2:phone",
        "email_sealed": "v2:email",
        "customer_email": "buyer@example.com",
        "customer_phone": "+919876543210",
        "internal_note": "vip"
    });
    strip_restricted_fields(&rider, &FieldFilterPolicy::default(), &[], &mut rider_payload);
    assert_eq!(rider_payload.get("task_id").and_then(|v| v.as_str()), Some("dtk_1"));
    for hidden in [
        "supplier_cost_minor",
        "margin_minor",
        "freight_cost_minor",
        "seller_payout_minor",
        "utr_12digit",
        "rto_risk_score",
        "billed_weight_grams",
        "weight_discrepancy_grams",
        "open_box_otp_sha256",
        "device_hmac_secret_sealed",
        "relay_bridge_token",
        "tracking_token_hmac",
        "phone_sealed",
        "email_sealed",
        "customer_email",
        "customer_phone",
        "internal_note",
    ] {
        assert!(rider_payload.get(hidden).is_none(), "expected {hidden} stripped for Rider");
    }

    let guest = Actor::PublishableStorefront {
        key_id: PublishableKeyId::new(),
        shop_id: shop,
        customer_id: None,
        sales_channel_id: None,
        origin: "https://shop.in".to_string(),
    };
    let mut public_payload = json!({
        "status": "OUT_FOR_DELIVERY",
        "rider_phone": "+919876543210",
        "driver_phone": "+919876543211",
        "updated_phone": "+919876543212",
        "updated_address_json": "{\"line1\":\"secret\"}",
        "receiver_name": "Aarav",
        "pod_photo_url": "https://cdn.example.com/pod.jpg",
        "pod_signature_ref": "sig_1",
        "pod_lat_e7": 129_716_000,
        "pod_lng_e7": 775_946_000,
        "lat_e7": 129_716_000,
        "lng_e7": 775_946_000,
        "last_lat_e7": 129_716_000,
        "last_lng_e7": 775_946_000,
        "billed_weight_grams": 1500,
        "courier_cost_minor": 6000,
        "seller_payout_minor": 50000,
        "weight_discrepancy_grams": 500,
        "rider_phone_masked": "+91-XXXXXX3210"
    });
    strip_restricted_fields(&guest, &FieldFilterPolicy::default(), &[], &mut public_payload);
    assert_eq!(
        public_payload.get("rider_phone_masked").and_then(|v| v.as_str()),
        Some("+91-XXXXXX3210")
    );
    for hidden in [
        "rider_phone",
        "driver_phone",
        "updated_phone",
        "updated_address_json",
        "receiver_name",
        "pod_photo_url",
        "pod_signature_ref",
        "pod_lat_e7",
        "pod_lng_e7",
        "lat_e7",
        "lng_e7",
        "last_lat_e7",
        "last_lng_e7",
        "billed_weight_grams",
        "courier_cost_minor",
        "seller_payout_minor",
        "weight_discrepancy_grams",
    ] {
        assert!(public_payload.get(hidden).is_none(), "expected {hidden} stripped for Public");
    }

    let mut active_json = json!({
        "last_lat_e7": 129_716_000,
        "last_lng_e7": 775_946_000,
        "pod_lat_e7": 129_716_001,
        "rider_phone": "+919876543210",
        "polyline": "encoded"
    });
    redact_terminal_tracking_json(&mut active_json, "OUT_FOR_DELIVERY");
    assert!(active_json.get("last_lat_e7").is_some());

    redact_terminal_tracking_json(&mut active_json, "DELIVERED");
    for k in ["last_lat_e7", "last_lng_e7", "pod_lat_e7", "rider_phone", "polyline"] {
        assert!(active_json.get(k).is_none(), "terminal redaction must strip {k}");
    }

    let mut rto_json = json!({ "last_lat_e7": 129_716_000, "rider_phone": "+919876543210" });
    redact_terminal_tracking_json(&mut rto_json, "RtoInitiated");
    assert!(rto_json.get("last_lat_e7").is_none());
    assert!(rto_json.get("rider_phone").is_none());
}

#[test]
fn core_policy_resources_and_tracking_domain_events_are_registered() {
    for res in [
        "rider",
        "rider_shift",
        "delivery_task",
        "geofence_zone",
        "tracking_link",
        "gps_ping",
        "scan_anomaly",
        "telephony_relay",
        "store_tracking",
        "store_telephony_relay",
    ] {
        assert!(
            CORE_POLICY_RESOURCES.contains(&res),
            "CORE_POLICY_RESOURCES missing {res}"
        );
    }

    let shop = ShopId::new();
    let rider_id = RiderId::new();
    let task_id = DeliveryTaskId::new();
    let fid = FulfillmentId::new();
    let oid = OrderId::new();
    let ogid = OrderGroupId::new();
    let zid = GeofenceZoneId::new();

    let events = [
        (
            DomainEvent::RtoEscalated {
                shop_id: shop.clone(),
                fulfillment_id: fid.clone(),
                order_id: Some(oid.clone()),
                attempt_no: 3,
                reason_code: "NDR_EXHAUSTED".to_string(),
            },
            "shipment.rto_escalated",
        ),
        (
            DomainEvent::ScanAnomalyDetected {
                shop_id: shop.clone(),
                fulfillment_id: fid.clone(),
                anomaly_kind: "REGRESSIVE_SCAN".to_string(),
                billed_weight_grams: Some(1200),
                chargeable_grams: Some(500),
            },
            "shipment.scan_anomaly",
        ),
        (
            DomainEvent::RvpQcRecorded {
                shop_id: shop.clone(),
                fulfillment_id: fid.clone(),
                qc_passed: false,
                qc_failure_reason: Some("WRONG_ITEM".to_string()),
            },
            "shipment.rvp_qc_recorded",
        ),
        (
            DomainEvent::RiderLocationUpdated {
                shop_id: shop.clone(),
                rider_id: rider_id.clone(),
                delivery_task_id: task_id.clone(),
                lat_e7: 129_716_000,
                lng_e7: 775_946_000,
                eta_secs: Some(420),
                recorded_at_ms: 1_700_000_000_000,
            },
            "tracking.rider_location_updated",
        ),
        (
            DomainEvent::DeliveryTaskAssigned {
                shop_id: shop.clone(),
                delivery_task_id: task_id.clone(),
                fulfillment_id: fid.clone(),
                order_id: Some(oid.clone()),
                rider_id: rider_id.clone(),
            },
            "tracking.task_assigned",
        ),
        (
            DomainEvent::DeliveryEtaUpdated {
                shop_id: shop.clone(),
                delivery_task_id: task_id.clone(),
                fulfillment_id: fid.clone(),
                eta_secs: 300,
                promised_arrival_ms: Some(1_700_000_900_000),
                sla_breached: false,
            },
            "tracking.eta_updated",
        ),
        (
            DomainEvent::GeofenceTriggered {
                shop_id: shop.clone(),
                zone_id: zid,
                rider_id,
                delivery_task_id: task_id.clone(),
                trigger_kind: "ENTER".to_string(),
            },
            "tracking.geofence_triggered",
        ),
        (
            DomainEvent::DeliveryPodCaptured {
                shop_id: shop.clone(),
                delivery_task_id: task_id,
                fulfillment_id: fid,
                order_id: Some(oid.clone()),
                otp_verified: true,
                has_photo: true,
            },
            "tracking.pod_captured",
        ),
        (
            DomainEvent::OrderCodSwappedToUpi {
                shop_id: shop.clone(),
                order_id: oid,
                order_group_id: Some(ogid),
                previous_cod_minor: Paise(149_900),
            },
            "order.cod_swapped_to_upi",
        ),
    ];

    for (ev, name) in events {
        assert_eq!(ev.shop_id(), &shop);
        assert_eq!(ev.event_name(), name);
    }

    // Verify storefront tracking & relay permission distinction (guest vs auth).
    let guest_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("guest ctx");
    assert!(enforce_permission(&guest_ctx, "store_tracking", "read").is_ok());
    assert!(enforce_permission(&guest_ctx, "store_telephony_relay", "create").is_err());

    let escalated_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::Rider {
            rider_id: RiderId::new(),
            shop_id: shop.clone(),
            user_id: None,
            permissions: vec!["*:*".to_string(), "order:cancel".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("escalated rider ctx");
    assert!(enforce_permission(&escalated_ctx, "delivery_task", "read").is_ok());
    assert!(enforce_permission(&escalated_ctx, "order", "cancel").is_err());

    let narrow_ctx = RequestContext::try_new(
        shop.clone(),
        Actor::Rider {
            rider_id: RiderId::new(),
            shop_id: shop,
            user_id: None,
            permissions: vec!["delivery_task:read".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("narrow rider ctx");
    assert!(enforce_permission(&narrow_ctx, "delivery_task", "read").is_ok());
    assert!(enforce_permission(&narrow_ctx, "delivery_task", "update").is_err());
}
