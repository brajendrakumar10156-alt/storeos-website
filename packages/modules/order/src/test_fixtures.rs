//! Shared cart, draft, and multi-seller test fixtures for `storeos-order` (`<= 450` lines).
#![allow(clippy::expect_used, dead_code)]

use crate::inputs::{DraftOrderAddressInput, DraftOrderLineInput, PlaceOrderFromCartInput};
use crate::models::{HydratedOrderGroupDto, OrderPaymentMode, OrderTaxCategory};
use crate::service::OrderModuleService;
use crate::test_sqlite::storefront_ctx;
use futures::executor::block_on;
use serde_json::Map;
use std::collections::{HashMap, HashSet};
use storeos_cart::inputs::{
    AddCartLineInput, AddShippingMethodInput, CreateCartInput, ReplaceTaxLineInput,
    UpsertCartAddressInput,
};
use storeos_cart::models::{CartLineKind, HydratedCartDto, TaxComponent};
use storeos_cart::CartModuleService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, CustomerId, ProductId, SellerId, ShippingProfileId, ShopId, VariantId,
};

pub fn sample_in_addr(pincode: &str, phone: &str, addr1: &str) -> UpsertCartAddressInput {
    UpsertCartAddressInput {
        customer_address_id: None,
        company: None,
        first_name: Some("Rohan".to_string()),
        last_name: Some("Verma".to_string()),
        address_1: Some(addr1.to_string()),
        address_2: None,
        city: Some("Mumbai".to_string()),
        country_code: "IN".to_string(),
        province: Some("MH".to_string()),
        postal_code: Some(pincode.to_string()),
        phone: Some(phone.to_string()),
        metadata: Map::new(),
    }
}

pub fn sample_cart_line(
    title: &str,
    qty: i64,
    unit_price_minor: i64,
    seller_id: Option<SellerId>,
) -> AddCartLineInput {
    AddCartLineInput {
        variant_id: Some(VariantId::new()),
        product_id: Some(ProductId::new()),
        seller_id,
        shipping_profile_id: Some(ShippingProfileId::new()),
        parent_line_item_id: None,
        line_kind: CartLineKind::Product,
        title: title.to_string(),
        subtitle: None,
        thumbnail: None,
        product_title: Some(title.to_string()),
        product_handle: None,
        product_type: None,
        product_collection: None,
        variant_sku: Some("SKU-DEMO-01".to_string()),
        variant_barcode: Some("8901234567890".to_string()),
        variant_title: Some("Standard".to_string()),
        variant_option_values: Map::new(),
        hsn_code: Some("6109".to_string()),
        quantity: qty,
        min_purchase: 1,
        max_purchase: None,
        purchase_steps: 1,
        db_unit_price_minor: unit_price_minor,
        client_submitted_unit_price_minor: None,
        compare_at_unit_price_minor: None,
        unit_mrp_minor: None,
        requires_shipping: true,
        is_discountable: true,
        is_giftcard: false,
        is_tax_inclusive: false,
        is_custom_price: false,
        is_custom_or_preorder: false,
        on_sale_excluded_from_promo: false,
        line_checksum_seed: None,
        metadata: Map::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_ready_customer_cart(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    shop_id: &ShopId,
    customer_id: CustomerId,
    pincode: &str,
    lines: Vec<AddCartLineInput>,
    ship_minor: i64,
    now_ms: i64,
) -> HydratedCartDto {
    let ctx = storefront_ctx(shop_id.clone(), Some(customer_id.clone()));
    let mut cart = block_on(CartModuleService::create_cart(
        store,
        sink,
        &ctx,
        CreateCartInput {
            store_id: None,
            sales_channel_id: None,
            region_id: None,
            customer_id: Some(customer_id),
            company_id: None,
            preferred_stock_location_id: None,
            session_token: "cust_sess_123456".to_string(),
            email: Some("buyer@bharat.in".to_string()),
            currency_code: CurrencyCode::INR,
            locale: Some("en-IN".to_string()),
            shipping_pincode: Some(pincode.to_string()),
            use_shipping_as_billing: true,
            shipping_address: Some(sample_in_addr(pincode, "+919820011223", "42 Linking Road, Bandra")),
            billing_address: None,
            free_shipping_threshold_minor: None,
            ttl_ms: 86_400_000,
            idempotency_key: None,
            metadata: Map::new(),
            items: lines,
        },
        &HashSet::new(),
        now_ms,
    ))
    .expect("create customer cart");

    let mut seen_groups: Vec<(Option<SellerId>, Option<ShippingProfileId>)> = Vec::new();
    for item in &cart.items {
        let pair = (item.seller_id.clone(), item.shipping_profile_id.clone());
        if !seen_groups.contains(&pair) {
            seen_groups.push(pair);
        }
    }
    for (idx, (seller_id, prof)) in seen_groups.into_iter().enumerate() {
        cart = block_on(CartModuleService::add_shipping_method(
            store,
            sink,
            &ctx,
            &cart.cart.id,
            AddShippingMethodInput {
                expected_cart_version: cart.cart.version,
                seller_id,
                shipping_option_id: None,
                shipping_profile_id: prof,
                collection_point_id: None,
                external_shipping_method_id: None,
                name: format!("Standard Surface #{}", idx + 1),
                description: None,
                amount_minor: if idx == 0 { ship_minor } else { 0 },
                is_tax_inclusive: false,
                data: Map::new(),
                metadata: Map::new(),
            },
            None,
            now_ms + 10 + i64::try_from(idx).unwrap_or(0),
        ))
        .expect("add shipping");
    }

    let tax_lines: Vec<ReplaceTaxLineInput> = cart
        .items
        .iter()
        .map(|i| ReplaceTaxLineInput {
            target_id: i.id.to_string(),
            tax_rate_id: None,
            code: "CGST9".to_string(),
            description: Some("9% CGST".to_string()),
            rate_ppm: 90_000,
            amount_minor: None,
            tax_component: TaxComponent::Cgst,
            provider_id: None,
            data: Map::new(),
            metadata: Map::new(),
        })
        .collect();
    block_on(CartModuleService::sync_adjustments_and_tax_lines(
        store, sink, &ctx, &cart.cart.id, cart.cart.version, vec![], vec![], tax_lines, vec![], now_ms + 20,
    ))
    .expect("sync tax")
}

pub fn place_prepaid_order_fixture(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    shop_id: &ShopId,
    customer_id: CustomerId,
    unit_price_minor: i64,
    qty: i64,
    now_ms: i64,
) -> HydratedOrderGroupDto {
    let cart = build_ready_customer_cart(
        store,
        sink,
        shop_id,
        customer_id.clone(),
        "400001",
        vec![sample_cart_line("Cotton Kurta", qty, unit_price_minor, None)],
        5_000,
        now_ms,
    );
    let ctx = storefront_ctx(shop_id.clone(), Some(customer_id));
    let mut map = HashMap::new();
    if let Some(sm) = cart.shipping_methods.first()
        && let Some(opt) = &sm.shipping_option_id
    {
        map.insert(opt.clone(), sm.seller_id.clone());
    }
    let mut input = PlaceOrderFromCartInput {
        cart_id: cart.cart.id.clone(),
        expected_cart_version: cart.cart.version,
        payment_mode: OrderPaymentMode::Prepaid,
        payment_covered_minor: Some(cart.totals.total_minor),
        option_seller_map: map,
        ..Default::default()
    };
    input.guest_lookup_token = Some("guest_tok_12345678".to_string());
    block_on(OrderModuleService::place_order_from_cart_occ(
        store, sink, &ctx, input, None, now_ms + 50,
    ))
    .expect("place prepaid order")
}

pub fn sample_draft_line(title: &str, unit_price: i64, qty: i64, cost: i64) -> DraftOrderLineInput {
    DraftOrderLineInput {
        variant_id: Some(VariantId::new()),
        product_id: Some(ProductId::new()),
        seller_id: None,
        shipping_profile_id: None,
        line_kind: CartLineKind::Product,
        title: title.to_string(),
        sku: Some("SKU-DFT-01".to_string()),
        barcode: Some("8909990001112".to_string()),
        hsn_code: Some("6205".to_string()),
        tax_category: OrderTaxCategory::Taxable,
        quantity: qty,
        unit_price_minor: unit_price,
        compare_at_unit_price_minor: None,
        cost_minor: cost,
        discount_minor: 0,
        is_tax_inclusive: false,
        requires_shipping: true,
        tax_lines: Vec::new(),
        metadata: Map::new(),
    }
}

pub fn sample_draft_addr(pincode: &str, phone: &str) -> DraftOrderAddressInput {
    DraftOrderAddressInput {
        customer_address_id: None,
        company: None,
        first_name: Some("Aditi".to_string()),
        last_name: Some("Rao".to_string()),
        address_1: Some("100 Indiranagar 12th Main".to_string()),
        address_2: None,
        city: Some("Bengaluru".to_string()),
        country_code: "IN".to_string(),
        province: Some("KA".to_string()),
        postal_code: Some(pincode.to_string()),
        phone: Some(phone.to_string()),
        metadata: Map::new(),
    }
}
