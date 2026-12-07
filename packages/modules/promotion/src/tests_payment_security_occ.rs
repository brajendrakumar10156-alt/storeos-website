//! TDD test suite for Task 8: Promotion/Campaign OCC CRUD, CSPRNG code batches (`<= 80` D1 chunks),
//! single-use hold/anti-theft vs multi-use concurrent access, and formula-safe `.xlsx` export.
#![allow(clippy::expect_used)]

use crate::code_batch_ops::CodeBatchOps;
use crate::crud_campaigns::{CampaignCrudOps, UpdateCampaignInput};
use crate::crud_promotions::PromotionCrudOps;
use crate::export_xlsx::{export_promotions_ledger_xlsx, sanitize_export_cell};
use crate::migrations::apply_migrations;
use crate::models::{
    BudgetType, CalcKind, CostBearer, ExclusiveScope, GstDiscountMode,
    PaymentOfferMismatchPolicy, PickerMode, PromoBitmask, PromoCodeStatus, PromoStatus, PromoType,
    PromotionLane, SelectionStrategy, StackingMode, TargetSelection, TargetType,
};
use crate::models_inputs::PromoExportRow;
use crate::models_requests::{
    CreateApplicationMethodInput, CreateCampaignRequest, CreateCodeBatchRequest,
    CreatePromotionFullRequest, UpsertBudgetRequest,
};
use crate::test_sqlite::{owner_ctx, storefront_ctx, RecordingEventSink, SqliteTestStore};
use futures::executor::block_on;
use serde_json::Value;
use std::cell::Cell;
use std::collections::HashSet;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore};
use storeos_kernel::types::{
    Actor, BoxLocal, CurrencyCode, EngineError, RoleId, SecretString, ShopId, SubscriptionState,
    UserId,
};
use storeos_kernel::types::RequestContext;

struct ChunkSpyStore {
    inner: SqliteTestStore,
    max_batch_stmts: Cell<usize>,
    batch_calls: Cell<usize>,
}

impl ChunkSpyStore {
    fn new() -> Self {
        Self {
            inner: SqliteTestStore::new(),
            max_batch_stmts: Cell::new(0),
            batch_calls: Cell::new(0),
        }
    }
}

impl SqlStore for ChunkSpyStore {
    fn query_all<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<storeos_kernel::db::SqlValue>,
    ) -> BoxLocal<'a, SqlQueryResult> {
        self.inner.query_all(sql, params)
    }

    fn query_one_opt<'a>(
        &'a self,
        sql: &'a str,
        params: Vec<storeos_kernel::db::SqlValue>,
    ) -> BoxLocal<'a, Option<serde_json::Map<String, Value>>> {
        self.inner.query_one_opt(sql, params)
    }

    fn exec_batch_atomic<'a>(&'a self, stmts: Vec<SqlStmt>) -> BoxLocal<'a, Vec<SqlQueryResult>> {
        let len = stmts.len();
        if len > self.max_batch_stmts.get() {
            self.max_batch_stmts.set(len);
        }
        self.batch_calls.set(self.batch_calls.get() + 1);
        self.inner.exec_batch_atomic(stmts)
    }

    fn current_bookmark(&self) -> Option<String> {
        self.inner.current_bookmark()
    }
}

fn support_ctx(shop_id: ShopId) -> RequestContext {
    RequestContext::try_new(
        shop_id.clone(),
        Actor::MerchantMember {
            user_id: UserId::new(),
            shop_id,
            role_id: RoleId::new(),
            is_owner: false,
            permissions: vec!["order:read".to_string()],
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    )
    .expect("support ctx")
}

fn base_create_promo_req(code: &str, campaign_id: Option<storeos_kernel::types::CampaignId>) -> CreatePromotionFullRequest {
    CreatePromotionFullRequest {
        seller_id: None,
        campaign_id,
        code: Some(code.to_string()),
        promo_type: PromoType::Standard,
        status: Some(PromoStatus::Active),
        is_automatic: false,
        is_tax_inclusive: false,
        gst_discount_mode: GstDiscountMode::PreSupplySec153a,
        lane: PromotionLane::OrderBasket,
        stacking_mode: StackingMode::Stackable,
        exclusive_scope: ExclusiveScope::MerchandiseLanes1To3,
        selection_strategy: SelectionStrategy::BestCustomerValue,
        priority: 10,
        prevent_combination: false,
        exclusion_ids: Vec::new(),
        bitmask: PromoBitmask::empty(),
        allow_fx_conversion: false,
        allow_buy_item_as_target: false,
        usage_limit: Some(500),
        per_customer_limit: Some(1),
        per_card_alias_limit: None,
        only_for_staff: false,
        skip_on_sale_items: false,
        stack_with_catalog_promos: true,
        skip_on_b2b_negotiated: false,
        block_quotes_and_rfp: true,
        payment_offer_mismatch_policy: PaymentOfferMismatchPolicy::RejectPayment,
        cost_bearer: CostBearer::Seller,
        shared_platform_bps: 0,
        generate_shareable_path: true,
        channel_ids: Vec::new(),
        country_codes: Vec::new(),
        currency_codes: Vec::new(),
        customer_group_ids: Vec::new(),
        customer_ids: Vec::new(),
        localized_labels: Value::Null,
        schedules: Vec::new(),
        starts_at_ms: None,
        ends_at_ms: None,
        rule_ast: None,
        app_method: Some(CreateApplicationMethodInput {
            calc_kind: CalcKind::Percentage,
            target_type: TargetType::Order,
            allocation: None,
            target_selection: TargetSelection::MostExpensiveFirst,
            value_minor: 0,
            rate_bps: 1500,
            max_discount_minor: None,
            currency_code: Some("INR".to_string()),
            apply_every_nth: None,
            apply_to_quantity: None,
            max_quantity: None,
            buy_rules_min_quantity: None,
            first_item_value: 0,
            additional_item_value: 0,
            threshold_minor: 0,
            gift_variant_id: None,
            gift_qty: 0,
            free_shipping_override: false,
            picker_mode: PickerMode::Horizontal,
            margin_kind: None,
            margin_value: 0,
            metadata: Value::Null,
        }),
        rules: Vec::new(),
        set_groups: Vec::new(),
        tier_slabs: Vec::new(),
        metadata: Value::Null,
    }
}

#[test]
fn csprng_code_batch_generates_unique_codes_seals_and_reduces_chunks_to_80() {
    let store = ChunkSpyStore::new();
    block_on(apply_migrations(&store, 100)).expect("mig");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let master = SecretString::new("0123456789abcdef0123456789abcdef");

    let (camp, _) = block_on(CampaignCrudOps::create_campaign(
        &store,
        &sink,
        &owner,
        CreateCampaignRequest {
            seller_id: None,
            name: "Diwali Sale".to_string(),
            description: None,
            campaign_identifier: "DIWALI_26".to_string(),
            restore_budget_on_return: false,
            starts_at_ms: None,
            ends_at_ms: None,
            budget: Some(UpsertBudgetRequest {
                budget_type: BudgetType::Usage,
                currency_code: None,
                allow_fx_conversion: false,
                attribute_key: None,
                limit_minor: Some(500),
                limit_per_attr_minor: None,
            }),
            metadata: Value::Null,
        },
        1_000,
    ))
    .expect("create camp");

    // Verify stale OCC update fails cleanly
    let stale_err = block_on(CampaignCrudOps::update_campaign_occ(
        &store,
        &sink,
        &owner,
        &camp.id,
        UpdateCampaignInput {
            name: Some("Updated".to_string()),
            description: None,
            restore_budget_on_return: None,
            starts_at_ms: None,
            ends_at_ms: None,
            expected_version: 99,
        },
        1_100,
    ));
    assert!(matches!(stale_err, Err(EngineError::Conflict { .. })));

    let promo = block_on(PromotionCrudOps::create_promotion_full(
        &store,
        &sink,
        &owner,
        base_create_promo_req("FLASHVIP", Some(camp.id)),
        b"pepper-key",
        1_200,
    ))
    .expect("create promo");
    assert_eq!(promo.promotion.shareable_path.as_deref(), Some("/discount/FLASHVIP"));

    store.max_batch_stmts.set(0);
    let batch = block_on(CodeBatchOps::generate_code_batch(
        &store,
        &sink,
        &owner,
        CreateCodeBatchRequest {
            promotion_id: promo.promotion.id,
            pattern: "DIW-%s%s%d%d".to_string(),
            requested_count: 165,
            per_code_usage_limit: 1,
            hold_ttl_ms: 60_000,
        },
        b"pepper-key",
        &master,
        2_000,
    ))
    .expect("batch gen");

    assert!(store.max_batch_stmts.get() <= 80);
    assert_eq!(batch.generated_count, 165);

    // Non-manager staff and storefront blocked from unsealed export!
    assert!(matches!(
        block_on(CodeBatchOps::export_batch_codes_unsealed(
            &store,
            &support_ctx(shop.clone()),
            &batch.id,
            &master,
            100,
            0,
        )),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(matches!(
        block_on(CodeBatchOps::export_batch_codes_unsealed(
            &store,
            &storefront_ctx(shop, None),
            &batch.id,
            &master,
            100,
            0,
        )),
        Err(EngineError::Forbidden { .. })
    ));

    let p1 = block_on(CodeBatchOps::export_batch_codes_unsealed(
        &store, &owner, &batch.id, &master, 100, 0,
    ))
    .expect("p1");
    let p2 = block_on(CodeBatchOps::export_batch_codes_unsealed(
        &store, &owner, &batch.id, &master, 100, 100,
    ))
    .expect("p2");
    let mut uniq = HashSet::new();
    for (_, raw) in p1.into_iter().chain(p2) {
        assert!(raw.starts_with("DIW-"));
        assert_eq!(raw.len(), 8);
        uniq.insert(raw);
    }
    assert_eq!(uniq.len(), 165);
}

#[test]
fn single_use_unexpired_held_code_blocks_theft_until_expiry_while_multi_use_allows_concurrent_carts() {
    let store = SqliteTestStore::new();
    block_on(apply_migrations(&store, 100)).expect("mig");
    let sink = RecordingEventSink::default();
    let shop = ShopId::new();
    let owner = owner_ctx(shop.clone());
    let sf = storefront_ctx(shop, None);
    let master = SecretString::new("0123456789abcdef0123456789abcdef");

    let promo = block_on(PromotionCrudOps::create_promotion_full(
        &store,
        &sink,
        &owner,
        base_create_promo_req("VIPMASTER", None),
        b"pep",
        500,
    ))
    .expect("promo");

    let single_batch = block_on(CodeBatchOps::generate_code_batch(
        &store,
        &sink,
        &owner,
        CreateCodeBatchRequest {
            promotion_id: promo.promotion.id.clone(),
            pattern: "ONE-%s%s%d%d".to_string(),
            requested_count: 1,
            per_code_usage_limit: 1,
            hold_ttl_ms: 60_000,
        },
        b"pep",
        &master,
        600,
    ))
    .expect("single batch");
    let single_raw = block_on(CodeBatchOps::export_batch_codes_unsealed(
        &store, &owner, &single_batch.id, &master, 10, 0,
    ))
    .expect("exp")
    .pop()
    .expect("one")
    .1;

    // Cart A holds at t=1_000 (expires 61_000). Cart B cannot steal at t=30_000!
    let held_a = block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &promo.promotion.id, &single_raw, "cart_A", 60_000, b"pep", 1_000,
    ))
    .expect("hold A");
    assert_eq!(held_a.status, PromoCodeStatus::Held);
    assert_eq!(held_a.held_cart_id.as_deref(), Some("cart_A"));

    let steal_err = block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &promo.promotion.id, &single_raw, "cart_B", 60_000, b"pep", 30_000,
    ));
    assert!(matches!(steal_err, Err(EngineError::Conflict { .. } | EngineError::Validation { .. })));

    // After expiry (t=61_001), Cart B cleanly reclaims!
    let reclaimed = block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &promo.promotion.id, &single_raw, "cart_B", 60_000, b"pep", 61_001,
    ))
    .expect("reclaim B");
    assert_eq!(reclaimed.held_cart_id.as_deref(), Some("cart_B"));

    // Multi-use batch code (limit=5) allows concurrent carts cleanly without blocking!
    let multi_batch = block_on(CodeBatchOps::generate_code_batch(
        &store,
        &sink,
        &owner,
        CreateCodeBatchRequest {
            promotion_id: promo.promotion.id.clone(),
            pattern: "MULTI-%s%s%d%d".to_string(),
            requested_count: 1,
            per_code_usage_limit: 5,
            hold_ttl_ms: 60_000,
        },
        b"pep",
        &master,
        700,
    ))
    .expect("multi batch");
    let multi_raw = block_on(CodeBatchOps::export_batch_codes_unsealed(
        &store, &owner, &multi_batch.id, &master, 10, 0,
    ))
    .expect("exp2")
    .pop()
    .expect("m1")
    .1;

    block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &promo.promotion.id, &multi_raw, "cart_1", 60_000, b"pep", 2_000,
    ))
    .expect("m hold 1");
    block_on(CodeBatchOps::hold_batch_code_for_cart(
        &store, &sink, &sf, &promo.promotion.id, &multi_raw, "cart_2", 60_000, b"pep", 2_100,
    ))
    .expect("m hold 2 concurrently");
}

#[test]
fn xlsx_export_strips_excel_formula_injection_and_produces_valid_zip() {
    assert_eq!(sanitize_export_cell("=SUM(A1)"), "'=SUM(A1)");
    assert_eq!(sanitize_export_cell("+cmd|' /C calc'!A0"), "'+cmd|' /C calc'!A0");
    assert_eq!(sanitize_export_cell("-1+1"), "'-1+1");
    assert_eq!(sanitize_export_cell("@SUM(1,1)"), "'@SUM(1,1)");
    assert_eq!(sanitize_export_cell("\t=1"), "'\t=1");
    assert_eq!(sanitize_export_cell("\r+2"), "'\r+2");
    assert_eq!(sanitize_export_cell("DIWALI20"), "DIWALI20");

    let rows = vec![PromoExportRow {
        promotion_code: "=CMD|' /C calc'!A0".to_string(),
        promo_type: "STANDARD".to_string(),
        status: "ACTIVE".to_string(),
        usage_limit: Some(100),
        used_count: 12,
        gst_mode: "PRE_SUPPLY_SEC_15_3_A".to_string(),
        total_discount_minor: 15_000,
        batch_id: None,
    }];
    let xlsx = export_promotions_ledger_xlsx("Promo Ledger", &rows).expect("xlsx bytes");
    assert!(xlsx.starts_with(b"PK\x03\x04"));
    assert!(xlsx.len() > 1_000);
}
