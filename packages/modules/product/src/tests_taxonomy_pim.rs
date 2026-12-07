#![allow(clippy::expect_used)]

use crate::inputs::{
    AssignAttributeValueInput, CreateAttributeInput, CreateCategoryInput, CreateCollectionInput,
    CreateProductInput, ProductFilter, SmartCandidateSnapshot, StageCsvImportInput,
    UpdateCategoryInput, UpdateCollectionInput,
};
use crate::models::{CollectionMode, MatchMode, ProductStatus, SmartRule};
use crate::service::ProductService;
use crate::tests::setup_product_store;
use futures::executor::block_on;
use storeos_kernel::types::{EngineError, Paise};

#[test]
fn category_tree_mpath_cycle_guard_and_descendant_filtering_work() {
    let (store, sink, _shop, ctx) = setup_product_store();
    let apparel = block_on(ProductService::create_category(
        &store,
        &sink,
        &ctx,
        CreateCategoryInput {
            name: "Apparel".to_string(),
            is_active: true,
            ..Default::default()
        },
        4_000,
    ))
    .expect("apparel");
    let men = block_on(ProductService::create_category(
        &store,
        &sink,
        &ctx,
        CreateCategoryInput {
            name: "Men".to_string(),
            parent_category_id: Some(apparel.id.clone()),
            is_active: true,
            ..Default::default()
        },
        4_100,
    ))
    .expect("men");
    let women = block_on(ProductService::create_category(
        &store,
        &sink,
        &ctx,
        CreateCategoryInput {
            name: "Women".to_string(),
            parent_category_id: Some(apparel.id.clone()),
            is_active: true,
            ..Default::default()
        },
        4_200,
    ))
    .expect("women");
    let kurtas = block_on(ProductService::create_category(
        &store,
        &sink,
        &ctx,
        CreateCategoryInput {
            name: "Kurtas".to_string(),
            parent_category_id: Some(men.id.clone()),
            is_active: true,
            ..Default::default()
        },
        4_300,
    ))
    .expect("kurtas");
    assert!(kurtas.mpath.starts_with(&men.mpath));

    let cycle = block_on(ProductService::update_category(
        &store,
        &sink,
        &ctx,
        &apparel.id,
        UpdateCategoryInput {
            parent_category_id: Some(Some(kurtas.id.clone())),
            ..Default::default()
        },
        4_400,
    ));
    assert!(matches!(
        cycle,
        Err(EngineError::Validation { code: "INVALID_CATEGORY_CYCLE", .. })
    ));

    let _prod = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "Festive Kurta".to_string(),
            status: Some(ProductStatus::Active),
            category_ids: vec![kurtas.id.clone()],
            ..Default::default()
        },
        4_500,
    ))
    .expect("product");

    let by_root = block_on(ProductService::list_and_count_products(
        &store,
        &ctx,
        &ProductFilter {
            category_id: Some(apparel.id.clone()),
            include_descendant_categories: true,
            ..Default::default()
        },
        4_600,
    ))
    .expect("descendant query");
    assert_eq!(by_root.count, 1);

    let moved_men = block_on(ProductService::update_category(
        &store,
        &sink,
        &ctx,
        &men.id,
        UpdateCategoryInput {
            parent_category_id: Some(Some(women.id.clone())),
            ..Default::default()
        },
        4_700,
    ))
    .expect("move men under women");
    let updated_kurtas =
        block_on(ProductService::get_category(&store, &ctx, &kurtas.id)).expect("refetch kurtas");
    assert!(updated_kurtas.mpath.starts_with(&moved_men.mpath));
    assert!(updated_kurtas.mpath.starts_with(&women.mpath));
}

#[test]
fn convertible_smart_collection_facets_csv_import_and_formula_safe_exports_work() {
    let (store, sink, _shop, ctx) = setup_product_store();
    let coll = block_on(ProductService::create_collection(
        &store,
        &sink,
        &ctx,
        CreateCollectionInput {
            title: "Summer Line".to_string(),
            collection_mode: Some(CollectionMode::Manual),
            ..Default::default()
        },
        5_000,
    ))
    .expect("manual coll");
    assert_eq!(coll.collection_mode, CollectionMode::Manual);

    let smart = block_on(ProductService::update_collection(
        &store,
        &sink,
        &ctx,
        &coll.id,
        UpdateCollectionInput {
            collection_mode: Some(CollectionMode::Smart),
            match_mode: Some(MatchMode::All),
            rules: Some(vec![
                SmartRule::TagEquals("summer".to_string()),
                SmartRule::PriceGtPaise(50_000),
                SmartRule::InventoryStockGt(0),
            ]),
            ..Default::default()
        },
        5_100,
    ))
    .expect("convert manual to smart");
    assert_eq!(smart.collection_mode, CollectionMode::Smart);

    let fabric = block_on(ProductService::create_attribute(
        &store,
        &sink,
        &ctx,
        CreateAttributeInput {
            name: "Fabric".to_string(),
            is_filterable: true,
            values: vec!["Cotton".to_string(), "Linen".to_string()],
            ..Default::default()
        },
        5_150,
    ))
    .expect("attr");

    let p1 = block_on(ProductService::create_product(
        &store,
        &sink,
        &ctx,
        CreateProductInput {
            title: "=CMD('calc') Malicious Title".to_string(),
            status: Some(ProductStatus::Active),
            mrp_minor: Some(Paise(90_000)),
            hs_code: Some("620520".to_string()),
            ..Default::default()
        },
        5_200,
    ))
    .expect("p1");

    block_on(ProductService::assign_attribute_value(
        &store,
        &sink,
        &ctx,
        AssignAttributeValueInput {
            product_id: p1.id.clone(),
            attribute_id: fabric.id.clone(),
            value_text: "Cotton".to_string(),
            is_filterable_visible: true,
        },
        5_250,
    ))
    .expect("assign facet");

    let buckets = block_on(ProductService::compute_facet_buckets(&store, &ctx)).expect("buckets");
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets.first().expect("bucket").value, "Cotton");

    let synced = block_on(ProductService::sync_smart_collection(
        &store,
        &sink,
        &ctx,
        &smart.id,
        &[SmartCandidateSnapshot {
            product_id: p1.id.clone(),
            tags: vec!["Summer".to_string()],
            product_type: Some("Shirt".to_string()),
            vendor: None,
            min_price_paise: 85_000,
            available_stock: 10,
        }],
        5_300,
    ))
    .expect("sync");
    assert_eq!(synced, 1);

    let in_coll = block_on(ProductService::list_and_count_products(
        &store,
        &ctx,
        &ProductFilter {
            collection_id: Some(smart.id),
            attribute_filter: Some((fabric.id, "cotton".to_string())),
            include_relations: true,
            ..Default::default()
        },
        5_350,
    ))
    .expect("filter by coll + attr");
    assert_eq!(in_coll.count, 1);

    let csv_out = ProductService::export_products_csv(&in_coll.items);
    assert!(csv_out.contains("'=CMD('calc') Malicious Title"));
    let xlsx_bytes = ProductService::export_products_xlsx(&in_coll.items).expect("xlsx");
    assert!(xlsx_bytes.starts_with(b"PK"));

    let staged = block_on(ProductService::stage_csv_import(
        &store,
        &sink,
        &ctx,
        StageCsvImportInput {
            csv_text: "title,sku,mrp_minor,hs_code,origin_country\nKhadi Scarf,KHD-01,79900,6214,IN\nBad Neg,BAD-02,-50,6214,IN".to_string(),
        },
        5_400,
    ))
    .expect("stage csv");
    assert_eq!(staged.total_rows, 2);
    assert_eq!(staged.valid_rows, 1);
    assert_eq!(staged.error_count, 1);

    let imported_ids = block_on(ProductService::commit_staged_import(
        &store,
        &sink,
        &ctx,
        &staged.id,
        5_500,
    ))
    .expect("commit csv");
    assert_eq!(imported_ids.len(), 1);
    let double = block_on(ProductService::commit_staged_import(
        &store,
        &sink,
        &ctx,
        &staged.id,
        5_550,
    ));
    assert!(matches!(double, Err(EngineError::Conflict { .. })));

    // Live Excel Smart Grid: custom schema [+ Add Column], property label, view config, styled XLSX & inline batch cell edit
    let col = block_on(ProductService::register_custom_schema_field(
        &store,
        &sink,
        &ctx,
        crate::RegisterCustomSchemaFieldInput {
            entity_scope: "PRODUCT".to_string(),
            column_key: "gst_slab".to_string(),
            field_type: crate::CustomFieldType::Text,
            label: "GST Slab %".to_string(),
            is_filterable: true,
        },
        5_600,
    ))
    .expect("schema col");
    let lbl = block_on(ProductService::upsert_property_label(
        &store,
        &ctx,
        crate::UpsertPropertyLabelInput {
            entity_scope: "PRODUCT".to_string(),
            property_key: "gst_slab".to_string(),
            display_label: "Tax Slab".to_string(),
        },
        5_610,
    ))
    .expect("label");
    assert_eq!(lbl.display_label, "Tax Slab");

    let view = block_on(ProductService::save_smart_view(
        &store,
        &sink,
        &ctx,
        crate::SaveSmartViewInput {
            entity_scope: "PRODUCT".to_string(),
            name: "Catalog Excel Grid".to_string(),
            view_mode: crate::SmartViewMode::Grid,
            set_active: true,
            configuration: serde_json::json!({ "columns": ["title", "mrp_minor", "gst_slab"] })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        },
        5_620,
    ))
    .expect("save view");
    assert!(view.is_active);
    let views = block_on(ProductService::list_smart_views(&store, &ctx, "PRODUCT")).expect("views");
    assert_eq!(views.len(), 1);

    let first_imp = imported_ids.first().expect("first imported product").clone();
    let edited = block_on(ProductService::apply_live_grid_edits(
        &store,
        &sink,
        &ctx,
        vec![crate::LiveGridCellEditInput {
            product_id: first_imp.clone(),
            expected_version: 1,
            title: Some("Khadi Scarf Pro".to_string()),
            mrp_minor: Some(Some(Paise(89_900))),
            hs_code: None,
            origin_country: None,
            custom_fields_patch: Some(
                serde_json::json!({ "gst_slab": "5%" })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ),
        }],
        5_650,
    ))
    .expect("live grid edit");
    assert_eq!(edited, 1);

    let updated_prod = block_on(ProductService::retrieve_product(&store, &ctx, &first_imp, 5_660))
        .expect("retrieve edited");
    assert_eq!(updated_prod.title, "Khadi Scarf Pro");
    assert_eq!(updated_prod.custom_fields.get("gst_slab").and_then(|v| v.as_str()), Some("5%"));

    let styled_xlsx = ProductService::export_products_xlsx_with_schema(
        &[updated_prod],
        std::slice::from_ref(&col),
        &[lbl],
    )
    .expect("styled schema xlsx");
    assert!(styled_xlsx.starts_with(b"PK\x03\x04"));
    let tpl_xlsx = ProductService::export_import_template_xlsx(&[col]).expect("tpl xlsx");
    assert!(tpl_xlsx.starts_with(b"PK\x03\x04"));
}
