//! Fail-closed row decoders and storefront redaction guards for core product entities.

pub use crate::taxonomy_decoders::{
    decode_attribute_row, decode_attribute_value_row, decode_category_row, decode_collection_row,
    decode_custom_schema_row, decode_import_preview_row, decode_redirect_row, decode_swatch_row,
    decode_tag_row, decode_type_row, CATEGORY_SELECT_COLS, COLLECTION_SELECT_COLS,
};
use crate::models::{
    CrossSellKind, FulfillmentMode, OptionDisplayType, ProductComboDto, ProductComboItemDto,
    ProductCrossSellDto, ProductDownloadDto, ProductDto, ProductImageDto, ProductKind,
    ProductOptionDto, ProductOptionValueDto, ProductStatus, ProductVariantDto,
    VariantCreationMode, VariantInventoryLinkDto,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, Paise, RequestContext, UlidId};
use storeos_mod_common::{
    is_storefront_actor, row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str,
    row_opt_typed_id, row_paise, row_str, row_typed_id,
};

pub const PRODUCT_SELECT_COLS: &str = "id, shop_id, seller_id, title, subtitle, handle, description_html, description_teaser, is_giftcard, discountable, product_kind, fulfillment_mode, status, moderation_reason, thumbnail, type_id, main_category_id, canonical_product_id, mrp_minor, weight_grams, length_mm, height_mm, width_mm, hs_code, origin_country, manufacturer_info, packer_info, importer_info, net_quantity_label, shelf_life_days, guarantee_months, is_closeout, mark_as_topseller, restock_time_days, release_at_ms, discontinue_at_ms, seo_title, seo_description, custom_fields_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms";

pub const VARIANT_SELECT_COLS: &str = "id, shop_id, product_id, seller_id, title, sku, barcode, ean, upc, allow_backorder, manage_inventory, requires_lot_tracking, variant_rank, mrp_minor, min_purchase, max_purchase, purchase_steps, purchase_unit, reference_unit, weight_grams, length_mm, height_mm, width_mm, hs_code, origin_country, thumbnail, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms";

fn redact_storefront_meta(meta: &mut Map<String, Value>, storefront: bool) {
    if !storefront {
        return;
    }
    for key in [
        "cost_paise",
        "cogs_paise",
        "margin_paise",
        "supplier_cost",
        "internal_notes",
        "wholesale_cost",
    ] {
        meta.remove(key);
    }
}

pub fn decode_product_row(
    row: &Map<String, Value>,
    ctx: &RequestContext,
) -> Result<ProductDto, EngineError> {
    let storefront = is_storefront_actor(&ctx.actor);
    let mut metadata = row_json_map(row, "metadata_json")?;
    redact_storefront_meta(&mut metadata, storefront);

    let status_str = row_str(row, "status")?;
    let status = ProductStatus::parse_str(&status_str)
        .ok_or_else(|| EngineError::Permanent(format!("Unknown product status: {status_str}")))?;
    let kind_str = row_str(row, "product_kind")?;
    let product_kind = ProductKind::parse_str(&kind_str)
        .ok_or_else(|| EngineError::Permanent(format!("Unknown product_kind: {kind_str}")))?;
    let mode_str = row_str(row, "fulfillment_mode")?;
    let fulfillment_mode = FulfillmentMode::parse_str(&mode_str)
        .ok_or_else(|| EngineError::Permanent(format!("Unknown fulfillment_mode: {mode_str}")))?;

    Ok(ProductDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        title: row_str(row, "title")?,
        subtitle: row_opt_str(row, "subtitle"),
        handle: row_str(row, "handle")?,
        description_html: row_opt_str(row, "description_html"),
        description_teaser: row_opt_str(row, "description_teaser"),
        is_giftcard: row_bool(row, "is_giftcard")?,
        discountable: row_bool(row, "discountable")?,
        product_kind,
        fulfillment_mode,
        status,
        moderation_reason: if storefront { None } else { row_opt_str(row, "moderation_reason") },
        thumbnail: row_opt_str(row, "thumbnail"),
        type_id: row_opt_typed_id(row, "type_id")?,
        main_category_id: row_opt_typed_id(row, "main_category_id")?,
        canonical_product_id: row_opt_typed_id(row, "canonical_product_id")?,
        mrp_minor: row_opt_i64(row, "mrp_minor").map(Paise),
        weight_grams: row_opt_i64(row, "weight_grams"),
        length_mm: row_opt_i64(row, "length_mm"),
        height_mm: row_opt_i64(row, "height_mm"),
        width_mm: row_opt_i64(row, "width_mm"),
        hs_code: row_opt_str(row, "hs_code"),
        origin_country: row_opt_str(row, "origin_country"),
        manufacturer_info: row_opt_str(row, "manufacturer_info"),
        packer_info: row_opt_str(row, "packer_info"),
        importer_info: row_opt_str(row, "importer_info"),
        net_quantity_label: row_opt_str(row, "net_quantity_label"),
        shelf_life_days: row_opt_i64(row, "shelf_life_days"),
        guarantee_months: row_opt_i64(row, "guarantee_months"),
        is_closeout: row_bool(row, "is_closeout")?,
        mark_as_topseller: row_bool(row, "mark_as_topseller")?,
        restock_time_days: row_opt_i64(row, "restock_time_days"),
        release_at_ms: row_opt_i64(row, "release_at_ms"),
        discontinue_at_ms: row_opt_i64(row, "discontinue_at_ms"),
        seo_title: row_opt_str(row, "seo_title"),
        seo_description: row_opt_str(row, "seo_description"),
        custom_fields: row_json_map(row, "custom_fields_json")?,
        metadata,
        variants: Vec::new(),
        options: Vec::new(),
        images: Vec::new(),
        category_ids: Vec::new(),
        collection_ids: Vec::new(),
        tag_ids: Vec::new(),
        attribute_values: Vec::new(),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_variant_row(
    row: &Map<String, Value>,
    ctx: &RequestContext,
) -> Result<ProductVariantDto, EngineError> {
    let storefront = is_storefront_actor(&ctx.actor);
    let mut metadata = row_json_map(row, "metadata_json")?;
    redact_storefront_meta(&mut metadata, storefront);
    Ok(ProductVariantDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        product_id: row_typed_id(row, "product_id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        title: row_str(row, "title")?,
        sku: row_opt_str(row, "sku"),
        barcode: row_opt_str(row, "barcode"),
        ean: row_opt_str(row, "ean"),
        upc: row_opt_str(row, "upc"),
        allow_backorder: row_bool(row, "allow_backorder")?,
        manage_inventory: row_bool(row, "manage_inventory")?,
        requires_lot_tracking: row_bool(row, "requires_lot_tracking")?,
        variant_rank: row_i64(row, "variant_rank")?,
        mrp_minor: row_opt_i64(row, "mrp_minor").map(Paise),
        min_purchase: row_i64(row, "min_purchase")?,
        max_purchase: row_opt_i64(row, "max_purchase"),
        purchase_steps: row_i64(row, "purchase_steps")?,
        purchase_unit: row_opt_str(row, "purchase_unit"),
        reference_unit: row_opt_str(row, "reference_unit"),
        weight_grams: row_opt_i64(row, "weight_grams"),
        length_mm: row_opt_i64(row, "length_mm"),
        height_mm: row_opt_i64(row, "height_mm"),
        width_mm: row_opt_i64(row, "width_mm"),
        hs_code: row_opt_str(row, "hs_code"),
        origin_country: row_opt_str(row, "origin_country"),
        thumbnail: row_opt_str(row, "thumbnail"),
        metadata,
        option_value_ids: Vec::new(),
        inventory_links: Vec::new(),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_option_row(row: &Map<String, Value>) -> Result<ProductOptionDto, EngineError> {
    let dt = row_str(row, "display_type")?;
    let cm = row_str(row, "create_variants_mode")?;
    Ok(ProductOptionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        product_id: row_typed_id(row, "product_id")?,
        title: row_str(row, "title")?,
        display_type: OptionDisplayType::parse_str(&dt)
            .ok_or_else(|| EngineError::Permanent(format!("Unknown option display_type: {dt}")))?,
        create_variants_mode: VariantCreationMode::parse_str(&cm)
            .ok_or_else(|| EngineError::Permanent(format!("Unknown create_variants_mode: {cm}")))?,
        is_exclusive: row_bool(row, "is_exclusive")?,
        position: row_i64(row, "position")?,
        metadata: row_json_map(row, "metadata_json")?,
        values: Vec::new(),
        version: row_i64(row, "version")?,
    })
}

pub fn decode_option_value_row(
    row: &Map<String, Value>,
) -> Result<ProductOptionValueDto, EngineError> {
    Ok(ProductOptionValueDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        option_id: row_typed_id(row, "option_id")?,
        value: row_str(row, "value")?,
        swatch_id: row_opt_typed_id(row, "swatch_id")?,
        color_hex: row_opt_str(row, "color_hex"),
        ink_hex: row_opt_str(row, "ink_hex"),
        texture_url: row_opt_str(row, "texture_url"),
        price_extra_minor: row_paise(row, "price_extra_minor")?,
        is_custom: row_bool(row, "is_custom")?,
        position: row_i64(row, "position")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_image_row(row: &Map<String, Value>) -> Result<ProductImageDto, EngineError> {
    Ok(ProductImageDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        product_id: row_typed_id(row, "product_id")?,
        url: row_str(row, "url")?,
        alt_text: row_opt_str(row, "alt_text"),
        rank: row_i64(row, "rank")?,
        is_cover: row_bool(row, "is_cover")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_variant_inventory_link_row(
    row: &Map<String, Value>,
) -> Result<VariantInventoryLinkDto, EngineError> {
    Ok(VariantInventoryLinkDto {
        id: UlidId::parse(&row_str(row, "id")?)?,
        variant_id: row_typed_id(row, "variant_id")?,
        inventory_item_id: row_typed_id(row, "inventory_item_id")?,
        required_quantity: row_i64(row, "required_quantity")?,
    })
}

pub fn decode_download_row(
    row: &Map<String, Value>,
    ctx: &RequestContext,
) -> Result<ProductDownloadDto, EngineError> {
    let storefront = is_storefront_actor(&ctx.actor);
    Ok(ProductDownloadDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        product_id: row_typed_id(row, "product_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        label: row_str(row, "label")?,
        b2_object_key: if storefront { None } else { Some(row_str(row, "b2_object_key")?) },
        max_downloads: row_i64(row, "max_downloads")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_cross_sell_row(row: &Map<String, Value>) -> Result<ProductCrossSellDto, EngineError> {
    let k = row_str(row, "relation_kind")?;
    Ok(ProductCrossSellDto {
        id: row_typed_id(row, "id")?,
        product_id: row_typed_id(row, "product_id")?,
        target_product_id: row_typed_id(row, "target_product_id")?,
        relation_kind: CrossSellKind::parse_str(&k)
            .ok_or_else(|| EngineError::Permanent(format!("Unknown cross_sell kind: {k}")))?,
        sort_order: row_i64(row, "sort_order")?,
    })
}

pub fn decode_combo_row(row: &Map<String, Value>) -> Result<ProductComboDto, EngineError> {
    Ok(ProductComboDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        sequence: row_i64(row, "sequence")?,
        min_choices: row_i64(row, "min_choices")?,
        max_choices: row_i64(row, "max_choices")?,
        items: Vec::new(),
        version: row_i64(row, "version")?,
    })
}

pub fn decode_combo_item_row(row: &Map<String, Value>) -> Result<ProductComboItemDto, EngineError> {
    Ok(ProductComboItemDto {
        id: row_typed_id(row, "id")?,
        combo_id: row_typed_id(row, "combo_id")?,
        product_id: row_typed_id(row, "product_id")?,
        extra_price_minor: row_paise(row, "extra_price_minor")?,
    })
}
