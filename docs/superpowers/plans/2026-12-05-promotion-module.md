# StoreOS V2 `promotion` (`storeos-promotion`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the 100% admin-configurable, Cloudflare Workers + D1 safe `packages/modules/promotion` (`storeos-promotion`) crate delivering full Medusa parity synthesized with multi-platform rules, bundles, slabs, payment offers, India GST Sec 15(3), marketplace attribution, and V1 parity.

**Architecture:** Pre-filtered SQLite/D1 queries fetch candidate active promotions into a pure-Rust, `wasm32`-safe 5-lane evaluation pipeline (`LineCatalog -> BundleSetBuyGet -> OrderBasket -> Shipping -> PaymentOffer`) with speculative `Exclusive` comparison, dynamic subtotal re-testing, `0`-benefit pruning, exact `rust_decimal` + `LargestRemainder` rounding, and atomic single-batch D1 claims (`CASE WHEN changes() = 1` / duplicate-PK OCC rollback guards). Every business policy (`is_tax_inclusive`, `gst_discount_mode`, `exclusive_scope`, `selection_strategy`, `allow_fx_conversion`, `restore_budget_on_return`, `payment_offer_mismatch_policy`) is controlled dynamically by merchant/admin configuration per campaign or promotion.

**Tech Stack:** Rust 1.91 (edition 2024), `#![forbid(unsafe_code)]`, `wasm32-unknown-unknown`, Cloudflare D1/SQLite (`SqlStore` / `rusqlite` dev-tests), `bitflags 2.13.2`, `chrono 0.4.45` (`default-features = false, features = ["alloc"]`), `rust_decimal 1.43.0`, `thiserror 2.0.21`, `hmac 0.12.1`, `sha2 0.10.9`, `constant_time_eq 0.6.2`, `subtle 2.6.1`, `zeroize 1.9.0`, `getrandom 0.2.17` (`js`), `indexmap 2.14.2`, `itertools 0.14.0`, `strum 0.28.0`, `rust_xlsxwriter 0.104.0`, `ulid 3.0.0`.

**Spec:** [2026-12-05-promotion-module-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-05-promotion-module-design.md)

## Global Constraints

- **Workspace Policy (`AGENTS.md`):** Before coding each task's engine/service logic, inspect the corresponding small (`<= 100` lines) slice across the 16 reference repos as listed per task so zero parity details or edge cases are missed.
- **File & Module Discipline:** Zero `mod.rs` files anywhere in the workspace; every `.rs` file strictly `<= 450` lines; `#![forbid(unsafe_code)]` at crate root; zero competitor platform brand names anywhere under `packages/`.
- **Safety & Lints (`Cargo.toml` `[workspace.lints]`):** Zero `.unwrap()`, `.expect()`, or `panic!()` in non-test production code; zero `slice[i]` indexing anywhere; no `unused_qualifications` or `large_futures`.
- **Cloudflare Workers & D1 Limits:** `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` must compile cleanly; zero OS wall-clock syscalls (`chrono` uses passed `eval_time_ms`); D1 SQL batches `<= 90` bind params per statement and `<= 100` statements per `.batch()`; all money values integer minor units (`|v| <= D1_MAX_SAFE_INT`); multi-statement atomic OCC batches use `CASE WHEN changes() = 1` on `NOT NULL` inserts or duplicate-PK `SELECT ... WHERE changes() = 0` rollback guards + `rows_affected` assertions.
- **Offline Build & Test Standard:** All Cargo commands run with `--offline` (`cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`).

## Review Focus

- **Customer identity & guest spoof/claim asymmetry:** Anonymous `Cart` preview of `FIRST_ORDER` or `per_customer_limit` promos must return a non-fatal hint without leaking customer/HMAC data, whereas atomic checkout `claim_promotions_for_checkout` must fail closed (`Validation`) when both `customer_id` and `customer_identity_hmac` are absent (pinned in Task 9).
- **India MRP tax-inclusive vs ex-GST `HsnGstRateDiscount` drift:** Under `is_tax_inclusive == true`, proportional GST stripping across heterogeneous HSN rates (0%, 5%, 12%, 18%, 28%) via `rust_decimal` + `LargestRemainder` must produce `sum(HsnGstRateDiscount.discount_minor) + extracted_gst_minor == payable_discount_minor` without ever exceeding taxable line value (pinned in Task 7 & Task 10).
- **Single-use `HELD` coupon anti-theft vs multi-use batch codes:** Applying an unexpired `usage_limit == 1` code on Cart A (`held_until_ms > now_ms`) must block Cart B from stealing it until expiry, while `usage_limit > 1` batch codes skip single-cart locks and rely strictly on atomic counter bounds at claim time (pinned in Task 8 & Task 9).
- **Multi-seller `Across` isolation & split-checkout `order_group_id` dedup:** A seller-scoped promotion (`seller_id = Some(S1)`) evaluated on a multi-seller cart must filter eligible items to `S1` BEFORE `Across` / `BuyGet` allocation, and split checkouts sharing `order_group_id` must claim/revert global budgets once while attributing exact `seller_shares_json` per seller sub-order (pinned in Task 6, Task 7 & Task 9).
- **Speculative `Exclusive` L1–L3 rollback vs L4 Shipping / L5 PaymentOffer preservation:** When a `MerchandiseLanes1To3` Exclusive promotion beats combined L1–L3 stackables (or wins by `Priority`), earlier L1/L2 promo adjustments roll back cleanly while L4 Free Shipping & L5 PaymentOffer remain eligible unless `GlobalSitewide`, and any `0`-benefit promotion is pruned before redemption/usage tracking (pinned in Task 6).

---

### Task 1: Workspace Wiring, Typed IDs, RBAC, Common Links & D1 Migrations

**Files:**
- Modify: `C:\Users\satya\Documents\storeos-v2\Cargo.toml:37-105`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\types\ids.rs:285-296`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\rbac.rs:45-87,365-390,498-525`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\modules\rbac\src\presets.rs:51-66`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\schema.rs:345-360`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\Cargo.toml`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\lib.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\errors.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\migrations.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\migrations_secondary.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\test_sqlite.rs`

**Interfaces:**
- Produces:
  - Kernel IDs: `CampaignId`, `CampaignBudgetId`, `CampaignBudgetUsageId`, `PromotionId`, `PromotionAppMethodId`, `PromotionRuleId`, `PromotionSetGroupId`, `PromotionTierSlabId`, `PromotionCodeBatchId`, `PromotionCodeId`, `PromotionRedemptionId`, `PaymentOfferQuoteId`, `RedemptionReversalId`, `StrategyRuleId`.
  - `PromotionModuleError` (`#[derive(Debug, thiserror::Error)]`) implementing `From<PromotionModuleError> for EngineError`.
  - `migrations::MODULE_KEY: &str = "promotion"`, `migrations::SCHEMA_VERSION: u32 = 1`, `migrations::DDL_STATEMENTS: &[&str]` (combined primary + secondary tables), `migrations::apply_migrations(store: &dyn SqlStore) -> Result<(), EngineError>`.
  - `test_sqlite::SqliteTestStore` + `test_sqlite::RaceSqlStore` (injects configurable OCC conflict / batch race abort on matching SQL statements).

- [ ] **Step 1: Add workspace dependencies and `storeos-promotion` crate entry**
  Update `C:\Users\satya\Documents\storeos-v2\Cargo.toml` (`members` + `[workspace.dependencies]` including `storeos-promotion`, `bitflags = "2.13.2"`, `chrono = { version = "0.4.45", default-features = false, features = ["alloc"] }`, `constant_time_eq = "0.6.2"`, `indexmap = "2.14.2"`, `itertools = "0.14.0"`, `strum = { version = "0.28.0", features = ["derive"] }`, `thiserror = "2.0.21"`) and create `packages/modules/promotion/Cargo.toml` using `[lints] workspace = true` and zero-cycle runtime deps.

- [ ] **Step 2: Extend `kernel` IDs, RBAC, `FieldFilterPolicy`, `rbac` presets, and `common` schema links**
  1. Append all 14 typed IDs to `define_typed_ids!` in `ids.rs`.
  2. In `kernel/src/rbac.rs`: add `"promotion_rule"`, `"promotion_code"`, `"promotion_redemption"`, `"payment_offer_quote"`, `"strategy_rule"` to `CORE_POLICY_RESOURCES`; allow `("store_promotion", "read")` for `Actor::PublishableStorefront` (both customer & guest); add `"code_hmac"`, `"code_sealed"`, `"customer_identity_hmac"`, `"card_alias_hmac"`, `"instrument_fingerprint_hmac"`, `"quote_hmac"` to `FieldFilterPolicy::default().public_hidden_fields`.
  3. Add matching manager wildcard permissions to `StaffRolePreset::Manager` in `packages/modules/rbac/src/presets.rs`.
  4. Register the 19 foreign-key edges in `register_core_module_links` (`packages/modules/common/src/schema.rs`).

- [ ] **Step 3: Write the failing tests for migrations, kernel RBAC, and `RaceSqlStore`**
  In `packages/modules/promotion/src/migrations.rs` inline tests + `test_sqlite.rs` (temporarily before full DDL):
  - `schema_links_and_migrations_enforce_constraints_and_idempotency`: applies `apply_migrations` twice on fresh `SqliteTestStore`, asserts all 16 SQL tables (`campaigns`, `campaign_budgets`, `campaign_budget_usages`, `promotions`, `promotion_application_methods`, `promotion_rules`, `promotion_rule_values`, `promotion_set_groups`, `promotion_tier_slabs`, `promotion_code_batches`, `promotion_codes`, `promotion_redemptions`, `promotion_redemption_reversals`, `payment_offer_quotes`, `catalog_materialized_discounts`, `store_strategy_rules`) exist via `sqlite_master` AND `CHECK (shared_platform_bps <= 10000)` / `CHECK (used_minor >= 0)` reject invalid inserts.
  - `rbac_redacts_promo_secrets_and_permits_storefront_read`: verifies `enforce_permission` passes `store_promotion:read` for guest/customer storefront actors and `strip_restricted_fields` removes `code_hmac`, `code_sealed`, `customer_identity_hmac`, `card_alias_hmac`, `quote_hmac`.

- [ ] **Step 4: Run tests to verify failure, then implement `errors.rs`, `migrations.rs`, `migrations_secondary.rs`, `test_sqlite.rs`, and `lib.rs`**
  - Run: `cargo test -p storeos-promotion --offline` -> Expected: FAIL (missing modules/tables).
  - Split DDL cleanly across `migrations.rs` (tables 1–8 + `apply_migrations`) and `migrations_secondary.rs` (tables 9–16 + secondary indexes) so both stay well under `400` lines.
  - Run: `cargo test --workspace --offline` and `cargo build -p storeos-promotion --lib --target wasm32-unknown-unknown --offline`.
  - Expected: PASS across all workspace crates (`135+` + new tests) & clean `wasm32` build.

---

### Task 2: Admin-Configurable Models, V1/V2 Bitmask Flags, AST Schemas & Validators

**Files:**
- Reference inspect (`<= 100` lines each): `re stotre os/crates/core-wasm/src/promo_bitmask.rs`, `medusa/packages/modules/promotion/src/models/*`, `shopware/.../PromotionEntity.php`, `erpnext/.../pricing_rule.json`.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\models.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\models_rules.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\models_inputs.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\models_eval.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\validators.rs`

**Interfaces:**
- Produces:
  - `PromoBitmask` (`bitflags! { pub struct PromoBitmask: u32 { PREPAID_ONLY = 1<<0; FIRST_ORDER = 1<<1; EXCLUDE_SALE = 1<<2; STACKABLE = 1<<3; EXCLUSIVE = 1<<4; BEST_IN_LANE = 1<<5; MIN_MARGIN_GUARD = 1<<6; STACK_WITH_CATALOG = 1<<7; } }`).
  - Admin-configurable enums (`#[derive(EnumString, Display)]` via `strum`): `PromoType`, `PromoStatus`, `GstDiscountMode` (`PreSupplySec153a`, `PostSupplyCash153b`), `PromotionLane`, `StackingMode`, `ExclusiveScope` (`None`, `SameLaneOnly`, `MerchandiseLanes1To3`, `GlobalSitewide`), `SelectionStrategy` (`BestCustomerValue`, `Priority`), `CalcKind`, `TargetType`, `AllocationKind`, `TargetSelection`, `PickerMode`, `CostBearer`, `PaymentOfferMismatchPolicy`, `BudgetType`, `DocumentKind`, `StrategyRuleKind`.
  - Composable AST types in `models_rules.rs`: `RuleAstNode` (`All(Vec<RuleAstNode>)`, `Any(Vec<RuleAstNode>)`, `Xor(Vec<RuleAstNode>)`, `Not(Box<RuleAstNode>)`, `MatchAllLineItems { min_should_match: usize, predicate: Box<RuleAstNode> }`, `FilterGoods { filter: LineFilterSpec, aggregate: FilterAggregate, op: RuleOp, target: i64 }`, `Predicate(RulePredicate)`), `PromotionSetGroupDto`, `PromotionTierSlabDto`, `StoreStrategyRuleRecord`.
  - Context/Output structs (`models_inputs.rs` / `models_eval.rs`): `PromotionEvalContext`, `PromotionLineInput`, `PromotionShippingInput`, `PromotionPaymentInput`, `PromotionEvalResult`, `AppliedPromotionBreakdown`, `LineDiscountDelta`, `GiftLineRecommendation`, `SellerShareAllocation`, `HsnGstDiscountShare` (`to_tax_hsn_discount()` convertible cleanly to `(hsn_code, gst_rate_ppm, discount_minor)`), `RejectionDiagnostic`, `PreviewEligibilityHint`.
  - Validators in `validators.rs`: `normalize_coupon_code`, `hmac_code_hex`, `verify_code_hmac_ct` (uses `constant_time_eq`), `hmac_identity_hex`, `validate_code_pattern` (checks complexity `>= 0.5`), `mask_code_display`, `validate_bps`, `validate_safe_minor`, `validate_non_empty_json_object`.

- [ ] **Step 1: Write failing validator & bitmask tests inside `validators.rs`**
  - `bitmask_preserves_v1_bits_and_validators_enforce_bounds_and_complexity`: verifies bits `1<<0..1<<4` match exact V1 constants, pattern `"VIP-%d%d"` vs `"VIP-%s%s-%d%d%d%d"` complexity rejection/acceptance, tenant-scoped HMAC constant-time verification succeeds & rejects cross-shop HMAC, and `D1_MAX_SAFE_INT` / `shared_platform_bps > 10000` validation fails cleanly.

- [ ] **Step 2: Run test to verify failure, then implement `models*.rs` and `validators.rs`**
  - Run: `cargo test -p storeos-promotion --offline bitmask_preserves` -> Expected: FAIL.
  - Implement cleanly keeping each file `< 380` lines (`use strum::{Display, EnumString};`, zero hand-written verbose match boilerplate where `strum` fits cleanly).
  - Run: `cargo test -p storeos-promotion --offline` -> Expected: PASS.

---

### Task 3: SQL Decoders & Bounded D1 Repositories (`repository*.rs`)

**Files:**
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\decoders.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\decoders_rules.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\repository.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\repository_codes.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\repository_quotes.rs`

**Interfaces:**
- Consumes: `models*`, `validators`, `storeos_mod_common::{row_str, row_i64, row_bool, row_opt_str, row_opt_i64, safe_json_from_str}` and `SqlStore`.
- Produces:
  - `PromotionRepository`: bounded candidate loading (`list_active_candidates_for_eval` in `<= 80`-ID chunks loading matching rules, app methods, set groups, tier slabs, campaign budgets in `<= 6` queries with ZERO N+1 loops), `get_campaign_with_budget`, `get_promotion_aggregate`, `list_active_strategy_rules`, `list_materialized_discounts`.
  - `CodeRepository`: `find_batch_code_by_hmac`, `list_batch_codes_paginated`, `find_redemption_by_deduction_key`, `list_customer_redemption_count`.
  - `QuoteRepository`: `find_active_quote_by_id`, `find_latest_cart_quote`.

- [ ] **Step 1: Write failing repository roundtrip & 80-param chunk test (`repository_roundtrips_16_tables_with_chunked_80_param_queries`)**
  Seeds a shop with 120 promotions (`> 80` chunk boundary!), campaign + budget, rules, set groups, tier slabs, batch codes, strategy rule, payment quote, and materialized discount; asserts `list_active_candidates_for_eval` loads all active aggregates cleanly respecting `<= 80` SQL bind chunks and multi-tenant isolation (`shop_id_b` sees 0 rows).

- [ ] **Step 2: Run test to verify failure, implement `decoders*.rs` + `repository*.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline repository_roundtrips` -> Expected: FAIL, then PASS after implementation.

---

### Task 4: Composable Rule AST, Temporal `chrono` Rules, Customer Metrics, Payment Offers & `StrategyRuleSet` Bridge

**Files:**
- Reference inspect (`<= 100` lines each): `shopware/.../Rule/*`, `oro/.../Promotion*`, `hyperswitch` offer/BIN filters, `ownpay` UPI filters, `storeos-v2/packages/core/kernel/src/extensions/strategy_rules.rs`.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\engine_rules.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\engine_strategy.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_rules_ast.rs`

**Interfaces:**
- Consumes: `models*`, `storeos_kernel::extensions::strategy_rules::{DeclarativeStrategyRule, StrategyRuleSet, StrategyCondition, StrategyAction}`, `chrono::{DateTime, Datelike, Timelike}`.
- Produces:
  - `evaluate_promotion_eligibility(ctx: &PromotionEvalContext, agg: &PromotionAggregate, running_subtotal_minor: i64, remaining_lines: &[WorkingLine]) -> RuleEvalOutcome` (evaluates Quote/RFP hard guard, customer eligibility — guest preview soft hint vs customer group/lifetime spend/`NthOrder`/win-back, payment BIN `6..9` / network / issuer / UPI `app_name` & `@vpa` & `UpiSource` / EMI / server-derived `is_prepaid`, `RuleAstNode` recursive boolean tree including `Xor` exact-1 & `MatchAllLineItems` & `FilterGoods`, `VisitPathMatches`, and `chrono` explicit-`eval_time_ms` + `timezone_offset_secs` weekday & overnight `from > to` time ranges).
  - `evaluate_post_promo_strategy_rules(req_ctx: &RequestContext, cart_post_promo_subtotal: i64, base_cart: &CartSnapshot, rto_risk_score: u8, db_rules: &[StoreStrategyRuleRecord], payment_opts: &mut Vec<PaymentOptionView>, rates: &mut Vec<CourierRateView>) -> Vec<ValidationIssue>`.

- [ ] **Step 1: Write failing tests in `src/tests_rules_ast.rs`**
  - `ast_boolean_xor_not_match_all_and_filter_goods`
  - `temporal_chrono_weekday_and_overnight_time_wraparound_uses_eval_timestamp`
  - `payment_bin_6_to_9_upi_vpa_source_and_emi_rules_ignore_client_bools`
  - `customer_nth_order_lifetime_spend_winback_and_b2b_quote_block`
  - `post_promo_strategy_rules_use_discounted_subtotal_for_cod_and_courier`

- [ ] **Step 2: Run tests to verify failure, implement `engine_rules.rs` + `engine_strategy.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline tests_rules_ast` -> Expected: FAIL, then PASS.

---

### Task 5: `BuyXGetY`, `PromotionSetGroup` (`Horizontal`/`Vertical`), Recursive `TieredSlab` & `AutoGift`

**Files:**
- Reference inspect (`<= 100` lines each): `medusa/packages/modules/promotion/src/utils/compute-actions/buy-get.ts`, `shopware/.../AdvancedPackagePicker.php`, `erpnext/erpnext/accounts/doctype/pricing_rule/utils.py`, `saleor` checkout gift helper.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\engine_bundles.rs`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_rules_ast.rs` (append bundle/slab/gift tests keeping file `<= 450` lines)

**Interfaces:**
- Consumes: `models*`, `engine_rules`.
- Produces:
  - `apply_buy_get_promo(promo: &PromotionAggregate, working: &mut WorkingCartState) -> PromoCalcOutcome` (reserves non-target buy units BEFORE dual-eligible units, tracks remaining buy & target qty per line preventing double-dip unless `allow_buy_item_as_target`, supports `MostExpensiveFirst`, `CheapestFirst`, `EveryNth`, `Proportional`).
  - `apply_set_bundle_promo(promo: &PromotionAggregate, working: &mut WorkingCartState) -> PromoCalcOutcome` (decomposes units sorted by `sorter_key`, evaluates `COUNT`/`PRICE_UNIT_GROSS`/`PRICE_UNIT_NET`, supports `PickerMode::Horizontal` merged pool vs `PickerMode::Vertical` per-group selection, `WholeSet` vs `ThisGroupOnly`).
  - `apply_tiered_slab_promo(promo: &PromotionAggregate, working: &mut WorkingCartState, avail_stock: &HashMap<String, i64>) -> PromoCalcOutcome` (`Rate` price override, `PercentBps`, `FixedMinor`, optional `margin`, and ERPNext exact `is_recursive` formula).
  - `build_auto_gift_recommendation(promo: &PromotionAggregate, working: &WorkingCartState, avail_stock: &HashMap<String, i64>) -> Option<GiftLineRecommendation>`.

- [ ] **Step 1: Write failing bundle/slab/gift tests in `tests_rules_ast.rs`**
  - `buy_get_reserves_non_target_first_and_prevents_double_dip`
  - `set_group_horizontal_vs_vertical_picker_matches_shopware_semantics`
  - `tiered_slab_rate_override_and_erpnext_recursive_free_qty`
  - `auto_gift_caps_or_skips_when_stock_insufficient`

- [ ] **Step 2: Run tests to verify failure, implement `engine_bundles.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline tests_rules_ast` -> Expected: FAIL, then PASS.

---

### Task 6: 5-Lane Waterfall Calculator, Speculative `Exclusive` Rollback, Dynamic Re-Test & `0`-Pruning

**Files:**
- Reference inspect (`<= 100` lines each): `spree` adjusters/calculators, `solidus` promotion chooser, `vendure` promotion order test, `medusa` `compute-actions`.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\engine_calc.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\catalog_materializer.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_lanes_calc.rs`

**Interfaces:**
- Consumes: `models*`, `engine_rules`, `engine_bundles`, `storeos_currency`, `rust_decimal`.
- Produces:
  - `evaluate_promotions_pipeline(ctx: &PromotionEvalContext, candidates: &[PromotionAggregate], avail_stock: &HashMap<String, i64>) -> Result<PromotionEvalResult, EngineError>`:
    - Stages across `LineCatalog -> BundleSetBuyGet -> OrderBasket -> Shipping -> PaymentOffer`.
    - Supports all `CalcKind`s (`Fixed`, `Percentage`, `FixedUnitPrice`, `FlexiRate`, `PriceSack`, `PercentWithCap`, `TieredSlab`) + `Each`/`Across`/`Once` + `LargestRemainder` penny split.
    - Respects `is_tax_inclusive` toggle cleanly (`payable_discount_minor` + exact pre-tax base share via `rust_decimal`) and `allow_fx_conversion` via `FxExchangeTable` (strict currency match by default).
    - Implements speculative evaluation on cloned `WorkingCartState` for `ExclusiveScope` (`None` / `SameLaneOnly` / `MerchandiseLanes1To3` / `GlobalSitewide`) + `BestInLane`, honoring `SelectionStrategy::BestCustomerValue` vs `Priority` and bidirectional exclusions, rolling back L1/L2 promo adjustments when L1–L3 Exclusive wins while keeping L4/L5 intact unless `GlobalSitewide`.
    - Re-evaluates `rule_ast` & `min_subtotal` dynamically after every discount delta, prunes `0`-benefit promotions, enforces seller pre-scoping before `Across`, and skips sale/catalog lines on `FLAG_EXCLUDE_SALE` or `skip_on_sale_items`.
  - `compute_catalog_materialized_rows(...)` in `catalog_materializer.rs`.

- [ ] **Step 1: Write failing tests in `src/tests_lanes_calc.rs`**
  - `five_lane_waterfall_and_speculative_exclusive_rolls_back_l1_l2_keeps_l4_l5`
  - `vendure_dynamic_retest_invalidates_second_promo_and_prunes_zero_benefit`
  - `admin_tax_inclusive_vs_ex_tax_toggle_and_fx_conversion_opt_in`
  - `flexi_rate_price_sack_percent_with_cap_and_largest_remainder_zero_drift`
  - `flag_exclude_sale_and_catalog_materializer_respects_stack_toggle`

- [ ] **Step 2: Run tests to verify failure, implement `engine_calc.rs` & `catalog_materializer.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline tests_lanes_calc` -> Expected: FAIL, then PASS.

---

### Task 7: India GST Sec 15(3)(a)/(b), Multi-Seller `CostBearer` & Partial Return Proration

**Files:**
- Reference inspect (`<= 100` lines each): `storeos-v2/packages/modules/tax/src/einvoice.rs`, `storeos-v2/packages/modules/tax/src/engine_calc_alloc.rs`, `mercur` split-order promotion allocation.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\engine_gst_split.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_gst_marketplace.rs`

**Interfaces:**
- Consumes: `models*`, `engine_calc`, `engine_strategy`, `rust_decimal`.
- Produces:
  - `compute_gst_hsn_discounts(gst_mode: GstDiscountMode, line_adjustments: &[LineDiscountDelta], lines: &[PromotionLineInput], is_tax_inclusive_promo: bool) -> Result<GstDiscountBreakdown, EngineError>` (outputs ex-GST `Vec<HsnGstDiscountShare>` for `Sec 15(3)(a)` compatible with `storeos_tax::HsnGstRateDiscount`, or empty HSN map + `post_tax_cash_discount_minor` for `Sec 15(3)(b)`).
  - `attribute_seller_cost_bearer(cost_bearer: CostBearer, shared_platform_bps: u16, seller_lines: &[LineDiscountDelta]) -> Result<SellerAttributionSummary, EngineError>` (computes immutable `seller_cost_minor`, `platform_cost_minor`, `Vec<SellerShareAllocation>` summing strictly to total discount via `LargestRemainder`).
  - `prorate_return_reversal(claimed_line_shares: &[LineDiscountDelta], hsn_shares: &[HsnGstDiscountShare], cost_bearer: CostBearer, shared_platform_bps: u16, returned_items: &[ReturnItemQtyInput], already_reversed_minor: i64, total_claimed_minor: i64) -> Result<ReturnReversalAllocation, EngineError>`.

- [ ] **Step 1: Write failing tests in `src/tests_gst_marketplace.rs`**
  - `gst_sec_15_3_a_vs_15_3_b_exact_hsn_bucket_allocation`
  - `multi_seller_pre_scoping_and_cost_bearer_shared_splits_sum_exact`
  - `two_level_partial_return_proration_exhausts_exact_paise_with_zero_over_refund`
  - `store_strategy_rules_post_promo_subtotal_and_occ_version_conflict`

- [ ] **Step 2: Run tests to verify failure, implement `engine_gst_split.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline tests_gst_marketplace` -> Expected: FAIL, then PASS.

---

### Task 8: Campaign/Promo CRUD, CSPRNG Batch Code Generation, Hold/Steal & `.xlsx` Export

**Files:**
- Reference inspect (`<= 100` lines each): `re stotre os/crates/modules/promotion/src/service.rs`, `shopware/.../PromoCodeGenerator`, `storeos-v2/packages/modules/tax/src/ca_workbook.rs` (`rust_xlsxwriter` formula injection escape pattern).
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\crud_campaigns.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\crud_promotions.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\code_batch_ops.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\export_xlsx.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_payment_security_occ.rs` (first half — batch codes, hold/steal, formula-safe `.xlsx`; Task 9 appends OCC claim/release & payment offer tests)

**Interfaces:**
- Consumes: `repository*`, `validators`, `storeos_mod_common::{commit_with_outbox, guard_read, guard_write}`, `storeos_kernel::security::seal_secret_v2`, `getrandom`, `rust_xlsxwriter`.
- Produces:
  - `CampaignCrudOps`: `create_campaign`, `update_campaign_occ`, `upsert_budget_occ`, `soft_delete_campaign`.
  - `PromotionCrudOps`: `create_promotion_full` (auto-generates optional `shareable_path = "/discount/{CODE}"`), `update_promotion_occ`, `upsert_strategy_rule_occ`, `sync_materialized_discounts`.
  - `CodeBatchOps`: `generate_code_batch` (CSPRNG via `getrandom`, `<= 80`-statement D1 chunks w/ `code_hmac` + `code_masked` + `code_sealed`), `hold_batch_code_for_cart` (blocks stealing unexpired `HELD` on `usage_limit == 1`; reclaims expired `held_until_ms <= now_ms`; skips `HELD` lock when `usage_limit > 1`), `export_batch_codes_unsealed` (Owner/Manager only).
  - `export_promotions_ledger_xlsx(title: &str, rows: &[PromoExportRow]) -> Result<Vec<u8>, EngineError>` (sanitizes `=`, `+`, `-`, `@`, `\t`, `\r` formula prefixes!).

- [ ] **Step 1: Write failing batch code, hold/steal, and `.xlsx` export tests in `src/tests_payment_security_occ.rs`**
  - `csprng_code_batch_generates_unique_codes_seals_and_reduces_chunks_to_80`
  - `single_use_unexpired_held_code_blocks_theft_until_expiry_while_multi_use_allows_concurrent_carts`
  - `xlsx_export_strips_excel_formula_injection_and_produces_valid_zip`

- [ ] **Step 2: Run tests to verify failure, implement `crud_*.rs`, `code_batch_ops.rs`, `export_xlsx.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline tests_payment_security_occ` -> Expected: FAIL, then PASS.

---

### Task 9: Atomic D1 Two-Phase Usage Claim/Commit/Release, Split-Order Reversals, Payment Quotes & `PromotionService`

**Files:**
- Reference inspect (`<= 100` lines each): `medusa/.../promotion-module.ts` (`registerUsage`/`revertUsage`), `vendure` coupon claims, `hyperswitch` offer lock, `re stotre os/crates/modules/promotion/src/service.rs`.
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\redemption_ops.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\payment_quote_ops.rs`
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\service.rs`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_payment_security_occ.rs`

**Interfaces:**
- Consumes: all internal ops/engines, `repository*`, `storeos_mod_common`, `hmac`, `constant_time_eq`, `RaceSqlStore`.
- Produces:
  - `RedemptionOps`:
    - `claim_promotions_for_checkout`: fail-closed on missing `customer_id`/`customer_identity_hmac` when promo has `FIRST_ORDER` or `per_customer_limit`; single D1 `.batch()` updating `promotions.usage_claims_count`, `campaign_budgets.used_minor`, `campaign_budget_usages.used_minor`, `promotion_codes.usage_claims_count`, inserting `promotion_redemptions` (`deduction_key = "{order_group_or_doc_id}:{promotion_id}"`) with `CASE WHEN changes() = 1` / duplicate-PK OCC rollback guard + `rows_affected == 1` check!
    - `commit_claimed_promotions`: atomically transitions `CLAIMED -> COMMITTED`, consumes quote if attached, writes outbox events (`promotion.redemption.committed`).
    - `release_or_revoke_promotions`: idempotent `WHERE status = 'CLAIMED' -> 'RELEASED'` rollback; zero double-decrement.
    - `reverse_or_cancel_redemption`: creates idempotent `promotion_redemption_reversals` row (`reversal_idempotency_key`), reverses prorated minor units, always restores budget on `PRE_DISPATCH_CANCEL`, checks `campaigns.restore_budget_on_return` on `POST_DELIVERY_RETURN`.
  - `PaymentQuoteOps`: `create_payment_offer_quote`, `verify_and_lock_payment_offer` (enforces `RejectPayment` vs `DowngradeToFullCapture` policy & `per_card_alias_limit` velocity).
  - `PromotionService`: unified public entry point wrapping read/write RBAC guards (`guard_read`/`guard_write`), storefront anti-oracle masking (`COUPON_NOT_APPLICABLE`), `FieldFilterPolicy` compliance, and `evaluate_cart_authoritative`.

- [ ] **Step 1: Write failing OCC race, release, split-order reversal, guest claim, and payment quote tests in `tests_payment_security_occ.rs`**
  - `concurrent_checkout_race_aborts_last_budget_cleanly_via_race_sql_store`
  - `release_claimed_promotions_is_idempotent_zero_double_decrement`
  - `guest_first_order_preview_hints_softly_and_checkout_claim_fails_closed`
  - `split_order_group_dedup_and_cancel_vs_return_budget_restore_toggle`
  - `payment_offer_quote_hmac_mismatch_reject_vs_downgrade_policy_and_card_velocity`

- [ ] **Step 2: Run tests to verify failure, implement `redemption_ops.rs`, `payment_quote_ops.rs`, `service.rs`, and verify pass**
  - Run: `cargo test -p storeos-promotion --offline` -> Expected: FAIL, then PASS.

---

### Task 10: Cross-Module End-to-End Integration & Final Workspace Verification Gates

**Files:**
- Create: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\tests_cross_module_e2e.rs`
- Modify: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\src\lib.rs` (wire all `pub mod` exports cleanly, ensure `#![forbid(unsafe_code)]`, `#[cfg(test)] mod tests_*;`)

**Interfaces:**
- Consumes: `PromotionService`, `storeos-product`, `storeos-pricing`, `storeos-customer`, `storeos-sales-channel`, `storeos-tax::{TaxCalculationService, build_nic_einvoice_json_v1_1, HsnGstRateDiscount}`, `storeos-payment`, `storeos-kernel::extensions::StrategyRuleSet`.
- Produces: Verified multi-module commerce flows across all crates.

- [ ] **Step 1: Write comprehensive cross-module E2E test suite (`src/tests_cross_module_e2e.rs`)**
  - `e2e_india_d2c_mrp_inclusive_promo_to_gst_einvoice_and_cod_strategy`: seeds real Product (2 HSNs: 12% & 18%), Customer (VIP group), Pricing PriceList, MRP-inclusive `storeos-promotion` coupon + UPI offer + `RequireAdvanceCodPct` strategy rule -> runs `PromotionService::evaluate_cart_authoritative` -> feeds `HsnGstRateDiscount` into `TaxCalculationService::calculate_tax` + `build_nic_einvoice_json_v1_1` -> commits checkout -> verifies NIC `AssAmt - Discount` matches 100%, post-promo COD advance rule fired, and `.xlsx` export succeeds.
  - `e2e_multi_seller_split_order_partial_cancel_and_post_delivery_return`: two sellers in `order_group_id` sharing platform `SHARED` 50-50 coupon -> Seller B cancels pre-dispatch (exact share refunded & budget adjusted) -> Seller A returns 1 of 2 items post-delivery (budget remains spent when `restore_budget_on_return = false`, proration exact to 1 paisa).

- [ ] **Step 2: Run all Global Constraint & Verification Audits**
  1. Check zero `mod.rs` files, max `.rs` length `<= 450` lines in `packages/modules/promotion`, zero `.unwrap`/`.expect`/`panic!` in non-test code, zero `[i]` indexing, and zero competitor strings in `packages/`.
  2. Run: `cargo clippy --workspace --all-targets --offline -- -D warnings` -> Expected: exit `0`, 0 warnings.
  3. Run: `cargo test --workspace --offline` -> Expected: exit `0`, 100% pass across all 21 crates (`135` existing + all new promotion & kernel/common tests).
  4. Run: `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` -> Expected: exit `0`.
