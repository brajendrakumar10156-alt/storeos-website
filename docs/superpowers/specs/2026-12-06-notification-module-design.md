# StoreOS V2 `notification` (`storeos-notification`) Design Specification (Hinglish)

> **Status:** Finalized (`2026-12-06`) — Stage-1 20-Repo Pre-Read, User Business/Cost Rules (`Platform OTP ALWAYS ON` + `PlatformAdmin` Paid Switches + `Option A` Merchant Self-Serve BYO), Anti-Bot Audit, aur Builder-Check Technical Settlements ke baad locked.

---

## 1. Mission, SaaS Cost Controls & Zero-Duplication Boundary

`packages/modules/notification` (`storeos-notification`) `storeos-v2` ka central omnichannel notification orchestrator hoga (`#![forbid(unsafe_code)]`, pure Rust `wasm32-unknown-unknown` + D1 SQLite compatible, `0` floats, `<= 450` lines/file, `0` `mod.rs`).

### A. 4-Switch Authority Model (`PlatformAdmin` Cost Shield vs Merchant BYO Self-Serve)
Har store ke liye [`store_notification_policies`](file:///C:/Users/satya/Documents/storeos-v2/docs/superpowers/specs/2026-12-06-notification-module-design.md) par strict authority separation hogi:

| Switch / Lane | Default | Kaun Change Kar Sakta Hai | Real Behavior |
|---|---|---|---|
| **1. `platform_otp_enabled`** | **`true` (ALWAYS ON)** | **`Actor::PlatformAdmin` ONLY** (quota/suspend ke liye) | Website Login/Signup OTP, Password Reset, aur COD Verification OTP **`noreply@otp.storeos.in` (or Brevo Free ₹0 starter / Amazon SES)** se hamesha chalega taaki login kabhi na ruke! Merchant BYO email bhi optional supported hai. |
| **2. `store_email_sending_enabled`** | **`false` (BAND)** | **`Actor::PlatformAdmin` ONLY** (Platform quota protect karne ke liye) | Store ki taraf se general transactional / marketing emails platform infra se tabhi bahar jaayenge jab `PlatformAdmin` ON kare *(jab tak OFF ho, sandbox/Bell feed mein record honge: `SANDBOX_HELD`)*. |
| **3. `branded_sender_enabled`** | **`false` (BAND — PAID Feature)** | **`Actor::PlatformAdmin` ONLY** | Bina iske StoreOS platform sender (`noreply@...`) use hoga; `PlatformAdmin` ON kare tabhi merchant apne verified custom domain naam (`orders@mybrand.in` — Amazon SES `10k` domains free / Resend) ya branded sender label se bhej paayega. |
| **4. `inbox_enabled` (`store_mail_policies`)** | **`false` (BAND — PAID Feature)** | **`Actor::PlatformAdmin` ONLY** (already guarded in `storeos-mailbox`) | Custom store Inbox banana (`support@mybrand.in`) aur CRM inbox se reply bhejna tabhi unlock hoga jab `PlatformAdmin` ON kare. |
| **5. Merchant `BYO` (`Email`/`SMS`/`WhatsApp`/`CustomBridge`)** | **`false` (Unconfigured)** | **Store Owner (`Merchant`) self-serve (`Option A`)** | Merchant apni khud ki API Key / Custom HTTPS Bridge link (`Brevo`, `Resend`, `Google Apps Script`, `MetaWhatsapp`, `Msg91Sms`, `Fast2Sms`, `TwilioSms`, `WATI/Interakt/Gupshup`) daalkar `MerchantByoOnly` khud ON kar sakega *(bill direct merchant ke account se katega)*. Platform SMS/WhatsApp subsidy = **`₹0` (`ALWAYS DISABLED`)**. |

- **Email Dual-Mode (`EmailDeliveryMode` per shop):**
  - `PlatformOtpOnlySandbox` *(Default)*: Login/Security/Verification OTP platform se live jaayega (`platform_otp_enabled = true`), jabki baaki store transactional/marketing emails `SANDBOX_HELD` + Bell Feed mein hold rahenge (`store_email_sending_enabled = false`).
  - `PlatformManaged` *(`PlatformAdmin`-unlocked)*: Platform failover chain (`Brevo -> Resend -> ZeptoMail -> SendGrid -> AmazonSes -> KumoMta -> CloudflareEmailRouting`) saare transactional/store emails bhejega.
  - `MerchantByoOnly` *(Merchant self-serve)*: Sirf merchant ki `is_byo = true` Email/Bridge key use hogi (zero platform fallback — BYO fail par retry/DLQ).
  - `ByoPreferredWithPlatformFallback` *(`PlatformAdmin`-unlocked `allow_platform_email_fallback = true`)*: Pehle merchant BYO try; fail par Platform lane fallback.

### B. Anti-Bot & OTP Bombing 3-Layer Firewall (Builder + Security Audit Fix)
1. **Tight Per-Recipient Cap:** `otp_per_recipient_daily_limit` default **`15` OTP/day** (Admin/`PlatformAdmin` configurable) + `60s` cooldown + `5/hr` (`storeos-auth`), aur in-memory `InMemoryLeakyBucket` check DB writes se pehle.
2. **Per-IP Rate Limit + Turnstile Hook:** `ip_hash` par `InMemoryLeakyBucket` (`e.g., max 8 OTPs / 10 min`) + `bot_challenge_verified` flag hook (Step-6 Cloudflare Turnstile se connect hone ke liye).
3. **Per-Store Platform Daily OTP Cap + High-Bounce Auto-Pause:** `platform_otp_daily_cap` (default **`250`/day**, `PlatformAdmin` adjustable) `otp_shop_daily_counters` par atomic enforce hoga; saath hi agar `notifications` bounce/fail rate spike threshold paar kare toh `store_email_sending_enabled` auto-pause hokar `PlatformAdmin` ko `in_app_notifications` security alert emit karega.

### C. Builder-Check Settlement #1–#7 (Clean Boundary vs `storeos-mailbox` & Kernel)
1. **`store_db` (`storeos-notification`) vs `mail_db` (`storeos-mailbox`) Delegation Split:**
   - **`storeos-mailbox` (`mail_db`)** akela malik rahega: `notification_provider_configs` (BYO/Platform secrets + `from_email`), `notification_templates` (`minijinja` + domains), `email_suppressions`, `otp_rate_state`, `notifications`, `webhook_endpoints`/`webhook_deliveries`, aur Mail CRM Vault (`mail_*`).
   - **Clean Additive Upgrades in `storeos-mailbox`:**
     - Add `Fast2Sms`, `TwilioSms`, `CustomEmailBridge`, `CustomSmsBridge`, `CustomWhatsappBridge` to `NotificationProviderKind`.
     - Add `strict_byo_only: bool` + `platform_secrets: BTreeMap<NotificationProviderKind, SecretString>` support so multi-provider failover (`Brevo -> Resend -> ...`) aur strict BYO isolation (`MerchantByoOnly` / BYO SMS / BYO WA kabhi `platform_default_secret` par leak na hon) enforce ho sake.
     - Extend `DispatchEnvelope` / `DispatchTransactionalInput` with optional `pre_rendered_override` (fallback built-in template ya `storeos-notification` se pre-resolved DLT/WA/CustomBridge payload pass karne ke liye), `inline_attachments: Vec<ResolvedInlineAttachment>` (pre-resolved bytes/data), `dlt_meta`, `wa_template_payload`, aur `custom_bridge_request`; `WebhookBounceFeedback` ko `phone`, `error_code`, aur `WebhookDisposition::Read` (`ZeptoMail`, `MetaWhatsapp`, `Twilio` feedback parsers) se enrich karna.
     - `webhook_endpoints` mein `consecutive_failures` / `is_active` support + `matches_any_glob` par `credential_event` (`reset_token`, `otp`) wildcard `*` block!
   - **`storeos-notification` (`store_db`)** own karega: `store_notification_policies`, `notification_provider_routes` (priority rank, circuit breaker state, rate cap — zero duplicate secrets!), `custom_channel_bridges`, `notification_dlt_and_wa_templates`, `notification_rules`, `notification_jobs`, `notification_delivery_logs`, `notification_preferences`, `phone_suppressions`, `whatsapp_session_windows`, `in_app_notifications` (including `required_privileges_json`), `push_subscriptions`, `marketplace_message_relays` (`buyer_email_sealed` & `seller_email_sealed` included!), aur `notification_digest_schedules`.
2. **Builder-Check #2 (Ephemeral Secrets `otp_code` / `reset_token` / `gift_card_code`):**
   - Jab `ephemeral_secrets_flag == true`, `create_notifications` immediate fast-path se dispatch chalata hai; queue row `notification_jobs` mein **short 15-min TTL `ephemeral_secrets_sealed`** (`seal_secret_v2`) rakha jaata hai sirf immediate failover retry ke liye, aur `COMPLETED`/`DEAD_LETTER`/expiry hote hi atomically `ephemeral_secrets_sealed = NULL` wipe hota hai (`notification_delivery_logs` mein HAMESHA `[REDACTED]`).
3. **Builder-Check #3 (RBAC Separation Without Breaking Workspace):**
   - `store_notification_policies` write ke liye strict 2 methods: `update_merchant_policy` (`MerchantMember`/`notification:write` — sirf Merchant BYO toggles, Quiet Hours, DLT toggle, Digest cadence) vs `set_platform_notification_policy` (`guard_platform` — sirf `Actor::PlatformAdmin` hi `platform_otp_enabled`, `platform_otp_daily_cap`, `store_email_sending_enabled`, `branded_sender_enabled`, `allow_platform_email_fallback`, `platform_email_priority_json` badal sakega!).
   - `storeos-kernel::rbac.rs`: Add customer self-service permissions cleanly for `PublishableStorefront { customer_id: Some(_), .. }` (`in_app_notification`: read/update own, `notification_preference`: read/write own, `push_subscription`: read/write own) aur `WebhookVerifier` (`notification_dlr`: write/update), plus `CORE_POLICY_RESOURCES` mein `"notification_rule"`, `"notification_policy"`, `"notification_bridge"`.
   - `in_app_notifications` table mein explicit `required_privileges_json TEXT NOT NULL DEFAULT '[]'` column add hoga; cursor advance (`next_cursor`) aur row filter ek hi SQL/post-filter pass mein safe rahega taaki Shopware timestamp-skip bug na ho.
4. **Builder-Check #4, #5, #6 (Decoupled Event Envelope, Sealed Relays, DPDP Sync):**
   - `storeos-notification` **decoupled** rahega (`Cargo.toml` mein `order`/`customer`/`inventory`/`product` crates pull nahi honge -> circular deps zero!): caller / `core-flows` `NotificationEventEnvelope` pass karega (carrying `event_name`, `pre_snapshot`, `post_snapshot`, `order_group_id`, `seller_id`, `no_notification`, `dpdp_marketing_consented`, resolved ephemeral recipient contact + locale/timezone), aur `DigestDataProvider` trait se RBAC-scoped KPIs resolve honge (`storeos-order` mein chhota additive event field ya helper zaroor check hoga jab Phase-6 flows wire honge).
   - `marketplace_message_relays` (`store_db`) directly `buyer_email_sealed` & `seller_email_sealed` store karega taaki anonymized buyer-seller relay Day-1 par bina `sellers` table ke bhi chal sake (`inbox_enabled = false` par bhi via transactional relay dispatch!).
   - RFC 8058 POST-only unsubscribe `notification_preferences` update karne ke saath `DomainEvent::NotificationConsentChanged { shop_id, customer_id, channel, opted_in }` emit karega taaki `storeos-customer` `customer_consents` sync reh sake.
5. **Builder-Check #7 (Pure-Rust Offline WASM Timezone Engine):**
   - Zero `chrono-tz` / TZDB binary bloat: `chrono` (`alloc`) + static compiled table (`Asia/Kolkata` `+05:30` DST-free, `Asia/Dubai`, `Asia/Singapore`, `UTC`, `UTC±HH:MM`, aur lightweight US/EU DST rule calculator) — 100% `--offline` `wasm32` compatible aur low-RAM (`128 MB`) cold-start safe.

---

## 2. Approaches & Pure-Rust Library Upgrades

- **Selected Architecture (`Approach A`):** Clean `store_db` Orchestrator + Delegated `storeos-mailbox` Delivery (no duplicate `mail_*` tables, preserves `MAIL_POOL_*` sharding, supports durable async retries + quiet hours + failover).
- **Offline-Verified Crates (All Present in Workspace `Cargo.lock` or `~/.cargo/registry/cache`):**
  - `minijinja = "3.1.0"` (templates w/ `recursion_limit(64)` + automatic built-in fallback)
  - `chrono = "0.4.45"` (`alloc` quiet hours & digest windows, zero floats)
  - `unicode-segmentation = "1.13.3"` (GSM-7 `160/153` vs Hindi UCS-2 `70/67` exact SMS segmentation + grapheme-safe truncation)
  - `ammonia = "4.1.4"` *(optional feature `strict-html` or pure-Rust sanitize)*
  - `hmac`, `sha2`, `constant_time_eq`, `zeroize`, `url`, `idna`, `strum`, `bitflags`, `ulid`, `rust_xlsxwriter`
  - `p256 = "0.13.2"`, `aes-gcm = "0.10.3"`, `jsonwebtoken = "11.0.0"` behind Cargo feature `"web-push"` (`default` enabled, `< 64 MiB` uncompressed WASM gate verified!)
  - Reused from `storeos-kernel`: `InMemorySemianBreaker`, `InMemoryLeakyBucket`, `seal_secret_v2`, `validate_public_https_url`, `DomainEventSubscriber`, `DomainEvent`.

---

## 3. Core Tables (`store_db` Migrations — Zero Cross-Module FKs)

1. `store_notification_policies` (4-switch authority model + email dual-mode + bot caps + DLT/WA/Quiet-hours/Dedup/Digest toggles)
2. `otp_shop_daily_counters` (`(shop_id, utc_day)` atomic daily cap for Platform OTP anti-bombing)
3. `notification_provider_routes` (`(shop_id, channel, provider_handle)` priority, circuit breaker state, cooldown, rate cap)
4. `custom_channel_bridges` (Universal HTTPS BYO SMS/WA/Email/Webhook bridge — presets: `GenericWebhook`, `GoogleAppsScriptEmail` (`https://script.google.com/macros/s/.../exec` + body HMAC auth + trusted `302` -> `script.googleusercontent.com` allow), `WatiWhatsapp`, `InteraktWhatsapp`, `GupshupSms`, `Fast2SmsCustom`, `BrevoRelay` — w/ SSRF guard, sealed auth/HMAC, DLT IDs, payload template)
   - *Resend / Brevo / Amazon SES v2 / ZeptoMail Upgrades in `storeos-mailbox`:* Existing adapters par RFC 8058 `List-Unsubscribe` + `List-Unsubscribe-Post` headers, `reply_to`, `inline_attachments`, aur multi-provider webhook DLR bounce parsers (`Resend`, `Brevo`, `ZeptoMail`, `AmazonSesSns`, `MetaWhatsapp`, `Twilio`) add honge.
5. `notification_dlt_and_wa_templates` (`pe_id`, `dlt_template_id`, `dlt_category`, `{#var#}` 30-char validated body, Meta `wa_template_name`, `UTILITY|MARKETING|AUTHENTICATION`, `APPROVED` gate)
6. `notification_rules` (`event_glob`, `is_credential_safe`, `sort_order`, `stop_processing`, `pre_condition_json`, `post_condition_json`, `audience_type`, `audience_role_key`, `channel_cascade_json`, `delay_secs`, `cooldown_secs`)
7. `notification_jobs` (`idempotency_key`, `ephemeral_secrets_sealed` short-TTL wiped on terminal state, `recipient_target_sealed`, `status`, `attempts`, `next_run_at_ms`, `is_byo`, `mailbox_notification_id`)
8. `notification_delivery_logs` (immutable audit, `[REDACTED]` payloads, `delivery_rank` `0..=6` monotonic DLR guard, structured `FailureCode`, `sms_encoding`, `sms_segments`)
9. `notification_preferences` & `phone_suppressions` (channel/topic opt-outs, locale, timezone, HMAC-signed RFC 8058 POST-only unsubscribe, normalized E.164 phone blacklist)
10. `whatsapp_session_windows` (`(shop_id, phone_sha256)` 24h inbound window tracker)
11. `in_app_notifications` (Admin/Seller/Customer Bell feed, `required_privileges_json`, `is_failure_group`, `(created_at_ms DESC, id DESC)` keyset cursor)
12. `push_subscriptions` (`web-push` VAPID endpoints + `404`/`410` auto-deactivate)
13. `marketplace_message_relays` (`relay_token_sha256`, `buyer_email_sealed`, `seller_email_sealed`, `closes_at_ms`)
14. `notification_digest_schedules` (Admin Daily/Weekly/Monthly/Quarterly KPI digests + `auto_backed_off` on inactivity)

---

## 4. Planned Test Matrix (`rusqlite` Real SQLite — Zero Stub-Only Gaps)

1. **`tests_authority_otp_bot_shield.rs`**: Default `platform_otp_enabled = true` vs `store_email_sending_enabled = false` / `branded_sender_enabled = false` / `inbox_enabled = false`; Merchant `update_merchant_policy` blocked from flipping `PlatformAdmin` switches; Merchant `MerchantByoOnly` self-serve allowed; `EmailDeliveryMode` all 4 modes; per-IP + per-recipient (`15/day`) + per-shop (`platform_otp_daily_cap`) OTP bombing shield + high-bounce auto-pause alert; ephemeral OTP sealed 15-min TTL wiped to `NULL` after completion while `delivery_logs` keeps `[REDACTED]`.
2. **`tests_byo_dlt_wa_custom_bridge.rs`**: Universal `CustomChannelBridge` (Brevo/Google Apps Script webhook / WATI/Interakt JSON payload + SSRF private IP block + HMAC signing); BYO SMS/WA zero-subsidy guard (`0` BYO -> clean Email fallback without crash); India DLT `{#var#}` >30-char rejection + GSM-7 (`160/153`) vs Devanagari Hindi UCS-2 (`70/67`) segments; Meta 24h inbound window vs template requirement + `131026` fallback to Email.
3. **`tests_rules_quiet_unsubscribe.rs`**: Multi-seller `order_group.created` dedup (`1` buyer email + `N` seller alerts); `pre_condition`/`post_condition` stock threshold crossing; `sort_order` + `stop_processing`; `credential_event` blocked from `*` wildcard webhooks; India `22:30 IST` promotional deferral to `09:00 IST` while `OTP`/`order_confirmed` runs `24x7`; RFC 8058 POST-only unsubscribe (`GET` rejected) emitting `NotificationConsentChanged`.
4. **`tests_queue_failover_dlr.rs`**: Medusa `create_notifications` batch partial failure + idempotency return completeness; `Brevo -> Resend -> ZeptoMail` failover + `InMemorySemianBreaker` open/half-open recovery; `429`/`5xx` exponential jitter vs permanent `DailyQuotaExceeded`/`Bounce` immediate quarantine; monotonic `delivery_rank` webhook guard + bounce auto-suppression + Admin Failure Group Bell Alert.
5. **`tests_bell_digests_relay_push.rs`**: In-App Bell Feed `(created_at_ms, id)` keyset cursor + `required_privileges_json` filtering + `seller_feed` isolation; RBAC-filtered Daily/Weekly Digest + inactive user cadence auto-backoff; anonymized `marketplace_message_relays` forwarding even with `inbox_enabled = false`; `web-push` RFC 8291/8292 payload encryption + `410 Gone` cleanup.
