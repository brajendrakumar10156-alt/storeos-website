#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use crate::tests_phase1_helpers::seed_owner_membership;
use axum::http::{Method, StatusCode};
use serde_json::json;

#[test]
fn admin_store_brand_domain_policy_company_and_sequence_crud() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_cur, cur_val) = call_json(&mut router, Method::GET, "/admin/stores/current", &h, None).await;
        assert_eq!(st_cur, StatusCode::OK, "get current store: {cur_val}");
        let ver = cur_val["data"]["version"].as_i64().expect("version");

        let (st_upd, upd_val) = call_json(
            &mut router, Method::PATCH, "/admin/stores/current", &h,
            Some(json!({ "expected_version": ver, "name": "Bharat Craft House" })),
        ).await;
        assert_eq!(st_upd, StatusCode::OK, "patch store: {upd_val}");
        assert_eq!(upd_val["data"]["name"].as_str(), Some("Bharat Craft House"));

        let (st_slug, slug_val) = call_json(&mut router, Method::GET, "/admin/stores/slug-check?slug=fresh-linen", &h, None).await;
        assert_eq!(st_slug, StatusCode::OK, "slug check: {slug_val}");
        assert_eq!(slug_val["data"]["available"].as_bool(), Some(true));

        let (st_list, list_val) = call_json(&mut router, Method::GET, "/admin/stores?take=10", &h, None).await;
        assert_eq!(st_list, StatusCode::OK, "list stores: {list_val}");
        assert!(!list_val["data"]["items"].as_array().expect("items").is_empty());

        let (st_comp, comp_val) = call_json(
            &mut router, Method::POST, "/admin/stores/companies", &h,
            Some(json!({ "name": "Bharat Craft Pvt Ltd", "code": "BCHQ", "legal_name": "Bharat Craft Private Limited" })),
        ).await;
        assert_eq!(st_comp, StatusCode::CREATED, "create company: {comp_val}");
        let comp_id = json_str(&comp_val, &["data", "id"]).expect("company_id").to_string();

        let (st_dom, dom_val) = call_json(
            &mut router, Method::POST, "/admin/stores/domains", &h,
            Some(json!({ "domain": "shop.bharatcraft.in" })),
        ).await;
        assert_eq!(st_dom, StatusCode::CREATED, "add domain: {dom_val}");
        let dom_id = json_str(&dom_val, &["data", "id"]).expect("domain_id").to_string();
        let verify_tok = json_str(&dom_val, &["data", "verification_token"]).expect("verify_tok").to_string();

        let (st_ver, ver_val) = call_json(
            &mut router, Method::POST, &format!("/admin/stores/domains/{dom_id}/verify"), &h,
            Some(json!({ "observed_txt_records": [verify_tok], "observed_cname_targets": ["cname.storeos.in"] })),
        ).await;
        assert_eq!(st_ver, StatusCode::OK, "verify domain: {ver_val}");

        let (st_brand, brand_val) = call_json(
            &mut router, Method::PUT, "/admin/stores/brand", &h,
            Some(json!({ "expected_version": 0, "display_name": "Bharat Craft" })),
        ).await;
        assert_eq!(st_brand, StatusCode::OK, "brand upsert: {brand_val}");

        let (st_pol, pol_val) = call_json(
            &mut router, Method::PUT, "/admin/stores/policies", &h,
            Some(json!({ "min_order_minor": 10000, "new_gate_password": "GatePassword#2026" })),
        ).await;
        assert_eq!(st_pol, StatusCode::OK, "policy upsert: {pol_val}");
        assert!(pol_val["data"].get("gate_password_hash").is_none());

        let (st_red, red_val) = call_json(
            &mut router, Method::POST, "/admin/stores/redirects", &h,
            Some(json!({ "source_path": "/old-kurta", "target_path": "/products/cotton-kurta", "redirect_code": 301 })),
        ).await;
        assert_eq!(st_red, StatusCode::CREATED, "redirect create: {red_val}");

        let (st_seq, seq_val) = call_json(
            &mut router, Method::POST, "/admin/stores/sequences", &h,
            Some(json!({ "company_id": comp_id, "doc_type": "invoice", "sequence_code": "GSTINV", "template": "INV-{FY}-{SEQ}" })),
        ).await;
        assert_eq!(st_seq, StatusCode::OK, "sequence upsert: {seq_val}");

        let (st_alloc, alloc_val) = call_json(
            &mut router, Method::POST, "/admin/stores/sequences/allocate", &h,
            Some(json!({ "doc_type": "invoice", "sequence_code": "GSTINV" })),
        ).await;
        assert_eq!(st_alloc, StatusCode::OK, "sequence allocate: {alloc_val}");
        assert!(json_str(&alloc_val, &["data", "number"]).expect("number").starts_with("INV-"));
    });
}

#[cfg(feature = "surface-commerce")]
#[test]
fn admin_store_region_currency_and_channel_crud() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_seed_r, _) = call_json(
            &mut router, Method::POST, "/admin/regions/seed-priority", &h,
            Some(json!({ "default_payment_providers": ["pp_razorpay"] })),
        ).await;
        assert_eq!(st_seed_r, StatusCode::OK);

        let (st_rlist, rlist_val) = call_json(&mut router, Method::GET, "/admin/regions?q=India", &h, None).await;
        assert_eq!(st_rlist, StatusCode::OK, "list regions: {rlist_val}");
        assert!(!rlist_val["data"]["items"].as_array().expect("regions").is_empty());

        let (st_sub, sub_val) = call_json(&mut router, Method::GET, "/admin/countries/IN/subdivisions", &h, None).await;
        assert_eq!(st_sub, StatusCode::OK, "subdivisions: {sub_val}");
        assert!(sub_val["data"].as_array().expect("subs").len() >= 30);

        let (st_cseed, _) = call_json(
            &mut router, Method::POST, "/admin/currencies/seed", &h,
            Some(json!({ "default_currency": "INR", "initial_enabled": ["USD"], "include_legacy": false })),
        ).await;
        assert_eq!(st_cseed, StatusCode::OK);

        let (st_fx, _) = call_json(
            &mut router, Method::POST, "/admin/currencies/fx-rates", &h,
            Some(json!({ "rates": [{ "base_currency": "INR", "target_currency": "USD", "to_factor": "0.012", "expires_at_ms": now + 86_400_000 }] })),
        ).await;
        assert_eq!(st_fx, StatusCode::OK);

        let (st_conv, conv_val) = call_json(
            &mut router, Method::POST, "/admin/currencies/convert", &h,
            Some(json!({ "base_currency": "INR", "from_currency": "INR", "to_currency": "USD", "amount_minor": 100000 })),
        ).await;
        assert_eq!(st_conv, StatusCode::OK, "convert currency: {conv_val}");

        let (st_sc, sc_val) = call_json(
            &mut router, Method::POST, "/admin/sales-channels", &h,
            Some(json!({ "name": "D2C Flagship" })),
        ).await;
        assert_eq!(st_sc, StatusCode::CREATED, "create channel: {sc_val}");
        let sc_id = json_str(&sc_val, &["data", "id"]).expect("sc_id").to_string();

        let (st_px, px_val) = call_json(
            &mut router, Method::PUT, &format!("/admin/sales-channels/{sc_id}/pixel"), &h,
            Some(json!({ "meta_pixel_id": "123456789", "meta_capi_token": "raw_capi_secret_do_not_leak", "data_sharing_level": "MAXIMUM" })),
        ).await;
        assert_eq!(st_px, StatusCode::OK, "configure pixel: {px_val}");
        assert!(px_val["data"].get("meta_capi_token").is_none());
        assert_eq!(px_val["data"]["has_meta_capi_token"].as_bool(), Some(true));

        let (st_aff, aff_val) = call_json(
            &mut router, Method::POST, "/admin/affiliates", &h,
            Some(json!({ "sales_channel_id": sc_id, "ref_code": "ANANYA10", "creator_name": "Ananya", "commission_bps": 500 })),
        ).await;
        assert_eq!(st_aff, StatusCode::CREATED, "create affiliate: {aff_val}");

        let (st_seo, seo_val) = call_json(
            &mut router, Method::PUT, "/admin/seo/config", &h,
            Some(json!({ "gsc_txt_record": "gsc_token_abc123", "llms_txt_enabled": true })),
        ).await;
        assert_eq!(st_seo, StatusCode::OK, "seo config: {seo_val}");
    });
}
