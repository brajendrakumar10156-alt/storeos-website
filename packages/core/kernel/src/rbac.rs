//! Wildcard RBAC (`resource:operation`), permission dependency validation,
//! multi-store `MerchantMember` guards, and recursive `FieldFilterPolicy` response redaction.

use crate::security::sanitize::normalize_host_with_port;
use crate::types::{Actor, EngineError, RequestContext, ShopId};
use std::collections::HashSet;

pub use crate::rbac_catalog::{validate_permission_catalog, PermissionDefinition};
pub use crate::rbac_filter::{strip_restricted_fields, FieldFilterPolicy, SECRET_CREDENTIAL_FIELDS};
pub use crate::rbac_tracking::{rider_default_permissions, RIDER_DEFAULT_PERMISSIONS};

/// Core + StoreOS extension resources synced across Admin, Vendor, and API keys.
pub const CORE_POLICY_RESOURCES: &[&str] = &[
    "customer",
    "customer_address",
    "customer_group",
    "customer_consent",
    "customer_note",
    "store_credit",
    "company",
    "store_company",
    "store_domain",
    "store_policy",
    "store_brand",
    "store_redirect",
    "store_sequence",
    "inventory_item",
    "inventory_level",
    "reservation_item",
    "stock_location",
    "cart",
    "cart_line_item",
    "cart_shipping_method",
    "cart_recovery",
    "reorder_link",
    "order_group",
    "order",
    "order_item",
    "order_change",
    "order_claim",
    "order_exchange",
    "return",
    "store_order_policy",
    "rto_hash",
    "payment",
    "payment_collection",
    "payment_session",
    "refund",
    "price_list",
    "product",
    "product_variant",
    "product_category",
    "product_collection",
    "price_set",
    "price",
    "price_rule",
    "price_preference",
    "currency_pricing_rule",
    "campaign",
    "promotion",
    "promotion_rule",
    "promotion_code",
    "promotion_redemption",
    "gift_card",
    "gift_card_batch",
    "gift_card_design",
    "loyalty_program",
    "loyalty_account",
    "loyalty_rule",
    "loyalty_reward",
    "payment_offer_quote",
    "strategy_rule",
    "region",
    "sales_channel",
    "marketing",
    "analytics",
    "finance",
    "customers_pii",
    "shipping_option",
    "shipping_profile",
    "shipping_option_type",
    "shipping_option_rule",
    "shipping_price_slab",
    "fulfillment_set",
    "service_zone",
    "geo_zone",
    "package_type",
    "packing_slip",
    "pickup_manifest",
    "carrier_config",
    "ndr_event",
    "cod_remittance",
    "fulfillment",
    "shipment",
    "rto_rule",
    "tax_region",
    "tax_rate",
    "tax_rate_rule",
    "tax_provider",
    "tax_config",
    "tax_exemption",
    "tax_identifier",
    "gst_invoice",
    "gst_credit_note",
    "eway_bill",
    "gst_report",
    "mailbox_thread",
    "mail_domain",
    "smart_view",
    "seller",
    "subscription", "subscription_plan", "subscription_mandate", "subscription_cycle", "subscription_invoice",
    "store",
    "user",
    "role",
    "rbac_role",
    "rbac_policy",
    "rbac_role_assignment",
    "api_key",
    "currency",
    "file",
    "notification",
    "notification_policy",
    "notification_rule",
    "notification_bridge",
    "setting",
    "translation",
    "audit_log",
    "workflow_execution",
    "backup",
    "mcp_server",
    "rider", "rider_shift", "delivery_task", "geofence_zone", "tracking_link",
    "gps_ping", "scan_anomaly", "telephony_relay", "store_tracking", "store_telephony_relay",
];

const PACKER_DEFAULT_PERMISSIONS: &[&str] = &[
    "order:read",
    "order:pack",
    "fulfillment:read",
    "fulfillment:create",
    "fulfillment:update",
    "shipment:read",
    "shipment:create",
    "package_type:read",
    "packing_slip:create",
    "packing_slip:read",
    "pickup_manifest:create",
    "pickup_manifest:read",
    "inventory_level:read",
];

/// Wildcard-capable `resource:operation` permission evaluator.
#[derive(Clone, Debug, Default)]
pub struct PermissionSet {
    keys: HashSet<String>,
}

impl PermissionSet {
    pub fn from_strings<'a>(items: impl IntoIterator<Item = &'a str>) -> Self {
        let keys = items
            .into_iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        Self { keys }
    }

    pub fn is_granted(&self, resource: &str, operation: &str) -> bool {
        let r = resource.trim().to_ascii_lowercase();
        let op = operation.trim().to_ascii_lowercase();
        self.keys.contains(&format!("{r}:{op}"))
            || self.keys.contains(&format!("{r}:*"))
            || self.keys.contains(&format!("*:{op}"))
            || self.keys.contains("*:*")
    }
}

pub fn enforce_tenant_access(ctx: &RequestContext, target_shop_id: &ShopId) -> Result<(), EngineError> {
    if &ctx.shop_id != target_shop_id {
        return Err(EngineError::Forbidden {
            resource: "tenant".to_string(),
            operation: "cross_tenant_access".to_string(),
        });
    }
    Ok(())
}

/// Enforces CORS allowed-origin strictly for browser `PublishableStorefront` keys.
pub fn enforce_publishable_origin(
    actor: &Actor,
    allowed_origins: &[String],
    raw_origin: Option<&str>,
) -> Result<(), EngineError> {
    let Actor::PublishableStorefront { .. } = actor else {
        return Ok(());
    };
    if allowed_origins.is_empty() {
        return Err(EngineError::Forbidden {
            resource: "api_key".to_string(),
            operation: "empty_allowed_origins".to_string(),
        });
    }
    let origin = raw_origin.ok_or_else(|| EngineError::Forbidden {
        resource: "api_key".to_string(),
        operation: "missing_origin".to_string(),
    })?;
    let (req_scheme, req_host, req_port) = parse_canonical_origin(origin, false).ok_or_else(|| {
        EngineError::Forbidden {
            resource: "api_key".to_string(),
            operation: "invalid_origin".to_string(),
        }
    })?;

    let matched = allowed_origins.iter().any(|allowed| {
        parse_canonical_origin(allowed, true).is_some_and(|(s, h, p)| {
            req_scheme == s && req_port == p && req_host.eq_ignore_ascii_case(&h)
        })
    });
    if matched {
        Ok(())
    } else {
        Err(EngineError::Forbidden {
            resource: "api_key".to_string(),
            operation: "origin_mismatch".to_string(),
        })
    }
}

pub(crate) fn parse_canonical_origin(
    raw: &str,
    default_https_when_schemeless: bool,
) -> Option<(&'static str, String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['*', '?', '#', '@', '\\'])
        || (trimmed.contains('/') && !trimmed.contains("://"))
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (scheme, rest, default_port) = if let Some(after) = lower.strip_prefix("https://") {
        ("https", after, 443_u16)
    } else if let Some(after) = lower.strip_prefix("http://") {
        ("http", after, 80_u16)
    } else if default_https_when_schemeless && !trimmed.contains("://") {
        ("https", lower.as_str(), 443_u16)
    } else {
        return None;
    };
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let parsed_host = normalize_host_with_port(rest).ok()?;
    let port = parsed_host.port.unwrap_or(default_port);
    Some((scheme, parsed_host.hostname, port))
}

/// Enforces platform-only `/platform/*` administration isolation with optional `platform_permissions` scope.
pub fn enforce_platform_admin(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    crate::rbac_platform::enforce_scoped_platform_admin(ctx, resource, operation)
}

/// Fail-closed `resource:operation` gate rejecting unauthenticated or unauthorized writes.
pub fn enforce_permission(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    let allowed = match &ctx.actor {
        Actor::PlatformAdmin { .. } => operation.eq_ignore_ascii_case("read"),
        Actor::MerchantMember {
            is_owner,
            permissions,
            ..
        } => {
            *is_owner
                || PermissionSet::from_strings(permissions.iter().map(String::as_str))
                    .is_granted(resource, operation)
        }
        Actor::SecretApiKey { permissions, .. } => {
            PermissionSet::from_strings(permissions.iter().map(String::as_str))
                .is_granted(resource, operation)
        }
        Actor::WebhookVerifier { .. } => {
            crate::rbac_platform::is_webhook_platform_billing_allowed(resource, operation)
                || matches!(
                    (resource, operation),
                    ("payment" | "shipment" | "webhook" | "notification_dlr" | "subscription" | "subscription_mandate", "write" | "update")
                )
        }
        Actor::SystemJob { .. } => true,
        Actor::Rider { permissions, .. } => {
            crate::rbac_tracking::is_rider_operation_allowed(permissions, resource, operation)
        }
        Actor::PublishableStorefront {
            customer_id: Some(_),
            ..
        } => {
            crate::rbac_tracking::is_storefront_tracking_allowed(true, resource, operation)
                || crate::rbac_subscription::is_storefront_subscription_allowed(true, resource, operation)
                || matches!(
                    (resource, operation),
                    (
                        "store_product" | "store_collection" | "store_storefront" | "store_promotion" | "store_shipping",
                        "read"
                    )
                        | ("store_cart" | "store_customer_profile", "read" | "write")
                        | ("store_order", "read" | "create" | "cancel")
                        | ("store_return" | "store_order_claim" | "store_order_exchange", "read" | "create")
                        | ("store_shipment", "read")
                        | ("store_ndr", "write")
                        | ("store_in_app_notification", "read" | "update")
                        | ("store_notification_preference" | "store_push_subscription", "read" | "write")
                        | ("store_gift_card", "read" | "write" | "claim")
                        | ("store_loyalty", "read" | "write")
                )
        }
        // Guest (`customer_id: None`) CANNOT place/cancel orders, file RMAs, or write profiles!
        // `store_order:read` is strictly token + credential gated at the service layer (Read-Only tracking).
        Actor::PublishableStorefront {
            customer_id: None, ..
        } => {
            crate::rbac_tracking::is_storefront_tracking_allowed(false, resource, operation)
                || crate::rbac_subscription::is_storefront_subscription_allowed(false, resource, operation)
                || matches!(
                    (resource, operation),
                    (
                        "store_product" | "store_collection" | "store_storefront" | "store_promotion" | "store_shipping",
                        "read"
                    )
                        | ("store_order", "read")
                        | ("store_cart" | "store_gift_card", "read" | "write")
                )
        }
    };

    if allowed {
        Ok(())
    } else {
        Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        })
    }
}

/// Validates staff role permission keys, blocking `*:*` and `platform*` escalation.
pub fn validate_policy_permission_key(resource: &str, operation: &str) -> Result<String, EngineError> {
    let r = resource.trim().to_ascii_lowercase();
    let op = operation.trim().to_ascii_lowercase();
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 48
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'*'))
    };
    if !valid_part(&r) || !valid_part(&op) || r == "*" || r.starts_with("platform") {
        return Err(EngineError::Forbidden {
            resource: "rbac_policy".to_string(),
            operation: "anti_escalation_blocked".to_string(),
        });
    }
    Ok(format!("{r}:{op}"))
}

/// Ensures non-owner actors can never grant or delegate permissions above their own scope,
/// and blocks `platform*` or `*:*` escalation across every RBAC/User assignment path.
pub fn enforce_subset_privilege(
    ctx: &RequestContext,
    candidate_keys: &[String],
) -> Result<(), EngineError> {
    if matches!(
        ctx.actor,
        Actor::MerchantMember {
            is_owner: true,
            ..
        } | Actor::PlatformAdmin { .. }
            | Actor::SystemJob { .. }
    ) {
        for raw in candidate_keys {
            let Some((res, op)) = raw.split_once(':') else {
                return Err(EngineError::Validation {
                    code: "INVALID_PERMISSION_KEY",
                    message: format!("Permission '{raw}' must be formatted as resource:operation"),
                });
            };
            let res_clean = res.trim().to_ascii_lowercase();
            if res_clean.starts_with("platform") {
                return Err(EngineError::Forbidden {
                    resource: "rbac_role".to_string(),
                    operation: "platform_escalation_blocked".to_string(),
                });
            }
            if !matches!(ctx.actor, Actor::PlatformAdmin { .. }) && res_clean == "*" && op.trim() == "*" {
                return Err(EngineError::Forbidden {
                    resource: "rbac_role".to_string(),
                    operation: "wildcard_escalation_blocked".to_string(),
                });
            }
        }
        return Ok(());
    }

    let caller_perms = match &ctx.actor {
        Actor::MerchantMember { permissions, .. } | Actor::SecretApiKey { permissions, .. } => {
            PermissionSet::from_strings(permissions.iter().map(String::as_str))
        }
        _ => {
            return Err(EngineError::Forbidden {
                resource: "rbac_role".to_string(),
                operation: "delegate_denied".to_string(),
            });
        }
    };

    for raw in candidate_keys {
        let Some((res, op)) = raw.split_once(':') else {
            return Err(EngineError::Validation {
                code: "INVALID_PERMISSION_KEY",
                message: format!("Permission '{raw}' must be formatted as resource:operation"),
            });
        };
        let norm = validate_policy_permission_key(res, op)?;
        let (r, o) = norm.split_once(':').unwrap_or((res, op));
        if !caller_perms.is_granted(r, o) {
            return Err(EngineError::Forbidden {
                resource: "rbac_role".to_string(),
                operation: format!("privilege_escalation:{norm}"),
            });
        }
    }
    Ok(())
}

pub fn packer_default_permissions() -> &'static [&'static str] {
    PACKER_DEFAULT_PERMISSIONS
}

