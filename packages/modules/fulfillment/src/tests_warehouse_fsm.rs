//! Real-SQLite tests: 1/2/3-step Pick-Pack-Ship FSM, Packing Slips, Pickup Manifests, Returns & EWB cancel lock.
#![allow(clippy::expect_used)]

use crate::migrations::apply_migrations;
use crate::models::{FulfillmentAddressDto, FulfillmentStatus, FulfillmentWorkflowMode};
use crate::models_inputs::{
    BookCarrierAwbInput, CreateFulfillmentInput, CreateFulfillmentItemInput,
    CreatePickupManifestInput, MarkFulfillmentTransitionInput, RecordPackingSlipInput,
};
use crate::models_logistics::PackingSlipLine;
use crate::service_fulfillments::FulfillmentLifecycleService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use crate::service_warehouse_ops::WarehouseDispatchService;
use crate::test_sqlite::{owner_ctx, packer_ctx, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::json;
use storeos_kernel::types::{LocationId, OrderId, Paise, ShopId};

fn sample_fulfillment_req(
    loc: &LocationId,
    is_return: bool,
    value_minor: Paise,
) -> CreateFulfillmentInput {
    CreateFulfillmentInput {
        seller_id: None,
        order_id: Some(OrderId::new()),
        order_group_id: None,
        location_id: loc.clone(),
        shipping_option_id: None,
        provider_id: "delhivery".into(),
        workflow_mode: FulfillmentWorkflowMode::ThreeStepPickPackShip,
        is_return,
        requires_shipping: true,
        collectable_cod_minor: Paise(0),
        cod_advance_paid_minor: Paise(0),
        value_of_goods_minor: value_minor,
        delivery_otp_required: false,
        delivery_address: FulfillmentAddressDto {
            country_code: "IN".into(),
            postal_code: Some("560001".into()),
            address_1: "100 Feet Rd".into(),
            ..Default::default()
        },
        items: vec![CreateFulfillmentItemInput {
            line_item_id: Some("li_1".into()),
            variant_id: None,
            inventory_item_id: None,
            title: "Kurtas Pack".into(),
            sku: "KRT-01".into(),
            barcode: None,
            hsn_code: Some("620411".into()),
            quantity: 3,
            unit_weight_grams: 350,
            length_mm: 200,
            width_mm: 150,
            height_mm: 50,
            lot_code: None,
        }],
        data: json!({}),
        metadata: json!({}),
    }
}

#[test]
fn three_step_pick_pack_ship_slips_manifest_mutual_exclusion_and_ewb_cancel_lock() {
    let store = SqliteTestStore::new();
    let sink = RecordingEventSink::default();
    block_on(apply_migrations(&store, 1_000)).expect("migrate");

    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let packer = packer_ctx(shop.clone());
    let loc = LocationId::new();

    // High-value order >= ₹50,000 sets requires_eway_bill = true automatically
    let ful = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &packer,
        sample_fulfillment_req(&loc, false, Paise(6_500_000)),
        2_000,
    ))
    .expect("create fulfillment");
    assert!(ful.requires_eway_bill);
    assert_eq!(ful.status, FulfillmentStatus::Pending);
    assert_eq!(ful.items.len(), 1);
    assert!(store.count_outbox(&shop) >= 1);

    // Invalid jump Pending -> Manifested under ThreeStep MUST fail
    let bad_jump = block_on(FulfillmentLifecycleService::transition_fulfillment(
        &store,
        &sink,
        &packer,
        MarkFulfillmentTransitionInput {
            fulfillment_id: ful.id.clone(),
            next_status: FulfillmentStatus::Manifested,
            require_full_pack_before_ship: true,
            pod_signature_ref: None,
            pod_photo_url: None,
            pod_lat_e7: None,
            pod_lng_e7: None,
            delivery_otp_verified: false,
        },
        2_100,
    ));
    assert!(bad_jump.is_err());

    // Partial packing slip (2 of 3) sets Packing
    let item_id = ful.items.first().expect("item").id.as_str().to_string();
    let slip1 = block_on(WarehouseDispatchService::record_packing_slip(
        &store,
        &sink,
        &packer,
        RecordPackingSlipInput {
            fulfillment_id: ful.id.clone(),
            slip_number: "PS-001".into(),
            from_case_no: 1,
            to_case_no: 1,
            gross_weight_grams: Some(800),
            items: vec![PackingSlipLine {
                fulfillment_item_id: item_id.clone(),
                sku: "KRT-01".into(),
                packed_qty: 2,
                net_weight_grams: 700,
            }],
        },
        2_200,
    ))
    .expect("slip 1");
    assert_eq!(slip1.from_case_no, 1);

    // Over-pack (2 more when only 1 remains) MUST fail closed!
    let overpack = block_on(WarehouseDispatchService::record_packing_slip(
        &store,
        &sink,
        &packer,
        RecordPackingSlipInput {
            fulfillment_id: ful.id.clone(),
            slip_number: "PS-ERR".into(),
            from_case_no: 2,
            to_case_no: 2,
            gross_weight_grams: None,
            items: vec![PackingSlipLine {
                fulfillment_item_id: item_id.clone(),
                sku: "KRT-01".into(),
                packed_qty: 2,
                net_weight_grams: 700,
            }],
        },
        2_250,
    ));
    assert!(overpack.is_err());

    // Transitioning with require_full_pack_before_ship=true MUST fail before final unit packed
    let premature_ship = block_on(FulfillmentLifecycleService::transition_fulfillment(
        &store,
        &sink,
        &packer,
        MarkFulfillmentTransitionInput {
            fulfillment_id: ful.id.clone(),
            next_status: FulfillmentStatus::Manifested,
            require_full_pack_before_ship: true,
            pod_signature_ref: None,
            pod_photo_url: None,
            pod_lat_e7: None,
            pod_lng_e7: None,
            delivery_otp_verified: false,
        },
        2_275,
    ));
    assert!(premature_ship.is_err());

    // Pack final 1 unit -> auto transitions to PACKED!
    block_on(WarehouseDispatchService::record_packing_slip(
        &store,
        &sink,
        &packer,
        RecordPackingSlipInput {
            fulfillment_id: ful.id.clone(),
            slip_number: "PS-002".into(),
            from_case_no: 2,
            to_case_no: 2,
            gross_weight_grams: Some(450),
            items: vec![PackingSlipLine {
                fulfillment_item_id: item_id,
                sku: "KRT-01".into(),
                packed_qty: 1,
                net_weight_grams: 350,
            }],
        },
        2_300,
    ))
    .expect("slip 2 completes packing");

    // Book EWB GENERATED status onto fulfillment -> cancel MUST be blocked by Rule 138 guard!
    let booked = block_on(IndiaLogisticsOpsService::book_carrier_awb(
        &store,
        &owner,
        BookCarrierAwbInput {
            fulfillment_id: ful.id.clone(),
            awb_number: Some("DLV99988877".into()),
            tracking_url: None,
            label_url: None,
            carrier_name: Some("Delhivery Air".into()),
            freight_cost_minor: Paise(8_500),
            platform_fee_minor: Paise(500),
            ewb_number: Some("EWB112233445566".into()),
            eway_status: Some("GENERATED".into()),
        },
        2_350,
    ))
    .expect("book awb + ewb");
    assert_eq!(booked.eway_status.as_deref(), Some("GENERATED"));

    let cancel_ewb_err = block_on(FulfillmentLifecycleService::cancel_fulfillment(
        &store, &owner, &ful.id, 2_400,
    ));
    assert!(cancel_ewb_err.is_err(), "active e-Waybill blocks fulfillment cancel");

    // Vehicle weight limit exceeding on PickupManifest fails cleanly; valid manifest succeeds
    let heavy_err = block_on(WarehouseDispatchService::create_pickup_manifest(
        &store,
        &sink,
        &packer,
        CreatePickupManifestInput {
            seller_id: None,
            location_id: loc.clone(),
            provider_id: "delhivery".into(),
            manifest_number: "MAN-OVER".into(),
            dock_code: Some("DOCK-1".into()),
            transporter_id: None,
            driver_name: Some("Ramesh".into()),
            driver_phone: None,
            vehicle_no: Some("KA01AB1234".into()),
            max_weight_grams: Some(100),
            fulfillment_ids: vec![ful.id.clone()],
        },
        2_450,
    ));
    assert!(heavy_err.is_err());

    let manifest = block_on(WarehouseDispatchService::create_pickup_manifest(
        &store,
        &sink,
        &packer,
        CreatePickupManifestInput {
            seller_id: None,
            location_id: loc.clone(),
            provider_id: "delhivery".into(),
            manifest_number: "MAN-001".into(),
            dock_code: Some("DOCK-1".into()),
            transporter_id: None,
            driver_name: Some("Ramesh".into()),
            driver_phone: None,
            vehicle_no: Some("KA01AB1234".into()),
            max_weight_grams: Some(50_000),
            fulfillment_ids: vec![ful.id.clone()],
        },
        2_500,
    ))
    .expect("manifest");
    assert_eq!(manifest.parcel_count, 1);

    // Assigning same fulfillment to a second manifest MUST conflict!
    let double_manifest = block_on(WarehouseDispatchService::create_pickup_manifest(
        &store,
        &sink,
        &packer,
        CreatePickupManifestInput {
            seller_id: None,
            location_id: loc.clone(),
            provider_id: "delhivery".into(),
            manifest_number: "MAN-002".into(),
            dock_code: None,
            transporter_id: None,
            driver_name: None,
            driver_phone: None,
            vehicle_no: None,
            max_weight_grams: None,
            fulfillment_ids: vec![ful.id.clone()],
        },
        2_550,
    ));
    assert!(double_manifest.is_err(), "double-manifest booking forbidden");

    // Return RVP fulfillment works cleanly
    let rvp = block_on(FulfillmentLifecycleService::create_fulfillment(
        &store,
        &sink,
        &owner,
        sample_fulfillment_req(&loc, true, Paise(120_000)),
        2_600,
    ))
    .expect("return fulfillment");
    assert!(rvp.is_return);
    assert!(rvp.labels.first().is_some_and(|l| l.is_return_label));
}
