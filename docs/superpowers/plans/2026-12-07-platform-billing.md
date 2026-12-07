# StoreOS V2 `platform_billing` (`storeos-platform-billing`) Implementation Plan (Hinglish)

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` (inline execution task-by-task under `superpowers:test-driven-development`). Har `.rs` file strictly `<= 450` lines, `0` `mod.rs`, `0` floats, aur `0` shortcuts. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Option 3 complete karne ke liye StoreOS V2 ka pure-Rust, Cloudflare Workers WASM & D1 SQLite ready **Platform -> Merchant SaaS Billing, 100% Dynamic Versioned Plans & Quotas, Prepaid Usage/AI Wallet & Capped Flex Overages, SaaS e-Mandates + RBI 24h Pre-Debit Shield, India GST `998314` + Credit Notes, GMV Fee Precedence, aur Creator/Partner `194-O`/`LDC` Payout Engine (`storeos-platform-billing`)** end-to-end implement aur verify karna.

**Architecture:** `Approach A` (`Option 3` Part 2, cleanly separate from consumer [`storeos-subscription`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/subscription/Cargo.toml) aur future server-infra `saas_control`): ZERO hardcoded `PlanTier` prices/tiers/splits, shared zero-float calendar Tarikh/Day math aur proration [`storeos-mod-common::billing_math`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/common/src/billing_math.rs) se reuse, India GST/LDC/rounding [`storeos-tax::engine_calc`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/tax/src/engine_calc.rs) se reuse, atomic D1 `commit_with_outbox` + [`StoreService::sync_platform_subscription_state`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/store/src/service_ops.rs) cross-DB sync, aur granular `PlatformAdmin` RBAC + halted self-serve recovery in [`storeos-kernel`](file:///C:/Users/satya/Documents/storeos-v2/packages/core/kernel/src/rbac.rs).

**Tech Stack:** Rust 2024 (`1.91`), `storeos-kernel`, `storeos-mod-common`, `storeos-store`, `storeos-currency`, `storeos-payment`, `storeos-tax`, `storeos-notification`, `storeos-locking`, `chrono`, `rust_decimal`, `aes-gcm`/`seal_secret_v2`, `hmac`, `sha2`, `hex`, `constant_time_eq`, `zeroize`, `ulid`, `strum`, `thiserror`, `futures`, `rusqlite` (dev-only real SQLite + `RaceSqlStore`). Zero online network (`--offline` only).

**Spec:** [`2026-12-07-platform-billing-design.md`](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-07-platform-billing-design.md)

---

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har `.rs` file strictly `<= 450` lines, `0` `f32`/`f64` floats.
- Non-test code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` indexing (`clippy::indexing_slicing` clean across `--all-targets`).
- `packages/*` mein `0` competitor names aur `0` copied GPL/AGPL/LGPL/OSL source code.
- `0` hardcoded plan tiers (`Starter499`, etc.), `0` fixed prices, aur `0` hardcoded `70/30` splits.
- `0` SQL `FOREIGN KEY` constraints; D1 `<= 90` bound `?` params/stmt, `<= 100` stmts/batch, atomic `CASE WHEN changes() = 1` OCC abort guards, `PageSize` `<= 100` limits, aur `commit_with_outbox`.
- Windows disk clean build ke liye `$env:CARGO_INCREMENTAL='0'` ke saath run karein.
- Final offline gates after last edit:
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`

---

## Review Focus (Top 7 Critical Failure Modes Pinned to Real Tests)

1. **Halted Store Self-Serve Billing Recovery & Scoped PlatformAdmin RBAC:** Halted merchant store par `product`/`order` blocked rahe, lekin `confirm_initial_checkout`, `topup_usage_wallet`, `pay_past_due_cycle`, aur mandate confirm `guard_self_serve_billing` se succeed hon; scoped `PlatformOperator`/`PlatformAdmin` with `Some(perms)` missing scope par fail-closed ho — **pinned in Tasks 1, 5, 7**.
2. **Prepaid Wallet vs Postpaid Flex Overage & No Double GST:** `allow_overage_from_wallet` `flex_overage_cap_minor == 0` par bhi kaam kare (aur `topup_usage_wallet` par ek hi baar SAC `998314` GST invoice kate), jabki `flex_overage_enabled` `capped_amount_minor` ke andar postpaid overage accumulate kare (`429` with `retry_after_secs` jab dono exhaust hon) — **pinned in Task 6**.
3. **India LUT Export Validation & Unpaid-First Credit Notes:** `OVERSEAS_EXPORT` / `SEZ_WOP` sirf valid active `seller_lut_number` par `0%` GST dein (expired/missing LUT par `IGST`), aur `issue_credit_note` pehle unpaid `outstanding_minor` + open cycle `total_due_minor` kam kare phir bacha balance `credit_balance_minor` mein daale — **pinned in Tasks 3 & 7**.
4. **Cross-Cadence Switch (`MONTH <-> YEAR`), Over-Limit Downgrade Guard & Plan Grandfathering:** `switch_tenant_plan` target cap exceed hone par downgrade block kare, cadence change par unused credit minus karke naya period chalaye (kabhi free extra din na de), aur `update_plan` par `is_grandfathered = 1` tenants ka contracted rate/limit freeze rahe — **pinned in Tasks 4 & 5**.
5. **GMV Fee Precedence, Negative Balance Party Separation, LDC Restore & `UNRESOLVED` Payout Shield:** Standalone `shop_id = NULL` partner ka negative reversal `partner.receivable_balance_minor` par jaye (merchant store par nahi!), `FAILED` payout batch LDC `utilized_minor` atomically wapas ghataaye, aur `AMBIGUOUS` payout `UNRESOLVED` lock kare taaki double payout na ho — **pinned in Task 8**.
6. **RBI >= 24h Pre-Debit Shield, ₹15k AFA CIT Fallback, Outage 1-Cycle Cap & Missing Store Auto-Cancel:** `sweep_*` missing/deleted store par batch abort kiye bina orphaned sub cancel kare, `1`-cycle cap lagaye, aur `RaceSqlStore` concurrent workers double debit ya replay na karein — **pinned in Task 7**.
7. **Shopware Clone/Domain Shield & Webhook `+/-300s` Window:** Future webhook timestamps `(ts > now + 300s)` reject hon, domain change par `billing_client_secret_hmac` invalidate ho, aur invalid transitions par phantom webhook dedup commit na ho — **pinned in Tasks 5 & 7**.

---

## Task 1: Workspace Kernel, Scoped `PlatformAdmin` RBAC, `common` Guards/Links & `store` State Sync

**Files:**
- Create: `packages/core/kernel/src/types/ids_platform_billing.rs` (13 TypedIds: `PlatformPlanId`, `PlatformCouponId`, `PlatformSubscriptionId`, `PlatformMandateId`, `PlatformCycleId`, `PlatformInvoiceId`, `PlatformCreditNoteId`, `PlatformUsageWalletId`, `PlatformPartnerId`, `PlatformFeeLedgerId`, `PlatformPayoutBatchId`, `PlatformLdcId`, `PlatformEventId`)
- Modify: `packages/core/kernel/src/types/ids.rs`, `packages/core/kernel/src/types.rs`
- Modify: `packages/core/kernel/src/types/context.rs` (`platform_permissions: Option<Vec<String>>` default `None` + `with_platform_permissions`)
- Modify: `packages/core/kernel/src/types/keys.rs` (5 `LinearizableKey` variants: `PlatformBillingSweepLease`, `PlatformCycleCharge`, `PlatformWebhookDedup`, `PlatformWalletDebit`, `PlatformPayoutDispatch`)
- Create: `packages/core/kernel/src/rbac_platform.rs` (`PLATFORM_POLICY_RESOURCES`, `enforce_scoped_platform_admin`, `is_webhook_platform_billing_allowed`)
- Modify: `packages/core/kernel/src/rbac.rs`, `packages/core/kernel/src/rbac_filter.rs`, `packages/core/kernel/src/lib.rs` (keep `rbac.rs <= 450` lines)
- Create: `packages/core/kernel/src/events_platform.rs` (`PlatformBillingEvent` enum w/ `event_name()`)
- Modify: `packages/core/kernel/src/events.rs`, `packages/core/kernel/src/events_tracking.rs` (add `DomainEvent::PlatformBilling { shop_id, event }`, keeping `events.rs <= 450` lines)
- Create: `packages/core/kernel/src/tests_platform_billing_kernel.rs`
- Modify: `packages/modules/common/src/guards.rs` (`guard_platform_read`, `guard_platform_write`, `guard_self_serve_billing`) & `packages/modules/common/src/lib.rs`
- Modify: `packages/modules/common/src/links_registry.rs` (+8 decoupled logical link edges)
- Modify: `packages/modules/store/src/lifecycle_service.rs`, `packages/modules/store/src/service_ops.rs` (`sync_platform_subscription_state`, `build_sync_subscription_state_stmt`)

- [ ] **Step 1 (RED):** Add `tests_platform_billing_kernel.rs` + store sync test in `store/src/tests_core.rs` + guard test in `common/src/guards.rs`. Run `cargo test -p storeos-kernel -p storeos-mod-common -p storeos-store --offline` -> confirm compile/test failure before implementation.
- [ ] **Step 2 (GREEN):** Implement kernel IDs, scoped `PlatformAdmin` RBAC, keys, field redactions, `PlatformBillingEvent`, common guards/links, and `StoreService::sync_platform_subscription_state`.
- [ ] **Step 3:** Run `cargo test -p storeos-kernel -p storeos-rbac -p storeos-mod-common -p storeos-store --offline` + verify every modified file `<= 450` lines.

---

## Task 2: `storeos-platform-billing` Crate Scaffold, Migrations (18 Tables), Models, Inputs & Validators

**Files:**
- Modify: `Cargo.toml` (`members` += `"packages/modules/platform_billing"`, `[workspace.dependencies]` += `storeos-platform-billing`)
- Create: `packages/modules/platform_billing/Cargo.toml`
- Create: `packages/modules/platform_billing/src/lib.rs` (`#![forbid(unsafe_code)]`)
- Create: `packages/modules/platform_billing/src/migrations.rs` (Core global/plans/coupons/mandates/subscriptions/overrides/wallets/usage tables + indexes)
- Create: `packages/modules/platform_billing/src/migrations_ledger.rs` (Cycles/invoices/credit notes/partners/fee rules/ledger/LDCs/payout batches/snapshots/events/webhooks + `SCHEMA_VERSION = 1`)
- Create: `packages/modules/platform_billing/src/models.rs` (Status enums `PlatformSubscriptionState`, `PlatformCycleStatus`, `PlatformMandateStatus`, `PlatformChargeMode`, `PlatformFeeMode`, `PlatformGstTreatment`, `QuotaDecision`, core DTOs `PlatformGlobalControlsDto`, `PlatformPlanDto`, `TenantPlatformSubscriptionDto`, `TenantEntitlementOverridesDto`, `PlatformMandateDto`, `PlatformCryptoKeys`)
- Create: `packages/modules/platform_billing/src/models_ops.rs` (Cycle, invoice, credit note, wallet, quota usage, heatmap, analytics DTOs)
- Create: `packages/modules/platform_billing/src/models_ledger.rs` (Partner, fee rule, ledger entry, LDC, payout batch DTOs)
- Create: `packages/modules/platform_billing/src/inputs.rs` (Create/Update/Filter input structs)
- Create: `packages/modules/platform_billing/src/validators.rs` (FSM transition matrices, zero hardcoded plan restrictions, PAN/GSTIN/INR/currency/fee/TDS/RBI validation)
- Create: `packages/modules/platform_billing/src/test_sqlite.rs`, `packages/modules/platform_billing/src/tests_engine_repo.rs`

- [ ] **Step 1 (RED):** Write schema/migration & FSM validation tests in `tests_engine_repo.rs` asserting 18 tables create cleanly, `D1` safe bounds, and illegal FSM transitions fail closed.
- [ ] **Step 2 (GREEN):** Implement crate manifest, `migrations*.rs`, `models*.rs`, `inputs.rs`, `validators.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline` & `cargo clippy -p storeos-platform-billing --all-targets --offline -- -D warnings`.

---

## Task 3: Row Decoders, Repositories & Financial Engines (`GST 998314`, `Credit Note Netting`, `Quotas`, `Fees/TDS`, `Analytics`)

**Files:**
- Create: `packages/modules/platform_billing/src/decoders.rs`, `packages/modules/platform_billing/src/decoders_ledger.rs`
- Create: `packages/modules/platform_billing/src/repository.rs`, `packages/modules/platform_billing/src/repository_cycles.rs`, `packages/modules/platform_billing/src/repository_ledger.rs`
- Create: `packages/modules/platform_billing/src/engine_tax_invoice.rs` (SAC `998314`, Rule 46(b) `<= 16`-char `BIL/{fy}/{seq:04}` / `CN/{fy}/{seq:04}`, LUT `SEZ_WOP`/`OVERSEAS_EXPORT` validation, GSTR-1 INR FX equiv, negative-line IRP credit-note absorption via `storeos-tax::engine_calc`)
- Create: `packages/modules/platform_billing/src/engine_quotas.rs` (Effective limit = base + addon with `-1` unlimited, TZ-aligned `YYYY-MM` period key & reset timestamp, `overage_rates_json` per-currency resolver via `rust_decimal`)
- Create: `packages/modules/platform_billing/src/engine_fees_tds.rs` (3-tier fee precedence + tiered slabs + min/max clamps + `194-O`/`194H` TDS + anti-over-refund floor math)
- Create: `packages/modules/platform_billing/src/engine_analytics.rs` (Zero-float MRR normalization across `Day/Week/Month/Quarter/Year`, ARPU across ALL dynamic active paid plans)
- Create: `packages/modules/platform_billing/src/tests_gst_credit_notes_fx.rs`

- [ ] **Step 1 (RED):** Write engine & repo tests in `tests_engine_repo.rs` + `tests_gst_credit_notes_fx.rs` covering LUT valid vs expired, B2CL `> 1L`, Rule 46(b) `<= 16`-char invoice format, negative-line IRP absorption, cross-currency overage calculation, MRR normalization across dynamic plans, and round-trip SQLite decoders.
- [ ] **Step 2 (GREEN):** Implement decoders, repos (`<= 90` bound params, `<= 450` lines/file), and engines.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline` + clippy check.

---

## Task 4: Global Controls, 100% Dynamic Plan Versioning, Coupons & Sealed e-Mandate Vault

**Files:**
- Create: `packages/modules/platform_billing/src/service.rs`, `packages/modules/platform_billing/src/service_helpers.rs`, `packages/modules/platform_billing/src/service_plans.rs`, `packages/modules/platform_billing/src/service_mandates.rs`
- Create: `packages/modules/platform_billing/src/tests_plans_coupons_snapshots.rs`

- [ ] **Step 1 (RED):** Write TDD tests verifying:
  - Zero fixed plans: creating custom plans at `₹0` Free, `₹799` Festival, `₹25,000` Enterprise with `-1` unlimited AI builds & custom `custom_quotas_json` keys works with zero hardcoded enum restrictions.
  - Updating plan commercial price bumps `(plan_key, plan_version + 1)` cleanly.
  - Coupon `%` capped at `max_discount_minor`, redemption cap OCC check, `stack_with_intro = 0` deferral.
  - Sealed e-Mandate vault encrypts gateway token/customer ID via `seal_secret_v2`, indexes blind HMAC, redacts secrets, and rejects duplicate active mandates.
- [ ] **Step 2 (GREEN):** Implement `service_helpers.rs`, `service_plans.rs`, `service_mandates.rs`, `service.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline` + clippy.

---

## Task 5: Tenant Subscriptions Lifecycle, Same/Cross-Cadence Proration, Over-Limit Downgrade Guard, Unhalt & Clone Shield

**Files:**
- Create: `packages/modules/platform_billing/src/service_lifecycle.rs`, `packages/modules/platform_billing/src/service_lifecycle_switches.rs`

- [ ] **Step 1 (RED):** Add tests in `tests_plans_coupons_snapshots.rs` for:
  - Self-serve signup (when `self_signup_enabled`), `Trial` (`stores = Trial`), Free `₹0` (`stores = Active`), Paid non-trial (`Incomplete`, `stores = Halted` until `confirm_initial_checkout` even when store starts Halted!).
  - Tarikh anchor `31 Jan -> 28 Feb -> 31 Mar` preservation, plus `DAY`/`WEEK` plans.
  - Same-cadence upgrade/downgrade proration, cross-cadence `MONTH -> YEAR` switch, over-quota downgrade rejection (`DOWNGRADE_QUOTA_EXCEEDED`), and `is_grandfathered = 1` price/quota freeze.
  - `unhalt_tenant` restoring exact state (`Trial` / `Active` / `PastDueGrace` with fresh grace days) and rejecting `Canceled`; `on_store_domain_changed` clearing `billing_client_secret_hmac`.
- [ ] **Step 2 (GREEN):** Implement `service_lifecycle.rs` & `service_lifecycle_switches.rs` syncing `stores.subscription_state` via `StoreService::sync_platform_subscription_state`.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline`.

---

## Task 6: Hard/Soft Quotas, Prepaid Usage Wallet (`topup_usage_wallet` + GST), Capped Postpaid Flex & Metering

**Files:**
- Create: `packages/modules/platform_billing/src/service_quotas.rs`
- Create: `packages/modules/platform_billing/src/tests_quotas_wallet_metering.rs`

- [ ] **Step 1 (RED):** Write tests covering:
  - Plan limit + `tenant_entitlement_overrides` add-ons + `-1` unlimited.
  - Prepaid wallet `topup_usage_wallet` generates SAC `998314` GST invoice once, then `check_and_consume_quota` debits wallet with `0` extra GST even when `flex_overage_enabled == 0`!
  - Postpaid `flex_overage_enabled == 1` accrues `current_period_overage_minor` up to `flex_overage_cap_minor`, denying with `Denied { retry_after_secs, reset_at_ms }` above cap.
  - `idempotency_key` dedup prevents double-charging retries; `Halted` blocks runtime quota consumption; `api_rpm_limit` enforces `LinearizableKey::RateLimit`.
- [ ] **Step 2 (GREEN):** Implement `service_quotas.rs` using `LockCoordinator` + OCC wallet/usage counters.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline`.

---

## Task 7: RBI 24h Pre-Debit Shield, ₹15k AFA CIT Fallback, Dunning Sweeps, Unpaid-First Credit Notes & Webhooks

**Files:**
- Create: `packages/modules/platform_billing/src/service_sweep.rs`, `packages/modules/platform_billing/src/service_sweep_renewals.rs`, `packages/modules/platform_billing/src/service_outcomes.rs`, `packages/modules/platform_billing/src/webhooks.rs`
- Create: `packages/modules/platform_billing/src/tests_mandates_rbi_dunning.rs`, `packages/modules/platform_billing/src/tests_rbac_webhooks_race.rs`

- [ ] **Step 1 (RED):** Write tests for:
  - RBI 24h Pre-Debit notice emission + block before lead window elapsed; `> ₹15,000` AFA / missing mandate `CIT_CHECKOUT` fallback; `B2B_NET_TERMS` staying `ACTIVE` until `due_at_ms`.
  - Trial expiry -> `PastDueGrace` -> dunning backoff `1d->2d->4d->7d` -> `Halted` (synced to `stores`), plus `no_dunning_followup` & `1`-cycle late-fire outage cap & missing deleted store auto-cancel without aborting batch.
  - `issue_credit_note` reducing unpaid invoice `outstanding_minor` + cycle `total_due_minor` first before crediting excess to `credit_balance_minor`.
  - `process_signed_webhook` rejecting future timestamps (`> now + 300s`), bad HMAC, domain mismatch, phantom dedup on failed state transition, and `RaceSqlStore` concurrent renewal lease / webhook replay protection.
- [ ] **Step 2 (GREEN):** Implement `service_sweep.rs`, `service_sweep_renewals.rs`, `service_outcomes.rs`, `webhooks.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-platform-billing --offline`.

---

## Task 8: GMV Fee Precedence, Partner/Creator `194-O` TDS, LDC Restore, `Unresolved` Payouts, Unit Economics & Final Gates

**Files:**
- Create: `packages/modules/platform_billing/src/service_payouts.rs`
- Modify: `packages/modules/platform_billing/src/service.rs` (final clean facade delegating all methods)
- Create: `packages/modules/platform_billing/src/tests_gmv_fees_tds_payouts.rs`
- Create: `C:\Users\satya\.gemini\antigravity\brain\4c6eee2f-5569-4656-bb5e-c729ebccb92f\platform_billing_walkthrough.md`

- [ ] **Step 1 (RED):** Write tests covering:
  - 3-tier fee precedence (`platform_fee_rules` -> `override_gmv_fee_bps` -> plan), commission refresh superseding stale unbatched rows (`SUPERSEDED`), and proportional floor-rounded refund reversals.
  - Partner dynamic shares (e.g. `80/20`, `70/30`), PAN vs no-PAN TDS (`1%` vs `5%`), FY threshold + LDC OCC utilization (`utilized_minor`), AND **`FAILED` payout atomically restoring LDC `utilized_minor`**.
  - Standalone `shop_id = NULL` partner negative balance recorded on `platform_partners.receivable_balance_minor` (never touching merchant subscription!), merchant GMV negative balance carried via `CycleKind::ReceivableRecovery`.
  - `AMBIGUOUS` payout -> `UNRESOLVED` locking batch + entries against double payout; `capture_daily_revenue_snapshot` + `get_unit_economics` computing dynamic multi-plan MRR/ARR/ARPU cleanly.
- [ ] **Step 2 (GREEN):** Implement `service_payouts.rs` + final `service.rs` facade.
- [ ] **Step 3 (Stage-2 & Stage-3 20-Repo Audit + All Offline Gates):**
  - Run file line-count & pattern audit (`<= 450` lines/file, `0` `mod.rs`, `0` `f32`/`f64`, `0` `unsafe`, `0` prod `unwrap/expect/panic!`, `0` hardcoded plan tiers).
  - Run `cargo clippy --workspace --all-targets --offline -- -D warnings`.
  - Run `cargo test --workspace --offline`.
  - Run `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.
