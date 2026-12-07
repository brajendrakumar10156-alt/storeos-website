//! Real SQLite TDD tests for 3-Tier GMV Fee Precedence, Commission Superseding, Proportional
//! Floor Reversals, 194-O/LDC Atomic Restore on Failed Batch, Unresolved Lock, Standalone
//! Partner Receivable Isolation & SaaS Unit Economics (`capture_daily_revenue_snapshot`).
#![allow(clippy::expect_used)]

use crate::inputs::{
    CreatePayoutBatchInput, CreatePlatformPlanInput, RecordOrderFeeInput, RecordPayoutOutcomeInput,
    RegisterLdcInput, RegisterPlatformPartnerInput, ReverseOrderFeeInput,
    StartTenantSubscriptionInput, UpdateEntitlementOverridesInput, UpsertPlatformFeeRuleInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformFeeMode, PlatformFeeScope, PlatformLedgerStatus,
    PlatformPartnerKind, PlatformPayoutStatus,
};
use crate::repository_ledger::PlatformLedgerRepository;
use crate::repository_payouts::PlatformPayoutRepository;
use crate::service::PlatformBillingService;
use crate::test_sqlite::{bootstrap_all, founder_ctx};
use futures::executor::block_on;
use serde_json::Map;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, SecretString, ShopId};
use storeos_mod_common::BillingInterval;

fn test_keys() -> PlatformCryptoKeys {
    PlatformCryptoKeys {
        master_seal_key: SecretString::new("0123456789abcdef0123456789abcdef".to_string()),
        hmac_index_key: SecretString::new("fedcba9876543210fedcba9876543210".to_string()),
    }
}

#[test]
fn gmv_fee_precedence_superseding_reversals_194o_ldc_restore_and_mrr_snapshot_work() {
    let now = 1_778_000_000_000_i64; // May 2026 -> FY 26-27
    let (store, sink) = bootstrap_all(now);
    let shop = ShopId::new();
    let founder = founder_ctx(&shop);
    let keys = test_keys();

    // Create dynamic Annual plan ₹12,000/yr with 2% (`200` bps) base GMV fee
    let _p = block_on(PlatformBillingService::create_plan(
        &store,
        &sink,
        &founder,
        CreatePlatformPlanInput {
            plan_key: "enterprise_gmv".into(),
            display_name: "Enterprise GMV".into(),
            description: None,
            sort_order: Some(1),
            is_active: Some(true),
            is_public: Some(true),
            is_legacy_only: Some(false),
            billing_interval: BillingInterval::Year,
            interval_count: 1,
            follow_calendar_months: false,
            anchor_day_policy: None,
            custom_anchor_day: None,
            trial_days: Some(0),
            trial_requires_mandate: false,
            intro_price_minor: None,
            intro_cycles: None,
            grace_period_days: None,
            max_dunning_attempts: None,
            require_rbi_pre_debit: None,
            pre_debit_lead_hours: None,
            auto_debit_afa_limit_minor: None,
            default_currency: CurrencyCode::INR,
            price_minor: Paise(1_200_000),
            prices: BTreeMap::new(),
            sac_code: Some("998314".into()),
            gst_rate_bps: Some(1800),
            tax_inclusive: Some(false),
            platform_fee_mode: Some(PlatformFeeMode::PercentBps),
            platform_fee_bps: Some(200),
            platform_fee_flat_minor: None,
            platform_fee_min_minor: None,
            platform_fee_max_minor: None,
            platform_fee_tiers: Vec::new(),
            max_staff: Some(10),
            max_products: Some(-1),
            max_locations: Some(5),
            max_custom_domains: Some(2),
            max_webhooks: Some(10),
            b2_storage_quota_bytes: None,
            max_single_video_bytes: None,
            d1_storage_quota_bytes: None,
            d1_monthly_writes_limit: None,
            ai_monthly_builds_limit: Some(100),
            ai_monthly_tokens_limit: None,
            api_rpm_limit: None,
            api_monthly_requests_limit: None,
            emails_monthly_limit: None,
            feature_flags: BTreeMap::new(),
            custom_quotas: BTreeMap::new(),
            overage_rates: BTreeMap::new(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("plan");

    let started = block_on(PlatformBillingService::start_tenant_subscription(
        &store, None, &sink, &founder, &keys,
        StartTenantSubscriptionInput {
            shop_id: shop.clone(), plan_key: "enterprise_gmv".into(), plan_version: None, currency_code: None,
            override_contracted_price_minor: None, is_grandfathered: None, mandate_id: None, coupon_code: None,
            gst_treatment: None, buyer_country_code: Some("IN".into()), buyer_state_code: Some("27".into()),
            buyer_gstin: None, b2b_net_terms_days: Some(15), timezone: None, timezone_offset_secs: None,
            anchor_day_policy: None, custom_anchor_day: None, follow_calendar_months: None,
            domain_binding_host: None, verify_store_exists: false, idempotency_key: "ent-start-1".into(),
            metadata: Map::new(),
        },
        now,
    ))
    .expect("start");
    assert_eq!(started.subscription.plan_key, "enterprise_gmv");

    // Register dynamic standalone creator partner (80% creator share / 20% platform take)
    let partner = block_on(PlatformBillingService::register_platform_partner(
        &store, &sink, &founder, &keys,
        RegisterPlatformPartnerInput {
            shop_id: None, partner_kind: PlatformPartnerKind::Creator, slug: "creator_asha".into(),
            legal_name: "Asha Creations".into(), default_share_bps: 8_000, min_payout_minor: Some(Paise(1_000)),
            tds_section: Some("194O".into()), tds_rate_bps: Some(100), no_pan_tds_rate_bps: Some(500),
            pan_number: Some("ABCDE1234F".into()), raw_payout_account: Some("acct_bank_asha_secret_99".into()),
        },
        now,
    ))
    .expect("partner");
    assert_eq!(partner.default_share_bps, 8_000);
    assert_eq!(partner.platform_take_bps, 2_000);
    assert!(partner.pan_masked.is_some());

    // Raw PAN & payout account must NEVER be plaintext in DB
    let raw_p = block_on(store.query_one_opt(
        "SELECT pan_hmac, payout_account_sealed FROM platform_partners WHERE id = ?",
        vec![(&partner.id).into()],
    ))
    .expect("q")
    .expect("row");
    assert!(!raw_p
        .get("payout_account_sealed")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("acct_bank_asha_secret_99"));

    // Tier precedence test:
    // Step A: Override puts 150 bps; Step B: TENANT_GATEWAY rule puts 100 bps (wins!)
    let _ = block_on(PlatformBillingService::update_entitlement_overrides(
        &store,
        &sink,
        &founder,
        UpdateEntitlementOverridesInput {
            shop_id: shop.clone(),
            override_gmv_fee_bps: Some(Some(150)),
            ..Default::default()
        },
        now + 5,
    ))
    .expect("ov");

    let e_ov = block_on(PlatformBillingService::record_order_platform_fee(
        &store,
        &sink,
        &founder,
        RecordOrderFeeInput {
            shop_id: shop.clone(),
            order_id: "ord_1".to_string(),
            gateway_id: Some("razorpay".to_string()),
            partner_id: Some(partner.id.clone()),
            entry_kind: Some("ORDER_FEE".to_string()),
            currency_code: CurrencyCode::INR,
            item_subtotal_minor: Paise(500_000), // ₹5,000 -> 150 bps = 7_500 paise (₹75)
            tax_minor: Paise(90_000),
            shipping_minor: Paise::ZERO,
            platform_promo_discount_minor: Paise::ZERO,
            qty: 1,
            fx_rate_bps: None,
            partner_share_bps_override: None,
            idempotency_key: "ord_1:v1".to_string(),
        },
        now + 10,
    ))
    .expect("order fee override");
    assert_eq!(e_ov.platform_fee_minor, 7_500);
    assert_eq!(e_ov.partner_share_minor, 400_000); // 80% of ₹5,000

    // Add TENANT_GATEWAY rule (100 bps = 1%) & re-post ord_1 with new idempotency_key -> SUPERSEDES v1!
    let _rule = block_on(PlatformBillingService::upsert_fee_rule(
        &store,
        &sink,
        &founder,
        UpsertPlatformFeeRuleInput {
            scope_kind: PlatformFeeScope::TenantGateway,
            shop_id: Some(shop.clone()),
            plan_key: None,
            gateway_id: Some("razorpay".to_string()),
            priority: 10,
            fee_mode: PlatformFeeMode::PercentBps,
            fee_bps: 100,
            flat_minor: Paise::ZERO,
            min_fee_minor: None,
            max_fee_minor: None,
            tiers: Vec::new(),
            currency_code: CurrencyCode::INR,
            basis_include_tax: false,
            basis_include_shipping: false,
            promo_bearer: None,
            fee_gst_rate_bps: 0,
        },
        now + 15,
    ))
    .expect("rule");

    let e_rule = block_on(PlatformBillingService::record_order_platform_fee(
        &store,
        &sink,
        &founder,
        RecordOrderFeeInput {
            shop_id: shop.clone(),
            order_id: "ord_1".to_string(),
            gateway_id: Some("razorpay".to_string()),
            partner_id: Some(partner.id.clone()),
            entry_kind: Some("ORDER_FEE".to_string()),
            currency_code: CurrencyCode::INR,
            item_subtotal_minor: Paise(500_000), // 100 bps = 5_000 paise!
            tax_minor: Paise(90_000),
            shipping_minor: Paise::ZERO,
            platform_promo_discount_minor: Paise::ZERO,
            qty: 1,
            fx_rate_bps: None,
            partner_share_bps_override: None,
            idempotency_key: "ord_1:v2".to_string(),
        },
        now + 20,
    ))
    .expect("rule wins + supersedes v1");
    assert_eq!(e_rule.platform_fee_minor, 5_000);
    let old_e = block_on(PlatformLedgerRepository::find_fee_entry_by_idem(&store, "ord_1:v1"))
        .expect("q")
        .expect("old");
    assert_eq!(old_e.status, PlatformLedgerStatus::Superseded);

    // Partial refund 25% (`125_000` of `500_000`) -> reverses -1_250 fee & -100_000 partner share!
    let rev = block_on(PlatformBillingService::reverse_order_fee_on_refund(
        &store,
        &sink,
        &founder,
        ReverseOrderFeeInput {
            shop_id: shop.clone(),
            order_id: "ord_1".to_string(),
            refund_id: "ref_1".to_string(),
            refund_amount_minor: Paise(125_000),
            order_gross_minor: Paise(500_000),
            idempotency_key: "rev_1".to_string(),
        },
        now + 30,
    ))
    .expect("reversal");
    assert_eq!(rev.platform_fee_minor, -1_250);
    assert_eq!(rev.partner_share_minor, -100_000);

    // Register partial LDC (limit ₹1,000 = `100_000` paise @ 0.1% `10` bps for net payout ₹3,000)
    let ldc = block_on(PlatformBillingService::register_ldc(
        &store,
        &sink,
        &founder,
        RegisterLdcInput {
            partner_id: partner.id.clone(),
            fy_label: "26-27".to_string(),
            certificate_no: "LDC9988".to_string(),
            tds_section: "194O".to_string(),
            concessional_rate_bps: 10,
            limit_minor: Paise(100_000),
            valid_from_ms: now - 1_000_000,
            valid_until_ms: now + 10_000_000_000,
        },
        now + 35,
    ))
    .expect("ldc");

    // Net pending partner share = 400_000 - 100_000 = 300_000 paise (₹3,000)
    // TDS = ₹1,000 * 0.1% (100p) + ₹2,000 * 1% (2_000p) = 2_100 paise; LDC utilized = 100_000p
    let batch1 = block_on(PlatformBillingService::create_payout_batch(
        &store,
        &sink,
        &founder,
        CreatePayoutBatchInput {
            partner_id: partner.id.clone(),
            currency_code: CurrencyCode::INR,
            fy_cumulative_paid_before_minor: Paise(60_000_000), // already above threshold
            apply_min_threshold: true,
            deduct_fee_tax: false,
            idempotency_key: "batch_1".to_string(),
        },
        now + 40,
    ))
    .expect("batch1");
    assert_eq!(batch1.gross_share_minor, Paise(300_000));
    assert_eq!(batch1.tds_minor, Paise(2_100));
    assert_eq!(batch1.net_payout_minor, Paise(297_900));
    assert_eq!(batch1.ldc_utilized_minor, Paise(100_000));

    // Move to Unresolved -> blocks new batch creation (`PAYOUT_BATCH_UNRESOLVED`)!
    let unres = block_on(PlatformBillingService::record_payout_outcome(
        &store,
        &sink,
        &founder,
        RecordPayoutOutcomeInput {
            batch_id: batch1.id.clone(),
            expected_version: batch1.version,
            outcome: PlatformPayoutStatus::Unresolved,
            provider_payout_ref: Some("pout_x".into()),
            utr_reference: None,
            error_message: Some("Bank timeout; status unknown".into()),
        },
        now + 50,
    ))
    .expect("unresolved");
    assert_eq!(unres.status, PlatformPayoutStatus::Unresolved);
    assert!(matches!(
        block_on(PlatformBillingService::create_payout_batch(
            &store,
            &sink,
            &founder,
            CreatePayoutBatchInput {
                partner_id: partner.id.clone(),
                currency_code: CurrencyCode::INR,
                fy_cumulative_paid_before_minor: Paise(60_000_000),
                apply_min_threshold: false,
                deduct_fee_tax: false,
                idempotency_key: "batch_blocked".to_string(),
            },
            now + 55,
        )),
        Err(EngineError::Conflict { .. })
    ));

    // Unresolved -> Failed: MUST restore `ldc.utilized_minor == 0` AND free ledger entries to `PENDING`!
    let failed = block_on(PlatformBillingService::record_payout_outcome(
        &store,
        &sink,
        &founder,
        RecordPayoutOutcomeInput {
            batch_id: unres.id.clone(),
            expected_version: unres.version,
            outcome: PlatformPayoutStatus::Failed,
            provider_payout_ref: Some("pout_x".into()),
            utr_reference: None,
            error_message: Some("Confirmed bank bounce".into()),
        },
        now + 60,
    ))
    .expect("failed restores ldc");
    assert_eq!(failed.status, PlatformPayoutStatus::Failed);
    let ldc_after = block_on(PlatformPayoutRepository::find_ldc_by_id(&store, &ldc.id))
        .expect("q")
        .expect("ldc");
    assert_eq!(ldc_after.utilized_minor, Paise::ZERO);

    // Re-batch & settle Paid cleanly!
    let batch2 = block_on(PlatformBillingService::create_payout_batch(
        &store,
        &sink,
        &founder,
        CreatePayoutBatchInput {
            partner_id: partner.id.clone(),
            currency_code: CurrencyCode::INR,
            fy_cumulative_paid_before_minor: Paise(60_000_000),
            apply_min_threshold: true,
            deduct_fee_tax: false,
            idempotency_key: "batch_2".to_string(),
        },
        now + 70,
    ))
    .expect("batch2");
    let paid = block_on(PlatformBillingService::record_payout_outcome(
        &store,
        &sink,
        &founder,
        RecordPayoutOutcomeInput {
            batch_id: batch2.id,
            expected_version: batch2.version,
            outcome: PlatformPayoutStatus::Paid,
            provider_payout_ref: Some("pout_ok".into()),
            utr_reference: Some("UTR123456".into()),
            error_message: None,
        },
        now + 80,
    ))
    .expect("paid");
    assert_eq!(paid.status, PlatformPayoutStatus::Paid);

    // Post-payout refund exceeding pending balance creates standalone partner receivable deficit!
    let _post_rev = block_on(PlatformBillingService::reverse_order_fee_on_refund(
        &store,
        &sink,
        &founder,
        ReverseOrderFeeInput {
            shop_id: shop.clone(),
            order_id: "ord_1".to_string(),
            refund_id: "ref_2".to_string(),
            refund_amount_minor: Paise(375_000),
            order_gross_minor: Paise(500_000),
            idempotency_key: "rev_2".to_string(),
        },
        now + 90,
    ))
    .expect("post payout clawback");
    let deficit_batch = block_on(PlatformBillingService::create_payout_batch(
        &store,
        &sink,
        &founder,
        CreatePayoutBatchInput {
            partner_id: partner.id.clone(),
            currency_code: CurrencyCode::INR,
            fy_cumulative_paid_before_minor: Paise(60_300_000),
            apply_min_threshold: false,
            deduct_fee_tax: false,
            idempotency_key: "batch_deficit".to_string(),
        },
        now + 100,
    ))
    .expect("standalone receivable carried");
    assert_eq!(deficit_batch.net_payout_minor, Paise::ZERO);
    assert!(deficit_batch.receivable_carried_minor.0 > 0);
    let p_after = block_on(PlatformLedgerRepository::find_partner_by_id(&store, &partner.id))
        .expect("q")
        .expect("p");
    assert_eq!(
        p_after.receivable_balance_minor,
        deficit_batch.receivable_carried_minor
    );

    // SaaS Unit Economics snapshot normalizes ₹12,000/yr -> ₹1,000 MRR (`100_000` paise)!
    let snap = block_on(PlatformBillingService::capture_daily_revenue_snapshot(
        &store,
        &sink,
        &founder,
        CurrencyCode::INR,
        now + 110,
    ))
    .expect("snapshot");
    assert_eq!(snap.active_paid_tenants, 1);
    assert_eq!(snap.mrr_minor, Paise(100_000));
    assert_eq!(snap.arr_minor, Paise(1_200_000));
    assert_eq!(snap.tds_withheld_minor, Paise(2_100));
}
