//! Unit tests for RBAC guards, dependency cycle detection, origin checks, and field filtering.

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use crate::rbac::{
        enforce_permission, enforce_publishable_origin, parse_canonical_origin,
        strip_restricted_fields, validate_permission_catalog, validate_policy_permission_key,
        FieldFilterPolicy, PermissionDefinition,
    };
    use crate::types::{
        Actor, ApiKeyId, CurrencyCode, CustomerId, EngineError, PublishableKeyId, RequestContext,
        RoleId, ShopId, SubscriptionState, UserId,
    };
    use serde_json::json;

    #[test]
    fn guest_cannot_write_orders_or_profile_and_escalation_blocked() {
        let shop = ShopId::new();
        let guest = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let guest_ctx = RequestContext::try_new(
            shop.clone(),
            guest.clone(),
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("guest ctx");

        assert!(enforce_permission(&guest_ctx, "store_product", "read").is_ok());
        assert!(enforce_permission(&guest_ctx, "store_cart", "write").is_ok());
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_order", "write"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_customer_profile", "write"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(enforce_publishable_origin(
            &guest,
            &["https://shop.in".to_string()],
            Some("https://shop.in:443"),
        )
        .is_ok());
        assert!(enforce_publishable_origin(
            &guest,
            &["https://shop.in".to_string()],
            Some("http://shop.in"),
        )
        .is_err());

        let customer = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: Some(CustomerId::new()),
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let cust_ctx =
            RequestContext::try_new(shop.clone(), customer, CurrencyCode::INR, SubscriptionState::Active)
                .expect("cust ctx");
        assert!(enforce_permission(&cust_ctx, "store_order", "create").is_ok());

        let v6_origin = parse_canonical_origin("https://[::1]:8443", false);
        assert_eq!(v6_origin, Some(("https", "[::1]".to_string(), 8443)));

        assert!(matches!(
            validate_policy_permission_key("*", "*"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            validate_policy_permission_key("*", "write"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            validate_policy_permission_key("platform_billing", "read"),
            Err(EngineError::Forbidden { .. })
        ));

        let staff = Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["order:read".to_string()],
        };
        let mut payload = json!({
            "total": 500,
            "cogs_paise": 200,
            "gateway_secret": "abc",
            "sealed_credentials": "v2:1:2:3",
            "gate_password_sha256": "deadbeef",
            "verification_token": "storeos-verify=123"
        });
        strip_restricted_fields(&staff, &FieldFilterPolicy::default(), &[], &mut payload);
        assert!(payload.get("total").is_some());
        assert!(payload.get("cogs_paise").is_none());
        assert!(payload.get("gateway_secret").is_none());
        assert!(payload.get("gate_password_sha256").is_none());
        assert!(payload.get("verification_token").is_none());

        let api_actor = Actor::SecretApiKey {
            key_id: ApiKeyId::new(),
            shop_id: shop,
            permissions: vec!["order:read".to_string()],
        };
        let mut api_payload = json!({ "total": 500, "cost_minor": 120, "otp_sha256": "deadbeef" });
        strip_restricted_fields(&api_actor, &FieldFilterPolicy::default(), &[], &mut api_payload);
        assert!(api_payload.get("total").is_some());
        assert!(api_payload.get("cost_minor").is_none());
        assert!(api_payload.get("otp_sha256").is_none());
    }

    #[test]
    fn permission_catalog_detects_cycles() {
        let cyclic = [
            PermissionDefinition {
                key: "a",
                group: "g",
                rights: &["view"],
                requires: &[("b", "view")],
            },
            PermissionDefinition {
                key: "b",
                group: "g",
                rights: &["view"],
                requires: &[("a", "view")],
            },
        ];
        assert!(matches!(
            validate_permission_catalog(&cyclic),
            Err(EngineError::Validation { code: "PERMISSION_DEP_CYCLE", .. })
        ));
    }

    #[test]
    fn notification_rbac_ids_and_events_enforced() {
        let shop = ShopId::new();
        let cust_actor = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: Some(CustomerId::new()),
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let cust_ctx =
            RequestContext::try_new(shop.clone(), cust_actor, CurrencyCode::INR, SubscriptionState::Active)
                .expect("cust ctx");
        assert!(enforce_permission(&cust_ctx, "store_in_app_notification", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_in_app_notification", "update").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_notification_preference", "write").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_push_subscription", "write").is_ok());
        for denied_res in [
            "notification",
            "notification_policy",
            "notification_rule",
            "notification_bridge",
        ] {
            assert!(matches!(
                enforce_permission(&cust_ctx, denied_res, "read"),
                Err(EngineError::Forbidden { .. })
            ));
            assert!(matches!(
                enforce_permission(&cust_ctx, denied_res, "write"),
                Err(EngineError::Forbidden { .. })
            ));
        }
        assert!(matches!(
            enforce_permission(&cust_ctx, "store_in_app_notification", "write"),
            Err(EngineError::Forbidden { .. })
        ));

        let guest_actor = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let guest_ctx =
            RequestContext::try_new(shop.clone(), guest_actor, CurrencyCode::INR, SubscriptionState::Active)
                .expect("guest ctx");
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_in_app_notification", "read"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_notification_preference", "write"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_push_subscription", "write"),
            Err(EngineError::Forbidden { .. })
        ));

        let webhook_actor = Actor::WebhookVerifier {
            shop_id: shop.clone(),
            provider: "resend".to_string(),
        };
        let webhook_ctx = RequestContext::try_new(
            shop.clone(),
            webhook_actor,
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("webhook ctx");
        assert!(enforce_permission(&webhook_ctx, "notification_dlr", "update").is_ok());

        let _rid = crate::types::NotificationRuleId::new();
        let _jid = crate::types::NotificationJobId::new();
        let _did = crate::types::NotificationDeliveryLogId::new();
        let _pid = crate::types::NotificationPrefId::new();
        let _inid = crate::types::InAppNotificationId::new();
        let _psid = crate::types::PushSubscriptionId::new();
        let _bid = crate::types::CustomBridgeId::new();
        let _phid = crate::types::PhoneSuppressionId::new();
        let _dgid = crate::types::NotificationDigestId::new();
        let _mrid = crate::types::MessageRelayId::new();
        let _prid = crate::types::NotificationProviderRouteId::new();

        let ev = crate::events::DomainEvent::NotificationConsentChanged {
            shop_id: shop.clone(),
            customer_id: CustomerId::new(),
            channel: "EMAIL".to_string(),
            opted_in: false,
        };
        assert_eq!(ev.event_name(), "notification.consent_changed");
        let alert = crate::events::DomainEvent::NotificationAlertTriggered {
            shop_id: shop.clone(),
            category: "DELIVERY_FAILURE".to_string(),
            summary: "Resend bounce spike".to_string(),
        };
        assert_eq!(alert.event_name(), "notification.alert_triggered");

        let _gc_ids = (
            crate::types::GiftCardId::new(),
            crate::types::GiftCardDesignId::new(),
            crate::types::GiftCardBatchId::new(),
            crate::types::GiftCardHoldId::new(),
            crate::types::GiftCardTxId::new(),
            crate::types::LoyaltyProgramId::new(),
            crate::types::LoyaltyTierId::new(),
            crate::types::LoyaltyRuleId::new(),
            crate::types::LoyaltyRewardId::new(),
            crate::types::LoyaltyAccountId::new(),
            crate::types::LoyaltyLotId::new(),
            crate::types::LoyaltySpendEventId::new(),
            crate::types::LoyaltyHoldId::new(),
            crate::types::LoyaltyTxId::new(),
        );
        assert!(enforce_permission(&cust_ctx, "store_gift_card", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_gift_card", "write").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_gift_card", "claim").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_loyalty", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_loyalty", "write").is_ok());

        let guest2 = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let guest2_ctx =
            RequestContext::try_new(shop.clone(), guest2, CurrencyCode::INR, SubscriptionState::Active)
                .expect("guest2 ctx");
        assert!(enforce_permission(&guest2_ctx, "store_gift_card", "read").is_ok());
        assert!(enforce_permission(&guest2_ctx, "store_gift_card", "write").is_ok());
        assert!(matches!(
            enforce_permission(&guest2_ctx, "store_gift_card", "claim"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest2_ctx, "store_loyalty", "read"),
            Err(EngineError::Forbidden { .. })
        ));

        let staff = Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["gift_card:read".to_string()],
        };
        let mut gc_payload = json!({
            "pin_hash": "phc",
            "pin_hmac": "hh",
            "pin_hash_phc": "argon2",
            "assigned_email_hmac": "emh",
            "recipient_contact_sealed": "v2:1:2",
            "last4": "7X9K"
        });
        strip_restricted_fields(&staff, &FieldFilterPolicy::default(), &[], &mut gc_payload);
        assert!(gc_payload.get("pin_hash").is_none());
        assert!(gc_payload.get("pin_hmac").is_none());
        assert!(gc_payload.get("pin_hash_phc").is_none());
        assert!(gc_payload.get("assigned_email_hmac").is_none());
        assert!(gc_payload.get("recipient_contact_sealed").is_none());
        assert_eq!(gc_payload.get("last4").and_then(|v| v.as_str()), Some("7X9K"));

        let gc_ev = crate::events::DomainEvent::GiftCardIssued {
            shop_id: shop.clone(),
            gift_card_id: crate::types::GiftCardId::new(),
            initial_minor: crate::types::Paise(100_000),
            currency: CurrencyCode::INR,
        };
        assert_eq!(gc_ev.event_name(), "gift_card.issued");
        let loy_ev = crate::events::DomainEvent::LoyaltyTierChanged {
            shop_id: shop,
            account_id: crate::types::LoyaltyAccountId::new(),
            customer_id: CustomerId::new(),
            new_tier_slug: "gold".to_string(),
        };
        assert_eq!(loy_ev.event_name(), "loyalty.tier_changed");
    }

    #[test]
    fn rider_and_storefront_tracking_rbac_boundaries_enforced() {
        let shop = ShopId::new();
        let empty_rider_ctx = RequestContext::try_new(
            shop.clone(),
            Actor::Rider {
                rider_id: crate::types::RiderId::new(),
                shop_id: shop.clone(),
                user_id: Some(UserId::new()),
                permissions: vec![],
            },
            CurrencyCode::INR,
            SubscriptionState::Active,
        )
        .expect("empty rider ctx");
        assert!(matches!(
            enforce_permission(&empty_rider_ctx, "delivery_task", "read"),
            Err(EngineError::Forbidden { .. })
        ));

        let rider = Actor::Rider {
            rider_id: crate::types::RiderId::new(),
            shop_id: shop.clone(),
            user_id: Some(UserId::new()),
            permissions: crate::rbac::rider_default_permissions()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };
        let rider_ctx =
            RequestContext::try_new(shop.clone(), rider, CurrencyCode::INR, SubscriptionState::Active)
                .expect("rider ctx");

        for (res, op) in [
            ("delivery_task", "read"),
            ("delivery_task", "update"),
            ("gps_ping", "create"),
            ("rider_shift", "read"),
            ("rider_shift", "create"),
            ("rider_shift", "update"),
            ("telephony_relay", "create"),
            ("telephony_relay", "read"),
            ("rider", "read"),
        ] {
            assert!(enforce_permission(&rider_ctx, res, op).is_ok(), "rider should allow {res}:{op}");
        }

        for (res, op) in [
            ("order", "cancel"),
            ("finance", "read"),
            ("delivery_task", "delete"),
            ("rider", "create"),
            ("geofence_zone", "create"),
            ("gps_ping", "delete"),
        ] {
            assert!(
                matches!(enforce_permission(&rider_ctx, res, op), Err(EngineError::Forbidden { .. })),
                "rider must deny {res}:{op}"
            );
        }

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
        assert!(enforce_permission(&guest_ctx, "store_tracking", "read").is_ok());
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_telephony_relay", "create"),
            Err(EngineError::Forbidden { .. })
        ));
        assert!(matches!(
            enforce_permission(&guest_ctx, "store_telephony_relay", "read"),
            Err(EngineError::Forbidden { .. })
        ));

        let cust = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop.clone(),
            customer_id: Some(CustomerId::new()),
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let cust_ctx =
            RequestContext::try_new(shop, cust, CurrencyCode::INR, SubscriptionState::Active)
                .expect("cust ctx");
        assert!(enforce_permission(&cust_ctx, "store_tracking", "read").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_telephony_relay", "create").is_ok());
        assert!(enforce_permission(&cust_ctx, "store_telephony_relay", "read").is_ok());
    }
}
