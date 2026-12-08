//! Admin Inventory Items, Stock Levels, Transfers, Movements, Reservations, FEFO Lots & Dropship Suppliers routes.

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::{clamp_page_size, exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_inventory::{
    BatchInventoryLevelsInput, CreateInventoryItemInput, CreateInventoryLevelInput,
    CreateReservationInput, DeductFefoInput, InventoryItemFilter, InventoryService,
    RegisterDropshipSupplierInput, RegisterLotInput, ReservationFilter, StockMovementFilter,
    TransferStockInput, UpdateInventoryItemInput, UpdateInventoryLevelInput,
    UpdateReservationInput,
};
use storeos_kernel::types::{InventoryItemId, InventoryLotId, LocationId, ReservationId};

pub fn admin_inventory_router() -> Router<AppState> {
    Router::new()
        .route("/admin/inventory-items", get(list_items_handler).post(create_items_handler))
        .route("/admin/inventory-items/{id}", get(get_item_handler).patch(update_item_handler).delete(delete_item_handler))
        .route("/admin/inventory-items/{id}/restore", post(restore_item_handler))
        .route("/admin/inventory-levels", post(create_levels_handler).patch(update_level_handler).delete(delete_level_handler))
        .route("/admin/inventory-levels/batch", post(batch_levels_handler))
        .route("/admin/inventory-levels/transfer", post(transfer_stock_handler))
        .route("/admin/stock-movements", get(list_movements_handler))
        .route("/admin/reservations", get(list_reservations_handler).post(create_reservations_handler))
        .route("/admin/reservations/{id}", patch(update_reservation_handler))
        .route("/admin/reservations/{id}/release", post(release_reservation_handler))
        .route("/admin/reservations/{id}/fulfill", post(fulfill_reservation_handler))
        .route("/admin/inventory-lots", post(register_lot_handler))
        .route("/admin/inventory-lots/{id}/quarantine", post(quarantine_lot_handler))
        .route("/admin/inventory-lots/deduct-fefo", post(deduct_fefo_handler))
        .route("/admin/dropship-suppliers", get(list_suppliers_handler).post(register_supplier_handler))
}

#[derive(Debug, Default, Deserialize)]
struct InvListQuery { pub q: Option<String>, pub include_levels: Option<bool>, pub with_deleted: Option<bool>, pub limit: Option<u32>, pub offset: Option<u64> }

async fn list_items_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<InvListQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("inventory_item", "read")?;
        let mut filter = InventoryItemFilter {
            q: q.q.filter(|s| !s.trim().is_empty()),
            include_levels: q.include_levels.unwrap_or(true),
            with_deleted: q.with_deleted.unwrap_or(false),
            ..Default::default()
        };
        filter.page.limit = clamp_page_size(q.limit)?;
        filter.page.offset = q.offset.unwrap_or(0);
        let pg = InventoryService::list_and_count_inventory_items(env.store(), &admin.ctx, &filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateItemsBody { pub items: Vec<CreateInventoryItemInput> }

async fn create_items_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<CreateItemsBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("inventory_item", "create")?;
        let out = InventoryService::create_inventory_items(env.store(), &env.event_sink, &admin.ctx, body.items, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_item_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("inventory_item", "read")?;
        let iid = InventoryItemId::parse(&id)?;
        let dto = InventoryService::retrieve_inventory_item(env.store(), &admin.ctx, &iid, true).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_item_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<UpdateInventoryItemInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_item", "update")?;
        input.id = InventoryItemId::parse(&id)?;
        let dto = InventoryService::update_inventory_item(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_item_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_item", "delete")?;
        let iid = InventoryItemId::parse(&id)?;
        let deleted = InventoryService::soft_delete_inventory_items(env.store(), &env.event_sink, &admin.ctx, &[iid], env.now_ms()).await?;
        Ok(json!({ "deleted": deleted }))
    })).await
}

async fn restore_item_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_item", "update")?;
        let iid = InventoryItemId::parse(&id)?;
        let dto = InventoryService::restore_inventory_item(env.store(), &env.event_sink, &admin.ctx, &iid, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateLevelsBody { pub levels: Vec<CreateInventoryLevelInput> }

async fn create_levels_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<CreateLevelsBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "create")?;
        let out = InventoryService::create_inventory_levels(env.store(), &env.event_sink, &admin.ctx, body.levels, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn update_level_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpdateInventoryLevelInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        let dto = InventoryService::update_inventory_level(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct DeleteLevelQuery { pub inventory_item_id: String, pub location_id: String }

async fn delete_level_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<DeleteLevelQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "delete")?;
        let iid = InventoryItemId::parse(&q.inventory_item_id)?;
        let lid = LocationId::parse(&q.location_id)?;
        InventoryService::delete_inventory_level(env.store(), &env.event_sink, &admin.ctx, &iid, &lid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn batch_levels_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<BatchInventoryLevelsInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        InventoryService::batch_inventory_levels(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &(), &[])
    })).await
}

async fn transfer_stock_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<TransferStockInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        let out = InventoryService::transfer_stock(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct MovementQuery { pub inventory_item_id: Option<String>, pub location_id: Option<String>, pub limit: Option<u32>, pub offset: Option<u64> }

async fn list_movements_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<MovementQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("inventory_level", "read")?;
        let mut filter = StockMovementFilter {
            inventory_item_id: q.inventory_item_id.as_deref().map(InventoryItemId::parse).transpose()?,
            location_id: q.location_id.as_deref().map(LocationId::parse).transpose()?,
            ..Default::default()
        };
        filter.page.limit = clamp_page_size(q.limit)?;
        filter.page.offset = q.offset.unwrap_or(0);
        let out = InventoryService::list_stock_movements(env.store(), &admin.ctx, &filter).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
struct ResQuery { pub inventory_item_id: Option<String>, pub location_id: Option<String>, pub include_expired: Option<bool>, pub limit: Option<u32>, pub offset: Option<u64> }

async fn list_reservations_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ResQuery>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("reservation_item", "read")?;
        let mut filter = ReservationFilter {
            inventory_item_id: q.inventory_item_id.as_deref().map(InventoryItemId::parse).transpose()?,
            location_id: q.location_id.as_deref().map(LocationId::parse).transpose()?,
            include_expired: q.include_expired.unwrap_or(false),
            ..Default::default()
        };
        filter.page.limit = clamp_page_size(q.limit)?;
        filter.page.offset = q.offset.unwrap_or(0);
        let pg = InventoryService::list_and_count_reservations(env.store(), &admin.ctx, &filter, env.now_ms()).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct CreateResBody { pub reservations: Vec<CreateReservationInput> }

async fn create_reservations_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<CreateResBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("reservation_item", "create")?;
        let out = InventoryService::create_reservations(env.store(), &env.event_sink, &admin.ctx, body.reservations, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn update_reservation_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<UpdateReservationInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("reservation_item", "update")?;
        input.id = ReservationId::parse(&id)?;
        let dto = InventoryService::update_reservation(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn release_reservation_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("reservation_item", "update")?;
        let rid = ReservationId::parse(&id)?;
        InventoryService::release_reservations(env.store(), &env.event_sink, &admin.ctx, &[rid], env.now_ms()).await?;
        Ok(json!({ "released": true }))
    })).await
}

async fn fulfill_reservation_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("reservation_item", "update")?;
        let rid = ReservationId::parse(&id)?;
        InventoryService::fulfill_reservations(env.store(), &env.event_sink, &admin.ctx, &[rid], env.now_ms()).await?;
        Ok(json!({ "fulfilled": true }))
    })).await
}

async fn register_lot_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<RegisterLotInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        let dto = InventoryService::register_lot(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct QuarantineBody { pub quarantined: bool }

async fn quarantine_lot_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<QuarantineBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        let lid = InventoryLotId::parse(&id)?;
        InventoryService::set_lot_quarantine(env.store(), &env.event_sink, &admin.ctx, &lid, body.quarantined, env.now_ms()).await?;
        Ok(json!({ "quarantined": body.quarantined }))
    })).await
}

async fn deduct_fefo_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<DeductFefoInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("inventory_level", "update")?;
        let out = InventoryService::deduct_fefo(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn list_suppliers_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("inventory_item", "read")?;
        let out = InventoryService::list_dropship_suppliers(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn register_supplier_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<RegisterDropshipSupplierInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("inventory_item", "create")?;
        let dto = InventoryService::register_dropship_supplier(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}
