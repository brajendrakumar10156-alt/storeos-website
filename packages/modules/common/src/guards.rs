//! Fail-closed tenant, subscription, RBAC, owner, and response redaction helpers.

use serde::Serialize;
use serde_json::Value;
use storeos_kernel::rbac::{
    enforce_permission, enforce_platform_admin, enforce_tenant_access, strip_restricted_fields,
    FieldFilterPolicy,
};
use storeos_kernel::types::{Actor, EngineError, RequestContext, ShopId};

pub fn guard_write(
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    enforce_tenant_access(ctx, target_shop_id)?;
    ctx.require_store_mutation()?;
    enforce_permission(ctx, resource, operation)
}

pub fn guard_read(
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    enforce_tenant_access(ctx, target_shop_id)?;
    enforce_permission(ctx, resource, operation)
}

pub fn guard_platform(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    enforce_platform_admin(ctx, resource, operation)
}

pub fn guard_platform_read(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    enforce_platform_admin(ctx, resource, operation)
}

pub fn guard_platform_write(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    if ctx.resiliency.read_only_mode {
        return Err(EngineError::Transient(
            "Platform is temporarily in read-only resiliency mode".to_string(),
        ));
    }
    enforce_platform_admin(ctx, resource, operation)
}

/// Allows `PlatformAdmin` (with scope) OR same-tenant `MerchantMember { is_owner: true }` /
/// `"merchant_billing:*"` key — intentionally permits payment/checkout recovery on `Halted` stores
/// so merchants can pay overdue SaaS invoices and reactivate cleanly.
pub fn guard_self_serve_billing(
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    if ctx.resiliency.read_only_mode {
        return Err(EngineError::Transient(
            "Store is temporarily in read-only resiliency mode".to_string(),
        ));
    }
    enforce_tenant_access(ctx, target_shop_id)?;
    match &ctx.actor {
        Actor::PlatformAdmin { .. } => enforce_platform_admin(ctx, resource, operation),
        Actor::MerchantMember { is_owner: true, .. } => Ok(()),
        Actor::MerchantMember { permissions, .. } | Actor::SecretApiKey { permissions, .. } => {
            if storeos_kernel::rbac::PermissionSet::from_strings(permissions.iter().map(String::as_str))
                .is_granted("merchant_billing", operation)
            {
                Ok(())
            } else {
                Err(EngineError::Forbidden {
                    resource: resource.to_string(),
                    operation: operation.to_string(),
                })
            }
        }
        _ => Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        }),
    }
}

/// Requires store `MerchantMember { is_owner: true }` OR `PlatformAdmin` within tenant bounds.
pub fn guard_owner_or_admin(
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    enforce_tenant_access(ctx, target_shop_id)?;
    ctx.require_store_mutation()?;
    match &ctx.actor {
        Actor::PlatformAdmin { .. }
        | Actor::MerchantMember {
            is_owner: true, ..
        } => Ok(()),
        _ => Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        }),
    }
}

pub const fn is_storefront_actor(actor: &Actor) -> bool {
    matches!(actor, Actor::PublishableStorefront { .. })
}

pub fn to_filtered_json<T: Serialize>(ctx: &RequestContext, value: &T) -> Result<Value, EngineError> {
    let mut json =
        serde_json::to_value(value).map_err(|e| EngineError::Permanent(e.to_string()))?;
    strip_restricted_fields(&ctx.actor, &FieldFilterPolicy::default(), &[], &mut json);
    Ok(json)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use storeos_kernel::types::{CurrencyCode, PublishableKeyId, SubscriptionState, UserId};

    #[test]
    fn self_serve_billing_allows_halted_owner_and_blocks_storefront() {
        let shop = ShopId::new();
        let owner_halted = RequestContext::try_new(
            shop.clone(),
            Actor::MerchantMember {
                user_id: UserId::new(),
                shop_id: shop.clone(),
                role_id: storeos_kernel::types::RoleId::new(),
                is_owner: true,
                permissions: vec![],
            },
            CurrencyCode::INR,
            SubscriptionState::Halted,
        )
        .expect("ctx");
        assert!(guard_self_serve_billing(&owner_halted, &shop, "platform_subscription", "write").is_ok());

        let guest = RequestContext::try_new(
            shop.clone(),
            Actor::PublishableStorefront {
                key_id: PublishableKeyId::new(),
                shop_id: shop.clone(),
                customer_id: None,
                sales_channel_id: None,
                origin: "https://shop.example.in".to_string(),
            },
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("guest");
        assert!(matches!(
            guard_self_serve_billing(&guest, &shop, "platform_subscription", "write"),
            Err(EngineError::Forbidden { .. })
        ));
    }
}
