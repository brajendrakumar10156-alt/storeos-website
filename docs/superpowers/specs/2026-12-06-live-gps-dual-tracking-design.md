# StoreOS V2 Dual-Mode Tracking & Live GPS (`storeos-tracking` + `kernel` / `stock_location` / `fulfillment` / `order` Upgrades) Design Specification (Hinglish)

> **Status:** Builder-Checked & Locked (`2026-12-06`, Revision 2) — Stage-1 20-Repo Pre-Read (`medusa`, `mercur`, `saleor`, `vendure`, `shopware`, `solidus`, `spree`, `evershop`, `odoo`, `erpnext`, `orocommerce`, `re stotre os`, `StoreOS`, `RUST`, `hyperswitch`, `ownpay`, `kong`, `apisix`, `bolt.diy`, plus `ref-resend-rust`/`ref-postal-mime`/`ref-mail-parser`), Meesho-parity India marketplace logistics synthesis, aur 18 Builder-Check settlements (`#1–#18`) ke saath 100% Cloudflare Workers + D1 + Durable Objects + WASM ready.

---

## 1. Mission, Architecture & Zero-Duplication Boundary (`Approach A`)

StoreOS V2 mein **Dual-Mode Tracking** ek saath do production tracks ko zero-shortcut Rust architecture ke saath solve karta hai:

1. **Track 1 — Amazon + Meesho-Parity Multi-Courier & Marketplace Tracking (`kernel` + `stock_location` + `fulfillment` + `order`):**
   - Multi-seller split (`order_group_id`) par white-label buyer stepper (`Confirmed -> Packed -> PickedUp -> InTransit -> ReachedHub -> OutForDelivery -> Delivered`), HMAC/salted `TrackingLink` tokens (raw AWB guest enumeration band), fail-closed carrier webhooks + `FulfillmentProvider::fetch_tracking` polling (`delhivery`, `shiprocket`, `nimbuspost`, `ekart`, `xpressbees`, `bluedart`, `custom:*`), NDR `attempt_no` auto-increment + buyer self-serve reschedule/alternate-phone + auto-RTO escalation, multi-parcel terminal rollup, per-event POD & Open-Box OTP, dynamic Promised EDD (IST cutoff + holiday calendar + lane SLA) & SLA breach detection, `billed_weight_grams` vs `chargeable_grams` scan anomaly quarantine, RVP doorstep QC (`qc_passed`, `qc_image_url`, `qc_failure_reason`) + seller wrong-return dispute hooks, pre-delivery COD->UPI swap sync (`collectable_cod_minor = 0`), aur strict seller ownership isolation (`NotFound` anti-enumeration).
2. **Track 2 — Zomato-Style Hyperlocal Live Rider GPS & Portable Edge Hub (`storeos-tracking`):**
   - Naya module crate `packages/modules/tracking` (`storeos-tracking`): pure `i128` `geo_e7` math (`CoordE7`, minimax trig, `isqrt`, radius/polygon PIP, Base32 Geohash, Polyline5/6), anti-spoof gate (`is_mock_location`, `accuracy_m <= 100`, teleport velocity check), α-β/EMA speed smoother + dwell-aware dynamic ETA, rider KYC/shift/vehicle/monotonic odometer registry, `LinearizableLock` atomic dispatch + lock-partitioned multi-stop route + skip/partial-POD handover, portable Durable Object / WS Hibernation / SSE Hub controller (`0` KV writes, 64-frame ring buffer, `15-30s`/`>= 50m` D1 checkpoint coalescer, `lz4_flex` B2 trail archiver), ephemeral signed phone relay (`+91-XXXXXX1234`) + pluggable `TelephonyBridge` trait, aur terminal transition (`Delivered`/`Canceled`/`RtoInitiated`) par turant live GPS + rider phone redaction.

### 1.1 `AGENTS.md` Section 4 Boundary & Acyclic Cargo Dependency DAG

- **Approach A (Bottom-Up, Zero Premature Server Scaffolding):** `AGENTS.md` Section 4 ke mutabik is milestone mein `packages/api` HTTP router ya `apps/edge-worker` Wrangler binary scaffold **nahi** banaya jayega. `storeos-tracking` apna poora real-time Durable Object / WebSocket Hibernation / SSE Hub state engine (`LiveHubController`), frame codec, coalescer, aur `TelephonyBridge` / `ObjectArchivePort` traits **100% `worker`-free pure Rust** library controllers ke roop mein expose karega (optional `cf-worker = ["dep:worker", "dep:js-sys", "dep:wasm-bindgen"]` feature ke saath, bilkul `packages/modules/locking/Cargo.toml` ki tarah), taaki default native tests aur `storeos-order` build mein `worker` pull na ho aur aage chal kar `apps/edge-worker` sirf ek thin transport binding lagaye.
- **Strictly Acyclic Cargo Dependency DAG (Zero Cycles):**
  ```text
  storeos-kernel (packages/core/kernel)
     ^
  storeos-mod-common (packages/modules/common)
     ^
  storeos-stock-location (packages/modules/stock_location)
     ^
  storeos-fulfillment (packages/modules/fulfillment)
     ^
  storeos-tracking (packages/modules/tracking)
     ^
  storeos-order (packages/modules/order)
  ```
  - **Cycle-Free Proof:** `storeos-tracking` kabhi `storeos-order` par depend nahi karta (wo sirf `storeos-kernel` se `OrderId`/`OrderGroupId`/`SellerId`/`CustomerId` aur `storeos-fulfillment` se `FulfillmentDto`/`FulfillmentStatus` types leta hai). `storeos-fulfillment` kabhi `storeos-tracking` ya `storeos-order` par depend nahi karta. `storeos-order` `storeos-fulfillment` aur `storeos-tracking` dono par depend karke E2E sync chalata hai (forward outbox consumer + reverse COD->UPI sync).

### 1.2 Mandatory Workspace & Cloudflare Laws

- **Rust Safety:** Sabhi crate roots par `#![forbid(unsafe_code)]`; `0` `mod.rs` files; har `.rs` file `<= 450` lines; `0` production `unwrap()`, `expect()`, `panic!()`, ya `[i]` slice indexing (`clippy::indexing_slicing` clean).
- **Zero-Float Math:** Telemetry, coordinates (`CoordE7` `i64` + `i128` intermediates), distance, speed, ETA, weight, aur money (`Paise` / `bps` / `rust_decimal`) mein `0` `f32`/`f64` floats.
- **D1 SQLite Hygiene:** `0` SQL `FOREIGN KEY` constraints (`packages/modules/common/src/links_registry.rs` mein logical edges register honge); har multi-statement write mein atomic OCC abort guard (`CASE WHEN changes() = 1` + post-commit `rows_affected` check); `<= 90` bound `?` params per statement aur `<= 100` statements per batch.
- **Zero KV Writes on Hot Paths:** Live GPS ingestion, WS/SSE fanout, `Last-Event-ID` catch-up, aur rate-limiting mein `0` Cloudflare KV writes honge.
- **Locked Offline Crates Only:** `Cargo.lock` mein pehle se mojood crates hi use honge (`worker 0.9.0` optional `cf-worker` feature ke peeche, `hmac 0.12.1`, `sha2 0.10.9`, `constant_time_eq 0.6.2`, `subtle 2.6.1`, `zeroize 1.9.0`, `aes-gcm 0.10.3`, `hkdf 0.12.4`, `p256 0.13.2`, `getrandom 0.2.17`, `chrono 0.4.45` (`alloc`), `bitflags 2.13.2`, `lz4_flex 0.14.2`, `twox-hash 2.1.5`, `crc32fast 1.5.6`, `rust_decimal 1.43.0`, `ulid 3.0.0`, `ipnet 2.12.2`, `rusqlite 0.40.2` dev-only). Root `Cargo.toml` `[workspace.dependencies]` mein `twox-hash = "2.1.5"` aur `crc32fast = "1.5.6"` explicitly add honge.
- **Clean-Room Rule:** `packages/*` mein zero copied OSS code aur zero competitor brand names honge (`custom:*` ya neutral capability names use honge).

---

## 2. 20-Repo Parity & Gap-Closure Matrix

Stage-1 live audit ke aadhar par 20 local reference ecosystems se comparison aur StoreOS V2 ka exact closure plan:

| Capability (R2–R5 & Meesho-Parity) | OSS Commerce Benchmarks (`medusa`, `mercur`, `saleor`, `vendure`, `shopware`, `solidus`, `spree`, `evershop`, `odoo`, `erpnext`, `orocommerce`) | Security / Edge / V0-V1 Benchmarks (`hyperswitch`, `ownpay`, `kong`, `apisix`, `bolt.diy`, `re stotre os`, `StoreOS`, `RUST`, `ref-*`) | StoreOS V2 Gap Closure & Upgrade |
|---|---|---|---|
| **Strict Fulfillment FSM & Webhook Guard** | `medusa` timestamp-only; `vendure` `Pending->Delivered` hole; `evershop` phase transitions; `solidus` Shipment FSM | `ownpay` `markCompletedIfNotTerminal`; `re stotre os` V1 normalized status | Exhaustive Rust `FulfillmentStatus` FSM webhook ke andar enforce + out-of-order scans `scan_anomalies` mein quarantine (`webhooks.rs`). |
| **Inbound Courier Webhooks + Polling** | `medusa`/`saleor`/`vendure`/`solidus` mein inbound courier webhook ya `fetch_tracking` nahi | `hyperswitch` constant-time HMAC; `ownpay` `abs(skew)<=300` + fail-closed secret; `re stotre os` 5 India carriers | Fail-closed `sealed_webhook_secret`, `LinearizableKey::WebhookDedup` + `dedup_hash`, per-provider parsers + `FulfillmentProvider::fetch_tracking` (`provider_traits.rs`). |
| **Multi-Parcel Terminal Rollup** | `mercur` `hasUnfulfilledItems`; `evershop` item SQL sum + `canceled` order; `solidus` `Carton` rollup | `RUST`/`re stotre os` single-parcel heavy | `fulfillment_parcels.parcel_status` + unit-complete item/parcel rollup (digital excluded, canceled excluded, sabhi active parcels terminal hone par hi Order `Delivered`). |
| **Public Tracking Token vs Raw AWB** | Sabhi 11 platforms raw `tracking_number` expose karti hain; `evershop` isolated HS256 JWT; `mercur` `*orders.seller` scrub | `kong` single-token + `max_expiration`; `apisix` hide token + no query logs; `RUST` branded link blueprint | HMAC/salted `TrackingLink` tokens bound to `order_group_id`/`order_id`/`fulfillment_id`, raw AWB guest enumeration block, `rbac_filter` white-label stepper. |
| **Per-Seller Split (`order_group_id`) & Isolation** | `mercur` `OrderGroup` (`og_*`) + `validateSellerOrder -> NOT_FOUND` | `hyperswitch` merchant/profile isolation; `StoreOS V1` basic | `order_group_id` buyer stepper grouping + seller ownership check returning `EngineError::NotFound` on cross-seller probes (`service_fulfillments.rs`, `service_india_ops.rs`). |
| **NDR Attempt, Reschedule & Auto-RTO** | Kisi bhi OSS commerce repo mein native NDR/auto-RTO nahi | `re stotre os` V1 `ndr_events` + `NdrBuyerAction` (par `attempt_no = 1` hardcoded) | `MAX(attempt_no) + 1`, `DeliverTomorrow` / `UpdateAddress` / `AlternatePhone` / `CancelToRto`, `updated_phone` `+91-XXXXXX1234` masked, `attempt_no >= max_ndr_attempts` par auto-RTO + `RtoEscalated`. |
| **RVP Doorstep QC & Weight Discrepancy** | `solidus` `ReturnItem` `reception_status` (`shipped_wrong_item`); `spree` arrival != receipt; `erpnext` `is_rejected_warehouse` | `re stotre os` V1 `qc_passed`/`qc_image_url` on tracking events | `qc_passed` / `qc_image_url` / `qc_failure_reason` + `billed_weight_grams` vs `chargeable_grams` discrepancy quarantine + `order_claims` wrong-return/weight dispute hook. |
| **Dark-Store Coords, Geofence & Cutoff/Holiday SLA** | `odoo` `digits=(10,7)` + `opening_hours`/`ZoneInfo`; `erpnext` `HolidayList` (`is_half_day`); `shopware` `DeliveryTime`; `medusa`/`saleor` text+postal only | `re stotre os` / `RUST` 112.5 KB pincode radix bit-tree (no lat/lng) | `stock_location` `v2`: `CoordE7` (`lat_e7`, `lng_e7`), radius + polygon geofences, pure-`i128` PIP/distance nearest dark-store routing, IST cutoff + holiday/weekly-off SLA helper (`sla.rs`). |
| **Rider, Shift, Vehicle, Odometer & Route** | `erpnext` `Driver` license bounds, `Vehicle` insurance, `DeliveryTrip` lock-partitioned `form_route_list` + `stop_delay`; `odoo` `fleet_vehicle_odometer` `max` | Kisi bhi V0/V1/Edge repo mein nahi | `storeos-tracking`: `Actor::Rider`, KYC/license gate, conflict-free shifts, vehicle weight/volume/parcel cap, monotonic odometer, `LinearizableLock` atomic dispatch, lock-partitioned stops + partial-POD handover. |
| **Pure-`i128` Geo Math & Anti-Spoof** | Zero live GPS math across all 11 platforms | Zero offline GIS crates in `Cargo.lock` | `geo_e7.rs` (`i128` minimax `sin`/`cos`/`atan2` + `isqrt`, PIP, Geohash, Polyline5/6), `anti_spoof.rs` (mock reject, `<= 100m` accuracy, teleport speed check), `eta_engine.rs` (EMA smoother + dwell ETA). |
| **Portable DO/WS/SSE Hub (`0` KV Writes)** | `odoo/bus` `LastFetchedId` catch-up + unguessable targets | `apisix` SSE framing/remainder/disconnect abort + WS limits; `kong` delayed sync; `bolt.diy` `StreamRecoveryManager`; `worker 0.9.0` DO Hibernation | `LiveHubController`: `0` KV writes, 64-frame ring buffer, `15-30s`/`>= 50m` D1 coalescer, `lz4_flex` B2 trail archiver, W3C SSE newline-safe frames + WS attachment tags. |
| **Phone Masking & Post-Delivery GPS Scrub** | `odoo/phone_validation` E.164 normalization | `hyperswitch` `PhoneNumberStrategy` last-4; `ownpay` `PiiMasker`; `bolt.diy` `EnvMasking`; `kernel/rbac_filter.rs` | `mask_india_phone_display` (`+91-XXXXXX1234`), `TelephonyBridge` ephemeral `tracking_phone_sessions`, terminal state par turant GPS coord + rider phone redaction. |

---

## 3. Full Module-by-Module Technical Design

### 3.1 R2: `packages/core/kernel` (`storeos-kernel`) Upgrades

Line-budget guard: `ids.rs` (`414`), `rbac.rs` (`434`), `events.rs` (`423`) 450-line limit ke kareeb hain. Isliye helper structs/maps ko clean sibling files (`events_tracking.rs`, `rbac_tracking.rs`) mein rakha jayega aur `lib.rs` se re-export kiya jayega (`0` `mod.rs`).

1. **`src/types/ids.rs` + `src/types.rs`:**
   - `define_typed_ids!` mein 6 naye typed IDs add honge:
     - `RiderId => RiderTag`
     - `RiderShiftId => RiderShiftTag`
     - `DeliveryTaskId => DeliveryTaskTag`
     - `GeofenceZoneId => GeofenceZoneTag`
     - `TrackingLinkId => TrackingLinkTag`
     - `GpsPingId => GpsPingTag`
   - Agar `ids.rs` 450 lines cross kare, to domain-specific `define_typed_ids!` groups ko `types/ids_logistics.rs` mein move karke `types/ids.rs` & `types.rs` se re-export kiya jayega.
2. **`src/types/context.rs`:**
   - `Actor` enum mein naya variant add hoga:
     ```rust
     Rider {
         rider_id: RiderId,
         shop_id: ShopId,
         user_id: Option<UserId>,
         permissions: Vec<String>,
     }
     ```
   - `Actor::shop_id()` `Some(shop_id)` return karega; `is_merchant_or_admin()` `false` return karega; `packages/modules/common/src/entity_helpers.rs` mein `actor_label_for_audit` `"rider:{rider_id}"` emit karega.
3. **`src/rbac.rs` + `src/rbac_tracking.rs` + `packages/modules/rbac/src/presets.rs`:**
   - `CORE_POLICY_RESOURCES` mein add honge: `"rider"`, `"rider_shift"`, `"delivery_task"`, `"geofence_zone"`, `"tracking_link"`, `"gps_ping"`, `"scan_anomaly"`, `"telephony_relay"` (plus `"store_tracking"` aur `"store_telephony_relay"` storefront capabilities).
   - `enforce_permission`:
     - `Actor::Rider`: sirf self-scoped rider operations allow honge — `("delivery_task", "read" | "update")`, `("gps_ping", "create")`, `("rider_shift", "read" | "create" | "update")`, `("telephony_relay", "create" | "read")`, `("rider", "read")` (aur service layer `task.rider_id == actor.rider_id` verify karega). Koi admin/finance/order-cancel permission nahi milega!
     - `Actor::PublishableStorefront`:
       - Guest (`customer_id: None`) aur Authenticated (`customer_id: Some(_)`) dono ko `("store_tracking", "read")` allow hoga (jo service layer par mandatory HMAC/salted `TrackingLink` token verification se gated rahega — raw AWB par kabhi nahi!).
       - Authenticated `Actor::PublishableStorefront { customer_id: Some(_), .. }` ko `("store_telephony_relay", "create" | "read")` allow hoga (service layer order/order_group ownership verify karega); guest buyer valid unrevoked unexpired `TrackingLink` token ke zariye `PhoneRelayService::initiate_masked_call_by_token` use kar sakega.
   - `StaffRolePreset::Manager` & `Packer` (`presets.rs`) mein `delivery_task`, `rider`, `scan_anomaly`, `tracking_link` least-privilege permissions add hongi.
4. **`src/rbac_filter.rs` + `src/security/sanitize.rs`:**
   - `sanitize.rs` mein `mask_india_phone_display(phone: &str) -> String` add hoga: valid Indian/E.164 number ke last 4 digits rakh kar exact `+91-XXXXXX1234` format return karega (short/malformed inputs par `"****"` fail-safe).
   - `SECRET_CREDENTIAL_FIELDS` (`rbac_filter.rs`) mein add honge: `"device_hmac_secret_sealed"`, `"relay_bridge_token"`, `"tracking_token_hmac"`, `"phone_sealed"`, `"open_box_otp_sha256"`.
   - `FieldFilterPolicy::public_hidden_fields` mein add honge: `"rider_phone"`, `"driver_phone"`, `"updated_phone"`, `"updated_address_json"`, `"receiver_name"`, `"pod_photo_url"`, `"pod_signature_ref"`, `"pod_lat_e7"`, `"pod_lng_e7"`, `"lat_e7"`, `"lng_e7"`, `"last_lat_e7"`, `"last_lng_e7"`, `"billed_weight_grams"`, `"courier_cost_minor"`, `"seller_payout_minor"`, `"weight_discrepancy_grams"`.
   - `strip_restricted_fields` mein `Actor::Rider { .. }` ka dedicated arm add hoga: `platform_hidden_fields` ke saath saare financial/margin/RTO-score/unrelated-customer-PII fields (`"cost_paise"`, `"cost_minor"`, `"supplier_cost_minor"`, `"cogs_paise"`, `"cogs_minor"`, `"margin_paise"`, `"margin_minor"`, `"min_margin_minor"`, `"max_margin_minor"`, `"total_revenue"`, `"freight_cost_minor"`, `"carrier_cost_minor"`, `"platform_fee_minor"`, `"rto_charge_minor"`, `"net_remitted_minor"`, `"seller_payout_minor"`, `"utr_12digit"`, `"bank_utr"`, `"crf_id"`, `"rto_risk_score"`, `"rto_reasons"`, `"rto_reasons_json"`, `"rto_global_hash_hit"`, `"rto_risk_notes"`, `"billed_weight_grams"`, `"weight_discrepancy_grams"`, `"open_box_otp_sha256"`, `"email_sealed"`, `"phone_sealed"`, `"gstin_sealed"`, `"email_hmac"`, `"phone_hmac"`, `"gstin_hmac"`, `"payment_details"`, `"professional_details"`, `"internal_note"`, `"private_metadata"`) strip honge.
   - `collect_staff_blocked_fields`: missing `finance:read`/`analytics:read` staff ke liye `"courier_cost_minor"`, `"seller_payout_minor"`, `"billed_weight_grams"`, `"weight_discrepancy_grams"` strip honge; missing `customers_pii:read` staff ke liye `"rider_phone"`, `"driver_phone"`, `"updated_phone"`, `"updated_address_json"` strip honge.
   - `redact_terminal_tracking_json(value: &mut Value, status: &str)` helper add hoga jo `DELIVERED`, `CANCELED`, `RTO_INITIATED`, `RTO_IN_TRANSIT`, `RTO_DELIVERED` states mein `lat_e7`, `lng_e7`, `last_lat_e7`, `last_lng_e7`, `pod_lat_e7`, `pod_lng_e7`, `rider_phone`, `driver_phone`, `updated_phone`, `updated_address_json`, `receiver_name`, aur `polyline` coordinates turant strip/null kare.
5. **`src/types/keys.rs`:**
   - `LinearizableKey` mein 5 naye variants (all `requires_linearizable_store() == true`):
     - `DeliveryTaskDispatch { shop_id: ShopId, task_id: DeliveryTaskId }` -> `storeos:v2:dtk:{shop_id}:{task_id}`
     - `RiderActiveClaim { shop_id: ShopId, rider_id: RiderId }` -> `storeos:v2:rdr:{shop_id}:{rider_id}`
     - `TrackingWebhookDedup { shop_id: ShopId, provider: String, dedup_key: String }` -> `storeos:v2:twd:{shop_id}:{prov}:{dedup_key}`
     - `PhoneRelaySession { shop_id: ShopId, session_id: String }` -> `storeos:v2:phrel:{shop_id}:{sid}`
     - `GpsPingRateLimit { shop_id: ShopId, rider_id: RiderId }` -> `storeos:v2:gpsrl:{shop_id}:{rider_id}`
6. **`src/events.rs` + `src/events_tracking.rs`:**
   - Naye `DomainEvent` variants (and `event_name()` mappings):
     - `RtoEscalated { shop_id, fulfillment_id, order_id, attempt_no, reason_code }` (`"shipment.rto_escalated"`)
     - `ScanAnomalyDetected { shop_id, fulfillment_id, anomaly_kind, billed_weight_grams, chargeable_grams }` (`"shipment.scan_anomaly"`)
     - `RvpQcRecorded { shop_id, fulfillment_id, qc_passed, qc_failure_reason }` (`"shipment.rvp_qc_recorded"`)
     - `RiderLocationUpdated { shop_id, rider_id, delivery_task_id, lat_e7, lng_e7, eta_secs, recorded_at_ms }` (`"tracking.rider_location_updated"`)
     - `DeliveryTaskAssigned { shop_id, delivery_task_id, fulfillment_id, order_id, rider_id }` (`"tracking.task_assigned"`)
     - `DeliveryEtaUpdated { shop_id, delivery_task_id, fulfillment_id, eta_secs, promised_arrival_ms, sla_breached }` (`"tracking.eta_updated"`)
     - `GeofenceTriggered { shop_id, zone_id, rider_id, delivery_task_id, trigger_kind }` (`"tracking.geofence_triggered"`)
     - `DeliveryPodCaptured { shop_id, delivery_task_id, fulfillment_id, order_id, otp_verified, has_photo }` (`"tracking.pod_captured"`)
     - `OrderCodSwappedToUpi { shop_id, order_id, order_group_id, previous_cod_minor }` (`"order.cod_swapped_to_upi"`)

---

### 3.2 R3: `packages/modules/stock_location` (`storeos-stock-location`) Upgrades

`crud_service.rs` (`431`), `lifecycle_service.rs` (`429`), `repository.rs` (`425`) aur `models.rs` ke core `StockLocationDto` ko chhoo kar 450-line cap breach nahi hone denge — saara naya geo CRUD, `StockLocationGeoDto`, `set_location_geofence`, aur geo SQL repository queries `migrations_v2.rs`, `geo_ops.rs`, `routing_geo.rs`, aur `sla.rs` mein rahengi (`Cargo.toml` mein `chrono.workspace = true` add hoga).

1. **Schema Migration (`v1 -> v2` via `apply_versioned_migrations`):**
   - `SCHEMA_VERSION = 2`. Step 1 wraps existing `DDL_STATEMENTS`; Step 2 executes:
     - `ALTER TABLE stock_location_addresses ADD COLUMN lat_e7 INTEGER;`
     - `ALTER TABLE stock_location_addresses ADD COLUMN lng_e7 INTEGER;`
     - `ALTER TABLE stock_location_addresses ADD COLUMN geolocalized_at_ms INTEGER;`
     - `ALTER TABLE stock_locations ADD COLUMN lat_e7 INTEGER;`
     - `ALTER TABLE stock_locations ADD COLUMN lng_e7 INTEGER;`
     - `ALTER TABLE stock_locations ADD COLUMN geofence_radius_m INTEGER;`
     - `ALTER TABLE stock_locations ADD COLUMN geofence_polygon_json TEXT;`
     - `CREATE TABLE IF NOT EXISTS stock_location_geofences (id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, stock_location_id TEXT NOT NULL, name TEXT NOT NULL, zone_kind TEXT NOT NULL, radius_m INTEGER, polygon_json TEXT, priority_rank INTEGER NOT NULL DEFAULT 100, is_active INTEGER NOT NULL DEFAULT 1, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, deleted_at_ms INTEGER);`
     - `CREATE TABLE IF NOT EXISTS stock_location_holidays (id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, stock_location_id TEXT, holiday_date_yyyymmdd INTEGER NOT NULL, is_half_day INTEGER NOT NULL DEFAULT 0, is_weekly_off INTEGER NOT NULL DEFAULT 0, label TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, deleted_at_ms INTEGER);`
     - Unique index: `idx_sloc_holidays_unique ON stock_location_holidays(shop_id, COALESCE(stock_location_id, '__SHOP__'), holiday_date_yyyymmdd) WHERE deleted_at_ms IS NULL`.
2. **Pure-`i128` `CoordE7` & Nearest Dark-Store Routing (`geo_ops.rs` + `routing_geo.rs`):**
   - `CoordE7 { pub lat_e7: i64, pub lng_e7: i64 }` (`[-900_000_000..=900_000_000]`, `[-1_800_000_000..=1_800_000_000]`).
   - Radius check (`dist_sq_m <= (radius_m as i128)^2`) aur `i128` cross-product ray-casting Point-in-Polygon (PIP) evaluator (`polygon_json` = bounded `Vec<CoordE7>`, `3..=256` vertices).
   - `resolve_nearest_dark_stores(store, ctx, input: ResolveGeoDestinationInput)`:
     1. Coordinates valid hone par active `DarkStore`/`RetailStore`/`Warehouse` locations ki geofence evaluate karta hai (polygon match > radius match > pincode fallback).
     2. Pure `i128` distance `distance_meters_i128(loc_coord, dest_coord)` compute karke sort order deta hai: `(geofence_matched DESC, distance_m ASC, priority_rank ASC, id ASC)`.
3. **IST Cutoff + Holiday Calendar SLA Helper (`sla.rs`):**
   - `chrono::FixedOffset::east_opt(19_800)` (`Asia/Kolkata` `+05:30`) use karke `order_placed_ms` ko IST date/hour mein convert karta hai.
   - Agar `ist_hour >= dispatch_cutoff_hour_ist` (ya order date weekly-off/full-holiday par pade), to dispatch next non-holiday working day par shift hota hai; `is_half_day` par configurable cutoff override (default `13:00 IST`) lagta hai.
   - Adversarial bound: `const MAX_HOLIDAY_LOOKAHEAD_DAYS: u32 = 30;` forward scan ko cap karta hai taaki saare din holiday/weekly-off hone par infinite loop na ho (`EngineError::Validation` return kare).
   - `compute_promised_edd_window(placed_ms, cutoff_hour_ist, holidays, weekly_off_mask, min_transit_days, max_transit_days) -> PromisedSlaWindow { dispatch_day_yyyymmdd, promised_min_ms, promised_max_ms }`.
4. **Real SQLite Tests (`test_sqlite.rs` + `tests_geo_sla.rs`):**
   - `stock_location/Cargo.toml` dev-deps mein `rusqlite.workspace = true` add karke `tests.rs`, `tests_routing.rs`, aur naye `tests_geo_sla.rs` ko real `rusqlite` `SqliteTestStore` + `RaceSqlStore` par chalaya jayega.

---

### 3.3 R4: `packages/modules/fulfillment` (`storeos-fulfillment`) Upgrades (Amazon + Meesho-Parity)

`models.rs` (`448` lines) ko split/augment karne ke liye naye DTOs `models_tracking_v2.rs`, migrations `migrations_v2.rs`, per-provider webhooks `webhooks_providers.rs`, token/stepper `tracking_links.rs`, anomalies/disputes `service_anomalies.rs`, aur multi-parcel rollup `engine_parcel_rollup.rs` mein rakhe jayenge.

1. **Schema Migration (`v1 -> v2` via `apply_versioned_migrations`):**
   - `SCHEMA_VERSION = 2`.
   - `fulfillments` extensions: `promised_edd_ms INTEGER`, `sla_breached INTEGER NOT NULL DEFAULT 0`, `sla_breach_reason TEXT`, `billed_weight_grams INTEGER`, `weight_discrepancy_grams INTEGER NOT NULL DEFAULT 0`, `rto_awb_number TEXT`, `rto_reason_code TEXT`, `rvp_dispute_status TEXT NOT NULL DEFAULT 'NONE'`, `rvp_dispute_reason TEXT`, `max_ndr_attempts INTEGER NOT NULL DEFAULT 3`, `seller_payout_minor INTEGER NOT NULL DEFAULT 0`.
   - `fulfillment_parcels` extensions: `parcel_status TEXT NOT NULL DEFAULT 'PENDING'`, `delivered_at_ms INTEGER`, `rto_delivered_at_ms INTEGER`, `canceled_at_ms INTEGER`.
   - `shipment_tracking_events` extensions: `parcel_id TEXT`, `pod_photo_url TEXT`, `pod_signature_ref TEXT`, `receiver_name TEXT`, `receiver_relation TEXT`, `pod_lat_e7 INTEGER`, `pod_lng_e7 INTEGER`, `billed_weight_grams INTEGER`, `provider_sub_status TEXT`.
   - New tables (zero SQL FKs):
     - `tracking_links`: `id, shop_id, order_id, order_group_id, fulfillment_id, token_hmac TEXT NOT NULL, token_prefix TEXT NOT NULL, expires_at_ms INTEGER NOT NULL, revoked_at_ms INTEGER, view_count INTEGER NOT NULL DEFAULT 0, last_viewed_at_ms INTEGER, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL` (`UNIQUE(shop_id, token_hmac)`).
     - `scan_anomalies`: `id, shop_id, fulfillment_id, tracking_event_id, anomaly_kind TEXT NOT NULL, severity TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'OPEN', details_json TEXT NOT NULL DEFAULT '{}', billed_weight_grams INTEGER, chargeable_grams INTEGER, resolved_by TEXT, resolved_at_ms INTEGER, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL`.
     - `carrier_lane_slas`: `id, shop_id, provider_id, origin_pin_prefix, dest_pin_prefix, mode, min_days, max_days, cutoff_hour_ist, is_active, created_at_ms, updated_at_ms`.
2. **Fail-Closed Inbound Webhooks, Multi-Parcel Resolution & Per-Provider Parsers (`webhooks.rs` + `webhooks_providers.rs` + `repository_ops.rs`):**
   - **Fail-Closed Secret & Cross-Provider Guard:** Agar `carrier_configs` row missing ho ya `sealed_webhook_secret` `None` ho, to webhook **immediately fail closed (`Unauthorized`)** hoga (`webhooks.rs:105-124` bug fixed). Fulfillment milne ke baad `ful.provider_id == clean_prov` mandatory check hoga — cross-provider webhook (`delhivery` payload hitting a `shiprocket` shipment) `EngineError::Forbidden` (`webhook_provider_mismatch`) par reject hoga.
   - **Multi-Mode Auth (`WebhookAuthMode`) + Replay + Linearizable Dedup:**
     - `WebhookAuthMode::HmacSha256Hex { signature_header, timestamp_secs }` (default HMAC-SHA256 constant-time hex + `abs(now_ms / 1000 - timestamp_secs) <= 300`), aur
     - `WebhookAuthMode::ConstantTimeToken { token_header }` (`shiprocket` `x-api-key` constant-time equality unsealed `sealed_webhook_secret` ke against + optional header/payload `event_time_ms` skew fallback).
     - `ingest_verified_carrier_webhook_with_headers` (existing `ingest_verified_carrier_webhook` signature ko preserve/delegate karte hue) `headers` map ke saath `parse_provider_webhook_batch(provider_id, headers, raw_body)` chalata hai.
     - `dedup_hash = sha256("{prov}|{awb_or_parcel}|{status}|{event_time_ms}|{hub_name}")` plus optional `LinearizableKey::TrackingWebhookDedup`.
   - **Multi-Parcel Webhook Resolution (`find_fulfillment_by_awb_or_parcel`):** `FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel` pehle `fulfillments.awb_number` aur miss hone par `fulfillment_parcels.tracking_number` query karke `(FulfillmentDto, Option<FulfillmentParcelId>)` return karta hai, taaki multi-parcel box scan seedhe `engine_parcel_rollup` (`record_parcel_scan`) mein route ho sake.
   - **Per-Provider Parsers (`webhooks_providers.rs`):** `parse_provider_webhook_batch(provider_id, headers, raw_body) -> Result<Vec<NormalizedWebhookScan>, EngineError>` supporting:
     - `delhivery` (`Shipment.Status.Status`, `Scans[]`, `NSLCode`, `Weight`, `POD`)
     - `shiprocket` (`x-api-key` constant-time token or HMAC, `current_status`, `scans[]`, `awb`, `etd`)
     - `nimbuspost` (`status`, `ndr_reason`, `billed_weight`, `history[]`)
     - `ekart`, `xpressbees`, `bluedart`, `custom:*` (normalized milestone + provider NDR reason code + POD + RVP QC + billed weight).
   - **Webhook FSM Guard & Anomaly Quarantine:** Har scan par `assert_can_transition_fulfillment` chalega. Agar scan terminal state (`Delivered`/`RtoDelivered`/`Canceled`) ke baad aaye ya illegal backward regression kare, to status overwrite karne ke bajay `scan_anomalies` mein `RegressiveScan` / `PostDeliveryScan` row insert hogi aur `DomainEvent::ScanAnomalyDetected` emit hoga! Note: existing `packages/modules/fulfillment/src/tests_india_security.rs:202-370` (jo abhi `Pending -> NdrPending -> Delivered` illegal jumps aur raw-AWB lookup par chalti hai) ko legal FSM sequence (`Pending -> PickedUp -> OutForDelivery -> NdrPending -> OutForDelivery -> Delivered`) aur token-based `get_buyer_tracking_by_token` par migrate kiya jayega.
   - **D1 Atomic OCC Guard on Webhook:** `UPDATE fulfillments ... WHERE shop_id = ? AND id = ? AND version = ?` ke turant baad atomic `CASE WHEN changes() = 1` guard statement lagega aur post-commit check hoga.
3. **`FulfillmentProvider::fetch_tracking` Polling Hook (`provider_traits.rs` + `providers_builtin.rs`):**
   - `FulfillmentProvider` trait mein add hoga:
     ```rust
     fn fetch_tracking<'a>(&'a self, input: &'a ProviderTrackInput) -> BoxLocal<'a, ProviderTrackOutput>;
     ```
   - `IndiaCarrierAdapter` aur `ManualFulfillmentProvider` mein deterministic implementation + `CarrierSecurityCoordinator` circuit breaker + SSRF `host_guard` check rahega (future HTTP transport worker adapter ke liye clean port).
4. **Silent `transition_fulfillment` Fix (`service_fulfillments.rs`):**
   - `_sink` ko `sink` banakar `commit_with_outbox` use hoga: har transition par `shipment_tracking_events` row insert hogi aur `DomainEvent::ShipmentStatusUpdated` (aur `ShipmentDelivered` / `RtoEscalated` jab applicable ho) emit hoga.
5. **NDR Auto-Increment, Buyer Reschedule & Auto-RTO (`webhooks.rs` + `service_india_ops.rs`):**
   - `ndr_events` insert karte waqt `SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM ndr_events WHERE shop_id = ? AND fulfillment_id = ?` compute hoga aur provider ka exact `reason_code` save hoga.
   - Jab `attempt_no >= ful.max_ndr_attempts` (default `3`), tab automatically status `RtoInitiated` par escalate hoga (`rto_reason_code = "NDR_EXHAUSTED"`), `rto_initiated_at_ms` set hoga, aur `DomainEvent::RtoEscalated` emit hoga.
   - `resolve_ndr_buyer_action` mein existing variants `ReattemptSameAddress` aur `UpdateAddressAndPhone` preserve rahenge (taaki backward compatibility aur `tests_india_security.rs` na toote), aur unke saath `DeliverTomorrow`, `UpdateAddress`, `AlternatePhone`, aur `CancelToRto` support honge (`updated_phone` stored, `mask_india_phone_display` applied in DTOs).
6. **Multi-Parcel Terminal Rollup (`engine_parcel_rollup.rs`):**
   - `fulfillment_parcels` par per-parcel status update (`record_parcel_scan`) hone par rollup engine `fulfillment_parcels` (non-canceled) + `fulfillment_items` check karega: fulfillment tabhi `Delivered` / `RtoDelivered` mark hoga jab **sabhi** non-canceled parcels terminal state par pahunch jayein (`evershop` + `mercur` + `solidus` synthesis).
7. **Per-Event POD, Dynamic Promised EDD & SLA Breach, Weight Discrepancy & RVP QC Disputes:**
   - POD fields (`pod_photo_url` SSRF/B2-validated, `pod_signature_ref`, `receiver_name`, `receiver_relation`, `pod_lat_e7`, `pod_lng_e7`) `shipment_tracking_events` aur `fulfillments` par save honge.
   - Dynamic Promised EDD (`promised_edd_ms`) booking par `stock_location::sla` + `carrier_lane_slas` se set hoga aur `PickedUp`/`ReachedHub`/`NdrPending` par recalculate hoga; deadline cross hone ya hub stall (`> stall_threshold_hours`) par `sla_breached = 1` + `StalledInHub` anomaly flag hogi.
   - Weight Discrepancy: agar carrier `billed_weight_grams > chargeable_grams + weight_tolerance_grams`, to `fulfillments.weight_discrepancy_grams` update hoga aur `scan_anomalies` mein `WeightDiscrepancy` record hogi.
   - RVP Doorstep QC & Seller Wrong-Return Dispute: `qc_passed == false` par `rvp_dispute_status = 'OPEN'` auto-flag aur seller `submit_rvp_dispute` / `resolve_rvp_dispute` workflow milega (arrival kabhi QC pass ke barabar nahi mana jayega).
8. **Seller Ownership Isolation (`service_fulfillments.rs`, `service_india_ops.rs`, `service_warehouse_ops.rs`):**
   - Helper `enforce_seller_scope(ctx, record_seller_id, caller_seller_id)`: cross-seller access par `EngineError::NotFound` return hoga taaki ID enumeration na ho (`mercur` parity).
9. **HMAC/Salted `TrackingLink` Tokens & White-Label Per-Seller Buyer Stepper (`tracking_links.rs`):**
   - `issue_tracking_link(store, ctx, order_id, order_group_id, fulfillment_id, secret, ttl_secs, now_ms) -> TrackingLinkIssuedDto`: 128-bit CSPRNG token (`getrandom`) generate karke DB mein sirf `token_hmac` (`hmac_sha256(secret, raw_token)`) + `token_prefix` + `expires_at_ms` save karega (raw token sirf ek baar return hoga).
   - `get_public_tracking_timeline`: Sabhi `Actor::PublishableStorefront` (dono guest `customer_id: None` aur authenticated `customer_id: Some(_)`) ke liye **raw AWB lookup band** (`EngineError::Forbidden`) rahega kyunki `fulfillments` table mein `customer_id` nahi hai — raw AWB par ownership prove nahi ho sakti (sirf Merchant/Staff/Admin actors hi raw AWB dekh sakenge). Public/buyer tracking sirf `get_buyer_tracking_by_token(store, ctx, secret, raw_token, now_ms)` se chalegi jo constant-time HMAC verify + expiry + revocation check karke `BuyerGroupTrackingDto` return karega:
     - `order_group_id` ke andar per-seller / per-parcel white-label stepper (`Confirmed -> Packed -> PickedUp -> InTransit -> ReachedHub -> OutForDelivery -> Delivered`),
     - Masked destination (`city` + `560***`), masked phones (`+91-XXXXXX1234`), zero `freight_cost_minor` / `platform_fee_minor` / `supplier_cost_minor` / `seller_payout_minor` / `bank_utr` / `crf_id`, aur `kernel::rbac_filter` enforced.

---

### 3.4 R5: `packages/modules/tracking` (`storeos-tracking`) & `packages/modules/order` E2E Sync

#### A. Crate Layout (`packages/modules/tracking/src/`, sabhi `<= 450` lines, `0` `mod.rs`)

```text
packages/modules/tracking/src/
  lib.rs                   # #![forbid(unsafe_code)] + clean re-exports
  errors.rs                # TrackingError -> EngineError mapping
  migrations.rs            # SCHEMA_VERSION = 1 (10 tables, zero FKs)
  models_fleet.rs          # Rider, RiderShift, Vehicle, GeofenceZone, DeliveryTask, RouteStop
  models_telemetry.rs      # GpsPingInput, AntiSpoofResult, EtaEstimate, HubFrame, PhoneSession
  geo_e7.rs                # Pure i128 CoordE7, isqrt, minimax sin/cos/atan2, distance, PIP, Geohash, Polyline5/6
  anti_spoof.rs            # Mock reject, accuracy <= 100m, monotonic ts, teleport velocity check
  eta_engine.rs            # Integer EMA/alpha-beta speed smoother + stop-dwell dynamic ETA
  route_optimizer.rs       # Lock-partitioned multi-stop optimizer + partial-POD handover rules
  repository_fleet.rs      # Rider, Shift, Vehicle, Geofence D1 SQL queries
  repository_tasks.rs      # DeliveryTask, RouteStop, Checkpoint, PhoneSession, POD D1 queries
  decoders.rs              # Safe row_* SQL decoders
  service_fleet.rs         # Rider KYC/license, Shift overlap guard, Vehicle capacity & monotonic odometer
  service_dispatch.rs      # LinearizableLock atomic dispatch, skip/handover, geofence transitions, POD
  service_telemetry.rs     # Ping ingestion, anti-spoof, geofence triggers, ETA update, privacy redaction
  hub_controller.rs        # Portable DO / WS Hibernation / SSE Hub controller (64-frame ring, 0 KV writes)
  hub_coalescer.rs         # 15-30s / >= 50m D1 checkpoint coalescer + flush SQL builder
  trail_archiver.rs        # lz4_flex trip breadcrumb compressor + ObjectArchivePort (B2) trait
  phone_relay.rs           # Ephemeral signed phone session + masked +91-XXXXXX1234 + TelephonyBridge trait
  privacy_redactor.rs      # Terminal Delivered/Canceled/RtoInitiated live GPS & phone redaction
  test_sqlite.rs           # Rusqlite SqliteTestStore + RaceSqlStore
  tests_geo_antispoof.rs   # Pure i128 math, PIP, Geohash, Polyline5/6, mock/accuracy/teleport tests
  tests_fleet_dispatch.rs  # Shift overlap, odometer monotonic, LinearizableLock race, multi-stop handover
  tests_hub_privacy.rs     # Ring buffer Last-Event-ID, 15-30s/50m coalescer, lz4_flex B2 roundtrip, terminal redaction, phone relay
```

#### B. Pure `i128` `geo_e7` Math, Anti-Spoof & ETA (`geo_e7.rs`, `anti_spoof.rs`, `eta_engine.rs`)

- **Fixed-Point Coordinates:** `CoordE7 { pub lat_e7: i64, pub lng_e7: i64 }` (`1e-7` deg = `~1.11 cm`).
- **Pure `i128` Minimax Trig & `isqrt`:**
  - `isqrt_u128(n: u128) -> u128`: binary/Newton integer square root (zero floats).
  - `sin_scaled(angle_nrad: i128) -> i128`, `cos_scaled(angle_nrad: i128) -> i128`, aur `atan2_scaled(y: i128, x: i128) -> i128`: angles strictly nanoradians (`angle_nrad`, `1e-9 rad`) mein liye jayenge (kyunki `CoordE7` ka `1e-7 deg = ~1.745 nrad` hota hai — `urad` use karne par `~6.37 m` quantization loss hota, jabki `nrad` `~1.11 cm` resolution preserve karta hai!); range reduction to `[0, PI/2]` followed by 5th-order minimax integer polynomial scaled by `1_000_000_000` (`1e9`).
  - `distance_meters_i128(a: CoordE7, b: CoordE7) -> i64`: equirectangular with scaled `cos(lat_mid)` for `< 50 km` (error `< 1m`) and full integer Haversine (`atan2_scaled`) for pan-India distances.
- **Geofence Evaluators:**
  - Radius: `(dx_m * dx_m + dy_m * dy_m) <= (radius_m as i128) * (radius_m as i128)` (no `sqrt` needed!).
  - Polygon PIP: `i128` cross-product ray-casting over `CoordE7` vertices (`(vy_j - vy_i) * (px - vx_i) - (vx_j - vx_i) * (py - vy_i)`), deterministic and overflow-free.
- **Geohash & Polyline:** Base32 Geohash (`precision 1..=12`) via bit-interleaving; Google Polyline5 (`1e5`) & OSRM Polyline6 (`1e6`) zigzag-varint encoder/decoder.
- **Anti-Spoof Gate (`anti_spoof.rs`):**
  1. `is_mock_location == true` -> hard reject (`GPS_MOCK_LOCATION_REJECTED`).
  2. `accuracy_m == 0 || accuracy_m > 100` -> reject/quarantine (`GPS_ACCURACY_EXCEEDED`).
  3. `device_ts_ms <= prev_device_ts_ms` or `abs(server_now_ms - device_ts_ms) > 60_000` -> reject stale/replayed ping.
  4. Teleport check: `dt_s = max(1, (curr_ts_ms - prev_ts_ms) / 1_000)`; `allowed_m = max_speed_mps * dt_s + prev_acc_m + curr_acc_m` (default `max_speed_mps = 45`, i.e., `162 km/h`). Agar `dist_m > allowed_m`, ping quarantine hota hai aur live location/geofence state overwrite nahi hota!
- **Dynamic ETA (`eta_engine.rs`):**
  - Integer EMA / α-β filter (`speed_cmps = (alpha * inst_cmps + (10_000 - alpha) * prev_cmps) / 10_000`, `alpha = 3_000` bps = `0.30`).
  - Remaining ETA (`secs`) = `prep_remaining_secs + pickup_dwell_secs + (remaining_route_m * 100) / clamped_speed_cmps + sum(unlocked_and_locked_stop_dwell_secs)`.

#### C. D1 Schema (`storeos-tracking`, `SCHEMA_VERSION = 1`, 10 Tables, Zero FKs)

1. `riders`: `id, shop_id, user_id, location_id, vehicle_id, display_name, phone_sealed, phone_last4, kyc_status, license_number, license_issued_ms, license_expiry_ms, device_id, device_hmac_secret_sealed, active_status, rating_bps, max_concurrent_tasks, version, created_at_ms, updated_at_ms, deleted_at_ms`.
2. `rider_shifts`: `id, shop_id, rider_id, location_id, shift_start_ms, shift_end_ms, availability_status, last_heartbeat_ms, active_task_count, version, created_at_ms, updated_at_ms`.
3. `vehicles`: `id, shop_id, vehicle_type, plate_no, max_weight_grams, max_volume_cm3, max_parcels, last_odometer_meters, insurance_start_ms, insurance_end_ms, pollution_cert_expiry_ms, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms`.
4. `geofence_zones`: `id, shop_id, location_id, zone_role, shape_kind, center_lat_e7, center_lng_e7, radius_m, polygon_json, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms`.
5. `delivery_tasks`: `id, shop_id, fulfillment_id, order_id, order_group_id, seller_id, location_id, rider_id, vehicle_id, status, pickup_lat_e7, pickup_lng_e7, drop_lat_e7, drop_lng_e7, last_lat_e7, last_lng_e7, last_accuracy_m, last_speed_cmps, last_bearing_deg, last_ping_at_ms, eta_secs, promised_arrival_ms, sla_breached, collectable_cod_minor, total_weight_grams, total_volume_cm3, parcel_count, open_box_otp_required, open_box_otp_verified, terminal_redacted_at_ms, version, created_at_ms, updated_at_ms`.
6. `delivery_route_stops`: `id, shop_id, rider_id, delivery_task_id, stop_seq, stop_kind, is_locked, stop_status, lat_e7, lng_e7, dwell_secs, eta_arrival_ms, arrived_at_ms, completed_at_ms, handover_to_rider_id, handover_pod_ref, version, created_at_ms, updated_at_ms`.
7. `gps_checkpoint_trails`: `id, shop_id, delivery_task_id, rider_id, seq_no, lat_e7, lng_e7, accuracy_m, speed_cmps, bearing_deg, geohash, recorded_at_ms, created_at_ms`.
8. `tracking_phone_sessions`: `id, shop_id, delivery_task_id, rider_id, caller_role, virtual_number_masked, session_token_hmac, status, expires_at_ms, ended_at_ms, version, created_at_ms, updated_at_ms`.
9. `delivery_pod_records`: `id, shop_id, delivery_task_id, fulfillment_id, rider_id, otp_verified, pod_photo_url, pod_signature_ref, receiver_name, receiver_relation, pod_lat_e7, pod_lng_e7, partial_pod, captured_at_ms, created_at_ms`.
10. `trail_archive_manifests`: `id, shop_id, delivery_task_id, b2_object_key, codec, ping_count, raw_bytes, compressed_bytes, sha256_hex, encoded_polyline6, archived_at_ms, created_at_ms`.

#### D. Portable DO / WS Hibernation / SSE Hub, Phone Relay & Redaction

- **`LiveHubController` (`hub_controller.rs`):** Pure Rust state controller holding:
  - Active connection registry keyed by `task:{id}` / `rider:{id}` (WS Hibernation attachment metadata + SSE cursor `last_seq`),
  - Bounded 64-frame ring buffer (`VecDeque<HubBroadcastFrame>`) for `Last-Event-ID` catch-up (`0` KV writes, `0` D1 reads),
  - W3C SSE serializer (`\r`/`\n` stripped/escaped inside JSON, `max_remainder <= 64 KiB`, `30s` heartbeat / inactivity timeout),
  - Dirty-flag coalescer (`hub_coalescer.rs`) flushing checkpoints to `gps_checkpoint_trails` only when `elapsed_ms >= 15_000..=30_000` OR `moved_m >= 50` OR geofence/status transition occurs.
- **`TrailArchiver` (`trail_archiver.rs`):** Trip complete hone par checkpoints ko `const MAX_ARCHIVE_CHECKPOINTS: usize = 5_000;` limit ke andar `lz4_flex::compress_prepend_size` se compress karke `ObjectArchivePort::put_compressed_trail(b2_key, bytes)` ko deta hai aur `trail_archive_manifests` mein `encoded_polyline6` + SHA-256 metadata store karta hai. Decompression path par `const MAX_DECOMPRESSED_TRAIL_BYTES: usize = 1_048_576;` (`<= 1 MiB`) prepended-size header guard enforce hoga taaki crafted LZ4 frames Worker ki `128 MiB` RAM exhaust na karein.
- **`PhoneRelayService` (`phone_relay.rs`):** `TelephonyBridge` trait ke through ephemeral `tracking_phone_sessions` create karta hai aur buyer/rider ko sirf `+91-XXXXXX1234` masked virtual bridge number deta hai. Authorization: (a) `Actor::Rider` sirf apne assigned `delivery_task` par, (b) authenticated `Actor::PublishableStorefront { customer_id: Some(_), .. }` `"store_telephony_relay"` permission + order/order_group ownership verify karke, ya (c) buyer/guest valid unrevoked unexpired HMAC `TrackingLink` token (`initiate_masked_call_by_token`) verify karke relay session bana sakta hai.
- **`PrivacyRedactor` (`privacy_redactor.rs`):** `Delivered` / `Canceled` / `RtoInitiated` par turant: (1) SQLite/D1 mein atomic OCC `UPDATE delivery_tasks SET last_lat_e7 = NULL, last_lng_e7 = NULL, terminal_redacted_at_ms = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ?` chalakar database row se hi live coordinates scrub karega (sirf DTOs mein nahi!), (2) active `tracking_phone_sessions` expire karega, (3) hub par final terminal redacted frame bhej kar live GPS stream close karega, (4) completed trail archive trigger karega.
- **Deterministic Atomic Dispatch Lock Order (`service_dispatch.rs`):** Rider assignment par `LinearizableLock` hamesha fixed canonical order mein acquire honge: pehle `DeliveryTaskDispatch { shop_id, task_id }`, phir `RiderActiveClaim { shop_id, rider_id }`, aur har error/early-return path par guaranteed `release_lock` cleanup chalega (zero deadlock, zero orphaned lock).

#### E. E2E `order <-> fulfillment <-> tracking` Sync (`packages/modules/order`)

- **`order` `v2` Migration (`migrations_v2.rs` via `apply_versioned_migrations`):**
  - `processed_sync_events`: `id, shop_id, source_module, source_event_id, event_name, order_id, processed_at_ms` (`UNIQUE(shop_id, source_event_id)`).
  - `ALTER TABLE order_items ADD COLUMN returned_quantity INTEGER NOT NULL DEFAULT 0;` (existing `return_received_quantity` jo `derive_order_fulfillment_status` aur RMA warehouse receipt ke liye use hota hai unchanged rahega; `returned_quantity` courier/RVP physical return handback count track karega).
  - `ALTER TABLE orders ADD COLUMN collectable_cod_minor INTEGER NOT NULL DEFAULT 0;`
- **`order/src/models_ops.rs` (`OrderClaimReason`):**
  - `OrderClaimReason` enum mein `WeightDiscrepancy` variant add hoga (`OrderClaimReason::WeightDiscrepancy`).
- **New `service_tracking_sync.rs` + `inputs_tracking.rs` (`<= 450` lines):**
  - `consume_fulfillment_or_tracking_event(store, sink, ctx, envelope, open_box_otp_plain, now_ms)`:
    1. `processed_sync_events` mein `INSERT` se idempotency ensure karta hai (duplicate event par instant noop).
    2. Multi-fulfillment partial item qty sync & target status clarity: `OrderStatus` mein `Delivered` variant nahi hota — delivery completion `OrderFulfillmentStatus::Delivered` ko target karta hai (`derive_order_fulfillment_status` ke through, jabki `OrderStatus` `Pending/RequiresAction -> Confirmed`, ya RTO/return ke liye `RtoInitiated` / `RtoDelivered` / `Returned` par transition hota hai). Line-item matching pehle `FulfillmentItemDto.line_item_id` ko `OrderLineItemDto.id` (aur `order_item_id`) se match karegi, aur optional IDs par active non-closed shippable items mein `variant_id` / `sku` deterministic fallback use karegi — sirf matching `order_items` ki `shipped_quantity` / `delivered_quantity` / `returned_quantity` update hogi aur `OrderFulfillmentStatus::Delivered` tabhi set hoga jab **sabhi** shippable units delivered hon!
    3. Open-Box OTP + POD linkage: `DeliveryPodCaptured` / `ShipmentDelivered` par `open_box_otp_sha256` verify karke `pod_photo_url` / `pod_signature_ref` timeline mein attach hota hai.
    4. RVP QC Failure & Weight Discrepancy Claim Hook: `RvpQcRecorded { qc_passed: false, .. }` ya `ScanAnomalyDetected (WeightDiscrepancy)` aane par automatically `order_claims` (unique `display_id` e.g. `format!("CLM-AUTO-{}", &claim_id.as_str()[..10])` ke saath) + `order_claim_items` mein seller-dispute/claim (`OrderClaimReason::WrongItem` / `Damaged` / `WeightDiscrepancy`) raise hota hai.
  - **Pre-Delivery COD->UPI Swap Reverse Sync:** `swap_cod_to_upi_occ` `orders.collectable_cod_minor = 0` set karta hai, `DomainEvent::OrderCodSwappedToUpi` outbox emit karta hai, aur `storeos-fulfillment` + `storeos-tracking` ke atomic COD-clear sync helpers (`sync_cod_swapped_to_upi`) ko call karke `fulfillments.collectable_cod_minor = 0` aur `delivery_tasks.collectable_cod_minor = 0` kar deta hai. Agar `orders` commit hone ke baad downstream `fulfillment`/`tracking` batch par transient OCC conflict aaye, to `OrderCodSwappedToUpi` outbox event se idempotent retryable `reconcile_cod_swap_from_outbox` safely re-run ho sakega.

### 3.5 Workspace `Cargo.toml` & `packages/modules/common/src/links_registry.rs` Touchpoints

1. **`C:\Users\satya\Documents\storeos-v2\Cargo.toml`:**
   - `[workspace].members` mein `"packages/modules/tracking"` add hoga.
   - `[workspace.dependencies]` mein `storeos-tracking = { path = "packages/modules/tracking" }`, `twox-hash = "2.1.5"`, aur `crc32fast = "1.5.6"` (Cargo.lock mein pehle se locked) add honge.
   - `packages/modules/stock_location/Cargo.toml`: `chrono.workspace = true` aur dev-dep `rusqlite.workspace = true` add hoga.
   - `packages/modules/tracking/Cargo.toml`: `storeos-kernel`, `storeos-mod-common`, `storeos-stock-location`, `storeos-fulfillment`, `serde`, `serde_json`, `chrono`, `hmac`, `sha2`, `constant_time_eq`, `subtle`, `zeroize`, `aes-gcm`, `hkdf`, `p256`, `getrandom`, `bitflags`, `lz4_flex`, `twox-hash`, `crc32fast`, `hex`, `ulid`, `thiserror`, `strum` — aur `worker = { workspace = true, optional = true }` (`js-sys`/`wasm-bindgen` optional) gated behind `[features] cf-worker = ["dep:worker", "dep:js-sys", "dep:wasm-bindgen"]` (matching `packages/modules/locking/Cargo.toml`; plus `rusqlite` in `[target.'cfg(not(target_arch = "wasm32"))'.dev-dependencies]`).
   - `packages/modules/order/Cargo.toml`: `storeos-tracking.workspace = true` add hoga.
2. **`C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\entity_helpers.rs`:**
   - `actor_label_for_audit(actor: &Actor)` mein `Actor::Rider { rider_id, .. } => format!("rider:{rider_id}")` exhaustive arm add hoga.
3. **`C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\links_registry.rs`:**
   - `register_core_module_links` mein ye decoupled logical edges register hongi (`0` SQL FKs):
     - `("stock_locations", "id", "stock_location_geofences", "stock_location_id", true)`
     - `("stock_locations", "id", "stock_location_holidays", "stock_location_id", false)`
     - `("orders", "id", "tracking_links", "order_id", true)`
     - `("order_groups", "id", "tracking_links", "order_group_id", false)`
     - `("fulfillments", "id", "tracking_links", "fulfillment_id", false)`
     - `("fulfillments", "id", "scan_anomalies", "fulfillment_id", true)`
     - `("stores", "id", "riders", "shop_id", true)`
     - `("stock_locations", "id", "riders", "location_id", false)`
     - `("riders", "id", "rider_shifts", "rider_id", true)`
     - `("stores", "id", "vehicles", "shop_id", true)`
     - `("stock_locations", "id", "geofence_zones", "location_id", true)`
     - `("fulfillments", "id", "delivery_tasks", "fulfillment_id", true)`
     - `("orders", "id", "delivery_tasks", "order_id", false)`
     - `("riders", "id", "delivery_tasks", "rider_id", false)`
     - `("delivery_tasks", "id", "delivery_route_stops", "delivery_task_id", true)`
     - `("delivery_tasks", "id", "gps_checkpoint_trails", "delivery_task_id", true)`
     - `("delivery_tasks", "id", "tracking_phone_sessions", "delivery_task_id", true)`
     - `("delivery_tasks", "id", "delivery_pod_records", "delivery_task_id", true)`
     - `("delivery_tasks", "id", "trail_archive_manifests", "delivery_task_id", true)`
     - `("orders", "id", "processed_sync_events", "order_id", false)`

---

## 4. Builder-Check Technical & Product Settlements (`#1–#18`)

1. **Cargo DAG & Reverse COD->UPI Sync Without Cycles:** `kernel <- common <- stock_location <- fulfillment <- tracking <- order` strictly acyclic rahega. `order` `fulfillment` aur `tracking` par depend karega; `fulfillment` aur `tracking` `order` par depend nahi karenge. COD->UPI swap par `order` atomically/idempotently `fulfillment` & `tracking` ke `sync_cod_swapped_to_upi` handlers call karega + `DomainEvent::OrderCodSwappedToUpi` outbox emit karega.
2. **Fail-Closed Carrier Webhooks (`webhooks.rs`):** `find_sealed_carrier_secrets` missing hone ya `sealed_webhook_secret` `None` hone par silent skip hata kar hamesha `EngineError::Unauthorized` return hoga; symmetric `300s` replay window + `LinearizableKey::TrackingWebhookDedup` + DB `dedup_hash` enforce hoga.
3. **D1 Atomic OCC Guards (`No Partial Batch Commits`):** `webhooks.rs`, `service_fulfillments.rs`, `storeos-tracking`, aur `order/service_tracking_sync.rs` ke har multi-statement write mein `CASE WHEN changes() = 1` abort guard + post-commit `rows_affected` check aur `<= 90` params chunking laagu hogi.
4. **Pure `i128` `geo_e7` Overflow & Accuracy Bounds:** `CoordE7` `lat_e7`/`lng_e7` `i64` validation ke baad sabhi trig, `isqrt`, cross-product PIP, aur distance calculations `i128` mein chalengi (zero `f32`/`f64`, zero overflow).
5. **Strict `<= 450` Lines/File Split Strategy:** Near-cap files (`kernel/{ids,rbac,events}.rs`, `stock_location/{crud_service,lifecycle_service,repository}.rs`, `fulfillment/models.rs`, `order/{inputs,service_fulfillment_sync}.rs`) ko mutate/bloat karne ke bajay naye focused modules (`rbac_tracking.rs`, `events_tracking.rs`, `geo_ops.rs`, `routing_geo.rs`, `sla.rs`, `models_tracking_v2.rs`, `tracking_links.rs`, `service_anomalies.rs`, `service_tracking_sync.rs`, etc.) banenge.
6. **Zero KV Writes on Hot Paths:** Telemetry ingestion, WS/SSE connections, `Last-Event-ID` ring buffer (`64` frames), aur rate-limiting mein KV ka use `0` hoga; sirf DO RAM + D1 (`15-30s` / `>= 50m` coalesced) + `lz4_flex` B2 archive use hoga.
7. **Raw AWB Storefront Enumeration Closure:** `get_public_tracking_timeline` by raw AWB **sabhi** `Actor::PublishableStorefront` (guest `customer_id: None` aur authenticated `customer_id: Some(_)`) ke liye block hoga (`EngineError::Forbidden`); buyers sirf constant-time verified HMAC/salted `TrackingLink` tokens se white-label per-seller `order_group_id` stepper dekh payenge, jahan `NotFound` cross-tenant/cross-seller probing rokega.
8. **Multi-Parcel & Digital Rollup Invariant:** Digital (`requires_shipping = false`) items ignore honge, canceled parcels/fulfillments excluded rahenge, aur `order.fulfillment_status == OrderFulfillmentStatus::Delivered` tabhi mark hoga jab **sabhi** active parcels + line-item quantities terminal state achieve karein.
9. **NDR Escalation & Phone Masking:** `ndr_events.attempt_no` `MAX + 1` increment hoga; `attempt_no >= max_ndr_attempts` par auto-RTO (`RtoEscalated`) trigger hoga; `updated_phone` aur `rider_phone` public DTOs mein `+91-XXXXXX1234` masked rahenge; `NdrBuyerAction` mein existing `ReattemptSameAddress` & `UpdateAddressAndPhone` preserve rahenge.
10. **RVP QC != Arrival & Weight Discrepancy Protection:** Carrier arrival status kabhi RVP `qc_passed = true` nahi maana jayega; failed QC ya `billed_weight_grams > chargeable_grams + tolerance` `scan_anomalies` + `order_claims` seller dispute flow trigger karega.
11. **Immediate Terminal GPS & Phone Redaction:** `Delivered` / `Canceled` / `RtoInitiated` transition par live GPS coordinates (`last_lat_e7`/`last_lng_e7`), live WS/SSE GPS pipe, aur `tracking_phone_sessions` turant redact/close honge.
12. **Atomic Rider Dispatch & Multi-Stop Custody:** `LinearizableLock` (`DeliveryTaskDispatch` + `RiderActiveClaim`) concurrent double-assignment rokega; active license expiry, non-overlapping shifts, vehicle weight/volume/parcel capacity, monotonic odometer, aur lock-partitioned stops with partial-POD handover enforce honge.
13. **Portable Edge Hub Boundary (`AGENTS.md` §4):** `storeos-tracking` pure library controllers & traits expose karega — `apps/edge-worker` ya `packages/api` HTTP server crates abhi create nahi honge.
14. **`stock_location` Real SQLite Test Upgrade:** `StubSqlStore` hata kar `rusqlite` `SqliteTestStore` + `RaceSqlStore` wiring add hogi taaki geo/cutoff/holiday/OCC races asli SQLite par verify hon.
15. **Cargo Manifest & Optional `worker` Feature Gate (`Finding 1`):** Root `Cargo.toml` `[workspace.dependencies]` mein `twox-hash = "2.1.5"` aur `crc32fast = "1.5.6"` explicitly add honge, `zeroize` doc text `1.9.0` se aligned rahega, aur `packages/modules/tracking/Cargo.toml` mein `worker` `optional = true` behind `cf-worker = ["dep:worker", "dep:js-sys", "dep:wasm-bindgen"]` rahega (`LiveHubController` 100% `worker`-free pure Rust).
16. **`Actor::Rider` RBAC/Filter, POD Coord Redaction, `common/entity_helpers.rs` & Buyer `telephony_relay` (`Finding 3`):** `strip_restricted_fields` mein `Actor::Rider` arm saare financial/margin/secret/RTO-score/unrelated-PII fields strip karega; `pod_lat_e7`, `pod_lng_e7`, `updated_address_json`, `receiver_name` `public_hidden_fields` + `redact_terminal_tracking_json` mein rahenge; `packages/modules/common/src/entity_helpers.rs` (`actor_label_for_audit`) `Actor::Rider` handle karega; buyer masked calls `store_telephony_relay` (authenticated owner) ya valid `TrackingLink` token (`initiate_masked_call_by_token`) se authorized honge.
17. **Multi-Parcel Webhook Resolution, Cross-Provider Guard, `WebhookAuthMode` & `tests_india_security.rs` Migration (`Findings 2 & 4`):** `find_fulfillment_by_awb_or_parcel` `fulfillments.awb_number` aur `fulfillment_parcels.tracking_number` dono check karke parcel hits ko `engine_parcel_rollup` mein route karega; `webhooks.rs` `ful.provider_id == clean_prov` enforce karega; `WebhookAuthMode` (`HmacSha256Hex` vs `shiprocket` `x-api-key` `ConstantTimeToken`) implement hoga; aur `fulfillment/src/tests_india_security.rs:202-370` legal FSM steps (`Pending -> PickedUp -> OutForDelivery -> NdrPending -> OutForDelivery -> Delivered`) + `get_buyer_tracking_by_token` par migrate hoga.
18. **`angle_nrad` Precision, `stock_location` Geo Split, `order` Sync Alignment & Adversarial Bounds (`Findings 5 & 6`):** `geo_e7.rs` trig functions `angle_nrad` (`1e-9 rad`) mein chalenge (`CoordE7` `1.745 nrad` precision preserved); `StockLocationGeoDto`/`set_location_geofence`/geo queries `geo_ops.rs` + `routing_geo.rs` mein rahenge (`crud_service`/`lifecycle_service`/`repository` `<= 450` lines); `order` sync `OrderFulfillmentStatus::Delivered`, line-item matching (`line_item_id` -> `id`/`order_item_id`, fallback `variant_id`/`sku`), `returned_quantity` vs `return_received_quantity`, `OrderClaimReason::WeightDiscrepancy` + `display_id` generation, aur retryable `OrderCodSwappedToUpi` outbox handling enforce karega; `MAX_HOLIDAY_LOOKAHEAD_DAYS = 30`, `MAX_ARCHIVE_CHECKPOINTS = 5_000` + `<= 1 MiB` LZ4 decompression cap, SQL `UPDATE delivery_tasks SET last_lat_e7 = NULL, last_lng_e7 = NULL`, aur fixed lock order `DeliveryTaskDispatch -> RiderActiveClaim` with guaranteed error-path release laagu rahenge.

---

## 5. Planned Verification Suites (`rusqlite` Real SQLite + Offline Workspace Gates)

1. **`storeos-kernel` & `storeos-mod-common` (`rbac_tests.rs`, `tests_tracking_kernel.rs`):**
   - `Actor::Rider` privilege boundaries & `actor_label_for_audit`, `store_telephony_relay`, `mask_india_phone_display` (`+91-XXXXXX1234`), `FieldFilterPolicy` rider/POD/coord/updated_address/receiver/margin stripping, `redact_terminal_tracking_json`, aur `LinearizableKey` prefixes.
2. **`storeos-stock-location` (`tests.rs`, `tests_routing.rs`, `tests_geo_sla.rs` on `rusqlite`):**
   - `v1 -> v2` migration, `CoordE7` bounds, radius + polygon PIP nearest dark-store routing, IST `dispatch_cutoff_hour_ist` + holiday/half-day/weekly-off SLA calculation (`MAX_HOLIDAY_LOOKAHEAD_DAYS = 30`), OCC race aborts.
3. **`storeos-fulfillment` (`tests_india_security.rs` migrated, `tests_tracking_hardening.rs`, `tests_meesho_parity.rs` on `rusqlite`):**
   - Migrated `tests_india_security.rs` (legal FSM `Pending -> PickedUp -> OutForDelivery -> NdrPending -> OutForDelivery -> Delivered` + `get_buyer_tracking_by_token`), fail-closed missing/forged webhook HMAC, `shiprocket` `x-api-key` `ConstantTimeToken` auth, cross-provider mismatch rejection (`ful.provider_id == clean_prov`), replay skew, per-provider parsers, multi-parcel `tracking_number` webhook routing + rollup, webhook FSM regression quarantine into `scan_anomalies`, `transition_fulfillment` tracking/outbox emission, NDR `attempt_no` + auto-RTO escalation, per-event POD, dynamic Promised EDD/SLA breach, `billed_weight_grams` discrepancy, RVP QC wrong-return dispute, seller `NotFound` isolation, `TrackingLink` token verification + white-label `order_group_id` stepper blocking raw AWB enumeration for ALL storefront actors.
4. **`storeos-tracking` (`tests_geo_antispoof.rs`, `tests_fleet_dispatch.rs`, `tests_hub_privacy.rs` on `rusqlite`):**
   - Pure `i128` `angle_nrad` trig/distance/PIP/Geohash/Polyline5/6, mock/accuracy `> 100m`/teleport rejection, EMA speed & dwell ETA, shift overlap reject, license expiry & vehicle capacity/monotonic odometer bounds, `LinearizableLock` (`DeliveryTaskDispatch -> RiderActiveClaim`) concurrent double-dispatch block + error-path unlock, lock-partitioned route + partial-POD handover, `0`-KV-write DO/WS/SSE ring-buffer `Last-Event-ID` catch-up, `15-30s`/`>= 50m` D1 coalescer, `lz4_flex` B2 archive roundtrip (`<= 5_000` checkpoints / `<= 1 MiB` decompression cap), `+91-XXXXXX1234` phone relay (rider + owner + `TrackingLink` token), aur terminal SQL `last_lat_e7 = NULL, last_lng_e7 = NULL` + phone redaction.
5. **`storeos-order` (`tests_tracking_e2e_sync.rs` on `rusqlite`):**
   - Idempotent `order <-> fulfillment <-> tracking` outbox sync (`processed_sync_events`), multi-fulfillment partial item qty rollup targeting `OrderFulfillmentStatus::Delivered`, Open-Box OTP + POD linkage, pre-delivery COD->UPI swap syncing `collectable_cod_minor = 0` to `fulfillment` & `tracking` (including transient OCC retry from `OrderCodSwappedToUpi` outbox), aur RVP QC failure / weight discrepancy auto-claim creation with unique `display_id`.
6. **Mandatory Workspace Completion Gates:**
   - File length audit (`<= 450` lines, `0` `mod.rs`, `0` `f32`/`f64`, `0` SQL FKs, `0` prod `unwrap`/`expect`/`panic!`/`[i]`, `0` competitor names in `packages/*`, `0` KV writes on telemetry/streaming)
   - `cargo clippy --workspace --all-targets --offline -- -D warnings` (exit `0`)
   - `cargo test --workspace --offline` (exit `0`)
   - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (exit `0`)
