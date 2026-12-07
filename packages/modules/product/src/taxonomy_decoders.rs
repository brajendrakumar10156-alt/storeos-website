//! Fail-closed taxonomy, PIM, swatch, custom schema, redirect, and import decoders.

use crate::models::{
    CollectionMode, ColorSwatchDto, CustomFieldType, CustomSchemaFieldDto, MatchMode,
    ProductAttributeDto, ProductAttributeValueDto, ProductCategoryDto, ProductCollectionDto,
    ProductImportPreviewDto, ProductTagDto, ProductTypeDto, SmartRule, UrlRedirectDto,
};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub const CATEGORY_SELECT_COLS: &str = "id, shop_id, name, handle, description, mpath, parent_category_id, main_image, is_active, is_internal, rank, seo_title, seo_description, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms";

pub const COLLECTION_SELECT_COLS: &str = "id, shop_id, title, handle, collection_mode, match_mode, rules_json, sort_order, thumbnail, seo_title, seo_description, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms";

pub fn decode_category_row(row: &Map<String, Value>) -> Result<ProductCategoryDto, EngineError> {
    Ok(ProductCategoryDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        handle: row_str(row, "handle")?,
        description: row_opt_str(row, "description"),
        mpath: row_str(row, "mpath")?,
        parent_category_id: row_opt_typed_id(row, "parent_category_id")?,
        main_image: row_opt_str(row, "main_image"),
        is_active: row_bool(row, "is_active")?,
        is_internal: row_bool(row, "is_internal")?,
        rank: row_i64(row, "rank")?,
        seo_title: row_opt_str(row, "seo_title"),
        seo_description: row_opt_str(row, "seo_description"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_collection_row(row: &Map<String, Value>) -> Result<ProductCollectionDto, EngineError> {
    let mode_s = row_str(row, "collection_mode")?;
    let match_s = row_str(row, "match_mode")?;
    let raw_rules = row_str(row, "rules_json")?;
    let rules: Vec<SmartRule> = serde_json::from_str(&raw_rules)
        .map_err(|e| EngineError::Permanent(format!("Corrupted collection rules_json: {e}")))?;
    Ok(ProductCollectionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        title: row_str(row, "title")?,
        handle: row_str(row, "handle")?,
        collection_mode: CollectionMode::parse_str(&mode_s).ok_or_else(|| {
            EngineError::Permanent(format!("Unknown collection_mode: {mode_s}"))
        })?,
        match_mode: MatchMode::parse_str(&match_s).ok_or_else(|| {
            EngineError::Permanent(format!("Unknown match_mode: {match_s}"))
        })?,
        rules,
        sort_order: row_str(row, "sort_order")?,
        thumbnail: row_opt_str(row, "thumbnail"),
        seo_title: row_opt_str(row, "seo_title"),
        seo_description: row_opt_str(row, "seo_description"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_tag_row(row: &Map<String, Value>) -> Result<ProductTagDto, EngineError> {
    Ok(ProductTagDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        value: row_str(row, "value")?,
        slug: row_str(row, "slug")?,
        color_hex: row_opt_str(row, "color_hex"),
        visible_to_customers: row_bool(row, "visible_to_customers")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_type_row(row: &Map<String, Value>) -> Result<ProductTypeDto, EngineError> {
    Ok(ProductTypeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        value: row_str(row, "value")?,
        is_shipping_required: row_bool(row, "is_shipping_required")?,
        is_digital: row_bool(row, "is_digital")?,
        has_variants: row_bool(row, "has_variants")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_attribute_row(row: &Map<String, Value>) -> Result<ProductAttributeDto, EngineError> {
    let raw_vals = row_str(row, "values_json")?;
    let values: Vec<String> = serde_json::from_str(&raw_vals)
        .map_err(|e| EngineError::Permanent(format!("Corrupted attribute values_json: {e}")))?;
    Ok(ProductAttributeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        handle: row_str(row, "handle")?,
        name: row_str(row, "name")?,
        ui_component: row_str(row, "ui_component")?,
        is_filterable: row_bool(row, "is_filterable")?,
        is_required: row_bool(row, "is_required")?,
        is_internal: row_bool(row, "is_internal")?,
        values,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_attribute_value_row(
    row: &Map<String, Value>,
) -> Result<ProductAttributeValueDto, EngineError> {
    Ok(ProductAttributeValueDto {
        id: row_typed_id(row, "id")?,
        product_id: row_typed_id(row, "product_id")?,
        attribute_id: row_typed_id(row, "attribute_id")?,
        value_text: row_str(row, "value_text")?,
        is_filterable_visible: row_bool(row, "is_filterable_visible")?,
    })
}

pub fn decode_swatch_row(row: &Map<String, Value>) -> Result<ColorSwatchDto, EngineError> {
    Ok(ColorSwatchDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        normalized_key: row_str(row, "normalized_key")?,
        hex_color: row_opt_str(row, "hex_color"),
        ink_hex: row_opt_str(row, "ink_hex"),
        texture_url: row_opt_str(row, "texture_url"),
        version: row_i64(row, "version")?,
    })
}

pub fn decode_custom_schema_row(
    row: &Map<String, Value>,
) -> Result<CustomSchemaFieldDto, EngineError> {
    let ft = row_str(row, "field_type")?;
    Ok(CustomSchemaFieldDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        entity_scope: row_str(row, "entity_scope")?,
        column_key: row_str(row, "column_key")?,
        field_type: CustomFieldType::parse_str(&ft)
            .ok_or_else(|| EngineError::Permanent(format!("Unknown custom field type: {ft}")))?,
        label: row_str(row, "label")?,
        is_filterable: row_bool(row, "is_filterable")?,
        version: row_i64(row, "version")?,
    })
}

pub fn decode_redirect_row(row: &Map<String, Value>) -> Result<UrlRedirectDto, EngineError> {
    let raw_code = row_i64(row, "status_code")?;
    let status_code = u16::try_from(raw_code).unwrap_or(301);
    Ok(UrlRedirectDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        from_path: row_str(row, "from_path")?,
        to_path: row_str(row, "to_path")?,
        status_code,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_import_preview_row(
    row: &Map<String, Value>,
) -> Result<ProductImportPreviewDto, EngineError> {
    let prev: Vec<Value> = serde_json::from_str(&row_str(row, "preview_json")?)
        .map_err(|e| EngineError::Permanent(format!("Corrupted preview_json: {e}")))?;
    let errs: Vec<String> = serde_json::from_str(&row_str(row, "errors_json")?)
        .map_err(|e| EngineError::Permanent(format!("Corrupted errors_json: {e}")))?;
    Ok(ProductImportPreviewDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        status: row_str(row, "status")?,
        total_rows: row_i64(row, "total_rows")?,
        valid_rows: row_i64(row, "valid_rows")?,
        error_count: row_i64(row, "error_count")?,
        preview_rows: prev,
        errors: errs,
        created_by: row_str(row, "created_by")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
