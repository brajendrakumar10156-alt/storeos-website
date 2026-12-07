//! Fail-closed row decoders and actor-sensitive field redaction for `storeos-inventory`.

use crate::models::{
    DropshipSupplierDto, InventoryItemDto, InventoryLevelDto, InventoryLotDto, ReservationItemDto,
    ReservationStatus, StockMovementDto, StockMovementKind, SupplierMode, UnitScale,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{Actor, EngineError, Paise, RequestContext};
use storeos_mod_common::{
    is_storefront_actor, row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str,
    row_opt_typed_id, row_paise, row_str, row_typed_id,
};

pub const ITEM_SELECT_COLS: &str = "id, seller_id, variant_id, sku, barcode, unit_scale, \
    dropship_supplier_id, supplier_cost_minor, low_stock_threshold, requires_shipping, title, \
    description, thumbnail, origin_country, hs_code, mid_code, material, weight_grams, \
    length_mm, height_mm, width_mm, metadata_json, version, created_at_ms, updated_at_ms, \
    deleted_at_ms";

pub const LEVEL_SELECT_COLS: &str = "id, inventory_item_id, location_id, stocked_quantity, \
    reserved_quantity, incoming_quantity, unavailable_quantity, allow_backorder_default, \
    metadata_json, version, created_at_ms, updated_at_ms";

pub const RESERVATION_SELECT_COLS: &str = "id, inventory_item_id, inventory_level_id, \
    location_id, order_id, cart_id, line_item_id, idempotency_key, quantity, allow_backorder, \
    status, description, external_id, created_by, metadata_json, expires_at_ms, version, \
    created_at_ms, updated_at_ms";

pub const LOT_SELECT_COLS: &str = "id, inventory_level_id, inventory_item_id, location_id, \
    lot_code, qty_available, cost_per_unit_minor, manufactured_at_ms, expires_at_ms, \
    is_quarantined, version, created_at_ms";

pub const MOVEMENT_SELECT_COLS: &str = "id, inventory_item_id, inventory_level_id, location_id, \
    lot_id, reservation_id, movement_kind, quantity_delta, balance_after, reference_id, \
    actor_id, reason, created_at_ms";

pub const SUPPLIER_SELECT_COLS: &str = "id, name, supplier_mode, on_time_rate_bps, \
    cancellation_rate_bps, dissatisfaction_rate_bps, rto_rate_bps, auto_confirm_orders, \
    is_active, version, created_at_ms";

pub fn can_view_supplier_costs(ctx: &RequestContext) -> bool {
    if is_storefront_actor(&ctx.actor) {
        return false;
    }
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SecretApiKey { .. } | Actor::SystemJob { .. } => true,
        Actor::MerchantMember {
            is_owner,
            permissions,
            ..
        } => {
            *is_owner
                || permissions.iter().any(|p| {
                    matches!(
                        p.as_str(),
                        "*" | "inventory:*" | "inventory:write" | "inventory:cost"
                    )
                })
        }
        Actor::PublishableStorefront { .. }
        | Actor::WebhookVerifier { .. }
        | Actor::Rider { .. } => false,
    }
}

pub fn decode_level_row(row: &Map<String, Value>) -> Result<InventoryLevelDto, EngineError> {
    let stocked_quantity = row_i64(row, "stocked_quantity")?;
    let reserved_quantity = row_i64(row, "reserved_quantity")?;
    let unavailable_quantity = row_i64(row, "unavailable_quantity")?;
    let available_quantity = stocked_quantity
        .saturating_sub(reserved_quantity)
        .saturating_sub(unavailable_quantity);

    Ok(InventoryLevelDto {
        id: row_typed_id(row, "id")?,
        inventory_item_id: row_typed_id(row, "inventory_item_id")?,
        location_id: row_typed_id(row, "location_id")?,
        stocked_quantity,
        reserved_quantity,
        incoming_quantity: row_i64(row, "incoming_quantity")?,
        unavailable_quantity,
        available_quantity,
        allow_backorder_default: row_bool(row, "allow_backorder_default")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_item_row(
    row: &Map<String, Value>,
    ctx: &RequestContext,
) -> Result<InventoryItemDto, EngineError> {
    let show_cost = can_view_supplier_costs(ctx);
    let cost = row_paise(row, "supplier_cost_minor")?;
    let supplier_id = if show_cost {
        row_opt_typed_id(row, "dropship_supplier_id")?
    } else {
        None
    };

    Ok(InventoryItemDto {
        id: row_typed_id(row, "id")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        sku: row_str(row, "sku")?,
        barcode: row_opt_str(row, "barcode"),
        unit_scale: UnitScale::parse(&row_str(row, "unit_scale")?)?,
        dropship_supplier_id: supplier_id,
        supplier_cost_minor: show_cost.then_some(cost),
        low_stock_threshold: row_i64(row, "low_stock_threshold")?,
        requires_shipping: row_bool(row, "requires_shipping")?,
        title: row_opt_str(row, "title"),
        description: row_opt_str(row, "description"),
        thumbnail: row_opt_str(row, "thumbnail"),
        origin_country: row_opt_str(row, "origin_country"),
        hs_code: row_opt_str(row, "hs_code"),
        mid_code: row_opt_str(row, "mid_code"),
        material: row_opt_str(row, "material"),
        weight_grams: row_i64(row, "weight_grams")?,
        length_mm: row_i64(row, "length_mm")?,
        height_mm: row_i64(row, "height_mm")?,
        width_mm: row_i64(row, "width_mm")?,
        location_levels: Vec::new(),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_reservation_row(row: &Map<String, Value>) -> Result<ReservationItemDto, EngineError> {
    Ok(ReservationItemDto {
        id: row_typed_id(row, "id")?,
        inventory_item_id: row_typed_id(row, "inventory_item_id")?,
        inventory_level_id: row_typed_id(row, "inventory_level_id")?,
        location_id: row_typed_id(row, "location_id")?,
        order_id: row_opt_typed_id(row, "order_id")?,
        cart_id: row_opt_typed_id(row, "cart_id")?,
        line_item_id: row_opt_str(row, "line_item_id"),
        idempotency_key: row_opt_str(row, "idempotency_key"),
        quantity: row_i64(row, "quantity")?,
        allow_backorder: row_bool(row, "allow_backorder")?,
        status: ReservationStatus::parse(&row_str(row, "status")?)?,
        description: row_opt_str(row, "description"),
        external_id: row_opt_str(row, "external_id"),
        created_by: row_opt_str(row, "created_by"),
        metadata: row_json_map(row, "metadata_json")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_lot_row(
    row: &Map<String, Value>,
    show_cost: bool,
) -> Result<InventoryLotDto, EngineError> {
    let cost = Paise(row_i64(row, "cost_per_unit_minor")?).validate_d1_safe()?;
    Ok(InventoryLotDto {
        id: row_typed_id(row, "id")?,
        inventory_level_id: row_typed_id(row, "inventory_level_id")?,
        inventory_item_id: row_typed_id(row, "inventory_item_id")?,
        location_id: row_typed_id(row, "location_id")?,
        lot_code: row_str(row, "lot_code")?,
        qty_available: row_i64(row, "qty_available")?,
        cost_per_unit_minor: show_cost.then_some(cost),
        manufactured_at_ms: row_opt_i64(row, "manufactured_at_ms"),
        expires_at_ms: row_opt_i64(row, "expires_at_ms"),
        is_quarantined: row_bool(row, "is_quarantined")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_movement_row(row: &Map<String, Value>) -> Result<StockMovementDto, EngineError> {
    Ok(StockMovementDto {
        id: row_typed_id(row, "id")?,
        inventory_item_id: row_typed_id(row, "inventory_item_id")?,
        inventory_level_id: row_typed_id(row, "inventory_level_id")?,
        location_id: row_typed_id(row, "location_id")?,
        lot_id: row_opt_typed_id(row, "lot_id")?,
        reservation_id: row_opt_typed_id(row, "reservation_id")?,
        movement_kind: StockMovementKind::parse(&row_str(row, "movement_kind")?)?,
        quantity_delta: row_i64(row, "quantity_delta")?,
        balance_after: row_i64(row, "balance_after")?,
        reference_id: row_opt_str(row, "reference_id"),
        actor_id: row_opt_str(row, "actor_id"),
        reason: row_opt_str(row, "reason"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_supplier_row(row: &Map<String, Value>) -> Result<DropshipSupplierDto, EngineError> {
    Ok(DropshipSupplierDto {
        id: row_typed_id(row, "id")?,
        name: row_str(row, "name")?,
        supplier_mode: SupplierMode::parse(&row_str(row, "supplier_mode")?)?,
        on_time_rate_bps: row_i64(row, "on_time_rate_bps")?.clamp(0, 10_000) as u32,
        cancellation_rate_bps: row_i64(row, "cancellation_rate_bps")?.clamp(0, 10_000) as u32,
        dissatisfaction_rate_bps: row_i64(row, "dissatisfaction_rate_bps")?.clamp(0, 10_000) as u32,
        rto_rate_bps: row_i64(row, "rto_rate_bps")?.clamp(0, 10_000) as u32,
        auto_confirm_orders: row_bool(row, "auto_confirm_orders")?,
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
