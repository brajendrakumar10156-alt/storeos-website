//! Extended Storefront Catalog, Search, Facets, Categories, Tags, Redirects & Pickup Location routes.

use crate::gateway::auth_extractors::StorefrontCtx;
use crate::gateway::envelope::{to_filtered_api_value, CursorPageParams};
use crate::routes::route_helpers::{clamp_cursor_limit, exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{
    EngineError, ProductAttributeId, ProductCategoryId, ProductCollectionId, ProductId,
    ProductTagId, ProductTypeId, SalesChannelId,
};
use storeos_product::{CategoryFilter, ProductFilter, ProductService};
use storeos_stock_location::{ResolveDestinationInput, StockLocationService};

pub fn storefront_catalog_router() -> Router<AppState> {
    Router::new()
        .route("/store/products/{id_or_handle}", get(get_product_handler))
        .route("/store/facets", get(list_facets_handler))
        .route("/store/categories", get(list_categories_handler))
        .route("/store/tags", get(list_tags_handler))
        .route("/store/redirects/resolve", get(resolve_redirect_handler))
        .route("/store/locations/pickup", get(list_pickup_locations_handler))
        .route("/store/shipping/resolve-pincode", post(resolve_pincode_handler))
}

#[derive(Debug, Default, Deserialize)]
pub struct StoreProductQuery {
    pub q: Option<String>,
    pub category_id: Option<String>,
    pub collection_id: Option<String>,
    pub tag_id: Option<String>,
    pub type_id: Option<String>,
    pub topseller_only: Option<bool>,
    pub include_descendants: Option<bool>,
    pub attribute_id: Option<String>,
    pub attribute_value: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

pub(crate) async fn handle_store_product_search(
    state: AppState,
    sf: StorefrontCtx,
    query: StoreProductQuery,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let mut filter = ProductFilter::default();
            filter.q = query.q.filter(|s| !s.trim().is_empty());
            filter.category_id = query.category_id.as_deref().filter(|s| !s.trim().is_empty()).map(ProductCategoryId::parse).transpose()?;
            filter.collection_id = query.collection_id.as_deref().filter(|s| !s.trim().is_empty()).map(ProductCollectionId::parse).transpose()?;
            filter.tag_id = query.tag_id.as_deref().filter(|s| !s.trim().is_empty()).map(ProductTagId::parse).transpose()?;
            filter.type_id = query.type_id.as_deref().filter(|s| !s.trim().is_empty()).map(ProductTypeId::parse).transpose()?;
            filter.topseller_only = query.topseller_only.unwrap_or(false);
            filter.include_descendant_categories = query.include_descendants.unwrap_or(true);
            filter.include_relations = true;
            if let (Some(aid), Some(aval)) = (query.attribute_id.as_deref().filter(|s| !s.trim().is_empty()), query.attribute_value.filter(|s| !s.trim().is_empty())) {
                filter.attribute_filter = Some((ProductAttributeId::parse(aid)?, aval));
            }
            let page = CursorPageParams { cursor: query.cursor, limit: query.limit };
            filter.page.limit = clamp_cursor_limit(&page)?;
            let resp = ProductService::list_and_count_products(env.store(), &sf.ctx, &filter, sf.edge.now_ms).await?;
            filtered_page_json(&sf.ctx, &resp, &["cogs_minor", "internal_note"])
        })
    })
    .await
}

async fn get_product_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Path(id_or_handle): Path<String>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let pid = match ProductId::parse(&id_or_handle) {
                Ok(id) => id,
                Err(_) => {
                    let clean_handle = id_or_handle.trim().to_ascii_lowercase();
                    let row = env
                        .store()
                        .query_one_opt(
                            "SELECT id FROM products WHERE shop_id = ? AND handle = ? AND deleted_at_ms IS NULL LIMIT 1",
                            vec![(&sf.ctx.shop_id).into(), clean_handle.into()],
                        )
                        .await?
                        .ok_or_else(|| EngineError::NotFound {
                            entity: "product".into(),
                            id: id_or_handle.clone(),
                        })?;
                    let id_str = row.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    ProductId::parse(id_str)?
                }
            };
            let dto = ProductService::retrieve_product(env.store(), &sf.ctx, &pid, sf.edge.now_ms).await?;
            to_filtered_api_value(&sf.ctx, &dto, &["cogs_minor", "internal_note"])
        })
    })
    .await
}

async fn list_facets_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let buckets = ProductService::compute_facet_buckets(env.store(), &sf.ctx).await?;
            to_filtered_api_value(&sf.ctx, &buckets, &[])
        })
    })
    .await
}

#[derive(Debug, Default, Deserialize)]
struct StoreCategoryQuery {
    pub parent_category_id: Option<String>,
    pub q: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

async fn list_categories_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Query(query): Query<StoreCategoryQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let mut filter = CategoryFilter {
                parent_category_id: query.parent_category_id.as_deref().filter(|s| !s.trim().is_empty()).map(ProductCategoryId::parse).transpose()?,
                q: query.q.filter(|s| !s.trim().is_empty()),
                include_internal: false,
                active_only: true,
                ..Default::default()
            };
            let page = CursorPageParams { cursor: query.cursor, limit: query.limit };
            filter.page.limit = clamp_cursor_limit(&page)?;
            let resp = ProductService::list_and_count_categories(env.store(), &sf.ctx, &filter).await?;
            filtered_page_json(&sf.ctx, &resp, &[])
        })
    })
    .await
}

async fn list_tags_handler(State(state): State<AppState>, sf: StorefrontCtx) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let tags = ProductService::list_tags(env.store(), &sf.ctx).await?;
            to_filtered_api_value(&sf.ctx, &tags, &[])
        })
    })
    .await
}

#[derive(Debug, Deserialize)]
struct ResolveRedirectQuery { pub path: String }

async fn resolve_redirect_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Query(query): Query<ResolveRedirectQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let prod_redir = ProductService::resolve_redirect(env.store(), &sf.ctx, &query.path).await?;
            Ok(json!({ "product_redirect": prod_redir }))
        })
    })
    .await
}

#[derive(Debug, Default, Deserialize)]
struct PickupLocationsQuery {
    pub country_code: Option<String>,
    pub sales_channel_id: Option<String>,
}

async fn list_pickup_locations_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Query(query): Query<PickupLocationsQuery>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let sc_id = query.sales_channel_id.as_deref().filter(|s| !s.trim().is_empty()).map(SalesChannelId::parse).transpose()?;
            let locs = StockLocationService::list_public_pickup_locations(env.store(), &sf.ctx, query.country_code.as_deref(), sc_id).await?;
            to_filtered_api_value(&sf.ctx, &locs, &[])
        })
    })
    .await
}

async fn resolve_pincode_handler(
    State(state): State<AppState>,
    sf: StorefrontCtx,
    Json(input): Json<ResolveDestinationInput>,
) -> Response {
    exec_json(&state, sf.edge.request_id, StatusCode::OK, move |env| {
        Box::pin(async move {
            let locs = StockLocationService::resolve_locations_for_destination(env.store(), &sf.ctx, &input).await?;
            to_filtered_api_value(&sf.ctx, &locs, &[])
        })
    })
    .await
}
