# StoreOS V2 `packages/storeos` Orchestrator, Gateway & 4-Pillar Runtime Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` to implement this plan task-by-task. Har `.rs` file strictly `<= 450` lines, `0` `mod.rs`, `0` float money, aur `0` shortcuts. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** StoreOS V2 ke 30 verified Rust modules ko ek production-ready, `$0` Cloudflare Free Tier (`64 MiB` uncompressed WASM limit, `< 10 ms` CPU, `128 MB` RAM) + Khud ka VPS (`runtime-native`) + Google Cloud Run + GitHub Actions **4-Pillar API Orchestrator (`packages/storeos`, crate `storeos-orchestrator`)** mein wire karna, Kong/APISIX/Hyperswitch/OwnPay/Medusa/Mercur/Saleor specialist patterns, Switch-Flip Router aur Quota Detector ke saath.

**Architecture:** Modular monolith orchestrator (`packages/storeos`) using Cargo feature flags (`runtime-cloudflare`, `runtime-native`, `surface-commerce`, `surface-billing-ops`, `all-routes`) taaki local/VPS ek binary mein chale aur Cloudflare par clean split Workers (`worker-commerce`, `worker-billing-ops` — dono `64 MiB` uncompressed limit ke kaafi neeche!) ban sakein. Heavy `rust_xlsxwriter`/`pdf-writer`/`image` codecs 8 existing crates mein backward-compatible optional `exports`/`media-codecs` features ke peeche gate honge (`default` ON so existing workspace tests pass unchanged, CF Free WASM `default-features = false` offloads bulk exports/media cleanly via `HeavyJobRunner`). Shared `D1SqlStore` / `SqliteSqlStore`, `OutboxDispatcher` (`Mode A: D1 + waitUntil + Cron` -> `Mode B: CF Queue`), `SwitchFlipRouter`, `PlatformQuotaDetector`, typed Axum auth extractors, aur `CartOrchestrationService` + `OrderPlacementService` sagas zero duplication mein wire honge.

**Tech Stack:** Rust 2024 (`1.91`), `worker 0.9.0` (`http`, `axum`, `d1`, `queue`, `worker::send`), `axum 0.8.9` (`default-features = false`), `tower 0.5.3` / `tower-service 0.3.3` / `tower-layer 0.3.3`, `http 1.5.0`, `bytes 1.12.2`, `tokio 1.54.1`, `futures 0.3.34`, `lz4_flex 0.14.2`, `sha2`, `hmac`, `hex`, `constant_time_eq`, `ulid`, `ipnet`, `rusqlite` (native/test only), plus all 30 workspace crates. Offline builds ONLY (`--offline`, `$env:CARGO_INCREMENTAL='0'`).

**Spec:** [`2026-12-07-storeos-orchestrator-design.md`](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-07-storeos-orchestrator-design.md)

---

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har `.rs` file strictly `<= 450` lines, `0` `f32`/`f64` floats in financial/quota/rate calculations.
- Non-test code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` direct indexing.
- `0` SQL `FOREIGN KEY` constraints; D1 `<= 90` bound `?` params/stmt, `<= 100` stmts/batch, `<= 100_000` SQL bytes, OCC `rows_written == 0` abort detection, `PageSize <= 100`.
- Reuses `storeos_kernel::gateway::*` (`uri_norm`, `host_extractor`, `trusted_proxy`, `csrf_cors`, `envelope`, `throttle`), `storeos_kernel::rbac_filter`, `storeos_locking::{LockCoordinator, HybridEdgeCacheRouter, cf_edge}`, `storeos_cart::service_orchestration::CartOrchestrationService`, and `storeos_order::service_placement::OrderPlacementService` verbatim without duplicating logic.
- Cloudflare Free Tier lock (updated verified limits): uncompressed `.wasm` `< 67,108,864` bytes (`64 MiB` across Free & Paid; legacy 3 MB/10 MB compressed limits removed); synchronous HTTP requests `< 10 ms` CPU (never send passwords/PII to GitHub Actions; edge login explicitly overrides `AuthModulePolicyConfig.password_kdf = PasswordKdfProfile::Pbkdf2Sha256` on `CfFree`).
- Offline gates after every major milestone & final edit (`$env:CARGO_INCREMENTAL='0'`):
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline`
  - `cargo build -p storeos-orchestrator --no-default-features --features runtime-cloudflare,surface-commerce --lib --target wasm32-unknown-unknown --release --offline` (plus `surface-billing-ops`) verified `< 64 MiB` uncompressed!

---

## Review Focus (Top 6 Critical Failure Modes Pinned to Real Tests)

1. **Duplicate Headers (`X-Forwarded-Proto`/`Content-Type`/`Host`), URI `;`/Dot Traversal & Unparsed Webhook Signature Shield:** Malformed `;` matrix paths, `%2e`, duplicate `X-Forwarded-Proto`, ya oversized `1.5 MiB` body par `PreIngressLayer` short-circuit kare (`400`/`413`/`417`), par **Response Security Headers + Masked Audit Log hamesha run hon**, aur `/webhooks/*` kabhi signature check se pehle JSON parse na kare — **pinned in Tasks 4 & 7**.
2. **D1 Free Quota (`100k writes/day`) Silent Wall & Counter Overhead Loop:** `PlatformQuotaDetector` `WriteCoalescer` stats batch-flush par hi D1 likhe (`< 0.5%` overhead), `75%` par `PlatformQuotaWarning` + Storefront `EdgeCache` TTL boost on kare, aur `85%` par non-critical telemetry shed karke **Checkout Orders & Payments ko zero block rakhe** — **pinned in Task 3**.
3. **Critical Lock Hold During Slow Payment Gateway I/O & Dirty Outbox Emit on Rollback:** `complete_cart_checkout_saga` inventory reservation hold ke baad **PSP HTTP call se pehle DB/distributed lock drop kare**, aur PSP decline/error par LIFO compensation execute hokar **`0` Outbox events** release kare while recording audit failure state — **pinned in Task 5**.
4. **Edge Password Hashing Trap (`AuthModulePolicyConfig::default()` = `Argon2idEdge`) & Cross-Mode Hash Verification:** `CfFree` mode mein `AuthModulePolicyConfig` explicitly `PasswordKdfProfile::Pbkdf2Sha256` override kare, aur future VPS switch par `Argon2idStandard` signup ke baad bhi purane `Pbkdf2Sha256` accounts fail na hon — **pinned in Task 5**.
5. **Tenant Halted Recovery Lockout & Cross-Seller IDOR Leak (`403` vs `404`):** `Halted` merchant `/admin/products` par block ho par `/admin/billing/*` (`guard_self_serve_billing`) par mandate/payment/unhalt chala sake; `/vendor/*` par doosre seller ka ID probe hamesha **`404` (existence hidden)** de — **pinned in Task 6**.
6. **Heavy Job Credential Leak / Replay & Outbound SSRF Pivot:** `HeavyJobRunner` inputs mein sirf presigned object keys & job IDs hon (`0` DB creds / `0` passwords), `POST /webhooks/internal/heavy-job` `±300s` replay window reject kare, aur webhook/carrier SSRF validator `127.0.0.1` / `169.254.169.254` / `10.0.0.0/8` block kare — **pinned in Tasks 4, 7 & 8**.

---

## Task 1: Optional `exports`/`media-codecs` Cargo Features, `packages/storeos` Scaffold & WASM `< 64 MiB` Size Spike

**Files:**
- Modify: `Cargo.toml` (add `"packages/storeos"` to workspace members & `storeos-orchestrator` optional dep path)
- Modify: `packages/modules/customer/Cargo.toml`, `packages/modules/pricing/Cargo.toml`, `packages/modules/promotion/Cargo.toml`, `packages/modules/product/Cargo.toml`, `packages/modules/inventory/Cargo.toml`, `packages/modules/mailbox/Cargo.toml`, `packages/modules/fulfillment/Cargo.toml`, `packages/modules/tax/Cargo.toml` (gate `rust_xlsxwriter` & `pdf-writer` behind `default = ["exports"]`) + minimal `#[cfg(feature = "exports")]` export stubs returning `EngineError::Validation { code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER", ... }` when disabled
- Modify: `packages/modules/file/Cargo.toml` & `photo_converter.rs` (gate `image`/`image-webp` behind `default = ["media-codecs"]`)
- Create: `packages/storeos/Cargo.toml`, `packages/storeos/wrangler.commerce.toml`, `packages/storeos/wrangler.billing.toml`
- Create: `packages/storeos/src/lib.rs`, `packages/storeos/src/features.rs`, `packages/storeos/src/tests_wasm_smoke.rs`

**Interfaces:**
- Produces: Workspace member `storeos-orchestrator` (`packages/storeos`) with feature profiles `runtime-cloudflare`, `runtime-native`, `surface-commerce`, `surface-billing-ops`, `all-routes`, plus measured release `.wasm` raw (`< 64 MiB`) + gzipped size report.

- [ ] **Step 1 (RED / Preflight):** Locate exact `rust_xlsxwriter` / `pdf-writer` / `image` import sites across the 9 crates via `Select-String`; verify where `#[cfg(feature = "exports")]` & `#[cfg(feature = "media-codecs")]` gates sit cleanly.
- [ ] **Step 2:** Add `default = ["exports"]` / `exports = ["dep:rust_xlsxwriter", ...]` (and `media-codecs` in `file`) across those 9 `Cargo.toml` + gate heavy export/codec helper bodies cleanly without altering any test behavior when default features are active.
- [ ] **Step 3:** Run existing workspace tests (`cargo test --workspace --offline`) + `--no-default-features` check on gated crates (`cargo check -p storeos-tax --no-default-features --offline`).
- [ ] **Step 4:** Scaffold `packages/storeos` (`Cargo.toml` wiring `default = ["runtime-native", "all-routes"]`, `wrangler.*.toml`, `src/lib.rs`, `src/features.rs`, `src/tests_wasm_smoke.rs`) and add to root `Cargo.toml`.
- [ ] **Step 5 (WASM Benchmark Gate):** Run `cargo build -p storeos-orchestrator --no-default-features --features runtime-cloudflare,surface-commerce --lib --target wasm32-unknown-unknown --release --offline`, measure `.wasm` & `.wasm.gz` byte sizes (`surface-commerce`, `surface-billing-ops`, and combined `all-routes`), verify `storeos-orchestrator` tests pass.

---

## Task 2: Storage Adapters (`SqliteSqlStore`, `D1SqlStore`), Infrastructure Tables & `UnifiedMigrationRunner`

**Files:**
- Create: `packages/storeos/src/adapters/sqlite_sql_store.rs`
- Create: `packages/storeos/src/adapters/d1_sql_store.rs` (`#[cfg(feature = "runtime-cloudflare")]`)
- Create: `packages/storeos/src/adapters/tx_storage.rs` (`SqlTransactionStorage`)
- Create: `packages/storeos/src/adapters/lock_store.rs` (`SqlLockAndIdempotencyStore` + optional `UpstashRedisClient` bridge)
- Create: `packages/storeos/src/adapters.rs`
- Create: `packages/storeos/src/migrations_orchestrator.rs` (5 Zero-FK tables: `orchestrator_idempotency`, `orchestrator_locks`, `heavy_jobs`, `runtime_quota_counters`, `runtime_switch_state`, `orchestrator_vendor_members`)
- Create: `packages/storeos/src/migrations_runner.rs` (`UnifiedMigrationRunner` for `STORE_DB`, `BILLING_DB`, `MAIL_DB`)
- Create: `packages/storeos/src/tests_adapters_migrations.rs`

**Interfaces:**
- Consumes: `storeos_kernel::db::{SqlStore, SqlStmt, SqlValue, SqlQueryResult, SqlStoreStats}`, `storeos_kernel::workflow::storage::TransactionStorage`, `storeos_kernel::locking::{LinearizableLock, IdempotencyStore}`, `worker::D1Database`, all 27 domain `apply_migrations` + `register_core_module_links`.
- Produces: `SqliteSqlStore`, `D1SqlStore`, `SqlTransactionStorage`, `SqlLockAndIdempotencyStore`, `UnifiedMigrationRunner::ensure_migrated(db_role, store, now_ms) -> Result<(), EngineError>`.

- [ ] **Step 1 (RED):** Write failing tests in `tests_adapters_migrations.rs`:
  - `sqlite_store_enforces_atomic_rollback_occ_stats_and_90_param_bound`
  - `unified_migration_runner_applies_and_skips_idempotently_across_store_billing_mail_dbs`
  - `sql_lock_store_enforces_lease_ttl_and_atomic_idempotency`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm compile fail (RED).
- [ ] **Step 3:** Implement `SqliteSqlStore`, `D1SqlStore` (`#[worker::send]`, `SendWrapper`, `D1Result::meta()`), `migrations_orchestrator.rs`, `UnifiedMigrationRunner` (`_schema_migrations` preflight version skip), `SqlTransactionStorage`, and `SqlLockAndIdempotencyStore`. Keep every file `<= 450` lines.
- [ ] **Step 4 (GREEN + Verify):** Run `cargo test -p storeos-orchestrator --offline` & `cargo check -p storeos-orchestrator --no-default-features --features runtime-cloudflare,surface-commerce --target wasm32-unknown-unknown --offline`.

---

## Task 3: `SwitchFlipRouter`, `PlatformQuotaDetector` & `HybridOutboxDispatcher`

**Files:**
- Create: `packages/storeos/src/runtime.rs`
- Create: `packages/storeos/src/runtime/config.rs` (`TierPreset::{CfFree, CfPaid5, SelfHostedVps, AutoHybrid}`, `OutboxMode`, `HeavyJobMode`, `OrchestratorConfig`)
- Create: `packages/storeos/src/runtime/switch_router.rs` (`SwitchFlipRouter`, `RuntimeSwitchDto`, `UpdateRuntimeSwitchInput`)
- Create: `packages/storeos/src/runtime/quota_detector.rs` (`PlatformQuotaDetector`, `QuotaStatusDto`, `QuotaSeverity::{Healthy, Warning75, AutoProtect85}`, coalesced D1 flush via `WriteCoalescer`)
- Create: `packages/storeos/src/adapters/outbox_dispatcher.rs` (`OutboxDispatcher`, `FreeTierOutboxDispatcher`, `QueueOutboxDispatcher`, `MockOutboxDispatcher`)
- Create: `packages/storeos/src/tests_runtime_quota_switch.rs`

**Interfaces:**
- Consumes: `SqliteSqlStore`/`D1SqlStore` (`take_last_stats()`), `storeos_kernel::gateway::throttle::WriteCoalescer`, `storeos_kernel::security::auth_tokens::PasswordKdfProfile`, `storeos_kernel::db::OutboxEventRecord`, `worker::Queue` (behind `runtime-cloudflare`).
- Produces: `SwitchFlipRouter::{load, resolve_effective, flip_tier}`, `PlatformQuotaDetector::{record_db_stats, record_request, evaluate_status, flush_if_due}`, `OutboxDispatcher::dispatch_records`.

- [ ] **Step 1 (RED):** Write failing tests in `tests_runtime_quota_switch.rs`:
  - `switch_flip_router_transitions_cf_free_to_cf_paid_to_vps_without_restart`
  - `quota_detector_triggers_75pct_warning_and_85pct_telemetry_shed_and_failover` (`WriteCoalescer` flushes once per 50 ops so D1 write overhead `< 2%`)
  - `outbox_dispatcher_batches_pending_records_retries_with_backoff_and_switches_to_queue_mode`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm failure.
- [ ] **Step 3:** Implement `config.rs`, `switch_router.rs`, `quota_detector.rs`, and `outbox_dispatcher.rs`.
- [ ] **Step 4 (GREEN):** Re-run tests & `clippy -p storeos-orchestrator --all-targets --offline -- -D warnings`.

---

## Task 4: Kong + APISIX + Hyperswitch + OwnPay Edge API Gateway Pipeline, Auth Extractors & Error Envelopes

**Files:**
- Create: `packages/storeos/src/gateway.rs`
- Create: `packages/storeos/src/gateway/pre_ingress.rs` (Trusted proxy, reject duplicate `X-Forwarded-Proto`/`Host`/`Content-Type`, reject `;`/`%2e`/`%2F`/null URI `400`, `UUIDv7` `X-Request-Id`, `Expect: 100-continue` `417`, `256 KiB` / `1 MiB` streaming body limit `413`, skip JSON scan on `/webhooks/*`)
- Create: `packages/storeos/src/gateway/edge_guard.rs` (`extract_trusted_host`, `NegativeAuthCache`, `CorsResponsePolicy` `OPTIONS` `Vary: Origin`, `CsrfDoubleSubmitGuard`, `ControlFlow` response security headers + `strip_restricted_fields` audit log guarantee)
- Create: `packages/storeos/src/gateway/rate_limit_breaker.rs` (`QuotaBucketRateLimiter`, IETF `RateLimit-*` + `Retry-After` `429`, per-host `CircuitBreaker` `min(2^k, 300s)`, egress SSRF private/loopback/link-local IP denylist)
- Create: `packages/storeos/src/gateway/idempotency.rs` (OwnPay `(shop_id, Idempotency-Key)` + SHA-256 `METHOD\nPATH\nQUERY\nBODY`, `400` mismatch, `409` in-flight, `2xx` replay, failure unlock)
- Create: `packages/storeos/src/gateway/auth_extractors.rs` (`PublicRoute`, `StorefrontCtx`, `MerchantAdminCtx` [respecting `guard_self_serve_billing`], `VendorCtx` [`orchestrator_vendor_members`], `RiderCtx`, `PlatformAdminCtx` [scoped `platform_permissions`], `WebhookRawBytes`)
- Create: `packages/storeos/src/gateway/envelope.rs` (`ApiResponse`, `ApiErrorResponse` stable codes, `404` anti-IDOR, opaque `500`, base64 keyset cursor pagination + `DisallowedFieldFilter`)
- Create: `packages/storeos/src/tests_gateway_pipeline.rs`

**Interfaces:**
- Consumes: `storeos_kernel::gateway::*`, `storeos_kernel::rbac_filter::strip_restricted_fields`, `storeos_api_key::ApiKeyService`, `storeos_auth::{AuthService, verify_hs256_jwt}`, `storeos_mod_common::guards::*`, `SqlLockAndIdempotencyStore`.
- Produces: Composable `axum::Router<AppState>` + `build_gateway_pipeline(state, inner_router)` (`ControlFlow` short-circuit guarantee), all 7 typed extractors, `ApiResult<T>`, `CursorPageParams`.

- [ ] **Step 1 (RED):** Write failing `axum::oneshot` gateway tests in `tests_gateway_pipeline.rs`:
  - `rejects_duplicate_content_type_x_forwarded_proto_and_semicolon_dot_uri_yet_emits_security_headers_and_request_id`
  - `enforces_idempotency_key_sha256_mismatch_400_race_409_and_2xx_replay`
  - `enforces_rate_limit_headers_429_and_egress_ssrf_private_ip_block`
  - `maps_errors_safely_hiding_internal_500_and_returning_404_for_cross_tenant_idor`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm failure.
- [ ] **Step 3:** Implement all 6 gateway submodules (`<= 450` lines each) + wire `ControlFlow` response/audit finalizer so short-circuits never bypass headers/logs.
- [ ] **Step 4 (GREEN):** Re-run gateway & WASM check commands.

---

## Task 5: Public, `/auth/*`, `/store/*` Surface Handlers & Flagship `complete_cart_checkout_saga`

**Files:**
- Create: `packages/storeos/src/routes.rs`
- Create: `packages/storeos/src/routes/public_auth.rs` (`/health`, `/ready`, `/auth/{signup,login,otp,oauth,refresh,logout,mfa,password}`)
- Create: `packages/storeos/src/routes/storefront.rs` (`/store/{context,products,collections,carts,orders,orders/:id/invoice-payload,files/presign,customers/me,subscriptions,loyalty/me,tracking/:token}`)
- Create: `packages/storeos/src/sagas.rs`
- Create: `packages/storeos/src/sagas/checkout.rs` (`complete_cart_checkout_saga`)
- Create: `packages/storeos/src/tests_storefront_checkout_saga.rs`

**Interfaces:**
- Consumes: `AuthService`, `CustomerService`, `StorefrontBootstrapService`, `ProductService`, `CartModuleService`, `CartOrchestrationService`, `InventoryService`, `PricingService`, `PromotionService`, `TaxService`, `FulfillmentService`, `PaymentModuleService`, `OrderPlacementService`, `GiftCardService`, `LoyaltyService`, `SubscriptionService`, `PlatformBillingService::record_order_platform_fee`, `OutboxDispatcher`.
- Produces: `public_auth_router()`, `storefront_router()` (`#[cfg(feature = "surface-commerce")]`), `complete_cart_checkout_saga(...) -> Result<HydratedOrderGroupDto, EngineError>`.

- [ ] **Step 1 (RED):** Write failing end-to-end HTTP + SQLite tests in `tests_storefront_checkout_saga.rs`:
  - `auth_signup_and_login_uses_pbkdf2_on_cf_free_and_verifies_after_vps_switch`
  - `checkout_saga_releases_locks_before_psp_call_places_order_records_platform_fee_and_emits_outbox`
  - `checkout_saga_psp_failure_triggers_lifo_compensation_with_zero_outbox_events`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm fail.
- [ ] **Step 3:** Implement `public_auth.rs`, `storefront.rs`, and `sagas/checkout.rs` (ensuring lock release before PSP HTTP call & staged outbox write). Keep files `<= 450` lines!
- [ ] **Step 4 (GREEN):** Run `cargo test -p storeos-orchestrator --offline` & verify all 3 E2E scenarios pass.

---

## Task 6: `/admin/*`, `/vendor/*`, `/rider/*` & `/platform/*` Surface Handlers

**Files:**
- Create: `packages/storeos/src/routes/admin_core.rs` (`/admin/{stores,domains,company,sequences,products,inventory,stock-locations,pricing,promotions,users,rbac,api-keys}`)
- Create: `packages/storeos/src/routes/admin_ops.rs` (`/admin/{orders,returns,claims,fulfillments,fulfillments/:id/label-payload,manifests,tax,tax/invoices/:id/render-payload,files,notifications,mailbox}` + `/admin/billing/*` with `guard_self_serve_billing`)
- Create: `packages/storeos/src/routes/vendor_rider.rs` (`/vendor/*` SQL seller scope + `404` anti-IDOR, `/rider/*` shifts/POD/GPS/COD-swap)
- Create: `packages/storeos/src/routes/platform.rs` (`/platform/*` global controls, versioned plans, coupons, lifecycle/unhalt, credit notes, fee rules, LDC, `194-O` payouts, snapshots, `/platform/runtime/quota-status`, `/platform/runtime/switch`, `/platform/heavy-jobs`)
- Create: `packages/storeos/src/tests_admin_vendor_platform.rs`

**Interfaces:**
- Consumes: `MerchantAdminCtx`, `VendorCtx`, `RiderCtx`, `PlatformAdminCtx`, domain `*Service` facades across all remaining modules, `SwitchFlipRouter`, `PlatformQuotaDetector`.
- Produces: `admin_core_router()`, `admin_ops_router()`, `vendor_rider_router()`, `platform_router()` cleanly split across `surface-commerce` & `surface-billing-ops`.

- [ ] **Step 1 (RED):** Write failing tests in `tests_admin_vendor_platform.rs`:
  - `halted_merchant_blocked_on_admin_products_yet_recovers_via_self_serve_billing`
  - `vendor_ctx_masks_cross_seller_order_with_404_and_rider_executes_cod_swap`
  - `platform_ops_blocks_wildcard_scope_creates_plan_payout_and_flips_runtime_switch`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm fail.
- [ ] **Step 3:** Implement `admin_core.rs`, `admin_ops.rs`, `vendor_rider.rs`, and `platform.rs` (preserving batch `ErrorPolicy`, cursor pagination & `DisallowedFieldFilter`).
- [ ] **Step 4 (GREEN):** Re-run tests & `clippy`.

---

## Task 7: Tri-Mode `HeavyJobRunner`, Signed Webhooks (`/webhooks/*`) & Scheduled Cron Engine

**Files:**
- Create: `packages/storeos/src/sagas/heavy_jobs.rs` (`HeavyJobRunner` trait, `GitHubActionsRunner`, `CloudRunHttpRunner`, `NativeVpsRunner`, `MockHeavyRunner`; `dispatch_heavy_job`, `complete_heavy_job_from_webhook`)
- Create: `packages/storeos/src/routes/webhooks.rs` (`/webhooks/{payment,logistics,mailbox,platform-billing}/:provider`, `/webhooks/internal/heavy-job`)
- Create: `packages/storeos/src/crons.rs` & `packages/storeos/src/crons/scheduler.rs` (`CronWindow::{Every2Mins, Hourly, DailyIstMidnight}`, `run_cron_tick`)
- Create: `packages/storeos/src/tests_heavy_webhooks_crons.rs`

**Interfaces:**
- Consumes: `WebhookRawBytes`, `CircuitBreaker`, `EdgeHttpTransport`, `payment::webhooks`, `fulfillment::webhooks`, `mailbox::webhooks_service`, `platform_billing::webhooks`, `subscription::service_billing_sweep`, `notification`, `loyalty`, `inventory`, `cart`, `gift_card`, `order`, `TransactionOrchestrator::sweep_timeout`.
- Produces: `HeavyJobRunner` trait + 3 drivers, `webhooks_router()`, `run_cron_tick(window, state, now_ms) -> Result<CronTickReport, EngineError>`.

- [ ] **Step 1 (RED):** Write failing tests in `tests_heavy_webhooks_crons.rs`:
  - `heavy_job_dispatch_never_includes_passwords_routes_per_switch_mode_and_completes_via_signed_webhook`
  - `webhook_ingress_rejects_expired_or_future_timestamps_handles_rotated_secrets_and_acks_fast`
  - `cron_ticks_drain_outbox_reap_expired_holds_run_billing_sweep_and_expire_stuck_heavy_jobs`
- [ ] **Step 2:** Run `cargo test -p storeos-orchestrator --offline` -> confirm fail.
- [ ] **Step 3:** Implement `heavy_jobs.rs`, `webhooks.rs`, and `crons/scheduler.rs`.
- [ ] **Step 4 (GREEN):** Run `cargo test -p storeos-orchestrator --offline`.

---

## Task 8: Cloudflare Worker Entrypoints, Native VPS Binary, Security Penetration Matrix & Final `< 64 MiB` Release Gates

**Files:**
- Create: `packages/storeos/src/worker_entry.rs` (`#[cfg(feature = "runtime-cloudflare")]` `#[event(fetch)]`, `#[event(scheduled)]`, `#[event(queue)]` bridging `worker::Request <-> axum::Router::call`, `ctx.wait_until` dispatch)
- Create: `packages/storeos/src/bin/storeos_server.rs` (`#[cfg(feature = "runtime-native")]` VPS Axum TCP server + interval cron loop)
- Create: `packages/storeos/src/tests_security_matrix.rs`
- Modify: `packages/storeos/src/lib.rs` (export clean root surface + `build_router(state)`)

**Interfaces:**
- Consumes: Complete `storeos-orchestrator` internal routers, adapters, sagas, crons, `SwitchFlipRouter`, `PlatformQuotaDetector`.
- Produces: Deployable Cloudflare Worker WASM libraries (`worker-commerce` / `worker-billing-ops` `< 64 MiB` uncompressed) + Native VPS server binary `storeos-server`.

- [ ] **Step 1 (RED):** Write adversarial security penetration matrix in `tests_security_matrix.rs` pinning forged `x-shop-id` header rejection, `500` panic/SQL message redaction, webhook pre-parse body cap `413`, and 4-pillar end-to-end `AutoHybrid` failover flow.
- [ ] **Step 2:** Implement `worker_entry.rs`, `bin/storeos_server.rs`, and `build_router(state)`.
- [ ] **Step 3:** Verify EVERY `.rs` file in `packages/storeos/src` `<= 450` lines and `0` `mod.rs` / `0` static lint hits (`f32`/`f64`/`unsafe`/`unwrap`/`expect`/`panic!`).
- [ ] **Step 4 (FINAL OFFLINE GATES):** Run sequentially (`$env:CARGO_INCREMENTAL='0'`):
  1. `cargo clippy --workspace --all-targets --offline -- -D warnings` -> `0` warnings across all crates.
  2. `cargo test --workspace --offline` -> `0` failures, `0` ignored across all 31 crates.
  3. `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` -> exit `0`.
  4. `cargo build -p storeos-orchestrator --no-default-features --features runtime-cloudflare,surface-commerce --lib --target wasm32-unknown-unknown --release --offline` (+ `surface-billing-ops`) -> check exact uncompressed `.wasm` (`< 67,108,864` bytes / `64 MiB`) + `.wasm.gz` sizes!

---

## Plan Self-Review Check (Completed Against Spec)
- **Spec Coverage:** Tasks 1–8 cover 100% of Sections 1–7 (`Cargo` feature split, `< 64 MiB` WASM gate, `Pbkdf2Sha256` edge override, `D1SqlStore` + `SqliteSqlStore`, 5 orchestrator tables, `UnifiedMigrationRunner`, `SwitchFlipRouter`, `PlatformQuotaDetector`, `HybridOutboxDispatcher`, Kong/APISIX/Hyperswitch/OwnPay gateway layers, 7 typed extractors, `/auth`, `/store`, `/admin`, `/vendor`, `/rider`, `/platform`, `/webhooks`, `CartOrchestrationService`+`OrderPlacementService` Checkout Saga, Tri-Mode `HeavyJobRunner`, Crons, CF Worker + Native VPS binaries).
- **Type & Interface Consistency:** `SqliteSqlStore`, `D1SqlStore`, `SwitchFlipRouter`, `PlatformQuotaDetector`, `OutboxDispatcher`, `HeavyJobRunner`, `UnifiedMigrationRunner`, `MerchantAdminCtx`/`VendorCtx`/`StorefrontCtx`/`PlatformAdminCtx`/`WebhookRawBytes` match identically across Tasks 1–8.
- **Proportion & File Discipline:** Clean task sizes; every `.rs` module cleanly separated so max lines stay `<= 450`.
