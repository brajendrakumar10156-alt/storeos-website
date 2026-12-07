//! Validators for `storeos-user`: email, avatar URL, PCI metadata, IST shift hours, and RBAC subset rules.

use serde_json::{Map, Value};
use storeos_kernel::rbac::{enforce_subset_privilege, validate_policy_permission_key};
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{reject_pci_or_bank_json, EngineError, PageSize, RequestContext, MAX_OFFSET};
use storeos_mod_common::{guard_owner_or_admin, require_non_empty, sanitize_route_path, validate_email_basic};
use storeos_rbac::StaffRolePreset;

pub const DEFAULT_INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const MIN_INVITE_TTL_MS: i64 = 60 * 60 * 1000;
pub const MAX_INVITE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub fn normalize_email(raw: &str) -> Result<String, EngineError> {
    validate_email_basic(raw, "INVALID_USER_EMAIL")
}

pub fn sanitize_opt_name(raw: Option<&str>, label: &str) -> Result<Option<String>, EngineError> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| require_non_empty(s, "INVALID_USER_NAME", label, 80))
        .transpose()
}

pub fn validate_avatar_url(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.starts_with('/') {
        return sanitize_route_path(trimmed, "INVALID_AVATAR_URL").map(Some);
    }
    validate_public_https_url(trimmed).map(Some)
}

pub fn encode_safe_metadata(meta: &Map<String, Value>) -> Result<String, EngineError> {
    let val = Value::Object(meta.clone());
    reject_pci_or_bank_json(&val)?;
    serde_json::to_string(&val).map_err(|e| EngineError::Permanent(e.to_string()))
}

pub fn validate_invite_ttl(ttl_ms: Option<i64>) -> Result<i64, EngineError> {
    let ttl = ttl_ms.unwrap_or(DEFAULT_INVITE_TTL_MS);
    if !(MIN_INVITE_TTL_MS..=MAX_INVITE_TTL_MS).contains(&ttl) {
        return Err(EngineError::Validation {
            code: "INVALID_INVITE_TTL",
            message: "Invite TTL must stay between 1 hour and 30 days".to_string(),
        });
    }
    Ok(ttl)
}

/// Validates paired IST hours (`0..=23`), supporting wrap-around night shifts (e.g. 22 to 6).
pub fn validate_ist_shift_hours(start: Option<u8>, end: Option<u8>) -> Result<(), EngineError> {
    match (start, end) {
        (None, None) => Ok(()),
        (Some(s), Some(e)) if s <= 23 && e <= 23 => Ok(()),
        (Some(_), None) | (None, Some(_)) => Err(EngineError::Validation {
            code: "INCOMPLETE_IST_SHIFT",
            message: "Both allowed_shift_start_ist and allowed_shift_end_ist must be set together"
                .to_string(),
        }),
        _ => Err(EngineError::Validation {
            code: "INVALID_IST_SHIFT_HOUR",
            message: "IST shift hours must be within 0..=23".to_string(),
        }),
    }
}

pub fn is_hour_within_ist_shift(ist_hour: u8, start: u8, end: u8) -> bool {
    if start <= end {
        (start..=end).contains(&ist_hour)
    } else {
        ist_hour >= start || ist_hour <= end
    }
}

/// Resolves preset + custom permission keys while enforcing Owner-only Manager/Owner escalation
/// and subset privilege containment (`enforce_subset_privilege`).
pub fn resolve_role_permissions(
    ctx: &RequestContext,
    preset: StaffRolePreset,
    custom_permissions: &[String],
    allow_owner_preset: bool,
) -> Result<Vec<String>, EngineError> {
    if preset == StaffRolePreset::Owner && !allow_owner_preset {
        return Err(EngineError::Forbidden {
            resource: "user_membership".to_string(),
            operation: "direct_owner_grant_blocked".to_string(),
        });
    }
    if matches!(preset, StaffRolePreset::Owner | StaffRolePreset::Manager) {
        guard_owner_or_admin(ctx, &ctx.shop_id, "user_membership", "assign_elevated_role")?;
    }

    let resolved = if !custom_permissions.is_empty() {
        let mut norm = Vec::with_capacity(custom_permissions.len());
        for raw in custom_permissions {
            let Some((res, op)) = raw.split_once(':') else {
                return Err(EngineError::Validation {
                    code: "INVALID_PERMISSION_KEY",
                    message: format!("Permission '{raw}' must be formatted as resource:operation"),
                });
            };
            norm.push(validate_policy_permission_key(res, op)?);
        }
        norm
    } else if preset == StaffRolePreset::Owner {
        return Ok(preset.default_permissions());
    } else {
        preset.default_permissions()
    };

    enforce_subset_privilege(ctx, &resolved)?;
    Ok(resolved)
}

pub fn normalize_pagination(take: Option<u32>, skip: u64) -> Result<(i64, i64), EngineError> {
    if skip > MAX_OFFSET {
        return Err(EngineError::Validation {
            code: "OFFSET_TOO_LARGE",
            message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
        });
    }
    let page = match take {
        Some(v) => PageSize::try_new(v)?,
        None => PageSize::DEFAULT,
    };
    let off = i64::try_from(skip).map_err(|_| EngineError::MathOverflow)?;
    Ok((i64::from(page.get()), off))
}
