//! Fulfillment creation & core lifecycle service (`storeos-fulfillment`).

use crate::engine_packaging::compute_volumetric_grams;
use crate::models::FulfillmentDto;
use crate::models_inputs::CreateFulfillmentInput;
use crate::provider_traits::ProviderBookingInput;
use crate::providers_builtin::resolve_fulfillment_provider;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::validators::{
    validate_awb, validate_json_metadata, validate_pincode_6, validate_provider_id,
    validate_safe_paise,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    EngineError, FulfillmentId, FulfillmentItemId, FulfillmentLabelId, FulfillmentParcelId,
    RequestContext,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_write, require_non_empty, OutboxMutation,
};
use storeos_stock_location::pincode::lookup_india_pincode;

pub const EWAY_THRESHOLD_MINOR: i64 = 5_000_000;

pub struct FulfillmentLifecycleService;

impl FulfillmentLifecycleService {
    pub async fn create_fulfillment(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateFulfillmentInput,
        now_ms: i64,
    ) -> Result<FulfillmentDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment", "create")?;
        if input.items.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_FULFILLMENT_ITEMS",
                message: "Fulfillment requires at least one line item".to_string(),
            });
        }
        let provider_id = validate_provider_id(&input.provider_id)?;
        let provider = resolve_fulfillment_provider(&provider_id)?;
        validate_json_metadata(&input.metadata)?;
        validate_safe_paise(input.collectable_cod_minor, "INVALID_COD_AMOUNT")?;
        validate_safe_paise(input.cod_advance_paid_minor, "INVALID_COD_ADVANCE")?;
        validate_safe_paise(input.value_of_goods_minor, "INVALID_GOODS_VALUE")?;

        let dest_pin = input
            .delivery_address
            .postal_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| {
                if input.delivery_address.country_code.eq_ignore_ascii_case("IN") {
                    validate_pincode_6(p)
                } else {
                    Ok(p.to_string())
                }
            })
            .transpose()?;

        let mut net_grams = 0i64;
        let mut vol_grams = 0i64;
        for item in &input.items {
            if item.quantity <= 0 {
                return Err(EngineError::Validation {
                    code: "INVALID_FULFILLMENT_ITEM_QTY",
                    message: "Fulfillment item quantity must be positive".to_string(),
                });
            }
            let uwt = item.unit_weight_grams.max(0).saturating_mul(item.quantity);
            net_grams = net_grams.saturating_add(uwt);
            let v = compute_volumetric_grams(item.length_mm, item.width_mm, item.height_mm, 5_000)?
                .saturating_mul(item.quantity);
            vol_grams = vol_grams.saturating_add(v);
        }
        let chargeable = net_grams.max(vol_grams);

        let fid = FulfillmentId::new();
        let book_in = ProviderBookingInput {
            fulfillment_id: fid.as_str().to_string(),
            awb_hint: None,
            destination_pincode: dest_pin.clone(),
            chargeable_grams: chargeable,
            collectable_cod_minor: input.collectable_cod_minor,
            is_return: input.is_return,
            data: input.data.clone(),
        };
        let booked = if input.is_return {
            provider.create_return_fulfillment(&book_in).await?
        } else if input.requires_shipping {
            provider.create_fulfillment(&book_in).await?
        } else {
            crate::provider_traits::ProviderBookingOutput {
                awb_number: format!("DIG-{}", &fid.as_str()[..10]),
                tracking_url: None,
                label_url: None,
                carrier_name: "Digital Delivery".to_string(),
                provider_data: json!({ "digital": true }),
            }
        };

        let awb = validate_awb(&booked.awb_number)?;
        let zone_label = match dest_pin.as_deref() {
            Some(p) if input.delivery_address.country_code.eq_ignore_ascii_case("IN") => {
                Some(crate::engine_cod_rto::zone_label(lookup_india_pincode(p, &[])?.zone).to_string())
            }
            _ => None,
        };
        let requires_eway = input.requires_shipping
            && !input.is_return
            && input.value_of_goods_minor.0 >= EWAY_THRESHOLD_MINOR;

        let addr_s = serde_json::to_string(&input.delivery_address)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let data_s = serde_json::to_string(&booked.provider_data)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let meta_s = serde_json::to_string(&input.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO fulfillments (id, shop_id, seller_id, order_id, order_group_id, location_id, shipping_option_id, provider_id, workflow_mode, fulfillment_status, tracking_status, is_return, requires_shipping, awb_number, carrier_name, carrier_mode, zone_label, destination_pincode, weight_grams, volumetric_grams, chargeable_grams, collectable_cod_minor, cod_advance_paid_minor, value_of_goods_minor, requires_eway_bill, delivery_otp_required, created_by, delivery_address_json, data_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'PENDING', 'PENDING', ?, ?, ?, ?, 'MANUAL', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&fid).into(),
                (&ctx.shop_id).into(),
                input.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                input.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                input.order_group_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                (&input.location_id).into(),
                input.shipping_option_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                provider_id.into(),
                input.workflow_mode.to_string().into(),
                SqlValue::Bool(input.is_return),
                SqlValue::Bool(input.requires_shipping),
                awb.clone().into(),
                booked.carrier_name.into(),
                zone_label.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                dest_pin.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                net_grams.into(),
                vol_grams.into(),
                chargeable.into(),
                input.collectable_cod_minor.into(),
                input.cod_advance_paid_minor.into(),
                input.value_of_goods_minor.into(),
                SqlValue::Bool(requires_eway),
                SqlValue::Bool(input.delivery_otp_required),
                actor_label_for_audit(&ctx.actor).into(),
                addr_s.into(),
                data_s.into(),
                meta_s.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for item in &input.items {
            let item_id = FulfillmentItemId::new();
            let title = require_non_empty(&item.title, "INVALID_ITEM_TITLE", "Item title", 256)?;
            let sku = require_non_empty(&item.sku, "INVALID_ITEM_SKU", "Item SKU", 64)?;
            stmts.push(SqlStmt::new(
                "INSERT INTO fulfillment_items (id, shop_id, fulfillment_id, line_item_id, variant_id, inventory_item_id, title, sku, barcode, hsn_code, quantity, packed_quantity, unit_weight_grams, length_mm, width_mm, height_mm, lot_code, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&item_id).into(),
                    (&ctx.shop_id).into(),
                    (&fid).into(),
                    item.line_item_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    item.variant_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    item.inventory_item_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    title.into(),
                    sku.into(),
                    item.barcode.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    item.hsn_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    item.quantity.into(),
                    item.unit_weight_grams.max(0).into(),
                    item.length_mm.max(0).into(),
                    item.width_mm.max(0).into(),
                    item.height_mm.max(0).into(),
                    item.lot_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        let lbl_id = FulfillmentLabelId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO fulfillment_labels (id, shop_id, fulfillment_id, tracking_number, tracking_url, label_url, case_no, is_return_label, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, NULL)",
            vec![
                (&lbl_id).into(),
                (&ctx.shop_id).into(),
                (&fid).into(),
                awb.into(),
                booked.tracking_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                booked.label_url.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                SqlValue::Bool(input.is_return),
                now_ms.into(),
                now_ms.into(),
            ],
        ));

        let parcel_id = FulfillmentParcelId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO fulfillment_parcels (id, shop_id, fulfillment_id, package_type_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, NULL, 1, 100, 100, 100, ?, 0, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&parcel_id).into(),
                (&ctx.shop_id).into(),
                (&fid).into(),
                net_grams.into(),
                net_grams.into(),
                vol_grams.into(),
                chargeable.into(),
                booked.awb_number.as_str().into(),
                now_ms.into(),
            ],
        ));

        let ev = DomainEvent::FulfillmentCreated {
            shop_id: ctx.shop_id.clone(),
            fulfillment_id: fid.clone(),
            order_id: input.order_id.clone(),
            is_return: input.is_return,
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::from_event(ev)?,
            now_ms,
        )
        .await?;

        FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &fid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment".into(),
                id: fid.to_string(),
            })
    }
}
