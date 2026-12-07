//! Security & anti-regression matrix closing all V1 IDOR, OAuth/guest hijack, PII leak,
//! protected-field escalation, multi-seller isolation, formula-safe CSV/XLSX & cross-tenant gaps.
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreateCompanyInput, CreateCustomerGroupInput, CreateCustomerInput, UpdateSelfProfileInput,
    UpsertCustomerInput,
};
use crate::test_sqlite::{
    auth_customer_ctx, guest_storefront_ctx, india_addr_in, owner_ctx, simple_customer_in,
    staff_no_pii_ctx, test_pii_keys, RealSqliteStore, RecordingEventSink,
};
use crate::CustomerService;
use futures::executor::block_on;
use storeos_kernel::types::{SellerId, ShopId};

#[test]
fn storefront_idor_protected_fields_pii_masking_marketplace_isolation_and_xlsx_security() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();
        let owner_a = owner_ctx(shop_a.clone());
        let staff_ro = staff_no_pii_ctx(shop_a.clone());
        let guest_a = guest_storefront_ctx(shop_a.clone());
        let owner_b = owner_ctx(shop_b.clone());
        let keys = test_pii_keys();
        let now = 1_700_300_000_000;
        CustomerService::apply_migrations(&store, now)
            .await
            .expect("mig");

        let mut cust_a_in = simple_customer_in(Some("secret@buyer.in"), Some("9988776655"), true);
        cust_a_in.first_name = Some("=CMD('calc')".to_string());
        cust_a_in.rto_risk_score = Some(88);
        cust_a_in.rto_risk_notes = Some("High COD refusal".to_string());
        cust_a_in.internal_note = Some("VIP escalation".to_string());
        let cust_a = CustomerService::create_customer(&store, &sink, &owner_a, &keys, cust_a_in, now)
            .await
            .expect("cust_a");

        let cust_b = CustomerService::create_customer(
            &store,
            &sink,
            &owner_a,
            &keys,
            simple_customer_in(Some("other@buyer.in"), None, true),
            now + 1,
        )
        .await
        .expect("cust_b");
        let guest_other = CustomerService::create_customer(
            &store,
            &sink,
            &owner_a,
            &keys,
            simple_customer_in(Some("other@buyer.in"), Some("9111222333"), false),
            now + 2,
        )
        .await
        .expect("guest_other");

        // 1. Storefront Guest (`customer_id: None`) CANNOT upsert customers or inject addresses!
        assert!(CustomerService::upsert_customer(
            &store,
            &sink,
            &guest_a,
            &keys,
            UpsertCustomerInput {
                email: Some("secret@buyer.in".to_string()),
                has_account: false,
                ..Default::default()
            },
            now + 3,
        )
        .await
        .is_err());
        assert!(CustomerService::upsert_customer_address(
            &store,
            &sink,
            &guest_a,
            &keys,
            &cust_a.id,
            india_addr_in("Spoof Address", "110001"),
            now + 3,
        )
        .await
        .is_err());

        // 2. Customer B CANNOT read Customer A's profile, add addresses, or merge Customer A's guest!
        let ctx_b = auth_customer_ctx(shop_a.clone(), cust_b.id.clone());
        assert!(CustomerService::retrieve_customer(&store, &ctx_b, &keys, &cust_a.id)
            .await
            .is_err());
        assert!(CustomerService::upsert_customer_address(
            &store,
            &sink,
            &ctx_b,
            &keys,
            &cust_a.id,
            india_addr_in("Hijack", "110001"),
            now + 4,
        )
        .await
        .is_err());
        let ctx_a = auth_customer_ctx(shop_a.clone(), cust_a.id.clone());
        assert!(CustomerService::merge_guest_into_customer(
            &store,
            &sink,
            &ctx_a,
            &keys,
            &guest_other.id,
            &cust_a.id,
            now + 5,
        )
        .await
        .is_err());

        // 3. Company IDOR blocked: non-member customer B CANNOT read company GSTIN or credit limits!
        let comp = CustomerService::create_company(
            &store,
            &sink,
            &owner_a,
            &keys,
            CreateCompanyInput {
                name: "B2B Corp".to_string(),
                credit_limit_minor: 500_000,
                ..Default::default()
            },
            now + 6,
        )
        .await
        .expect("comp");
        assert!(CustomerService::retrieve_company(&store, &ctx_b, &keys, &comp.id)
            .await
            .is_err());

        // 4. Customer A self-update preserves risk/internal fields and strips internal notes on storefront JSON
        let updated_self = CustomerService::update_self_profile(
            &store,
            &sink,
            &ctx_a,
            &keys,
            &cust_a.id,
            UpdateSelfProfileInput {
                expected_version: cust_a.version,
                first_name: Some(Some("=CMD('calc')".to_string())),
                preferred_locale: Some("hi-IN".to_string()),
                ..Default::default()
            },
            now + 7,
        )
        .await
        .expect("self update");
        assert_eq!(updated_self.preferred_locale, "hi-IN");
        assert!(updated_self.rto_risk_notes.is_none());
        assert!(updated_self.internal_note.is_none());
        let sf_json = CustomerService::to_filtered_json(&ctx_a, &updated_self).expect("sf json");
        assert!(!sf_json.to_string().contains("High COD refusal"));

        // 5. Read-only staff WITHOUT `customers_pii:read` sees masked email/phone ONLY + zero secrets!
        let ro_view = CustomerService::retrieve_customer(&store, &staff_ro, &keys, &cust_a.id)
            .await
            .expect("ro staff view");
        assert!(ro_view.email.is_none());
        assert!(ro_view.phone.is_none());
        assert_eq!(ro_view.email_masked.as_deref(), Some("s***@buyer.in"));
        assert_eq!(ro_view.phone_masked.as_deref(), Some("*********6655"));

        // 6. Marketplace seller isolation + system default group protection
        let seller_1 = SellerId::new();
        let seller_grp = CustomerService::create_customer_group(
            &store,
            &sink,
            &owner_a,
            CreateCustomerGroupInput {
                name: "Seller 1 VIP".to_string(),
                seller_id: Some(seller_1.clone()),
                ..Default::default()
            },
            now + 8,
        )
        .await
        .expect("seller grp");
        assert!(CustomerService::add_customers_to_group(
            &store,
            &sink,
            &owner_a,
            &seller_grp.id,
            vec![cust_a.id.clone()],
            Some(&seller_1),
            now + 9,
        )
        .await
        .is_err());

        let def_grp = CustomerService::create_customer_group(
            &store,
            &sink,
            &owner_a,
            CreateCustomerGroupInput {
                name: "Default Retail".to_string(),
                is_system_default: true,
                ..Default::default()
            },
            now + 10,
        )
        .await
        .expect("def grp");
        assert!(CustomerService::soft_delete_customer_group(&store, &sink, &owner_a, &def_grp.id, now + 11)
            .await
            .is_err());

        // 7. Formula-safe CSV & XLSX export + cross-tenant shop_b isolation
        let csv_ro = CustomerService::export_customers_csv(&staff_ro, std::slice::from_ref(&ro_view))
            .expect("csv ro");
        assert!(csv_ro.contains("'=CMD('calc')"));
        assert!(!csv_ro.contains("secret@buyer.in"));

        let xlsx_owner =
            CustomerService::export_customers_xlsx(&owner_a, std::slice::from_ref(&cust_a))
                .expect("xlsx owner");
        let xlsx_ro =
            CustomerService::export_customers_xlsx(&staff_ro, std::slice::from_ref(&ro_view))
                .expect("xlsx ro");
        assert!(xlsx_owner.starts_with(b"PK"));
        assert!(xlsx_ro.starts_with(b"PK"));
        assert!(CustomerService::retrieve_customer(&store, &owner_b, &keys, &cust_a.id)
            .await
            .is_err());

        let _ = CreateCustomerInput::default();

        // 8. SecretApiKey without PII permissions must NOT bypass PII or internal risk redaction
        let narrow_key = storeos_kernel::types::RequestContext::try_new(
            shop_a.clone(),
            storeos_kernel::types::Actor::SecretApiKey {
                key_id: storeos_kernel::types::ApiKeyId::new(),
                shop_id: shop_a.clone(),
                permissions: vec!["customer:read".to_string()],
            },
            storeos_kernel::types::CurrencyCode::INR,
            storeos_kernel::types::SubscriptionState::Active,
        )
        .expect("narrow key ctx");
        let narrow_view = CustomerService::retrieve_customer(&store, &narrow_key, &keys, &cust_a.id)
            .await
            .expect("narrow view");
        assert!(narrow_view.email.is_none());
        assert!(narrow_view.phone.is_none());
        assert!(narrow_view.pan_number.is_none());
        assert!(narrow_view.internal_note.is_none());

        // 9. Actor::Rider fails closed on plaintext customer PII, internal risk notes, and reads/writes
        let rider_actor = storeos_kernel::types::Actor::Rider {
            rider_id: storeos_kernel::types::RiderId::new(),
            shop_id: shop_a.clone(),
            user_id: None,
            permissions: vec!["customers_pii:read".to_string()],
        };
        assert!(!crate::pii_crypto::can_view_customer_pii(
            &rider_actor,
            Some(&cust_a.id)
        ));
        assert!(!crate::pii_crypto::can_view_internal_risk_and_notes(
            &rider_actor
        ));
        let rider_ctx = storeos_kernel::types::RequestContext::try_new(
            shop_a,
            rider_actor,
            storeos_kernel::types::CurrencyCode::INR,
            storeos_kernel::types::SubscriptionState::Active,
        )
        .expect("rider ctx");
        assert!(CustomerService::retrieve_customer(&store, &rider_ctx, &keys, &cust_a.id)
            .await
            .is_err());
    });
}
