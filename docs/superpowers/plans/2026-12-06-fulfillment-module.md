# StoreOS V2 `fulfillment` (`storeos-fulfillment`) Implementation Plan

> **Architecture & Spec:** [2026-12-06-fulfillment-module-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-fulfillment-module-design.md)  
> **Target Crate:** `C:\Users\satya\Documents\storeos-v2\packages\modules\fulfillment` (`storeos-fulfillment`)

---

## Global Rules & Quality Gates

- Every `.rs` file strictly `<= 450` lines; **zero `mod.rs` files** (Rust 2024 module layout).
- `#![forbid(unsafe_code)]`; zero `.unwrap()`, `.expect()`, `panic!()`, or `slice[i]` in non-test production code.
- Zero floats (`f32`/`f64`) for weight, dimensions, prices, COD splits, or slabs (`Paise`, `rust_decimal`, integer grams & mm).
- Zero competitor brand strings inside `packages/*`; zero GPL/AGPL/LGPL/OSL copied code.
- All cargo checks run offline from `C:\Users\satya\Documents\storeos-v2`:
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`

---

## Wave 1: Kernel IDs, RBAC, Events, Links Registry & D1 Migrations

- [ ] **Step 1: Extend `storeos-kernel` & `storeos-rbac` & `storeos-mod-common`:**
  - Add 18 typed IDs (`FulfillmentSetId`, `ServiceZoneId`, `GeoZoneId`, `ShippingProfileId`, `ShippingOptionTypeId`, `ShippingOptionId`, `ShippingOptionRuleId`, `ShippingPriceSlabId`, `FulfillmentItemId`, `FulfillmentLabelId`, `PackageTypeId`, `FulfillmentParcelId`, `PackingSlipId`, `PickupManifestId`, `CarrierConfigId`, `TrackingEventId`, `NdrEventId`, `CodRemittanceBatchId`) to `packages/core/kernel/src/types/ids.rs` & re-export in `types.rs`.
  - Add RBAC resources & Storefront (`store_shipping`, `store_shipment`, `store_ndr`) + `Packer`/`Manager` permissions in `kernel/src/rbac.rs` & `packages/modules/rbac/src/presets.rs`.
  - Add fulfillment credential/financial redaction keys (`bank_utr`, `crf_id`, `freight_cost_minor`, `carrier_cost_minor`, `platform_fee_minor`, `rto_charge_minor`, `net_remitted_minor`, `api_key_sealed`, `carrier_token_sealed`) in `kernel/src/rbac_filter.rs`.
  - Add typed `DomainEvent` fulfillment variants in `kernel/src/events.rs`.
  - Register 22 decoupled module link edges in `packages/modules/common/src/links_registry.rs`.
- [ ] **Step 2: Scaffold `packages/modules/fulfillment` & D1 Schema:**
  - Add `"packages/modules/fulfillment"` + `storeos-fulfillment` to root `Cargo.toml`.
  - Create `packages/modules/fulfillment/Cargo.toml`, `src/lib.rs`, `src/errors.rs`, `src/migrations.rs`, `src/migrations_secondary.rs`, `src/test_sqlite.rs`.
  - Verify `cargo test -p storeos-kernel -p storeos-rbac -p storeos-mod-common -p storeos-fulfillment --offline` compiles & migration tests pass idempotently.

---

## Wave 2: Pure-Rust Domain Models, Validators & Core Engines (`wasm32`-Safe)

- [ ] **Step 3: Domain DTOs, Inputs & Validators:**
  - Implement `models.rs`, `models_logistics.rs`, `models_inputs.rs`, `validators.rs` (`D1_MAX_SAFE_INT`, integer grams/mm bounds, NIC Rule 138 EWB validation, slab non-overlap validation, shipping option rule validation).
- [ ] **Step 4: Five Pure-Rust Strategy & Physics Engines:**
  - `engine_rules.rs`: Medusa dot-path rule engine + Saleor/Odoo UK/IE/IN/regex/range postal matcher + exclusion filtering.
  - `engine_packaging.rs`: Integer volumetric weight (`ceil_div`), girth (`L+2W+2H`), greedy parcel bin-packing (`PackageType`), non-overlapping slab rate calculation + margin + `free_over` threshold.
  - `engine_splitter.rs`: Digital vs Shippable split, `DropshipLocal` supplier isolation, `Mercur` per-seller coverage check, `Solidus`/`Shopware` warehouse priority + on-hand/backorder split.
  - `engine_fsm.rs`: Strict state transitions for `FulfillmentStatus`, `PackingSlip`, `PickupManifest`, and cancellation/RMA/EWB locks.
  - `engine_cod_rto.rs`: `RtoSignals` risk scorer (`0..=100`), `AdvanceCodPolicy` split (`PercentageOfOrder`/`FixedAdvance`), multi-carrier quote scorer + `ExtensionRegistry::customize_delivery` hook bridge.

---

## Wave 3: Providers, Repositories, Services, Webhooks & PDF/XLSX Exports

- [ ] **Step 5: Fulfillment Providers & Decoders/Repositories:**
  - Implement `provider_traits.rs` (circuit breaker + SSRF `host_guard`), `providers_builtin.rs` (`manual_default`, India carriers: `delhivery`, `shiprocket`, `nimbuspost`, `ekart`, `xpressbees`, `bluedart`, plus `custom:*`), `decoders.rs`, `decoders_ops.rs`, `repository.rs`, `repository_ops.rs`.
- [ ] **Step 6: Asynchronous D1 Services:**
  - `service_zones.rs`: CRUD for FulfillmentSets, ServiceZones, GeoZones, ShippingProfiles (with delete-guard), ShippingOptionTypes, ShippingOptions, Rules, Slabs, PackageTypes.
  - `service_quoting.rs`: Live context eligibility, pincode serviceability (`stock_location::pincode`), split planning, greedy boxing, slab/provider quoting, carrier scoring, strategy hook application.
  - `service_fulfillments.rs`: 1/2/3-step Pick-Pack-Ship lifecycle, `PackingSlip` cumulative qty & full-pack gates, `PickupManifest` mutually exclusive dispatch, `create_return_fulfillment`, safe cancellation with EWB/shipped locks.
  - `service_india_ops.rs`: Encrypted `carrier_configs` (`tenant_dek`), booking & AWB persistence, NDR buyer actions, COD CRF/UTR settlement reconciliation, EWB Rule 138 verification & challan tracking.
  - `webhooks.rs` & `exports.rs`: Verified `Actor::WebhookVerifier` HMAC + replay window + `dedup_hash` idempotency + RVP QC tracking + W3C SSE frames + `pdf-writer` dispatch labels + `rust_xlsxwriter` remittance/manifest workbooks.

---

## Wave 4: Real-SQLite Adversarial Integration Tests & Full Workspace Gate

- [ ] **Step 7: Write & Pass Comprehensive `rusqlite` Tests (`tests_quoting.rs`, `tests_warehouse_fsm.rs`, `tests_india_security.rs`):**
  - Test GeoZone UK/IE/IN ranges + exclusions, Medusa context rules, multi-seller coverage failure vs success, digital + dropship + multi-warehouse split, volumetric/girth box-splitting + overlapping slab rejection.
  - Test strict 1/2/3-step Pick->Pack->Ship FSM, packing slip over-pack & unpack-before-ship blocking, manifest double-book blocking, EWB active cancel block, return fulfillment flow.
  - Test `tenant_dek` credential isolation, RBAC `Packer` & `Storefront` financial redaction (`bank_utr`, `freight_cost_minor`, `sealed_credentials`), webhook HMAC forgery & replay rejection & `dedup_hash` idempotency, NDR post-RTO guard, CRF batch settle, `%PDF-1.4` label & `PK` XLSX exports.
- [ ] **Step 8: Run Workspace Security, Clippy, Test & `wasm32` Verification:**
  - Verify `0` files `> 450` lines, `0` `mod.rs`, `0` competitor strings in `packages/*`.
  - Verify `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` all exit `0`.
