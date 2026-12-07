//! Fail-closed D1/SQLite row decoders for `order_changes`, `returns`, `claims`,
//! `exchanges`, `store_order_policies`, transfers & timeline (`storeos-order`).

use crate::models_ops::{
    CancelPolicyMode, CodRefundMode, OrderChangeActionDto, OrderChangeActionKind, OrderChangeDto,
    OrderChangeLockMode, OrderChangeStatus, OrderChangeType, OrderClaimDto, OrderClaimImageDto,
    OrderClaimItemDto, OrderClaimReason, OrderClaimStatus, OrderClaimType, OrderExchangeDto,
    OrderExchangeItemDto, OrderTimelineEventDto, OrderTransferRequestDto, OrderTransferStatus,
    ReturnDto, ReturnItemDto, ReturnReasonDto, ReturnRefundMethod, ReturnStatus,
    StoreOrderPolicyDto,
};
use crate::validators::parse_enum;
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn decode_store_order_policy_row(
    row: &Map<String, Value>,
) -> Result<StoreOrderPolicyDto, EngineError> {
    Ok(StoreOrderPolicyDto {
        shop_id: row_typed_id(row, "shop_id")?,
        order_change_lock_mode: parse_enum::<OrderChangeLockMode>(
            &row_str(row, "order_change_lock_mode")?,
            "INVALID_LOCK_MODE",
            "order_change_lock_mode",
        )?,
        cancel_mode: parse_enum::<CancelPolicyMode>(
            &row_str(row, "cancel_mode")?,
            "INVALID_CANCEL_MODE",
            "cancel_mode",
        )?,
        cancel_window_mins: row_i64(row, "cancel_window_mins")?,
        require_login_for_checkout: row_bool(row, "require_login_for_checkout")?,
        allow_guest_cancel: row_bool(row, "allow_guest_cancel")?,
        guest_lookup_expiry_days: row_i64(row, "guest_lookup_expiry_days")?,
        auto_expire_unconfirmed_mins: row_opt_i64(row, "auto_expire_unconfirmed_mins"),
        return_enabled: row_bool(row, "return_enabled")?,
        refund_enabled: row_bool(row, "refund_enabled")?,
        exchange_enabled: row_bool(row, "exchange_enabled")?,
        return_window_days: row_i64(row, "return_window_days")?,
        require_unboxing_video: row_bool(row, "require_unboxing_video")?,
        require_open_box_otp_above_minor: row_opt_i64(row, "require_open_box_otp_above_minor"),
        require_qc_before_refund: row_bool(row, "require_qc_before_refund")?,
        require_pack_photo: row_bool(row, "require_pack_photo")?,
        cod_refund_mode: parse_enum::<CodRefundMode>(
            &row_str(row, "cod_refund_mode")?,
            "INVALID_COD_REFUND_MODE",
            "cod_refund_mode",
        )?,
        remorse_restocking_fee_minor: row_i64(row, "remorse_restocking_fee_minor")?,
        exchange_bonus_bps: row_i64(row, "exchange_bonus_bps")?,
        max_returns_per_customer_30d: row_i64(row, "max_returns_per_customer_30d")?,
        rto_shield_enabled: row_bool(row, "rto_shield_enabled")?,
        rto_cod_otp_threshold: row_i64(row, "rto_cod_otp_threshold")?,
        rto_hide_cod_threshold: row_i64(row, "rto_hide_cod_threshold")?,
        rto_cod_surcharge_minor: row_i64(row, "rto_cod_surcharge_minor")?,
        allow_multiple_po: row_bool(row, "allow_multiple_po")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_order_change_row(row: &Map<String, Value>) -> Result<OrderChangeDto, EngineError> {
    Ok(OrderChangeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        return_id: row_opt_typed_id(row, "return_id")?,
        claim_id: row_opt_typed_id(row, "claim_id")?,
        exchange_id: row_opt_typed_id(row, "exchange_id")?,
        version: row_i64(row, "version")?,
        change_type: parse_enum::<OrderChangeType>(
            &row_str(row, "change_type")?,
            "INVALID_CHANGE_TYPE",
            "change_type",
        )?,
        description: row_opt_str(row, "description"),
        status: parse_enum::<OrderChangeStatus>(
            &row_str(row, "status")?,
            "INVALID_CHANGE_STATUS",
            "status",
        )?,
        internal_note: row_opt_str(row, "internal_note"),
        created_by: row_opt_str(row, "created_by"),
        requested_by: row_opt_str(row, "requested_by"),
        requested_at_ms: row_opt_i64(row, "requested_at_ms"),
        confirmed_by: row_opt_str(row, "confirmed_by"),
        confirmed_at_ms: row_opt_i64(row, "confirmed_at_ms"),
        declined_by: row_opt_str(row, "declined_by"),
        declined_reason: row_opt_str(row, "declined_reason"),
        declined_at_ms: row_opt_i64(row, "declined_at_ms"),
        canceled_by: row_opt_str(row, "canceled_by"),
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        carry_over_promotions: row_bool(row, "carry_over_promotions")?,
        no_notification: row_bool(row, "no_notification")?,
        metadata: row_json_map(row, "metadata_json")?,
        actions: Vec::new(),
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_order_change_action_row(
    row: &Map<String, Value>,
) -> Result<OrderChangeActionDto, EngineError> {
    Ok(OrderChangeActionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        order_change_id: row_typed_id(row, "order_change_id")?,
        return_id: row_opt_typed_id(row, "return_id")?,
        claim_id: row_opt_typed_id(row, "claim_id")?,
        exchange_id: row_opt_typed_id(row, "exchange_id")?,
        ordering: row_i64(row, "ordering")?,
        version: row_i64(row, "version")?,
        action: parse_enum::<OrderChangeActionKind>(
            &row_str(row, "action")?,
            "INVALID_ACTION_KIND",
            "action",
        )?,
        reference: row_opt_str(row, "reference"),
        reference_id: row_opt_str(row, "reference_id"),
        amount_minor: row_opt_i64(row, "amount_minor"),
        internal_note: row_opt_str(row, "internal_note"),
        details: row_json_map(row, "details_json")?,
        applied: row_bool(row, "applied")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_return_reason_row(row: &Map<String, Value>) -> Result<ReturnReasonDto, EngineError> {
    Ok(ReturnReasonDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        value: row_str(row, "value")?,
        label: row_str(row, "label")?,
        description: row_opt_str(row, "description"),
        parent_return_reason_id: row_opt_typed_id(row, "parent_return_reason_id")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_return_row(row: &Map<String, Value>) -> Result<ReturnDto, EngineError> {
    Ok(ReturnDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        order_version: row_i64(row, "order_version")?,
        display_id: row_str(row, "display_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        status: parse_enum::<ReturnStatus>(&row_str(row, "status")?, "INVALID_RETURN_STATUS", "status")?,
        location_id: row_opt_typed_id(row, "location_id")?,
        refund_method: parse_enum::<ReturnRefundMethod>(
            &row_str(row, "refund_method")?,
            "INVALID_REFUND_METHOD",
            "refund_method",
        )?,
        restocking_fee_minor: row_i64(row, "restocking_fee_minor")?,
        refund_amount_minor: row_i64(row, "refund_amount_minor")?,
        unboxing_video_b2_key: row_opt_str(row, "unboxing_video_b2_key"),
        serial_returner_flagged: row_bool(row, "serial_returner_flagged")?,
        qc_passed: row_opt_i64(row, "qc_passed").map(|n| n != 0),
        qc_notes: row_opt_str(row, "qc_notes"),
        qc_reviewed_by: row_opt_str(row, "qc_reviewed_by"),
        qc_reviewed_at_ms: row_opt_i64(row, "qc_reviewed_at_ms"),
        items: Vec::new(),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_return_item_row(row: &Map<String, Value>) -> Result<ReturnItemDto, EngineError> {
    Ok(ReturnItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        return_id: row_typed_id(row, "return_id")?,
        order_id: row_typed_id(row, "order_id")?,
        item_id: row_typed_id(row, "item_id")?,
        reason_id: row_opt_typed_id(row, "reason_id")?,
        quantity: row_i64(row, "quantity")?,
        received_quantity: row_i64(row, "received_quantity")?,
        good_quantity: row_i64(row, "good_quantity")?,
        damaged_or_fraud_quantity: row_i64(row, "damaged_or_fraud_quantity")?,
        is_remorse_return: row_bool(row, "is_remorse_return")?,
        counted_share_bps: row_i64(row, "counted_share_bps")?,
        note: row_opt_str(row, "note"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_claim_row(row: &Map<String, Value>) -> Result<OrderClaimDto, EngineError> {
    Ok(OrderClaimDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        order_version: row_i64(row, "order_version")?,
        display_id: row_str(row, "display_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        claim_type: parse_enum::<OrderClaimType>(
            &row_str(row, "claim_type")?,
            "INVALID_CLAIM_TYPE",
            "claim_type",
        )?,
        status: parse_enum::<OrderClaimStatus>(
            &row_str(row, "status")?,
            "INVALID_CLAIM_STATUS",
            "status",
        )?,
        refund_method: parse_enum::<ReturnRefundMethod>(
            &row_str(row, "refund_method")?,
            "INVALID_REFUND_METHOD",
            "refund_method",
        )?,
        refund_amount_minor: row_i64(row, "refund_amount_minor")?,
        unboxing_video_b2_key: row_opt_str(row, "unboxing_video_b2_key"),
        return_id: row_opt_typed_id(row, "return_id")?,
        items: Vec::new(),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_claim_item_row(row: &Map<String, Value>) -> Result<OrderClaimItemDto, EngineError> {
    Ok(OrderClaimItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        claim_id: row_typed_id(row, "claim_id")?,
        order_id: row_typed_id(row, "order_id")?,
        item_id: row_typed_id(row, "item_id")?,
        reason: parse_enum::<OrderClaimReason>(
            &row_str(row, "reason")?,
            "INVALID_CLAIM_REASON",
            "reason",
        )?,
        quantity: row_i64(row, "quantity")?,
        is_additional_item: row_bool(row, "is_additional_item")?,
        unit_price_minor: row_opt_i64(row, "unit_price_minor"),
        note: row_opt_str(row, "note"),
        images: Vec::new(),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_claim_image_row(row: &Map<String, Value>) -> Result<OrderClaimImageDto, EngineError> {
    Ok(OrderClaimImageDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        claim_item_id: row_typed_id(row, "claim_item_id")?,
        b2_object_key: row_str(row, "b2_object_key")?,
        url: row_opt_str(row, "url"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_exchange_row(row: &Map<String, Value>) -> Result<OrderExchangeDto, EngineError> {
    Ok(OrderExchangeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        order_version: row_i64(row, "order_version")?,
        display_id: row_str(row, "display_id")?,
        difference_due_minor: row_i64(row, "difference_due_minor")?,
        exchange_bonus_minor: row_i64(row, "exchange_bonus_minor")?,
        allow_backorder: row_bool(row, "allow_backorder")?,
        return_id: row_opt_typed_id(row, "return_id")?,
        additional_items: Vec::new(),
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_exchange_item_row(
    row: &Map<String, Value>,
) -> Result<OrderExchangeItemDto, EngineError> {
    Ok(OrderExchangeItemDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        exchange_id: row_typed_id(row, "exchange_id")?,
        order_id: row_typed_id(row, "order_id")?,
        item_id: row_typed_id(row, "item_id")?,
        quantity: row_i64(row, "quantity")?,
        unit_price_minor: row_opt_i64(row, "unit_price_minor"),
        note: row_opt_str(row, "note"),
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_transfer_request_row(
    row: &Map<String, Value>,
) -> Result<OrderTransferRequestDto, EngineError> {
    Ok(OrderTransferRequestDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        from_customer_id: row_opt_typed_id(row, "from_customer_id")?,
        to_customer_id: row_opt_typed_id(row, "to_customer_id")?,
        status: parse_enum::<OrderTransferStatus>(
            &row_str(row, "status")?,
            "INVALID_TRANSFER_STATUS",
            "status",
        )?,
        requested_by_kind: row_str(row, "requested_by_kind")?,
        requested_by_id: row_str(row, "requested_by_id")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        resolved_at_ms: row_opt_i64(row, "resolved_at_ms"),
        plain_transfer_token: None,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_timeline_event_row(
    row: &Map<String, Value>,
) -> Result<OrderTimelineEventDto, EngineError> {
    Ok(OrderTimelineEventDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_typed_id(row, "order_id")?,
        event_kind: row_str(row, "event_kind")?,
        actor_label: row_str(row, "actor_label")?,
        summary: row_str(row, "summary")?,
        details: row_json_map(row, "details_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
