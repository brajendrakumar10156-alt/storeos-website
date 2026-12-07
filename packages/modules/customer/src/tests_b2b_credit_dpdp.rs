//! B2B Company hierarchy cycle guard, India GSTIN Mod-36 + PAN consistency,
//! buyer/approver credit enforcement, overdue & single-order bounds, and ledgered repayment.
#![allow(clippy::expect_used)]

use crate::inputs::{
    AddCompanyMemberInput, AuthorizeB2bCreditInput, CreateCompanyInput, RepayB2bCreditInput,
    UpdateCompanyInput,
};
use crate::models::{CompanyRole, GstCategory};
use crate::test_sqlite::{
    auth_customer_ctx, owner_ctx, simple_customer_in, test_pii_keys, RealSqliteStore,
    RecordingEventSink,
};
use crate::CustomerService;
use futures::executor::block_on;
use storeos_kernel::types::{EngineError, ShopId};

#[test]
fn b2b_gstin_pan_cycle_guard_credit_limits_approval_and_ledgered_repayment() {
    block_on(async {
        let store = RealSqliteStore::new();
        let sink = RecordingEventSink::default();
        let shop = ShopId::new();
        let ctx = owner_ctx(shop.clone());
        let keys = test_pii_keys();
        let now = 1_700_100_000_000;
        CustomerService::apply_migrations(&store, now)
            .await
            .expect("mig");

        // Invalid PAN mismatch against GSTIN[2..12] is rejected
        let bad_pan = CustomerService::create_company(
            &store,
            &sink,
            &ctx,
            &keys,
            CreateCompanyInput {
                name: "Bad Tax Co".to_string(),
                gstin: Some("29ABCDE1234F1ZW".to_string()),
                gst_category: GstCategory::RegisteredRegular,
                pan_number: Some("ZZZZZ9999Z".to_string()),
                ..Default::default()
            },
            now,
        )
        .await;
        assert!(matches!(
            bad_pan,
            Err(EngineError::Validation { code: "GSTIN_PAN_MISMATCH", .. })
        ));

        let parent = CustomerService::create_company(
            &store,
            &sink,
            &ctx,
            &keys,
            CreateCompanyInput {
                name: "Bharat Holdings Pvt Ltd".to_string(),
                gstin: Some("29ABCDE1234F1ZW".to_string()),
                gst_category: GstCategory::RegisteredRegular,
                credit_limit_minor: 1_000_000,
                overdue_threshold_minor: 200_000,
                approval_threshold_minor: Some(300_000),
                ..Default::default()
            },
            now + 1,
        )
        .await
        .expect("parent co");
        assert_eq!(parent.pan_number.as_deref(), Some("ABCDE1234F"));
        assert_eq!(parent.gst_state_code.as_deref(), Some("29"));

        let child = CustomerService::create_company(
            &store,
            &sink,
            &ctx,
            &keys,
            CreateCompanyInput {
                parent_company_id: Some(parent.id.clone()),
                name: "Bharat Retail Branch".to_string(),
                gst_category: GstCategory::Unregistered,
                credit_limit_minor: 500_000,
                ..Default::default()
            },
            now + 2,
        )
        .await
        .expect("child co");

        // Parent hierarchy cycle check forbids setting parent's parent to child!
        let cycle = CustomerService::update_company_occ(
            &store,
            &sink,
            &ctx,
            &keys,
            UpdateCompanyInput {
                company_id: parent.id.clone(),
                expected_version: parent.version,
                parent_company_id: Some(Some(child.id.clone())),
                name: None,
                gstin: None,
                gst_category: None,
                pan_number: None,
                tax_exempt: None,
                tax_code: None,
                payment_terms_days: None,
                credit_limit_minor: None,
                overdue_threshold_minor: None,
                overdue_balance_minor: None,
                approval_threshold_minor: None,
                bypass_credit_check: None,
                status: None,
                sales_rep_user_id: None,
                metadata: None,
            },
            now + 3,
        )
        .await;
        assert!(matches!(
            cycle,
            Err(EngineError::Validation { code: "COMPANY_PARENT_CYCLE", .. })
        ));

        // Add Buyer (single limit 4000.00) and Approver
        let buyer = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("buyer@bharat.in"), None, true),
            now + 4,
        )
        .await
        .expect("buyer");
        let approver = CustomerService::create_customer(
            &store,
            &sink,
            &ctx,
            &keys,
            simple_customer_in(Some("cfo@bharat.in"), None, true),
            now + 5,
        )
        .await
        .expect("approver");
        CustomerService::add_company_member(
            &store,
            &sink,
            &ctx,
            AddCompanyMemberInput {
                company_id: parent.id.clone(),
                customer_id: buyer.id.clone(),
                role: CompanyRole::Buyer,
                single_order_limit_minor: Some(400_000),
                is_active: true,
            },
            now + 6,
        )
        .await
        .expect("buyer member");
        CustomerService::add_company_member(
            &store,
            &sink,
            &ctx,
            AddCompanyMemberInput {
                company_id: parent.id.clone(),
                customer_id: approver.id.clone(),
                role: CompanyRole::Approver,
                single_order_limit_minor: None,
                is_active: true,
            },
            now + 7,
        )
        .await
        .expect("approver member");

        // Buyer ordering 3500.00 (> approval threshold 3000.00) returns escalation required
        let esc = CustomerService::authorize_b2b_order_credit(
            &store,
            &sink,
            &auth_customer_ctx(shop.clone(), buyer.id.clone()),
            AuthorizeB2bCreditInput {
                company_id: parent.id.clone(),
                customer_id: buyer.id.clone(),
                amount_minor: 350_000,
                reference_id: Some("ORD-101".to_string()),
                controller_override: false,
            },
            now + 8,
        )
        .await
        .expect("escalation");
        assert!(!esc.approved);
        assert!(esc.requires_approver_escalation);

        // Approver reserves 3500.00 successfully -> credit ledger updated + repayment rejects overpayment
        let ok = CustomerService::authorize_b2b_order_credit(
            &store,
            &sink,
            &auth_customer_ctx(shop.clone(), approver.id.clone()),
            AuthorizeB2bCreditInput {
                company_id: parent.id.clone(),
                customer_id: approver.id.clone(),
                amount_minor: 350_000,
                reference_id: Some("ORD-101".to_string()),
                controller_override: false,
            },
            now + 9,
        )
        .await
        .expect("approver auth");
        assert!(ok.approved);
        assert_eq!(ok.remaining_credit_minor, 650_000);

        let comp_after = CustomerService::retrieve_company(&store, &ctx, &keys, &parent.id)
            .await
            .expect("comp");
        assert!(CustomerService::repay_company_credit(
            &store,
            &sink,
            &ctx,
            &keys,
            RepayB2bCreditInput {
                company_id: parent.id.clone(),
                expected_version: comp_after.version,
                amount_minor: 900_000,
                reference_id: None,
                note: None,
            },
            now + 10,
        )
        .await
        .is_err());

        let repaid = CustomerService::repay_company_credit(
            &store,
            &sink,
            &ctx,
            &keys,
            RepayB2bCreditInput {
                company_id: parent.id.clone(),
                expected_version: comp_after.version,
                amount_minor: 200_000,
                reference_id: Some("UTR-001".to_string()),
                note: Some("NEFT part payment".to_string()),
            },
            now + 11,
        )
        .await
        .expect("repay");
        assert_eq!(repaid.used_credit_minor, 150_000);
        assert_eq!(
            CustomerService::list_company_credit_ledger(&store, &ctx, &parent.id)
                .await
                .expect("ledger")
                .len(),
            3
        );

        // Storefront actor CANNOT pass controller_override = true to bypass limits
        let sf_override = CustomerService::authorize_b2b_order_credit(
            &store,
            &sink,
            &auth_customer_ctx(shop, approver.id.clone()),
            AuthorizeB2bCreditInput {
                company_id: parent.id.clone(),
                customer_id: approver.id.clone(),
                amount_minor: 100_000,
                reference_id: Some("ORD-BYPASS".to_string()),
                controller_override: true,
            },
            now + 12,
        )
        .await;
        assert!(matches!(sf_override, Err(EngineError::Forbidden { .. })));

        // Stale OCC version on repayment fails Conflict and leaves ledger untouched
        let stale_repay = CustomerService::repay_company_credit(
            &store,
            &sink,
            &ctx,
            &keys,
            RepayB2bCreditInput {
                company_id: parent.id.clone(),
                expected_version: repaid.version - 1,
                amount_minor: 10_000,
                reference_id: None,
                note: None,
            },
            now + 13,
        )
        .await;
        assert!(matches!(stale_repay, Err(EngineError::Conflict { .. })));
        assert_eq!(
            CustomerService::list_company_credit_ledger(&store, &ctx, &parent.id)
                .await
                .expect("ledger unchanged")
                .len(),
            3
        );
    });
}
