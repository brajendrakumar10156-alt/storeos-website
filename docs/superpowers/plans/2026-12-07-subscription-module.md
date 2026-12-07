# StoreOS V2 Subscription (`storeos-subscription`) Implementation Plan (Hinglish)

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` (inline execution, zero subagent spawns per user directive) to implement this plan task-by-task under strict `superpowers:test-driven-development`. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** StoreOS V2 mein pure-Rust, Cloudflare Workers WASM & D1 SQLite ready **Storefront Buyer Recurring Subscription Engine (`storeos-subscription`)** + reusable shared **`storeos-mod-common::billing_math`** + **`storeos-kernel`** IDs/keys/RBAC/redaction/events end-to-end implement aur verify karna.

**Architecture:** `Option 3` (Shopify-style Commerce Subscriptions decoupled from `storeos-order`, keeping `platform_billing` cleanly separate later) + **Tarikh Default & Days Support**: `MONTH/QUARTER/YEAR` default exact calendar `anchor_day` tarikh (`31 Jan -> 28/29 Feb -> 31 Mar`) preserve karega aur `DAY/WEEK` fixed day intervals chalayega. Shared zero-float calendar recurrence, `i128` bps/`rust_decimal` proration, aur retry backoff helpers `storeos-mod-common::billing_math` mein rahenge taaki `0%` duplicate code ho. Acyclic Cargo DAG: `kernel <- common <- (store, currency, customer, payment, tax, notification, locking) <- subscription`.

**Tech Stack:** Rust 2024 (`1.91`), `storeos-kernel`, `storeos-mod-common`, `chrono = "0.4.45"` (`alloc` only), `rust_decimal = "1.43.0"`, `aes-gcm`, `hmac`, `sha2`, `hex`, `constant_time_eq`, `zeroize`, `ulid`, `strum`, `thiserror`, `futures`, `rusqlite = "0.40.2"` (dev-only real SQLite + `RaceSqlStore` tests). Zero online fetches (`--offline` only).

**Spec:** [2026-12-07-subscription-module-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-07-subscription-module-design.md)

---

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har `.rs` file strictly `<= 450` lines, `0` floats (`f32`/`f64`) anywhere.
- Production code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` indexing (`clippy::indexing_slicing` clean across `--all-targets`).
- `packages/*` mein `0` competitor names aur `0` copied OSS code.
- `0` SQL `FOREIGN KEY` constraints (`links_registry.rs` mein logical edges register honge).
- Har D1/SQLite batch mein `<= 90` bound `?` params/stmt, `<= 100` stmts/batch, mandatory `LIMIT` (`PageSize`), atomic `CASE WHEN changes() = 1` OCC abort guards, aur `commit_with_outbox`.
- Windows disk clean build ke liye `$env:CARGO_INCREMENTAL='0'` ke saath run karein.
- Final offline gates after last edit:
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`

---

## Review Focus (Top 5 Spec Edge Cases Pinned to Tests)

1. **February / Leap-Year & 31-Tarikh Anchor Preservation:** `31 Jan -> 28/29 Feb -> 31 Mar` anchor Kabhi `28` par permanently shift nahi hona chahiye; `follow_calendar_months = true` hamesha 1st-of-month align rahe — **pinned in Task 2 (`billing_math::tests`) & Task 5 (`tests_plans_calendar_proration.rs`)**.
2. **RBI 24-Hour Pre-Debit & AFA ₹15,000 Fallback:** Missing pre-debit notification ya `< 24h` lead time par MIT debit BLOCK ho, aur amount `> auto_debit_afa_limit_minor` ya `> mandate.max_amount_minor` par silent fail ke bajay `AwaitingCustomerAction` (`CIT_CHECKOUT`) bane — **pinned in Task 6 (`tests_rbi_mandate_dunning.rs`)**.
3. **End-of-Term Cancel/Pause Precedence Before Renewal Charge:** `cancel_at_period_end = 1` ya `pause_scheduled_at_ms <= now_ms` wale subscription par `sweep_due_renewals` bill kaatne se PEHLE status `Canceled` / `Paused` transition kare — **pinned in Task 6 (`tests_rbi_mandate_dunning.rs`)**.
4. **D1 Atomic OCC, Concurrent Sweep Lease & Webhook Replay Shield:** Two concurrent Workers (`RaceSqlStore` + `LinearizableLock`) double-debit ya stale `version` par fail-closed conflict dein; cross-provider webhook, expired timestamp (> 300s), aur bad HMAC reject ho — **pinned in Task 7 (`tests_security_webhooks_race.rs`)**.
5. **Customer IDOR, Min-Cycle Lock-in & Zero-Plaintext Secrets:** Doosre customer ki subscription mutate karne par `Forbidden`; `completed_cycles < min_cycles` par buyer cancel block; masked instrument aur `strip_restricted_fields` sabhi sealed/hmac/portal secrets strip kare — **pinned in Tasks 1, 5, 7**.

---

## Task 1: Workspace Manifest, `storeos-kernel` & `storeos-rbac` Subscription Foundation

**Files:**
- Modify: `Cargo.toml` (`members` += `"packages/modules/subscription"`, `[workspace.dependencies]` += `storeos-subscription`)
- Create: `packages/core/kernel/src/types/ids_subscription.rs` (8 TypedIds: `SubscriptionPlanId`, `SubscriptionPlanItemId`, `SubscriptionMandateId`, `SubscriptionId`, `SubscriptionItemId`, `SubscriptionCycleId`, `SubscriptionInvoiceId`, `SubscriptionEventId`)
- Modify: `packages/core/kernel/src/types/ids.rs`, `packages/core/kernel/src/types.rs` (re-export `ids_subscription::*`, keeping `ids.rs <= 450` lines)
- Modify: `packages/core/kernel/src/types/keys.rs` (`LinearizableKey::{SubscriptionSweepLease, SubscriptionCycleCharge, SubscriptionWebhookDedup}`, `requires_linearizable_store()`, `to_scoped_key()`)
- Create: `packages/core/kernel/src/rbac_subscription.rs` (`SUBSCRIPTION_POLICY_RESOURCES`, `is_storefront_subscription_allowed`, `is_webhook_subscription_allowed`)
- Modify: `packages/core/kernel/src/rbac.rs`, `packages/core/kernel/src/lib.rs` (wire `rbac_subscription`, keep `rbac.rs <= 450` lines)
- Modify: `packages/core/kernel/src/rbac_filter.rs` (add `"provider_mandate_token_sealed"`, `"provider_mandate_ref_hmac"`, `"provider_customer_id_sealed"`, `"portal_client_secret_hmac"`, `"customer_ip_hash"` to `SECRET_CREDENTIAL_FIELDS` & `public_hidden_fields`)
- Modify: `packages/core/kernel/src/events.rs`, `packages/core/kernel/src/events_aggregator.rs` (11 `DomainEvent::Subscription*` variants + `shop_id()` / `event_name()`)
- Modify: `packages/modules/rbac/src/presets.rs` (add `"subscription:*"`, `"subscription_plan:*"`, `"subscription_cycle:*"`, `"subscription_invoice:*"`, `"subscription_mandate:read"` for `Manager`, read/update support for `Support`, invoice/read for `Ca`)
- Create: `packages/core/kernel/src/tests_subscription_kernel.rs` (unit tests for IDs, keys, storefront/webhook RBAC, redaction, events)

**Interfaces:**
- Produces: All 8 subscription `TypedId` types, 3 `LinearizableKey` variants, RBAC storefront/staff/webhook policies, redacted secret fields, 11 `DomainEvent` variants.

- [ ] **Step 1 (RED):** Write failing tests in `packages/core/kernel/src/tests_subscription_kernel.rs` & wire `mod tests_subscription_kernel;` in `kernel/src/lib.rs`, plus assertion in `rbac/src/presets.rs`. Verify compile/test fails (`cargo test -p storeos-kernel -p storeos-rbac --offline`).
- [ ] **Step 2 (GREEN):** Implement `ids_subscription.rs`, `keys.rs`, `rbac_subscription.rs`, `rbac.rs`, `rbac_filter.rs`, `events.rs`, `events_aggregator.rs`, `rbac/src/presets.rs`, and `Cargo.toml` (only workspace dependency metadata; scaffold crate manifest only in Task 3 or keep `Cargo.toml` member addition aligned cleanly when crate `Cargo.toml` exists — wait: rule: add `"packages/modules/subscription"` to root `Cargo.toml` in Task 3 alongside `subscription/Cargo.toml` so `cargo test -p storeos-kernel` compiles cleanly in Task 1!).
- [ ] **Step 3:** Run `cargo test -p storeos-kernel -p storeos-rbac --offline` & check every touched `.rs` file `<= 450` lines. Expected: PASS (`0` warnings).

---

## Task 2: `storeos-mod-common::billing_math` & `links_registry` (Shared Zero-Float Calendar & Proration Engine)

**Files:**
- Modify: `packages/modules/common/Cargo.toml` (add `chrono.workspace = true`, `rust_decimal.workspace = true`)
- Create: `packages/modules/common/src/billing_math.rs` (`BillingInterval`, `AnchorDayPolicy`, `ProrationBreakdown`, `advance_billing_period`, `compute_proration_delta`, `compute_dunning_backoff_ms`, `compute_rbi_pre_debit_at_ms`, `compute_india_fy_label`, unit tests)
- Modify: `packages/modules/common/src/links_registry.rs` (add 10 subscription decoupled logical links)
- Modify: `packages/modules/common/src/lib.rs` (export `billing_math` items)

**Interfaces:**
- Consumes: `chrono::{DateTime, Datelike, FixedOffset, NaiveDate, TimeZone}`, `rust_decimal::{Decimal, RoundingStrategy}`, `storeos_kernel::types::{EngineError, Paise}`.
- Produces:
  - `BillingInterval::{Day, Week, Month, Quarter, Year}`
  - `AnchorDayPolicy::{SubscriptionStart, MonthStartFirst, CustomDay}`
  - `advance_billing_period(anchor_day: u8, current_start_ms: i64, tz_offset_secs: i32, interval: BillingInterval, interval_count: u32, follow_calendar_months: bool) -> Result<(i64, i64), EngineError>`
  - `compute_proration_delta(old_period_minor: Paise, new_period_minor: Paise, period_start_ms: i64, switch_at_ms: i64, period_end_ms: i64) -> Result<ProrationBreakdown, EngineError>`
  - `compute_dunning_backoff_ms(attempt_no: u32) -> i64`
  - `compute_india_fy_label(ts_ms: i64, tz_offset_secs: i32) -> Result<String, EngineError>`

- [ ] **Step 1 (RED):** Add unit tests in `packages/modules/common/src/billing_math.rs` covering:
  - `31 Jan -> 28 Feb (2025) / 29 Feb (2024 leap) -> 31 Mar` anchor preservation (`Tarikh` default).
  - `DAY` (`15` days) & `WEEK` (`2` weeks = `14` days) refill cadence (`Days` option).
  - `follow_calendar_months = true` snapping end to calendar month-end.
  - Exact integer/`rust_decimal` upgrade delta (`₹500 -> ₹1000` at 50% remaining = `₹250` charge) & downgrade credit (`₹1000 -> ₹500` at 50% remaining = `₹250` credit carry-forward).
  - Dunning backoff `1d -> 2d -> 4d -> 7d` capped & India FY label (`Mar 2026 -> "25-26"`, `Apr 2026 -> "26-27"`).
  Run `cargo test -p storeos-mod-common --offline` -> confirm RED.
- [ ] **Step 2 (GREEN):** Implement `billing_math.rs` (`<= 450` lines, zero `f32`/`f64`) + `links_registry.rs` edges.
- [ ] **Step 3:** Run `cargo test -p storeos-mod-common --offline` -> Expected: ALL PASS.

---

## Task 3: `storeos-subscription` Crate Scaffold, Migrations (`9` Tables), Models, Inputs & Validators

**Files:**
- Modify: `Cargo.toml` (`members` += `"packages/modules/subscription"`, `[workspace.dependencies]` += `storeos-subscription`)
- Create: `packages/modules/subscription/Cargo.toml`
- Create: `packages/modules/subscription/src/lib.rs` (`#![forbid(unsafe_code)]`)
- Create: `packages/modules/subscription/src/migrations.rs` (9 zero-FK tables + indexes, `SCHEMA_VERSION = 1` via `apply_versioned_migrations`)
- Create: `packages/modules/subscription/src/models.rs` (`SubscriptionStatus`, `CycleStatus`, `MandateStatus`, `MandateKind`, `MandateUsageMode`, `InvoiceTiming`, `ChargeMode`, `ProrationBehavior`, `PauseOption`, `CancelOption`, `SubscriptionCryptoKeys`, `SubscriptionPlanDto`, `SubscriptionPlanItemDto`, `SubscriptionMandateDto`, `CustomerSubscriptionDto`, `SubscriptionItemDto`)
- Create: `packages/modules/subscription/src/models_ops.rs` (`SubscriptionCycleDto`, `SubscriptionInvoiceDto`, `SubscriptionInvoiceLineSnapshot`, `SubscriptionEventDto`, `SubscriptionEstimateDto`, `BillingHeatmapCellDto`, `SweepReportDto`, `WebhookProcessOutcome`)
- Create: `packages/modules/subscription/src/inputs.rs` (`CreatePlanInput`, `UpdatePlanInput`, `PlanItemInput`, `RegisterMandateInput`, `SubscribeCustomerInput`, `ConfirmCheckoutInput`, `SwitchPlanInput`, `UpdateSubscriptionItemsInput`, `PauseSubscriptionInput`, `CancelSubscriptionInput`, `RecordRenewalOutcomeInput`, `SubscriptionWebhookInput`, filters)
- Create: `packages/modules/subscription/src/validators.rs` (FSM transition matrix validators, HSN/SAC check, monotonic cadence bounds, `pre_debit_lead_hours >= 24` when RBI enabled, `auto_debit_afa_limit_minor > 0`, metadata secret guard)
- Create: `packages/modules/subscription/src/test_sqlite.rs` (real `rusqlite` `SqliteTestStore` + `RaceSqlStore` initializing `kernel` + all dep migrations cleanly!)

**Interfaces:**
- Consumes: `storeos-kernel`, `storeos-mod-common`, `storeos-store`, `storeos-currency`, `storeos-customer`, `storeos-payment`, `storeos-tax`, `storeos-notification`, `storeos-locking`.
- Produces: Schema `v1`, validated domain types, FSM guards, `rusqlite` multi-module test harness.

- [ ] **Step 1 (RED):** Create `Cargo.toml`, minimal `lib.rs`, `models.rs`/`inputs.rs` stubs, and migration/FSM/validator smoke tests in `test_sqlite.rs` asserting migration creates all 9 tables + legal/illegal `SubscriptionStatus` & `CycleStatus` jumps + invalid `pre_debit_lead_hours < 24` rejection. Run `cargo test -p storeos-subscription --offline` -> RED.
- [ ] **Step 2 (GREEN):** Implement complete `migrations.rs`, `models.rs`, `models_ops.rs`, `inputs.rs`, `validators.rs` (each `<= 450` lines).
- [ ] **Step 3:** Run `cargo test -p storeos-subscription --offline` -> PASS.

---

## Task 4: Decoders, Repositories & GST Invoice / Schedule Engines

**Files:**
- Create: `packages/modules/subscription/src/decoders.rs` (fail-closed row decoders -> DTOs)
- Create: `packages/modules/subscription/src/repository.rs` (SQL for `plans`, `plan_items`, `mandates`, `subscriptions`, `subscription_items`; OCC `CASE WHEN changes() = 1`)
- Create: `packages/modules/subscription/src/repository_cycles.rs` (SQL for `cycles`, `invoices`, `invoice_counters`, `events`, `webhook_events`)
- Create: `packages/modules/subscription/src/engine_tax_invoice.rs` (Subscribe-&-Save `bps` discount, India CGST==SGST / IGST line math reusing `storeos-tax::engine_calc` + non-GST fallback, HSN summary, gapless `SUB/{FY}/{SEQ}` counter formatting, late fee math)
- Create: `packages/modules/subscription/src/engine_schedule.rs` (Pre-debit notice timestamp computation, overdue grace window check, late-fire outage catch-up cap planner, 12-month heatmap generator)

**Interfaces:**
- Consumes: `storeos-mod-common::billing_math`, `storeos-tax::engine_calc`, `repository` traits.
- Produces: Pure deterministic GST invoice calculator, 12-month heatmap planner, and OCC SQL statement builders.

- [ ] **Step 1 (RED):** Add unit + SQLite repository tests verifying: exact intrastate CGST == SGST odd-paisa split (`1 paisa` in `round_off_minor`), interstate IGST, non-GST 0-tax fallback, atomic `subscription_invoice_counters` gapless increment, and `engine_schedule` 12-period heatmap (`paid | overdue | planned | paused | cancel_scheduled`). Run -> RED.
- [ ] **Step 2 (GREEN):** Implement `decoders.rs`, `repository.rs`, `repository_cycles.rs`, `engine_tax_invoice.rs`, `engine_schedule.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-subscription --offline` -> PASS.

---

## Task 5: Plans, Items, Sealed Mandate Vault & Subscription Lifecycle / Proration Services (`Tests Suite 1`)

**Files:**
- Create: `packages/modules/subscription/src/service_plans_mandates.rs` (`create_plan`, `update_plan`, `get_plan`, `list_plans`, `upsert_plan_item`, `remove_plan_item`, `register_or_confirm_mandate` sealing token via `seal_with_tenant_dek` + `hmac`, `list_customer_mandates`, `revoke_mandate`)
- Create: `packages/modules/subscription/src/service_lifecycle.rs` (`subscribe_customer` verifying `stores` & `customers.status == ACTIVE`, trial/setup fee handling, 15-min `portal_client_secret` issue + `confirm_initial_checkout`, `get_subscription`, `list_subscriptions`, `update_subscription_items`, `pause_subscription`, `resume_subscription`, `skip_next_cycle`, `cancel_subscription`, `restart_subscription`, `preview_subscription_estimate`, `switch_subscription_plan`, `get_billing_schedule_preview`)
- Create: `packages/modules/subscription/src/service.rs` (`SubscriptionService` facade)
- Create: `packages/modules/subscription/src/tests_plans_calendar_proration.rs` (`rusqlite` E2E tests covering: multi-item plans + addons, frozen/suspended store & customer rejection, Feb 28/29 -> Mar 31 anchor preservation, Days 15/45 refill plans, trial + setup fee, immediate upgrade proration charge vs downgrade credit carry-forward, Pause/Skip/Min-Cycle cancel lock-in & EndOfTerm flags, buyer IDOR isolation)

**Interfaces:**
- Produces: Full Plan/Item/Mandate/Lifecycle/Proration public API on `SubscriptionService`.

- [ ] **Step 1 (RED):** Write comprehensive `tests_plans_calendar_proration.rs` -> verify compile/test failure.
- [ ] **Step 2 (GREEN):** Implement `service_plans_mandates.rs`, `service_lifecycle.rs`, `service.rs`, export in `lib.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-subscription --offline` -> ALL PASS.

---

## Task 6: RBI 24h Pre-Debit Shield, Lock-Guarded Billing Sweep, Dunning, Webhooks & Concurrency Race Proofs (`Suites 2 & 3`)

**Files:**
- Create: `packages/modules/subscription/src/service_billing_sweep.rs` (`sweep_pre_debit_notices` firing `NotificationModuleService` + Outbox `SubscriptionPreDebitDue`, `sweep_due_renewals` protected by `LockCoordinator` + `EndOfTerm` cancel/pause precedence + AFA/mandate-cap MIT->CIT fallback + late-fire cap, `record_renewal_outcome` dunning retry `1d->2d->4d->7d` & grace expiry, `list_subscription_cycles`, `list_subscription_invoices`, `attach_order_and_gst_invoice`)
- Create: `packages/modules/subscription/src/webhooks.rs` (`process_signed_webhook` checking `Actor::WebhookVerifier`, `verify_webhook_with_replay_window`, `LinearizableKey::SubscriptionWebhookDedup` `set_nx_once`, `subscription_webhook_events` unique constraint, and MIT/CIT payment reconciliation)
- Create: `packages/modules/subscription/src/tests_rbi_mandate_dunning.rs` (Tests: RBI 24h pre-debit notice required before MIT debit, notification dispatch, ₹15,000 AFA fallback to CIT checkout link, credit carry-forward auto-settling next cycle, dunning exponential retries + grace exhaustion -> `Expired` / `Unpaid`, End-of-Term cancel/pause taking precedence over renewal charge, late-fire outage cap)
- Create: `packages/modules/subscription/src/tests_security_webhooks_race.rs` (Tests: `RaceSqlStore` concurrent `sweep_due_renewals` proving zero double-charge, sealed mandate zero plaintext leakage under `strip_restricted_fields`, tampered HMAC / stale >300s replay webhook fail-closed, cross-customer IDOR, expired `portal_client_secret` rejection, `attach_order_and_gst_invoice` OCC)

- [ ] **Step 1 (RED):** Write `tests_rbi_mandate_dunning.rs` and `tests_security_webhooks_race.rs` -> verify RED.
- [ ] **Step 2 (GREEN):** Implement `service_billing_sweep.rs`, `webhooks.rs`, wire into `service.rs` & `lib.rs`.
- [ ] **Step 3:** Run `cargo test -p storeos-subscription --offline` -> ALL PASS.

---

## Task 7: Final Verification, Stage-3 20-Repo Parity Audit, Line-Budget Check & Full Offline Workspace Gates

- [ ] **Step 1 (Self-Review & Line Count Audit):** Verify `0` `mod.rs`, `#![forbid(unsafe_code)]`, every modified/created `.rs` file `<= 450` lines, `0` competitor strings inside `packages/*`, `0` `f32`/`f64`, `0` SQL FKs, `<= 90` params/stmt, `0` prod `unwrap/expect/panic`.
- [ ] **Step 2 (Stage-3 20-Repo Cross-Check):** Re-verify parity against `hyperswitch` (MIT/CIT, client_secret TTL, invoice dedup), `erpnext` (multi-plan items, calendar alignment, grace period, late-fire cap, heatmap), `odoo` (anchor clamp), `shopware` (`supports_recurring`), and RBI/India GST rules.
- [ ] **Step 3 (Final Mandatory Commands):**
  - `$env:CARGO_INCREMENTAL='0'`
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`
- [ ] **Step 4:** Write final walkthrough summarizing verified results, self-review findings (if any fixed via RED->GREEN), and exact test counts from tool output.
