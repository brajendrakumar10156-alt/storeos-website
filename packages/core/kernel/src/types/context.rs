//! Multi-store `MerchantMember` & fail-closed `Actor` execution context.
//!
//! Prevents StoreOS V1's guest-write privilege flaw and cross-tenant request leaks by checking
//! `actor.shop_id() == ctx.shop_id` inside `RequestContext::try_new`.

use super::{
    ApiKeyId, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RiderId, RoleId,
    SalesChannelId, ShopId, UlidId, UserId, WorkflowTxId,
};
use serde::{Deserialize, Serialize};

/// Subscription lifecycle gate controlling store mutation rights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionState {
    #[default]
    Trial,
    Active,
    PastDueGrace,
    Halted,
}

impl SubscriptionState {
    pub const fn can_mutate_store(self) -> bool {
        matches!(self, Self::Trial | Self::Active | Self::PastDueGrace)
    }
}

/// Resiliency & domain event-release control flags carried per request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResiliencyFlags {
    pub prevent_release_events: bool,
    pub read_only_mode: bool,
    pub disable_cdn_warm: bool,
    pub bypass_optional_webhooks: bool,
}

/// Strictly separated caller identity (fixes V1 `Guest` vs `Merchant` RBAC confusion).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Actor {
    PlatformAdmin {
        user_id: UserId,
    },
    /// Multi-store staff membership actor.
    MerchantMember {
        user_id: UserId,
        shop_id: ShopId,
        role_id: RoleId,
        is_owner: bool,
        permissions: Vec<String>,
    },
    SecretApiKey {
        key_id: ApiKeyId,
        shop_id: ShopId,
        permissions: Vec<String>,
    },
    /// Storefront session (`customer_id: None` = guest browser, NEVER privileged admin access).
    PublishableStorefront {
        key_id: PublishableKeyId,
        shop_id: ShopId,
        customer_id: Option<CustomerId>,
        sales_channel_id: Option<SalesChannelId>,
        origin: String,
    },
    WebhookVerifier {
        shop_id: ShopId,
        provider: String,
    },
    Rider {
        rider_id: RiderId,
        shop_id: ShopId,
        user_id: Option<UserId>,
        permissions: Vec<String>,
    },
    SystemJob {
        shop_id: Option<ShopId>,
        job_name: String,
    },
}

impl Actor {
    pub fn shop_id(&self) -> Option<&ShopId> {
        match self {
            Self::PlatformAdmin { .. } => None,
            Self::MerchantMember { shop_id, .. }
            | Self::SecretApiKey { shop_id, .. }
            | Self::PublishableStorefront { shop_id, .. }
            | Self::WebhookVerifier { shop_id, .. }
            | Self::Rider { shop_id, .. } => Some(shop_id),
            Self::SystemJob { shop_id, .. } => shop_id.as_ref(),
        }
    }

    pub fn is_merchant_or_admin(&self) -> bool {
        matches!(
            self,
            Self::PlatformAdmin { .. } | Self::MerchantMember { .. } | Self::SecretApiKey { .. }
        )
    }

    pub fn is_authenticated_customer(&self) -> bool {
        matches!(
            self,
            Self::PublishableStorefront {
                customer_id: Some(_),
                ..
            }
        )
    }

    pub fn customer_id(&self) -> Option<&CustomerId> {
        match self {
            Self::PublishableStorefront { customer_id, .. } => customer_id.as_ref(),
            _ => None,
        }
    }
}

/// Fail-closed request/workflow execution context carrying actor, tenant, and resiliency state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestContext {
    pub request_id: UlidId,
    pub shop_id: ShopId,
    pub actor: Actor,
    pub idempotency_key: Option<String>,
    pub transaction_id: Option<String>,
    pub workflow_tx_id: Option<WorkflowTxId>,
    pub event_group_id: Option<String>,
    pub default_currency: CurrencyCode,
    pub subscription: SubscriptionState,
    pub resiliency: ResiliencyFlags,
    pub platform_permissions: Option<Vec<String>>,
}

impl RequestContext {
    pub fn try_new(
        shop_id: ShopId,
        actor: Actor,
        default_currency: CurrencyCode,
        subscription: SubscriptionState,
    ) -> Result<Self, EngineError> {
        if let Some(actor_shop) = actor.shop_id()
            && actor_shop != &shop_id
        {
            return Err(EngineError::Forbidden {
                resource: "tenant".to_string(),
                operation: "cross_tenant_context".to_string(),
            });
        }

        Ok(Self {
            request_id: UlidId::new(),
            shop_id,
            actor,
            idempotency_key: None,
            transaction_id: None,
            workflow_tx_id: None,
            event_group_id: None,
            default_currency,
            subscription,
            resiliency: ResiliencyFlags::default(),
            platform_permissions: None,
        })
    }

    pub fn with_platform_permissions(mut self, permissions: Vec<String>) -> Self {
        self.platform_permissions = Some(permissions);
        self
    }

    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        let k = key.into();
        if !k.trim().is_empty() {
            self.idempotency_key = Some(k);
        }
        self
    }

    pub fn require_store_mutation(&self) -> Result<(), EngineError> {
        if self.resiliency.read_only_mode {
            return Err(EngineError::Transient(
                "Store is temporarily in read-only resiliency mode".to_string(),
            ));
        }
        if !self.subscription.can_mutate_store() {
            return Err(EngineError::SubscriptionHalted);
        }
        Ok(())
    }

    pub fn require_admin_or_staff_write(&self, resource: &str) -> Result<(), EngineError> {
        self.require_store_mutation()?;
        if !self.actor.is_merchant_or_admin() {
            return Err(EngineError::Forbidden {
                resource: resource.to_string(),
                operation: "write".to_string(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn request_context_blocks_cross_tenant_and_guest_admin_writes() {
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();

        let cross_actor = Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop_b,
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["orders:*".to_string()],
        };

        assert!(matches!(
            RequestContext::try_new(
                shop_a.clone(),
                cross_actor,
                CurrencyCode::INR,
                SubscriptionState::Active
            ),
            Err(EngineError::Forbidden { .. })
        ));

        let guest = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop_a.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.example.com".to_string(),
        };
        let guest_ctx = RequestContext::try_new(
            shop_a,
            guest,
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("same-tenant storefront ctx");

        assert!(matches!(
            guest_ctx.require_admin_or_staff_write("orders"),
            Err(EngineError::Forbidden { .. })
        ));
    }
}
