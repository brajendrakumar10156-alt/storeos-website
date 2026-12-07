# StoreOS V2 `subscription` (`storeos-subscription`) Design Specification (Hinglish)

> **Status:** Approved (`2026-12-07` — Option 3 + Tarikh Default & Days Option + RBI 24h Shield Approved)
> **Scope Boundary (Option 3):** Yeh crate sirf **Merchant -> Customer Storefront Recurring Subscriptions** (plans, items/addons, e-mandates, RBI pre-debit alerts, proration, renewals, dunning, billing invoices) handle karega (`MONTH/QUARTER/YEAR` default exact calendar `anchor_day` tarikh par; `DAY/WEEK` fixed day intervals par). **Platform -> Merchant SaaS Plans & Quotas** (`platform_billing`) agle sibling crate mein banega — dono zero code repeat ke saath `storeos-mod-common::billing_math` reuse karenge.

---

## 1. Mission, Non-Goals & Anti-Goals

- **Mission:** Har StoreOS merchant (`shop_id` isolated) bina kisi mehenge third-party subscription app ke recurring physical boxes, refills (Subscribe & Save), memberships, courses, ya installment plans chala sake — exact calendar dates, India RBI 24-hour AutoPay compliance, GST invoices, smart dunning retries, aur buyer self-serve portal ke saath.
- **Order-Decoupled DAG (Non-Goal):** `storeos-subscription` khud `storeos-order` ya `storeos-cart` ko import nahi karega (zero circular Cargo deps). Renewal due hone ya pay hone par `subscription` apni `SubscriptionCycle` + `SubscriptionInvoice` + `PaymentCollection` banayega aur `order_id: Option<OrderId>` + `DomainEvent` emit karega; upstream orchestrator/API order + fulfillment link karega.
- **Anti-Goals (Bilkul Prohibited):**
  - Hardcoded `30d`/`365d` ms calendar drift (`f64`/`f32` math zero!).
  - Plaintext card/UPI/mandate tokens ya client-trusted renewal amounts (`PriceTampered` fail-closed).
  - Unverified webhook mutations ya double-debit race conditions across concurrent Cloudflare Workers.

---

## 2. Acyclic Cargo Graph & Shared Crates

- **Pure Shared Math in `storeos-mod-common::billing_math`:**
  - `storeos-mod-common` mein `chrono` (`default-features = false, features = ["alloc"]`) aur `rust_decimal` (`default-features = false`) add honge (`wasm32`-safe, `Cargo.lock` mein pehle se present).
  - Pure stateless helpers (`advance_billing_period`, `compute_proration_delta`, `compute_dunning_backoff_ms`, `compute_rbi_pre_debit_window`, `compute_india_fy_label`) yahin rahenge taaki `storeos-subscription` aur future `storeos-platform-billing` 100% shared logic reuse karein.
- **`packages/modules/subscription` (`storeos-subscription`) Dependencies:**
  - `storeos-kernel`, `storeos-mod-common`, `storeos-store`, `storeos-currency`, `storeos-customer`, `storeos-payment`, `storeos-tax`, `storeos-notification`, `storeos-locking` (`chrono`, `rust_decimal`, `serde`, `serde_json`, `hmac`, `sha2`, `hex`, `constant_time_eq`, `zeroize`, `strum`, `thiserror`, `futures`, `ulid`). Dev-dep: `rusqlite`.
  - Upstream crates (`store`, `currency`, `customer`, `payment`, `tax`, `notification`, `locking`, `cart`, `order`) mein se koi bhi `subscription` par depend nahi karta — DAG 100% acyclic rahega.

---

## 3. Native Rust & India RBI/GST Upgrades

1. **`chrono` Calendar-Anchor Engine (Zero Date Drift):**
   - `CustomerSubscription` hamesha apna `anchor_day` (`1..=31`), `anchor_month` (`1..=12`), aur merchant timezone offset (`timezone_offset_secs`, default `Asia/Kolkata` `+19800`) yaad rakhega.
   - `31 Jan` ko subscribe kiya customer `Feb` mein `28/29 Feb` par clamp hoga, lekin `Mar` mein wapas `31 Mar` par laut aayega (permanently `28` pe slip nahi hoga). `follow_calendar_months` enable hone par period calendar 1st..month-end align hoga.
2. **Zero-Float Proration & Dry-Run Estimate (`EstimateSubscription`):**
   - Mid-cycle plan upgrade/downgrade ya qty change par exact `i128` bps / `rust_decimal` calculation (`elapsed_secs / period_secs` aur `remaining_secs / period_secs`, half-up minor units).
   - `ProrationBehavior`: `ImmediateChargeOrCredit` (upgrade par delta charge; downgrade par unused balance `credit_balance_minor` mein carry-forward ya refund flag), `NextCycle`, `None`.
   - Charge karne se pehle buyer/admin exact rupee breakdown (`preview_subscription_estimate`) dekh sakta hai.
3. **India RBI e-Mandate 24-Hour Pre-Debit Shield & AFA Fallback:**
   - Default `require_rbi_pre_debit_notice = true`, `pre_debit_lead_hours >= 24` (default `26h` safe margin).
   - Auto-debit (`MIT_AUTOPAY`) cycle pehle `SCHEDULED` -> `PRE_DEBIT_NOTIFIED` (`T - lead_hours`) transition karta hai: exact amount, debit date, masked mandate aur pause/cancel portal hint `OutboxMutation` + `NotificationModuleService::evaluate_event_and_enqueue` se bhejta hai.
   - **AFA Ceiling & Mandate Cap Guard:** Agar charge `auto_debit_afa_limit_minor` (default `15_00_000` paise = ₹15,000) ya mandate `max_amount_minor` se upar ho, ya mandate missing/revoked ho, toh worker blind MIT debit ke bajay cycle ko `AWAITING_CUSTOMER_ACTION` (`CIT_CHECKOUT`) par daal kar payment link / `portal_client_secret` issue karega!
4. **Zero-Plaintext Sealed Mandate Vault + Signed Webhook Dedup:**
   - Gateway mandate token (`provider_mandate_token`) aur provider customer ID `seal_with_tenant_dek` (AES-GCM) se encrypt hokar save honge; unique lookup `compute_otp_digest_hex` / HMAC-SHA256 blind index (`provider_mandate_ref_hmac`) se hoga; UI ko sirf `masked_instrument` (`"rah***@okaxis"` / `"VISA **** 4242"`) dikhega.
   - Incoming billing/payment webhooks `Actor::WebhookVerifier` + `verify_webhook_with_replay_window` + `LinearizableKey::SubscriptionWebhookDedup` (`set_nx_once`) + `subscription_webhook_events` unique constraint se pass honge.
5. **Distributed Sweep Lease & Late-Fire Outage Cap:**
   - `sweep_pre_debit_notices` aur `sweep_due_renewals` `LockCoordinator` par `LinearizableKey::SubscriptionSweepLease { shop_id }` aur per-cycle `SubscriptionCycleCharge` acquire karenge + `UNIQUE(shop_id, subscription_id, cycle_number)` rakhenge -> 2 Workers kabhi double debit nahi kar sakte.
   - Agar cron lamba band rahe, toh `max_late_catchup_cycles` (default `1`) ek sweep mein sirf current/capped cycle process karega taaki customer par ek saath purane saare bills na phat padein.
6. **India GST Recurring Invoice Engine (`SubscriptionInvoice`) & Gapless Sequence:**
   - Har billable cycle par `storeos-tax::engine_gst` ki exact line/GST math (SAC `998314` ya item HSN, `tax_inclusive`, intrastate `CGST == SGST` even split + `round_off_minor` vs interstate `IGST`) chalegi.
   - Atomic `subscription_invoice_counters` table (`(shop_id, fiscal_year)`) OCC increment se gapless numbers (`SUB/26-27/0001`) banayegi. Upstream order banne par `gst_invoice_id` aur `order_id` OCC-safe bind ho sakte hain.

---

## 4. `storeos-kernel` Upgrades

- **`src/types/ids.rs`:** `SubscriptionPlanId`, `SubscriptionPlanItemId`, `SubscriptionMandateId`, `SubscriptionId`, `SubscriptionItemId`, `SubscriptionCycleId`, `SubscriptionInvoiceId`, `SubscriptionEventId`.
- **`src/types/keys.rs`:**
  - `LinearizableKey::SubscriptionSweepLease { shop_id: ShopId }` -> `storeos:v2:subswp:{shop_id}`
  - `LinearizableKey::SubscriptionCycleCharge { shop_id: ShopId, cycle_id: SubscriptionCycleId }` -> `storeos:v2:subchg:{shop_id}:{cycle_id}`
  - `LinearizableKey::SubscriptionWebhookDedup { shop_id: ShopId, provider: String, event_id: String }` -> `storeos:v2:subwhd:{shop_id}:{provider}:{event_id}`
- **`src/rbac.rs`:**
  - `CORE_POLICY_RESOURCES` add: `"subscription_plan"`, `"subscription_mandate"`, `"subscription_cycle"`, `"subscription_invoice"` (`"subscription"` pehle se मौजूद hai).
  - `Actor::PublishableStorefront { customer_id: Some(_), .. }` allowed: `("store_subscription" | "store_subscription_mandate", "read" | "write")`; Guest (`customer_id: None`) sirf `("store_subscription_plan", "read")` dekh sakta hai (`store_subscription` token-verified confirm/estimate ke liye service layer par `portal_client_secret_hmac` check hoga).
  - `Actor::WebhookVerifier` allowed: `("subscription", "write" | "update")`.
- **`src/rbac_filter.rs`:** `SECRET_CREDENTIAL_FIELDS` & `public_hidden_fields` add: `"provider_mandate_token_sealed"`, `"provider_mandate_ref_hmac"`, `"provider_customer_id_sealed"`, `"portal_client_secret_hmac"`, `"customer_ip_hash"`.
- **`src/events.rs` & `events_aggregator.rs`:** `SubscriptionCreated`, `SubscriptionActivated`, `SubscriptionPreDebitDue`, `SubscriptionCyclePaid`, `SubscriptionPaymentFailed`, `SubscriptionPaused`, `SubscriptionResumed`, `SubscriptionPlanSwitched`, `SubscriptionCanceled`, `SubscriptionExpired`, `SubscriptionMandateRevoked`.

---

## 5. D1 / SQLite Schema (`store_db`, Zero SQL FKs)

Sabhi inserts `<= 90` bound params per statement aur `<= 100` statements per atomic batch follow karenge.

1. **`subscription_plans`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, slug TEXT NOT NULL, name TEXT NOT NULL, description TEXT, plan_kind TEXT NOT NULL DEFAULT 'PLAN', is_active INTEGER NOT NULL DEFAULT 1, is_public INTEGER NOT NULL DEFAULT 1`
   - Cadence: `billing_interval TEXT NOT NULL, interval_count INTEGER NOT NULL DEFAULT 1, follow_calendar_months INTEGER NOT NULL DEFAULT 0, anchor_day_policy TEXT NOT NULL DEFAULT 'SUBSCRIPTION_START', custom_anchor_day INTEGER, invoice_timing TEXT NOT NULL DEFAULT 'BEGINNING_OF_PERIOD', days_before_start INTEGER NOT NULL DEFAULT 0, is_prepaid INTEGER NOT NULL DEFAULT 1`
   - Commercials: `currency_code TEXT NOT NULL, base_amount_minor INTEGER NOT NULL, setup_fee_minor INTEGER NOT NULL DEFAULT 0, trial_days INTEGER NOT NULL DEFAULT 0, trial_requires_mandate INTEGER NOT NULL DEFAULT 0, subscribe_discount_bps INTEGER NOT NULL DEFAULT 0, min_cycles INTEGER NOT NULL DEFAULT 0, max_cycles INTEGER, primary_product_id TEXT, primary_variant_id TEXT`
   - Tax: `hsn_sac_code TEXT NOT NULL DEFAULT '998314', is_service INTEGER NOT NULL DEFAULT 1, gst_rate_bps INTEGER NOT NULL DEFAULT 0, tax_inclusive INTEGER NOT NULL DEFAULT 1`
   - Dunning & RBI: `max_dunning_attempts INTEGER NOT NULL DEFAULT 3, grace_period_days INTEGER NOT NULL DEFAULT 7, days_until_due INTEGER NOT NULL DEFAULT 0, cancel_after_grace INTEGER NOT NULL DEFAULT 1, late_fee_bps INTEGER NOT NULL DEFAULT 0, require_rbi_pre_debit_notice INTEGER NOT NULL DEFAULT 1, pre_debit_lead_hours INTEGER NOT NULL DEFAULT 26, auto_debit_afa_limit_minor INTEGER NOT NULL DEFAULT 1500000, max_late_catchup_cycles INTEGER NOT NULL DEFAULT 1, pause_max_days INTEGER NOT NULL DEFAULT 90, allow_buyer_pause INTEGER NOT NULL DEFAULT 1, allow_buyer_skip INTEGER NOT NULL DEFAULT 1, allow_buyer_plan_switch INTEGER NOT NULL DEFAULT 1`
   - Meta/OCC: `metadata_json TEXT NOT NULL DEFAULT '{}', version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, deleted_at_ms INTEGER`
   - Indexes: `UNIQUE(shop_id, slug) WHERE deleted_at_ms IS NULL`, `INDEX(shop_id, is_active, plan_kind, deleted_at_ms)`.

2. **`subscription_plan_items`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, plan_id TEXT NOT NULL, item_kind TEXT NOT NULL, product_id TEXT, variant_id TEXT, title TEXT NOT NULL, hsn_sac_code TEXT NOT NULL DEFAULT '998314', is_service INTEGER NOT NULL DEFAULT 1, unit_amount_minor INTEGER NOT NULL, default_qty INTEGER NOT NULL DEFAULT 1, is_qty_mutable INTEGER NOT NULL DEFAULT 0, min_qty INTEGER NOT NULL DEFAULT 1, max_qty INTEGER NOT NULL DEFAULT 100, gst_rate_bps INTEGER NOT NULL DEFAULT 0, sort_order INTEGER NOT NULL DEFAULT 0, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL`
   - Index: `INDEX(shop_id, plan_id, sort_order)`.

3. **`subscription_mandates`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, customer_id TEXT NOT NULL, provider_id TEXT NOT NULL, mandate_kind TEXT NOT NULL, usage_mode TEXT NOT NULL DEFAULT 'MULTI_USE', status TEXT NOT NULL DEFAULT 'PENDING_AUTH', provider_mandate_ref_hmac TEXT, provider_mandate_token_sealed TEXT, provider_customer_id_sealed TEXT, masked_instrument TEXT NOT NULL, currency_code TEXT NOT NULL, max_amount_minor INTEGER NOT NULL, total_debited_minor INTEGER NOT NULL DEFAULT 0, debit_count INTEGER NOT NULL DEFAULT 0, frequency_hint TEXT NOT NULL DEFAULT 'AS_PRESENTED', starts_at_ms INTEGER NOT NULL, valid_until_ms INTEGER, customer_accepted_at_ms INTEGER, customer_ip_hash TEXT, revoked_at_ms INTEGER, revoke_reason TEXT, last_debited_at_ms INTEGER, metadata_json TEXT NOT NULL DEFAULT '{}', version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL`
   - Indexes: `UNIQUE(shop_id, provider_id, provider_mandate_ref_hmac) WHERE provider_mandate_ref_hmac IS NOT NULL`, `INDEX(shop_id, customer_id, status)`.

4. **`customer_subscriptions`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, customer_id TEXT NOT NULL, plan_id TEXT NOT NULL, mandate_id TEXT, merchant_reference_id TEXT, status TEXT NOT NULL, timezone TEXT NOT NULL DEFAULT 'Asia/Kolkata', timezone_offset_secs INTEGER NOT NULL DEFAULT 19800, anchor_day INTEGER NOT NULL, anchor_month INTEGER NOT NULL, started_at_ms INTEGER NOT NULL, trial_starts_at_ms INTEGER, trial_ends_at_ms INTEGER, current_period_start_ms INTEGER NOT NULL, current_period_end_ms INTEGER NOT NULL, next_billing_at_ms INTEGER NOT NULL, pre_debit_notify_at_ms INTEGER, last_billed_at_ms INTEGER, pause_scheduled_at_ms INTEGER, paused_at_ms INTEGER, pause_expires_at_ms INTEGER, cancel_at_period_end INTEGER NOT NULL DEFAULT 0, cancel_scheduled_at_ms INTEGER, canceled_at_ms INTEGER, cancel_reason TEXT, completed_cycles INTEGER NOT NULL DEFAULT 0, skipped_cycles INTEGER NOT NULL DEFAULT 0, currency_code TEXT NOT NULL, recurring_subtotal_minor INTEGER NOT NULL, discount_bps INTEGER NOT NULL DEFAULT 0, discount_minor INTEGER NOT NULL DEFAULT 0, credit_balance_minor INTEGER NOT NULL DEFAULT 0, tax_inclusive INTEGER NOT NULL DEFAULT 1, seller_state_code TEXT NOT NULL DEFAULT '27', buyer_state_code TEXT NOT NULL DEFAULT '27', buyer_gstin TEXT, dunning_attempt INTEGER NOT NULL DEFAULT 0, max_dunning_attempts INTEGER NOT NULL DEFAULT 3, past_due_since_ms INTEGER, grace_ends_at_ms INTEGER, next_retry_at_ms INTEGER, last_error_code TEXT, last_error_message TEXT, portal_client_secret_hmac TEXT, portal_secret_expires_at_ms INTEGER, metadata_json TEXT NOT NULL DEFAULT '{}', version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, deleted_at_ms INTEGER`
   - Indexes: `UNIQUE(shop_id, merchant_reference_id) WHERE merchant_reference_id IS NOT NULL AND deleted_at_ms IS NULL`, `INDEX(shop_id, customer_id, status, created_at_ms)`, `INDEX(shop_id, status, next_billing_at_ms)`, `INDEX(shop_id, status, pre_debit_notify_at_ms)`.

5. **`customer_subscription_items`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, subscription_id TEXT NOT NULL, plan_item_id TEXT, item_kind TEXT NOT NULL, product_id TEXT, variant_id TEXT, title TEXT NOT NULL, hsn_sac_code TEXT NOT NULL DEFAULT '998314', is_service INTEGER NOT NULL DEFAULT 1, qty INTEGER NOT NULL, unit_amount_minor INTEGER NOT NULL, gst_rate_bps INTEGER NOT NULL DEFAULT 0, is_active INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL`
   - Index: `INDEX(shop_id, subscription_id, is_active)`.

6. **`subscription_cycles`:**
   - `id TEXT PK, shop_id TEXT NOT NULL, subscription_id TEXT NOT NULL, cycle_number INTEGER NOT NULL, cycle_kind TEXT NOT NULL, idempotency_key TEXT NOT NULL, status TEXT NOT NULL, period_start_ms INTEGER NOT NULL, period_end_ms INTEGER NOT NULL, due_at_ms INTEGER NOT NULL, pre_debit_notified_at_ms INTEGER, pre_debit_notification_id TEXT, charge_mode TEXT NOT NULL, fallback_cit_reason TEXT, currency_code TEXT NOT NULL, subtotal_minor INTEGER NOT NULL, discount_minor INTEGER NOT NULL DEFAULT 0, proration_credit_applied_minor INTEGER NOT NULL DEFAULT 0, late_fee_minor INTEGER NOT NULL DEFAULT 0, taxable_minor INTEGER NOT NULL, cgst_minor INTEGER NOT NULL DEFAULT 0, sgst_minor INTEGER NOT NULL DEFAULT 0, igst_minor INTEGER NOT NULL DEFAULT 0, cess_minor INTEGER NOT NULL DEFAULT 0, round_off_minor INTEGER NOT NULL DEFAULT 0, total_due_minor INTEGER NOT NULL, amount_paid_minor INTEGER NOT NULL DEFAULT 0, credit_generated_minor INTEGER NOT NULL DEFAULT 0, payment_collection_id TEXT, payment_session_id TEXT, payment_id TEXT, provider_payment_ref TEXT, external_invoice_id TEXT, order_id TEXT, gst_invoice_id TEXT, attempt_count INTEGER NOT NULL DEFAULT 0, next_retry_at_ms INTEGER, last_error_code TEXT, last_error_message TEXT, paid_at_ms INTEGER, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL`
   - Indexes: `UNIQUE(shop_id, subscription_id, cycle_number)`, `UNIQUE(shop_id, idempotency_key)`, `INDEX(shop_id, status, next_retry_at_ms)`, `INDEX(shop_id, external_invoice_id)`.

7. **`subscription_invoices` & `subscription_invoice_counters`:**
   - `subscription_invoice_counters`: `id TEXT PK, shop_id TEXT NOT NULL, fiscal_year TEXT NOT NULL, prefix TEXT NOT NULL DEFAULT 'SUB', next_seq INTEGER NOT NULL DEFAULT 1, version INTEGER NOT NULL DEFAULT 1, updated_at_ms INTEGER NOT NULL`, `UNIQUE(shop_id, fiscal_year, prefix)`.
   - `subscription_invoices`: `id TEXT PK, shop_id TEXT NOT NULL, subscription_id TEXT NOT NULL, cycle_id TEXT NOT NULL, invoice_number TEXT NOT NULL, status TEXT NOT NULL, issued_at_ms INTEGER NOT NULL, due_at_ms INTEGER NOT NULL, paid_at_ms INTEGER, currency_code TEXT NOT NULL, supply_type TEXT NOT NULL, seller_state_code TEXT NOT NULL, buyer_state_code TEXT NOT NULL, seller_gstin TEXT, buyer_gstin TEXT, lines_json TEXT NOT NULL, hsn_summary_json TEXT NOT NULL, taxable_minor INTEGER NOT NULL, cgst_minor INTEGER NOT NULL, sgst_minor INTEGER NOT NULL, igst_minor INTEGER NOT NULL, cess_minor INTEGER NOT NULL, round_off_minor INTEGER NOT NULL, late_fee_minor INTEGER NOT NULL, total_minor INTEGER NOT NULL, outstanding_minor INTEGER NOT NULL, credit_note_total_minor INTEGER NOT NULL DEFAULT 0, order_id TEXT, gst_invoice_id TEXT, version INTEGER NOT NULL DEFAULT 1, created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL` (`UNIQUE(shop_id, cycle_id)`, `UNIQUE(shop_id, invoice_number)`).

8. **`subscription_events` & `subscription_webhook_events`:**
   - `subscription_events`: `id TEXT PK, shop_id TEXT NOT NULL, subscription_id TEXT NOT NULL, cycle_id TEXT, event_kind TEXT NOT NULL, actor_label TEXT NOT NULL, summary TEXT NOT NULL, payload_json TEXT NOT NULL DEFAULT '{}', created_at_ms INTEGER NOT NULL`.
   - `subscription_webhook_events`: `id TEXT PK, shop_id TEXT NOT NULL, provider_id TEXT NOT NULL, external_event_id_hash TEXT NOT NULL, event_kind TEXT NOT NULL, subscription_id TEXT, cycle_id TEXT, processed_at_ms INTEGER NOT NULL` (`UNIQUE(shop_id, provider_id, external_event_id_hash)`).

---

## 6. State Machines, Billing Timing Matrix & Security Invariants

1. **Exhaustive `SubscriptionStatus` & `CycleStatus` FSMs:**
   - `SubscriptionStatus`:
     - `Incomplete -> Active | Canceled | Expired`
     - `Trialing -> Active | Paused | PastDue | Canceled | Expired`
     - `Active -> Paused | PastDue | Canceled | Expired | Completed`
     - `Paused -> Active | Canceled | Expired`
     - `PastDue -> Active | Unpaid | Canceled | Expired`
     - `Unpaid -> Active | Canceled | Expired`
     - Terminal: `Canceled | Expired | Completed` (Sirf `restart_subscription` hi `Canceled | Expired` ko naye period + clean dunning counter ke saath `Active` ya `Incomplete` kar sakta hai).
   - `CycleStatus`:
     - `Scheduled -> PreDebitNotified | AwaitingCustomerAction | ChargingMit | PaymentPending | Paid | Skipped | Voided`
     - `PreDebitNotified -> AwaitingCustomerAction | ChargingMit | PaymentPending | Skipped | Voided`
     - `AwaitingCustomerAction | ChargingMit | PaymentPending -> Paid | Retrying | Failed | Voided`
     - `Retrying -> ChargingMit | AwaitingCustomerAction | Paid | Failed | Voided`
2. **Trial, Setup Fee & Invoice Timing Rules (Builder-Settled Defaults):**
   - **Customer & Store Validation (No PII Key Required):** `subscribe_customer` sirf `stores` (`operational_status != 'SUSPENDED'`, `deleted_at_ms IS NULL`, timezone) aur `customers` (`status == 'ACTIVE'`, `deleted_at_ms IS NULL`, `gst_category`) verify karega taaki automated MIT sweep mein decryption keys (`CustomerPiiKeys`) ki zaroorat na pade.
   - **`trial_days > 0`:** Subscription `Trialing` shuru hota hai (`trial_ends_at_ms = next_billing_at_ms`). Agar `trial_requires_mandate == true` aur active mandate missing ho, toh `Incomplete` (or `MISSING_MANDATE_FOR_TRIAL` fail-closed). Agar `setup_fee_minor > 0`, toh immediate Cycle `0` (`INITIAL`) setup fee invoice banta hai.
   - **`trial_days == 0` & `is_prepaid == true`:** Without immediate CIT payment proof (`payment_id` ya verified checkout), subscription `Incomplete` rehta hai aur `Cycle 1` (`AwaitingCustomerAction` + 15-min `portal_client_secret`) banata hai; payment confirm/webhook par `Active` banta hai (`Completed` check jab `completed_cycles >= max_cycles`).
   - **Invoice Generation Timing & Scheduled Stop/Pause Order:** `BeginningOfPeriod` -> cycle start par; `DaysBeforeStart` -> `period_end - days_before_start`; `EndOfPeriod` (postpaid) -> period end par, `due_at_ms = period_end + days_until_due * DAY_MS`. `sweep_due_renewals` charge attempt se PEHLE `cancel_at_period_end` / `cancel_scheduled_at_ms` aur `pause_scheduled_at_ms` / `pause_expires_at_ms` evaluate karega taaki end-of-term cancel/pause par galti se naya bill na kate.
   - **Credit Balance & Proration:** Upgrade (`new > unused`) immediate `CycleKind::ProrationDelta` charge/checkout banata hai; Downgrade (`unused > new`) extra balance `credit_balance_minor` par credit karta hai. Agle renewal par `proration_credit_applied_minor` minus hokar `net_due == 0` ho toh cycle `ChargeMode::CreditSettled` par auto-`PAID` ho jaata hai.
   - **Non-GST Seller Fallback:** Agar `gst_rate_bps == 0` ya active `tax_gstin_profiles` row na ho, toh valid `0`-GST Bill of Supply invoice banega (`storeos-tax::engine_calc` integer rounding ke saath; upstream order bind par `gst_invoice_id` attach ho sakega).
3. **Customer Self-Serve Portal, IDOR & Crypto Vault:**
   - `PublishableStorefront { customer_id: Some(me) }` sirf apni subscriptions/mandates dekh ya mutate kar sakta hai (mismatch => `403 Forbidden`); min-cycle lock-in (`completed_cycles < min_cycles`) hone par buyer self-cancel block hoga jab tak merchant override na kare; `allow_buyer_pause`/`allow_buyer_skip`/`allow_buyer_plan_switch` per-plan enforce honge.
   - `SubscriptionCryptoKeys { master_seal_key: SecretString, hmac_index_key: SecretString }`: `portal_client_secret` aur mandate token `seal_with_tenant_dek` / HMAC-SHA256 (`constant_time_eq` check, 15-min TTL) se protected rahenge.
4. **Mandate Validation Before Debit & Dunning Escalation:**
   - MIT debit ke liye active mandate (`status == ACTIVE`), same `currency_code`, `valid_until_ms > now_ms`, `charge <= max_amount_minor`, `charge <= auto_debit_afa_limit_minor` (default ₹15,000), aur `now_ms >= pre_debit_notified_at_ms + pre_debit_lead_hours` (min `24h` when RBI enabled) zaroori hain; koi bhi check fail hone par cycle MIT fail karne ke bajay `AwaitingCustomerAction` (`CIT_CHECKOUT`) par fallback hota hai.
   - Payment failure -> `dunning_attempt += 1`, backoff `1d -> 2d -> 4d -> 7d` (`billing_math::compute_dunning_backoff_ms`); `grace_ends_at_ms` ya `max_dunning_attempts` cross hone par `cancel_after_grace` ke mutabik `Expired` ya `Unpaid` mark hoga.
5. **12-Month Billing Heatmap (`get_billing_schedule_preview`):**
   - Issued invoices (`paid | overdue | unpaid | credited`) + projected next `12` upcoming calendar periods (`planned | paused | cancel_scheduled`) return karega.

---

## 7. Public `SubscriptionService` Surface & File Layout (`<= 450` Lines/File)

- **Public Service Methods (`SubscriptionService`):**
  - Plans & Items: `apply_migrations`, `create_plan`, `update_plan`, `get_plan`, `list_plans`, `upsert_plan_item`, `remove_plan_item`
  - Mandates Vault: `register_or_confirm_mandate`, `list_customer_mandates`, `revoke_mandate`
  - Subscriptions Lifecycle: `subscribe_customer`, `confirm_initial_checkout`, `get_subscription`, `list_subscriptions`, `update_subscription_items`, `pause_subscription`, `resume_subscription`, `skip_next_cycle`, `cancel_subscription`, `restart_subscription`
  - Proration & Estimates: `preview_subscription_estimate`, `switch_subscription_plan`, `get_billing_schedule_preview`
  - Billing Sweep & Reconciliation: `sweep_pre_debit_notices`, `sweep_due_renewals`, `record_renewal_outcome`, `list_subscription_cycles`, `list_subscription_invoices`, `attach_order_and_gst_invoice`, `process_signed_webhook`
- **`storeos-kernel` Updates:** `types/ids.rs`, `types/keys.rs`, `rbac.rs`, `rbac_filter.rs`, `events.rs`, `events_aggregator.rs`, tests.
- **`storeos-mod-common` Additions:** `billing_math.rs` (+ unit tests), `links_registry.rs` edges, `Cargo.toml`, `lib.rs`.
- **`packages/modules/subscription/src/` (`0` `mod.rs`, `#![forbid(unsafe_code)]`, max 450 lines/file):**
  - `lib.rs`, `migrations.rs`, `models.rs`, `models_ops.rs`, `inputs.rs`, `validators.rs`, `decoders.rs`, `repository.rs`, `repository_cycles.rs`, `engine_tax_invoice.rs`, `engine_schedule.rs`, `service.rs`, `service_plans_mandates.rs`, `service_lifecycle.rs`, `service_billing_sweep.rs`, `webhooks.rs`
  - Real `rusqlite` tests (`test_sqlite.rs`, `tests_plans_calendar_proration.rs`, `tests_rbi_mandate_dunning.rs`, `tests_security_webhooks_race.rs` with `RaceSqlStore`).
