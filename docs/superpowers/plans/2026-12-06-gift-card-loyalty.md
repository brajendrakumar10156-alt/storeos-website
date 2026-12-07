# `storeos-gift-card` + `storeos-loyalty` Implementation Plan (Hinglish)

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` (Hybrid Mode: Native task-by-task TDD + Stage-2 20-Repo verification + 2 Fresh Checkpoint Reviewers after GiftCard completion and final Workspace verification) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pure-Rust, Cloudflare Workers WASM & D1 SQLite compatible multi-tenant `storeos-gift-card` (`packages/modules/gift_card`) aur `storeos-loyalty` (`packages/modules/loyalty`) crates build karna — plus clean additive upgrades in `storeos-kernel`, `storeos-tax` (India CGST Sec 12(4) `SPV` vs `MPV` vouchers), `storeos-customer` (store-credit convert & `loyalty_*` sync/merge/DPDP scrub), `storeos-cart`, aur `storeos-order` (mixed-tender partial returns + `CodRefundMode::StoreWalletOnly` split).

**Architecture:** `Approach A` — 2 clean decoupled sibling crates sharing `store_db`:
1. `storeos-gift-card` manages hashed bearer/assigned gift cards (`code_hmac` via Crockford Base32 CSPRNG `getrandom`, optional PIN `Argon2idEdge` + brute-force lockout, custom `gift_card_designs`, `gift_card_batches` <= 90-param D1 chunks, 2-phase `gift_card_holds` w/ stale incomplete-cart auto-release, immutable double-entry `gift_card_transactions`, original-card guest-safe refunds, Apple/Google Wallet pass manifest JSON, SPV/MPV tax metadata, and scheduled delivery outbox envelopes).
2. `storeos-loyalty` manages currency-bound multi-tier `loyalty_programs`, `loyalty_tiers` (`rank`, `min_spend_minor = 0` floor, integer `bps` multipliers), `loyalty_rules`, `loyalty_rewards` (`CHECKOUT_CREDIT` / `STORE_CREDIT_CONVERT` / pre-tax `COUPON_DISCOUNT` & `FREE_SHIPPING`), FIFO expiring `loyalty_points_lots`, `loyalty_spend_events` (rolling windows & downgrades), two-phase `loyalty_holds`, and configurable order cancel/return clawbacks (`ALLOW_NEGATIVE_DEBT` vs `BLOCK_CANCEL_IF_SPENT`).

**Tech Stack:** Rust 2024 (`1.91`), `storeos-kernel` (crypto/HMAC/breaker/bucket/RBAC/audit/D1), `storeos-mod-common`, `storeos-customer`, `storeos-tax`, `storeos-cart`, `storeos-order`, `rust_decimal = "1.43.0"`, `chrono = "0.4.45"`, `strum = "0.28.0"`, `constant_time_eq`, `zeroize`, `getrandom`, `rusqlite` real SQLite integration tests (`--offline`, `CARGO_INCREMENTAL=0`).

**Spec:** [2026-12-06-gift-card-loyalty-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-gift-card-loyalty-design.md)

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har touched/created `.rs` file strictly `<= 450` lines, `0` floats (`f32`/`f64`).
- Production code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` indexing.
- `packages/*` ke andar `0` competitor brand names (`GPL`/`AGPL`/`LGPL` repos se sirf clean-room behavior cross-check).
- Har SQLite/D1 `.exec_batch_atomic` write mein `<= 90` params/stmt, `<= 100` stmts/batch, mandatory `LIMIT` (`PageSize`), aur `CASE WHEN changes() = 1` / `rows_affected` check.
- `CARGO_INCREMENTAL=0` + strict `--offline` commands across all test/clippy/wasm builds.
- Mandatory post-final-edit gates: `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.

## Review Focus

1. **Zero-Plaintext Gift Card Timing & Brute-Force Oracle:** Galat code lookup par bhi dummy hash/KDF work chale aur store/guest dono ko ek hi `INVALID_GIFT_CARD_OR_PIN` error mile; 5 galat PIN attempts par exponential DB lockout trigger ho + `rbac_filter` sabhi secret fields scrub kare — pinned in Task 3 & Task 4 (`tests_gift_card_security_gst.rs`).
2. **Double-Spend Concurrent Checkout Hold & Stale Cart Stealing:** Do concurrent checkouts ek hi gift card (ya loyalty account) ko capture na kar sakein (D1 OCC version conflict abort), jabki naya checkout stale expired/incomplete `CART` hold ko safely release kar sake — pinned in Task 4 & Task 6 (`tests_gift_card_holds_refunds_batches.rs`, `tests_loyalty_clawback_rewards_merge.rs`).
3. **India GST SPV vs MPV + Mixed-Tender Partial Return Split:** `SPV` purchase par HSN rate se tax lage par `hsn_code`-matched redeem par `GstInvoice` `spv_pretaxed_offset_minor` double-tax na hone de; aur `UPI + GiftCard + LoyaltyPoints` mixed return par reverse split (`Cash -> GiftCard -> Loyalty`) + `CodRefundMode::StoreWalletOnly` COD-cash-only wallet separation sahi chale — pinned in Task 2 & Task 4 (`tax` & `order` tests + `gift_card`).
4. **FIFO Point-Lot Expiry & Return Clawback (`ALLOW_NEGATIVE_DEBT` vs `BLOCK_CANCEL_IF_SPENT`):** Earliest-expiring lot pehle consume ho; earned points spend hone ke baad return par strict mode reject kare (`LOYALTY_POINTS_ALREADY_REDEEMED`) jabki flexible mode negative `debt_points` banakar agle earn par settle kare — pinned in Task 6 (`tests_loyalty_clawback_rewards_merge.rs`).
5. **DPDP Customer Erasure vs Paid Gift Card Liability + Guest Merge:** Customer erasure par `assigned_customer_id`/`assigned_email_hmac`/`recipient_contact_sealed` scrub ho bina khareede hue paid Gift Card balance ko destroy kiye; aur guest merge par `loyalty_accounts` + `customers.{loyalty_tier, loyalty_points}` drift zero rahe — pinned in Task 2 & Task 6 (`customer` + `loyalty` tests).

---

### Task 1: Workspace `Cargo.toml` + `storeos-kernel` IDs, Events & RBAC Upgrades

**Files:**
- Modify: `Cargo.toml` (`workspace.members`, `workspace.dependencies` — `storeos-gift-card`, `storeos-loyalty`)
- Modify: `packages/core/kernel/src/types/ids.rs`
- Modify: `packages/core/kernel/src/events.rs` (extract helper file `events_envelope.rs` if > 430 lines to stay <= 450!)
- Modify: `packages/core/kernel/src/rbac.rs` & `packages/core/kernel/src/rbac_filter.rs`
- Test: `packages/core/kernel/src/rbac_tests.rs`

**Interfaces:**
- Produces: Typed IDs (`GiftCardId`, `GiftCardDesignId`, `GiftCardBatchId`, `GiftCardHoldId`, `GiftCardTxId`, `LoyaltyProgramId`, `LoyaltyTierId`, `LoyaltyRuleId`, `LoyaltyRewardId`, `LoyaltyAccountId`, `LoyaltyLotId`, `LoyaltySpendEventId`, `LoyaltyHoldId`, `LoyaltyTxId`), `DomainEvent::{GiftCardIssued, GiftCardRedeemed, GiftCardRefunded, GiftCardDeactivated, LoyaltyPointsAwarded, LoyaltyPointsRedeemed, LoyaltyTierChanged}`, RBAC resources + `"store_gift_card"` (guest lookup/apply + auth lookup/apply/claim) & `"store_loyalty"` (customer read/write own), secret filter keys `"pin_hash"`, `"pin_hmac"`, `"pin_hash_phc"`, `"assigned_email_hmac"`, `"recipient_contact_sealed"`.

- [ ] **Step 1: Write failing kernel RBAC, ID & secret redaction tests** in `packages/core/kernel/src/rbac_tests.rs`.
- [ ] **Step 2: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-kernel --offline`** — verify failing assertion/compile.
- [ ] **Step 3: Stage-2 check (`medusa`, `saleor`, `hyperswitch`) & implement IDs, Events, RBAC & `Cargo.toml` workspace entries** keeping every `.rs` file `<= 450` lines.
- [ ] **Step 4: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-kernel --offline` & `cargo clippy -p storeos-kernel --all-targets --offline -- -D warnings`** — verify 100% pass, 0 warnings.

---

### Task 2: Additive Cross-Crate Contracts (`storeos-tax`, `storeos-customer`, `storeos-cart`, `storeos-order`)

**Files:**
- Modify: `packages/modules/tax/src/{models_gst_inputs.rs, engine_gst.rs, gst_credit_note_ops.rs}` (`VoucherKind::{Mpv, Spv}`, `spv_pretaxed_offset_minor` on `GstInvoiceLineInput` & `gst_credit_notes`)
- Modify: `packages/modules/customer/src/{credit_gdpr_service.rs, customer_merge.rs}` (split `store_credit_ops.rs` so `<= 450` lines; add `StoreCreditStatementBuilder` composable `SqlStmt` builder + `sync_loyalty_summary` helper + DPDP anonymization preserving paid card notification safety)
- Modify: `packages/modules/cart/src/{service_shipping_credits.rs, service_merge.rs}` (carry/reconcile `cart_credit_lines` cleanly on guest merge + expiry/currency validation metadata)
- Modify: `packages/modules/order/src/{models_ops.rs, engine_totals.rs, service_returns.rs, service_returns_qc.rs}` (split `engine_totals_credit.rs` so `<= 450` lines; track `refundable_credit_remaining_minor`, add `ReturnRefundMethod::GiftCard`, mixed-tender reverse/proportional split planner separating `GiftCard` original-card refunds from `CodRefundMode::StoreWalletOnly` COD cash)
- Tests: Additive tests inside `tax`, `customer`, `cart`, `order` existing test suites.

**Interfaces:**
- Consumes: Task 1 `storeos-kernel` types/events.
- Produces: SPV tax offset calculation in `storeos-tax`; composable `build_store_credit_stmts` + `sync_customer_loyalty_summary_stmt` in `storeos-customer`; cart merge credit-line retention in `storeos-cart`; `MixedTenderRefundPlan` & `ReturnRefundMethod::GiftCard` in `storeos-order`.

- [ ] **Step 1: Write failing unit tests across `tax`, `customer`, `cart`, `order`** covering SPV invoice offset vs MPV full GST, guest cart credit-line merge retention, `build_store_credit_stmts` atomic composition, and mixed-tender (`UPI + GiftCard + COD`) refund split priority & headroom.
- [ ] **Step 2: Run targeted `cargo test -p storeos-tax -p storeos-customer -p storeos-cart -p storeos-order --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 check (`saleor` giftcard gateway, `spree` store_credit/refund split, `re stotre os` complete_cart gaps, `hyperswitch` refund headroom) & implement upgrades** keeping ALL touched/created files `<= 450` lines.
- [ ] **Step 4: Run targeted tests + `cargo clippy -p storeos-tax -p storeos-customer -p storeos-cart -p storeos-order --all-targets --offline -- -D warnings`** — verify 100% pass, 0 warnings.

---

### Task 3: `storeos-gift-card` Foundation — Schema, Crypto (`code_hmac` + PIN + Lockout), Policies, Designs & Batch Generation

**Files:**
- Create: `packages/modules/gift_card/Cargo.toml`
- Create: `packages/modules/gift_card/src/lib.rs` (`#![forbid(unsafe_code)]`)
- Create: `packages/modules/gift_card/src/{errors.rs, migrations.rs, models.rs, models_ops.rs, inputs.rs, decoders.rs}` (`6` D1 tables, zero SQL FKs)
- Create: `packages/modules/gift_card/src/{crypto_codes.rs, validators.rs, repository.rs}` (Crockford Base32 `getrandom`, entropy guard `possibilities/2 >= qty`, dummy verification on miss, exponential lockout, `rbac_filter`-clean DTOs, Wallet pass manifest builder)
- Create: `packages/modules/gift_card/src/{service_policies_designs.rs, service_issuance.rs}` (Policies CRUD, Custom `GiftCardDesign` CRUD w/ SSRF URL guard, single/purchased-line N-card minting w/ Prepaid capture gate & SPV/MPV meta, chunked `<= 90`-param D1 batches, DPDP customer erasure unbind/scrub helper)
- Create: `packages/modules/gift_card/src/{test_sqlite.rs, tests_gift_card_security_gst.rs}`

**Interfaces:**
- Consumes: Task 1–2 (`kernel`, `tax`, `customer`).
- Produces: Migrations `apply_migrations`, `GiftCardCrypto`, `service_policies_designs`, `service_issuance` (issuance, batch generation, lookup/redaction, PIN lockout, DPDP anonymize hook).

- [ ] **Step 1: Write failing tests in `tests_gift_card_security_gst.rs`** covering: zero-plaintext `code_hmac`, timing-safe dummy verify & uniform `INVALID_GIFT_CARD_OR_PIN`, 5-attempt PIN lockout backoff, bulk batch chunking + entropy rejection, guest vs admin RBAC projection, custom design SSRF block, Prepaid-only + `Qty = N` multi-card minting, Wallet pass manifest JSON, SPV vs MPV `storeos-tax` roundtrip, and DPDP customer erasure PII scrub keeping paid balance spendable.
- [ ] **Step 2: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-gift-card --offline`** — confirm expected compile/test failures.
- [ ] **Step 3: Stage-2 check (`saleor` ADR/promo_code/utils, `spree` GiftCardBatch/SecureRandom, `shopware` complexity factor, `kong`/`apisix`/`ownpay` rate-limit/lockout, `re stotre os` gift_cards) & implement Task 3 files (`<= 450` lines/file).**
- [ ] **Step 4: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-gift-card --offline` & `cargo clippy -p storeos-gift-card --all-targets --offline -- -D warnings`** — verify pass!

---

### Task 4: `storeos-gift-card` Lifecycle — Two-Phase Holds, Cart Stealing, Capture, Original-Card Refunds, Voiding & Wallet Conversion + **Checkpoint 1 Reviewer**

**Files:**
- Create: `packages/modules/gift_card/src/{service_holds.rs, service_lifecycle.rs, service.rs}` (`authorize_gift_card_hold` w/ stale incomplete-cart auto-release + concurrent OCC abort, `capture_gift_card_hold`, `release_gift_card_hold`, `refund_to_gift_card` w/ original-card re-credit & expiry reactivation toggle, `void_purchased_gift_cards` on order cancel, `claim_gift_card_to_store_credit` calling `storeos-customer`, `sweep_scheduled_deliveries`, `sweep_expired_cards`, unified `GiftCardModuleService`)
- Modify: `packages/modules/gift_card/src/lib.rs`
- Create: `packages/modules/gift_card/src/tests_gift_card_holds_refunds_batches.rs`

**Interfaces:**
- Consumes: Task 2 (`storeos-customer`), Task 3.
- Produces: Complete `GiftCardModuleService` public API + composable D1 `SqlStmt` helpers + outbox `notification` scheduling.

- [ ] **Step 1: Write failing tests in `tests_gift_card_holds_refunds_batches.rs`** covering: 2-phase cart hold + automatic release of expired/abandoned cart holds + concurrent checkout OCC double-spend conflict; partial capture & multi-card stacking; order return re-crediting original guest gift card (including expired reactivation); purchased gift card order cancel `VOIDED` vs `GIFT_CARD_PARTIALLY_USED`; `claim_gift_card_to_store_credit` atomically crediting `storeos-customer`; scheduled send sweep & expiry sweep.
- [ ] **Step 2: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-gift-card --offline`** — observe failure.
- [ ] **Step 3: Stage-2 check (`spree` `GiftCards::{Apply,Redeem,Cancel}` & `StoreCredit#credit`, `saleor` gateway detach + `deactivate_order_gift_cards`, `medusa` lock/bugs) & implement (`<= 450` lines/file).**
- [ ] **Step 4: Run `cargo test -p storeos-gift-card --offline` & `cargo clippy -p storeos-gift-card --all-targets --offline -- -D warnings`** — all `gift_card` tests green!
- [ ] **Step 5: Dispatch Checkpoint 1 Fresh Reviewer (`research` subagent, read-only, NO cargo)** on `gift_card` + Task 1–2 touched files (`<= 450` lines/file, security/timing/D1 OCC/SPV-MPV/no-Medusa-bugs); fix any Critical/Important issues immediately!

---

### Task 5: `storeos-loyalty` Foundation — Schema, Programs, Multi-Tier `bps` Engine, Rules & Zero-Float Earn Calculations

**Files:**
- Create: `packages/modules/loyalty/Cargo.toml`
- Create: `packages/modules/loyalty/src/lib.rs` (`#![forbid(unsafe_code)]`)
- Create: `packages/modules/loyalty/src/{errors.rs, migrations.rs, models.rs, models_ops.rs, inputs.rs, decoders.rs}` (`8` D1 tables incl. `loyalty_spend_events`, zero SQL FKs)
- Create: `packages/modules/loyalty/src/{engine_earn_tiers.rs, validators.rs, repository.rs}` (`min_spend_minor == 0` lowest-tier validation, integer `i128` earn + `bps` tier multiplier math, exclusions for tax/shipping/giftcard-purchase/credit-tender, rolling-window spend + tier upgrade/downgrade evaluator, safe rule AST depth-guarded evaluation)
- Create: `packages/modules/loyalty/src/{service_programs.rs, service_accounts.rs}` (Programs, Tiers, Rules, Rewards CRUD, `ensure_loyalty_account`, `award_order_points` + trigger checks `ON_PAID`/`ON_DELIVERED` + `loyalty_spend_events` insert + `customers.{loyalty_tier, loyalty_points}` sync builder)
- Create: `packages/modules/loyalty/src/{test_sqlite.rs, tests_loyalty_tiers_fifo.rs}`

**Interfaces:**
- Consumes: Task 1–2 (`kernel`, `customer`).
- Produces: `apply_migrations`, `compute_order_earn_points`, `service_programs`, `service_accounts` (`award_order_points`, `award_bonus_event_points`, tier recalc + debt auto-settle).

- [ ] **Step 1: Write failing tests in `tests_loyalty_tiers_fifo.rs`** covering: lowest tier `min_spend_minor == 0` guard, currency mismatch rejection on program, zero-float `bps` earn math excluding gift-card line items/tax/shipping/credit-tenders, `ON_PAID` vs `ON_DELIVERED` COD gate, Bronze -> Silver -> Gold tier upgrade + rolling-window downgrade, milestone bonus once-per-customer guard, and `customers.{loyalty_tier, loyalty_points}` non-negative sync.
- [ ] **Step 2: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-loyalty --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 check (`erpnext` `loyalty_program` & `loyalty_point_entry`, `odoo` `loyalty.rule` & `loyalty.card`) & implement Task 5 files (`<= 450` lines/file).**
- [ ] **Step 4: Run `cargo test -p storeos-loyalty --offline` & `cargo clippy -p storeos-loyalty --all-targets --offline -- -D warnings`** — verify pass!

---

### Task 6: `storeos-loyalty` Lifecycle — FIFO Lot Burn, Two-Phase Holds, Rewards (`StoreCredit` + Pre-Tax Voucher), Return Clawbacks & Customer Merge

**Files:**
- Create: `packages/modules/loyalty/src/{service_holds_burn.rs, service_clawbacks_merge.rs, service.rs}` (`authorize_loyalty_hold`, `capture_loyalty_hold` FIFO earliest-expiring draw, `release_loyalty_hold`, `redeem_loyalty_reward` w/ stock reservation & `STORE_CREDIT_CONVERT` into `storeos-customer` / pre-tax `COUPON_DISCOUNT` voucher payload, `clawback_order_points` supporting BOTH `ALLOW_NEGATIVE_DEBT` & `BLOCK_CANCEL_IF_SPENT`, `sweep_expired_point_lots`, `merge_guest_loyalty_account`, `LoyaltyModuleService` facade)
- Modify: `packages/modules/loyalty/src/lib.rs`
- Create: `packages/modules/loyalty/src/tests_loyalty_clawback_rewards_merge.rs`

**Interfaces:**
- Consumes: Task 2 (`storeos-customer`), Task 5.
- Produces: Complete `LoyaltyModuleService` public API & D1 composable `SqlStmt` helpers.

- [ ] **Step 1: Write failing tests in `tests_loyalty_clawback_rewards_merge.rs`** covering: FIFO `expires_at_ms ASC NULLS LAST` draw across mixed expiring/never-expiring lots, expiry sweep ignoring already-consumed points, 2-phase `authorize -> capture` & concurrent hold OCC conflict, reward `stock_remaining` decrement + restore on release + `STORE_CREDIT_CONVERT` crediting `storeos-customer::store_credit_accounts`, cancel/return clawback under BOTH `BLOCK_CANCEL_IF_SPENT` (throws `LOYALTY_POINTS_ALREADY_REDEEMED`) AND `ALLOW_NEGATIVE_DEBT` (records debt settled on next earn), plus guest-to-customer merge transferring lots cleanly.
- [ ] **Step 2: Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-loyalty --offline`** — observe failures.
- [ ] **Step 3: Stage-2 check (`odoo` `loyalty.history` FIFO & `_unlink_settle_outstanding_debt`, `erpnext` FIFO & `delete_loyalty_point_entry`, `storeos-customer::customer_merge.rs`) & implement (`<= 450` lines/file).**
- [ ] **Step 4: Run `cargo test -p storeos-loyalty --offline` & `cargo clippy -p storeos-loyalty --all-targets --offline -- -D warnings`** — all `loyalty` tests green!

---

### Task 7: Cross-Module E2E Parity Tests, Line/Hygiene Gates, Full Workspace & WASM Build + **Checkpoint 2 Final Whole-Scope Auditor**

**Files:**
- Create: `packages/modules/loyalty/src/tests_cross_module_e2e.rs` *(or end-to-end integration test linking `tax` + `customer` + `cart` + `order` + `gift_card` + `loyalty` in real SQLite! Note: keep Cargo deps clean by checking `dev-dependencies` so `loyalty` tests don't create cyclic prod deps!)*
- Update: `C:\Users\satya\.gemini\antigravity\brain\4c6eee2f-5569-4656-bb5e-c729ebccb92f\scratch\gift_card_loyalty_ledger.md`

- [ ] **Step 1: Write Real-SQLite Cross-Module E2E Test** proving full multi-seller flow: buy SPV + MPV GiftCards (`Prepaid Capture`, `Qty=2` = 2 codes), apply MPV GiftCard + LoyaltyPoints hold to multi-seller cart (`cart` + `order`), capture payment, verify `tax` SPV invoice offset vs MPV GST, process partial return (Cash/UPI -> original GiftCard -> Loyalty clawback + debt), verify `customer` merge & DPDP erasure!
- [ ] **Step 2: Verify strict static gates across `packages/*`:**
  - Every touched/new `.rs` file `<= 450` lines, `0` `mod.rs`, `0` SQL `FOREIGN KEY` constraints, `0` floats, `0` prod `unwrap/expect/panic!/slice[i]`, `0` competitor brand names.
- [ ] **Step 3: Run Full Workspace Verification (`--offline`, `CARGO_INCREMENTAL=0`):**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`
  - Release `.rlib` WASM size check for `storeos-gift-card` & `storeos-loyalty`.
- [ ] **Step 4: Dispatch Checkpoint 2 Final Whole-Scope Code Auditor (`research` subagent, read-only, NO cargo)** across `gift_card`, `loyalty`, and all Task 1–2 edits; fix any findings -> re-run Step 2 & Step 3 after final edit!
- [ ] **Step 5: Write clean Hinglish Walkthrough & report verified observed results with clickable `file:///` links.**
