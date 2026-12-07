//! Fail-closed row decoders for promotion codes, recovery tokens, reorder links, and locks (`storeos-cart`).

use crate::models::CartPromoCodeDto;
use crate::models_ops::{
    CartLockRecord, CartRecoveryTokenDto, RecoveryChannel, ReorderCartLinkDto, ReorderSnapshotItem,
};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{row_bool, row_i64, row_opt_i64, row_opt_typed_id, row_str, row_typed_id};

pub fn decode_promo_code_row(row: &Map<String, Value>) -> Result<CartPromoCodeDto, EngineError> {
    Ok(CartPromoCodeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        code: row_str(row, "code")?,
        seller_id: row_opt_typed_id(row, "seller_id")?,
        is_automatic: row_bool(row, "is_automatic")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_recovery_token_row(
    row: &Map<String, Value>,
) -> Result<CartRecoveryTokenDto, EngineError> {
    let stage_raw = row_i64(row, "stage")?;
    let stage = u8::try_from(stage_raw).map_err(|_| {
        EngineError::Permanent(format!("Invalid recovery stage value: {stage_raw}"))
    })?;
    let channel_raw = row_str(row, "channel")?;
    let channel = channel_raw
        .parse::<RecoveryChannel>()
        .map_err(|_| EngineError::Validation {
            code: "INVALID_RECOVERY_CHANNEL",
            message: format!("Unknown recovery channel '{channel_raw}'"),
        })?;
    Ok(CartRecoveryTokenDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        token_sha256: row_str(row, "token_sha256")?,
        stage,
        channel,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        consumed_at_ms: row_opt_i64(row, "consumed_at_ms"),
        consumed_by_cart_id: row_opt_typed_id(row, "consumed_by_cart_id")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_reorder_link_row(
    row: &Map<String, Value>,
    plain_path: Option<&str>,
) -> Result<ReorderCartLinkDto, EngineError> {
    let raw_items = row_str(row, "items_snapshot_json")?;
    let items: Vec<ReorderSnapshotItem> = serde_json::from_str(&raw_items).map_err(|e| {
        EngineError::Permanent(format!("Corrupt reorder items_snapshot_json: {e}"))
    })?;
    Ok(ReorderCartLinkDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        source_order_id: row_typed_id(row, "source_order_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        relative_path: plain_path.map_or_else(String::new, ToString::to_string),
        items,
        max_uses: row_i64(row, "max_uses")?,
        used_count: row_i64(row, "used_count")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_cart_lock_row(row: &Map<String, Value>) -> Result<CartLockRecord, EngineError> {
    Ok(CartLockRecord {
        shop_id: row_typed_id(row, "shop_id")?,
        cart_id: row_typed_id(row, "cart_id")?,
        owner_token: row_str(row, "owner_token")?,
        acquired_at_ms: row_i64(row, "acquired_at_ms")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
    })
}
