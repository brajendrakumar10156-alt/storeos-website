//! Admin Product, Variant, Option, Image, Swatch, Category & Collection routes (`/admin/products/*`, `/admin/variants/*`, `/admin/categories/*`, `/admin/collections/*`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, CursorPageParams};
use crate::routes::route_helpers::{clamp_cursor_limit, exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{
    InventoryItemId, ProductCategoryId, ProductCollectionId, ProductId, ProductImageId,
    ProductOptionId, ProductOptionValueId, VariantId,
};
use storeos_product::inputs::{
    AddOptionExclusionInput, CategoryFilter, CreateCategoryInput, CreateCollectionInput,
    CreateImageInput, CreateOptionInput, CreateSwatchInput, CreateVariantInput, GenerateMatrixInput,
    LinkVariantInventoryInput, ModerateProductInput, SmartCandidateSnapshot, UpdateCategoryInput,
    UpdateCollectionInput, UpdateVariantInput, VariantFilter,
};
use storeos_product::ProductService;

pub fn admin_catalog_router() -> Router<AppState> {
    Router::new()
        .route("/admin/products/{id}", get(get_product_handler).delete(delete_product_handler))
        .route("/admin/products/{id}/moderate", post(moderate_product_handler))
        .route("/admin/products/{id}/variants", get(list_variants_handler).post(create_variant_handler))
        .route("/admin/products/{id}/variants/matrix", post(generate_matrix_handler))
        .route("/admin/variants/{id}", patch(update_variant_handler).delete(delete_variant_handler))
        .route("/admin/variants/{id}/inventory-links", post(link_variant_inventory_handler))
        .route("/admin/products/{id}/options", post(create_option_handler))
        .route("/admin/options/{id}/exclusivity", patch(update_option_exclusivity_handler))
        .route("/admin/products/{id}/option-exclusions", post(add_option_exclusion_handler))
        .route("/admin/products/{id}/images", post(add_product_image_handler))
        .route("/admin/variants/{id}/images", post(link_variant_image_handler))
        .route("/admin/swatches", post(upsert_swatch_handler))
        .route("/admin/categories", get(list_categories_handler).post(create_category_handler))
        .route("/admin/categories/{id}", get(get_category_handler).patch(update_category_handler))
        .route("/admin/categories/{id}/descendants", get(list_category_descendants_handler))
        .route("/admin/collections", get(list_collections_handler).post(create_collection_handler))
        .route("/admin/collections/{id}", patch(update_collection_handler))
        .route("/admin/collections/{id}/sync-smart", post(sync_smart_collection_handler))
}

async fn get_product_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product", "read")?;
        let pid = ProductId::parse(&id)?;
        let dto = ProductService::retrieve_product(env.store(), &admin.ctx, &pid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_product_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "delete")?;
        let pid = ProductId::parse(&id)?;
        ProductService::soft_delete_product(env.store(), &env.event_sink, &admin.ctx, &pid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn moderate_product_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<ModerateProductInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let pid = ProductId::parse(&id)?;
        let dto = ProductService::moderate_or_transition_status(env.store(), &env.event_sink, &admin.ctx, &pid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_variants_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Query(page): Query<CursorPageParams>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product_variant", "read")?;
        let mut filter = VariantFilter::default();
        filter.product_id = Some(ProductId::parse(&id)?);
        filter.page.limit = clamp_cursor_limit(&page)?;
        let pg = ProductService::list_and_count_variants(env.store(), &admin.ctx, &filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_variant_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<CreateVariantInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "create")?;
        input.product_id = ProductId::parse(&id)?;
        let dto = ProductService::create_variant(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GenerateMatrixBody { pub sku_prefix: Option<String>, pub option_ids: Vec<ProductOptionId> }

async fn generate_matrix_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<GenerateMatrixBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "create")?;
        let input = GenerateMatrixInput {
            product_id: ProductId::parse(&id)?,
            sku_prefix: body.sku_prefix,
            option_ids: body.option_ids,
        };
        let out = ProductService::generate_variants_matrix(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn update_variant_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateVariantInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "update")?;
        let vid = VariantId::parse(&id)?;
        let dto = ProductService::update_variant(env.store(), &env.event_sink, &admin.ctx, &vid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_variant_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "delete")?;
        let vid = VariantId::parse(&id)?;
        ProductService::soft_delete_variant(env.store(), &env.event_sink, &admin.ctx, &vid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

#[derive(Debug, Deserialize)]
struct LinkVariantInvBody { pub inventory_item_id: InventoryItemId, pub required_quantity: i64 }

async fn link_variant_inventory_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<LinkVariantInvBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "update")?;
        let input = LinkVariantInventoryInput {
            variant_id: VariantId::parse(&id)?,
            inventory_item_id: body.inventory_item_id,
            required_quantity: body.required_quantity,
        };
        let dto = ProductService::link_variant_inventory_item(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn create_option_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<CreateOptionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        input.product_id = ProductId::parse(&id)?;
        let dto = ProductService::create_option(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct OptionExclBody { pub is_exclusive: bool }

async fn update_option_exclusivity_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<OptionExclBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let oid = ProductOptionId::parse(&id)?;
        let dto = ProductService::update_option_exclusivity(env.store(), &env.event_sink, &admin.ctx, &oid, body.is_exclusive, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddOptionExclBody { pub option_value_a_id: ProductOptionValueId, pub option_value_b_id: ProductOptionValueId }

async fn add_option_exclusion_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<AddOptionExclBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let input = AddOptionExclusionInput {
            product_id: ProductId::parse(&id)?,
            option_value_a_id: body.option_value_a_id,
            option_value_b_id: body.option_value_b_id,
        };
        ProductService::add_option_exclusion(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        Ok(json!({ "added": true }))
    })).await
}

async fn add_product_image_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<CreateImageInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        input.product_id = ProductId::parse(&id)?;
        let dto = ProductService::add_product_image(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct LinkVariantImgBody { pub image_id: ProductImageId, #[serde(default)] pub rank: i64 }

async fn link_variant_image_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<LinkVariantImgBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_variant", "update")?;
        let vid = VariantId::parse(&id)?;
        ProductService::link_variant_image(env.store(), &env.event_sink, &admin.ctx, &vid, &body.image_id, body.rank, env.now_ms()).await?;
        Ok(json!({ "linked": true }))
    })).await
}

async fn upsert_swatch_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateSwatchInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product", "update")?;
        let dto = ProductService::upsert_swatch(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct CatListQuery { pub q: Option<String>, pub include_internal: Option<bool>, pub cursor: Option<String>, pub limit: Option<u32> }

async fn list_categories_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<CatListQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product_category", "read")?;
        let mut filter = CategoryFilter {
            q: q.q.filter(|s| !s.trim().is_empty()),
            include_internal: q.include_internal.unwrap_or(true),
            active_only: false,
            ..Default::default()
        };
        let page = CursorPageParams { cursor: q.cursor, limit: q.limit };
        filter.page.limit = clamp_cursor_limit(&page)?;
        let pg = ProductService::list_and_count_categories(env.store(), &admin.ctx, &filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_category_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateCategoryInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product_category", "create")?;
        let dto = ProductService::create_category(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_category_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product_category", "read")?;
        let cid = ProductCategoryId::parse(&id)?;
        let dto = ProductService::get_category(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_category_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateCategoryInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_category", "update")?;
        let cid = ProductCategoryId::parse(&id)?;
        let dto = ProductService::update_category(env.store(), &env.event_sink, &admin.ctx, &cid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn list_category_descendants_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product_category", "read")?;
        let cid = ProductCategoryId::parse(&id)?;
        let list = ProductService::list_category_descendants(env.store(), &admin.ctx, &cid).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn list_collections_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("product_collection", "read")?;
        let list = ProductService::list_collections(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn create_collection_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateCollectionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("product_collection", "create")?;
        let dto = ProductService::create_collection(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_collection_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateCollectionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_collection", "update")?;
        let cid = ProductCollectionId::parse(&id)?;
        let dto = ProductService::update_collection(env.store(), &env.event_sink, &admin.ctx, &cid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SyncSmartColBody { pub candidates: Vec<SmartCandidateSnapshot> }

async fn sync_smart_collection_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<SyncSmartColBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("product_collection", "update")?;
        let cid = ProductCollectionId::parse(&id)?;
        let synced = ProductService::sync_smart_collection(env.store(), &env.event_sink, &admin.ctx, &cid, &body.candidates, env.now_ms()).await?;
        Ok(json!({ "synced_count": synced }))
    })).await
}
