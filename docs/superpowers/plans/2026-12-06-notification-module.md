# `storeos-notification` Implementation Plan (Hinglish)

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:executing-plans` (ya `superpowers:subagent-driven-development`) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Pure-Rust, Cloudflare Workers WASM & D1 SQLite compatible `storeos-notification` crate (`packages/modules/notification`) plus clean additive upgrades in `storeos-kernel` aur `storeos-mailbox` build karna — jismein `Platform OTP ALWAYS ON` (`Brevo` ₹0 starter / `Amazon SES` / `Resend` / `Google Apps Script` bridge), `PlatformAdmin`-only Paid Switches (`store_email_sending_enabled`, `branded_sender_enabled`, `inbox_enabled`), Merchant self-serve BYO Email/SMS/WhatsApp/Custom API Bridge (`Option A`), 3-Layer Anti-Bot OTP Bombing Shield, Multi-Provider Failover + `InMemorySemianBreaker`, India DLT & Meta 24h checks, Quiet Hours deferral + RFC 8058 POST Unsubscribe, In-App Bell Feed, Multi-Seller Dedup + Buyer-Seller Relay, Digests, aur feature-flagged Web Push (`VAPID`) shamil honge.

**Architecture:** `Approach A` — `storeos-notification` (`store_db` shard par) central orchestrator (`policies`, `routes`, `bridges`, `dlt/wa templates`, `rules`, `jobs`, `delivery_logs`, `preferences`, `phone_suppressions`, `whatsapp_session_windows`, `in_app_notifications`, `push_subscriptions`, `marketplace_message_relays`, `digest_schedules`) rahega aur actual provider crypto/dispatch/webhook delivery `storeos-mailbox` (`mail_db`) ko delegate karega (bina kisi duplicate table ke). Caller crates se decoupled rehne ke liye `NotificationEventEnvelope` aur `DigestDataProvider` traits use honge. Har `.rs` file `<= 450` lines (`0` `mod.rs`), har task implementation se pehle **Stage-2 Live 20-Repo Verification** (`medusa`, `hyperswitch`, `ownpay`, `kong`, `apisix`, `odoo`, `erpnext`, `orocommerce`, `saleor`, `solidus`, `spree`, `vendure`, `shopware`, `evershop`, `re stotre os`, `ref-resend-rust`, `ref-mail-parser`, `ref-postal-mime`, `bolt.diy`, `_ref-tailadmin`) pass karega.

**Tech Stack:** Rust 2024 (`1.91`), `storeos-kernel`, `storeos-mod-common`, `storeos-mailbox`, `storeos-store`, `minijinja = "3.1.0"`, `chrono = "0.4.45"`, `unicode-segmentation = "1.13.3"`, `hmac`/`sha2`/`constant_time_eq`/`zeroize`, `strum`/`bitflags`/`ulid`/`url`/`idna`/`rust_xlsxwriter`, optional `p256 = "0.13.2"` + `aes-gcm = "0.10.3"` + `jsonwebtoken = "11.0.0"` (`web-push` feature), aur `rusqlite` real SQLite integration tests (`--offline`).

**Spec:** [2026-12-06-notification-module-design.md](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-notification-module-design.md)

## Global Constraints

- `#![forbid(unsafe_code)]`, `0` `mod.rs` files, har `.rs` file strictly `<= 450` lines, `0` floats (`f32`/`f64`).
- Production code mein `0` `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, aur `slice[i]` indexing.
- `packages/*` ke andar `0` competitor brand names (GPL/AGPL/LGPL/OSL repos se sirf clean-room behavior verify hoga).
- Har SQLite/D1 `.exec_batch_atomic` OCC write mein `<= 90` params/stmt, `<= 100` stmts/batch, mandatory `LIMIT` (`PageSize`), aur `CASE WHEN changes() = 1` / `rows_affected` check.
- Zero default accidental external spend: `platform_otp_enabled = true` (`ALWAYS ON`), jabki `store_email_sending_enabled = false`, `branded_sender_enabled = false`, `inbox_enabled = false` (`PlatformAdmin`-only Paid switches), aur Platform SMS/WhatsApp = `₹0` (BYO-only).
- Mandatory offline gates after final edit: `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.

## Review Focus

1. **Google Apps Script `302` Redirect + Body HMAC vs SSRF:** `CustomChannelBridge` (`GoogleAppsScriptEmail` preset) ko HTTPS `https://script.google.com/macros/s/.../exec` accept karna hai aur `302 -> https://script.googleusercontent.com/...` redirect response ko valid delivery maanna hai, jabki arbitrary redirects aur private/loopback IP SSRF immediate dead-letter honge — pinned in Task 4 (`tests_byo_dlt_wa_custom_bridge.rs`).
2. **Ephemeral Secrets (`otp_code` / `reset_token`) Sealed Short-TTL & Atomic Wipe:** Immediate OTP/reset dispatch ke baad failover retry ke liye `ephemeral_secrets_sealed` 15-min TTL mein sealed rahe aur terminal state (`COMPLETED`/`DEAD_LETTER`/expired) par atomically `NULL` wipe ho, jabki `notification_delivery_logs` mein HAMESHA `[REDACTED]` rahe + Bot IP/`platform_otp_daily_cap` bombing block ho — pinned in Task 5 (`tests_authority_otp_bot_shield.rs`).
3. **Out-of-Order DLR Webhooks + Cross-Channel Fallback:** Purana `Sent` webhook event late aane par already `Delivered`/`Read` record downgrade na ho (`delivery_rank` guard), aur hard bounce / Meta `131050` par auto-suppress + Meta `131026` par optional Email fallback chale — pinned in Task 6 (`tests_queue_failover_dlr.rs`).
4. **Bell Feed Cursor Pagination With `required_privileges_json` Filtering:** Keyset `(created_at_ms DESC, id DESC)` cursor kabhi unread privileged items ko skip/stall na kare jab caller ke paas un rows ki privilege na ho — pinned in Task 7 (`tests_bell_digests_relay_push.rs`).
5. **Privilege Escalation Across 4-Switch Authority Model:** Store Owner (`is_owner: true`) apni `BYO` API key par `MerchantByoOnly` ON kar sake (`Option A`), lekin `platform_otp_enabled`, `store_email_sending_enabled`, `branded_sender_enabled`, ya `allow_platform_email_fallback` badalne par strictly `Forbidden` mile, aur `MerchantByoOnly` missing key par kabhi platform secret use na ho — pinned in Task 3 & Task 5 (`tests_authority_otp_bot_shield.rs`).

---

### Task 1: Workspace `Cargo.toml` + `storeos-kernel` Typed IDs, Events & RBAC Upgrades

**Files:**
- Modify: `Cargo.toml` (`workspace.members`, `workspace.dependencies` — `unicode-segmentation = "1.13.3"`, `ammonia = "4.1.4"`, `p256 = "0.13.2"`, `aes-gcm = "0.10.3"`, `jsonwebtoken = "11.0.0"`, `storeos-notification`)
- Modify: `packages/core/kernel/src/types/ids.rs`
- Modify: `packages/core/kernel/src/events.rs`
- Modify: `packages/core/kernel/src/rbac.rs` (note: keep `<= 450` lines if splitting helper or surgical check)
- Test: `packages/core/kernel/src/rbac_tests.rs` & existing `kernel` tests

**Interfaces:**
- Produces: New `TypedId` aliases (`NotificationRuleId`, `NotificationJobId`, `NotificationDeliveryLogId`, `NotificationPrefId`, `InAppNotificationId`, `PushSubscriptionId`, `CustomBridgeId`, `PhoneSuppressionId`, `NotificationDigestId`, `MessageRelayId`, `NotificationProviderRouteId`), `DomainEvent::NotificationConsentChanged` & `DomainEvent::NotificationAlertTriggered`, `WebhookVerifier` `"notification_dlr"` + Storefront customer self-service bell/pref/push permissions.

- [ ] **Step 1: Write failing kernel RBAC & ID tests** in `packages/core/kernel/src/rbac_tests.rs` asserting customer self-service (`store_in_app_notification`, `store_notification_preference`, `store_push_subscription`) allowed when `customer_id: Some(_)`, denied for `customer_id: None`, and `WebhookVerifier` allowed `("notification_dlr", "update")`.
- [ ] **Step 2: Run `cargo test -p storeos-kernel --offline`** — verify failing compile/assertion before implementation.
- [ ] **Step 3: Implement IDs, `DomainEvent` variants, `rbac.rs` permissions & workspace `Cargo.toml` deps** (Stage-2 check: `medusa` events + `spree` catalog semantics). Keep all touched files clean.
- [ ] **Step 4: Run `cargo test -p storeos-kernel --offline`** — verify all kernel tests pass.

---

### Task 2: `storeos-mailbox` Clean Additive Upgrades (Resend/Brevo/SES/Zepto + BYO Connectors + Multi-Provider Map + DLR)

**Files:**
- Modify: `packages/modules/mailbox/src/models.rs`
- Modify: `packages/modules/mailbox/src/inputs.rs`
- Modify: `packages/modules/mailbox/src/providers.rs`
- Modify: `packages/modules/mailbox/src/providers/traits.rs`
- Modify: `packages/modules/mailbox/src/providers/email_apis.rs`
- Modify: `packages/modules/mailbox/src/providers/relay_and_otp.rs`
- Create: `packages/modules/mailbox/src/providers/custom_and_sms.rs` (`Fast2Sms`, `TwilioSms`, `CustomEmailBridge`, `CustomSmsBridge`, `CustomWhatsappBridge`, Meta WhatsApp `type: "template"`, MSG91 DLT `/api/v5/flow/`, multi-provider DLR webhook parsers `ZeptoMail`, `Brevo`, `AmazonSesSns`, `MetaWhatsapp`, `Twilio`)
- Modify: `packages/modules/mailbox/src/dispatch_helpers.rs`, `dispatch_service.rs`, `webhooks_service.rs`
- Test: `packages/modules/mailbox/src/tests_providers_dispatch.rs`

**Interfaces:**
- Consumes: `storeos-kernel` IDs & sanitizers.
- Produces: `PlatformSecretsMap`, `strict_byo_only` in `resolve_provider_and_secret`, `PreRenderedOverride`, `DltDispatchMeta`, `WhatsappTemplatePayload`, `CustomBridgeDispatchSpec`, `ResolvedInlineAttachment`, RFC 8058 `List-Unsubscribe` header propagation across Resend/Zepto/Brevo/SES, `WebhookDisposition::Read`, `WebhookBounceFeedback { phone, error_code, .. }`, wildcard `*` exclusion for `is_credential_event` in `webhooks_service`.

- [ ] **Step 1: Write failing tests in `tests_providers_dispatch.rs`** verifying: (a) `strict_byo_only = true` rejects fallback to `platform_default_secret`; (b) `Fast2Sms`, `TwilioSms`, MSG91 `/api/v5/flow/`, Meta WhatsApp `type: "template"`, and `CustomSmsBridge` payload prep; (c) RFC 8058 `List-Unsubscribe` headers on Resend/Zepto/Brevo/SES; (d) Brevo/Zepto/SES/Meta DLR bounce parsers & `WebhookDisposition::Read`.
- [ ] **Step 2: Run `cargo test -p storeos-mailbox --offline`** — confirm expected compile/test failures.
- [ ] **Step 3: Stage-2 live cross-check (`re stotre os` `integrations.rs`, `hyperswitch` webhooks, `ownpay`, `ref-resend-rust`) & implement upgrades** keeping every `.rs` file `<= 450` lines.
- [ ] **Step 4: Run `cargo test -p storeos-mailbox --offline`** — confirm all existing + new `mailbox` tests pass cleanly (`0` regressions).

---

### Task 3: `storeos-notification` Crate Scaffold, Migrations, DTOs, Validators & Policy Service

**Files:**
- Create: `packages/modules/notification/Cargo.toml`
- Create: `packages/modules/notification/src/lib.rs` (`#![forbid(unsafe_code)]`)
- Create: `packages/modules/notification/src/errors.rs`
- Create: `packages/modules/notification/src/migrations.rs` & `migrations_ops.rs` (`store_db` 14 tables + D1-safe indexes, `<= 450` lines each)
- Create: `packages/modules/notification/src/models.rs` & `models_ops.rs` (Enums w/ `strum` & `bitflags`, `StoreNotificationPolicyDto`, `EmailDeliveryMode`, `NotificationProviderRouteDto`, `CustomChannelBridgeDto` w/ `BridgePresetKind::GoogleAppsScriptEmail`, `DltAndWaTemplateDto`, `NotificationRuleDto`, `NotificationJobDto`, `NotificationDeliveryLogDto`, `FailureCode`, `DeliveryRank`)
- Create: `packages/modules/notification/src/inputs.rs` & `decoders.rs` & `decoders_ops.rs`
- Create: `packages/modules/notification/src/validators.rs` (`safe_bcp47_locale`, E.164 normalization, SSRF + Google Apps Script URL validator, redacted audit scrubber)
- Create: `packages/modules/notification/src/service_policies.rs` (`get_policy`, `update_merchant_policy`, `set_platform_notification_policy` strictly enforcing `guard_platform`)

**Interfaces:**
- Produces: `apply_migrations(store, now_ms)`, `StoreNotificationPolicyDto`, `PolicyService::{get_policy, update_merchant_policy, set_platform_notification_policy}` (consumed by Tasks 4–8).

- [ ] **Step 1: Scaffold `Cargo.toml` + `lib.rs` + migrations + models + decoders + policy service** with `<= 450` lines/file.
- [ ] **Step 2: Create `test_sqlite.rs` + initial migration & policy RBAC smoke test** (`platform_otp_enabled = true`, `store_email_sending_enabled = false`, `branded_sender_enabled = false`, Merchant denied flipping platform switches, Merchant allowed `MerchantByoOnly`).
- [ ] **Step 3: Run `cargo test -p storeos-notification --offline`** — verify schema & policy tests pass.

---

### Task 4: Pure-Rust Compliance Engines (DLT/SMS Segments, Quiet Hours Timezones, Segment Glob Matcher, Universal `CustomChannelBridge`)

**Files:**
- Create: `packages/modules/notification/src/engine_sms_dlt.rs` (`unicode-segmentation` GSM-7 `160/153` vs UCS-2 `70/67` segmenter + TRAI `{#var#}` 30-char & ratio validator + grapheme-safe truncation)
- Create: `packages/modules/notification/src/engine_quiet_hours.rs` (`chrono` + offline curated/DST timezone map + `next_window_open_ms`)
- Create: `packages/modules/notification/src/engine_rules_glob.rs` (zero-ReDoS segment glob matcher + `EventCatalog` credential wildcard block + `pre_condition`/`post_condition` evaluator)
- Create: `packages/modules/notification/src/service_bridges_templates.rs` (`register_custom_bridge`, `upsert_dlt_or_wa_template`, `record_whatsapp_inbound_ping`, Meta 24h window validator, Google Apps Script `302 script.googleusercontent.com` handling + HMAC body auth)
- Test: `packages/modules/notification/src/tests_byo_dlt_wa_custom_bridge.rs`

**Interfaces:**
- Consumes: `validators.rs`, `models.rs`, `models_ops.rs`.
- Produces: `analyze_sms_segments`, `validate_dlt_template`, `compute_quiet_hours_deferral`, `matches_event_rule`, `CustomBridgeService`, `TemplateComplianceService`.

- [ ] **Step 1: Write failing SQLite + unit tests in `tests_byo_dlt_wa_custom_bridge.rs`** covering Review Focus #1 (Google Apps Script HTTPS `302` response vs private-IP SSRF abort), Hindi UCS-2 `70/67` vs GSM-7 `160/153` segments, DLT `{#var#}` >30 chars reject, Meta 24h window pass/fail, and BYO zero-subsidy Email fallback.
- [ ] **Step 2: Run tests to verify failure.**
- [ ] **Step 3: Stage-2 live cross-check (`odoo/addons/sms`, `erpnext`, `ownpay/UrlValidator`, `shopware`) & implement all 4 engine/service files (`<= 450` lines each).**
- [ ] **Step 4: Run `cargo test -p storeos-notification tests_byo_dlt_wa_custom_bridge --offline`** — verify PASS.

---

### Task 5: Authority, 3-Layer Anti-Bot OTP Shield, Medusa `create_notifications` & `SecretDispatchContext`

**Files:**
- Create: `packages/modules/notification/src/service_dispatch.rs` (`create_notifications` batch + lock-safe idempotency + `EmailDeliveryMode` routing + immediate fast-path for `ephemeral_secrets_flag = true` w/ short 15m sealed TTL + anti-bot 3-layer `InMemoryLeakyBucket` IP/target/daily-cap checks + high-bounce auto-pause)
- Create: `packages/modules/notification/src/repository.rs` & `repository_ops.rs` (`CASE WHEN changes() = 1` OCC queries & keyset pagination)
- Create: `packages/modules/notification/src/service_shared.rs`
- Test: `packages/modules/notification/src/tests_authority_otp_bot_shield.rs`

**Interfaces:**
- Consumes: `PolicyService`, `storeos-mailbox::MailboxService`, `engine_quiet_hours`, `engine_sms_dlt`, `ServiceBridgesTemplates`.
- Produces: `DispatchOrchestrator::create_notifications`, `NotificationBatchResult` (preserving exact order for created/reused/suppressed items without `undefined` gaps).

- [ ] **Step 1: Write failing tests in `tests_authority_otp_bot_shield.rs`** covering Review Focus #2 & #5: default `PlatformOtp` ON vs `store_email_sending_enabled = false` (`SANDBOX_HELD`) vs `branded_sender_enabled = false` forcing `noreply@` fallback; `MerchantByoOnly` missing key fails without using platform; per-IP (`8/10m`) + per-recipient (`15/day`) + `platform_otp_daily_cap` blocking random-email bot bombing; ephemeral `otp_code` wiped (`ephemeral_secrets_sealed = NULL`) on completion while `delivery_logs` keeps `[REDACTED]`.
- [ ] **Step 2: Run tests to verify failure.**
- [ ] **Step 3: Stage-2 cross-check (`medusa/notification-module-service.ts`, `auth/otp_service.rs`, `hyperswitch`, `ref-resend-rust`) & implement dispatch + repository.**
- [ ] **Step 4: Run `cargo test -p storeos-notification tests_authority_otp_bot_shield --offline`** — verify PASS.

---

### Task 6: Rules Engine, Multi-Seller Dedup, Quiet Hours, Preferences/Unsubscribe, Queue Drain, Failover & DLR Webhooks

**Files:**
- Create: `packages/modules/notification/src/service_rules.rs` (`upsert_notification_rule`, `process_domain_event` handling `NotificationEventEnvelope` + `order_group` dedup + threshold crossing)
- Create: `packages/modules/notification/src/service_queue_dlr.rs` (`drain_due_jobs`, `InMemorySemianBreaker`, `Resend/Brevo/Zepto/SES` failover cascade, BYO WhatsApp/SMS -> Email fallback, `ingest_delivery_webhook` w/ monotonic `delivery_rank` + bounce auto-suppression + aggregated Failure Bell trigger)
- Create: `packages/modules/notification/src/service_preferences.rs` (`upsert_preference`, `blacklist_phone`, `unsubscribe_one_click_post` RFC 8058 HMAC POST-only + `NotificationConsentChanged` event)
- Test: `packages/modules/notification/src/tests_rules_quiet_unsubscribe.rs`
- Test: `packages/modules/notification/src/tests_queue_failover_dlr.rs`

**Interfaces:**
- Consumes: `DispatchOrchestrator`, `engine_rules_glob`, `engine_quiet_hours`, `storeos-mailbox`.
- Produces: `RulesService`, `QueueAndDlrService`, `PreferencesService`.

- [ ] **Step 1: Write failing tests** in `tests_rules_quiet_unsubscribe.rs` & `tests_queue_failover_dlr.rs` covering Review Focus #3: `order_group` 1 buyer email + N seller alerts; `22:30 IST` promo deferral to `09:00 IST`; RFC 8058 GET rejected + POST accepted; `Brevo -> Resend -> ZeptoMail` failover + Semian breaker open/half-open; `Delivered` NOT downgraded by late `Sent`; hard bounce & Meta `131050` auto-suppress + `131026` Email fallback.
- [ ] **Step 2: Run tests to verify failure.**
- [ ] **Step 3: Stage-2 cross-check (`odoo`, `shopware`, `spree`, `mercur`, `hyperswitch`, `apisix`) & implement services (`<= 450` lines/file).**
- [ ] **Step 4: Run both test modules `--offline`** — verify PASS.

---

### Task 7: In-App Bell Feed, Admin Digests, Anonymized Buyer-Seller Relay, Feature-Flagged Web Push (`VAPID`) & Public `NotificationModuleService` Facade

**Files:**
- Create: `packages/modules/notification/src/service_bell_digests.rs` (`list_in_app_notifications` keyset cursor `(created_at_ms, id)` + `required_privileges_json`, `mark_in_app_read`, `mark_all_in_app_read`, `dismiss_failure_group`, `run_due_digests` w/ `DigestDataProvider` trait + inactive auto-backoff)
- Create: `packages/modules/notification/src/service_relay_push.rs` (`create_or_resolve_relay_alias`, `forward_anonymized_relay_email`, `register_push_subscription`, `#[cfg(feature = "web-push")] dispatch_web_push` using pure-Rust `p256` + `aes-gcm` + `jsonwebtoken` + `410 Gone` auto-revoke)
- Create: `packages/modules/notification/src/service.rs` & `service_ops.rs` (`NotificationModuleService` clean unified public facade)
- Test: `packages/modules/notification/src/tests_bell_digests_relay_push.rs`

**Interfaces:**
- Consumes: Tasks 3–6 services + `storeos-mailbox::MailboxService`.
- Produces: Complete `NotificationModuleService` facade re-exported in `lib.rs`.

- [ ] **Step 1: Write failing tests in `tests_bell_digests_relay_push.rs`** covering Review Focus #4: keyset cursor pagination skipping hidden `required_privileges_json` rows without cursor loss; `seller_feed` isolation; Admin Digest RBAC filtering & cadence backoff; Buyer-Seller relay forwarding while `inbox_enabled = false` + expiry silent drop; Web Push VAPID encryption & `410 Gone` cleanup.
- [ ] **Step 2: Run test to verify failure.**
- [ ] **Step 3: Stage-2 cross-check (`bolt.diy`, `_ref-tailadmin`, `odoo` failures/digest, `erpnext` digest, `spree` 6.1 relay) & implement facade + services (`<= 450` lines/file).**
- [ ] **Step 4: Run `cargo test -p storeos-notification --all-features --offline`** — verify ALL `notification` tests pass!

---

### Task 8: Static Hygiene, Line Limits, Competitor Scrub, WASM Size Verification & Full Workspace Gates

- [ ] **Step 1: Verify `<= 450` lines on EVERY `.rs` file in `notification` & edited `mailbox`/`kernel` files (`0` `mod.rs`, `0` floats, `0` non-test panics/unsafe/indexing, `0` competitor brand names in `packages/*`).**
- [ ] **Step 2: Run full workspace gates (`C:\Users\satya\Documents\storeos-v2`):**
  - `cargo clippy --workspace --all-targets --offline -- -D warnings`
  - `cargo test --workspace --offline` (plus `--features web-push` for `storeos-notification`)
  - `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (and measure `storeos_notification` WASM footprint)
- [ ] **Step 3: Create Hinglish walkthrough & report verified observed results with clickable `file:///` links.**
