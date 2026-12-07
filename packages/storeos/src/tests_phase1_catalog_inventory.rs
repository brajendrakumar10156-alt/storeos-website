#![allow(clippy::expect_used)]

use crate::build_router;
use crate::gateway::GatewayConfig;
use crate::state::AppState;
use crate::tests_fixtures::{call_json, json_str, mint_test_jwt, seed_store_and_keys};
use crate::tests_phase1_helpers::{seed_owner_membership, seed_staff_membership};
use axum::http::{Method, StatusCode};
use serde_json::json;
use storeos_inventory::SupplierMode;
use storeos_kernel::types::UserId;
use storeos_product::ProductStatus;
use storeos_stock_location::{CoordE7, GeofenceZoneKind, LocationKind};

#[test]
fn admin_catalog_full_pim_and_rbac_matrix() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let h_owner = [("authorization", format!("Bearer {owner_jwt}"))];
        let h_own_ref = [("authorization", h_owner[0].1.as_str())];

        let staff_uid = UserId::new();
        seed_staff_membership(
            &state,
            &shop,
            &staff_uid,
            "catalog_manager",
            r#"["product:create","product:read","product:update","product:delete","product_variant:create","product_variant:read","product_variant:update","product_variant:delete","product_category:create","product_category:read","product_category:update","product_collection:create","product_collection:read","product_collection:update","smart_view:create","smart_view:read"]"#,
            now,
        )
        .await;
        let staff_jwt = mint_test_jwt(&state, "user", staff_uid.as_str(), None, Some(&shop), now);
        let auth_staff = format!("Bearer {staff_jwt}");
        let h_staff = [("authorization", auth_staff.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_prod, prod_val) = call_json(
            &mut router, Method::POST, "/admin/products", &h_own_ref,
            Some(json!({ "title": "Chanderi Kurta", "mrp_minor": 249900 })),
        ).await;
        assert_eq!(st_prod, StatusCode::CREATED, "create product: {prod_val}");
        let pid = json_str(&prod_val, &["data", "id"]).expect("pid").to_string();

        let (st_get, get_val) = call_json(&mut router, Method::GET, &format!("/admin/products/{pid}"), &h_own_ref, None).await;
        assert_eq!(st_get, StatusCode::OK, "get product: {get_val}");
        let ver = get_val["data"]["version"].as_i64().expect("ver");

        let (st_mod, mod_val) = call_json(
            &mut router, Method::POST, &format!("/admin/products/{pid}/moderate"), &h_own_ref,
            Some(json!({ "target_status": ProductStatus::Active, "expected_version": ver })),
        ).await;
        assert_eq!(st_mod, StatusCode::OK, "moderate: {mod_val}");

        let (st_opt, opt_val) = call_json(
            &mut router, Method::POST, &format!("/admin/products/{pid}/options"), &h_own_ref,
            Some(json!({
                "title": "Size",
                "values": [{ "value": "M" }, { "value": "L" }]
            })),
        ).await;
        assert_eq!(st_opt, StatusCode::CREATED, "create option: {opt_val}");
        let opt_id = json_str(&opt_val, &["data", "id"]).expect("opt_id").to_string();

        let (st_mat, mat_val) = call_json(
            &mut router, Method::POST, &format!("/admin/products/{pid}/variants/matrix"), &h_own_ref,
            Some(json!({ "sku_prefix": "CK", "option_ids": [opt_id] })),
        ).await;
        assert_eq!(st_mat, StatusCode::CREATED, "generate matrix: {mat_val}");
        assert_eq!(mat_val["data"].as_array().expect("variants").len(), 2);

        let (st_cat, cat_val) = call_json(
            &mut router, Method::POST, "/admin/categories", &h_staff,
            Some(json!({ "name": "Menswear", "is_active": true })),
        ).await;
        assert_eq!(st_cat, StatusCode::CREATED, "catalog staff category create: {cat_val}");
        let cat_id = json_str(&cat_val, &["data", "id"]).expect("cat_id").to_string();

        let (st_desc, _) = call_json(&mut router, Method::GET, &format!("/admin/categories/{cat_id}/descendants"), &h_staff, None).await;
        assert_eq!(st_desc, StatusCode::OK);

        let (st_col, col_val) = call_json(
            &mut router, Method::POST, "/admin/collections", &h_own_ref,
            Some(json!({ "title": "Best Sellers" })),
        ).await;
        assert_eq!(st_col, StatusCode::CREATED, "create collection: {col_val}");
        let col_id = json_str(&col_val, &["data", "id"]).expect("col_id").to_string();

        let (st_sync, _) = call_json(
            &mut router, Method::POST, &format!("/admin/collections/{col_id}/sync-smart"), &h_own_ref,
            Some(json!({ "candidates": [{ "product_id": pid, "tags": [], "min_price_paise": 249900, "available_stock": 10 }] })),
        ).await;
        assert_eq!(st_sync, StatusCode::OK);

        let (st_attr, attr_val) = call_json(
            &mut router, Method::POST, "/admin/attributes", &h_own_ref,
            Some(json!({ "name": "Fabric", "is_filterable": true, "values": ["Cotton"] })),
        ).await;
        assert_eq!(st_attr, StatusCode::CREATED, "create attribute: {attr_val}");

        let (st_fac, _) = call_json(&mut router, Method::GET, "/admin/facets", &h_own_ref, None).await;
        assert_eq!(st_fac, StatusCode::OK);

        let (st_sv, _) = call_json(
            &mut router, Method::POST, "/admin/smart-views", &h_staff,
            Some(json!({ "entity_scope": "PRODUCT", "name": "Default Grid", "view_mode": "GRID" })),
        ).await;
        assert_eq!(st_sv, StatusCode::CREATED);

        // Staff catalog preset MUST edit products but be FORBIDDEN from store settings / billing / RBAC
        let (st_staff_patch, _) = call_json(
            &mut router, Method::PATCH, &format!("/admin/products/{pid}"), &h_staff,
            Some(json!({ "title": "Chanderi Silk Kurta" })),
        ).await;
        assert_eq!(st_staff_patch, StatusCode::OK, "catalog staff can patch product");

        let (st_forbid_store, _) = call_json(
            &mut router, Method::PATCH, "/admin/stores/current", &h_staff,
            Some(json!({ "expected_version": 1, "name": "Hijacked" })),
        ).await;
        assert_eq!(st_forbid_store, StatusCode::FORBIDDEN);
    });
}

#[test]
fn admin_inventory_lots_fefo_reservations_and_stock_location_geofence() {
    futures::executor::block_on(async {
        let now = 1_778_000_000_000_i64;
        let state = AppState::in_memory_for_test(now).await.expect("state");
        let (shop, _, _, owner_uid) = seed_store_and_keys(&state, now).await;
        seed_owner_membership(&state, &shop, &owner_uid, now).await;
        let owner_jwt = mint_test_jwt(&state, "user", owner_uid.as_str(), None, Some(&shop), now);
        let auth = format!("Bearer {owner_jwt}");
        let h = [("authorization", auth.as_str())];
        let mut router = build_router(state.clone(), GatewayConfig::default());

        let (st_loc, loc_val) = call_json(
            &mut router, Method::POST, "/admin/stock-locations", &h,
            Some(json!({
                "name": "Bhiwandi Dark Store",
                "location_kind": LocationKind::DarkStore,
                "origin_state_code": "27"
            })),
        ).await;
        assert_eq!(st_loc, StatusCode::CREATED, "create stock location: {loc_val}");
        let loc_id = json_str(&loc_val, &["data", "id"]).expect("loc_id").to_string();

        let (st_geo, geo_val) = call_json(
            &mut router, Method::PUT, &format!("/admin/stock-locations/{loc_id}/geofence"), &h,
            Some(json!({
                "coord": CoordE7 { lat_e7: 190_760_000, lng_e7: 728_777_000 },
                "geofence_radius_m": 15000,
                "zones": [{ "name": "Mumbai South", "zone_kind": GeofenceZoneKind::Radius, "radius_m": 15000 }]
            })),
        ).await;
        assert_eq!(st_geo, StatusCode::OK, "geofence: {geo_val}");

        let (st_hol, hol_val) = call_json(
            &mut router, Method::POST, &format!("/admin/stock-locations/{loc_id}/holidays"), &h,
            Some(json!({ "stock_location_id": loc_id, "holiday_date_yyyymmdd": 20261002, "label": "Gandhi Jayanti" })),
        ).await;
        assert_eq!(st_hol, StatusCode::OK, "holiday: {hol_val}");

        let (st_edd, _) = call_json(&mut router, Method::GET, &format!("/admin/stock-locations/{loc_id}/edd"), &h, None).await;
        assert_eq!(st_edd, StatusCode::OK);

        let (st_item, item_val) = call_json(
            &mut router, Method::POST, "/admin/inventory-items", &h,
            Some(json!({ "items": [{ "sku": "SKU-FEFO-1", "title": "Organic Tea", "requires_shipping": true }] })),
        ).await;
        assert_eq!(st_item, StatusCode::CREATED, "create inv item: {item_val}");
        let item_id = item_val["data"][0]["id"].as_str().expect("item_id").to_string();

        let (st_lvl, lvl_val) = call_json(
            &mut router, Method::POST, "/admin/inventory-levels", &h,
            Some(json!({ "levels": [{ "inventory_item_id": item_id, "location_id": loc_id, "stocked_quantity": 50 }] })),
        ).await;
        assert_eq!(st_lvl, StatusCode::CREATED, "create level: {lvl_val}");

        let (st_lot, lot_val) = call_json(
            &mut router, Method::POST, "/admin/inventory-lots", &h,
            Some(json!({
                "inventory_item_id": item_id,
                "location_id": loc_id,
                "lot_code": "LOT-OCT-01",
                "qty_available": 20,
                "expires_at_ms": now + 864_000_000
            })),
        ).await;
        assert_eq!(st_lot, StatusCode::CREATED, "register lot: {lot_val}");

        let (st_fefo, fefo_val) = call_json(
            &mut router, Method::POST, "/admin/inventory-lots/deduct-fefo", &h,
            Some(json!({ "inventory_item_id": item_id, "location_id": loc_id, "quantity": 5 })),
        ).await;
        assert_eq!(st_fefo, StatusCode::OK, "deduct fefo: {fefo_val}");

        let (st_res, res_val) = call_json(
            &mut router, Method::POST, "/admin/reservations", &h,
            Some(json!({ "reservations": [{ "inventory_item_id": item_id, "location_id": loc_id, "quantity": 4 }] })),
        ).await;
        assert_eq!(st_res, StatusCode::CREATED, "create reservation: {res_val}");
        let res_id = res_val["data"][0]["id"].as_str().expect("res_id").to_string();

        let (st_rel, _) = call_json(
            &mut router, Method::POST, &format!("/admin/reservations/{res_id}/release"), &h, None,
        ).await;
        assert_eq!(st_rel, StatusCode::OK);

        let (st_sup, _) = call_json(
            &mut router, Method::POST, "/admin/dropship-suppliers", &h,
            Some(json!({
                "name": "Jaipur Block Printers",
                "supplier_mode": SupplierMode::DropshipLocal,
                "on_time_rate_bps": 9500,
                "cancellation_rate_bps": 100,
                "dissatisfaction_rate_bps": 50,
                "rto_rate_bps": 400
            })),
        ).await;
        assert_eq!(st_sup, StatusCode::CREATED);
    });
}
