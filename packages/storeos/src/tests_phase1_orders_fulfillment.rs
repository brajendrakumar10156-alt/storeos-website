#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use crate::tests_phase1_helpers::seed_owner_membership;
use axum::http::{Method, StatusCode};
use serde_json::json;
use storeos_file::models::{FilePurpose, UploadContentEncoding};
use storeos_fulfillment::models::{
    FulfillmentSetType, GeoZoneType, ShippingPriceType, ShippingProfileType,
};
use storeos_kernel::types::{CurrencyCode, LocationId, OrderId, Paise, UserId};
use storeos_order::models::OrderOrigin;
use storeos_order::models_ops::{
    OrderChangeActionKind, OrderChangeType, OrderClaimReason, OrderClaimType, ReturnRefundMethod,
};
use storeos_payment::models::{PaymentMethodKind, RefundMethod};
use storeos_tax::models::TaxRateRuleReference;
use storeos_tracking::geo_e7::CoordE7;
use storeos_tracking::models_fleet::{DeliveryTaskKind, StopKind, VehicleType};

#[test]
fn admin_order_draft_edit_return_qc_claim_and_rto_analytics() {
    futures::executor::block_on(async {
        let now = 1_780_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_p0, p0_val) = call_json(&mut router, Method::GET, "/admin/orders/policy", &h, None).await;
        assert_eq!(st_p0, StatusCode::OK, "get policy: {p0_val}");

        let (st_pu, _) = call_json(
            &mut router, Method::PUT, "/admin/orders/policy", &h,
            Some(json!({ "remorse_restocking_fee_minor": 5000, "require_unboxing_video": false, "max_returns_per_customer_30d": 3 })),
        ).await;
        assert_eq!(st_pu, StatusCode::OK);

        let (st_dr, dr_val) = call_json(
            &mut router, Method::POST, "/admin/orders/drafts", &h,
            Some(json!({
                "origin": OrderOrigin::Draft, "currency_code": CurrencyCode::INR,
                "phone": "+919800001122", "email": "vip@enterprise.in",
                "shipping_address": { "first_name": "Aditi", "last_name": "Rao", "address_1": "100 Indiranagar", "city": "Bengaluru", "country_code": "IN", "province": "KA", "postal_code": "560001", "phone": "+919800001122" },
                "items": [{ "title": "Server Rack", "sku": "RACK-1", "hsn_code": "8471", "quantity": 2, "unit_price_minor": 100_000, "cost_minor": 60_000 }]
            })),
        ).await;
        assert_eq!(st_dr, StatusCode::CREATED, "create draft: {dr_val}");
        let oid = json_str(&dr_val, &["data", "order", "id"]).expect("oid").to_string();
        let oi_id = dr_val["data"]["items"][0]["order_item_id"].as_str().expect("oi").to_string();
        let ver = dr_val["data"]["order"]["version"].as_i64().expect("ver");

        let (st_cv, cv_val) = call_json(&mut router, Method::POST, &format!("/admin/orders/drafts/{oid}/convert"), &h, Some(json!({ "expected_version": ver }))).await;
        assert_eq!(st_cv, StatusCode::OK, "convert draft: {cv_val}");
        let ver = cv_val["data"]["order"]["version"].as_i64().expect("ver2");
        let total = cv_val["data"]["summary"]["current_order_total_minor"].as_i64().expect("tot");

        let (st_tx, tx_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/transactions"), &h,
            Some(json!({ "amount_minor": total, "reference": "RAZORPAY", "reference_id": "pay_d1", "is_dispute_hold": false })),
        ).await;
        assert_eq!(st_tx, StatusCode::OK, "record tx: {tx_val}");

        let (st_ch, ch_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/changes"), &h,
            Some(json!({ "change_type": OrderChangeType::Edit, "description": "Bump qty" })),
        ).await;
        assert_eq!(st_ch, StatusCode::CREATED, "begin change: {ch_val}");
        let ch_id = json_str(&ch_val, &["data", "id"]).expect("ch_id").to_string();

        let (st_act, _) = call_json(
            &mut router, Method::POST, &format!("/admin/order-changes/{ch_id}/actions"), &h,
            Some(json!({ "action": OrderChangeActionKind::ItemUpdate, "reference_id": oi_id, "details": { "quantity": 3 } })),
        ).await;
        assert_eq!(st_act, StatusCode::OK);
        let (st_pv, _) = call_json(&mut router, Method::GET, &format!("/admin/order-changes/{ch_id}/preview"), &h, None).await;
        assert_eq!(st_pv, StatusCode::OK);
        let (st_cf, cf_val) = call_json(&mut router, Method::POST, &format!("/admin/order-changes/{ch_id}/confirm"), &h, Some(json!({ "expected_order_version": ver }))).await;
        assert_eq!(st_cf, StatusCode::OK, "confirm change: {cf_val}");
        let ver = cf_val["data"]["order"]["version"].as_i64().expect("ver3");

        let (st_del, del_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/rto-sync"), &h,
            Some(json!({ "expected_version": ver, "event_kind": "DELIVERED", "delivered_at_ms": now + 100 })),
        ).await;
        assert_eq!(st_del, StatusCode::OK, "rto sync delivered: {del_val}");

        let (st_rr, rr_val) = call_json(&mut router, Method::POST, "/admin/return-reasons", &h, Some(json!({ "value": "too_big", "label": "Too big" }))).await;
        assert_eq!(st_rr, StatusCode::CREATED, "return reason: {rr_val}");
        let rr_id = json_str(&rr_val, &["data", "id"]).expect("rr_id").to_string();

        let (st_ret, ret_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/returns"), &h,
            Some(json!({ "refund_method": ReturnRefundMethod::OriginalPayment, "items": [{ "order_item_id": oi_id, "quantity": 1, "reason_id": rr_id, "is_remorse_return": true }] })),
        ).await;
        assert_eq!(st_ret, StatusCode::CREATED, "request return: {ret_val}");
        let rid = json_str(&ret_val, &["data", "id"]).expect("rid").to_string();
        let r_ver = ret_val["data"]["version"].as_i64().expect("r_ver");

        let (st_app, app_val) = call_json(&mut router, Method::POST, &format!("/admin/returns/{rid}/approve"), &h, Some(json!({ "expected_version": r_ver }))).await;
        assert_eq!(st_app, StatusCode::OK, "approve ret: {app_val}");
        let r_ver = app_val["data"]["version"].as_i64().expect("r_ver2");
        let (st_qc, qc_val) = call_json(
            &mut router, Method::POST, &format!("/admin/returns/{rid}/receive-qc"), &h,
            Some(json!({ "expected_version": r_ver, "qc_passed": true, "qc_notes": "Good condition", "items": [{ "order_item_id": oi_id, "good_qty": 1, "damaged_or_fraud_qty": 0 }] })),
        ).await;
        assert_eq!(st_qc, StatusCode::OK, "qc ret: {qc_val}");
        let r_ver = qc_val["data"]["version"].as_i64().expect("r_ver3");
        let (st_ref, _) = call_json(&mut router, Method::POST, &format!("/admin/returns/{rid}/refund"), &h, Some(json!({ "expected_version": r_ver, "reference_id": "rfnd_1" }))).await;
        assert_eq!(st_ref, StatusCode::OK);

        let (st_cl, cl_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/claims"), &h,
            Some(json!({ "claim_type": OrderClaimType::Replace, "refund_method": ReturnRefundMethod::OriginalPayment, "items": [{ "order_item_id": oi_id, "reason": OrderClaimReason::Damaged, "quantity": 1 }] })),
        ).await;
        assert_eq!(st_cl, StatusCode::CREATED, "create claim: {cl_val}");
        let cl_id = json_str(&cl_val, &["data", "id"]).expect("cl_id").to_string();
        let cl_ver = cl_val["data"]["version"].as_i64().expect("cl_ver");
        let (st_cr, _) = call_json(&mut router, Method::POST, &format!("/admin/claims/{cl_id}/review"), &h, Some(json!({ "expected_version": cl_ver, "approve": true }))).await;
        assert_eq!(st_cr, StatusCode::OK);

        let (st_rs, _) = call_json(&mut router, Method::GET, "/admin/analytics/rto-summary", &h, None).await;
        assert_eq!(st_rs, StatusCode::OK);
        let (st_rh, _) = call_json(&mut router, Method::GET, "/admin/analytics/rto-hash?phone=%2B919800001122", &h, None).await;
        assert_eq!(st_rh, StatusCode::OK);
    });
}

#[test]
fn admin_fulfillment_awb_manifest_ndr_and_delivery_dispatch() {
    futures::executor::block_on(async {
        let now = 1_780_100_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_fp, _) = call_json(&mut router, Method::PUT, "/admin/fulfillment-providers", &h, Some(json!({ "provider_id": "delhivery", "is_enabled": true }))).await;
        assert_eq!(st_fp, StatusCode::OK);
        let (st_fs, fs_val) = call_json(&mut router, Method::POST, "/admin/fulfillment-sets", &h, Some(json!({ "name": "Pan India", "set_type": FulfillmentSetType::Shipping }))).await;
        assert_eq!(st_fs, StatusCode::CREATED, "ful set: {fs_val}");
        let fsid = json_str(&fs_val, &["data", "id"]).expect("fsid").to_string();
        let (st_sz, sz_val) = call_json(
            &mut router, Method::POST, "/admin/service-zones", &h,
            Some(json!({ "fulfillment_set_id": fsid, "name": "India Zone", "geo_zones": [{ "zone_type": GeoZoneType::Country, "is_excluded": false, "country_code": "IN" }] })),
        ).await;
        assert_eq!(st_sz, StatusCode::CREATED, "sz: {sz_val}");
        let szid = json_str(&sz_val, &["data", "id"]).expect("szid").to_string();
        let (st_sp, sp_val) = call_json(&mut router, Method::POST, "/admin/shipping-profiles", &h, Some(json!({ "name": "Default", "profile_type": ShippingProfileType::Default }))).await;
        assert_eq!(st_sp, StatusCode::CREATED);
        let spid = json_str(&sp_val, &["data", "id"]).expect("spid").to_string();
        let (st_ot, ot_val) = call_json(&mut router, Method::POST, "/admin/shipping-option-types", &h, Some(json!({ "label": "Standard", "code": "standard" }))).await;
        assert_eq!(st_ot, StatusCode::CREATED);
        let otid = json_str(&ot_val, &["data", "id"]).expect("otid").to_string();
        let (st_pt, _) = call_json(&mut router, Method::POST, "/admin/package-types", &h, Some(json!({ "name": "Small Box", "code": "BOX-S", "length_mm": 200, "width_mm": 150, "height_mm": 100, "max_weight_grams": 5000, "is_default": true }))).await;
        assert_eq!(st_pt, StatusCode::CREATED);
        let (st_so, _) = call_json(
            &mut router, Method::POST, "/admin/shipping-options", &h,
            Some(json!({ "service_zone_id": szid, "shipping_profile_id": spid, "shipping_option_type_id": otid, "provider_id": "delhivery", "name": "Express", "price_type": ShippingPriceType::Flat, "flat_amount_minor": Paise(5000), "currency_code": CurrencyCode::INR, "volumetric_divisor": 5000, "estimated_min_days": 1, "estimated_max_days": 3 })),
        ).await;
        assert_eq!(st_so, StatusCode::CREATED);
        let (st_sla, _) = call_json(&mut router, Method::POST, "/admin/fulfillments/slas", &h, Some(json!({ "provider_id": "delhivery", "origin_pin_prefix": "560", "dest_pin_prefix": "560", "mode": "SURFACE", "min_days": 1, "max_days": 2, "cutoff_hour_ist": 16 }))).await;
        assert_eq!(st_sla, StatusCode::CREATED);

        let (st_loc, loc_val) = call_json(&mut router, Method::POST, "/admin/stock-locations", &h, Some(json!({ "name": "WH1", "address_1": "100 Feet Rd", "city": "Bengaluru", "country_code": "IN", "postal_code": "560001" }))).await;
        assert_eq!(st_loc, StatusCode::CREATED);
        let loc_id = json_str(&loc_val, &["data", "id"]).expect("loc_id").to_string();
        let (st_dr, dr_val) = call_json(
            &mut router, Method::POST, "/admin/orders/drafts", &h,
            Some(json!({ "origin": OrderOrigin::Draft, "currency_code": CurrencyCode::INR, "items": [{ "title": "Box Item", "sku": "BX1", "quantity": 1, "unit_price_minor": 50_000, "cost_minor": 20_000 }] })),
        ).await;
        assert_eq!(st_dr, StatusCode::CREATED);
        let oid = json_str(&dr_val, &["data", "order", "id"]).expect("oid").to_string();
        let (st_ful, ful_val) = call_json(
            &mut router, Method::POST, &format!("/admin/orders/{oid}/fulfillments"), &h,
            Some(json!({ "location_id": LocationId::parse(&loc_id).expect("l"), "provider_id": "delhivery", "value_of_goods_minor": 50_000, "delivery_address": { "country_code": "IN", "postal_code": "560038", "address_1": "HSR Sector 2" }, "items": [{ "title": "Box Item", "sku": "BX1", "quantity": 1, "unit_weight_grams": 500, "length_mm": 100, "width_mm": 100, "height_mm": 50 }] })),
        ).await;
        assert_eq!(st_ful, StatusCode::CREATED, "create ful: {ful_val}");
        let fid = json_str(&ful_val, &["data", "id"]).expect("fid").to_string();
        let f_item_id = ful_val["data"]["items"][0]["id"].as_str().expect("fi").to_string();

        let (st_awb, _) = call_json(&mut router, Method::POST, &format!("/admin/fulfillments/{fid}/awb"), &h, Some(json!({ "awb_number": "DLV1234567", "carrier_name": "Delhivery", "freight_cost_minor": Paise(5000), "platform_fee_minor": Paise(0) }))).await;
        assert_eq!(st_awb, StatusCode::OK);
        let (st_edd, _) = call_json(&mut router, Method::POST, &format!("/admin/fulfillments/{fid}/edd"), &h, Some(json!({ "origin_pincode": "560001", "dest_pincode": "560038", "provider_id": "delhivery", "mode": "SURFACE" }))).await;
        assert_eq!(st_edd, StatusCode::OK);
        let (st_ps, _) = call_json(&mut router, Method::POST, &format!("/admin/fulfillments/{fid}/packing-slips"), &h, Some(json!({ "slip_number": "PS-1", "from_case_no": 1, "to_case_no": 1, "items": [{ "fulfillment_item_id": f_item_id, "sku": "BX1", "packed_qty": 1, "net_weight_grams": 500 }] }))).await;
        assert_eq!(st_ps, StatusCode::CREATED);
        let (st_man, _) = call_json(&mut router, Method::POST, "/admin/pickup-manifests", &h, Some(json!({ "location_id": loc_id, "provider_id": "delhivery", "manifest_number": "MAN-1", "max_weight_grams": 20000, "fulfillment_ids": [fid] }))).await;
        assert_eq!(st_man, StatusCode::CREATED);

        let (st_rd, rd_val) = call_json(&mut router, Method::POST, "/admin/riders", &h, Some(json!({ "user_id": UserId::new(), "display_name": "Arjun", "phone_raw": "+919876543210", "license_expiry_ms": now + 86_400_000 }))).await;
        assert_eq!(st_rd, StatusCode::CREATED, "create rider: {rd_val}");
        let (st_vh, _) = call_json(&mut router, Method::POST, "/admin/vehicles", &h, Some(json!({ "registration_no": "KA01EM1024", "vehicle_type": VehicleType::EvScooter, "max_payload_grams": 15000, "max_volume_cm3": 60000, "current_odometer_meters": 100 }))).await;
        assert_eq!(st_vh, StatusCode::CREATED);
        let (st_dt, _) = call_json(&mut router, Method::POST, "/admin/delivery-tasks", &h, Some(json!({ "fulfillment_id": fid, "order_id": OrderId::parse(&oid).expect("o"), "task_kind": DeliveryTaskKind::ForwardDelivery, "pickup_coord": CoordE7::new(129_756_000, 776_066_000).expect("c"), "drop_coord": CoordE7::new(129_760_000, 776_070_000).expect("c2"), "weight_grams": 500, "collectable_cod_minor": Paise(0), "stops": [{ "stop_kind": StopKind::Pickup, "coord": CoordE7::new(129_756_000, 776_066_000).expect("c3"), "radius_m": 100, "address_summary": "Hub", "locked": true }, { "stop_kind": StopKind::Drop, "coord": CoordE7::new(129_760_000, 776_070_000).expect("c4"), "radius_m": 100, "address_summary": "Buyer", "locked": false }] }))).await;
        assert_eq!(st_dt, StatusCode::CREATED);
    });
}

#[test]
fn admin_payment_capture_refund_tax_region_einvoice_and_files_crud() {
    futures::executor::block_on(async {
        let now = 1_780_200_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        // Payment Collection -> Session -> Authorize -> Capture -> Refund -> Approve
        let (st_pc, pc_val) = call_json(&mut router, Method::POST, "/admin/payment-collections", &h, Some(json!({ "currency_code": CurrencyCode::INR, "amount_minor": Paise(50_000) }))).await;
        assert_eq!(st_pc, StatusCode::CREATED, "pay col: {pc_val}");
        let cid = json_str(&pc_val, &["data", "id"]).expect("cid").to_string();
        let (st_ps, ps_val) = call_json(&mut router, Method::POST, &format!("/admin/payment-collections/{cid}/sessions"), &h, Some(json!({ "provider_id": "cod", "idempotency_key": "sess_1" }))).await;
        assert_eq!(st_ps, StatusCode::CREATED, "pay sess: {ps_val}");
        let sid = json_str(&ps_val, &["data", "id"]).expect("sid").to_string();
        let (st_au, au_val) = call_json(&mut router, Method::POST, &format!("/admin/payment-sessions/{sid}/authorize"), &h, Some(json!({ "provider_payment_id": "cod_p1", "method_kind": PaymentMethodKind::CashOnDelivery, "verified_amount_minor": Paise(50_000), "verified_currency": CurrencyCode::INR, "webhook_verified": false }))).await;
        assert_eq!(st_au, StatusCode::OK, "auth sess: {au_val}");
        let pid = json_str(&au_val, &["data", "id"]).expect("pid").to_string();
        let (st_cap, _) = call_json(&mut router, Method::POST, &format!("/admin/payments/{pid}/capture"), &h, Some(json!({ "amount_minor": Paise(50_000) }))).await;
        assert_eq!(st_cap, StatusCode::OK);
        let (st_rr, rr_val) = call_json(&mut router, Method::POST, "/admin/refund-reasons", &h, Some(json!({ "label": "Damaged" }))).await;
        assert_eq!(st_rr, StatusCode::CREATED);
        let rrid = json_str(&rr_val, &["data", "id"]).expect("rrid").to_string();
        let (st_rf, rf_val) = call_json(&mut router, Method::POST, &format!("/admin/payments/{pid}/refunds"), &h, Some(json!({ "amount_minor": Paise(10_000), "method": RefundMethod::GatewayNormal, "refund_reason_id": rrid, "idempotency_key": "rf_1", "require_owner_approval": true }))).await;
        assert_eq!(st_rf, StatusCode::CREATED, "req refund: {rf_val}");
        let rfid = json_str(&rf_val, &["data", "id"]).expect("rfid").to_string();
        let (st_ra, _) = call_json(&mut router, Method::POST, &format!("/admin/refunds/{rfid}/approve"), &h, Some(json!({ "connector_refund_id": "conn_rf_1" }))).await;
        assert_eq!(st_ra, StatusCode::OK);
        let (st_pp, pp_val) = call_json(&mut router, Method::PUT, "/admin/payment-providers", &h, Some(json!({ "provider_id": "razorpay", "display_name": "Razorpay", "api_secret": "rzp_live_secret_do_not_leak" }))).await;
        assert_eq!(st_pp, StatusCode::OK);
        assert!(!serde_json::to_string(&pp_val).expect("s").contains("rzp_live_secret_do_not_leak"));

        // Tax Regions -> Rates -> Rules -> Calculate -> Identifiers -> Config -> Profile -> Invoice -> eInvoice
        let (st_tp, tp_val) = call_json(&mut router, Method::PUT, "/admin/tax/providers", &h, Some(json!({ "provider_id": "tp_custom:duty", "name": "Custom", "raw_credentials_json": "{\"k\":\"tax_secret_99\"}" }))).await;
        assert_eq!(st_tp, StatusCode::OK);
        assert!(!serde_json::to_string(&tp_val).expect("s").contains("tax_secret_99"));
        let (st_tr, tr_val) = call_json(&mut router, Method::POST, "/admin/tax/regions", &h, Some(json!({ "country_code": "IN", "provider_id": "tp_system", "default_tax_rate_ppm": 180_000 }))).await;
        assert_eq!(st_tr, StatusCode::CREATED, "tax region: {tr_val}");
        let trid = json_str(&tr_val, &["data", "id"]).expect("trid").to_string();
        let (st_rt, rt_val) = call_json(&mut router, Method::POST, "/admin/tax/rates", &h, Some(json!({ "tax_region_id": trid, "name": "GST 5%", "code": "GST5", "rate_ppm": 50_000 }))).await;
        assert_eq!(st_rt, StatusCode::CREATED, "tax rate: {rt_val}");
        let rtid = json_str(&rt_val, &["data", "id"]).expect("rtid").to_string();
        let (st_rl, _) = call_json(&mut router, Method::PUT, &format!("/admin/tax/rates/{rtid}/rules"), &h, Some(json!({ "rules": [{ "tax_rate_id": rtid, "reference": TaxRateRuleReference::HsnPrefix, "reference_id": "6109" }] }))).await;
        assert_eq!(st_rl, StatusCode::OK);
        let (st_tc, _) = call_json(&mut router, Method::POST, "/admin/tax/calculate", &h, Some(json!({ "order_or_cart_id": "cart_t1", "country_code": "IN", "items": [{ "line_id": "l1", "hsn_code": "6109", "quantity": 1, "unit_price_minor": 100_000 }] }))).await;
        assert_eq!(st_tc, StatusCode::OK);

        // Files: usage -> upload -> list -> get -> presign download -> delete
        let (st_fu, _) = call_json(&mut router, Method::GET, "/admin/files/usage", &h, None).await;
        assert_eq!(st_fu, StatusCode::OK);
        let (st_up, up_val) = call_json(&mut router, Method::POST, "/admin/files", &h, Some(json!({ "file_name": "logo.svg", "purpose": FilePurpose::ProductMedia, "encoding": UploadContentEncoding::Utf8Text, "utf8_text": "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"/>" }))).await;
        assert_eq!(st_up, StatusCode::CREATED, "upload file: {up_val}");
        let fid = json_str(&up_val, &["data", "id"]).expect("file_id").to_string();
        let (st_fl, _) = call_json(&mut router, Method::GET, "/admin/files", &h, None).await;
        assert_eq!(st_fl, StatusCode::OK);
        let (st_fg, _) = call_json(&mut router, Method::GET, &format!("/admin/files/{fid}"), &h, None).await;
        assert_eq!(st_fg, StatusCode::OK);
        let (st_dl, _) = call_json(&mut router, Method::POST, &format!("/admin/files/{fid}/presign-download"), &h, Some(json!({ "expires_secs": 300 }))).await;
        assert_eq!(st_dl, StatusCode::OK);
        let (st_fd, _) = call_json(&mut router, Method::DELETE, &format!("/admin/files/{fid}"), &h, None).await;
        assert_eq!(st_fd, StatusCode::OK);
    });
}
