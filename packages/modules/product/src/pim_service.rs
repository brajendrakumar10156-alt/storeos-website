//! PIM filterable attributes, `[+ Add Column]` custom schema registry, and 301 SEO redirects.

use crate::decoders::{
    decode_attribute_row, decode_attribute_value_row, decode_custom_schema_row,
    decode_redirect_row,
};
use crate::inputs::{
    AssignAttributeValueInput, CreateAttributeInput, CreateUrlRedirectInput,
    RegisterCustomSchemaFieldInput,
};
use crate::models::{
    CustomSchemaFieldDto, ProductAttributeDto, ProductAttributeValueDto, UrlRedirectDto,
};
use crate::validators::validate_custom_column_key;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomSchemaFieldId, EngineError, ProductAttributeId, ProductAttributeValueId, RequestContext,
    ShopId, UrlRedirectId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, dedup_clean_strings, guard_write, require_non_empty,
    sanitize_route_path, sanitize_slug, OutboxMutation,
};

pub struct PimService;

impl PimService {
    pub async fn create_attribute(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateAttributeInput,
        now_ms: i64,
    ) -> Result<ProductAttributeDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let name = require_non_empty(&req.name, "INVALID_ATTR_NAME", "Attribute name", 80)?;
        let handle = sanitize_slug(
            req.handle
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&name),
            "INVALID_ATTR_HANDLE",
            80,
        )?;
        let ui = req
            .ui_component
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("SELECT")
            .to_ascii_uppercase();
        let vals = dedup_clean_strings(&req.values);
        let vals_json =
            serde_json::to_string(&vals).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let id = ProductAttributeId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_attributes (id, shop_id, handle, name, ui_component, is_filterable, is_required, is_internal, values_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    handle.into(),
                    name.into(),
                    ui.into(),
                    i64::from(req.is_filterable).into(),
                    i64::from(req.is_required).into(),
                    i64::from(req.is_internal).into(),
                    vals_json.into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_attribute.created",
                json!({ "attribute_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, handle, name, ui_component, is_filterable, is_required, is_internal, values_json, metadata_json, version FROM product_attributes WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created attribute not found".to_string()))?;
        decode_attribute_row(&row)
    }

    pub async fn assign_attribute_value(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AssignAttributeValueInput,
        now_ms: i64,
    ) -> Result<ProductAttributeValueDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let val = require_non_empty(&req.value_text, "INVALID_ATTR_VAL", "Attribute value", 160)?;
        let row_attr = store
            .query_one_opt(
                "SELECT id, shop_id, handle, name, ui_component, is_filterable, is_required, is_internal, values_json, metadata_json, version FROM product_attributes WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), (&req.attribute_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_attribute".to_string(),
                id: req.attribute_id.to_string(),
            })?;
        let attr = decode_attribute_row(&row_attr)?;
        if !attr.values.is_empty() && !attr.values.iter().any(|v| v.eq_ignore_ascii_case(&val)) {
            return Err(EngineError::Validation {
                code: "INVALID_ATTRIBUTE_OPTION",
                message: format!("Value '{val}' is not allowed on attribute '{}'", attr.handle),
            });
        }
        let id = ProductAttributeValueId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_attribute_values (id, shop_id, product_id, attribute_id, value_text, is_filterable_visible, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(shop_id, product_id, attribute_id) WHERE deleted_at_ms IS NULL DO UPDATE SET value_text = excluded.value_text, is_filterable_visible = excluded.is_filterable_visible, updated_at_ms = excluded.updated_at_ms",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    (&req.product_id).into(),
                    (&req.attribute_id).into(),
                    val.into(),
                    i64::from(req.is_filterable_visible && !attr.is_internal).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_attribute_value.assigned",
                json!({ "product_id": req.product_id.as_str(), "attribute_id": req.attribute_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, product_id, attribute_id, value_text, is_filterable_visible FROM product_attribute_values WHERE shop_id = ? AND product_id = ? AND attribute_id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), (&req.product_id).into(), (&req.attribute_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Assigned attribute value not found".to_string()))?;
        decode_attribute_value_row(&row)
    }

    pub async fn register_custom_schema_field(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterCustomSchemaFieldInput,
        now_ms: i64,
    ) -> Result<CustomSchemaFieldDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let scope = match req.entity_scope.trim().to_ascii_uppercase().as_str() {
            "PRODUCT" => "PRODUCT",
            "VARIANT" => "VARIANT",
            _ => {
                return Err(EngineError::Validation {
                    code: "INVALID_CUSTOM_SCOPE",
                    message: "entity_scope must be PRODUCT or VARIANT".to_string(),
                });
            }
        };
        let key = validate_custom_column_key(&req.column_key)?;
        let label = require_non_empty(&req.label, "INVALID_COLUMN_LABEL", "Column label", 80)?;
        let id = CustomSchemaFieldId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO custom_schema_fields (id, shop_id, entity_scope, column_key, field_type, label, is_filterable, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    scope.into(),
                    key.into(),
                    req.field_type.as_str().into(),
                    label.into(),
                    i64::from(req.is_filterable).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "custom_schema_field.registered",
                json!({ "field_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, entity_scope, column_key, field_type, label, is_filterable, version FROM custom_schema_fields WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created schema field not found".to_string()))?;
        decode_custom_schema_row(&row)
    }

    pub async fn upsert_redirect(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateUrlRedirectInput,
        now_ms: i64,
    ) -> Result<UrlRedirectDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let from_p = sanitize_route_path(&req.from_path, "INVALID_REDIRECT_FROM")?;
        let to_p = sanitize_route_path(&req.to_path, "INVALID_REDIRECT_TO")?;
        if from_p.eq_ignore_ascii_case(&to_p) {
            return Err(EngineError::Validation {
                code: "REDIRECT_LOOP_DETECTED",
                message: "Redirect from_path and to_path cannot be identical".to_string(),
            });
        }
        let code = match req.status_code.unwrap_or(301) {
            301 | 302 | 307 | 308 => i64::from(req.status_code.unwrap_or(301)),
            _ => {
                return Err(EngineError::Validation {
                    code: "INVALID_REDIRECT_CODE",
                    message: "status_code must be 301, 302, 307, or 308".to_string(),
                });
            }
        };
        let id = UrlRedirectId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO url_redirects (id, shop_id, from_path, to_path, status_code, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(shop_id, LOWER(from_path)) WHERE deleted_at_ms IS NULL DO UPDATE SET to_path = excluded.to_path, status_code = excluded.status_code",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    from_p.clone().into(),
                    to_p.into(),
                    code.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "url_redirect.upserted",
                json!({ "from_path": from_p }),
            ),
            now_ms,
        )
        .await?;
        Self::resolve_redirect(store, &ctx.shop_id, &from_p)
            .await?
            .ok_or_else(|| EngineError::Permanent("Upserted redirect missing".to_string()))
    }

    pub async fn resolve_redirect(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        raw_path: &str,
    ) -> Result<Option<UrlRedirectDto>, EngineError> {
        let clean = sanitize_route_path(raw_path, "INVALID_REDIRECT_PATH")?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, from_path, to_path, status_code, created_at_ms FROM url_redirects WHERE shop_id = ? AND LOWER(from_path) = LOWER(?) AND deleted_at_ms IS NULL",
                vec![shop_id.into(), clean.into()],
            )
            .await?;
        row.as_ref().map(decode_redirect_row).transpose()
    }
}

pub async fn load_custom_schema_fields(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    scope: &str,
) -> Result<Vec<CustomSchemaFieldDto>, EngineError> {
    let res = store
        .query_all(
            "SELECT id, shop_id, entity_scope, column_key, field_type, label, is_filterable, version FROM custom_schema_fields WHERE shop_id = ? AND entity_scope = ? AND deleted_at_ms IS NULL ORDER BY column_key ASC LIMIT 50",
            vec![shop_id.into(), scope.into()],
        )
        .await?;
    res.rows.iter().map(decode_custom_schema_row).collect()
}
