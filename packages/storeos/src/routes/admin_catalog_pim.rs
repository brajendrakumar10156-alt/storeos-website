//! Admin Catalog PIM Extensions: Tags, Types, Attributes, Facets, Downloads, Cross-Sells, Combos, Smart Views, Live Grid & CSV Import.

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{
    Paise, ProductAttributeId, ProductComboId, ProductId, ProductImportId, VariantId,
};
use storeos_product::inputs::{
    AddComboItemInput, AssignAttributeValueInput, CreateAttributeInput, CreateComboInput,
    CreateCrossSellInput, CreateDownloadInput, CreateProductTypeInput, CreateTagInput,
    CreateUrlRedirectInput, RegisterCustomSchemaFieldInput, StageCsvImportInput,
};
use storeos_product::smart_grid::{
    LiveGridCellEditInput, SaveSmartViewInput, UpsertPropertyLabelInput,
};
use storeos_product::{CrossSellKind, ProductService};

pub fn admin_catalog_pim_router() -> Router<AppState> {
    Router::new()
        .route("/admin/tags", get(list_tags_handler).post(create_tag_handler))
        .route("/admin/product-types", post(create_product_type_handler))
        .route("/admin/attributes", get(list_attributes_handler).post(create_attribute_handler))
        .route("/admin/products/{id}/attributes", post(assign_attribute_handler))
        .route("/admin/facets", get(compute_facets_handler))
        .route("/admin/schema-fields", post(register_schema_field_handler))
        .route("/admin/products/{id}/downloads", get(list_downloads_handler).post(register_download_handler))
        .route("/admin/products/{id}/cross-sells", get(list_cross_sells_handler).post(link_cross_sell_handler))
        .route("/admin/combos", post(create_combo_handler))
        .route("/admin/combos/{id}/items", post(add_combo_item_handler))
        .route("/admin/catalog/redirects", post(upsert_catalog_redirect_handler))
        .route("/admin/smart-views", get(list_smart_views_handler).post(save_smart_view_handler))
        .route("/admin/property-labels", get(list_property_labels_handler).put(upsert_property_label_handler))
        .route("/admin/products/live-grid", post(apply_live_grid_handler))
        .route("/admin/products/import/stage", post(stage_import_handler))
        .route("/admin/products/import/{id}/commit", post(commit_import_handler))
}

async fn list_tags_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let out = ProductService::list_tags(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn create_tag_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateTagInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let dto = ProductService::create_tag(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn create_product_type_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateProductTypeInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "create")?;
        let dto = ProductService::create_product_type(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_attributes_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let out = ProductService::list_attributes(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn create_attribute_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateAttributeInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "create")?;
        let dto = ProductService::create_attribute(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

fn default_true() -> bool { true }

#[derive(Debug, Deserialize)]
struct AssignAttrBody {
    pub attribute_id: ProductAttributeId,
    pub value_text: String,
    #[serde(default = "default_true")]
    pub is_filterable_visible: bool,
}

async fn assign_attribute_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<AssignAttrBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let input = AssignAttributeValueInput {
            product_id: ProductId::parse(&id)?,
            attribute_id: body.attribute_id,
            value_text: body.value_text,
            is_filterable_visible: body.is_filterable_visible,
        };
        ProductService::assign_attribute_value(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        Ok(json!({ "assigned": true }))
    })).await
}

async fn compute_facets_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let out = ProductService::compute_facet_buckets(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn register_schema_field_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<RegisterCustomSchemaFieldInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let dto = ProductService::register_custom_schema_field(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_downloads_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let pid = ProductId::parse(&id)?;
        let out = ProductService::list_downloads(env.store(), &admin.ctx, &pid).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateDownloadBody {
    pub variant_id: Option<VariantId>,
    pub label: String,
    pub b2_object_key: String,
    pub max_downloads: Option<i64>,
}

async fn register_download_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<CreateDownloadBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let input = CreateDownloadInput {
            product_id: ProductId::parse(&id)?,
            variant_id: body.variant_id,
            label: body.label,
            b2_object_key: body.b2_object_key,
            max_downloads: body.max_downloads,
        };
        let dto = ProductService::register_download(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_cross_sells_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let pid = ProductId::parse(&id)?;
        let out = ProductService::list_cross_sells(env.store(), &admin.ctx, &pid).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct LinkCrossSellBody {
    pub target_product_id: ProductId,
    pub relation_kind: CrossSellKind,
    #[serde(default)]
    pub sort_order: i64,
}

async fn link_cross_sell_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<LinkCrossSellBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let input = CreateCrossSellInput {
            product_id: ProductId::parse(&id)?,
            target_product_id: body.target_product_id,
            relation_kind: body.relation_kind,
            sort_order: body.sort_order,
        };
        ProductService::link_cross_sell(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        Ok(json!({ "linked": true }))
    })).await
}

async fn create_combo_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateComboInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "create")?;
        let dto = ProductService::create_combo_group(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddComboItemBody { pub product_id: ProductId, pub extra_price_minor: Paise }

async fn add_combo_item_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<AddComboItemBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let input = AddComboItemInput {
            combo_id: ProductComboId::parse(&id)?,
            product_id: body.product_id,
            extra_price_minor: body.extra_price_minor,
        };
        let dto = ProductService::add_combo_item(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn upsert_catalog_redirect_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateUrlRedirectInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let dto = ProductService::upsert_redirect(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct ScopeQuery { pub entity_scope: Option<String> }

async fn list_smart_views_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ScopeQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("smart_view", "read")?;
        let scope = q.entity_scope.as_deref().unwrap_or("PRODUCT");
        let out = ProductService::list_smart_views(env.store(), &admin.ctx, scope).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn save_smart_view_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<SaveSmartViewInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("smart_view", "create")?;
        let dto = ProductService::save_smart_view(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_property_labels_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ScopeQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("smart_view", "read")?;
        let scope = q.entity_scope.as_deref().unwrap_or("PRODUCT");
        let out = ProductService::list_property_labels(env.store(), &admin.ctx, scope).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn upsert_property_label_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertPropertyLabelInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("smart_view", "create")?;
        let dto = ProductService::upsert_property_label(env.store(), &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct LiveGridBody { pub edits: Vec<LiveGridCellEditInput> }

async fn apply_live_grid_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<LiveGridBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let count = ProductService::apply_live_grid_edits(env.store(), &env.event_sink, &admin.ctx, body.edits, env.now_ms()).await?;
        Ok(json!({ "updated_count": count }))
    })).await
}

async fn stage_import_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<StageCsvImportInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "create")?;
        let dto = ProductService::stage_csv_import(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn commit_import_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "create")?;
        let iid = ProductImportId::parse(&id)?;
        let out = ProductService::commit_staged_import(env.store(), &env.event_sink, &admin.ctx, &iid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}
