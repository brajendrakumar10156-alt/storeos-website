//! Scoped `PlatformAdmin` RBAC, resource catalog & webhook permissions
//! for `storeos-platform-billing` (`platform_*` isolation without breaking Founder mode).

use crate::rbac::PermissionSet;
use crate::types::{Actor, EngineError, RequestContext};

/// SaaS platform billing resources enforced for scoped `PlatformAdmin` operators.
pub const PLATFORM_BILLING_POLICY_RESOURCES: &[&str] = &[
    "platform_controls",
    "platform_plan",
    "platform_coupon",
    "platform_subscription",
    "platform_mandate",
    "platform_cycle",
    "platform_invoice",
    "platform_credit_note",
    "platform_quota",
    "platform_wallet",
    "platform_fee_rule",
    "platform_partner",
    "platform_payout",
    "store",
];

/// Enforces `Actor::PlatformAdmin` and optional `platform_permissions` scope (blocking `*:*`).
pub fn enforce_scoped_platform_admin(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    let Actor::PlatformAdmin { .. } = &ctx.actor else {
        return Err(EngineError::Forbidden {
            resource: format!("platform:{resource}"),
            operation: operation.to_string(),
        });
    };

    let Some(ref scopes) = ctx.platform_permissions else {
        return Ok(());
    };
    if scopes.is_empty() {
        return Err(EngineError::Forbidden {
            resource: format!("platform:{resource}"),
            operation: operation.to_string(),
        });
    }
    for raw in scopes {
        let trimmed = raw.trim();
        if trimmed == "*:*" {
            return Err(EngineError::Forbidden {
                resource: format!("platform:{resource}"),
                operation: "wildcard_platform_scope_blocked".to_string(),
            });
        }
    }
    let set = PermissionSet::from_strings(scopes.iter().map(String::as_str));
    if set.is_granted(resource, operation) {
        Ok(())
    } else {
        Err(EngineError::Forbidden {
            resource: format!("platform:{resource}"),
            operation: operation.to_string(),
        })
    }
}

/// Checks whether an `Actor::WebhookVerifier` may process incoming platform billing webhooks.
pub fn is_webhook_platform_billing_allowed(resource: &str, operation: &str) -> bool {
    let res = resource.trim().to_ascii_lowercase();
    let op = operation.trim().to_ascii_lowercase();
    matches!(
        (res.as_str(), op.as_str()),
        ("platform_subscription" | "platform_mandate" | "platform_payout", "write" | "update")
    )
}
