//! Encrypted PII + blind-index lookups, guest+account dual email tier + soft-delete re-signup,
//! non-destructive OAuth upserts, India courier & ISO addresses, 3-state defaults, snapshot immutability,
//! auto-promote default on delete, and atomic guest-to-registered customer merge.
#![allow(clippy::expect_used)]

use crate::inputs::{CustomerFilter, UpsertAddressInput, UpsertCustomerInput};
use crate::models::AddressKind;
use crate::test_sqlite::{
    auth_customer_ctx, india_addr_in, owner_ctx, simple_customer_in, test_pii_keys,
    RealSqliteStore, RecordingEventSink,
};
use crate::CustomerService;
use futures::executor::block_on;
use storeos_kernel::types::ShopId;

#[test]
fn encrypted_pii_blind_index_dual_email_tiers_and_non_destructive_oauth_upsert() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let keys = test_pii_keys();
        let now = 1_700_000_000_000;
        CustomerService::apply_migrations(&store, now)
            .await
            .expect("mig");

        // 1. One guest (`has_account=false`) AND one registered account (`has_account=true`) may share the same email
        let guest = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("priya@example.in"), Some("9876543210"), false),
            now,
        )
        .await
        .expect("guest");

        let acct = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("priya@example.in"), Some("9876543210"), true),
            now + 1,
        )
        .await
        .expect("acct");
        assert_ne!(guest.id, acct.id);
        assert_eq!(acct.email.as_deref(), Some("priya@example.in"));
        assert_eq!(acct.phone.as_deref(), Some("+919876543210"));

        // Verify SQLite never stores raw plaintext email in `email_sealed` / `email_masked`
        let (masked, sealed) = store.raw_email_column_is_sealed(&acct.id);
        assert_eq!(masked.as_deref(), Some("p***@example.in"));
        assert!(sealed
            .as_deref()
            .is_some_and(|s| s.starts_with("v2:") && !s.contains("priya")));

        // 2. Blind-index search finds both records accurately without plaintext SQL columns
        let found = CustomerService::list_customers(
            &store,
            &ctx,
            &keys,
            &CustomerFilter {
                email_query: Some("PRIYA@example.in".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("search");
        assert_eq!(found.count, 2);

        // 3. Phone-OTP-only customer (email = None) creates cleanly
        let otp_cust = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(None, Some("9811122233"), true),
            now + 2,
        )
        .await
        .expect("otp customer");
        assert!(otp_cust.email.is_none());
        assert_eq!(otp_cust.phone.as_deref(), Some("+919811122233"));

        // 4. Non-destructive OAuth upsert preserves existing phone & last_name when omitted!
        let upserted = CustomerService::upsert_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            UpsertCustomerInput {
                email: Some("priya@example.in".to_string()),
                phone: None,
                first_name: Some("Priya".to_string()),
                last_name: None,
                company_name: None,
                has_account: true,
                ..Default::default()
            },
            now + 5,
        )
        .await
        .expect("oauth upsert");
        assert_eq!(upserted.id, acct.id);
        assert_eq!(upserted.phone.as_deref(), Some("+919876543210"));
        assert_eq!(upserted.last_name.as_deref(), Some("Sharma"));

        // 5. Soft-delete cascades + allows fresh re-creation with the same email + tier!
        CustomerService::soft_delete_customer_occ(&store, &sink, &ctx, &acct.id, upserted.version, now + 10)
            .await
            .expect("soft delete");
        assert_eq!(store.count_active_rows("customers", &shop), 2); // guest + otp remain active
        let recreated = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("priya@example.in"), None, true),
            now + 11,
        )
        .await
        .expect("recreate after soft delete");
        assert_ne!(recreated.id, acct.id);
    });
}

#[test]
fn unified_address_immutability_auto_promote_default_and_guest_merge() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let keys = test_pii_keys();
        let now = 1_700_050_000_000;
        CustomerService::apply_migrations(&store, now)
            .await
            .expect("mig");

        let guest = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("buyer@example.in"), Some("9898989898"), false),
            now,
        )
        .await
        .expect("guest");

        // Create locked India snapshot address + regular second address
        let mut locked_in = india_addr_in("Flat 402 MG Road", "110001");
        locked_in.is_locked_snapshot = true;
        let addr1 = CustomerService::upsert_customer_address(
            &store, &sink, &ctx, &keys, &guest.id, locked_in, now + 1,
        )
        .await
        .expect("addr1");
        assert!(addr1.is_default_shipping);
        assert!(addr1.is_default_billing);
        assert_eq!(addr1.gst_state_code.as_deref(), Some("07"));
        assert!(!addr1.is_vague_landmark);

        let mut intl_in = UpsertAddressInput {
            address_kind: AddressKind::International,
            line_1: "221B Baker St".to_string(),
            city: Some("London".to_string()),
            postal_code: Some("NW1 6XE".to_string()),
            country_code: Some("GB".to_string()),
            is_default_shipping: Some(true),
            is_default_billing: Some(false),
            ..Default::default()
        };
        intl_in.label = Some("UK Office".to_string());
        let addr2 = CustomerService::upsert_customer_address(
            &store, &sink, &ctx, &keys, &guest.id, intl_in, now + 2,
        )
        .await
        .expect("addr2");
        assert!(addr2.is_default_shipping);
        assert!(!addr2.is_default_billing);

        // Editing locked snapshot `addr1` clones into a fresh editable row preserving original snapshot
        let mut edit_locked = india_addr_in("Flat 405 MG Road", "110001");
        edit_locked.id = Some(addr1.id.clone());
        edit_locked.expected_version = Some(addr1.version);
        let cloned = CustomerService::upsert_customer_address(
            &store, &sink, &ctx, &keys, &guest.id, edit_locked, now + 3,
        )
        .await
        .expect("cloned snapshot");
        assert_ne!(cloned.id, addr1.id);
        assert!(!cloned.is_locked_snapshot);
        assert!(cloned.is_default_billing);

        // Deleting default shipping `addr2` auto-promotes remaining editable address `cloned`!
        CustomerService::delete_customer_address(
            &store,
            &sink,
            &ctx,
            &guest.id,
            &addr2.id,
            Some(addr2.version),
            now + 4,
        )
        .await
        .expect("delete addr2");
        let after_del = CustomerService::list_customer_addresses(&store, &ctx, &keys, &guest.id)
            .await
            .expect("list addrs");
        let promoted = after_del.iter().find(|a| a.id == cloned.id).expect("cloned remains");
        assert!(promoted.is_default_shipping);

        // Create registered account with same verified email and perform atomic guest->account self-merge
        let acct = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("buyer@example.in"), None, true),
            now + 5,
        )
        .await
        .expect("acct");
        let sf_self = auth_customer_ctx(shop.clone(), acct.id.clone());
        CustomerService::merge_guest_into_customer(
            &store,
            &sink,
            &sf_self,
            &keys,
            &guest.id,
            &acct.id,
            now + 6,
        )
        .await
        .expect("self merge");

        let merged_addrs =
            CustomerService::list_customer_addresses(&store, &sf_self, &keys, &acct.id)
                .await
                .expect("merged addrs");
        assert_eq!(merged_addrs.len(), 2);
        assert!(CustomerService::retrieve_customer(&store, &ctx, &keys, &guest.id)
            .await
            .is_err());
    });
}
