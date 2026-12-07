# StoreOS V2 `tax` Module (`storeos-tax`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` or `superpowers:subagent-driven-development` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement [`packages/modules/tax`](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-04-tax-module-design.md) (`storeos-tax`) with 100% Medusa `tax` parity, full V1 `tax_ca` + `core-wasm::gst` capability preservation, India multi-branch GST, NIC e-Invoice JSON v1.1, e-Waybill, TDS/TCS LDC, pure-Rust `pdf-writer` invoices, and `rust_xlsxwriter` CA Monthly Packs.

**Architecture:** Clean sans-I/O, server-authoritative Rust crate (`packages/modules/tax`) layered below `cart`/`order`/`core-flows`. Uses integer parts-per-million (`rate_ppm`, `0..=1_000_000`) + `rust_decimal` Half-Up math into `D1`-safe integer minor units (`Paise`), `LinkRegistry`-isolated D1 SQLite tables (`tax_providers`, `tax_regions`, `tax_rates`, `tax_rate_rules`, `tax_lines`, `tax_identifiers`, `tax_exemption_certificates`, `tax_configs`, `tax_gstin_profiles`, `gst_invoices`, `gst_invoice_lines`, `gst_credit_notes`, `eway_bills`, `lower_deduction_certs`, `tax_withholding_entries`, `ca_export_batches`), and envelope-encrypted taxpayer/provider credentials via `storeos_kernel::security::crypto`.

**Tech Stack:** Rust 2024 edition (`--offline`), `storeos-kernel`, `storeos-mod-common`, `storeos-region`, `storeos-currency`, `rust_decimal`, `pdf-writer`, `rust_xlsxwriter`, `serde`, `serde_json`, `sha2`, `ulid`, `rusqlite` (dev-tests only).

**Spec:** [`docs/superpowers/specs/2026-12-04-tax-module-design.md`](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-04-tax-module-design.md)

## Global Constraints

- `#![forbid(unsafe_code)]`, zero `.unwrap()`, zero `.expect()`, zero `panic!()` in non-test code; zero `[i]` direct slice indexing anywhere.
- Zero `mod.rs`; every file under `packages/modules/tax/` strictly `<= 450` lines.
- Zero competitor/third-party platform brand names anywhere under `packages/`.
- Strict `--offline` Cargo dependencies only (no new external crates; `Cargo.toml` pinned versions only).
- `|money_minor| <= D1_MAX_SAFE_INT` (`9_007_199_254_740_991`); `<= 90` SQL bind parameters per `SqlStmt`.
- All queries filter by `shop_id`; `PublishableStorefront` actors blocked from mutating tax configs, manual overrides, GST invoices, credit notes, and CA exports; JSON keys avoid `"pan"` (use `pan_number` / `pan_number_masked` / `pan_number_sealed`).
- Full workspace gates: `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.

## Review Focus

1. **SQLite `NULL` & Partial-Unique Soft-Delete Traps:** Two country-level `tax_regions` (`province_code IS NULL`) for `'IN'` in one shop must conflict while soft-deleting lets `'IN'` be re-created; attaching `provider_id` to a child region or creating two `is_default = 1` rates must fail at DB level. -> Verified in **Task 1** & **Task 4**.
2. **4-Tier `resolve_price_include` + Tax-Inclusive Exemption Bug:** Setting `gst_mode = ExclusiveB2B` on seeded `India` (`region.is_tax_inclusive = true`) must keep prices exclusive; exempting an inclusive item (`₹1180 @ 18%` with SEZ/LUT/verified cert) must strip embedded tax down to `₹1000`, never leaving `₹1180 @ 0%`. -> Verified in **Task 3**.
3. **Fractional `ppm`, Mixed-Slab Shipping, Odd-Paisa CGST/SGST & Bounded Refunds:** Fractional tax (`8.875%` = `88_750 ppm`) avoids bps truncation; mixed `5%`/`18%` `PROPORTIONAL_SPLIT` shipping distributes exact minor units via largest remainder; odd-paisa GST uses `Paise::split_equal_cgst_sgst`; concurrent partial credit notes cannot refund `1` paisa past `original_minor`. -> Verified in **Task 3** & **Task 5**.
4. **Tenant Isolation, Storefront Blocking, Sealed Secrets & CSV Injection:** `PublishableStorefront` cannot call GST invoice/config/CA endpoints; Tenant B cannot read/modify Tenant A rows; `sealed_credentials` & `value_sealed` never appear in DTOs; CA CSV neutralizes `=1+1` formula payloads. -> Verified in **Task 2**, **Task 4** & **Task 7**.
5. **NIC v1.1 Negative-Line Collapse, `2150` IRN Recovery & Sequence Rollback Safety:** Promo discounts collapse into positive `(HsnCd, GstRt)` `Discount`; `2150` recovery rejects JWT mismatching `BuyerGstin` or `TotInvVal > ±1`; rolling back failed invoice inserts leaves `next_invoice_seq` untouched while cancelling permits re-issuing for the same `order_id`. -> Verified in **Task 5** & **Task 6**.

---

## File Map (Every New File `<= 450` Lines)

**Modify (Shared Workspace Touchpoints):**
- `Cargo.toml` (add `"packages/modules/tax"` to workspace `members`)
- `packages/core/kernel/src/types/ids.rs` (add 15 Tax/GST typed ULID IDs)
- `packages/core/kernel/src/rbac.rs` (add granular tax/GST resources to `CORE_POLICY_RESOURCES`)
- `packages/modules/region/src/subdivisions.rs` & `src/lib.rs` (canonical `validate_gstin_15_mod36`, `extract_pan_from_gstin`, `normalize_opt_gst_state_code_with_foreign`)
- `packages/modules/stock_location/src/validators.rs` (delegate Mod-36 GSTIN check to `storeos_region`)
- `packages/modules/common/src/schema.rs` (register Tax & GST links in `register_core_module_links`)

**Create (`C:\Users\satya\Documents\storeos-v2\packages\modules\tax\`):**
- `Cargo.toml`
- `src/lib.rs`, `src/migrations.rs`
- `src/models.rs`, `src/models_gst.rs`
- `src/validators.rs`, `src/decoders.rs`
- `src/repository.rs`, `src/repository_gst.rs`
- `src/engine_rules.rs`, `src/engine_calc.rs`, `src/engine_gst.rs`
- `src/provider.rs`
- `src/region_rate_service.rs`, `src/calculation_service.rs`, `src/gst_service.rs`
- `src/einvoice.rs`, `src/compliance.rs`, `src/pdf_invoice.rs`, `src/ca_export.rs`, `src/service.rs`
- `src/test_sqlite.rs`, `src/tests_medusa_parity.rs`, `src/tests_gst_compliance.rs`, `src/tests_security_sqlite.rs`

---

### Task 1: Kernel IDs, RBAC Resources, Shared Mod-36 GSTIN Lift, LinkRegistry & `storeos-tax` Schema Scaffold

**Files:**
- Modify: `Cargo.toml`, `packages/core/kernel/src/types/ids.rs`, `packages/core/kernel/src/rbac.rs`, `packages/modules/region/src/subdivisions.rs`, `packages/modules/region/src/lib.rs`, `packages/modules/stock_location/src/validators.rs`, `packages/modules/common/src/schema.rs`
- Create: `packages/modules/tax/Cargo.toml`, `packages/modules/tax/src/lib.rs`, `packages/modules/tax/src/migrations.rs`, `packages/modules/tax/src/test_sqlite.rs`, `packages/modules/tax/src/tests_security_sqlite.rs` (schema constraint tests)

**Interfaces:**
- Produces in `storeos_kernel::types::ids`: `TaxRegionId` (`"txreg"`), `TaxRateId` (`"txr"`), `TaxRateRuleId` (`"txrule"`), `TaxProviderConfigId` (`"txprov"`), `TaxLineId` (`"txline"`), `TaxIdentifierId` (`"txid"`), `TaxExemptionCertId` (`"txex"`), `TaxGstinProfileId` (`"txgst"`), `GstInvoiceId` (`"gstinv"`), `GstInvoiceLineId` (`"gstinvl"`), `GstCreditNoteId` (`"gstcn"`), `EwayBillId` (`"ewb"`), `CaExportBatchId` (`"caexp"`), `TaxWithholdingEntryId` (`"whld"`), `LowerDeductionCertId` (`"ldc"`).
- Produces in `storeos_region`: `pub fn validate_gstin_15_mod36(raw: &str) -> Result<String, EngineError>`, `pub fn extract_pan_from_gstin(gstin: &str) -> Result<String, EngineError>`, `pub fn normalize_opt_gst_state_code_with_foreign(raw: Option<&str>, allow_foreign_96: bool) -> Result<Option<String>, EngineError>`.
- Produces in `storeos_tax`: `pub const MODULE_KEY: &str = "tax"`, `pub const SCHEMA_VERSION: u32 = 1`, `pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError>`.

- [ ] **Step 1: Add Tax/GST IDs to `kernel/src/types/ids.rs` and granular Tax/GST resources to `kernel/src/rbac.rs`**
  Add the 15 `define_typed_id!` types (`txreg`..`ldc`) in `ids.rs`, and append `"tax_rate"`, `"tax_rate_rule"`, `"tax_provider"`, `"tax_config"`, `"tax_exemption"`, `"tax_identifier"`, `"gst_invoice"`, `"gst_credit_note"`, `"eway_bill"` to `CORE_POLICY_RESOURCES`.
- [ ] **Step 2: Move Mod-36 GSTIN validator to `region/src/subdivisions.rs` & re-export from `stock_location/src/validators.rs`**
  Implement `validate_gstin_15_mod36`, `extract_pan_from_gstin`, and `normalize_opt_gst_state_code_with_foreign` (`"96"` for Overseas) using zero `[i]` slice indexing; update `stock_location/src/validators.rs` to re-export `storeos_region::validate_gstin_15_mod36`.
- [ ] **Step 3: Register core Tax/GST links in `common/src/schema.rs` & add `packages/modules/tax` workspace scaffold**
  Update `register_core_module_links` (`tax_regions`, `tax_rates`, `tax_rate_rules`, `tax_lines`, `gst_invoice_lines`, `gst_credit_notes`, `eway_bills`, `tax_exemption_certificates`). Create `packages/modules/tax/Cargo.toml` and register `"packages/modules/tax"` in root `Cargo.toml`.
- [ ] **Step 4: Write failing SQLite schema & constraint tests in `tax/src/tests_security_sqlite.rs`**
  Test `apply_migrations` idempotency, `CK_tax_region_provider_top_level` rejecting child regions with `provider_id`, partial unique rejection for duplicate active `(shop_id, country_code)` with `province_code IS NULL` + re-creation after `deleted_at_ms` set, `idx_tax_rate_single_default` rejecting two active defaults in one region, `idx_tax_rate_rule_unique` allowing same `reference_id` with different `reference`, and `gst_invoices` partial unique allowing re-issue after `CANCELLED`.
- [ ] **Step 5: Run failing test to confirm compile/missing DDL failure**
  Run: `cargo test -p storeos-tax --offline` (expected FAIL until `migrations.rs` exists).
- [ ] **Step 6: Implement D1-safe DDL in `packages/modules/tax/src/migrations.rs`, `src/test_sqlite.rs`, and `src/lib.rs`**
  Define all 16 tables + CHECK constraints + partial unique indexes + seed default `tp_system` helper (`ensure_system_tax_provider(store, shop_id, now_ms)`). Keep files `<= 450` lines.
- [ ] **Step 7: Verify existing crates + new `tax` schema tests pass**
  Run: `cargo test -p storeos-kernel -p storeos-region -p storeos-stock-location -p storeos-customer -p storeos-mod-common -p storeos-tax --offline` (expected PASS).

---

### Task 2: Domain DTOs, Input Structs, Strict Validators & D1 SQL Decoders/Repositories

**Files:**
- Create: `packages/modules/tax/src/models.rs`, `packages/modules/tax/src/models_gst.rs`, `packages/modules/tax/src/validators.rs`, `packages/modules/tax/src/decoders.rs`, `packages/modules/tax/src/repository.rs`, `packages/modules/tax/src/repository_gst.rs`

**Interfaces:**
- Consumes: `storeos_kernel::types::*`, `storeos_mod_common::{rows::*, validators::*, entity_helpers::*}`, `storeos_region::{find_country_seed, lookup_india_state, validate_gstin_15_mod36, extract_pan_from_gstin}`.
- Produces:
  - `models.rs`: `TaxProviderDto`, `TaxProviderCapabilities`, `TaxRegionDto`, `TaxRateDto`, `TaxRateRuleDto`, `TaxRateRuleReference` (`Product | ProductType | ProductCategory | ProductCollection | ProductTag | ShippingOption | CustomerGroup | HsnPrefix`), `TaxScope`, `TaxLineTargetKind`, `TaxabilityReason` (all 10 Spree reasons), `TaxLineDto`, `RoundingMode` (`PerLine | GlobalSlab`), `ShippingTaxStrategy` (`FixedRateBps | HighestItemRate | WeightedBlended | ProportionalSplit`), `ProviderConfigInput`, `CreateTaxRegionInput`, `UpdateTaxRegionInput`, `CreateTaxRateInput`, `UpdateTaxRateInput`, `CreateTaxRateRuleInput`, `TaxCalculationContext`, `TaxableLineInput`, `ShippingTaxableInput`, `CalculatedTaxLine`, `CalculatedTaxSummary`.
  - `models_gst.rs`: `GstMode` (`ZeroGst | MrpInclusive | ExclusiveB2B | Composition`), `TaxSupplyType`, `DocumentKind` (`TaxInvoice | BillOfSupply | InvoiceCumBillOfSupply | SelfInvoice`), `GstrSection` (`B2B | B2CL | B2CS | EXPWP | EXPWOP | SEZWP | SEZWOP | CDNR | CDNUR | ECO_9_5 | NIL_EXEMPT_NONGST`), `NoteKind`, `AdjustmentKind`, `IrnStatus`, `EwayTransactionType`, `WithholdingBaseKind`, `WithholdingStatus`, `TaxConfigDto`, `TaxGstinProfileDto`, `TaxIdentifierDto`, `TaxExemptionCertDto`, `GstInvoiceDto`, `GstInvoiceLineDto`, `GstCreditNoteDto`, `EwayBillDto`, `LowerDeductionCertDto`, `TaxWithholdingEntryDto`, `WithholdingRuleConfig`, `CaMonthlyPackDto`, `Gstr3bSummaryDto`, plus Save/Create/Issue request & filter DTOs.
  - `validators.rs`: `validate_rate_ppm`, `validate_doc_number_rule46b` (`1..=16`, `[A-Za-z0-9-/]`), `validate_gst_hsn_sac` (`4|6|8` digits + `is_service`), `validate_provider_slug`, `validate_pincode_6`, `validate_uqc`, `mask_tax_identifier`.
  - `repository.rs` & `repository_gst.rs`: chunk-safe `shop_id`-scoped load/filter/lookup queries using `<= 90` bind params.

- [ ] **Step 1: Write validator unit tests in `validators.rs` & decoder/repository SQLite tests in `tests_security_sqlite.rs`**
  Cover invalid Rule 46(b) `>16` chars or disallowed `@`, invalid 3-digit / 5-digit HSN vs valid 4/6/8 digits & `998314` flagged `is_service = true`, fractional `rate_ppm` bounds (`0..=1_000_000`), `mask_tax_identifier`, PCI-safe JSON (`reject_pci_or_bank_json` passes on `TaxConfigDto`/`TaxIdentifierDto` using `pan_number_masked`), and SQL chunking over `>90` IDs.
- [ ] **Step 2: Run tests to verify failure before implementation**
  Run: `cargo test -p storeos-tax --offline` (expected FAIL).
- [ ] **Step 3: Implement `models.rs`, `models_gst.rs`, `validators.rs`, `decoders.rs`, `repository.rs`, `repository_gst.rs`**
  Keep every file strictly `<= 450` lines (split request DTOs if needed without adding any extra clutter). Re-use `storeos_mod_common::rows` and `escape_like_query`.
- [ ] **Step 4: Run tests to confirm PASS**
  Run: `cargo test -p storeos-tax --offline` (expected PASS).

---

### Task 3: 7-Tier Rule Engine, Sub-National Matcher & Fixed-Decimal Calculation Engine

**Files:**
- Create: `packages/modules/tax/src/engine_rules.rs`, `packages/modules/tax/src/engine_calc.rs`, `packages/modules/tax/src/tests_medusa_parity.rs`

**Interfaces:**
- Consumes: `models.rs`, `rust_decimal::{Decimal, RoundingStrategy}`, `storeos_kernel::types::Paise`, `storeos_region::lookup_india_state`.
- Produces:
  - `engine_rules.rs`: `pub fn resolve_rates_for_target(regions: &[TaxRegionDto], rates: &[TaxRateDto], rules: &[TaxRateRuleDto], ctx: &TaxCalculationContext, target: &RuleMatchTarget) -> Vec<TaxRateDto>` implementing `postal_exact > postal_range > province > country_root`, active time window (`effective_from_ms <= tax_date_ms < expires_at_ms`), `customer_group_id` preference, 7+tier precedence, and `is_combinable` `child + direct parent` additive/compound pairing.
  - `engine_calc.rs`:
    - `pub fn resolve_price_include(rate: Option<&TaxRateDto>, line_pref_override: Option<bool>, india_gst_mode: Option<GstMode>, country_code: &str, region_is_tax_inclusive: bool) -> bool`
    - `pub fn apportion_order_discount_minor(items: &[TaxableLineInput], order_discount_minor: i64) -> Result<Vec<i64>, EngineError>` (largest-remainder in minor units)
    - `pub fn calculate_tax_summary(ctx: &TaxCalculationContext, items: &[TaxableLineInput], shipping: &[ShippingTaxableInput], regions: &[TaxRegionDto], rates: &[TaxRateDto], rules: &[TaxRateRuleDto]) -> Result<CalculatedTaxSummary, EngineError>`
    - `pub fn allocate_recorded_share_credits(original_lines: &[TaxLineDto], numerator_minor: i64, denominator_minor: i64, already_credited_by_line: &HashMap<String, i64>) -> Result<Vec<(String, i64)>, EngineError>`

- [ ] **Step 1: Write failing Medusa-parity & edge-case tests in `tests_medusa_parity.rs`**
  Write assertions covering:
  - 7-tier rule precedence + `child + direct parent` combinable sum vs non-combinable override;
  - `postal_exact` > `postal_range` > `province` > `country` specificity + `effective_from_ms`/`expires_at_ms` scheduling + `customer_group_id` preference;
  - `is_giftcard = true` skipped + `!force_tax_calculation && !automatic_taxes` returns manual-preserve mode;
  - 4-tier `resolve_price_include` (`ExclusiveB2B` overrides `India` region `is_tax_inclusive = true`);
  - Exemption strip test: `₹1180` inclusive item @ `180_000 ppm` with verified SEZ/exemption strips to `net = 1000`, `tax = 0`, `gross = 1000` (fixing Saleor bug);
  - Fractional US rate `8.875%` (`88_750 ppm`) accuracy, zero-decimal `JPY` gross preservation, `GLOBAL_SLAB` smooth penny distribution matching sum of lines, `PROPORTIONAL_SPLIT` mixed `5% + 18%` shipping split via `TaxRuleShares`, and `RecordedShare` partial credit note never over-refunding by 1 paisa across 3 sequential returns.
- [ ] **Step 2: Run failing tests to verify TDD red**
  Run: `cargo test -p storeos-tax tests_medusa_parity --offline` (expected FAIL).
- [ ] **Step 3: Implement `engine_rules.rs` and `engine_calc.rs`**
  Enforce zero `[i]` indexing, `Decimal` intermediate scale, `Paise::validate_d1_safe()`, and split cleanly under `450` lines each.
- [ ] **Step 4: Run tests to verify green**
  Run: `cargo test -p storeos-tax tests_medusa_parity --offline` (expected PASS).

---

### Task 4: Sans-I/O `TaxProvider`, Region/Rate CRUD, `TaxLine` Ledger, Sealed `TaxIdentifier` & `TaxExemptionCertificate`

**Files:**
- Create: `packages/modules/tax/src/provider.rs`, `packages/modules/tax/src/region_rate_service.rs`, `packages/modules/tax/src/calculation_service.rs`

**Interfaces:**
- Consumes: `engine_rules.rs`, `engine_calc.rs`, `repository.rs`, `storeos_kernel::security::{crypto::*, sanitize::validate_public_https_url}`, `storeos_mod_common::{commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation}`.
- Produces:
  - `provider.rs`: async `TaxProvider` trait (`provider_id`, `capabilities`, `validate_setup`, `estimate_tax_lines`, `commit_tax`, `void_tax`, `estimate_refund`, `commit_refund`, `estimate_replacement`, `commit_replacement`, `calculate_service_tax`), `SystemTaxProvider`, `TaxProviderError` (`ProviderUnavailable` | `CalculationRefused`), `SansIoTaxHttpRequest` builder validating SSRF-safe public HTTPS URLs + credential stripping.
  - `region_rate_service.rs`: `create_tax_region`, `update_tax_region`, `delete_tax_region` (cascade soft-delete children + rates), `list_tax_regions`, `create_tax_rate`, `update_tax_rate`, `delete_tax_rate`, `create_tax_rate_rules`, `delete_tax_rate_rules`, `set_tax_rate_rules`, `upsert_tax_provider_config`, `list_tax_providers` (sealed credentials stripped from DTOs).
  - `calculation_service.rs`: `calculate_and_sync_tax_lines` (`Replace | Upsert | None` semantics scoped by `(order_or_cart_id, provider_id)` while preserving manual/frozen lines), `apply_manual_tax_lines` (blocked for `PublishableStorefront`), `freeze_order_tax_lines`, `upsert_tax_identifier` (encrypted via `seal_secret_v2` + HMAC blind index), `resolve_tax_identifier` (`CART_OVERRIDE > COMPANY > CUSTOMER`), `create_tax_exemption_cert`, `review_tax_exemption_cert` (`Verified | Revoked | Expired`).

- [ ] **Step 1: Write tests in `tests_medusa_parity.rs` and `tests_security_sqlite.rs`**
  Verify CRUD + hierarchical cascade delete + `set_tax_rate_rules` atomic replace, multi-provider coexistence (`tp_system` recalculation keeps `tp_custom:duty` rows intact), `automatic_taxes = false` preserves manual tax lines, sealed `tax_identifiers` & `tax_providers` never leak ciphertext or tokens in DTOs, SSRF URL rejection (`http://169.254.169.254`, private CIDRs, userinfo), `PublishableStorefront` blocked from manual tax lines & cert verification, and Tenant B isolation.
- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test -p storeos-tax --offline` (expected FAIL).
- [ ] **Step 3: Implement `provider.rs`, `region_rate_service.rs`, `calculation_service.rs`**
  Emit `serde_json`-encoded `OutboxMutation::named(...)` events atomically in `commit_with_outbox`. Keep all files `<= 450` lines.
- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p storeos-tax --offline` (expected PASS).

---

### Task 5: India GST Engine, Multi-Branch `TaxGstinProfile` & Server-Authoritative `GstService`

**Files:**
- Create: `packages/modules/tax/src/engine_gst.rs`, `packages/modules/tax/src/gst_service.rs`, `packages/modules/tax/src/tests_gst_compliance.rs`

**Interfaces:**
- Consumes: `storeos_kernel::types::Paise` (`Paise::split_equal_cgst_sgst`), `validators.rs`, `repository_gst.rs`, `engine_calc.rs`.
- Produces:
  - `engine_gst.rs`: `calculate_indian_gst_document(config: &TaxConfigDto, profile: &TaxGstinProfileDto, req: &GstInvoiceCalculationInput, now_ms: i64) -> Result<ComputedGstDocument, EngineError>` supporting all 4 GST modes (`ZeroGst`, `MrpInclusive`, `ExclusiveB2B`, `Composition`), 8 buyer GST treatments (`GstCategory`), `96` Overseas + `97` Other Territory PoS, intra-state equal CGST/SGST + round-off, inter-state IGST, RCM Self-Invoice, Export/SEZ `WP` vs `WOP LUT` (checking active LUT validity dates), shipping SAC mapping into HSN summary (`SUM(hsn_summary.taxable) + round_off == doc.taxable_minor`), dynamic `DocumentKind`, and 37-bucket GSTR-1 classifier (`B2B`, `B2CL`, `B2CS`, `EXPWP`, `EXPWOP`, `SEZWP`, `SEZWOP`, `ECO_9_5`, `NIL_EXEMPT_NONGST`).
  - `gst_service.rs`:
    - `save_tax_config(store, sink, ctx, input, now_ms)` (Owner/Admin only)
    - `upsert_gstin_profile(store, sink, ctx, input, now_ms)` (multi-branch / multi-seller profile + FY invoice/CN sequence counters + LUT dates)
    - `generate_gst_invoice(store, sink, ctx, input, now_ms)` (blocked for storefront; reads authoritative `tax_configs` + `tax_gstin_profiles`; atomic sequence increment + idempotency key; inserts `gst_invoices` + `gst_invoice_lines` + outbox `"tax.invoice.issued"`)
    - `cancel_gst_invoice(store, sink, ctx, invoice_id, reason, now_ms)` (blocked if IRN frozen & active beyond window; marks `CANCELLED`, allowing clean re-issue)
    - `issue_credit_or_debit_note(store, sink, ctx, input, now_ms)` (uses `RecordedShare` + atomic SQL `SUM <= original_invoice.total_minor`; persists `cess_minor`, `hsn_summary_json`, `CDNR`/`CDNUR`/`DBN` + outbox `"tax.cdnr.issued"`).

- [ ] **Step 1: Write comprehensive India GST tests in `tests_gst_compliance.rs`**
  Assert:
  - `ZeroGst`, `Composition`, `MrpInclusive` (`18%` + `12%` multi-HSN + `PROPORTIONAL_SPLIT` shipping included in HSN summary), `ExclusiveB2B` (requires valid Mod-36 buyer GSTIN);
  - Intra-state equal CGST == SGST odd-paisa invariant via `split_equal_cgst_sgst`;
  - Export `EXPWOP` (valid LUT) vs `EXPWP` (expired/no LUT -> IGST), SEZ `SEZWP`/`SEZWOP`, RCM Self-Invoice, `ECO_9_5` section classification, `B2CL` > `₹1,00,000` interstate URP threshold;
  - Multi-branch / multi-seller invoice split + atomic FY sequence allocation (no gaps on DB error rollback, clean re-issue after `CANCELLED`);
  - Bounded credit note rejecting cumulative over-refund by 1 paisa.
- [ ] **Step 2: Run failing tests to verify TDD red**
  Run: `cargo test -p storeos-tax tests_gst_compliance --offline` (expected FAIL).
- [ ] **Step 3: Implement `engine_gst.rs` and `gst_service.rs`**
  Enforce zero `[i]` indexing and keep both files `<= 450` lines.
- [ ] **Step 4: Run tests to verify green**
  Run: `cargo test -p storeos-tax tests_gst_compliance --offline` (expected PASS).

---

### Task 6: NIC e-Invoice JSON v1.1, `2150` IRN Recovery, e-Waybill & TDS/TCS Withholding

**Files:**
- Create: `packages/modules/tax/src/einvoice.rs`, `packages/modules/tax/src/compliance.rs`

**Interfaces:**
- Consumes: `gst_service.rs`, `repository_gst.rs`, `models_gst.rs`, `storeos_kernel::security::crypto::{seal_secret_v2, hmac_sha256_hex}`.
- Produces:
  - `einvoice.rs`: `build_nic_einvoice_json_v1_1(invoice: &GstInvoiceDto, lines: &[GstInvoiceLineDto], promo_discounts: &[HsnGstRateDiscount]) -> Result<Value, EngineError>` (collapses negative promo lines proportionally into item `Discount` by `(hsn_code, gst_rate_ppm)`; handles `URP`/`96`/`999999` Overseas buyer formatting; `IsServc = "Y"` for `99*`), `mark_irn_pending`, `record_irn_generated`, `recover_duplicate_irn_2150(store, ctx, inv_id, decoded_jwt_buyer_gstin, decoded_jwt_total_minor, irn, ack_no, ack_dt, now_ms)` (enforces `BuyerGstin` match & `±100` paise `TotInvVal` tolerance, locks `is_frozen = 1`).
  - `compliance.rs`: `create_eway_bill(store, sink, ctx, input, now_ms)` (blocks services-only `all(is_service)` invoices, validates 6-digit pincodes, requires `distance_km > 0` when dispatch == delivery pincode, blocks EWB-by-IRN for `CRN`/`DBN`), `upsert_lower_deduction_cert` (sealed `pan_number_sealed` + `pan_number_hmac` + `pan_number_masked`), `evaluate_and_record_withholding` (`194Q` on taxable ex-GST, `194O` e-comm gross, `206C1H` TCS added to `total_minor` via `ValDtls.OthChrg`, IT Act 2025 `393` FY threshold + LDC cap utilization + proportional reversal on credit notes).

- [ ] **Step 1: Add e-Invoice, e-Waybill & TDS/TCS tests to `tests_gst_compliance.rs`**
  Test negative discount line collapsing grouped by `(HsnCd, GstRt)`, NIC Overseas `URP`/`96`/`999999`, `2150` duplicate IRN recovery rejecting tampered `TotInvVal` (`±101` paise delta) and freezing invoice edits after IRN generated, E-Waybill rejection on services-only HSN `998314`, same-pincode distance guard, EWB-by-IRN blocked on credit note, and `194Q`/`206C1H` threshold crossing + LDC cap + credit-note reversal.
- [ ] **Step 2: Run failing tests**
  Run: `cargo test -p storeos-tax tests_gst_compliance --offline` (expected FAIL).
- [ ] **Step 3: Implement `einvoice.rs` and `compliance.rs`**
  Keep both files `<= 450` lines with explicit error codes.
- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p storeos-tax tests_gst_compliance --offline` (expected PASS).

---

### Task 7: Pure-Rust PDF Engine, Multi-Sheet `.xlsx` CA Monthly Pack & `TaxService` Facade

**Files:**
- Create: `packages/modules/tax/src/pdf_invoice.rs`, `packages/modules/tax/src/ca_export.rs`, `packages/modules/tax/src/service.rs`

**Interfaces:**
- Consumes: `pdf_writer::{Content, Finish, Name, Pdf, Rect, Ref, Str}`, `rust_xlsxwriter::{Format, Workbook}`, `sha2::{Digest, Sha256}`, `storeos_mod_common::{escape_xml, sanitize_csv_cell, format_csv_row, guard_read}`.
- Produces:
  - `pdf_invoice.rs`: `render_a4_gst_invoice_pdf(ctx, invoice, lines, copy_legend) -> Result<Vec<u8>, EngineError>` (renders `%PDF-1.4` cleanly via `pdf-writer`, dynamic title `Tax Invoice | Bill of Supply | Invoice-cum-Bill of Supply | Self-Invoice`, Seller/Buyer GSTIN & PoS, HSN Summary Table, Reverse Charge/LUT notices, UPI QR URI string, Copy Legend) + `render_thermal_80mm_pos_pdf(ctx, invoice, lines) -> Result<Vec<u8>, EngineError>`.
  - `ca_export.rs`: `build_and_persist_ca_monthly_pack(store, sink, ctx, period_yyyymm, now_ms) -> Result<CaMonthlyPackDto, EngineError>` persisting `ca_export_batches` with SHA-256 export digest and producing Portal `GSTR-1` JSON (all active buckets: B2B, B2CL, B2CS, EXPWP/EXPWOP, SEZWP/SEZWOP, CDNR, CDNUR, ECO 9(5), Nil/Exempt, HSN), `GSTR-3B` signed net summary (safe when credit notes exceed outward supplies!), formula-safe CSV, Tally XML, and multi-sheet `.xlsx` bytes (`Invoices`, `CreditDebitNotes`, `HsnSummary`, `Gstr3bNet`, `TdsTcsLedger`).
  - `service.rs`: `pub struct TaxService;` clean public facade exposing all Medusa parity, Calculation, GST Invoicing, Compliance, PDF, and CA Pack operations.

- [ ] **Step 1: Add PDF, `.xlsx`, CSV injection & signed GSTR-3B tests to `tests_gst_compliance.rs`**
  Verify `%PDF-1.4` magic bytes & valid cross-reference tail on both A4 & 80mm PDFs (including Self-Invoice and Bill of Supply titles), valid `.xlsx` PK zip magic (`PK\x03\x04`) from `build_and_persist_ca_monthly_pack`, persisted `ca_export_batches` row + SHA-256 digest, formula injection neutralization (`=CMD()` -> prefixed safely in CSV & `.xlsx`), and credit-note-heavy month negative net liability without `MathOverflow`.
- [ ] **Step 2: Run failing tests**
  Run: `cargo test -p storeos-tax --offline` (expected FAIL).
- [ ] **Step 3: Implement `pdf_invoice.rs`, `ca_export.rs`, `service.rs`, and complete `lib.rs` re-exports**
  Keep every file `<= 450` lines.
- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test -p storeos-tax --offline` (expected PASS).

---

### Task 8: Full Cross-Module Integration Tests, Security Audit, Clippy, Line-Count Check & WASM Verification

**Files:**
- Modify: `packages/modules/tax/src/tests_security_sqlite.rs` (add multi-module flow test using `[dev-dependencies]` `storeos-product`, `storeos-customer`, `storeos-stock-location`, `storeos-pricing`)

**Interfaces:**
- Consumes: `storeos_product`, `storeos_customer`, `storeos_stock_location`, `storeos_pricing`, `storeos_region`, `storeos_tax::TaxService`.

- [ ] **Step 1: Add end-to-end multi-module checkout-to-invoice-to-CA-pack test in `tests_security_sqlite.rs`**
  Exercise realistic India D2C + B2B flow with `RealSqliteStore`:
  1. Resolve godown origin state + pincode via `storeos_stock_location`, validate B2B company GSTIN via `storeos_customer`/`storeos_region`, resolve tax-inclusive price via `storeos_pricing`;
  2. Configure multi-tier `tax_regions` + `tax_rates` + `tax_gstin_profiles`;
  3. Run `TaxService::calculate_and_sync_tax_lines`, freeze at order completion, issue B2B Tax Invoice + NIC v1.1 JSON + A4 PDF + partial `RecordedShare` CDNR credit note + `build_and_persist_ca_monthly_pack`.
- [ ] **Step 2: Verify every file in `packages/modules/tax/` is `<= 450` lines & zero competitor brand names / `unwrap` / `mod.rs`**
  Run PowerShell check listing line counts across `packages/modules/tax/src/*.rs` and `Select-String` scan for forbidden patterns (`unwrap(`, `expect(`, `panic!(`, `medusa`, `mercur`, `vendure`, `spree`, `shopware`, `saleor`, `odoo`, `erpnext`, `evershop`, `solidus`, `hyperswitch`).
- [ ] **Step 3: Run full workspace Clippy gate (`-D warnings`)**
  Run: `cargo clippy --workspace --all-targets --offline -- -D warnings` (expected: `0` warnings).
- [ ] **Step 4: Run full workspace Test suite**
  Run: `cargo test --workspace --offline` (expected: all tests across all `20` crates PASS).
- [ ] **Step 5: Run full workspace Edge WASM compilation**
  Run: `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (expected: all `20` crates compile cleanly to `wasm32-unknown-unknown`).
