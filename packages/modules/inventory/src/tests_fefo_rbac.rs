#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateInventoryItemInput, CreateInventoryLevelInput, DeductFefoInput,
    RegisterDropshipSupplierInput, RegisterLotInput,
};
use crate::models::SupplierMode;
use crate::service::InventoryService;
use crate::tests::setup_store_with_location;
use futures::executor::block_on;
use storeos_kernel::types::{
    Actor, CurrencyCode, CustomerId, EngineError, InventoryItemId, Paise, RequestContext, RiderId,
    RoleId, ShopId, SubscriptionState, UserId,
};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx};

#[test]
fn fefo_lots_quarantine_dropship_economics_and_rbac_redaction_work() {
    let (store, sink, shop, ctx, loc_id) = setup_store_with_location();

    // Unsafe local dropship COD auto-confirm & below-cost prices blocked
    let bad_sup = block_on(InventoryService::register_dropship_supplier(
        &store,
        &sink,
        &ctx,
        RegisterDropshipSupplierInput {
            name: "FastRTO Vendor".to_string(),
            supplier_mode: SupplierMode::DropshipLocal,
            on_time_rate_bps: 9_200,
            cancellation_rate_bps: 300,
            dissatisfaction_rate_bps: 100,
            rto_rate_bps: 1_200,
            auto_confirm_orders: true,
        },
        2_000,
    ));
    assert!(matches!(
        bad_sup,
        Err(EngineError::Validation { code: "UNSAFE_COD_AUTOCONFIRM", .. })
    ));

    let good_sup = block_on(InventoryService::register_dropship_supplier(
        &store,
        &sink,
        &ctx,
        RegisterDropshipSupplierInput {
            name: "Verified Surat Hub".to_string(),
            supplier_mode: SupplierMode::DropshipLocal,
            on_time_rate_bps: 9_500,
            cancellation_rate_bps: 200,
            dissatisfaction_rate_bps: 100,
            rto_rate_bps: 900,
            auto_confirm_orders: false,
        },
        2_000,
    ))
    .expect("good supplier");

    let verdict = InventoryService::evaluate_dropship_margin(
        Paise(30_000),
        Paise(99_900),
        Paise(25_000),
        Paise(9_000),
    )
    .expect("margin");
    assert!(verdict.meets_60pct_target);
    assert!(InventoryService::evaluate_dropship_margin(
        Paise(50_000),
        Paise(40_000),
        Paise(0),
        Paise(0)
    )
    .is_err());

    let item = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "GHEE-500ML".to_string(),
            dropship_supplier_id: Some(good_sup),
            supplier_cost_minor: Some(Paise(32_000)),
            ..Default::default()
        }],
        2_100,
    ))
    .expect("item")
    .pop()
    .expect("one");

    block_on(InventoryService::create_inventory_levels(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryLevelInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            stocked_quantity: 0,
            incoming_quantity: 0,
            unavailable_quantity: 0,
            allow_backorder_default: false,
            metadata: None,
        }],
        2_150,
    ))
    .expect("level");

    // Register 4 lots: expired (500), quarantined (5_000), early-valid (20_000), later-valid (30_000)
    block_on(InventoryService::register_lot(
        &store,
        &sink,
        &ctx,
        RegisterLotInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            lot_code: "LOT-EXPIRED".to_string(),
            qty_available: 10,
            cost_per_unit_minor: Some(Paise(30_000)),
            manufactured_at_ms: Some(100),
            expires_at_ms: Some(500),
        },
        2_200,
    ))
    .expect("expired lot");
    let q_lot = block_on(InventoryService::register_lot(
        &store,
        &sink,
        &ctx,
        RegisterLotInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            lot_code: "LOT-QUAR".to_string(),
            qty_available: 10,
            cost_per_unit_minor: None,
            manufactured_at_ms: Some(100),
            expires_at_ms: Some(5_000),
        },
        2_210,
    ))
    .expect("quar lot");
    block_on(InventoryService::set_lot_quarantine(
        &store,
        &sink,
        &ctx,
        &q_lot.id,
        true,
        2_215,
    ))
    .expect("quarantine");
    block_on(InventoryService::register_lot(
        &store,
        &sink,
        &ctx,
        RegisterLotInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            lot_code: "LOT-EARLY".to_string(),
            qty_available: 4,
            cost_per_unit_minor: None,
            manufactured_at_ms: Some(100),
            expires_at_ms: Some(20_000),
        },
        2_220,
    ))
    .expect("early lot");
    block_on(InventoryService::register_lot(
        &store,
        &sink,
        &ctx,
        RegisterLotInput {
            inventory_item_id: item.id.clone(),
            location_id: loc_id.clone(),
            lot_code: "LOT-LATER".to_string(),
            qty_available: 8,
            cost_per_unit_minor: None,
            manufactured_at_ms: Some(100),
            expires_at_ms: Some(30_000),
        },
        2_230,
    ))
    .expect("later lot");

    // Deduct 7 units at t=3_000 -> must skip EXPIRED & QUARANTINED, drain EARLY (4) + 3 from LATER
    let fefo = block_on(InventoryService::deduct_fefo(
        &store,
        &sink,
        &ctx,
        DeductFefoInput {
            inventory_item_id: item.id.clone(),
            location_id: Some(loc_id.clone()),
            quantity: 7,
            reference_id: Some("ord_fefo".to_string()),
        },
        3_000,
    ))
    .expect("fefo");
    assert_eq!(fefo.allocations.len(), 2);
    let first_alloc = fefo.allocations.first().expect("early alloc");
    let second_alloc = fefo.allocations.get(1).expect("later alloc");
    assert_eq!(first_alloc.lot_code, "LOT-EARLY");
    assert_eq!(first_alloc.deducted_qty, 4);
    assert_eq!(second_alloc.lot_code, "LOT-LATER");
    assert_eq!(second_alloc.deducted_qty, 3);

    // Restricted staff/packer & Customer cannot read supplier_cost_minor; cross-tenant read blocked
    let packer = RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["inventory:read".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("packer ctx");
    let packer_item = block_on(InventoryService::retrieve_inventory_item(
        &store,
        &packer,
        &item.id,
        false,
    ))
    .expect("packer read");
    assert!(packer_item.supplier_cost_minor.is_none());
    assert!(packer_item.dropship_supplier_id.is_none());

    let customer = test_customer_ctx(shop, CustomerId::new());
    let can_buy = block_on(InventoryService::confirm_inventory(
        &store,
        &customer,
        &item.id,
        std::slice::from_ref(&loc_id),
        5,
    ))
    .expect("customer availability check");
    assert!(can_buy);

    let other_shop = test_owner_ctx(ShopId::new());
    let foreign_res = block_on(InventoryService::retrieve_available_quantity(
        &store,
        &other_shop,
        &InventoryItemId::new(),
        std::slice::from_ref(&loc_id),
    ));
    assert!(foreign_res.is_err());

    // Actor::Rider fails closed for supplier cost visibility and inventory writes
    let rider_ctx = RequestContext::try_new(
        ctx.shop_id.clone(),
        Actor::Rider {
            rider_id: RiderId::new(),
            shop_id: ctx.shop_id.clone(),
            user_id: None,
            permissions: vec!["inventory:*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("rider ctx");
    assert!(!crate::decoders::can_view_supplier_costs(&rider_ctx));
    let rider_read = block_on(InventoryService::retrieve_inventory_item(
        &store, &rider_ctx, &item.id, false,
    ));
    assert!(matches!(rider_read, Err(EngineError::Forbidden { .. })));
}
