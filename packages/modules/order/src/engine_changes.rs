//! Virtual `OrderChangeActionDto` replay engine for live order-edit previews and OCC commits (`storeos-order`).

use crate::engine_totals::decorate_order_totals;
use crate::errors::{conflict_err, val_err};
use crate::models::{HydratedOrderDto, OrderLineItemDto, OrderShippingMethodDto};
use crate::models_ops::{OrderChangeActionDto, OrderChangeActionKind};
use storeos_cart::models::CartLineKind;
use storeos_kernel::types::{
    EngineError, OrderCreditLineId, OrderItemId, OrderLineItemId, OrderShippingMethodId, Paise,
};

/// Applies ordered `OrderChangeActionDto` steps in memory for live preview and confirm commits.
pub fn apply_change_actions_virtual(
    hydrated: &mut HydratedOrderDto,
    actions: &[OrderChangeActionDto],
) -> Result<(), EngineError> {
    let mut sorted = actions.to_vec();
    sorted.sort_by_key(|a| a.ordering);

    for act in &sorted {
        match act.action {
            OrderChangeActionKind::ItemAdd => {
                let qty = act
                    .details
                    .get("quantity")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(1);
                if qty <= 0 {
                    return Err(val_err("INVALID_ACTION_QTY", "ItemAdd quantity must be > 0"));
                }
                let unit_price = act
                    .amount_minor
                    .or_else(|| act.details.get("unit_price_minor").and_then(|v| v.as_i64()))
                    .unwrap_or(0);
                Paise(unit_price).validate_d1_safe()?;
                let title = act
                    .details
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Added Item")
                    .to_string();
                let new_li = OrderLineItemDto {
                    id: OrderLineItemId::new(),
                    order_item_id: OrderItemId::new(),
                    shop_id: hydrated.order.shop_id.clone(),
                    order_id: hydrated.order.id.clone(),
                    version: act.version,
                    variant_id: None,
                    product_id: None,
                    seller_id: hydrated.order.seller_id.clone(),
                    shipping_profile_id: None,
                    parent_line_item_id: None,
                    line_kind: CartLineKind::Product,
                    title,
                    subtitle: None,
                    thumbnail: None,
                    product_title: None,
                    product_handle: None,
                    product_type: None,
                    product_collection: None,
                    variant_sku: act.details.get("sku").and_then(|v| v.as_str()).map(ToString::to_string),
                    variant_barcode: None,
                    variant_title: None,
                    variant_option_values: serde_json::Map::new(),
                    hsn_code: None,
                    tax_category: Default::default(),
                    serial_imei: None,
                    unit_price_minor: unit_price,
                    compare_at_unit_price_minor: None,
                    unit_mrp_minor: None,
                    cost_minor: 0,
                    quantity: qty,
                    fulfilled_quantity: 0,
                    packed_quantity: 0,
                    shipped_quantity: 0,
                    delivered_quantity: 0,
                    return_requested_quantity: 0,
                    return_received_quantity: 0,
                    return_dismissed_quantity: 0,
                    written_off_quantity: 0,
                    is_closed: false,
                    requires_shipping: act
                        .details
                        .get("requires_shipping")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                    is_discountable: true,
                    is_giftcard: false,
                    is_tax_inclusive: act
                        .details
                        .get("is_tax_inclusive")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    is_custom_price: true,
                    sort_index: i64::try_from(hydrated.items.len()).unwrap_or(0),
                    metadata: serde_json::Map::new(),
                    adjustments: Vec::new(),
                    tax_lines: Vec::new(),
                    totals: Default::default(),
                };
                hydrated.items.push(new_li);
            }
            OrderChangeActionKind::ItemUpdate => {
                let target = find_target_item_mut(hydrated, act)?;
                if let Some(new_qty) = act.details.get("quantity").and_then(|v| v.as_i64()) {
                    if new_qty < target.fulfilled_quantity || new_qty <= 0 {
                        return Err(conflict_err("ItemUpdate quantity cannot fall below fulfilled_quantity or 1"));
                    }
                    target.quantity = new_qty;
                }
                if let Some(new_price) = act.amount_minor.or_else(|| {
                    act.details.get("unit_price_minor").and_then(|v| v.as_i64())
                }) {
                    Paise(new_price).validate_d1_safe()?;
                    if new_price < 0 {
                        return Err(val_err("NEGATIVE_PRICE", "unit_price_minor cannot be negative"));
                    }
                    target.unit_price_minor = new_price;
                }
            }
            OrderChangeActionKind::ItemRemove => {
                let target = find_target_item_mut(hydrated, act)?;
                let dec_qty = act
                    .details
                    .get("quantity")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(target.quantity);
                let next_qty = target.quantity.saturating_sub(dec_qty);
                if dec_qty <= 0 || next_qty < target.fulfilled_quantity {
                    return Err(conflict_err("Cannot remove already fulfilled item quantity"));
                }
                if next_qty == 0 {
                    let rem_id = target.order_item_id.clone();
                    hydrated.items.retain(|i| i.order_item_id != rem_id);
                } else {
                    target.quantity = next_qty;
                }
            }
            OrderChangeActionKind::ShippingAdd => {
                let amt = act.amount_minor.unwrap_or(0);
                if amt < 0 {
                    return Err(val_err("NEGATIVE_SHIPPING", "Shipping amount cannot be negative"));
                }
                let name = act
                    .details
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Order Adjustment Shipping")
                    .to_string();
                hydrated.shipping_methods.push(OrderShippingMethodDto {
                    id: OrderShippingMethodId::new(),
                    shop_id: hydrated.order.shop_id.clone(),
                    order_id: hydrated.order.id.clone(),
                    version: act.version,
                    seller_id: hydrated.order.seller_id.clone(),
                    shipping_option_id: None,
                    shipping_profile_id: None,
                    collection_point_id: None,
                    return_id: act.return_id.clone(),
                    claim_id: act.claim_id.clone(),
                    exchange_id: act.exchange_id.clone(),
                    name,
                    description: None,
                    amount_minor: amt,
                    is_tax_inclusive: false,
                    is_custom_amount: true,
                    data: serde_json::Map::new(),
                    metadata: serde_json::Map::new(),
                    adjustments: Vec::new(),
                    tax_lines: Vec::new(),
                    totals: Default::default(),
                });
            }
            OrderChangeActionKind::ShippingRemove => {
                if let Some(ref_id) = &act.reference_id {
                    hydrated
                        .shipping_methods
                        .retain(|sm| sm.id.as_str() != ref_id);
                }
            }
            OrderChangeActionKind::ReturnItem => {
                let qty = act.details.get("quantity").and_then(|v| v.as_i64()).unwrap_or(0);
                let target = find_target_item_mut(hydrated, act)?;
                target.return_requested_quantity += qty;
            }
            OrderChangeActionKind::ReceiveReturnItem => {
                let qty = act.details.get("quantity").and_then(|v| v.as_i64()).unwrap_or(0);
                let target = find_target_item_mut(hydrated, act)?;
                target.return_requested_quantity =
                    target.return_requested_quantity.saturating_sub(qty);
                target.return_received_quantity += qty;
            }
            OrderChangeActionKind::ReceiveDamagedReturnItem => {
                let qty = act.details.get("quantity").and_then(|v| v.as_i64()).unwrap_or(0);
                let target = find_target_item_mut(hydrated, act)?;
                target.return_requested_quantity =
                    target.return_requested_quantity.saturating_sub(qty);
                target.return_dismissed_quantity += qty;
                target.written_off_quantity += qty;
            }
            OrderChangeActionKind::WriteOffItem => {
                let qty = act.details.get("quantity").and_then(|v| v.as_i64()).unwrap_or(0);
                let target = find_target_item_mut(hydrated, act)?;
                target.written_off_quantity += qty;
            }
            OrderChangeActionKind::CreditLineAdd => {
                let amt = act.amount_minor.unwrap_or(0);
                if amt <= 0 {
                    return Err(val_err("INVALID_CREDIT", "Credit line amount must be positive"));
                }
                hydrated.credit_lines.push(crate::models::OrderCreditLineDto {
                    id: OrderCreditLineId::new(),
                    shop_id: hydrated.order.shop_id.clone(),
                    order_id: hydrated.order.id.clone(),
                    version: act.version,
                    kind: crate::models::OrderCreditLineKind::RefundCredit,
                    reference: act.reference.clone(),
                    reference_id: act.reference_id.clone(),
                    amount_minor: amt,
                    note: act.internal_note.clone(),
                    metadata: serde_json::Map::new(),
                    created_at_ms: act.created_at_ms,
                });
            }
        }
    }
    decorate_order_totals(
        hydrated,
        hydrated.summary.restocking_fee_total_minor,
        hydrated.summary.exchange_bonus_total_minor,
        Some(hydrated.summary.original_order_total_minor),
    )
}

fn find_target_item_mut<'a>(
    hydrated: &'a mut HydratedOrderDto,
    act: &OrderChangeActionDto,
) -> Result<&'a mut OrderLineItemDto, EngineError> {
    let ref_id = act
        .reference_id
        .as_deref()
        .or_else(|| act.details.get("order_item_id").and_then(|v| v.as_str()))
        .ok_or_else(|| val_err("MISSING_ITEM_REF", "Action requires reference_id or order_item_id"))?;
    hydrated
        .items
        .iter_mut()
        .find(|i| i.order_item_id.as_str() == ref_id)
        .ok_or_else(|| conflict_err(format!("Target order item '{ref_id}' not found in order")))
}
