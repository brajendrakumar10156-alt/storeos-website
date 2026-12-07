//! Fail-closed metadata secret/PCI/SSRF validators and pagination bounds for `storeos-sales-channel`.

use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, PageSize, TypedId};
use storeos_mod_common::{
    dedup_typed_ids as common_dedup_typed_ids,
    normalize_limit_offset as common_normalize_limit_offset, require_non_empty,
    validate_clean_metadata,
};

pub const MAX_CHANNEL_NAME_LEN: usize = 100;
pub const MAX_CHANNEL_DESC_LEN: usize = 512;
pub const MAX_FILTER_ID_LIST: usize = 40;

pub fn normalize_channel_name(raw: &str) -> Result<String, EngineError> {
    require_non_empty(
        raw,
        "INVALID_CHANNEL_NAME",
        "Sales channel name",
        MAX_CHANNEL_NAME_LEN,
    )
}

pub fn normalize_channel_description(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => require_non_empty(
            text,
            "INVALID_CHANNEL_DESCRIPTION",
            "Sales channel description",
            MAX_CHANNEL_DESC_LEN,
        )
        .map(Some),
        None => Ok(None),
    }
}

/// Rejects PCI/bank fields, embedded API credentials, private SSRF URLs, and invalid domains.
pub fn validate_channel_metadata(meta: &Map<String, Value>) -> Result<Value, EngineError> {
    validate_clean_metadata(meta, "METADATA_SECRET_FORBIDDEN")
}

pub fn sanitize_opt_pixel_id(
    raw: Option<&str>,
    code: &'static str,
) -> Result<Option<String>, EngineError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(EngineError::Validation {
            code,
            message: "Pixel measurement ID must contain only ASCII alphanumeric, '-', or '_' chars"
                .to_string(),
        });
    }
    Ok(Some(trimmed.to_string()))
}

pub fn normalize_limit_offset(
    take: Option<u32>,
    skip: u64,
) -> Result<(PageSize, i64, i64), EngineError> {
    common_normalize_limit_offset(take, skip, 20)
}

pub fn dedup_typed_ids<Tag>(ids: &[TypedId<Tag>]) -> Vec<TypedId<Tag>> {
    common_dedup_typed_ids(ids)
}
