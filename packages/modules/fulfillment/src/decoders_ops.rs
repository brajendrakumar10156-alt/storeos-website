//! Safe SQL decoders for Fulfillments, Items, Labels, Parcels, Manifests, NDR & COD Batches.

use crate::decoders::parse_json_str;
use crate::models::{
    CarrierMode, FulfillmentAddressDto, FulfillmentDto, FulfillmentItemDto, FulfillmentLabelDto,
    FulfillmentStatus, FulfillmentWorkflowMode, NdrBuyerAction, PackingSlipStatus,
    PickupManifestStatus,
};
use crate::models_logistics::{
    CarrierConfigSummaryDto, CodRemittanceBatchDto, FulfillmentParcelDto, NdrEventDto,
    PackageTypeDto, PackingSlipDto, PackingSlipLine, PickupManifestDto, TrackingEventDto,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::security::sanitize::mask_india_phone_display;
use storeos_kernel::types::{EngineError, FulfillmentId};
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise, row_str,
    row_typed_id,
};

fn parse_enum<T: FromStr>(raw: &str, code: &'static str) -> Result<T, EngineError> {
    raw.trim().parse::<T>().map_err(|_| EngineError::Validation {
        code,
        message: format!("Invalid stored enum value '{raw}'"),
    })
}

pub fn decode_package_type_row(r: &Map<String, Value>) -> Result<PackageTypeDto, EngineError> {
    Ok(PackageTypeDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        name: row_str(r, "name")?,
        code: row_str(r, "code")?,
        length_mm: row_i64(r, "length_mm")?,
        width_mm: row_i64(r, "width_mm")?,
        height_mm: row_i64(r, "height_mm")?,
        tare_weight_grams: row_i64(r, "tare_weight_grams")?,
        max_weight_grams: row_i64(r, "max_weight_grams")?,
        max_l_plus_girth_mm: row_opt_i64(r, "max_l_plus_girth_mm"),
        is_reusable: row_bool(r, "is_reusable")?,
        shipper_package_code: row_opt_str(r, "shipper_package_code"),
        is_default: row_bool(r, "is_default")?,
        version: row_i64(r, "version")?,
    })
}

pub fn decode_carrier_config_summary(
    r: &Map<String, Value>,
) -> Result<CarrierConfigSummaryDto, EngineError> {
    Ok(CarrierConfigSummaryDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        mode: parse_enum::<CarrierMode>(&row_str(r, "mode")?, "INVALID_CARRIER_MODE")?,
        provider_id: row_str(r, "provider_id")?,
        partner_sub_account_id: row_opt_str(r, "partner_sub_account_id"),
        has_credentials: row_bool(r, "has_credentials").unwrap_or(false),
        has_webhook_secret: row_bool(r, "has_webhook_secret").unwrap_or(false),
        endpoint_url: row_opt_str(r, "endpoint_url"),
        is_active: row_bool(r, "is_active")?,
        priority_rank: i32::try_from(row_i64(r, "priority_rank")?).map_err(|_| EngineError::MathOverflow)?,
        default_volumetric_divisor: row_i64(r, "default_volumetric_divisor")?,
        version: row_i64(r, "version")?,
    })
}

pub fn decode_pickup_manifest_row(r: &Map<String, Value>) -> Result<PickupManifestDto, EngineError> {
    Ok(PickupManifestDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        location_id: row_typed_id(r, "location_id")?,
        provider_id: row_str(r, "provider_id")?,
        manifest_number: row_str(r, "manifest_number")?,
        status: parse_enum::<PickupManifestStatus>(
            &row_str(r, "manifest_status")?,
            "INVALID_MANIFEST_STATUS",
        )?,
        dock_code: row_opt_str(r, "dock_code"),
        transporter_id: row_opt_str(r, "transporter_id"),
        driver_name: row_opt_str(r, "driver_name"),
        driver_phone: row_opt_str(r, "driver_phone"),
        vehicle_no: row_opt_str(r, "vehicle_no"),
        lr_no: row_opt_str(r, "lr_no"),
        max_weight_grams: row_opt_i64(r, "max_weight_grams"),
        total_weight_grams: row_i64(r, "total_weight_grams")?,
        parcel_count: row_i64(r, "parcel_count")?,
        dispatched_at_ms: row_opt_i64(r, "dispatched_at_ms"),
        completed_at_ms: row_opt_i64(r, "completed_at_ms"),
        version: row_i64(r, "version")?,
    })
}

pub fn decode_fulfillment_item_row(r: &Map<String, Value>) -> Result<FulfillmentItemDto, EngineError> {
    Ok(FulfillmentItemDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        line_item_id: row_opt_str(r, "line_item_id"),
        variant_id: row_opt_typed_id(r, "variant_id")?,
        inventory_item_id: row_opt_typed_id(r, "inventory_item_id")?,
        title: row_str(r, "title")?,
        sku: row_str(r, "sku")?,
        barcode: row_opt_str(r, "barcode"),
        hsn_code: row_opt_str(r, "hsn_code"),
        quantity: row_i64(r, "quantity")?,
        packed_quantity: row_i64(r, "packed_quantity")?,
        unit_weight_grams: row_i64(r, "unit_weight_grams")?,
        length_mm: row_i64(r, "length_mm")?,
        width_mm: row_i64(r, "width_mm")?,
        height_mm: row_i64(r, "height_mm")?,
        lot_code: row_opt_str(r, "lot_code"),
    })
}

pub fn decode_fulfillment_label_row(
    r: &Map<String, Value>,
) -> Result<FulfillmentLabelDto, EngineError> {
    Ok(FulfillmentLabelDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        tracking_number: row_str(r, "tracking_number")?,
        tracking_url: row_opt_str(r, "tracking_url"),
        label_url: row_opt_str(r, "label_url"),
        case_no: u32::try_from(row_i64(r, "case_no")?).map_err(|_| EngineError::MathOverflow)?,
        is_return_label: row_bool(r, "is_return_label")?,
    })
}

pub fn decode_fulfillment_parcel_row(
    r: &Map<String, Value>,
) -> Result<FulfillmentParcelDto, EngineError> {
    Ok(FulfillmentParcelDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        package_type_id: row_opt_typed_id(r, "package_type_id")?,
        case_no: u32::try_from(row_i64(r, "case_no")?).map_err(|_| EngineError::MathOverflow)?,
        length_mm: row_i64(r, "length_mm")?,
        width_mm: row_i64(r, "width_mm")?,
        height_mm: row_i64(r, "height_mm")?,
        net_weight_grams: row_i64(r, "net_weight_grams")?,
        tare_weight_grams: row_i64(r, "tare_weight_grams")?,
        gross_weight_grams: row_i64(r, "gross_weight_grams")?,
        volumetric_grams: row_i64(r, "volumetric_grams")?,
        chargeable_grams: row_i64(r, "chargeable_grams")?,
        tracking_number: row_opt_str(r, "tracking_number"),
    })
}

pub fn decode_packing_slip_row(r: &Map<String, Value>) -> Result<PackingSlipDto, EngineError> {
    let items: Vec<PackingSlipLine> =
        serde_json::from_str(&row_str(r, "items_json")?).unwrap_or_default();
    Ok(PackingSlipDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        slip_number: row_str(r, "slip_number")?,
        from_case_no: u32::try_from(row_i64(r, "from_case_no")?).map_err(|_| EngineError::MathOverflow)?,
        to_case_no: u32::try_from(row_i64(r, "to_case_no")?).map_err(|_| EngineError::MathOverflow)?,
        status: parse_enum::<PackingSlipStatus>(&row_str(r, "slip_status")?, "INVALID_SLIP_STATUS")?,
        net_weight_grams: row_i64(r, "net_weight_grams")?,
        gross_weight_grams: row_i64(r, "gross_weight_grams")?,
        packed_by: row_str(r, "packed_by")?,
        items,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub fn decode_tracking_event_row(r: &Map<String, Value>) -> Result<TrackingEventDto, EngineError> {
    let qc_passed = row_opt_i64(r, "qc_passed").map(|v| v != 0);
    Ok(TrackingEventDto {
        id: row_typed_id(r, "id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        awb_number: row_str(r, "awb_number")?,
        status_code: row_str(r, "status_code")?,
        status_label: row_str(r, "status_label")?,
        location_city: row_str(r, "location_city")?,
        hub_name: row_str(r, "hub_name")?,
        remarks: row_str(r, "remarks")?,
        is_return: row_bool(r, "is_return")?,
        delivery_otp_verified: row_bool(r, "delivery_otp_verified")?,
        qc_passed,
        qc_image_url: row_opt_str(r, "qc_image_url"),
        qc_failure_reason: row_opt_str(r, "qc_failure_reason"),
        event_time_ms: row_i64(r, "event_time_ms")?,
    })
}

pub fn decode_ndr_event_row(r: &Map<String, Value>) -> Result<NdrEventDto, EngineError> {
    let buyer_action = row_opt_str(r, "buyer_action")
        .map(|s| parse_enum::<NdrBuyerAction>(&s, "INVALID_NDR_ACTION"))
        .transpose()?;
    Ok(NdrEventDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        fulfillment_id: row_typed_id(r, "fulfillment_id")?,
        awb_number: row_str(r, "awb_number")?,
        attempt_no: row_i64(r, "attempt_no")?,
        reason_code: row_str(r, "reason_code")?,
        reason_text: row_str(r, "reason_text")?,
        ndr_status: row_str(r, "ndr_status")?,
        buyer_action,
        updated_phone: row_opt_str(r, "updated_phone").map(|p| {
            if p.starts_with("+91-XXXXXX") && p.len() == 14 {
                p
            } else {
                mask_india_phone_display(&p)
            }
        }),
        reschedule_date: row_opt_str(r, "reschedule_date"),
        action_taken_at_ms: row_opt_i64(r, "action_taken_at_ms"),
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

pub fn decode_cod_remittance_batch_row(
    r: &Map<String, Value>,
) -> Result<CodRemittanceBatchDto, EngineError> {
    let raw_ids: Vec<String> =
        serde_json::from_str(&row_str(r, "fulfillment_ids_json")?).unwrap_or_default();
    let mut fulfillment_ids = Vec::with_capacity(raw_ids.len());
    for s in raw_ids {
        fulfillment_ids.push(FulfillmentId::parse(&s)?);
    }
    Ok(CodRemittanceBatchDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        provider_id: row_str(r, "provider_id")?,
        crf_id: row_str(r, "crf_id")?,
        bank_utr: row_str(r, "bank_utr")?,
        remitted_at_ms: row_i64(r, "remitted_at_ms")?,
        gross_cod_minor: row_paise(r, "gross_cod_minor")?,
        freight_deducted_minor: row_paise(r, "freight_deducted_minor")?,
        cod_fee_deducted_minor: row_paise(r, "cod_fee_deducted_minor")?,
        rto_charge_deducted_minor: row_paise(r, "rto_charge_deducted_minor")?,
        net_remitted_minor: row_paise(r, "net_remitted_minor")?,
        fulfillment_ids,
    })
}

pub fn decode_fulfillment_row(
    r: &Map<String, Value>,
    items: Vec<FulfillmentItemDto>,
    labels: Vec<FulfillmentLabelDto>,
) -> Result<FulfillmentDto, EngineError> {
    let delivery_address: FulfillmentAddressDto =
        serde_json::from_str(&row_str(r, "delivery_address_json")?).unwrap_or_default();
    Ok(FulfillmentDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        seller_id: row_opt_typed_id(r, "seller_id")?,
        order_id: row_opt_typed_id(r, "order_id")?,
        order_group_id: row_opt_str(r, "order_group_id"),
        location_id: row_typed_id(r, "location_id")?,
        shipping_option_id: row_opt_typed_id(r, "shipping_option_id")?,
        provider_id: row_str(r, "provider_id")?,
        pickup_manifest_id: row_opt_typed_id(r, "pickup_manifest_id")?,
        workflow_mode: parse_enum::<FulfillmentWorkflowMode>(
            &row_str(r, "workflow_mode")?,
            "INVALID_WORKFLOW_MODE",
        )?,
        status: parse_enum::<FulfillmentStatus>(
            &row_str(r, "fulfillment_status")?,
            "INVALID_FULFILLMENT_STATUS",
        )?,
        tracking_status: row_str(r, "tracking_status")?,
        is_return: row_bool(r, "is_return")?,
        requires_shipping: row_bool(r, "requires_shipping")?,
        awb_number: row_opt_str(r, "awb_number"),
        carrier_name: row_opt_str(r, "carrier_name"),
        carrier_mode: parse_enum::<CarrierMode>(&row_str(r, "carrier_mode")?, "INVALID_CARRIER_MODE")?,
        zone_label: row_opt_str(r, "zone_label"),
        destination_pincode: row_opt_str(r, "destination_pincode"),
        weight_grams: row_i64(r, "weight_grams")?,
        volumetric_grams: row_i64(r, "volumetric_grams")?,
        chargeable_grams: row_i64(r, "chargeable_grams")?,
        freight_cost_minor: row_paise(r, "freight_cost_minor")?,
        platform_fee_minor: row_paise(r, "platform_fee_minor")?,
        collectable_cod_minor: row_paise(r, "collectable_cod_minor")?,
        cod_advance_paid_minor: row_paise(r, "cod_advance_paid_minor")?,
        value_of_goods_minor: row_paise(r, "value_of_goods_minor")?,
        requires_eway_bill: row_bool(r, "requires_eway_bill")?,
        eway_bill_id: row_opt_str(r, "eway_bill_id"),
        ewb_number: row_opt_str(r, "ewb_number"),
        eway_status: row_opt_str(r, "eway_status"),
        crf_id: row_opt_str(r, "crf_id"),
        bank_utr: row_opt_str(r, "bank_utr"),
        cod_remitted_at_ms: row_opt_i64(r, "cod_remitted_at_ms"),
        delivery_otp_required: row_bool(r, "delivery_otp_required")?,
        delivery_otp_verified: row_bool(r, "delivery_otp_verified")?,
        pod_signature_ref: row_opt_str(r, "pod_signature_ref"),
        pod_photo_url: row_opt_str(r, "pod_photo_url"),
        packed_at_ms: row_opt_i64(r, "packed_at_ms"),
        shipped_at_ms: row_opt_i64(r, "shipped_at_ms"),
        delivered_at_ms: row_opt_i64(r, "delivered_at_ms"),
        canceled_at_ms: row_opt_i64(r, "canceled_at_ms"),
        rto_initiated_at_ms: row_opt_i64(r, "rto_initiated_at_ms"),
        rto_delivered_at_ms: row_opt_i64(r, "rto_delivered_at_ms"),
        delivery_address,
        items,
        labels,
        data: parse_json_str(&row_str(r, "data_json")?),
        metadata: parse_json_str(&row_str(r, "metadata_json")?),
        version: row_i64(r, "version")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
        updated_at_ms: row_i64(r, "updated_at_ms")?,
    })
}
