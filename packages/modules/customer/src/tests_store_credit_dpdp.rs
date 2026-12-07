//! Double-entry Store Credit Wallet (`Allocate | Authorize | Capture | Release`),
//! immutable DPDP Consent ledger, structured GDPR export, and Right-to-Erasure anonymization.
#![allow(clippy::expect_used)]

use crate::inputs::{AdjustStoreCreditInput, RecordConsentInput};
use crate::models::{ConsentPurpose, CustomerStatus, StoreCreditTxKind};
use crate::test_sqlite::{
    auth_customer_ctx, guest_storefront_ctx, india_addr_in, owner_ctx, simple_customer_in,
    test_pii_keys, RealSqliteStore, RecordingEventSink,
};
use crate::CustomerService;
use futures::executor::block_on;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{CurrencyCode, ShopId};

#[test]
fn double_entry_store_credit_dpdp_consents_and_gdpr_erasure_preserve_audit_bounds() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let keys = test_pii_keys();
        let now = 1_700_200_000_000;
        CustomerService::apply_migrations(&store, now)
            .await
            .expect("mig");

        let cust = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("dpdp@example.in"), Some("9812345678"), true),
            now,
        )
        .await
        .expect("cust");
        CustomerService::upsert_customer_address(
            &store,
            &sink,
            &ctx,
            &keys,
            &cust.id,
            india_addr_in("12 Park Street", "700016"),
            now + 1,
        )
        .await
        .expect("addr");

        // Double-entry Store Credit: Allocate 500 -> Authorize 200 -> Over-authorize 400 fails -> Capture 200
        let alloc = CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Allocate,
                amount_minor: 50_000,
                reference_id: Some("WELCOME".to_string()),
                reason: "Welcome bonus".to_string(),
                expires_at_ms: None,
            },
            now + 2,
        )
        .await
        .expect("alloc");
        assert_eq!(alloc.available_minor, 50_000);

        let auth = CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Authorize,
                amount_minor: 20_000,
                reference_id: Some("ORD-9".to_string()),
                reason: "Checkout hold".to_string(),
                expires_at_ms: None,
            },
            now + 3,
        )
        .await
        .expect("auth");
        assert_eq!(auth.available_minor, 30_000);

        assert!(CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Authorize,
                amount_minor: 35_000,
                reference_id: None,
                reason: "Double spend".to_string(),
                expires_at_ms: None,
            },
            now + 4,
        )
        .await
        .is_err());

        let captured = CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Capture,
                amount_minor: 20_000,
                reference_id: Some("ORD-9".to_string()),
                reason: "Order paid".to_string(),
                expires_at_ms: None,
            },
            now + 5,
        )
        .await
        .expect("capture");
        assert_eq!(captured.balance_minor, 30_000);
        assert_eq!(captured.authorized_minor, 0);

        // DPDP Immutable Consent History: grant then withdraw retains BOTH audit rows!
        let sf_self = auth_customer_ctx(shop.clone(), cust.id.clone());
        CustomerService::record_dpdp_consent(
            &store,
            &sink,
            &sf_self,
            &keys,
            RecordConsentInput {
                customer_id: cust.id.clone(),
                purpose: ConsentPurpose::MarketingWhatsapp,
                granted: true,
                policy_version: "v2.0".to_string(),
                policy_snapshot_hash: "sha256:abc".to_string(),
                raw_ip: Some("203.0.113.42".to_string()),
                user_agent_summary: Some("Chrome/IN".to_string()),
            },
            now + 6,
        )
        .await
        .expect("grant consent");
        CustomerService::record_dpdp_consent(
            &store,
            &sink,
            &sf_self,
            &keys,
            RecordConsentInput {
                customer_id: cust.id.clone(),
                purpose: ConsentPurpose::MarketingWhatsapp,
                granted: false,
                policy_version: "v2.0".to_string(),
                policy_snapshot_hash: "sha256:abc".to_string(),
                raw_ip: Some("203.0.113.42".to_string()),
                user_agent_summary: Some("Chrome/IN".to_string()),
            },
            now + 7,
        )
        .await
        .expect("withdraw consent");
        assert_eq!(
            CustomerService::list_consents(&store, &ctx, &cust.id)
                .await
                .expect("consents")
                .len(),
            2
        );

        // GDPR Data Export + Right-to-Erasure anonymization
        let export = CustomerService::export_customer_gdpr_bundle(&store, &sf_self, &keys, &cust.id, now + 8)
            .await
            .expect("gdpr export");
        assert_eq!(export.customer.email.as_deref(), Some("dpdp@example.in"));
        assert_eq!(export.consents.len(), 2);

        CustomerService::anonymize_customer_erasure(&store, &sink, &sf_self, &cust.id, now + 9)
            .await
            .expect("erasure");
        assert!(CustomerService::retrieve_customer(&store, &ctx, &keys, &cust.id)
            .await
            .is_err());

        // Restoring an irreversibly erased GDPR customer is strictly forbidden!
        assert!(CustomerService::restore_customer(&store, &sink, &ctx, &keys, &cust.id, now + 10)
            .await
            .is_err());
        let deleted_view = CustomerService::list_customers(
            &store,
            &ctx,
            &keys,
            &crate::inputs::CustomerFilter {
                ids: vec![cust.id.clone()],
                with_deleted: true,
                ..Default::default()
            },
        )
        .await
        .expect("list erased");
        let erased = deleted_view.items.first().expect("erased row");
        assert_eq!(erased.status, CustomerStatus::Redacted);
        let revoked_check = erased.email.is_none();
        assert!(revoked_check);

        // Expired store credit wallet cannot be newly authorized or debited
        let cust2 = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("exp@example.in"), Some("9899999999"), true),
            now + 20,
        )
        .await
        .expect("cust2");
        CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust2.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Allocate,
                amount_minor: 10_000,
                reference_id: None,
                reason: "Promo".to_string(),
                expires_at_ms: Some(now + 100),
            },
            now + 21,
        )
        .await
        .expect("alloc exp");
        let exp_err = CustomerService::adjust_store_credit(
            &store,
            &sink,
            &ctx,
            AdjustStoreCreditInput {
                customer_id: cust2.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Authorize,
                amount_minor: 5_000,
                reference_id: None,
                reason: "Late use".to_string(),
                expires_at_ms: None,
            },
            now + 200,
        )
        .await
        .expect_err("expired credit must fail");
        assert!(matches!(
            exp_err,
            storeos_kernel::types::EngineError::Validation {
                code: "STORE_CREDIT_EXPIRED",
                ..
            }
        ));

        // Atomic StoreCredit stmt composition + loyalty summary sync helper
        let (_acct_id, mut sc_stmts, _mut_ev, _new_bal) =
            CustomerService::build_store_credit_stmts(
                &store,
                &ctx,
                &AdjustStoreCreditInput {
                    customer_id: cust2.id.clone(),
                    currency_code: CurrencyCode::INR,
                    tx_kind: StoreCreditTxKind::Allocate,
                    amount_minor: 25_000,
                    reference_id: Some("gc_claim_1".to_string()),
                    reason: "Gift card claim".to_string(),
                    expires_at_ms: None,
                },
                now + 300,
            )
            .await
            .expect("build store credit stmts");
        sc_stmts.push(CustomerService::build_sync_loyalty_summary_stmt(
            &shop,
            &cust2.id,
            Some("GOLD"),
            1_250,
            now + 300,
        ));
        store
            .exec_batch_atomic(sc_stmts)
            .await
            .expect("atomic compose store credit + loyalty summary");

        let updated_cust2 =
            CustomerService::retrieve_customer(&store, &ctx, &keys, &cust2.id)
                .await
                .expect("read updated cust2");
        assert_eq!(updated_cust2.loyalty_tier.as_deref(), Some("GOLD"));
        assert_eq!(updated_cust2.loyalty_points, 1_250);

        // Security: build_store_credit_stmts rejects guest, other-customer & storefront debit
        let guest = guest_storefront_ctx(shop.clone());
        let g_err = CustomerService::build_store_credit_stmts(
            &store,
            &guest,
            &AdjustStoreCreditInput {
                customer_id: cust2.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Credit,
                amount_minor: 1_000,
                reference_id: None,
                reason: "Unauth".to_string(),
                expires_at_ms: None,
            },
            now + 305,
        )
        .await
        .expect_err("guest must be forbidden from build_store_credit_stmts");
        assert!(matches!(g_err, storeos_kernel::types::EngineError::Forbidden { .. }));

        let other = auth_customer_ctx(shop.clone(), cust.id.clone());
        let o_err = CustomerService::build_store_credit_stmts(
            &store,
            &other,
            &AdjustStoreCreditInput {
                customer_id: cust2.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Credit,
                amount_minor: 1_000,
                reference_id: None,
                reason: "Cross customer".to_string(),
                expires_at_ms: None,
            },
            now + 306,
        )
        .await
        .expect_err("cross-customer claim must be forbidden");
        assert!(matches!(o_err, storeos_kernel::types::EngineError::Forbidden { .. }));

        let self_sf = auth_customer_ctx(shop.clone(), cust2.id.clone());
        let debit_err = CustomerService::build_store_credit_stmts(
            &store,
            &self_sf,
            &AdjustStoreCreditInput {
                customer_id: cust2.id.clone(),
                currency_code: CurrencyCode::INR,
                tx_kind: StoreCreditTxKind::Debit,
                amount_minor: 1_000,
                reference_id: None,
                reason: "Self debit".to_string(),
                expires_at_ms: None,
            },
            now + 307,
        )
        .await
        .expect_err("storefront debit must be forbidden");
        assert!(matches!(debit_err, storeos_kernel::types::EngineError::Forbidden { .. }));
    });
}
