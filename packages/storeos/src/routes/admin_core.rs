//! Merchant Admin Core Commerce Routes (`/admin/products`, `/admin/orders`,
//! `/admin/fulfillments`, `/admin/inventory`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse, CursorPageParams};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_fulfillment::models::FulfillmentWorkflowMode;
use storeos_fulfillment::models_inputs::{CreateFulfillmentInput, MarkFulfillmentTransitionInput};
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_inventory::{AdjustInventoryInput, InventoryService};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    FulfillmentId, InventoryItemId, LocationId, OrderId, PageSize, Paise, ProductId,
};
use storeos_mod_common::guards::guard_write;
use storeos_order::inputs::OrderListFilter;
use storeos_order::OrderModuleService;
use storeos_product::inputs::{CreateProductInput, ProductFilter, UpdateProductInput};
use storeos_product::ProductService;

pub fn admin_core_router() -> Router<AppState> {
    Router::new()
        .route(
            "/admin/products",
            get(list_products_handler).post(create_product_handler),
        )
        .route("/admin/products/{id}", patch(update_product_handler))
        .route("/admin/orders", get(list_orders_handler))
        .route("/admin/orders/{id}", get(get_order_handler))
        .route(
            "/admin/orders/{id}/fulfillments",
            post(create_fulfillment_handler),
        )
        .route(
            "/admin/fulfillments/{id}/transition",
            post(transition_fulfillment_handler),
        )
        .route("/admin/inventory/adjust", post(adjust_inventory_handler))
}

#[derive(Debug, Deserialize)]
struct CreateAdminProductBody {
    pub title: String,
    pub subtitle: Option<String>,
    pub handle: Option<String>,
    pub mrp_minor: Option<i64>,
    pub hs_code: Option<String>,
}

async fn create_product_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<CreateAdminProductBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("product", "create")?;
                let input = CreateProductInput {
                    seller_id: None,
                    title: body.title,
                    subtitle: body.subtitle,
                    handle: body.handle,
                    description_html: None,
                    is_giftcard: false,
                    discountable: true,
                    product_kind: None,
                    fulfillment_mode: None,
                    status: None,
                    thumbnail: None,
                    type_id: None,
                    main_category_id: None,
                    canonical_product_id: None,
                    mrp_minor: body.mrp_minor.map(Paise),
                    weight_grams: None,
                    length_mm: None,
                    height_mm: None,
                    width_mm: None,
                    hs_code: body.hs_code,
                    origin_country: None,
                    manufacturer_info: None,
                    packer_info: None,
                    importer_info: None,
                    net_quantity_label: None,
                    shelf_life_days: None,
                    guarantee_months: None,
                    is_closeout: false,
                    mark_as_topseller: false,
                    restock_time_days: None,
                    release_at_ms: None,
                    discontinue_at_ms: None,
                    seo_title: None,
                    seo_description: None,
                    category_ids: vec![],
                    collection_ids: vec![],
                    tag_ids: vec![],
                    custom_fields: None,
                    metadata: None,
                };
                let prod = ProductService::create_product(
                    env.store(),
                    &env.event_sink,
                    &admin.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &prod, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn list_products_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Query(page): Query<CursorPageParams>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_read("product", "read")?;
                let mut filter = ProductFilter::default();
                filter.page.limit = PageSize::try_new(page.clamped_limit())?;
                let pg = ProductService::list_and_count_products(
                    env.store(),
                    &admin.ctx,
                    &filter,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &pg, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn update_product_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
    Json(input): Json<UpdateProductInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("product", "update")?;
                let pid = ProductId::parse(&id)?;
                let upd = ProductService::update_product(
                    env.store(),
                    &env.event_sink,
                    &admin.ctx,
                    &pid,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &upd, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn list_orders_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Query(page): Query<CursorPageParams>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_read("order", "read")?;
                let filter = OrderListFilter {
                    page_size: Some(page.clamped_limit()),
                    ..Default::default()
                };
                let pg = OrderModuleService::list_orders(env.store(), &admin.ctx, filter).await?;
                to_filtered_api_value(&admin.ctx, &pg, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn get_order_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_read("order", "read")?;
                let oid = OrderId::parse(&id)?;
                let ord = OrderModuleService::get_order(env.store(), &admin.ctx, &oid).await?;
                to_filtered_api_value(&admin.ctx, &ord, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct CreateOrderFulfillmentBody {
    pub location_id: String,
    pub provider_id: Option<String>,
    pub workflow_mode: Option<FulfillmentWorkflowMode>,
    pub collectable_cod_minor: Option<i64>,
    pub items: Vec<storeos_fulfillment::models_inputs::CreateFulfillmentItemInput>,
}

async fn create_fulfillment_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
    Json(body): Json<CreateOrderFulfillmentBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("fulfillment", "create")?;
                let oid = OrderId::parse(&id)?;
                let loc_id = LocationId::parse(&body.location_id)?;
                let ord = OrderModuleService::get_order(env.store(), &admin.ctx, &oid).await?;
                let input = CreateFulfillmentInput {
                    seller_id: ord.order.seller_id,
                    order_id: Some(oid),
                    order_group_id: ord.order.order_group_id.map(|g| g.to_string()),
                    location_id: loc_id,
                    shipping_option_id: None,
                    provider_id: body.provider_id.unwrap_or_else(|| "manual_default".to_string()),
                    workflow_mode: body.workflow_mode.unwrap_or_default(),
                    is_return: false,
                    requires_shipping: true,
                    collectable_cod_minor: Paise(body.collectable_cod_minor.unwrap_or(0)),
                    cod_advance_paid_minor: Paise::ZERO,
                    value_of_goods_minor: Paise(ord.summary.current_order_total_minor),
                    delivery_address: Default::default(),
                    delivery_otp_required: false,
                    items: body.items,
                    data: json!({}),
                    metadata: json!({}),
                };
                let ful = FulfillmentLifecycleService::create_fulfillment(
                    env.store(),
                    &env.event_sink,
                    &admin.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &ful, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn transition_fulfillment_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Path(id): Path<String>,
    Json(mut input): Json<MarkFulfillmentTransitionInput>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                admin.guard_write("fulfillment", "update")?;
                input.fulfillment_id = FulfillmentId::parse(&id)?;
                let ful = FulfillmentLifecycleService::transition_fulfillment(
                    env.store(),
                    &env.event_sink,
                    &admin.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &ful, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

#[derive(Debug, Deserialize)]
struct AdjustStockBody {
    pub inventory_item_id: String,
    pub location_id: String,
    pub adjustment: i64,
    pub expected_version: i64,
}

async fn adjust_inventory_handler(
    State(state): State<AppState>,
    admin: MerchantAdminCtx,
    Json(body): Json<AdjustStockBody>,
) -> Response {
    let req_id = admin.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                guard_write(&admin.ctx, &admin.ctx.shop_id, "inventory_level", "update")?;
                let req = AdjustInventoryInput {
                    inventory_item_id: InventoryItemId::parse(&body.inventory_item_id)?,
                    location_id: LocationId::parse(&body.location_id)?,
                    delta: body.adjustment,
                    force_allow_negative: false,
                    expected_version: Some(body.expected_version),
                    reason: None,
                    reference_id: None,
                };
                let lvl = InventoryService::adjust_inventory(
                    env.store() as &dyn SqlStore,
                    &env.event_sink,
                    &admin.ctx,
                    req,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&admin.ctx, &lvl, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
