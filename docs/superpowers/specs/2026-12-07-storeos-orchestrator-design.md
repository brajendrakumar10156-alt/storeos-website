# StoreOS V2 `packages/storeos` Orchestrator, API Gateway & Free-Tier Runtime Design Specification (Hinglish)

> **Status:** Final Approved & Builder-Check Verified (`2026-12-07` — Approach 1 + Q1 Option 1 + Q2 Option 1 + 4-Pillar Switch-Flip & Quota Detector)
> **Selected Architecture:** **Approach 1** (`packages/storeos` Shared Orchestrator Crate + Cargo Feature-Flagged Slim Workers within **`64 MiB` Uncompressed Upload Limit** + `$0` Free-Tier `D1 Outbox + waitUntil + Cron` + **4-Pillar `SwitchFlipRouter`** + `PlatformQuotaDetector` + `Pbkdf2Sha256`)
> **Hard Budget Lock (Updated Verified 2026 Cloudflare Limits):** **`$0/month` Cloudflare Workers Free Tier** — **`64 MiB` (`67,108,864` bytes) uncompressed** Worker bundle limit (Free & Paid dono par same; Cloudflare ne purani `3 MB`/`10 MB` gzip caps hata di hain!), **`10 ms` CPU**, **`128 MB` RAM**, **`1s` startup**, **`50` external subrequests**, zero mandatory `$5/mo` Paid Plan Queue/DO dependency.
> **Specialist Synthesis:** Combines exact patterns from [kernel::gateway](file:///C:/Users/satya/Documents/storeos-v2/packages/core/kernel/src/gateway.rs), **Kong** & **APISIX** (phase pipeline, URI normalization, `api-breaker`, sliding-window limits), **Hyperswitch** & **OwnPay** (typed Auth Extractors, `ApiErrorResponse` + `404` private ID masking, HTTP `Idempotency-Key` SHA-256 hash guard, raw-body HMAC `±300s` replay), **Medusa**, **Mercur** & **Saleor** (`/store` `/admin` `/vendor` `/platform` `/webhooks` surfaces, `DisallowedFieldFilter`, DB lock release before PSP call, cursor pagination, staged outbox release), **StoreOS V1 / RUST Blueprint**, aur **Bolt.diy** (bounded streaming SSE/MCP).

---

## 1. Intent, Goals, Non-Goals & Anti-Goals

### Intent & Why
StoreOS V2 ke **30 verified Rust crates (`232,291` LOC, `302` tests)** ko ek live, multi-tenant SaaS Commerce + API + Cron + Webhook Platform mein badalna hai jo **bina kisi hardcoded plan/price ke**, **$0/month Cloudflare Free Tier** (aur optional native Tokio/Axum server) par deploy ho sake.

### Approaches Considered & Locked (**Approach 1**)
1. **Approach 1 — Shared `packages/storeos` Orchestrator + Cargo Feature-Flagged Slim Workers *(Selected by User)*:**
   - Ek unified `packages/storeos` crate (`storeos-orchestrator`) jo `D1SqlStore` / `SqliteSqlStore`, `axum 0.8.9` + `tower 0.5.3` gateway pipeline, Auth Extractors, Idempotency/Outbox, Sagas, aur Cron dispatcher share karta hai.
   - Cloudflare Free Tier par **`worker-commerce`**, **`worker-billing-ops`**, aur optional **`worker-media`** (`storeos_media`) slim Cargo feature profiles deploy hote hain taaki **uncompressed `.wasm` Cloudflare ke `64 MiB` limit se kaafi neeche (`~7–12 MiB` cold-start target)** rahe (`1s` startup & `128 MB` RAM protection); local dev / VPS par `--features runtime-native,all-routes` ek hi binary chalata hai.
   - Heavy bulk AVIF/WebP/Video ([storeos_media.rs](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/file/src/bin/storeos_media.rs)) aur bulk GST CA XLSX / multi-invoice PDF ZIPs async **GitHub Actions `workflow_dispatch`** par offload hote hain.
2. **Approach 2 — Single Binary (`worker-all` minus `storeos_media`) *(Optional Unified Target, Ab `64 MiB` Uncompressed Ke Andar Possible)*:**
   - Pehle `3 MB` gzip cap ki wajah se risky maana gaya tha; ab **`64 MiB` uncompressed** limit par size fit ho sakta hai, par `surface-commerce` + `surface-billing-ops` 2-Worker isolation rakhne se isolate `128 MB` RAM, `1s` startup time, aur D1 failure blast radius clean rehta hai.
3. **Approach 3 — Dedicated Edge Gateway Proxy Worker + Internal Core Worker *(Rejected)*:**
   - Har request par double Worker invocation / Service Binding hop aur Free Tier daily request budget double kharch hota hai, jabki `tower` layers inside Approach 1 bina double hop ke wahi gateway security deti hain.
4. **30 Alag Micro-Workers *(Rejected)*:**
   - Atomic `D1 exec_batch_atomic` checkout transaction toot jata hai aur 7x latency hops badhte hain.

### Goals & Hard Invariants
- **`64 MiB` Uncompressed WASM Gate (`< 12 MiB` Cold-Start Target):** CI/release script har deployed Cloudflare Worker feature target (`worker-commerce`, `worker-billing-ops`, optional `worker-media`) ke uncompressed bundle (`Total Upload`) ko strictly **`< 67,108,864` bytes (`64 MiB`)** par verify karega (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true` in [Cargo.toml](file:///C:/Users/satya/Documents/storeos-v2/Cargo.toml)), aur gzip size fast deploy + `< 1s` startup ke liye record karega.
- **`< 10 ms` CPU Budget + Future VPS Switch (`1` Config Flag):** Hot HTTP routes (`Storefront`, `Cart`, `Checkout`, `Orders`, `Webhooks`) sirf lightweight D1 queries + fast serialization karenge. Passwords edge par **`PasswordKdfProfile::Pbkdf2Sha256`** ([auth_tokens.rs](file:///C:/Users/satya/Documents/storeos-v2/packages/core/kernel/src/security/auth_tokens.rs#L26-L34)) use karenge (`PASSWORD_KDF_PROFILE=pbkdf2_sha256` on CF Free Tier; future VPS par **`argon2id_standard`** switch par `verify_password_stretched` purane PBKDF2 aur naye Argon2id dono hashes verify + transparent upgrade karega!). Argon2 ya passwords kabhi GitHub par nahi jayenge.
- **Future VPS Ready (`HeavyJobRunner` + `OutboxDispatcher` Abstractions):**
  - `OutboxDispatcher` trait aaj **`D1 Outbox + ctx.wait_until + Cron`** (`FreeTierMode`) chalayega, aur future Paid CF (`cf_queue`) ya VPS (`native_tokio`) par **1 config switch** se flip hoga.
  - `HeavyJobRunner` trait aaj **`GitHubActionsRunner`** (`$0/mo`) chalayega, aur future VPS lene par **1 config switch (`HEAVY_JOB_MODE=native_vps`)** se bina route/DB/UI badle local VPS Tokio worker / `storeos_media` + `rust_xlsxwriter` par chalega!
- **Zero Duplicate Logic:** `packages/core/kernel/src/gateway.rs` aur `packages/modules/locking/src/cf_edge.rs` ke saare primitives direct reuse honge.
- **`AGENTS.md` Code Discipline:** Har `.rs` file `<= 450` lines, `0 mod.rs`, `#![forbid(unsafe_code)]`, `0` float money, `0` prod `.unwrap()/.expect()/panic!/[i]`, zero FKs, `<= 90` SQL params.

### Non-Goals & Anti-Goals
- **Non-Goals:** Admin React/Next.js frontend UI (`packages/admin/*`), Storefront Liquid/Section renderer (`apps/*`), full Cloudflare multi-account D1 pool SaaS provisioner (`saas_control` infra plane).
- **Anti-Goals (Prohibited):**
  - Sending user passwords/Argon2 hashes, PII tokens, ya private secrets to GitHub Actions inputs/logs.
  - Trusting client `x-shop-id` headers when `Actor` resolves a different `shop_id`.
  - Holding D1 inventory/reservation locks open during outbound Payment Gateway HTTP network calls.
  - Exposing `500` internal SQL/panic stack traces or returning `403` vs `404` inconsistently on private tenant IDs (anti-IDOR `404`).

---

## 2. Crate Graph, Feature Flags & Worker Split Topology

- **Crate:** `packages/storeos` (`name = "storeos-orchestrator"`, binary targets + library `src/lib.rs`).
- **Cached Offline Stack (`Cargo.lock` Verified):** `worker 0.9.0` (`features = ["http", "axum", "d1", "queue"]`, `worker::send`), `axum 0.8.9` (`default-features = false`), `tower 0.5.3` / `tower-service 0.3.3` / `tower-layer 0.3.3`, `http 1.5.0`, `bytes 1.12.2`, `tokio 1.54.1` (minimal `sync`/`macros`), `futures 0.3.34`, `lz4_flex 0.14.2`, `serde`, `serde_json`, `hmac`, `sha2`, `hex`, `ulid`, `ipnet`. Dev/native server only: `rusqlite` + native TCP listener.
- **Cargo Features (`packages/storeos/Cargo.toml`):**
  1. `runtime-cloudflare` — compiles `worker` entrypoints (`#[event(fetch)]`, `#[event(scheduled)]`, optional `#[event(queue)]`), `D1SqlStore`, `WorkerDateClock`, `WorkerFetchTransport`.
  2. `runtime-native` (default on host dev builds/tests) — compiles `SqliteSqlStore` (`rusqlite`), in-process cron runner, and native `axum` test harness (`ServiceExt::oneshot`).
  3. `surface-commerce` — Storefront `/store/*`, Auth `/auth/*`, Cart & Checkout Saga, Orders, Catalog, Pricing, Promotions, Inventory, Locations, Fulfillments, Tracking, Customer, Gift Card, Loyalty, Vendor `/vendor/*`, Rider `/rider/*`, Core Admin `/admin/*`.
  4. `surface-billing-ops` — `platform_billing`, B2C `subscription`, `/platform/*`, `/admin/billing/*`, `/webhooks/*`, Cron sweeps (`billing`, `outbox`, `reapers`), Mailbox & Notifications, Heavy CA export dispatch triggers.
  5. `surface-ai-mcp` *(Deferred to Post-Core Phase per Q2 Option 1 — trait/webhook hooks ready; `64 MiB` limit ke andar easily fit hoga aur core commerce + billing live hone ke turant baad judega)*.
  6. `all-routes` — enables `surface-commerce` + `surface-billing-ops` (native tests aur local VPS ke liye default; Cloudflare par 2-Worker clean split ya unified single Worker `< 64 MiB` dono possible!).
- **Cloudflare Multi-Worker Split Wiring (When `surface-commerce` & `surface-billing-ops` deploy separately):**
  - `wrangler.commerce.toml` (`worker-commerce`): Binds `STORE_DB` (`D1Database`), optional `KV_CACHE`, `CF_RATE_LIMITER`, binds Service Binding `BILLING_OPS` (optional direct internal calls).
  - `wrangler.billing.toml` (`worker-billing-ops`): Binds `BILLING_DB` (`DB_MASTER` for `platform_billing`), `STORE_DB` (for `StoreService::sync_platform_subscription_state`), `MAIL_DB` (isolated for `storeos-mailbox`), and `[triggers] crons = ["*/2 * * * *", "0 * * * *", "5 18 * * *"]` (`#[event(scheduled)]`).
  - `worker-media`: Standalone native/external service or existing `storeos_media` CLI run via **GitHub Actions** (`workflow_dispatch`) + client browser direct R2/B2 presigned upload (`storeos-file`).

---

## 3. Core Storage, Outbox, Idempotency & Migration Adapters

1. **`D1SqlStore` (`src/adapters/d1_sql_store.rs`) & `SqliteSqlStore` (`src/adapters/sqlite_sql_store.rs`):**
   - Implements `storeos_kernel::db::SqlStore` cleanly (`#[worker::send]` on `wasm32` wrapping `!Send` `worker::D1Database` via `SendWrapper`).
   - Enforces `SqlStmt::validate()` before D1 execution (`<= 90` params, `<= 100` statements per batch, `<= 100_000` SQL text bytes).
   - Maps `SqlValue::{Null, Int, Real, Text, Bool, Blob}` faithfully (booleans -> `0/1` SQLite integers) and populates `SqlStoreStats { last_rows_read, last_rows_written, last_size_after_bytes }` from `D1Result::meta()` so all modules' OCC (`rows_written == 0` -> conflict) guards work identically to tests!
   - Uses optional `D1DatabaseSession` (`with_session`) bookmark propagation via `x-d1-bookmark` header/cookie for read-after-write consistency.

2. **Orchestrator Infrastructure Tables (`orchestrator` module schema, Zero-FK):**
   - `orchestrator_idempotency`: `(id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, idem_key TEXT NOT NULL, method TEXT NOT NULL, path TEXT NOT NULL, request_sha256 TEXT NOT NULL, status TEXT NOT NULL, response_status INTEGER, response_body_json TEXT, lock_token TEXT NOT NULL, expires_at_ms INTEGER NOT NULL, created_at_ms INTEGER NOT NULL, UNIQUE(shop_id, idem_key, method, path))`
   - `orchestrator_locks`: `(lock_key TEXT PRIMARY KEY, owner_token TEXT NOT NULL, expires_at_ms INTEGER NOT NULL)` — `$0` Free-Tier fallback implementation of `LinearizableLock` when Upstash Redis (`storeos-locking::UpstashRedisClient`) env vars are absent!
   - `heavy_jobs`: `(id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, job_kind TEXT NOT NULL, requested_by TEXT NOT NULL, params_sha256 TEXT NOT NULL, status TEXT NOT NULL, r2_result_key TEXT, error_message TEXT, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL)` — tracks async heavy dispatches across GitHub Actions, Cloud Run, Cloudflare Paid, or VPS.
   - `runtime_quota_counters`: `(bucket_key TEXT PRIMARY KEY, utc_day TEXT NOT NULL, req_count INTEGER NOT NULL DEFAULT 0, d1_rows_read INTEGER NOT NULL DEFAULT 0, d1_rows_written INTEGER NOT NULL DEFAULT 0, github_runs INTEGER NOT NULL DEFAULT 0, cloud_run_calls INTEGER NOT NULL DEFAULT 0, vps_jobs INTEGER NOT NULL DEFAULT 0, updated_at_ms INTEGER NOT NULL)` — daily usage & threshold tracking (coalesced flushes taaki quota tracking khud writes waste na kare!).
   - `runtime_switch_state`: `(id TEXT PRIMARY KEY, active_tier TEXT NOT NULL, outbox_mode TEXT NOT NULL, heavy_job_mode TEXT NOT NULL, password_kdf_mode TEXT NOT NULL, fallback_on_quota_pct INTEGER NOT NULL DEFAULT 85, version INTEGER NOT NULL DEFAULT 1, updated_at_ms INTEGER NOT NULL)` — Founder runtime control state (overriding env defaults cleanly).
   - `orchestrator_vendor_members`: *(Builder Call — replaces unbuilt standalone `storeos-vendor` crate)* `(id TEXT PRIMARY KEY, shop_id TEXT NOT NULL, user_id TEXT NOT NULL, vendor_id TEXT NOT NULL, status TEXT NOT NULL, created_at_ms INTEGER NOT NULL, UNIQUE(shop_id, user_id, vendor_id))` — scopes `Actor::MerchantMember` calls on `/vendor/*` strictly to their verified `vendor_id` (`404` on foreign seller resources), bridging cleanly onto existing `OrderGroup`/`Inventory` `VendorId` + `PlatformPartnerDto` without breaking `storeos-kernel` `Actor` enum.

3. **`D1TransactionStorage` (`src/adapters/d1_tx_storage.rs`):**
   - Persists `TransactionCheckpoint` & step logs into `common::schema::workflow_executions` with strict OCC `version = version + 1`.

4. **`HybridOutboxDispatcher` (`src/adapters/outbox_dispatcher.rs`):**
   - Trait `OutboxDispatcher { dispatch_batch(&self, records: Vec<OutboxEventRecord>) -> ... }`:
     - **`FreeTierDispatcher` (Default `$0`):** Inserts/marks `PENDING` in `outbox_events` (`D1`), spawns non-blocking `ctx.wait_until(...)` to immediately deliver emails/webhooks/notifications for recent `PENDING` rows and mark `DONE` (or increment `retry_count` + `next_attempt_at_ms` exponential backoff), while `#[event(scheduled)]` catches any stragglers!
     - **`CfQueueDispatcher` (1 Config Switch `OUTBOX_MODE=cf_queue`):** Publishes message IDs directly to `worker::Queue` (`#[event(queue)]`) once Paid plan is enabled — **zero business code changes**.
   - **Stage-Before-Commit (`Medusa` Pattern):** Cross-module sagas collect `DomainEventEnvelope` into a per-tx buffer (`event_group_id`) and write `OutboxEventRecord` inside the same final `exec_batch_atomic` TX; on rollback, nothing is emitted.

5. **`UnifiedMigrationRunner` (`src/migrations/runner.rs`):**
   - Maintains single fast `SELECT module_key, MAX(version) AS v FROM _schema_migrations GROUP BY module_key` preflight check.
   - Applies only missing/outdated `apply_migrations` per DB role:
     - `STORE_DB`: 26 store/commerce modules + `orchestrator` tables + `register_core_module_links()`.
     - `BILLING_DB` (same DB or separate `DB_MASTER`): `storeos-platform-billing::apply_migrations`.
     - `MAIL_DB`: `storeos-mailbox::apply_migrations` (physically isolated mail pool!).
   - Idempotent & skips immediately (< 1 ms) once `_schema_migrations` matches current crate versions.

---

## 4. Kong + APISIX + Hyperswitch + OwnPay Edge API Gateway Pipeline

Every HTTP request enters **one unified Axum + Tower pipeline** (`Router::with_state` invoked via `router.call(req).await` inside `#[event(fetch)]`, zero `hyper` / `tower-http` bloat):

### Phase Ordering & Short-Circuit Contract (`ControlFlow`)
`PreIngressLayer` → `EdgeGuardLayer` → `AuthAndTenantLayer` → `QuotaBreakerLayer` → `IdempotencyLayer` → `Handler` → **`ResponseAndAuditFinalizer` *(ALWAYS executes even when earlier layers break with 400/401/403/404/409/413/429!)***.

1. **`PreIngressLayer`:**
   - **Trusted Proxy & Real IP (`Kong`/`APISIX` + `kernel::gateway::trusted_proxy`):** Validates peer via `TrustedProxyPolicy::cloudflare_edge()`, strips forged `Forwarded`/`X-Forwarded-*` from untrusted sources, **rejects duplicate `X-Forwarded-Proto`, duplicate `Host`, or duplicate `Content-Type` headers (`400`)**, extracts client IP via `cf-connecting-ip` / right-to-left `extract_client_ip`.
   - **URI Normalization & Traversal Shield:** Rejects `;` matrix parameters, `%2e` / `%2e%2e` dot segments, encoded `%2F` (unless explicitly enabled), and null bytes with **`400 INVALID_URI`**, then canonicalizes via `normalize_ingress_uri`.
   - **Correlation & Envelope Caps:** Mints/sanitizes `UUIDv7` **`X-Request-Id`**, calls `RequestEnvelopePolicy::validate_headers`, handles `Expect: 100-continue` oversize (`417`), enforces per-route max body bytes (`413 PAYLOAD_TOO_LARGE` — `256 KiB` JSON default, `1 MiB` webhooks, zero unbounded `bytes()` allocation!), and pre-scans JSON depth/string caps (`precheck_json_bytes`). *(Important: `/webhooks/*` skips JSON parsing until raw signature verification passes!)*

2. **`EdgeGuardLayer`:**
   - **Host Resolution:** `extract_trusted_host` (`host_extractor.rs`) + `NegativeAuthCache` (avoids hammering D1 for invalid spam domains!).
   - **CORS & CSRF (`csrf_cors.rs`):** Strictly resolves allowed origins per tenant domain (rejects `*` + `credentials: true`), short-circuits `OPTIONS` preflight with `Access-Control-Max-Age` + `Vary: Origin`, and validates `CsrfDoubleSubmitGuard` + `verify_sec_fetch_site` on browser cookie sessions.
   - **Security Headers (`ResponseAndAuditFinalizer`):** Always injects `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: strict-origin-when-cross-origin`, `Cache-Control: no-store` (for `/admin`, `/auth`, `/platform`, `/webhooks`), and `X-Request-Id`.

3. **`AuthAndTenantLayer` — Typed Axum Extractors (`Hyperswitch` Pattern):**
   Each route group mandates its typed Axum extractor building a verified `RequestContext` **before** handler execution:
   - `PublicRoute`: `NoAuth` (`/health`, `/auth/login`, `/auth/signup`, `/store/tracking/:token`).
   - `StorefrontCtx`: Requires valid `x-publishable-key` (`modules/api_key`) + optional customer Bearer JWT → `Actor::PublishableStorefront`; verifies host/channel binding.
   - `MerchantAdminCtx`: Staff Bearer JWT (`modules/auth` session checked against revocation) OR Secret API Key (`sk_...` via `Authorization: Bearer ...` / `x-api-key`) → `Actor::MerchantMember` / `Actor::SecretApiKey`. **`Halted` Guard:** Regular admin writes block with `402/403 TENANT_HALTED`; `/admin/billing/*` uses `guard_self_serve_billing` so merchants can repay & unhalt! *(Codebase Settlement: Login/Issue endpoints explicitly pass `AuthModulePolicyConfig { password_kdf: switch_router.active_kdf_profile(), .. }` to `AuthService`, overriding the crate's `Argon2idEdge` default so `CfFree` reliably enforces `PasswordKdfProfile::Pbkdf2Sha256`.)*
   - `VendorCtx`: *(Builder Call)* Resolves `Actor::MerchantMember` + verifies active row in `orchestrator_vendor_members` to derive `vendor_id` scope (`404` on foreign seller IDs).
   - `RiderCtx`: Authenticated fleet rider (`Actor::Rider`) scoped to shop + rider shifts/tasks.
   - `PlatformAdminCtx`: Founder (`platform_permissions: None`) or Scoped Ops (`platform_permissions: Some(...)`, `*:*` rejected) → `Actor::PlatformAdmin`.
   - `WebhookRawBytes`: Reads raw `Bytes` (`<= 1 MiB`), rejects spoofed `shop_id` claims, checks timestamp `±300s` replay age + constant-time HMAC (`SHA-256`/`SHA-512`) or Ed25519 signature against tenant sealed connector/rotated secret before touching `SqlStore`.

4. **`QuotaBreakerLayer` (`Kong`/`APISIX` + `kernel::gateway::throttle` + `cf_edge`):**
   - Weighted sliding-window + `InFlightTracker` (`RateLimitScopeKey`: `per_host_ip`, `per_shop_key`, `per_domain_ip`; backed by `CloudflareRateLimitBinding` / worker memory / Upstash Redis), injecting `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset`, and `Retry-After` on **`429 TOO_MANY_REQUESTS`**.
   - `CircuitBreaker` (`Closed -> Open -> HalfOpen` with capped `min(2^k, 300s)` exponential backoff) + **Egress SSRF IP Denylist** (blocking RFC1918, `127.0.0.0/8`, `169.254.0.0/16`, `::1`, `fc00::/7`, link-local & metadata IPs) around ALL outbound webhook/carrier/payment/mail calls.

5. **`IdempotencyLayer` (`OwnPay` Pattern):**
   - For `POST`/`PUT`/`PATCH` with header `Idempotency-Key` (`[a-zA-Z0-9_-]{1,64}`): computes `SHA-256(method + "\n" + canonical_path + "\n" + canonical_query + "\n" + raw_body)`.
   - Checks `orchestrator_idempotency`: payload hash mismatch → `400 IDEMPOTENCY_PAYLOAD_MISMATCH`; active `IN_PROGRESS` lock → `409 IDEMPOTENCY_IN_PROGRESS`; cached `2xx` → replays exact JSON response with header `Idempotency-Replayed: true`; on `5xx`/`4xx` failure, deletes lock cleanly so client can safely retry.

6. **Error Envelope, Redaction & Query Shaping (`Hyperswitch` + `Medusa` + `Saleor`):**
   - **Unified JSON Envelope:**
     - Success: `{"success":true,"data":...,"meta":{"request_id":"...","pagination":{...}}}`
     - Error: `{"success":false,"error":{"type":"...","code":"...","message":"...","request_id":"...","details":...}}`
   - **Status Mapping:** `Validation` → `422` (`BadRequest`/`URI`/`JSON` → `400`), `Unauthorized` → `401`, `Forbidden` → `403`, **`ForbiddenPrivateResource` / Cross-Tenant IDOR → `404`**, `NotFound` → `404`, `Conflict` (OCC version/slot) → `409`, `RateLimited` → `429`, `Transient`/Upstream → `502`/`503`, `Permanent`/`Sql`/Unknown → opaque **`500` (`INTERNAL_ERROR`, `"Something went wrong"`)** with internal details logged server-side ONLY after `strip_restricted_fields` + secret masking!
   - **Query & Response Shaping:** Max `limit = 100`, cursor (`created_at_ms,id` base64 keyset cursor) supported cleanly alongside bounded `offset`, max filter depth `<= 2`, and response sanitization via `kernel::rbac_filter::strip_restricted_fields` + regex `DisallowedFieldFilter` rules.

---

## 5. API Route Taxonomy & Multi-Module Sagas

### Route Surface Map
- **Public & Auth (`/health`, `/auth/*`):**
  - `GET /health` | `GET /ready`
  - `POST /auth/signup`, `POST /auth/login` (`Pbkdf2Sha256` on Free Tier), `POST /auth/otp/send`, `POST /auth/otp/verify`, `GET /auth/oauth/:provider/start`, `GET /auth/oauth/:provider/callback`, `POST /auth/refresh`, `POST /auth/logout`, `POST /auth/mfa/*`, `POST /auth/password/reset*`
- **Storefront (`/store/*` — `StorefrontCtx`):**
  - `GET /store/context` (shop, region, currencies, sales channels)
  - `GET /store/products`, `GET /store/products/:handle_or_id`, `GET /store/collections`
  - `POST /store/carts`, `GET /store/carts/:id`, `POST /store/carts/:id/line-items`, `PATCH/DELETE /store/carts/:id/line-items/:line_id`, `POST /store/carts/:id/promotions`, `POST /store/carts/:id/gift-cards`, **`POST /store/carts/:id/complete` (Checkout Saga)**
  - `GET /store/orders`, `GET /store/orders/:id`, `GET /store/orders/:id/invoice-payload` *(instant `< 2ms` signed GST JSON payload for Buyer browser WASM PDF generation — `0 ms` server PDF CPU!)*, `POST /store/orders/:id/cod-swap`, `POST /store/files/presign` *(authenticated Buyer review/return-evidence image upload, pre-compressed via Buyer phone WebGPU/Canvas)*
  - `GET /store/customers/me`, `PATCH /store/customers/me`, `/store/customers/me/addresses`, `GET /store/loyalty/me`
  - `/store/subscriptions/*` (plans, subscribe, customer portal, pause/resume/cancel)
  - `GET /store/tracking/:token` (privacy-masked live GPS/POD)
- **Merchant Admin (`/admin/*` — `MerchantAdminCtx`):**
  - Store/Domain/Company/Brand/Sequences CRUD (`/admin/stores`, `/admin/domains`, `/admin/company`, `/admin/sequences`)
  - Catalog & Inventory (`/admin/products*` + bulk batch `ErrorPolicy`, `/admin/inventory*`, `/admin/stock-locations*`, `/admin/pricing*`, `/admin/promotions*`)
  - Orders & Fulfillment (`/admin/orders*`, `/admin/orders/:id/edits*`, `/admin/returns*`, `/admin/claims*`, `/admin/fulfillments*`, `/admin/fulfillments/:id/label-payload` for instant Shopkeeper browser dispatch-label/packing-slip print, `/admin/manifests*`, `/admin/tracking*`)
  - Compliance, Files & Messaging (`/admin/tax*`, `/admin/tax/invoices/:id/render-payload` for instant client-browser WASM PDF, `/admin/tax/exports` bulk -> `HeavyJobRunner`, `/admin/files/presign` accepting client browser WebGPU/Canvas pre-compressed `.webp`/`.avif`, `/admin/files/optimize-batch` -> `HeavyJobRunner` `storeos_media`, `/admin/notifications*`, `/admin/mailbox*`)
  - Staff & Security (`/admin/users*`, `/admin/rbac*`, `/admin/api-keys*`)
  - **Self-Serve Tenant Billing Recovery (`/admin/billing/*`):** `guard_self_serve_billing` — view current SaaS plan, register/activate e-Mandate, confirm initial checkout/unhalt payment, view GST `998314` invoices & credit notes, topup prepaid AI/usage wallet, cancel/switch plan.
- **Marketplace Vendor (`/vendor/*` — `VendorCtx`):**
  - Seller profile, seller products/inventory/pricing, seller order-groups (`applySellerLinkFilter`), returns, seller payouts/statements (`404` on foreign IDs).
- **Fleet Rider (`/rider/*` — `RiderCtx`):**
  - Shift check-in/out, assigned route stops, GPS telemetry ping, POD OTP/photo presign, COD-to-UPI swap trigger.
- **Platform Founder Ops (`/platform/*` — `PlatformAdminCtx`):**
  - Global controls (`platform_billing`), Dynamic Plan Versioning CRUD + Coupons, Tenant lifecycle/overrides/unhalt/credit-note/usage metering, Platform Partners, Fee Rules, LDC Registration, `194-O` Payout Batches, Daily Revenue Snapshots, Internal Heavy Jobs status, `GET /platform/runtime/quota-status` (live Free/Paid usage meters), `PUT /platform/runtime/switch` (1-click Switch-Flip Router across `CfFree` / `CfPaid5` / `SelfHostedVps` / `AutoHybrid`).
- **Inbound Webhooks (`/webhooks/*` — `WebhookRawBytes`):**
  - `POST /webhooks/payment/:provider`, `POST /webhooks/logistics/:provider`, `POST /webhooks/mailbox/:provider`, `POST /webhooks/platform-billing/:provider`, `POST /webhooks/internal/heavy-job` (GitHub Actions completion webhook).
- **Optional AI/MCP (`--features surface-ai-mcp`):**
  - `POST /ai/chat` (bounded SSE `ReadableStream` + `15s` keepalive + error message scrubbing), `POST /ai/mcp` (Streamable HTTP MCP endpoint).

### Flagship Saga: `complete_cart_checkout_saga` (`src/sagas/checkout.rs`)
*(Codebase Settlement: Direct integration with [`CartOrchestrationService`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/cart/src/service_orchestration.rs#L28) & [`OrderPlacementService::place_order_from_cart_occ`](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/order/src/service_placement.rs#L36) — zero duplicate totals/RTO logic!)*
1. Acquire `LockCoordinator` key `CartCheckoutLock(shop_id, cart_id)` + check idempotency (`order_cart` link) and run `CartOrchestrationService::evaluate_checkout_preview` + `validate_and_claim_completion`.
2. Reserve `InventoryService::create_reservations_locked` (TTL) + lock `GiftCard` hold + `Loyalty` hold + persist `workflow_executions` checkpoint (`WaitingPayment`).
3. **Release D1/short-lived critical locks BEFORE calling outbound Payment Gateway HTTP** (`Medusa`/`Saleor` golden rule so slow PSP I/O never stalls other shoppers!).
4. Execute `PaymentModuleService` authorization/capture via `EdgeHttpTransport` (`WorkerFetchTransport` in prod, deterministic `MockTransport` in offline tests — *Builder Call*).
5. **Commit Wave (`exec_batch_atomic`):** Call `OrderPlacementService::place_order_from_cart_occ`, then `CartOrchestrationService::finalize_cart_completed_occ`, commit `Promotion` + `Inventory` confirmation + `GiftCard`/`Loyalty` capture, optional `PlatformBillingService::record_order_platform_fee`, insert `OutboxEventRecord`, update `workflow_executions` = `Completed`, launch `ctx.wait_until` dispatch!
6. **Compensation Wave (On Step 4/5 failure):** LIFO rollback voids/refunds any partial payment auth, calls `CartOrchestrationService::release_completion_claim`, releases inventory reservation, voids gift-card & loyalty holds, marks `workflow_executions` = `Reverted` (preserving failure state via commit-on-error pattern!).

---

## 6. 4-Pillar Runtime Topology (`Cloudflare` + `VPS` + `Google Cloud Run` + `GitHub`) & Scheduled Crons

### Multi-Pillar Orchestration Strategy (`1` Codebase, Config-Driven Routing)
StoreOS V2 in charon production pillars ko ek hi codebase + unified trait interfaces se plug-and-play rakhne ke liye design kiya gaya hai:
1. **Cloudflare (`Free $0` → `Paid $5+`):** Global Edge Gateway, SSL/Domains, `D1` DB (`500 MB`/DB `100k` writes/day `5M` reads/day Free → `10 GB`/DB Paid), `R2` (`0` egress), `worker-commerce` / `worker-billing-ops` (`64 MiB` uncompressed bundle limit on BOTH Free & Paid, `128 MB` RAM, `1s` startup, `10 ms` CPU / `50` subrequests Free → `30s–5m` CPU / `10,000` subrequests Paid), aur `OutboxDispatcher` (`Mode A: D1 + waitUntil + Cron` / `Mode B: CF Queue`).
2. **Khud ka VPS Server (`runtime-native`):** Tokio/Axum origin/worker with local SQLite (`SqliteSqlStore`), full CPU `Argon2idStandard` password hashing, live heavy video/PDF processing, zero `10ms` cap.
3. **Google Cloud Run (`Always Free 2M req + 400k GB-sec/mo`):** Auto-scaling Rust Docker burst worker (`CloudRunHttp`) jab instant heavy sync/async compute (`1–2 sec` spin-up) bina permanent VPS load ke chahiye.
4. **GitHub Actions (`2,000 mins/mo` Private / Unlimited Public):** CI/CD `< 64 MiB` WASM gates + zero-cost async batch processor for huge media archives & monthly GST packs.

### Switch-Flip Router & Quota Detector (`src/runtime/switch_router.rs`, `src/runtime/quota_detector.rs`)
1. **`SwitchFlipRouter` (`1` Config / Founder API Flip Across All 4 Pillars):**
   - Resolves active runtime strategy from `Env` vars OR Founder `runtime_switch_state` (`PUT /platform/runtime/switch`):
     - `TierPreset::CfFree`: `FreeTierMode` Outbox (`D1 + waitUntil + Cron`), `Pbkdf2Sha256`, Heavy Jobs → `GitHubActionsRunner` (or `CloudRunHttpRunner` fallback).
     - `TierPreset::CfPaid5`: `CfQueue` Outbox, `Argon2idEdge`, Heavy Jobs & 15-min Crons execute **directly inside Cloudflare `$5` Paid Worker** (`30s–5m` CPU, GitHub Actions off!).
     - `TierPreset::SelfHostedVps`: `NativeTokio` Outbox, `Argon2idStandard`, `SqliteSqlStore`, Heavy Jobs execute natively on VPS (`storeos_media` + XLSX/PDF).
     - `TierPreset::AutoHybrid`: Chooses lowest-cost/fastest healthy pillar per workload and automatically spills over on `QuotaDetector` signal or `CircuitBreaker::Open`!
2. **`PlatformQuotaDetector` (Proactive Free-Tier Brick-Wall Shield):**
   - Feeds directly from `D1SqlStore::take_last_stats()` (`rows_read`, `rows_written` via `WriteCoalescer` in-memory batching so D1 counter writes run only once per 100 ops / cron tick, costing `< 1%` overhead), plus request/heavy-run counters against configured tier ceilings (`100k/day` D1 writes, `5M/day` D1 reads, `100k/day` requests, `2,000 mins/mo` GitHub).
   - **`>= 75%` Soft Warning:** Sends Founder `PlatformQuotaWarning` notification + turns on aggressive Storefront `EdgeCache` TTLs to drop D1 reads.
   - **`>= 85%` Auto-Protect:** Sheds non-critical writes (coalesces analytics heartbeats / telemetry logs; *Builder Call:* stats batch-flush every `50` requests/writes or `2-minute` Cron tick so quota tracking consumes `< 0.5%` D1 write overhead) so Checkout & Orders never fail on D1 write limits before `00:00 UTC`! In `AutoHybrid` mode, automatically fails over Heavy Jobs (`GitHub` -> `CloudRunHttp` -> `NativeVps`) and exposes live meters via `GET /platform/runtime/quota-status`.

### Builder Calls Recorded (Ready for Review)
- **Task 0 WASM Size Benchmark Driven Split:** Task 0 compiles `packages/storeos` `wasm32` release first to measure raw (`< 64 MiB` limit) + `.wasm.gz` bytes and locks the clean 2-Worker `Commerce + BillingOps` feature split for fast cold starts & D1 isolation.
- **`orchestrator_vendor_members` Table:** Bridges `/vendor/*` multi-seller RBAC to existing `VendorId` / `OrderGroup` without adding a new `Actor::VendorMember` variant yet.
- **`EdgeHttpTransport` Mock/Live Split:** Offline `cargo test` runs deterministic zero-network `MockTransport`; production Workers wire `WorkerFetchTransport` + `CircuitBreaker` + SSRF IP blocklist.
- **`WriteCoalescer` Quota Batching:** Quota counters flush per 50 ops or 2-minute cron tick (`< 0.5%` D1 write cost).
- **Q1 Recommendation (`Optional exports` / `media-codecs` Feature Gating on 8 Modules):** Add `default = ["exports"]` (`rust_xlsxwriter`/`pdf-writer`) and `file`'s `default = ["media-codecs"]` (`image`/`image-webp`) so existing workspace tests stay untouched, while Cloudflare Free Tier WASM builds (`default-features = false`) keep cold starts fast (`<< 1s` & `<< 64 MiB`) and route heavy XLSX/PDF/AVIF to `HeavyJobRunner`.
- **Q2 Recommendation (`Core Commerce + Billing First`):** Build all Commerce, Multi-Seller Vendor, Rider, Platform Billing, Webhooks, Crons, `SwitchFlipRouter`, and `PlatformQuotaDetector` APIs now; add `/ai/chat` + `/ai/mcp` right next in the Ecosystem milestone.

### Shopkeeper & Buyer Device Compute (WebGPU Media + Browser WASM Instant PDF) vs `HeavyJobRunner`
- **Instant (`turant`) Operations on Shopkeeper + Customer/Buyer + Rider Devices (`0 ms` Cloudflare CPU, `0 sec` Queue Wait):**
  - **Instant PDF (Buyer + Shopkeeper — Server-Anchored Security):** Buyer storefront calls `GET /store/orders/:id/invoice-payload`; Shopkeeper admin calls `GET /admin/tax/invoices/:id/render-payload` or `GET /admin/fulfillments/:id/label-payload` (`< 2 ms` D1 JSON read, carrying server `HMAC-SHA256` `verification_hmac` / QR token). **Server D1 DB (`gst_invoices` + `orders`) hi single immutable truth hai** — agar koi buyer laptop par PDF text badle bhi toh server ledger ya GST return mein kuch nahi badlega, aur QR scan par turant fake pakda jayega! Buyer/Shopkeeper strictly sirf **apna khud ka** data render karte hain (`0` cross-user leakage, `0 ms` server CPU). Official CA GSTR-1/3B packs `HeavyJobRunner` par server-side hi bante hain.
  - **Instant Photo Compression (Buyer + Shopkeeper + Rider GPU):** Product/POD/Return-evidence photos upload se pehle user/shopkeeper ke khud ke device ke **WebGPU / OffscreenCanvas** par `.webp`/`.avif` compress hokar seedhe B2/R2 presigned URL (`/store/files/presign`, `/admin/files/presign`, `/rider/pod/presign`) par jaati hain — server confirmation par strict byte-cap + `storeos-file` magic-byte `infer` sniffing + SVG XSS sanitization enforce hota hai.
- **Bulk / Background Operations (`HeavyJobRunner`):** Multi-sheet GST CA XLSX + 100+ invoice ZIPs + batch video transcoding (`storeos_media`) run asynchronously across our 3-mode runner:

### Tri-Mode `HeavyJobRunner` Trait (`src/sagas/heavy_jobs.rs`)
Bulk non-interactive CPU workloads (bulk AVIF/WebP/Video `storeos_media`, bulk multi-sheet GST CA XLSX + 100+ PDF invoice ZIPs) ek common **`HeavyJobRunner` trait** se dispatch honge — **NEVER passwords/auth/hot checkout**:
- **Mode A (`GitHubActionsRunner` — Default `$0` No-Card):**
  1. Authorized Admin/Platform caller triggers `/admin/tax/exports` (bulk) or `/admin/files/optimize-batch` -> orchestrator creates `heavy_jobs` row (`QUEUED`) + generates short-lived presigned **read/write B2/R2 keys ONLY** (never passes DB credentials or customer passwords!).
  2. Orchestrator signs payload token (`HMAC-SHA256`) and calls GitHub REST API (`POST /repos/{owner}/{repo}/actions/workflows/{workflow}/dispatches` via `CircuitBreaker` + `WorkerFetchTransport`).
  3. GitHub Actions Linux runner runs cached native `storeos_media` / export binary, pulls raw input from B2/R2, encodes `.avif`/`.webm`/`.xlsx`/`.zip`, pushes output directly to private B2/R2 bucket key, and POSTs signed receipt to `POST /webhooks/internal/heavy-job` (`X-StoreOS-Timestamp`, `X-StoreOS-Signature`).
- **Mode B (`CloudRunHttpRunner` — `HEAVY_JOB_MODE=cloud_run`):**
  - Orchestrator `WorkerFetchTransport` + `CircuitBreaker` ke through Google Cloud Run par deployed Rust Docker container URL ko signed HTTP POST bhejta hai (`1–2 sec` cold start, `2M req + 200k GHz-sec/mo` Always Free), aur container same B2/R2 upload + `POST /webhooks/internal/heavy-job` receipt contract poora karta hai!
- **Mode C (`NativeVpsRunner` — `HEAVY_JOB_MODE=native_vps`):**
  - Jab aap **khud ka VPS** (`runtime-native`) use karein, `NativeVpsRunner` **same `HeavyJobRequest` payload + `heavy_jobs` table** use karke directly VPS ke local Tokio worker pool par `storeos_media` + `rust_xlsxwriter` + `pdf-writer` run karega (ya hybrid CF-Edge + VPS topology mein VPS worker URL par signed HTTP POST bhejega), bina ek bhi Admin API route ya DB table badle!
- **Unified Completion & Timeout Reaper:** Teeno modes result key `heavy_jobs` -> `COMPLETED` (`r2_result_key`) likhte hain & Merchant Admin ko `Notification` bell bhejte hain. Timeout reaper in Cron marks stuck jobs `> 30 min` as `EXPIRED` for safe retry.

### Scheduled Cron Runner (`src/crons/scheduler.rs`)
Mapped by cron expression in `#[event(scheduled)]` (and exposed in native test runner via `run_cron_tick(CronWindow, now_ms)`):
- **`Every2Mins`:** `HybridOutboxDispatcher::drain_pending_batch` (max `25` due outbox deliveries/tick with exponential backoff), `inventory::reap_expired_reservations`, `gift_card::sweep_expired_holds`, `cart::sweep_cart_health`, `TransactionOrchestrator::sweep_timeout`, stuck `heavy_jobs` expiry check.
- **`Hourly`:** `platform_billing::run_billing_sweep` (24h RBI pre-debit shield + ₹15k AFA fallback + dunning + orphan store auto-cancel + `StoreService::sync_platform_subscription_state`), `subscription::run_billing_sweep`, `notification::{drain_due_notification_jobs, run_due_digests}`, `order::expire_stale_unconfirmed_orders`.
- **`DailyIstMidnight` (`18:35 UTC`):** `loyalty::sweep_expired_point_lots`, `platform_billing::capture_daily_revenue_snapshot`, `mailbox::archive_closed_threads_to_b2`.

---

## 7. Verification Strategy & Acceptance Gates

- **In-Process Zero-Network E2E Tests (`runtime-native`):** Full Axum `Router::oneshot` HTTP tests backed by real `SqliteSqlStore` covering:
  - Kong/APISIX gateway guards (duplicate `Content-Type`/`X-Forwarded-Proto` `400`, `;`/`%2e` traversal `400`, `413` body cap, `Options` CORS preflight `Vary: Origin`, `429` sliding rate-limit + `Retry-After`, security headers present on `401`/`404`/`429` short-circuits).
  - Typed Auth & Tenant Isolation (`PublishableStorefront` blocked on `/admin`, `Halted` merchant blocked on `/admin/products` yet allowed on `/admin/billing/*`, `Vendor` cross-seller `404`, `PlatformAdmin` scoped permission wildcard block).
  - OwnPay HTTP `Idempotency-Key` SHA-256 mismatch `400`, concurrent `409`, `2xx` replay; `WebhookRawBytes` `±300s` replay rejection + rotated secret + dedup.
  - Complete Checkout Saga happy path + PSP failure LIFO rollback + Outbox staging (`0` events emitted on rollback!).
  - Cron runner ticks + GitHub heavy-job signed callback round-trip + SSRF outbound private-IP block.
- **Workspace & WASM Size Gates:**
  1. `cargo clippy --workspace --all-targets --offline -- -D warnings` (`0` warnings)
  2. `cargo test --workspace --offline` (all existing `302` + new `storeos-orchestrator` tests green)
  3. `cargo build -p storeos-orchestrator --no-default-features --features runtime-cloudflare,surface-commerce --lib --target wasm32-unknown-unknown --offline` (plus `surface-billing-ops`) **`< 64 MiB` uncompressed WASM check!**

---

## 8. Builder Handoff Notes
Implementation plans (`writing-plans`) will break `packages/storeos` into incremental verified tasks: (1) Crate scaffold + D1/SQLite `SqlStore` & `IdempotencyLockStore` + MigrationRunner, (2) Kong/APISIX/Hyperswitch Gateway Middleware + Auth Extractors + Error Envelope, (3) `OutboxDispatcher` + Sagas + Heavy Job Webhook, (4) Route Groups (`/auth`, `/store`, `/admin`, `/vendor`, `/rider`, `/platform`, `/webhooks`) + Cron Scheduler, (5) Full HTTP E2E Suite + `< 64 MiB` Uncompressed WASM Release Gate.
