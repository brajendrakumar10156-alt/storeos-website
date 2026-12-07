//! Unit tests for `platform_billing` kernel TypedIds, LinearizableKeys,
//! scoped PlatformAdmin RBAC, webhook auth, redaction, and `DomainEvent::PlatformBilling`.
#![allow(clippy::expect_used)]

use crate::events::{DomainEvent, PlatformBillingEvent};
use crate::rbac::{
    enforce_permission, enforce_platform_admin, enforce_subset_privilege, strip_restricted_fields,
    validate_policy_permission_key, FieldFilterPolicy,
};
use crate::types::{
    Actor, CurrencyCode, EngineError, LinearizableKey, Paise, PlatformBillingSweepId,
    PlatformCouponId,
    PlatformCreditNoteId, PlatformCycleId, PlatformEventId, PlatformFeeLedgerId,
    PlatformInvoiceId, PlatformLdcId, PlatformMandateId, PlatformPartnerId,
    PlatformPayoutBatchId, PlatformPlanId, PlatformSubscriptionId, PlatformUsageWalletId,
    PublishableKeyId, RequestContext, RoleId, ShopId, SubscriptionState, UserId,
};
use serde_json::json;

#[test]
fn platform_billing_ids_and_keys_are_typed_and_linearizable() {
    let shop = ShopId::new();
    let _p = PlatformPlanId::new();
    let _c = PlatformCouponId::new();
    let _s = PlatformSubscriptionId::new();
    let _m = PlatformMandateId::new();
    let cyc = PlatformCycleId::new();
    let _inv = PlatformInvoiceId::new();
    let _cn = PlatformCreditNoteId::new();
    let _w = PlatformUsageWalletId::new();
    let _part = PlatformPartnerId::new();
    let _fl = PlatformFeeLedgerId::new();
    let batch = PlatformPayoutBatchId::new();
    let _ldc = PlatformLdcId::new();
    let _ev = PlatformEventId::new();
    let _sw = PlatformBillingSweepId::new();

    let sweep = LinearizableKey::PlatformBillingSweepLease;
    assert!(sweep.requires_linearizable_store());
    assert_eq!(sweep.to_scoped_key().expect("key").as_str(), "storeos:v2:pbswp");

    let chg = LinearizableKey::PlatformCycleCharge {
        shop_id: shop.clone(),
        cycle_id: cyc,
    };
    assert!(chg.requires_linearizable_store());
    assert!(chg.to_scoped_key().expect("key").as_str().starts_with("storeos:v2:pbchg:"));

    let wh = LinearizableKey::PlatformWebhookDedup {
        provider: "razorpay".to_string(),
        event_id: "evt_01".to_string(),
    };
    assert!(wh.requires_linearizable_store());
    assert_eq!(
        wh.to_scoped_key().expect("key").as_str(),
        "storeos:v2:pbwhd:razorpay:evt_01"
    );

    let wal = LinearizableKey::PlatformWalletDebit { shop_id: shop };
    assert!(wal.requires_linearizable_store());
    assert!(wal.to_scoped_key().expect("key").as_str().starts_with("storeos:v2:pbwal:"));

    let pay = LinearizableKey::PlatformPayoutDispatch { batch_id: batch };
    assert!(pay.requires_linearizable_store());
    assert!(pay.to_scoped_key().expect("key").as_str().starts_with("storeos:v2:pbpay:"));
}

#[test]
fn scoped_platform_admin_blocks_missing_scope_and_wildcard_while_keeping_founder_mode() {
    let shop = ShopId::new();
    let founder = RequestContext::try_new(
        shop.clone(),
        Actor::PlatformAdmin {
            user_id: UserId::new(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("ctx");
    assert!(enforce_platform_admin(&founder, "platform_plan", "write").is_ok());

    let scoped_finance = founder
        .clone()
        .with_platform_permissions(vec!["platform_invoice:read".to_string(), "platform_payout:settle".to_string()]);
    assert!(enforce_platform_admin(&scoped_finance, "platform_payout", "settle").is_ok());
    assert!(matches!(
        enforce_platform_admin(&scoped_finance, "platform_plan", "write"),
        Err(EngineError::Forbidden { .. })
    ));

    // Even PlatformAdmin cannot delegate `*:*` inside scoped platform_permissions!
    let illegal_wildcard = founder.with_platform_permissions(vec!["*:*".to_string()]);
    assert!(matches!(
        enforce_platform_admin(&illegal_wildcard, "platform_plan", "write"),
        Err(EngineError::Forbidden { .. })
    ));

    // MerchantMember / Storefront NEVER pass platform admin or escalate to platform*!
    let owner = RequestContext::try_new(
        shop.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id: shop.clone(),
            role_id: RoleId::new(),
            is_owner: true,
            permissions: vec!["order:*".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("owner");
    assert!(matches!(
        enforce_platform_admin(&owner, "platform_plan", "read"),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        validate_policy_permission_key("platform_plan", "read"),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        enforce_subset_privilege(&owner, &["platform_billing:write".to_string()]),
        Err(EngineError::Forbidden { .. })
    ));

    let webhook_ctx = RequestContext::try_new(
        shop,
        Actor::WebhookVerifier {
            shop_id: owner.shop_id.clone(),
            provider: "razorpay".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("webhook");
    assert!(enforce_permission(&webhook_ctx, "platform_subscription", "update").is_ok());
    assert!(enforce_permission(&webhook_ctx, "platform_payout", "update").is_ok());
}

#[test]
fn redacts_platform_secret_fields_and_emits_platform_domain_events() {
    let shop = ShopId::new();
    let storefront = Actor::PublishableStorefront {
        key_id: PublishableKeyId::new(),
        shop_id: shop.clone(),
        customer_id: None,
        sales_channel_id: None,
        origin: "https://shop.in".to_string(),
    };
    let mut payload = json!({
        "masked_instrument": "rah***@okicici",
        "pan_hmac": "deadbeef",
        "provider_sub_account_sealed": "enc:v2:abc",
        "webhook_secret_sealed": "enc:v2:xyz",
        "billing_client_secret_hmac": "abcd",
        "clone_recovery_token_hmac": "efgh",
        "platform_fee_minor": 1200
    });
    strip_restricted_fields(&storefront, &FieldFilterPolicy::default(), &[], &mut payload);
    assert_eq!(payload.get("masked_instrument").and_then(|v| v.as_str()), Some("rah***@okicici"));
    for secret_key in [
        "pan_hmac",
        "provider_sub_account_sealed",
        "webhook_secret_sealed",
        "billing_client_secret_hmac",
        "clone_recovery_token_hmac",
        "platform_fee_minor",
    ] {
        assert!(payload.get(secret_key).is_none(), "should redact {secret_key}");
    }

    let ev = DomainEvent::PlatformBilling {
        shop_id: shop.clone(),
        event: PlatformBillingEvent::CyclePaid {
            subscription_id: PlatformSubscriptionId::new(),
            cycle_id: PlatformCycleId::new(),
            amount_minor: Paise(99_900),
            currency: CurrencyCode::INR,
        },
    };
    assert_eq!(ev.shop_id(), &shop);
    assert_eq!(ev.event_name(), "platform_billing.cycle_paid");
}
