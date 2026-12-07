//! Multi-Vendor Marketplace (`/vendor/*` with `SellerId` isolation + `404` IDOR masking)
//! merging `rider_ops` (`/rider/*`) into one clean surface router.

use crate::gateway::auth_extractors_ops::VendorCtx;
use crate::gateway::envelope::{to_filtered_api_value, ApiError, ApiResponse, CursorPageParams};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use storeos_fulfillment::models_inputs::MarkFulfillmentTransitionInput;
use storeos_fulfillment::repository_ops::FulfillmentOpsRepository;
use storeos_fulfillment::service_fulfillments::FulfillmentLifecycleService;
use storeos_kernel::types::{EngineError, FulfillmentId, OrderId, PageSize, Paise, SellerId};
use storeos_mod_common::guards::guard_write;
use storeos_order::inputs::OrderListFilter;
use storeos_order::OrderModuleService;
use storeos_product::inputs::{CreateProductInput, ProductFilter};
use storeos_product::ProductService;

pub fn vendor_rider_router() -> Router<AppState> {
    Router::new()
        .route(
            "/vendor/products",
            get(vendor_list_products_handler).post(vendor_create_product_handler),
        )
        .route("/vendor/orders", get(vendor_list_orders_handler))
        .route("/vendor/orders/{id}", get(vendor_get_order_handler))
        .route(
            "/vendor/fulfillments/{id}/transition",
            post(vendor_transition_fulfillment_handler),
        )
        .merge(crate::routes::rider_ops::rider_router())
}

#[derive(Debug, Deserialize)]
struct VendorCreateProductBody {
    pub title: String,
    pub mrp_minor: Option<i64>,
    pub hs_code: Option<String>,
}

async fn vendor_create_product_handler(
    State(state): State<AppState>,
    vendor: VendorCtx,
    Json(body): Json<VendorCreateProductBody>,
) -> Response {
    let req_id = vendor.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                guard_write(&vendor.ctx, &vendor.ctx.shop_id, "product", "create")?;
                let seller_id = SellerId::parse(&vendor.vendor_id)?;
                let input = CreateProductInput {
                    seller_id: Some(seller_id),
                    title: body.title,
                    subtitle: None,
                    handle: None,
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
                    &vendor.ctx,
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&vendor.ctx, &prod, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::created(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn vendor_list_products_handler(
    State(state): State<AppState>,
    vendor: VendorCtx,
    Query(page): Query<CursorPageParams>,
) -> Response {
    let req_id = vendor.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let seller_id = SellerId::parse(&vendor.vendor_id)?;
                let mut filter = ProductFilter {
                    seller_id: Some(seller_id),
                    ..Default::default()
                };
                filter.page.limit = PageSize::try_new(page.clamped_limit())?;
                let pg = ProductService::list_and_count_products(
                    env.store(),
                    &vendor.ctx,
                    &filter,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&vendor.ctx, &pg, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn vendor_list_orders_handler(
    State(state): State<AppState>,
    vendor: VendorCtx,
    Query(page): Query<CursorPageParams>,
) -> Response {
    let req_id = vendor.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let seller_id = SellerId::parse(&vendor.vendor_id)?;
                let filter = OrderListFilter {
                    seller_id: Some(seller_id),
                    page_size: Some(page.clamped_limit()),
                    ..Default::default()
                };
                let pg = OrderModuleService::list_orders(env.store(), &vendor.ctx, filter).await?;
                to_filtered_api_value(&vendor.ctx, &pg, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn vendor_get_order_handler(
    State(state): State<AppState>,
    vendor: VendorCtx,
    Path(id): Path<String>,
) -> Response {
    let req_id = vendor.edge.request_id.clone();
    let id_c = id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let oid = OrderId::parse(&id_c)?;
                let seller_id = SellerId::parse(&vendor.vendor_id)?;
                let ord = OrderModuleService::get_order(env.store(), &vendor.ctx, &oid).await?;
                let belongs_to_vendor = ord.order.seller_id.as_ref() == Some(&seller_id)
                    || ord
                        .items
                        .iter()
                        .any(|it| it.seller_id.as_ref() == Some(&seller_id));
                if !belongs_to_vendor {
                    return Err(vendor.mask_idor(
                        EngineError::Forbidden {
                            resource: "order".to_string(),
                            operation: "cross_seller_read".to_string(),
                        },
                        "order",
                        &id_c,
                    ));
                }
                to_filtered_api_value(&vendor.ctx, &ord, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}

async fn vendor_transition_fulfillment_handler(
    State(state): State<AppState>,
    vendor: VendorCtx,
    Path(id): Path<String>,
    Json(mut input): Json<MarkFulfillmentTransitionInput>,
) -> Response {
    let req_id = vendor.edge.request_id.clone();
    let res = state
        .try_run_local(move |env| {
            Box::pin(async move {
                let seller_id = SellerId::parse(&vendor.vendor_id)?;
                input.fulfillment_id = FulfillmentId::parse(&id)?;
                let existing = FulfillmentOpsRepository::find_fulfillment(
                    env.store(),
                    &vendor.ctx.shop_id,
                    &input.fulfillment_id,
                )
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment".to_string(),
                    id: id.clone(),
                })?;
                if existing.seller_id.as_ref() != Some(&seller_id) {
                    return Err(EngineError::NotFound {
                        entity: "fulfillment".to_string(),
                        id,
                    });
                }
                let ful = FulfillmentLifecycleService::transition_fulfillment_for_seller(
                    env.store(),
                    &env.event_sink,
                    &vendor.ctx,
                    Some(&seller_id),
                    input,
                    env.now_ms(),
                )
                .await?;
                to_filtered_api_value(&vendor.ctx, &ful, &[])
            })
        })
        .await
        .and_then(|r| r);

    match res {
        Ok(v) => ApiResponse::ok(req_id, v),
        Err(e) => ApiError::from(e).into_response_with_id(req_id),
    }
}
