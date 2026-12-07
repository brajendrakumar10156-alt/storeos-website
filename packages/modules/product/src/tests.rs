#![allow(clippy::expect_used)]

use crate::inputs::{
    AddOptionExclusionInput, CreateComboInput, CreateCrossSellInput, CreateImageInput,
    CreateOptionInput, CreateOptionValueInput, CreateProductInput, CreateSwatchInput,
    CreateVariantInput, GenerateMatrixInput, LinkVariantInventoryInput, ProductFilter,
    RegisterCustomSchemaFieldInput, UpdateProductInput,
};
use crate::migrations::apply_migrations;
use crate::models::{
    CrossSellKind, CustomFieldType, FulfillmentMode, OptionDisplayType, ProductKind,
    ProductStatus, VariantCreationMode,
};
use crate::service::ProductService;
use crate::test_sqlite::RealSqliteStore;
use futures::executor::block_on;
use serde_json::{Map, Value};
use storeos_inventory::{CreateInventoryItemInput, InventoryService, UnitScale};
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{EngineError, Paise, RequestContext, ShopId};
use storeos_mod_common::testing::test_owner_ctx;

pub(crate) fn setup_product_store() -> (RealSqliteStore, MemoryEventSink, ShopId, RequestContext) {
    let store = RealSqliteStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());
    block_on(apply_migrations(&store, 1_000)).expect("product ddl");
    block_on(storeos_inventory::apply_migrations(&store, 1_000)).expect("inv ddl");
    block_on(storeos_sales_channel::apply_migrations(&store, 1_000)).expect("sc ddl");
    (store, sink, shop, ctx)
}

#[test]
fn product_crud_xss_strip_custom_schema_occ_and_auto_301_redirect_work() {
    let (store, sink, _shop, ctx) = setup_product_store();
    block_on(apply_migrations(&store, 1_500)).expect("idempotent migrations");

    let field = block_on(ProductService::register_custom_schema_field(
        &store,
        &sink,
        &ctx,
        RegisterCustomSchemaFieldInput {
            entity_scope: "PRODUCT".to_string(),
            column_key: "fabric_gsm".to_string(),
            field_type: CustomFieldType::Integer,
            label: "Fabric GSM".to_string(),
            is_filterable: true,
        },
        2_000,
    ))
    .expect("custom schema col");
    assert_eq!(field.column_key, "fabric_gsm");

    let mut bad_cf = Map::new();
    bad_cf.insert("unknown_col".to_string(), Value::String("x".to_string()));
    let bad_err = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Bad".to_string(),
            custom_fields: Some(bad_cf),
            ..Default::default()
        },
        2_100,
    ));
    assert!(matches!(
        bad_err,
        Err(EngineError::Validation { code: "UNKNOWN_CUSTOM_FIELD", .. })
    ));

    let mut good_cf = Map::new();
    good_cf.insert("fabric_gsm".to_string(), Value::Number(240.into()));
    let prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Jaipur Handloom Kurta".to_string(),
            description_html: Some(
                "<p onclick=\"alert(1)\">Pure Cotton</p><script>steal()</script>".to_string(),
            ),
            mrp_minor: Some(Paise(149_900)),
            hs_code: Some("620520".to_string()),
            origin_country: Some("in".to_string()),
            manufacturer_info: Some("Craft Looms Jaipur".to_string()),
            net_quantity_label: Some("1 Unit".to_string()),
            product_kind: Some(ProductKind::Goods),
            fulfillment_mode: Some(FulfillmentMode::Physical),
            status: Some(ProductStatus::Active),
            custom_fields: Some(good_cf),
            ..Default::default()
        },
        2_200,
    ))
    .expect("create kurta");

    assert_eq!(prod.handle, "jaipur-handloom-kurta");
    assert!(!prod.description_html.as_deref().unwrap_or("").contains("<script"));
    assert!(!prod.description_html.as_deref().unwrap_or("").contains("onclick"));
    assert_eq!(prod.description_teaser.as_deref(), Some("Pure Cotton"));
    assert_eq!(prod.origin_country.as_deref(), Some("IN"));

    let updated = block_on(ProductService::update_product(
        &store,
        &sink,
        &ctx,
        &prod.id,
        UpdateProductInput {
            expected_version: Some(1),
            handle: Some("cotton-kurta-jaipur".to_string()),
            mark_as_topseller: Some(true),
            ..Default::default()
        },
        2_500,
    ))
    .expect("update handle");
    assert_eq!(updated.version, 2);
    assert!(updated.mark_as_topseller);

    let redirect = block_on(ProductService::resolve_redirect(
        &store,
        &ctx,
        "/products/jaipur-handloom-kurta",
    ))
    .expect("resolve")
    .expect("auto redirect created");
    assert_eq!(redirect.to_path, "/products/cotton-kurta-jaipur");
    assert_eq!(redirect.status_code, 301);

    let stale = block_on(ProductService::update_product(
        &store,
        &sink,
        &ctx,
        &prod.id,
        UpdateProductInput {
            expected_version: Some(1),
            title: Some("Stale Write".to_string()),
            ..Default::default()
        },
        2_600,
    ));
    assert!(matches!(stale, Err(EngineError::Conflict { .. })));

    let listed = block_on(ProductService::list_and_count_products(
        &store,
        &ctx,
        &ProductFilter {
            q: Some("cotton-kurta".to_string()),
            include_relations: true,
            ..Default::default()
        },
        2_700,
    ))
    .expect("list");
    assert_eq!(listed.count, 1);
}

#[test]
fn options_exclusions_matrix_inventory_link_bounds_combos_and_swatches_work() {
    let (store, sink, _shop, ctx) = setup_product_store();
    let swatch = block_on(ProductService::upsert_swatch(
        &store,
        &sink,
        &ctx,
        CreateSwatchInput {
            name: "Ivory Cream".to_string(),
            hex_color: Some("#fffdd0".to_string()),
            texture_url: None,
        },
        3_000,
    ))
    .expect("swatch");
    assert_eq!(swatch.hex_color.as_deref(), Some("#FFFDD0"));
    assert_eq!(swatch.ink_hex.as_deref(), Some("#111111"));

    let prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Linen Shirt".to_string(),
            mrp_minor: Some(Paise(100_000)),
            is_closeout: false,
            status: Some(ProductStatus::Active),
            ..Default::default()
        },
        3_100,
    ))
    .expect("shirt");

    let color_opt = block_on(ProductService::create_option(
        &store,
        &sink,
        &ctx,
        CreateOptionInput {
            product_id: prod.id.clone(),
            title: "Color".to_string(),
            display_type: Some(OptionDisplayType::Color),
            create_variants_mode: Some(VariantCreationMode::Always),
            is_exclusive: false,
            position: 1,
            values: vec![
                CreateOptionValueInput {
                    value: "Red".to_string(),
                    color_hex: Some("#990000".to_string()),
                    price_extra_minor: Some(Paise(0)),
                    ..Default::default()
                },
                CreateOptionValueInput {
                    value: "White".to_string(),
                    color_hex: Some("#ffffff".to_string()),
                    price_extra_minor: Some(Paise(0)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        3_200,
    ))
    .expect("color opt");
    assert_eq!(color_opt.values.len(), 2);

    let lock_err = block_on(ProductService::update_option_exclusivity(
        &store,
        &sink,
        &ctx,
        &color_opt.id,
        true,
        3_250,
    ));
    assert!(matches!(
        lock_err,
        Err(EngineError::Validation { code: "CANNOT_LOCK_GLOBAL_OPTION", .. })
    ));

    let size_opt = block_on(ProductService::create_option(
        &store,
        &sink,
        &ctx,
        CreateOptionInput {
            product_id: prod.id.clone(),
            title: "Size".to_string(),
            display_type: Some(OptionDisplayType::Pills),
            create_variants_mode: Some(VariantCreationMode::Always),
            is_exclusive: true,
            position: 2,
            values: vec![
                CreateOptionValueInput {
                    value: "M".to_string(),
                    price_extra_minor: Some(Paise(0)),
                    ..Default::default()
                },
                CreateOptionValueInput {
                    value: "XL".to_string(),
                    price_extra_minor: Some(Paise(10_000)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        3_300,
    ))
    .expect("size opt");

    let red_id = color_opt.values.first().expect("red").id.clone();
    let xl_id = size_opt.values.get(1).expect("xl").id.clone();
    block_on(ProductService::add_option_exclusion(
        &store,
        &sink,
        &ctx,
        AddOptionExclusionInput {
            product_id: prod.id.clone(),
            option_value_a_id: red_id.clone(),
            option_value_b_id: xl_id.clone(),
        },
        3_350,
    ))
    .expect("exclude Red+XL");

    let excluded_direct = block_on(ProductService::create_variant(
        &store,
        &sink,
        &ctx,
        CreateVariantInput {
            product_id: prod.id.clone(),
            title: "Red / XL".to_string(),
            option_value_ids: vec![red_id, xl_id],
            ..Default::default()
        },
        3_360,
    ));
    assert!(matches!(
        excluded_direct,
        Err(EngineError::Validation { code: "EXCLUDED_OPTION_COMBINATION", .. })
    ));

    let matrix = block_on(ProductService::generate_variants_matrix(
        &store,
        &sink,
        &ctx,
        GenerateMatrixInput {
            product_id: prod.id.clone(),
            sku_prefix: Some("lin-sh".to_string()),
            option_ids: vec![],
        },
        3_400,
    ))
    .expect("matrix");
    assert_eq!(matrix.len(), 3);
    assert_eq!(matrix.first().and_then(|v| v.sku.as_deref()), Some("LIN-SH-001"));

    let pack_var = block_on(ProductService::create_variant(
        &store,
        &sink,
        &ctx,
        CreateVariantInput {
            product_id: prod.id.clone(),
            title: "Wholesale Pack".to_string(),
            sku: Some("LIN-PACK-01".to_string()),
            min_purchase: Some(2),
            max_purchase: Some(9),
            purchase_steps: Some(2),
            ..Default::default()
        },
        3_500,
    ))
    .expect("wholesale variant");
    let bounds = block_on(ProductService::compute_purchase_bounds(
        &store,
        &ctx,
        &pack_var.id,
        None,
    ))
    .expect("bounds");
    assert_eq!(bounds.max_purchase, 8);
    assert_eq!(bounds.valid_step_sample, vec![2, 4, 6, 8]);

    let inv_items = block_on(InventoryService::create_inventory_items(
        &store,
        &sink,
        &ctx,
        vec![CreateInventoryItemInput {
            sku: "LIN-COMP-1".to_string(),
            unit_scale: UnitScale::Units,
            ..Default::default()
        }],
        3_600,
    ))
    .expect("inv item");
    let inv_link = block_on(ProductService::link_variant_inventory_item(
        &store,
        &sink,
        &ctx,
        LinkVariantInventoryInput {
            variant_id: pack_var.id.clone(),
            inventory_item_id: inv_items.first().expect("item").id.clone(),
            required_quantity: 2,
        },
        3_650,
    ))
    .expect("link inv");
    assert_eq!(inv_link.required_quantity, 2);

    let img = block_on(ProductService::add_product_image(
        &store,
        &sink,
        &ctx,
        CreateImageInput {
            product_id: prod.id.clone(),
            url: "https://cdn.example.in/linen-1.webp".to_string(),
            is_cover: true,
            rank: 0,
            ..Default::default()
        },
        3_700,
    ))
    .expect("cover image");
    assert!(img.is_cover);

    let accessory = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Linen Pocket Square".to_string(),
            status: Some(ProductStatus::Active),
            ..Default::default()
        },
        3_750,
    ))
    .expect("accessory");
    let cs = block_on(ProductService::link_cross_sell(
        &store,
        &sink,
        &ctx,
        CreateCrossSellInput {
            product_id: prod.id.clone(),
            target_product_id: accessory.id.clone(),
            relation_kind: CrossSellKind::Accessory,
            sort_order: 1,
        },
        3_800,
    ))
    .expect("cross sell");
    assert_eq!(cs.relation_kind, CrossSellKind::Accessory);

    let combo = block_on(ProductService::create_combo_group(
        &store,
        &sink,
        &ctx,
        CreateComboInput {
            name: "Festive Gift Set".to_string(),
            sequence: 1,
            min_choices: 1,
            max_choices: 2,
            items: vec![(prod.id, Paise(0)), (accessory.id, Paise(5_000))],
        },
        3_900,
    ))
    .expect("combo");
    assert_eq!(combo.items.len(), 2);
}

#[test]
fn update_product_persists_all_metadata_and_soft_delete_cascades_children() {
    use storeos_kernel::db::SqlStore;
    use storeos_kernel::types::{ProductCategoryId, ProductTypeId};
    let (store, sink, shop, ctx) = setup_product_store();

    let prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Organic Cotton Tee".to_string(),
            status: Some(ProductStatus::Draft),
            ..Default::default()
        },
        1_000,
    ))
    .expect("create prod");

    let tid = ProductTypeId::new();
    let cid = ProductCategoryId::new();
    let updated = block_on(ProductService::update_product(
        &store,
        &sink,
        &ctx,
        &prod.id,
        UpdateProductInput {
            expected_version: Some(prod.version),
            subtitle: Some(Some("Combed 240 GSM".to_string())),
            type_id: Some(Some(tid.clone())),
            main_category_id: Some(Some(cid.clone())),
            hs_code: Some(Some("61091000".to_string())),
            net_quantity_label: Some(Some("1 Unit".to_string())),
            restock_time_days: Some(Some(7)),
            seo_title: Some(Some("Organic Tee | Brand".to_string())),
            seo_description: Some(Some("100% GOTS cotton".to_string())),
            ..Default::default()
        },
        2_000,
    ))
    .expect("update 8 fields");

    assert_eq!(updated.subtitle.as_deref(), Some("Combed 240 GSM"));
    assert_eq!(updated.type_id.as_ref(), Some(&tid));
    assert_eq!(updated.main_category_id.as_ref(), Some(&cid));
    assert_eq!(updated.hs_code.as_deref(), Some("61091000"));
    assert_eq!(updated.net_quantity_label.as_deref(), Some("1 Unit"));
    assert_eq!(updated.restock_time_days, Some(7));
    assert_eq!(updated.seo_title.as_deref(), Some("Organic Tee | Brand"));
    assert_eq!(updated.seo_description.as_deref(), Some("100% GOTS cotton"));

    let opt = block_on(ProductService::create_option(
        &store,
        &sink,
        &ctx,
        CreateOptionInput {
            product_id: prod.id.clone(),
            title: "Size".to_string(),
            display_type: Some(OptionDisplayType::Pills),
            create_variants_mode: Some(VariantCreationMode::Always),
            is_exclusive: true,
            position: 0,
            values: vec![CreateOptionValueInput {
                value: "M".to_string(),
                ..Default::default()
            }],
            metadata: Some(Map::new()),
        },
        2_500,
    ))
    .expect("opt");
    assert_eq!(opt.values.len(), 1);

    block_on(ProductService::soft_delete_product(
        &store, &sink, &ctx, &prod.id, 3_000,
    ))
    .expect("soft delete");

    let live_opt_vals = block_on(store.query_all(
        "SELECT id FROM product_option_values WHERE shop_id = ? AND deleted_at_ms IS NULL",
        vec![(&shop).into()],
    ))
    .expect("query opt vals")
    .rows
    .len();
    assert_eq!(live_opt_vals, 0);
}
