//! Live GPS tracking, rider, and buyer telephony-relay RBAC policy helpers.

use crate::rbac::PermissionSet;

/// Least-privilege default permission set for an active `Actor::Rider` session.
pub const RIDER_DEFAULT_PERMISSIONS: &[&str] = &[
    "delivery_task:read",
    "delivery_task:update",
    "gps_ping:create",
    "rider_shift:read",
    "rider_shift:create",
    "rider_shift:update",
    "telephony_relay:create",
    "telephony_relay:read",
    "rider:read",
];

/// Returns the default self-scoped permission slice for `Actor::Rider`.
pub const fn rider_default_permissions() -> &'static [&'static str] {
    RIDER_DEFAULT_PERMISSIONS
}

/// Self-scoped least-privilege permissions for `Actor::Rider`.
///
/// Fail-closed on empty `permissions`: riders with `permissions: []` are denied all access,
/// and riders can never execute merchant admin, finance, order-cancel, or cross-rider writes,
/// even if an explicit permission string such as `*:*` or `order:cancel` is injected.
pub fn is_rider_operation_allowed(
    permissions: &[String],
    resource: &str,
    operation: &str,
) -> bool {
    let res = resource.trim().to_ascii_lowercase();
    let op = operation.trim().to_ascii_lowercase();
    let allowed_capability = matches!(
        (res.as_str(), op.as_str()),
        ("delivery_task", "read" | "update")
            | ("gps_ping", "create")
            | ("rider_shift", "read" | "create" | "update")
            | ("telephony_relay", "create" | "read")
            | ("rider", "read")
    );
    if !allowed_capability || permissions.is_empty() {
        return false;
    }
    PermissionSet::from_strings(permissions.iter().map(String::as_str))
        .is_granted(&res, &op)
}

/// Storefront tracking & masked telephony-relay capability checks.
pub fn is_storefront_tracking_allowed(
    is_authenticated: bool,
    resource: &str,
    operation: &str,
) -> bool {
    matches!(
        (is_authenticated, resource, operation),
        (_, "store_tracking", "read") | (true, "store_telephony_relay", "create" | "read")
    )
}
