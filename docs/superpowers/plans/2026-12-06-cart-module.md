# StoreOS V2 `cart` Module (`storeos-cart`) Implementation Plan

**Design Spec:** [2026-12-06-cart-module-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-cart-module-design.md)  
**Target Crate:** `C:\Users\satya\Documents\storeos-v2\packages\modules\cart` (`storeos-cart`)  
**Workspace Constraints:** `<= 450` lines/file, zero `mod.rs`, `#![forbid(unsafe_code)]`, zero `.unwrap()`/`.expect()`/`panic!`/`slice[i]` in non-test code, zero floats, `<= 90` params/stmt, `<= 100` stmts/batch, `--offline` & `wasm32-unknown-unknown` clean, real `rusqlite` TDD tests.

---

## Wave 1: Kernel, RBAC, Events, Link Registry & Crate Skeleton
1. Update `C:\Users\satya\Documents\storeos-v2\Cargo.toml` workspace members to add `"packages/modules/cart"` and `[workspace.dependencies]` entry `storeos-cart`.
2. Update `C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\types\ids.rs` with 11 cart typed IDs (`CartLineItemId`, `CartLineAdjustmentId`, `CartLineTaxLineId`, `CartShippingMethodId`, `CartShippingAdjustmentId`, `CartShippingTaxLineId`, `CartAddressId`, `CartCreditLineId`, `CartPromoCodeId`, `CartRecoveryTokenId`, `ReorderLinkId`).
3. Update `C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\events.rs` with 8 `Cart*` `DomainEvent` variants.
4. Update `C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\rbac.rs`, `rbac_filter.rs`, and `packages\modules\rbac\src\presets.rs` with `"cart"` resource permissions, redaction policies, and staff role presets.
5. Update `C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\links_registry.rs` with 8 cart entity graph links.
6. Create `packages/modules/cart/Cargo.toml` and `src/lib.rs`, `src/errors.rs`, `src/migrations.rs` (14 normalized D1 tables).

## Wave 2: Domain DTOs, Inputs, Validators & Pure-Rust Engines
1. Implement `src/models.rs` and `src/models_ops.rs` (all core & operational DTOs + 32 Medusa totals fields + multi-seller split & B2B readiness DTOs).
2. Implement `src/inputs.rs` (typed request/filter structs).
3. Implement `src/validators.rs` (salted SHA-256 guest session & token hashing, constant-time verify, currency bounds, D1 int safe bounds, MOQ + purchase steps, MRP ceiling, GSTIN pair check, COD pincode lookup, storefront custom-price block, metadata sanitization).
4. Implement `src/engine_totals.rs` (exact `rust_decimal` zero-float cart/line/shipping calculation supporting tax-inclusive & tax-exclusive items, double-tax-free inclusive adjustments, multi-component GST/VAT tax lines, credits, free-shipping & COD advance split).
5. Implement `src/engine_context_hash.rs` (`CartContextHasher` SHA-256 integrity fingerprint, solidus/vendure custom-checksum merge planner, sorted stock reservation lock ordering).
6. Implement `src/engine_splits.rs` (multi-seller shipping coverage & orphan method detector, sequential proportional credit-line allocator with exact remainder distribution, B2B limit/approval/payment-coverage readiness engine).

## Wave 3: Decoders, Repositories & Services
1. Implement `src/decoders.rs` & `src/decoders_ops.rs` (fail-closed row decoders for all 14 tables).
2. Implement `src/repository.rs` & `src/repository_ops.rs` (bounded batch hydration, OCC versioned mutations, atomic outbox + idempotency, D1 lock table lease/release).
3. Implement `src/service_crud.rs` (create/get/list/update, billing copy, completion fence during reads, customer transfer, sign-out session detach, guest-to-customer merge).
4. Implement `src/service_items_shipping.rs` (add/update/remove line items with automatic orphan seller shipping cleanup, shipping methods with Click & Collect clearing, credit lines with storefront ownership check, adjustments/tax-lines sync).
5. Implement `src/service_orchestration.rs` (tamper-shielded checkout preview, locked completion claim + context hash + payment coverage validation + OCC complete/release, returning-shopper health sweep with non-destructive warnings, B2B quote snapshot).
6. Implement `src/service_recovery.rs` (abandoned candidate query, monotonic win-back stages, scanner-safe 2-step email/WhatsApp recovery inspect + single-use confirm restore, `/c/{token}` product-only reorder issue & redeem).
7. Implement `src/service.rs` (`CartModuleService` unified facade + `redact_for_actor`).

## Wave 4: Real SQLite + Concurrency Tests & Full Workspace Gates
1. Implement `src/test_sqlite.rs` (`RealSqliteStore` + `RaceSqlStore` harness mirroring `storeos-fulfillment` & `storeos-promotion`).
2. Implement `src/tests_totals_security.rs`, `src/tests_lifecycle_merge.rs`, and `src/tests_multiseller_recovery.rs` covering every spec requirement & failure mode against real SQLite.
3. Verify file lengths (`<= 450` lines), zero `mod.rs`, zero competitor brand strings, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, and `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.
