//! Pure mapper slicing `HydratedCartDto` + `SellerSplitSummary` into per-seller `HydratedOrderDto` (`storeos-order`).

use crate::inputs::PlaceOrderFromCartInput;
use crate::models::{
    HydratedOrderDto, OrderAddressDto, OrderCreditLineDto, OrderFulfillmentStatus,
    OrderLineAdjustmentDto, OrderLineItemDto, OrderLineTaxLineDto, OrderOrigin,
    OrderPaymentStatus, OrderRecordDto, OrderShippingAdjustmentDto, OrderShippingMethodDto,
    OrderShippingTaxLineDto, OrderStatus, OrderTaxCategory, OrderTransactionDto,
};
use crate::models_ops::StoreOrderPolicyDto;
use crate::service_shared::map_cart_credit_kind;
use crate::validators::DAY_MS;
use serde_json::Map;
use std::collections::HashSet;
use storeos_cart::models::{AddressKind, CartAddressDto, HydratedCartDto};
use storeos_cart::models_ops::SellerSplitSummary;
use storeos_kernel::types::{
    EngineError, OrderAddressId, OrderCreditLineId, OrderGroupId, OrderId, OrderItemId,
    OrderLineAdjustmentId, OrderLineItemId, OrderLineTaxLineId, OrderShippingAdjustmentId,
    OrderShippingMethodId, OrderShippingTaxLineId, OrderTransactionId, RequestContext, ShopId,
};

#[allow(clippy::too_many_arguments)]
pub fn build_split_hydrated_order(
    ctx: &RequestContext,
    input: &PlaceOrderFromCartInput,
    policy: &StoreOrderPolicyDto,
    cart: &HydratedCartDto,
    split: &SellerSplitSummary,
    group_id: &OrderGroupId,
    order_id: &OrderId,
    display_id: String,
    share_paid_minor: i64,
    rto_score: i64,
    rto_reasons: Vec<String>,
    rto_global_hash_hit: bool,
    cod_otp_required: bool,
    requires_b2b_approval: bool,
    clean_po: Option<String>,
    gst_state_code: Option<String>,
    vague_landmark: bool,
    phone: Option<String>,
    now_ms: i64,
) -> Result<HydratedOrderDto, EngineError> {
    let shipping_address = cart.shipping_address.as_ref().map(|a| {
        map_cart_addr(
            &ctx.shop_id,
            order_id,
            AddressKind::Shipping,
            a,
            gst_state_code.clone(),
            vague_landmark,
            now_ms,
        )
    });
    let billing_address = cart.billing_address.as_ref().map(|a| {
        map_cart_addr(&ctx.shop_id, order_id, AddressKind::Billing, a, None, false, now_ms)
    });

    let line_id_set: HashSet<&str> = split.line_item_ids.iter().map(|i| i.as_str()).collect();
    let ship_id_set: HashSet<&str> = split.shipping_method_ids.iter().map(String::as_str).collect();

    let mut cogs_minor: i64 = 0;
    let mut items = Vec::new();
    for (idx, ci) in cart.items.iter().enumerate() {
        if !line_id_set.contains(ci.id.as_str()) {
            continue;
        }
        let unit_cogs = input.line_cogs_minor.get(ci.id.as_str()).copied().unwrap_or(0);
        cogs_minor = cogs_minor
            .checked_add(unit_cogs.saturating_mul(ci.quantity))
            .ok_or(EngineError::MathOverflow)?;
        let li_id = OrderLineItemId::new();
        let oi_id = OrderItemId::new();
        let tax_cat = input
            .line_tax_categories
            .get(ci.id.as_str())
            .copied()
            .unwrap_or(OrderTaxCategory::Taxable);
        let serial_imei = input.line_serial_imeis.get(ci.id.as_str()).cloned();
        let adjs = ci
            .adjustments
            .iter()
            .map(|a| OrderLineAdjustmentDto {
                id: OrderLineAdjustmentId::new(),
                shop_id: ctx.shop_id.clone(),
                order_id: order_id.clone(),
                version: 1,
                item_id: oi_id.clone(),
                promotion_id: a.promotion_id.clone(),
                promotion_code: a.code.clone(),
                description: a.description.clone(),
                amount_minor: a.amount_minor,
                is_tax_inclusive: a.is_tax_inclusive,
                provider_id: a.provider_id.clone(),
                metadata: a.metadata.clone(),
                created_at_ms: now_ms,
            })
            .collect();
        let taxes = ci
            .tax_lines
            .iter()
            .map(|t| OrderLineTaxLineDto {
                id: OrderLineTaxLineId::new(),
                shop_id: ctx.shop_id.clone(),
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
                metadata: t.metadata.clone(),
                created_at_ms: now_ms,
            })
            .collect();
        items.push(OrderLineItemDto {
            id: li_id,
            order_item_id: oi_id,
            shop_id: ctx.shop_id.clone(),
            order_id: order_id.clone(),
            version: 1,
            variant_id: ci.variant_id.clone(),
            product_id: ci.product_id.clone(),
            seller_id: ci.seller_id.clone(),
            shipping_profile_id: ci.shipping_profile_id.clone(),
            parent_line_item_id: None,
            line_kind: ci.line_kind,
            title: ci.title.clone(),
            subtitle: ci.subtitle.clone(),
            thumbnail: ci.thumbnail.clone(),
            product_title: ci.product_title.clone(),
            product_handle: ci.product_handle.clone(),
            product_type: ci.product_type.clone(),
            product_collection: ci.product_collection.clone(),
            variant_sku: ci.variant_sku.clone(),
            variant_barcode: ci.variant_barcode.clone(),
            variant_title: ci.variant_title.clone(),
            variant_option_values: ci.variant_option_values.clone(),
            hsn_code: ci.hsn_code.clone(),
            tax_category: tax_cat,
            serial_imei,
            unit_price_minor: ci.unit_price_minor,
            compare_at_unit_price_minor: ci.compare_at_unit_price_minor,
            unit_mrp_minor: ci.unit_mrp_minor,
            cost_minor: unit_cogs,
            quantity: ci.quantity,
            fulfilled_quantity: 0,
            packed_quantity: 0,
            shipped_quantity: 0,
            delivered_quantity: 0,
            return_requested_quantity: 0,
            return_received_quantity: 0,
            return_dismissed_quantity: 0,
            written_off_quantity: 0,
            is_closed: false,
            requires_shipping: ci.requires_shipping,
            is_discountable: ci.is_discountable,
            is_giftcard: ci.is_giftcard,
            is_tax_inclusive: ci.is_tax_inclusive,
            is_custom_price: ci.is_custom_price,
            sort_index: i64::try_from(idx).unwrap_or(0),
            metadata: ci.metadata.clone(),
            adjustments: adjs,
            tax_lines: taxes,
            totals: Default::default(),
        });
    }

    let shipping_methods: Vec<OrderShippingMethodDto> = cart
        .shipping_methods
        .iter()
        .filter(|sm| ship_id_set.contains(sm.id.as_str()))
        .map(|sm| {
            let sm_id = OrderShippingMethodId::new();
            let adjs = sm
                .adjustments
                .iter()
                .map(|a| OrderShippingAdjustmentDto {
                    id: OrderShippingAdjustmentId::new(),
                    shop_id: ctx.shop_id.clone(),
                    order_id: order_id.clone(),
                    version: 1,
                    shipping_method_id: sm_id.clone(),
                    promotion_id: a.promotion_id.clone(),
                    promotion_code: a.code.clone(),
                    description: a.description.clone(),
                    amount_minor: a.amount_minor,
                    is_tax_inclusive: a.is_tax_inclusive,
                    provider_id: a.provider_id.clone(),
                    metadata: a.metadata.clone(),
                    created_at_ms: now_ms,
                })
                .collect();
            let taxes = sm
                .tax_lines
                .iter()
                .map(|t| OrderShippingTaxLineDto {
                    id: OrderShippingTaxLineId::new(),
                    shop_id: ctx.shop_id.clone(),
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
                    metadata: t.metadata.clone(),
                    created_at_ms: now_ms,
                })
                .collect();
            OrderShippingMethodDto {
                id: sm_id,
                shop_id: ctx.shop_id.clone(),
                order_id: order_id.clone(),
                version: 1,
                seller_id: sm.seller_id.clone(),
                shipping_option_id: sm.shipping_option_id.clone(),
                shipping_profile_id: sm.shipping_profile_id.clone(),
                collection_point_id: sm.collection_point_id.clone(),
                return_id: None,
                claim_id: None,
                exchange_id: None,
                name: sm.name.clone(),
                description: sm.description.clone(),
                amount_minor: sm.amount_minor,
                is_tax_inclusive: sm.is_tax_inclusive,
                is_custom_amount: false,
                data: sm.data.clone(),
                metadata: sm.metadata.clone(),
                adjustments: adjs,
                tax_lines: taxes,
                totals: Default::default(),
            }
        })
        .collect();

    let credit_lines: Vec<OrderCreditLineDto> = split
        .allocated_credits
        .iter()
        .map(|ac| OrderCreditLineDto {
            id: OrderCreditLineId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: order_id.clone(),
            version: 1,
            kind: map_cart_credit_kind(ac.kind),
            reference: ac.reference.clone(),
            reference_id: ac.reference_id.clone(),
            amount_minor: ac.amount_minor,
            note: Some(ac.code_or_label.clone()),
            metadata: Map::new(),
            created_at_ms: now_ms,
        })
        .collect();

    let transactions = if share_paid_minor > 0 {
        vec![OrderTransactionDto {
            id: OrderTransactionId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: order_id.clone(),
            version: 1,
            amount_minor: share_paid_minor,
            currency_code: cart.cart.currency_code,
            reference: Some("CHECKOUT".to_string()),
            reference_id: input.payment_collection_id.as_ref().map(|v| v.to_string()),
            return_id: None,
            claim_id: None,
            exchange_id: None,
            payment_collection_id: input.payment_collection_id.clone(),
            is_dispute_hold: false,
            note: Some("Checkout payment recorded".to_string()),
            metadata: Map::new(),
            created_at_ms: now_ms,
        }]
    } else {
        Vec::new()
    };

    let expires_at_ms = policy
        .auto_expire_unconfirmed_mins
        .map(|mins| now_ms.saturating_add(mins.saturating_mul(60_000)));
    let guest_exp = input
        .guest_lookup_token
        .as_ref()
        .map(|_| now_ms.saturating_add(policy.guest_lookup_expiry_days.saturating_mul(DAY_MS)));
    let initial_status = if requires_b2b_approval || cod_otp_required {
        OrderStatus::RequiresAction
    } else {
        OrderStatus::Pending
    };

    let order = OrderRecordDto {
        id: order_id.clone(),
        shop_id: ctx.shop_id.clone(),
        order_group_id: Some(group_id.clone()),
        parent_order_id: None,
        seller_id: split.seller_id.clone(),
        cart_id: Some(cart.cart.id.clone()),
        region_id: cart.cart.region_id.clone(),
        sales_channel_id: cart.cart.sales_channel_id.clone(),
        customer_id: cart.cart.customer_id.clone(),
        company_id: cart.cart.company_id.clone(),
        display_id,
        custom_display_id: input.custom_display_id.clone(),
        is_draft: false,
        origin: OrderOrigin::Checkout,
        status: initial_status,
        payment_status: OrderPaymentStatus::NotPaid,
        fulfillment_status: OrderFulfillmentStatus::NotFulfilled,
        is_locked: false,
        invoicing_closed: false,
        invoice_id: None,
        email: cart.cart.email.clone(),
        phone,
        currency_code: cart.cart.currency_code,
        locale: cart.cart.locale.clone(),
        payment_mode: input.payment_mode,
        rto_risk_score: rto_score,
        rto_reasons,
        rto_global_hash_hit,
        cod_otp_required,
        guest_lookup_expires_at_ms: guest_exp,
        po_number: clean_po,
        po_date_ms: input.po_date_ms,
        ship_until_ms: input.ship_until_ms,
        tax_identifier_kind: cart.cart.tax_identifier_kind.clone(),
        tax_identifier_value: cart.cart.tax_identifier_value.clone(),
        tax_exemption_reason: cart.cart.tax_exemption_reason.clone(),
        pack_weight_grams: None,
        pack_photo_b2_key: None,
        open_box_otp_verified: false,
        delivered_at_ms: None,
        expires_at_ms,
        canceled_at_ms: None,
        cancel_reason: None,
        completed_at_ms: None,
        archived_at_ms: None,
        archive_reason: None,
        no_notification: false,
        cogs_minor,
        margin_minor: 0,
        customer_notes: input.customer_notes.clone().or_else(|| cart.cart.customer_note.clone()),
        internal_note: input.internal_note.clone(),
        metadata: input.metadata.clone(),
        ledger_version: 1,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    Ok(HydratedOrderDto {
        order,
        shipping_address,
        billing_address,
        items,
        shipping_methods,
        credit_lines,
        transactions,
        summary: Default::default(),
    })
}

fn map_cart_addr(
    shop_id: &ShopId,
    order_id: &OrderId,
    kind: AddressKind,
    a: &CartAddressDto,
    gst_state_code: Option<String>,
    is_vague_landmark: bool,
    now_ms: i64,
) -> OrderAddressDto {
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
        is_vague_landmark,
        courier_line: None,
        phone: a.phone.clone(),
        metadata: a.metadata.clone(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    }
}

pub fn is_vague_address(addr: Option<&CartAddressDto>) -> bool {
    let Some(a) = addr else {
        return false;
    };
    let line1 = a.address_1.as_deref().unwrap_or("").trim();
    let lower = line1.to_ascii_lowercase();
    let has_digit = line1.bytes().any(|b| b.is_ascii_digit());
    line1.len() < 8
        || (!has_digit && (lower.contains("near") || lower.contains("mandir") || lower.contains("chowk")))
}
