//! Storefront recurring subscription, mandate & billing RBAC helpers.

/// Storefront buyer/guest subscription, plan catalog & self-serve mandate permissions.
pub fn is_storefront_subscription_allowed(
    is_authenticated: bool,
    resource: &str,
    operation: &str,
) -> bool {
    let res = resource.trim().to_ascii_lowercase();
    let op = operation.trim().to_ascii_lowercase();
    matches!(
        (is_authenticated, res.as_str(), op.as_str()),
        (_, "store_subscription_plan", "read")
            | (true, "store_subscription", "read" | "write" | "create" | "update")
            | (true, "store_subscription_mandate", "read" | "write" | "create" | "update")
    )
}
