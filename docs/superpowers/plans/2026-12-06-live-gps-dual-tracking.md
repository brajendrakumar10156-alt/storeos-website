# StoreOS V2 Dual-Mode Tracking & Live GPS (`storeos-tracking` + `kernel` / `stock_location` / `fulfillment` / `order`) Implementation Plan (Hinglish)

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` (ya `superpowers:subagent-driven-development`) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** StoreOS V2 mein pure-Rust, Cloudflare Workers WASM & D1 SQLite ready **Dual-Mode Tracking** (`Track 1`: Amazon-hardened + Meesho-parity multi-courier/marketplace tracking in `kernel` + `stock_location` + `fulfillment` + `order`; `Track 2`: Zomato-style hyperlocal live rider GPS, anti-spoof, ETA, fleet/dispatch, portable DO/WS/SSE Hub with `0` KV writes, `lz4_flex` B2 archiver, masked phone relay `+91-XXXXXX1234`, aur immediate terminal GPS redaction in naya crate `packages/modules/tracking` / `storeos-tracking`) end-to-end implement aur verify karna.

**Architecture:** `Approach A` (Bottom-Up, zero premature `packages/api` ya `apps/edge-worker` server scaffolding per `AGENTS.md` §4) aur strictly acyclic Cargo DAG:
`storeos-kernel <- storeos-mod-common <- storeos-stock-location <- storeos-fulfillment <- storeos-tracking <- storeos-order`.
`storeos-tracking` kabhi `storeos-order` par depend nahi karega; `LiveHubController` 100% `worker`-free pure Rust library rahegi (`worker` optional `cf-worker` feature ke peeche gated, matching `packages/modules/locking/Cargo.toml`). Har task implementation se pehle **Stage-2 Live 20-Repo Cross-Check** (`medusa`, `mercur`, `saleor`, `vendure`, `shopware`, `solidus`, `spree`, `evershop`, `odoo`, `erpnext`, `orocommerce`, `re stotre os`, `StoreOS`, `RUST`, `hyperswitch`, `ownpay`, `kong`, `apisix`, `bolt.diy`, `ref-*`) `<= 100`-line `read_file` chunks mein live padh kar verify hoga (zero copied OSS code, zero competitor brand names in `packages/*`).

**Tech Stack:** Rust 2024 (`1.91`), `storeos-kernel`, `storeos-mod-common`, `storeos-rbac`, `storeos-stock-location`, `storeos-fulfillment`, `storeos-tracking` (new), `storeos-order`, locked offline crates (`hmac = "0.12.1"`, `sha2 = "0.10.9"`, `constant_time_eq = "0.6.2"`, `subtle = "2.6.1"`, `zeroize = "1.9.0"`, `aes-gcm = "0.10.3"`, `hkdf = "0.12.4"`, `p256 = "0.13.2"`, `getrandom = "0.2.17"`, `chrono = "0.4.45"`, `bitflags = "2.13.2"`, `lz4_flex = "0.14.2"`, `twox-hash = "2.1.5"`, `crc32fast = "1.5.6"`, `rust_decimal = "1.43.0"`, `ulid = "3.0.0"`, `ipnet = "2.12.2"`, optional `worker = "0.9.0"` under `cf-worker`, aur `rusqlite = "0.40.2"` dev-only real SQLite tests).

**Spec:** [2026-12-06-live-gps-dual-tracking-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-live-gps-dual-tracking-design.md)

---

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har `.rs` file strictly `<= 450` lines, `0` floats (`f32`/`f64`) anywhere.
- Production code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` indexing (`clippy::indexing_slicing` clean across `--all-targets`).
- `packages/*` ke andar `0` competitor brand names aur `0` copied GPL/AGPL/LGPL/OSL code (`custom:*` aur neutral capability names only).
- `0` SQL `FOREIGN KEY` constraints (`packages/modules/common/src/links_registry.rs` mein 20 decoupled edges register honge).
- Har D1/SQLite multi-statement OCC write mein `<= 90` bound `?` params/stmt, `<= 100` stmts/batch, mandatory `LIMIT` (`PageSize`), aur `CASE WHEN changes() = 1` + post-commit `rows_affected` check.
- Telemetry ingestion, WS/SSE fanout, `Last-Event-ID` ring buffer (`64` frames), aur rate-limiting paths par **`0` Cloudflare KV writes**.
- Mandatory offline gates after final edit (`C:\Users\satya\Documents\storeos-v2`):
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`

---

## Review Focus (`#1–#18` Builder-Check Settlements Pinned to Tasks & Tests)

1. **#1 Cargo DAG & Reverse COD->UPI Sync Without Cycles:** `kernel <- common <- stock_location <- fulfillment <- tracking <- order` acyclic DAG; `order` calls `fulfillment` & `tracking` `sync_cod_swapped_to_upi` handlers — **pinned in Tasks 1, 5, 8 (`tests_tracking_e2e_sync.rs`)**.
2. **#2 Fail-Closed Carrier Webhooks (`webhooks.rs`):** Missing `carrier_configs` or `sealed_webhook_secret == None` returns `Unauthorized`; symmetric `300s` replay window + `TrackingWebhookDedup` + `dedup_hash` — **pinned in Task 4 (`tests_tracking_hardening.rs`)**.
3. **#3 D1 Atomic OCC Guards:** `CASE WHEN changes() = 1` abort guard + post-commit `rows_affected` check + `<= 90` params chunking on all multi-statement writes — **pinned in Tasks 2, 4, 6, 7, 8 (`tests_*.rs`)**.
4. **#4 Pure `i128` `geo_e7` Overflow & Accuracy Bounds:** `CoordE7` `i64` bounds check; `i128` trig, `isqrt`, PIP, distance (zero floats) — **pinned in Tasks 2, 5 (`tests_geo_sla.rs`, `tests_geo_antispoof.rs`)**.
5. **#5 Strict `<= 450` Lines/File Split Strategy:** Near-cap files (`ids.rs` 414, `rbac.rs` 434, `events.rs` 423, `stock_location/{crud_service,lifecycle_service,repository}.rs` 425-431, `fulfillment/models.rs` 448, `order/{inputs,service_fulfillment_sync}.rs` 425-441) preserved via sibling modules — **pinned in Tasks 1, 2, 3, 4, 8, 9**.
6. **#6 Zero KV Writes on Hot Paths:** `0` KV writes on GPS ping ingestion, WS/SSE fanout, `Last-Event-ID` ring (`64` frames), and rate limiting — **pinned in Task 7 (`tests_hub_privacy.rs`)**.
7. **#7 Raw AWB Storefront Enumeration Closure:** `get_public_tracking_timeline` blocks **ALL** `Actor::PublishableStorefront` (guest `customer_id: None` AND authenticated `customer_id: Some(_)`); only HMAC `TrackingLink` token (`get_buyer_tracking_by_token`) serves white-label `order_group_id` stepper — **pinned in Task 4 (`tests_india_security.rs`, `tests_meesho_parity.rs`)**.
8. **#8 Multi-Parcel & Digital Rollup Invariant:** Digital items ignored, canceled parcels/fulfillments excluded, `OrderFulfillmentStatus::Delivered` only when ALL active parcels + shippable units are terminal — **pinned in Tasks 4, 8 (`tests_tracking_hardening.rs`, `tests_tracking_e2e_sync.rs`)**.
9. **#9 NDR Escalation & Phone Masking:** `ndr_events.attempt_no = MAX + 1`, auto-RTO `RtoEscalated` at `max_ndr_attempts`, `+91-XXXXXX1234` masking, preserving `NdrBuyerAction::{ReattemptSameAddress, UpdateAddressAndPhone}` alongside `DeliverTomorrow`/`UpdateAddress`/`AlternatePhone`/`CancelToRto` — **pinned in Tasks 3, 4 (`tests_india_security.rs`, `tests_meesho_parity.rs`)**.
10. **#10 RVP QC != Arrival & Weight Discrepancy Protection:** Arrival never implies `qc_passed = true`; failed RVP QC or `billed_weight_grams > chargeable_grams + tolerance` raises `scan_anomalies` + `order_claims` — **pinned in Tasks 4, 8 (`tests_meesho_parity.rs`, `tests_tracking_e2e_sync.rs`)**.
11. **#11 Immediate Terminal GPS & Phone Redaction:** Terminal transition immediately scrubs GPS coords + closes hub stream + expires phone relay sessions — **pinned in Task 7 (`tests_hub_privacy.rs`)**.
12. **#12 Atomic Rider Dispatch & Multi-Stop Custody:** `LinearizableLock` prevents concurrent double-assignment; KYC/license expiry, shift overlap, vehicle weight/volume/parcel cap, monotonic odometer, lock-partitioned stops + partial-POD handover enforced — **pinned in Task 6 (`tests_fleet_dispatch.rs`)**.
13. **#13 Portable Edge Hub Boundary (`AGENTS.md` §4):** No `packages/api` or `apps/edge-worker` crates created; `LiveHubController` pure Rust library — **pinned in Tasks 5, 7, 9**.
14. **#14 `stock_location` Real SQLite Test Upgrade:** Replace `StubSqlStore` with `rusqlite` `SqliteTestStore` + `RaceSqlStore` — **pinned in Task 2 (`tests.rs`, `tests_routing.rs`, `tests_geo_sla.rs`)**.
15. **#15 Cargo Manifest & Optional `worker` Gate (`Finding 1`):** Add `twox-hash = "2.1.5"` & `crc32fast = "1.5.6"` to root `Cargo.toml` `[workspace.dependencies]`, align `zeroize` (`1.9.0`), make `worker` `optional = true` behind `cf-worker` in `storeos-tracking/Cargo.toml` (`LiveHubController` `worker`-free) — **pinned in Tasks 1, 5, 7, 9**.
16. **#16 `Actor::Rider` RBAC/Filter, POD Coord Redaction, `common/entity_helpers.rs` & Buyer `telephony_relay` (`Finding 3`):** Dedicated `Actor::Rider` arm in `strip_restricted_fields`; `pod_lat_e7`/`pod_lng_e7`/`updated_address_json`/`receiver_name` in `public_hidden_fields` & `redact_terminal_tracking_json`; `actor_label_for_audit` in `common/entity_helpers.rs`; `store_telephony_relay` + `initiate_masked_call_by_token` buyer auth — **pinned in Tasks 1, 7 (`tests_tracking_kernel.rs`, `tests_hub_privacy.rs`)**.
17. **#17 Multi-Parcel Webhook Resolution, Cross-Provider Guard, `WebhookAuthMode` & `tests_india_security.rs` Migration (`Findings 2 & 4`):** `find_fulfillment_by_awb_or_parcel` (`awb_number` + `fulfillment_parcels.tracking_number`), `ful.provider_id == clean_prov`, `WebhookAuthMode` (`HmacSha256Hex` vs `shiprocket` `x-api-key` `ConstantTimeToken`), and migrate `tests_india_security.rs:202-370` to legal FSM steps + `get_buyer_tracking_by_token` — **pinned in Tasks 3, 4 (`tests_india_security.rs`, `tests_tracking_hardening.rs`)**.
18. **#18 `angle_nrad` Precision, `stock_location` Geo Split, `order` Sync Alignment & Adversarial Bounds (`Findings 5 & 6`):** `sin_scaled`/`cos_scaled`/`atan2_scaled` use `angle_nrad` (`1e-9 rad`); `StockLocationGeoDto`/`set_location_geofence`/geo SQL stay in `geo_ops.rs` + `routing_geo.rs`; `order` sync targets `OrderFulfillmentStatus::Delivered`, matches `line_item_id` -> `id`/`order_item_id` (fallback `variant_id`/`sku`), preserves `return_received_quantity` vs `returned_quantity`, adds `OrderClaimReason::WeightDiscrepancy` + unique `display_id`, and supports retryable `OrderCodSwappedToUpi` outbox reconciliation; `MAX_HOLIDAY_LOOKAHEAD_DAYS = 30`, `MAX_ARCHIVE_CHECKPOINTS = 5_000` + `<= 1 MiB` LZ4 decompression cap, SQL `UPDATE delivery_tasks SET last_lat_e7 = NULL, last_lng_e7 = NULL`, and fixed lock order `DeliveryTaskDispatch -> RiderActiveClaim` with error-path unlock — **pinned in Tasks 2, 5, 6, 7, 8**.

---

## Wave 1: Kernel, Common & RBAC Foundation (`R2`)

### Task 1: Workspace `Cargo.toml`, `storeos-kernel`, `storeos-rbac` & `storeos-mod-common` Upgrades

**Files:**
- Modify: `Cargo.toml` (`[workspace.members]` += `"packages/modules/tracking"`, `[workspace.dependencies]` += `storeos-tracking`, `twox-hash = "2.1.5"`, `crc32fast = "1.5.6"`)
- Create: `packages/core/kernel/src/types/ids_logistics.rs` (`RiderId`, `RiderShiftId`, `DeliveryTaskId`, `GeofenceZoneId`, `TrackingLinkId`, `GpsPingId`)
- Modify: `packages/core/kernel/src/types/ids.rs`, `packages/core/kernel/src/types.rs` (re-export logistics IDs, keep `ids.rs <= 450` lines)
- Modify: `packages/core/kernel/src/types/context.rs` (`Actor::Rider { rider_id, shop_id, user_id, permissions }`, `shop_id()`, `is_merchant_or_admin()`)
- Modify: `packages/core/kernel/src/types/keys.rs` (`LinearizableKey`: `DeliveryTaskDispatch`, `RiderActiveClaim`, `TrackingWebhookDedup`, `PhoneRelaySession`, `GpsPingRateLimit`)
- Create: `packages/core/kernel/src/rbac_tracking.rs` (new `CORE_POLICY_RESOURCES` + `Actor::Rider` & `PublishableStorefront` `store_tracking`/`store_telephony_relay` permission helper)
- Modify: `packages/core/kernel/src/rbac.rs`, `packages/core/kernel/src/lib.rs` (wire `rbac_tracking`, `events_tracking`, keep `rbac.rs <= 450` lines)
- Modify: `packages/core/kernel/src/rbac_filter.rs` (`SECRET_CREDENTIAL_FIELDS`, `public_hidden_fields` incl. `pod_lat_e7`/`pod_lng_e7`/`updated_address_json`/`receiver_name`, `Actor::Rider` arm in `strip_restricted_fields`, `collect_staff_blocked_fields`, `redact_terminal_tracking_json`)
- Modify: `packages/core/kernel/src/security/sanitize.rs` (`mask_india_phone_display` -> `+91-XXXXXX1234` / `"****"`)
- Create: `packages/core/kernel/src/events_tracking.rs` & Modify: `packages/core/kernel/src/events.rs` (9 new `DomainEvent` variants: `RtoEscalated`, `ScanAnomalyDetected`, `RvpQcRecorded`, `RiderLocationUpdated`, `DeliveryTaskAssigned`, `DeliveryEtaUpdated`, `GeofenceTriggered`, `DeliveryPodCaptured`, `OrderCodSwappedToUpi`)
- Modify: `packages/modules/rbac/src/presets.rs` (`Manager` & `Packer` permissions for `delivery_task`, `rider`, `scan_anomaly`, `tracking_link`)
- Modify: `packages/modules/common/src/entity_helpers.rs` (`actor_label_for_audit` `Actor::Rider => format!("rider:{rider_id}")`)
- Modify: `packages/modules/common/src/links_registry.rs` (register 20 logical edges, `0` SQL FKs)
- Test: `packages/core/kernel/src/rbac_tests.rs` & Create: `packages/core/kernel/src/tests_tracking_kernel.rs`

**Interfaces:**
- Produces: 6 Typed IDs, `Actor::Rider`, `mask_india_phone_display`, `redact_terminal_tracking_json`, `Actor::Rider` `strip_restricted_fields` arm, 5 `LinearizableKey` variants, 9 `DomainEvent` variants, `store_tracking` / `store_telephony_relay`, `actor_label_for_audit` rider arm, 20 link definitions.

- [ ] **Step 1: Write failing tests** in `packages/core/kernel/src/tests_tracking_kernel.rs` & `rbac_tests.rs` covering: `Actor::Rider` least-privilege matrix, `PublishableStorefront` `store_tracking` (guest+auth) & `store_telephony_relay` (auth-only), `mask_india_phone_display`, `strip_restricted_fields` for `Actor::Rider` & `PublishableStorefront` stripping `pod_lat_e7`/`pod_lng_e7`/`updated_address_json`/`receiver_name`/margins/secrets, `redact_terminal_tracking_json`, `LinearizableKey` prefixes, and `common::actor_label_for_audit`.
- [ ] **Step 2: Run `cargo test -p storeos-kernel -p storeos-rbac -p storeos-mod-common --offline`** — confirm expected compile/test failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`hyperswitch` PII masking/RBAC, `kong`/`apisix` token/secret redaction, `medusa` events/links, `ownpay` masking) and implement all Wave 1 files cleanly (`<= 450` lines/file, `0` `mod.rs`).
- [ ] **Step 4: Run `cargo test -p storeos-kernel -p storeos-rbac -p storeos-mod-common --offline`** — verify PASS with `0` warnings.

---

## Wave 2: `stock_location` v2 Geo, Geofence Routing, IST Cutoff/Holiday SLA & `rusqlite` (`R3`)

### Task 2: `storeos-stock-location` `v2` Schema, `CoordE7` Geo Ops, Nearest Dark-Store Routing, SLA Helper & `rusqlite` Tests

**Files:**
- Modify: `packages/modules/stock_location/Cargo.toml` (`chrono.workspace = true`, `[target.'cfg(not(target_arch = "wasm32"))'.dev-dependencies] rusqlite.workspace = true`)
- Create: `packages/modules/stock_location/src/migrations_v2.rs` & Modify: `packages/modules/stock_location/src/migrations.rs` (`SCHEMA_VERSION = 2` via `apply_versioned_migrations`: `lat_e7`/`lng_e7`/`geolocalized_at_ms`/`geofence_radius_m`/`geofence_polygon_json`, `stock_location_geofences`, `stock_location_holidays` + unique index, `0` SQL FKs)
- Create: `packages/modules/stock_location/src/geo_ops.rs` (`CoordE7`, `StockLocationGeoDto`, `SetLocationGeofenceInput`, `set_location_geofence`, geo SQL repo queries, pure-`i128` `distance_meters_i128`, `is_point_in_radius_m`, `is_point_in_polygon_i128` 3..=256 vertices — leaving `crud_service.rs`, `lifecycle_service.rs`, `repository.rs`, and core `StockLocationDto` untouched `<= 450` lines)
- Create: `packages/modules/stock_location/src/routing_geo.rs` (`ResolveGeoDestinationInput`, `GeoDarkStoreCandidate`, `resolve_nearest_dark_stores` sorted `(geofence_matched DESC, distance_m ASC, priority_rank ASC, id ASC)` with pincode fallback)
- Create: `packages/modules/stock_location/src/sla.rs` (`PromisedSlaWindow`, `StockLocationHolidayInput`, `upsert_location_holiday`, `compute_promised_edd_window` with `chrono::FixedOffset::east_opt(19_800)` IST `+05:30`, `is_half_day` cutoff override, weekly-off mask, `const MAX_HOLIDAY_LOOKAHEAD_DAYS: u32 = 30`)
- Modify: `packages/modules/stock_location/src/lib.rs`, `src/test_sqlite.rs` (upgrade `test_sqlite.rs` to real `rusqlite` `SqliteTestStore` + `RaceSqlStore`)
- Modify: `packages/modules/stock_location/src/tests.rs`, `src/tests_routing.rs` & Create: `packages/modules/stock_location/src/tests_geo_sla.rs`

**Interfaces:**
- Consumes: `storeos-kernel`, `storeos-mod-common`, `chrono`.
- Produces: `CoordE7`, `StockLocationGeoDto`, `set_location_geofence`, `resolve_nearest_dark_stores`, `compute_promised_edd_window`, `upsert_location_holiday`.

- [ ] **Step 1: Upgrade `test_sqlite.rs` to real `rusqlite` + write failing tests in `tests_geo_sla.rs`** covering `v1 -> v2` idempotent migration, `CoordE7` validation, radius vs polygon PIP nearest dark-store routing, IST cutoff (`16:00 IST` vs `15:59 IST`), half-day override, holiday/weekly-off shift, `MAX_HOLIDAY_LOOKAHEAD_DAYS = 30` error guard on all-days-off input, and `RaceSqlStore` OCC abort.
- [ ] **Step 2: Run `cargo test -p storeos-stock-location --offline`** — confirm expected compile/test failure.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`odoo` `digits=(10,7)` + `ZoneInfo`, `erpnext` `HolidayList` `is_half_day`, `shopware` `DeliveryTime`, `re stotre os` pincode tree) and implement `migrations_v2.rs`, `geo_ops.rs`, `routing_geo.rs`, `sla.rs` (`<= 450` lines/file, `0` floats).
- [ ] **Step 4: Run `cargo test -p storeos-stock-location --offline`** — verify all existing + new `rusqlite` tests PASS.

---

## Wave 3: `fulfillment` v2 Amazon Hardening + Meesho-Parity (`R4`)

### Task 3: `storeos-fulfillment` `v2` Schema, Models, `fetch_tracking` Provider Hook & Multi-Parcel Repository

**Files:**
- Create: `packages/modules/fulfillment/src/migrations_v2.rs` & Modify: `packages/modules/fulfillment/src/migrations.rs` (`SCHEMA_VERSION = 2` via `apply_versioned_migrations`: `fulfillments` v2 cols, `fulfillment_parcels` status/timestamps, `shipment_tracking_events` POD/parcel/weight cols, new `tracking_links`, `scan_anomalies`, `carrier_lane_slas` tables, `0` SQL FKs)
- Create: `packages/modules/fulfillment/src/models_tracking_v2.rs` & Modify: `packages/modules/fulfillment/src/models.rs` (preserve `NdrBuyerAction::{ReattemptSameAddress, UpdateAddressAndPhone}` alongside `DeliverTomorrow`/`UpdateAddress`/`AlternatePhone`/`CancelToRto`; add `ScanAnomalyKind`, `ScanAnomalyDto`, `TrackingLinkIssuedDto`, `BuyerGroupTrackingDto`, `BuyerShipmentStepperDto`, `RvpDisputeInput`, `WebhookAuthMode`, `NormalizedWebhookScan`, `ProviderTrackInput`, `ProviderTrackOutput`)
- Modify: `packages/modules/fulfillment/src/provider_traits.rs` & `packages/modules/fulfillment/src/providers_builtin.rs` (add `FulfillmentProvider::fetch_tracking`, SSRF `host_guard`, `CarrierSecurityCoordinator` circuit breaker, India carrier adapters + `custom:*`)
- Modify: `packages/modules/fulfillment/src/repository_ops.rs` & Create: `packages/modules/fulfillment/src/repository_tracking_v2.rs` (`find_fulfillment_by_awb_or_parcel` checking `fulfillments.awb_number` AND `fulfillment_parcels.tracking_number`, plus SQL queries for `tracking_links`, `scan_anomalies`, `carrier_lane_slas`, `order_group_id` buyer hydration)
- Modify: `packages/modules/fulfillment/src/lib.rs` (re-export v2 modules cleanly, keep all files `<= 450` lines)

**Interfaces:**
- Consumes: `storeos-kernel`, `storeos-mod-common`, `storeos-stock-location::sla` / `geo_ops`.
- Produces: `v2` SQLite schema, `NdrBuyerAction` backward-compatible superset, `FulfillmentProvider::fetch_tracking`, `find_fulfillment_by_awb_or_parcel`, v2 DTOs & repos.

- [ ] **Step 1: Write schema & provider smoke assertions** for `v1 -> v2` migration, `find_fulfillment_by_awb_or_parcel` hitting both primary AWB and child parcel `tracking_number`, and `fetch_tracking` deterministic output + SSRF reject.
- [ ] **Step 2: Run `cargo test -p storeos-fulfillment --offline`** — confirm expected compile failure before implementation.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`medusa`, `mercur`, `solidus`, `spree`, `re stotre os` `integrations.rs`, `hyperswitch` SSRF/breaker) and implement Task 3 files (`<= 450` lines/file).
- [ ] **Step 4: Run `cargo test -p storeos-fulfillment --offline`** — verify `v2` schema & provider tests pass.

---

### Task 4: Fail-Closed Webhooks, Per-Provider Parsers, FSM Quarantine, Multi-Parcel Rollup, Seller Isolation, `TrackingLink` Tokens & `tests_india_security.rs` Migration

**Files:**
- Create: `packages/modules/fulfillment/src/webhooks_providers.rs` (`parse_provider_webhook_batch(provider_id, headers, raw_body)` for `delhivery`, `shiprocket`, `nimbuspost`, `ekart`, `xpressbees`, `bluedart`, `custom:*` + `WebhookAuthMode` selection: `HmacSha256Hex` vs `shiprocket` `x-api-key` `ConstantTimeToken`)
- Modify: `packages/modules/fulfillment/src/webhooks.rs` (fail-closed `Unauthorized` when secret/config missing, `ful.provider_id == clean_prov` cross-provider guard, `WebhookAuthMode` dispatch + 300s skew, `LinearizableKey::TrackingWebhookDedup` + `dedup_hash`, `find_fulfillment_by_awb_or_parcel`, `assert_can_transition_fulfillment` + `scan_anomalies` quarantine on regression/post-terminal/weight discrepancy, `MAX(attempt_no) + 1` + `max_ndr_attempts` auto-RTO `RtoEscalated`, `CASE WHEN changes() = 1` atomic OCC, block raw AWB `get_public_tracking_timeline` for **ALL** `Actor::PublishableStorefront`)
- Create: `packages/modules/fulfillment/src/engine_parcel_rollup.rs` (`record_parcel_scan` + unit-complete multi-parcel terminal rollup excluding digital & canceled parcels)
- Create: `packages/modules/fulfillment/src/service_anomalies.rs` (`record_scan_anomaly`, `submit_rvp_dispute`, `resolve_rvp_dispute`, dynamic Promised EDD & `StalledInHub` SLA breach detector, `sync_cod_swapped_to_upi` atomic handler for `order` reverse sync)
- Create: `packages/modules/fulfillment/src/tracking_links.rs` (`issue_tracking_link` 128-bit CSPRNG + `token_hmac`, `get_buyer_tracking_by_token` constant-time verify + `order_group_id` per-seller white-label stepper + masked destination/phone + `rbac_filter`)
- Modify: `packages/modules/fulfillment/src/service_fulfillments.rs` (`_sink` -> `sink` `transition_fulfillment` emitting `shipment_tracking_events` + `DomainEvent::ShipmentStatusUpdated`/`ShipmentDelivered`/`RtoEscalated`, `enforce_seller_scope` returning `EngineError::NotFound`)
- Modify: `packages/modules/fulfillment/src/service_india_ops.rs` & `src/service_warehouse_ops.rs` (`enforce_seller_scope -> NotFound`, NDR `DeliverTomorrow`/`UpdateAddress`/`AlternatePhone`/`CancelToRto` + preserved `ReattemptSameAddress`/`UpdateAddressAndPhone`, `updated_phone` masked with `mask_india_phone_display`)
- Modify: `packages/modules/fulfillment/src/tests_india_security.rs` (migrate lines `202-370` to legal FSM `Pending -> PickedUp -> OutForDelivery -> NdrPending -> OutForDelivery -> Delivered` + `issue_tracking_link`/`get_buyer_tracking_by_token`)
- Create: `packages/modules/fulfillment/src/tests_tracking_hardening.rs` & `packages/modules/fulfillment/src/tests_meesho_parity.rs`

**Interfaces:**
- Consumes: Task 3 models/repos + `storeos-kernel` + `storeos-stock-location::sla`.
- Produces: Hardened `TrackingWebhookProcessor`, `TrackingLinkService`, `ParcelRollupEngine`, `AnomalyAndDisputeService`, `sync_cod_swapped_to_upi`.

- [ ] **Step 1: Migrate `tests_india_security.rs:202-370` & write failing tests** in `tests_tracking_hardening.rs` and `tests_meesho_parity.rs` covering: missing/forged secret fail-closed, `shiprocket` `x-api-key` `ConstantTimeToken`, cross-provider `ful.provider_id != clean_prov` reject, `fulfillment_parcels.tracking_number` multi-parcel webhook + rollup wait, webhook FSM regression quarantine into `scan_anomalies`, `transition_fulfillment` tracking/outbox emission, NDR `attempt_no` auto-increment + auto-RTO `RtoEscalated`, per-event POD, Promised EDD & `StalledInHub` SLA breach, `billed_weight_grams` discrepancy, RVP QC fail != arrival + seller dispute, seller `NotFound` isolation, and `TrackingLink` blocking raw AWB for BOTH guest (`customer_id: None`) and authenticated (`customer_id: Some(_)`) storefront actors.
- [ ] **Step 2: Run `cargo test -p storeos-fulfillment --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`ownpay`, `hyperswitch` webhooks, `mercur` `OrderGroup` + `validateSellerOrder -> NOT_FOUND`, `evershop`/`solidus` parcel rollup, `kong`/`apisix` token gating, `re stotre os` India carriers) and implement Task 4 (`<= 450` lines/file).
- [ ] **Step 4: Run `cargo test -p storeos-fulfillment --offline`** — verify ALL `fulfillment` tests (`tests_quoting`, `tests_warehouse_fsm`, `tests_india_security`, `tests_tracking_hardening`, `tests_meesho_parity`) PASS.

---

## Wave 4: `packages/modules/tracking` (`storeos-tracking` — Zomato Live GPS + Edge Hub, `R5`)

### Task 5: `storeos-tracking` Crate Scaffold, D1 Schema & Pure-`i128` Geo / Anti-Spoof / ETA / Route Engines

**Files:**
- Create: `packages/modules/tracking/Cargo.toml` (`worker` strictly `optional = true` under `cf-worker = ["dep:worker", "dep:js-sys", "dep:wasm-bindgen"]`; `rusqlite` in `[target.'cfg(not(target_arch = "wasm32"))'.dev-dependencies]`)
- Create: `packages/modules/tracking/src/lib.rs` (`#![forbid(unsafe_code)]`, clean re-exports, `0` `mod.rs`)
- Create: `packages/modules/tracking/src/errors.rs`
- Create: `packages/modules/tracking/src/migrations.rs` (`SCHEMA_VERSION = 1`, 10 tables: `riders`, `rider_shifts`, `vehicles`, `geofence_zones`, `delivery_tasks`, `delivery_route_stops`, `gps_checkpoint_trails`, `tracking_phone_sessions`, `delivery_pod_records`, `trail_archive_manifests`, `0` SQL FKs)
- Create: `packages/modules/tracking/src/models_fleet.rs` & `src/models_telemetry.rs`
- Create: `packages/modules/tracking/src/geo_e7.rs` (`CoordE7`, `isqrt_u128`, `sin_scaled(angle_nrad: i128)`, `cos_scaled(angle_nrad: i128)`, `atan2_scaled`, `distance_meters_i128` equirectangular `< 50 km` + integer Haversine pan-India, `is_point_in_radius_m`, `is_point_in_polygon_i128`, Base32 Geohash `1..=12`, Polyline5 & Polyline6 encoder/decoder — `0` floats)
- Create: `packages/modules/tracking/src/anti_spoof.rs` (mock reject, `1 <= accuracy_m <= 100`, monotonic `device_ts_ms` & `<= 60s` clock skew, teleport `dist_m <= max_speed_mps * dt_s + prev_acc_m + curr_acc_m`)
- Create: `packages/modules/tracking/src/eta_engine.rs` (integer EMA/alpha-beta `speed_cmps` smoother + dwell-aware remaining ETA `secs`)
- Create: `packages/modules/tracking/src/route_optimizer.rs` (lock-partitioned multi-stop route builder preserving `is_locked = true` stops + partial-POD handover validation)
- Create: `packages/modules/tracking/src/test_sqlite.rs` (`rusqlite` `SqliteTestStore` + `RaceSqlStore`) & `src/tests_geo_antispoof.rs`

**Interfaces:**
- Consumes: `storeos-kernel`, `storeos-mod-common`, `storeos-stock-location`, `storeos-fulfillment`.
- Produces: Pure-`i128` `geo_e7`, `anti_spoof`, `eta_engine`, `route_optimizer`, and `storeos-tracking` D1 schema.

- [ ] **Step 1: Scaffold crate + write failing tests in `tests_geo_antispoof.rs`** covering `angle_nrad` trig accuracy (`CoordE7` `1.745 nrad` resolution), `isqrt_u128` bounds, pan-India Haversine vs `< 50 km` equirectangular, PIP edge/concave polygons, Geohash, Polyline5/6 roundtrip, mock/accuracy `> 100m`/stale/teleport rejection, EMA speed & dwell ETA, and schema idempotency.
- [ ] **Step 2: Run `cargo test -p storeos-tracking --offline`** — confirm expected compile/test failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`erpnext` `DeliveryTrip` lock-partitioned `form_route_list`, `odoo` geo precision, `hyperswitch` precision/checked math) and implement Task 5 files (`<= 450` lines/file, `0` floats).
- [ ] **Step 4: Run `cargo test -p storeos-tracking --offline`** — verify PASS.

---

### Task 6: Fleet Registry, Atomic `LinearizableLock` Dispatch, Multi-Stop Custody & COD Sync Helpers

**Files:**
- Create: `packages/modules/tracking/src/decoders.rs` & `src/decoders_tasks.rs` (fail-closed `row_*` decoders, `<= 450` lines each)
- Create: `packages/modules/tracking/src/repository_fleet.rs` & `src/repository_tasks.rs` (D1 SQL queries, `<= 90` params, `CASE WHEN changes() = 1` OCC guards)
- Create: `packages/modules/tracking/src/service_fleet.rs` (Rider KYC/license expiry enforcement, conflict-free `rider_shifts` window overlap rejection, Vehicle weight/volume/parcel hard capacity + insurance/PUC checks + monotonic `last_odometer_meters`, GeofenceZone CRUD)
- Create: `packages/modules/tracking/src/service_dispatch.rs` (`create_delivery_task`, `assign_rider_atomic` acquiring `LinearizableLock` in fixed canonical order `DeliveryTaskDispatch -> RiderActiveClaim` with guaranteed `release_lock` on EVERY error path, multi-stop route reorder honoring `is_locked`, skip/partial-POD handover, `capture_delivery_pod` + Open-Box OTP flag, `sync_cod_swapped_to_upi` clearing `delivery_tasks.collectable_cod_minor = 0`)
- Create: `packages/modules/tracking/src/tests_fleet_dispatch.rs`

**Interfaces:**
- Consumes: Task 5 models/engines + `storeos-locking` (`LinearizableLock`) or kernel `LinearizableKey` lock port trait.
- Produces: `FleetService`, `DeliveryDispatchService`, `sync_cod_swapped_to_upi`.

- [ ] **Step 1: Write failing `rusqlite` tests in `tests_fleet_dispatch.rs`** covering: expired license reject, overlapping shift window reject, vehicle weight/volume/parcel overflow reject, backward odometer reject, concurrent `assign_rider_atomic` `LinearizableLock` race blocking double-dispatch + verifying locks released on failure, lock-partitioned stop reorder + partial-POD rider handover, and `sync_cod_swapped_to_upi`.
- [ ] **Step 2: Run `cargo test -p storeos-tracking tests_fleet_dispatch --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`erpnext` `Driver`/`Vehicle`/`DeliveryTrip`, `odoo` `fleet_vehicle_odometer`, `re stotre os` lock patterns) and implement Task 6 files (`<= 450` lines/file).
- [ ] **Step 4: Run `cargo test -p storeos-tracking tests_fleet_dispatch --offline`** — verify PASS.

---

### Task 7: Telemetry Ingestion, Portable DO/WS/SSE Hub (`0` KV Writes), Coalescer, `lz4_flex` B2 Archiver, Phone Relay & Privacy Redactor

**Files:**
- Create: `packages/modules/tracking/src/hub_controller.rs` (100% `worker`-free pure Rust `LiveHubController`: `task:{id}` / `rider:{id}` registries, WS Hibernation attachment metadata, 64-frame `VecDeque<HubBroadcastFrame>` ring buffer for `Last-Event-ID` catch-up, W3C newline-safe SSE framing with `<= 64 KiB` remainder + `30s` heartbeat, `0` KV writes)
- Create: `packages/modules/tracking/src/hub_coalescer.rs` (`15-30s` / `>= 50m` / geofence-transition dirty-flag D1 coalescer + `gps_checkpoint_trails` batch insert)
- Create: `packages/modules/tracking/src/trail_archiver.rs` (`ObjectArchivePort` trait, `MAX_ARCHIVE_CHECKPOINTS = 5_000`, `lz4_flex::compress_prepend_size`, `MAX_DECOMPRESSED_TRAIL_BYTES = 1_048_576` (`<= 1 MiB`) decompression guard, `encoded_polyline6` + SHA-256 `trail_archive_manifests` writer)
- Create: `packages/modules/tracking/src/phone_relay.rs` (`TelephonyBridge` trait, `mask_india_phone_display` `+91-XXXXXX1234`, ephemeral `tracking_phone_sessions`, authorization via `Actor::Rider` assigned task, authenticated `PublishableStorefront` `store_telephony_relay` owning order/group, OR `initiate_masked_call_by_token` with valid `TrackingLink` token)
- Create: `packages/modules/tracking/src/privacy_redactor.rs` (immediate terminal `Delivered`/`Canceled`/`RtoInitiated` handler running SQL `UPDATE delivery_tasks SET last_lat_e7 = NULL, last_lng_e7 = NULL, terminal_redacted_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ?`, expiring active `tracking_phone_sessions`, emitting final terminal redacted hub frame, triggering B2 archive)
- Create: `packages/modules/tracking/src/service_telemetry.rs` (`ingest_rider_gps_ping`: `Actor::Rider` ownership + rate-limit key, `anti_spoof` gate, `geofence_zones` entry/exit triggers, `eta_engine` update, `LiveHubController` broadcast, `hub_coalescer` flush)
- Create: `packages/modules/tracking/src/tests_hub_privacy.rs`

**Interfaces:**
- Consumes: Tasks 5 & 6 + `storeos-fulfillment::tracking_links` (or token verification port) + `storeos-kernel::rbac_filter`.
- Produces: `TelemetryService`, `LiveHubController`, `CheckpointCoalescer`, `TrailArchiver`, `PhoneRelayService`, `PrivacyRedactor`.

- [ ] **Step 1: Write failing tests in `tests_hub_privacy.rs`** covering: `64`-frame ring buffer `Last-Event-ID` catch-up + W3C SSE newline safety (`0` KV writes), `15-30s` / `>= 50m` coalescer skipping micro-jitters while flushing thresholds/transitions, `lz4_flex` roundtrip + rejecting `> 5_000` checkpoints and crafted `> 1 MiB` decompression header, `PhoneRelayService` `+91-XXXXXX1234` masking across Rider + Customer Owner + `TrackingLink` token (rejecting unauthorized callers), and terminal `Delivered`/`Canceled`/`RtoInitiated` immediately setting SQL `last_lat_e7 = NULL, last_lng_e7 = NULL` + expiring phone sessions + closing hub stream.
- [ ] **Step 2: Run `cargo test -p storeos-tracking tests_hub_privacy --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`odoo/bus` `LastFetchedId`, `apisix` SSE framing/limits, `bolt.diy` `StreamRecoveryManager`, `hyperswitch`/`ownpay` PII masking) and implement Task 7 files (`<= 450` lines/file).
- [ ] **Step 4: Run `cargo test -p storeos-tracking --offline`** — verify ALL `storeos-tracking` tests PASS (plus `cargo check -p storeos-tracking --features cf-worker --offline`).

---

## Wave 5: `packages/modules/order` E2E `order <-> fulfillment <-> tracking` Sync (`R5`)

### Task 8: `storeos-order` `v2` Schema, Multi-Fulfillment Qty Rollup, Open-Box OTP/POD, RVP/Weight Claims & COD->UPI Reverse Sync

**Files:**
- Modify: `packages/modules/order/Cargo.toml` (`storeos-tracking.workspace = true`)
- Create: `packages/modules/order/src/migrations_v2.rs` & Modify: `packages/modules/order/src/migrations.rs` (`SCHEMA_VERSION = 2` via `apply_versioned_migrations`: `processed_sync_events` with `UNIQUE(shop_id, source_event_id)`, `order_items.returned_quantity` distinct from `return_received_quantity`, `orders.collectable_cod_minor`, `0` SQL FKs)
- Modify: `packages/modules/order/src/models_ops.rs` (add `OrderClaimReason::WeightDiscrepancy`)
- Create: `packages/modules/order/src/inputs_tracking.rs` (keep `inputs.rs <= 450` lines)
- Create: `packages/modules/order/src/service_tracking_sync.rs` (keep `service_fulfillment_sync.rs <= 450` lines):
  - `consume_fulfillment_or_tracking_event`: idempotent `processed_sync_events` insert; item matching (`FulfillmentItemDto.line_item_id` -> `OrderLineItemDto.id` / `order_item_id`, fallback `variant_id` / `sku` on active shippable items); `OrderFulfillmentStatus::Delivered` via `derive_order_fulfillment_status` (no invalid `OrderStatus::Delivered`); Open-Box OTP verification + `pod_photo_url`/`pod_signature_ref` timeline; auto `order_claims` (`display_id = format!("CLM-AUTO-{}", &claim_id.as_str()[..10])`) + `order_claim_items` (`WrongItem`/`Damaged`/`WeightDiscrepancy`) on failed RVP QC or weight discrepancy.
  - `swap_cod_to_upi_occ` + `reconcile_cod_swap_from_outbox`: sets `orders.collectable_cod_minor = 0`, emits `DomainEvent::OrderCodSwappedToUpi`, calls `storeos-fulfillment::sync_cod_swapped_to_upi` & `storeos-tracking::sync_cod_swapped_to_upi` with retryable idempotent outbox recovery on transient downstream OCC conflicts.
- Modify: `packages/modules/order/src/lib.rs`
- Create: `packages/modules/order/src/tests_tracking_e2e_sync.rs`

**Interfaces:**
- Consumes: `storeos-fulfillment`, `storeos-tracking`, `storeos-kernel`.
- Produces: `OrderTrackingSyncService`, `v2` schema, `OrderClaimReason::WeightDiscrepancy`, retryable `reconcile_cod_swap_from_outbox`.

- [ ] **Step 1: Write failing `rusqlite` tests in `tests_tracking_e2e_sync.rs`** covering: duplicate `processed_sync_events` idempotent noop, multi-fulfillment partial item rollup (`PartiallyDelivered` -> `OrderFulfillmentStatus::Delivered` only when ALL units delivered), Open-Box OTP verification + POD timeline attachment, RVP QC fail & `WeightDiscrepancy` auto-creating `order_claims` with unique `display_id`, and pre-delivery COD->UPI swap clearing `collectable_cod_minor = 0` across `order`, `fulfillment`, and `tracking` including transient OCC outbox retry.
- [ ] **Step 2: Run `cargo test -p storeos-order tests_tracking_e2e_sync --offline`** — confirm expected failures.
- [ ] **Step 3: Stage-2 Live 20-Repo Cross-Check** (`medusa`, `mercur`, `solidus`, `saleor` order/return/fulfillment sync, `hyperswitch`/`ownpay` idempotent outbox) and implement Task 8 (`<= 450` lines/file).
- [ ] **Step 4: Run `cargo test -p storeos-order --offline`** — verify ALL `order` tests PASS.

---

## Wave 6: Final Workspace Hygiene, Security, Clippy, Test & `wasm32` Gates

### Task 9: Stage-3 Zero-Gap Audit & Mandatory Offline Completion Gates

- [ ] **Step 1: Structural & Clean-Room Audit (`C:\Users\satya\Documents\storeos-v2`):**
  - Verify EVERY modified/added `.rs` file is `<= 450` lines (`0` violations).
  - Verify `0` `mod.rs` files across workspace.
  - Verify `#![forbid(unsafe_code)]` on `storeos-tracking` and all touched crates; `0` `f32`/`f64` floats; `0` SQL `FOREIGN KEY`s; `0` production `unwrap()`/`expect()`/`panic!()`/`[i]`; `0` competitor strings in `packages/*`; `0` KV writes on telemetry/streaming paths; `0` `packages/api` or `apps/edge-worker` server scaffolding.
- [ ] **Step 2: Run Mandatory Workspace Gates (`--offline`):**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings` (exit `0`)
  - `cargo test --workspace --offline` (exit `0`, `0` skipped)
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (exit `0`, plus `cargo check -p storeos-tracking --features cf-worker --target wasm32-unknown-unknown --offline`)
- [ ] **Step 3: Write Hinglish Walkthrough & Handoff Report** citing exact verified command outputs and clickable `file:///` links.
