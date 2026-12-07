//! Pure builder mapping `CreateDraftOrderInput` into a version-1 `HydratedOrderDto` (`storeos-order`).

use crate::engine_totals::decorate_order_totals;
use crate::errors::val_err;
use crate::inputs::{CreateDraftOrderInput, DraftOrderAddressInput};
use crate::models::{
    HydratedOrderDto, OrderAddressDto, OrderFulfillmentStatus, OrderLineAdjustmentDto,
    OrderLineItemDto, OrderLineTaxLineDto, OrderOrigin, OrderPaymentStatus, OrderRecordDto,
    OrderShippingMethodDto, OrderShippingTaxLineDto, OrderStatus,
};
use serde_json::Map;
use storeos_cart::models::AddressKind;
use storeos_kernel::types::{
    EngineError, OrderAddressId, OrderId, OrderItemId, OrderLineAdjustmentId, OrderLineItemId,
    OrderLineTaxLineId, OrderShippingMethodId, OrderShippingTaxLineId, Paise, ShopId,
};
use storeos_stock_location::pincode::lookup_india_pincode;

pub fn build_draft_hydrated_order(
    shop_id: &ShopId,
    order_id: &OrderId,
    display_id: String,
    email: Option<String>,
    clean_po: Option<String>,
    input: CreateDraftOrderInput,
    now_ms: i64,
) -> Result<HydratedOrderDto, EngineError> {
    let shipping_address = input
        .shipping_address
        .as_ref()
        .map(|a| to_draft_address(shop_id, order_id, AddressKind::Shipping, a, now_ms));
    let billing_address = input
        .billing_address
        .as_ref()
        .map(|a| to_draft_address(shop_id, order_id, AddressKind::Billing, a, now_ms));

    let mut cogs_minor: i64 = 0;
    let mut items = Vec::with_capacity(input.items.len());
    for (idx, line) in input.items.iter().enumerate() {
        if line.quantity <= 0 || line.unit_price_minor < 0 || line.cost_minor < 0 {
            return Err(val_err(
                "INVALID_DRAFT_LINE",
                "Invalid quantity, price, or COGS on draft line",
            ));
        }
        Paise(line.unit_price_minor).validate_d1_safe()?;
        cogs_minor = cogs_minor
            .checked_add(line.cost_minor.saturating_mul(line.quantity))
            .ok_or(EngineError::MathOverflow)?;
        let li_id = OrderLineItemId::new();
        let oi_id = OrderItemId::new();
        let tax_lines = line
            .tax_lines
            .iter()
            .map(|t| OrderLineTaxLineDto {
                id: OrderLineTaxLineId::new(),
                shop_id: shop_id.clone(),
                order_id: order_id.clone(),
                version: 1,
                item_id: oi_id.clone(),
                tax_rate_id: t.tax_rate_id.clone(),
                code: t.code.clone(),
                description: t.description.clone(),
                rate_ppm: t.rate_ppm,
                amount_minor: t.amount_minor,
                tax_component: t.tax_component,
                provider_id: t.provider_id.clone(),
                metadata: Map::new(),
                created_at_ms: now_ms,
            })
            .collect();
        let adj = if line.discount_minor > 0 {
            vec![OrderLineAdjustmentDto {
                id: OrderLineAdjustmentId::new(),
                shop_id: shop_id.clone(),
                order_id: order_id.clone(),
                version: 1,
                item_id: oi_id.clone(),
                promotion_id: None,
                promotion_code: None,
                description: Some("Draft line discount".to_string()),
                amount_minor: line.discount_minor,
                is_tax_inclusive: line.is_tax_inclusive,
                provider_id: None,
                metadata: Map::new(),
                created_at_ms: now_ms,
            }]
        } else {
            Vec::new()
        };
        items.push(OrderLineItemDto {
            id: li_id,
            order_item_id: oi_id,
            shop_id: shop_id.clone(),
            order_id: order_id.clone(),
            version: 1,
            variant_id: line.variant_id.clone(),
            product_id: line.product_id.clone(),
            seller_id: line.seller_id.clone(),
            shipping_profile_id: line.shipping_profile_id.clone(),
            parent_line_item_id: None,
            line_kind: line.line_kind,
            title: line.title.clone(),
            subtitle: None,
            thumbnail: None,
            product_title: None,
            product_handle: None,
            product_type: None,
            product_collection: None,
            variant_sku: line.sku.clone(),
            variant_barcode: line.barcode.clone(),
            variant_title: None,
            variant_option_values: Map::new(),
            hsn_code: line.hsn_code.clone(),
            tax_category: line.tax_category,
            serial_imei: None,
            unit_price_minor: line.unit_price_minor,
            compare_at_unit_price_minor: line.compare_at_unit_price_minor,
            unit_mrp_minor: None,
            cost_minor: line.cost_minor,
            quantity: line.quantity,
            fulfilled_quantity: 0,
            packed_quantity: 0,
            shipped_quantity: 0,
            delivered_quantity: 0,
            return_requested_quantity: 0,
            return_received_quantity: 0,
            return_dismissed_quantity: 0,
            written_off_quantity: 0,
            is_closed: false,
            requires_shipping: line.requires_shipping,
            is_discountable: true,
            is_giftcard: false,
            is_tax_inclusive: line.is_tax_inclusive,
            is_custom_price: true,
            sort_index: i64::try_from(idx).unwrap_or(0),
            metadata: line.metadata.clone(),
            adjustments: adj,
            tax_lines,
            totals: Default::default(),
        });
    }

    let shipping_methods: Vec<OrderShippingMethodDto> = input
        .shipping_methods
        .iter()
        .map(|s| {
            let sm_id = OrderShippingMethodId::new();
            let tax_lines = s
                .tax_lines
                .iter()
                .map(|t| OrderShippingTaxLineDto {
                    id: OrderShippingTaxLineId::new(),
                    shop_id: shop_id.clone(),
                    order_id: order_id.clone(),
                    version: 1,
                    shipping_method_id: sm_id.clone(),
                    tax_rate_id: t.tax_rate_id.clone(),
                    code: t.code.clone(),
                    description: t.description.clone(),
                    rate_ppm: t.rate_ppm,
                    amount_minor: t.amount_minor,
                    tax_component: t.tax_component,
                    provider_id: t.provider_id.clone(),
                    metadata: Map::new(),
                    created_at_ms: now_ms,
                })
                .collect();
            OrderShippingMethodDto {
                id: sm_id,
                shop_id: shop_id.clone(),
                order_id: order_id.clone(),
                version: 1,
                seller_id: s.seller_id.clone(),
                shipping_option_id: s.shipping_option_id.clone(),
                shipping_profile_id: None,
                collection_point_id: None,
                return_id: None,
                claim_id: None,
                exchange_id: None,
                name: s.name.clone(),
                description: None,
                amount_minor: s.amount_minor,
                is_tax_inclusive: s.is_tax_inclusive,
                is_custom_amount: true,
                data: Map::new(),
                metadata: Map::new(),
                adjustments: Vec::new(),
                tax_lines,
                totals: Default::default(),
            }
        })
        .collect();

    let order = OrderRecordDto {
        id: order_id.clone(),
        shop_id: shop_id.clone(),
        order_group_id: None,
        parent_order_id: None,
        seller_id: input.seller_id,
        cart_id: None,
        region_id: input.region_id,
        sales_channel_id: input.sales_channel_id,
        customer_id: input.customer_id,
        company_id: input.company_id,
        display_id,
        custom_display_id: input.custom_display_id,
        is_draft: true,
        origin: if input.origin == OrderOrigin::Checkout {
            OrderOrigin::Draft
        } else {
            input.origin
        },
        status: OrderStatus::Draft,
        payment_status: OrderPaymentStatus::NotPaid,
        fulfillment_status: OrderFulfillmentStatus::NotFulfilled,
        is_locked: false,
        invoicing_closed: false,
        invoice_id: None,
        email,
        phone: input.phone,
        currency_code: input.currency_code,
        locale: None,
        payment_mode: input.payment_mode,
        rto_risk_score: 0,
        rto_reasons: Vec::new(),
        rto_global_hash_hit: false,
        cod_otp_required: false,
        guest_lookup_expires_at_ms: None,
        po_number: clean_po,
        po_date_ms: input.po_date_ms,
        ship_until_ms: input.ship_until_ms,
        tax_identifier_kind: None,
        tax_identifier_value: None,
        tax_exemption_reason: None,
        pack_weight_grams: None,
        pack_photo_b2_key: None,
        open_box_otp_verified: false,
        delivered_at_ms: None,
        expires_at_ms: input.expires_at_ms,
        canceled_at_ms: None,
        cancel_reason: None,
        completed_at_ms: None,
        archived_at_ms: None,
        archive_reason: None,
        no_notification: false,
        cogs_minor,
        margin_minor: 0,
        customer_notes: input.customer_notes,
        internal_note: input.internal_note,
        metadata: input.metadata,
        ledger_version: 1,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let mut hydrated = HydratedOrderDto {
        order,
        shipping_address,
        billing_address,
        items,
        shipping_methods,
        credit_lines: Vec::new(),
        transactions: Vec::new(),
        summary: Default::default(),
    };
    decorate_order_totals(&mut hydrated, 0, 0, None)?;
    hydrated.order.margin_minor = hydrated
        .summary
        .item_subtotal_minor
        .saturating_sub(hydrated.summary.item_discount_total_minor)
        .saturating_sub(cogs_minor);
    Ok(hydrated)
}

fn to_draft_address(
    shop_id: &ShopId,
    order_id: &OrderId,
    kind: AddressKind,
    a: &DraftOrderAddressInput,
    now_ms: i64,
) -> OrderAddressDto {
    let gst_state_code = a
        .postal_code
        .as_deref()
        .and_then(|pin| lookup_india_pincode(pin, &[]).ok().map(|info| info.state_code));
    OrderAddressDto {
        id: OrderAddressId::new(),
        shop_id: shop_id.clone(),
        order_id: order_id.clone(),
        version: 1,
        address_kind: kind,
        customer_address_id: a.customer_address_id.clone(),
        company: a.company.clone(),
        first_name: a.first_name.clone(),
        last_name: a.last_name.clone(),
        address_1: a.address_1.clone(),
        address_2: a.address_2.clone(),
        city: a.city.clone(),
        country_code: a.country_code.clone(),
        province: a.province.clone(),
        postal_code: a.postal_code.clone(),
        gst_state_code,
        is_vague_landmark: false,
        courier_line: None,
        phone: a.phone.clone(),
        metadata: a.metadata.clone(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    }
}
