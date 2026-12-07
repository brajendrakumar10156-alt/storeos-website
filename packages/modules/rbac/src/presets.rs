//! 6 India D2C staff role presets aligned 100% to singular `CORE_POLICY_RESOURCES`
//! + core policy resource-operation matrix expansion.

use serde::{Deserialize, Serialize};
use storeos_kernel::rbac::CORE_POLICY_RESOURCES;
use storeos_kernel::types::EngineError;

const CORE_OPERATIONS: &[&str] = &["read", "create", "update", "delete"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaffRolePreset {
    Owner,
    Manager,
    Packer,
    Support,
    Catalog,
    Ca,
    Custom,
}

impl StaffRolePreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Manager => "manager",
            Self::Packer => "packer",
            Self::Support => "support",
            Self::Catalog => "catalog",
            Self::Ca => "ca",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner" => Ok(Self::Owner),
            "manager" => Ok(Self::Manager),
            "packer" => Ok(Self::Packer),
            "support" => Ok(Self::Support),
            "catalog" => Ok(Self::Catalog),
            "ca" => Ok(Self::Ca),
            "custom" => Ok(Self::Custom),
            _ => Err(EngineError::Validation {
                code: "INVALID_STAFF_ROLE",
                message: format!("Unknown staff role preset '{raw}'"),
            }),
        }
    }

    /// Least-privilege singular `resource:operation` permissions per India D2C preset.
    pub fn default_permissions(self) -> Vec<String> {
        let slice: &[&str] = match self {
            Self::Owner => &["*:*"],
            Self::Manager => &[
                "product:*",
                "order_group:*",
                "order:*",
                "order_item:*",
                "order_change:*",
                "order_claim:*",
                "order_exchange:*",
                "store_order_policy:*",
                "inventory_item:*",
                "inventory_level:*",
                "campaign:*",
                "promotion:*",
                "promotion_rule:*",
                "promotion_code:*",
                "promotion_redemption:*",
                "payment_offer_quote:*",
                "strategy_rule:*",
                "return:*",
                "customer:read",
                "store:read",
                "store_company:read",
                "store_domain:read",
                "store_policy:read",
                "store_brand:read",
                "fulfillment:*",
                "fulfillment_set:*",
                "service_zone:*",
                "geo_zone:*",
                "shipping_profile:*",
                "shipping_option:*",
                "shipping_option_type:*",
                "shipping_option_rule:*",
                "shipping_price_slab:*",
                "package_type:*",
                "packing_slip:*",
                "pickup_manifest:*",
                "carrier_config:*",
                "ndr_event:*",
                "shipment:*",
                "delivery_task:*",
                "rider:*",
                "rider_shift:*",
                "geofence_zone:*",
                "tracking_link:*",
                "scan_anomaly:*",
                "gps_ping:read",
                "telephony_relay:read",
                "cart:*",
                "cart_line_item:*",
                "cart_shipping_method:*",
                "cart_recovery:*",
                "reorder_link:*",
                "subscription:*",
                "subscription_plan:*",
                "subscription_cycle:*",
                "subscription_invoice:*",
                "subscription_mandate:read",
            ],
            Self::Packer => &[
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
                "delivery_task:read",
                "delivery_task:create",
                "rider:read",
                "scan_anomaly:read",
                "tracking_link:read",
                "tracking_link:create",
            ],
            Self::Support => &[
                "order:read",
                "order_change:read",
                "order_change:create",
                "order_claim:read",
                "order_claim:create",
                "order_exchange:read",
                "order_exchange:create",
                "mailbox_thread:*",
                "return:read",
                "return:create",
                "customer:read",
                "cart:read",
                "cart:update",
                "cart_recovery:read",
                "subscription:read",
                "subscription:update",
                "subscription_plan:read",
                "subscription_cycle:read",
                "subscription_invoice:read",
                "subscription_mandate:read",
            ],
            Self::Catalog => &[
                "product:*",
                "product_variant:*",
                "product_category:*",
                "product_collection:*",
                "price_list:*",
            ],
            Self::Ca => &[
                "order:read",
                "gst_report:read",
                "audit_log:read",
                "subscription:read",
                "subscription_invoice:read",
            ],
            Self::Custom => &[],
        };
        slice.iter().map(|s| (*s).to_string()).collect()
    }
}

/// Canonical `(key, resource, operation, name)` tuple expanded from `CORE_POLICY_RESOURCES`.
pub fn core_policy_definitions() -> Vec<(String, &'static str, &'static str, String)> {
    let mut defs = Vec::with_capacity(CORE_POLICY_RESOURCES.len() * CORE_OPERATIONS.len() + 1);
    for &resource in CORE_POLICY_RESOURCES {
        for &operation in CORE_OPERATIONS {
            defs.push((
                format!("{resource}:{operation}"),
                resource,
                operation,
                format!("{operation} {resource}"),
            ));
        }
    }
    defs.push((
        "order:pack".to_string(),
        "order",
        "pack",
        "pack order".to_string(),
    ));
    defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_and_packer_presets_include_tracking_permissions() {
        let mgr = StaffRolePreset::Manager.default_permissions();
        for p in [
            "delivery_task:*",
            "rider:*",
            "scan_anomaly:*",
            "tracking_link:*",
        ] {
            assert!(mgr.contains(&p.to_string()), "Manager missing {p}");
        }

        let packer = StaffRolePreset::Packer.default_permissions();
        for p in [
            "delivery_task:read",
            "rider:read",
            "scan_anomaly:read",
            "tracking_link:read",
        ] {
            assert!(packer.contains(&p.to_string()), "Packer missing {p}");
        }
        assert!(!packer.contains(&"delivery_task:delete".to_string()));
        assert!(!packer.contains(&"rider:*".to_string()));
        assert!(mgr.contains(&"subscription:*".to_string()));
        assert!(mgr.contains(&"subscription_plan:*".to_string()));
        assert!(StaffRolePreset::Ca.default_permissions().contains(&"subscription_invoice:read".to_string()));
    }
}
