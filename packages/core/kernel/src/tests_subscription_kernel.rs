//! Unit tests for Task 1 `storeos-kernel` subscription IDs, lock keys, RBAC, redaction & events.

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use crate::events::{DomainEvent, DomainEventEnvelope};
    use crate::rbac::{enforce_permission, strip_restricted_fields, FieldFilterPolicy, CORE_POLICY_RESOURCES};
    use crate::types::{
        Actor, CurrencyCode, CustomerId, EngineError, LinearizableKey, OutboxEventId, Paise,
        PublishableKeyId, RequestContext, ShopId, SubscriptionCycleId, SubscriptionEventId,
        SubscriptionId, SubscriptionInvoiceId, SubscriptionItemId, SubscriptionMandateId,
        SubscriptionPlanId, SubscriptionPlanItemId, SubscriptionState,
    };
    use serde_json::json;

    #[test]
    fn subscription_typed_ids_and_linearizable_keys_are_tenant_scoped() {
        let shop = ShopId::new();
        let _plan = SubscriptionPlanId::new();
        let _plan_item = SubscriptionPlanItemId::new();
        let _mandate = SubscriptionMandateId::new();
        let _sub = SubscriptionId::new();
        let _sub_item = SubscriptionItemId::new();
        let cycle = SubscriptionCycleId::new();
        let _inv = SubscriptionInvoiceId::new();
        let _evt = SubscriptionEventId::new();

        let swp = LinearizableKey::SubscriptionSweepLease { shop_id: shop.clone() };
        assert!(swp.requires_linearizable_store());
        assert_eq!(
            swp.to_scoped_key().expect("sweep key").as_str(),
            format!("storeos:v2:subswp:{shop}")
        );

        let chg = LinearizableKey::SubscriptionCycleCharge {
            shop_id: shop.clone(),
            cycle_id: cycle.clone(),
        };
        assert!(chg.requires_linearizable_store());
        assert_eq!(
            chg.to_scoped_key().expect("charge key").as_str(),
            format!("storeos:v2:subchg:{shop}:{cycle}")
        );

        let whd = LinearizableKey::SubscriptionWebhookDedup {
            shop_id: shop.clone(),
            provider: "razorpay".to_string(),
            event_id: "evt_sub_01".to_string(),
        };
        assert!(whd.requires_linearizable_store());
        assert_eq!(
            whd.to_scoped_key().expect("whd key").as_str(),
            format!("storeos:v2:subwhd:{shop}:razorpay:evt_sub_01")
        );
    }

    #[test]
    fn subscription_rbac_and_secret_redaction_fail_closed() {
        for r in [
            "subscription",
            "subscription_plan",
            "subscription_mandate",
            "subscription_cycle",
            "subscription_invoice",
        ] {
            assert!(
                CORE_POLICY_RESOURCES.contains(&r),
                "CORE_POLICY_RESOURCES missing {r}"
            );
        }

        let shop = ShopId::new();
        let guest = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let guest_ctx =
            RequestContext::try_new(shop.clone(), guest, CurrencyCode::INR, SubscriptionState::Active)
                .expect("guest ctx");
        assert!(enforce_permission(&guest_ctx, "store_subscription_plan", "read").is_ok());
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_subscription", "read"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_subscription_mandate", "write"),
            Err(EngineError::Forbidden { .. })
        ));

        let cust = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: Some(CustomerId::new()),
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let cust_ctx = RequestContext::try_new(
            shop.clone(),
            cust.clone(),
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("cust ctx");
        assert!(enforce_permission(&cust_ctx, "store_subscription", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_subscription", "write").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_subscription_mandate", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_subscription_mandate", "write").is_ok());

        let verifier = Actor::WebhookVerifier {
            provider: "razorpay".to_string(),
            shop_id: shop.clone(),
        };
        let verifier_ctx = RequestContext::try_new(
            shop.clone(),
            verifier,
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("verifier ctx");
        assert!(enforce_permission(&verifier_ctx, "subscription", "write").is_ok());
        assert!(enforce_permission(&verifier_ctx, "subscription", "update").is_ok());

        let mut payload = json!({
            "id": "sub_1",
            "provider_mandate_token_sealed": "v2:seal",
            "provider_mandate_ref_hmac": "hmac123",
            "provider_customer_id_sealed": "v2:cust",
            "portal_client_secret_hmac": "hmac456",
            "customer_ip_hash": "iphash789",
            "masked_instrument": "rah***@okaxis"
        });
        strip_restricted_fields(&cust, &FieldFilterPolicy::default(), &[], &mut payload);
        assert!(payload.get("provider_mandate_token_sealed").is_none());
        assert!(payload.get("provider_mandate_ref_hmac").is_none());
        assert!(payload.get("provider_customer_id_sealed").is_none());
        assert!(payload.get("portal_client_secret_hmac").is_none());
        assert!(payload.get("customer_ip_hash").is_none());
        assert_eq!(
            payload.get("masked_instrument").and_then(|v| v.as_str()),
            Some("rah***@okaxis")
        );

        let shop2 = shop;
        let cid = CustomerId::new();
        let pid = SubscriptionPlanId::new();
        let sid = SubscriptionId::new();
        let cyid = SubscriptionCycleId::new();
        let mid = SubscriptionMandateId::new();
        let events = [
            (
                DomainEvent::SubscriptionCreated {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    customer_id: cid.clone(),
                    plan_id: pid.clone(),
                },
                "subscription.created",
            ),
            (
                DomainEvent::SubscriptionActivated {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    customer_id: cid.clone(),
                },
                "subscription.activated",
            ),
            (
                DomainEvent::SubscriptionPreDebitDue {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    cycle_id: cyid.clone(),
                    customer_id: cid.clone(),
                    amount_minor: Paise(49_900),
                    currency: CurrencyCode::INR,
                    debit_at_ms: 2_000_000,
                },
                "subscription.pre_debit_due",
            ),
            (
                DomainEvent::SubscriptionCyclePaid {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    cycle_id: cyid.clone(),
                    amount_minor: Paise(49_900),
                    currency: CurrencyCode::INR,
                },
                "subscription.cycle_paid",
            ),
            (
                DomainEvent::SubscriptionPaymentFailed {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    cycle_id: cyid.clone(),
                    attempt: 1,
                    reason: "declined".to_string(),
                },
                "subscription.payment_failed",
            ),
            (
                DomainEvent::SubscriptionPaused {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                },
                "subscription.paused",
            ),
            (
                DomainEvent::SubscriptionResumed {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    next_billing_at_ms: 3_000_000,
                },
                "subscription.resumed",
            ),
            (
                DomainEvent::SubscriptionPlanSwitched {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    from_plan_id: pid,
                    to_plan_id: SubscriptionPlanId::new(),
                    proration_delta_minor: 25_000,
                },
                "subscription.plan_switched",
            ),
            (
                DomainEvent::SubscriptionCanceled {
                    shop_id: shop2.clone(),
                    subscription_id: sid.clone(),
                    immediate: false,
                },
                "subscription.canceled",
            ),
            (
                DomainEvent::SubscriptionExpired {
                    shop_id: shop2.clone(),
                    subscription_id: sid,
                    reason: "grace_exhausted".to_string(),
                },
                "subscription.expired",
            ),
            (
                DomainEvent::SubscriptionMandateRevoked {
                    shop_id: shop2.clone(),
                    mandate_id: mid,
                    customer_id: cid,
                },
                "subscription.mandate_revoked",
            ),
        ];

        for (ev, name) in events {
            assert_eq!(ev.shop_id(), &shop2);
            assert_eq!(ev.event_name(), name);
            let out = DomainEventEnvelope::new(ev, Some("grp_1".into()), 100)
                .to_outbox_record(OutboxEventId::new())
                .expect("outbox record");
            assert_eq!(out.event_name, name);
        }
    }
}
