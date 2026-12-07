# StoreOS V2 `gift_card` + `loyalty` (`storeos-gift-card` & `storeos-loyalty`) Design Specification (Hinglish)

> **Status:** Builder-Checked & Updated (`2026-12-06`, Pending Final User Green Light) — Stage-1 20-Repo Pre-Read (`StoreOS V1`, `Medusa`, `Mercur`, `Saleor`, `Solidus`, `Spree`, `Odoo`, `ERPNext`, `Shopware`, `Vendure`, `OroCommerce`, `EverShop`, `Hyperswitch`, `Kong`, `APISIX`), existing `storeos-v2` contracts (`kernel`, `customer`, `cart`, `order`, `tax`, `notification`), aur fresh Builder Check Reviewer ke 8 settlements incorporate karne ke baad.

---

## 1. Mission & Multi-Tenant Architecture (`Approach A`: 2 Clean Sibling Crates)

Har StoreOS merchant apni dukan/brand (`shop_id` isolated) ke liye custom branded **Gift Cards**, **Custom Gift Designs**, **Bulk Corporate Vouchers**, **Apple/Google Wallet Pass manifests**, aur **VIP Loyalty Programs / Tiers / Points** khud setup aur chala sake — bina kisi paid third-party plugin ke.

- **Approach Selected (2 Focused Crates):**
  1. `packages/modules/gift_card` (`storeos-gift-card`) — Financial stored-value gift card engine (code + optional PIN, balances, holds, expiry, SPV/MPV GST metadata, original-card refund, scheduled delivery payloads).
  2. `packages/modules/loyalty` (`storeos-loyalty`) — Engagement points & VIP tier engine (earn/burn rules, fixed-point `bps` tier multipliers, FIFO expiring point lots, cancel/return clawbacks, reward redemptions).
- **Kyon Alag Crates (Rejected Alternatives):**
  - *Unified single crate rejected:* Stored-value financial liability + India CGST SPV/MPV accounting ko marketing loyalty points se milane par bundle size (`wasm32`) badhta hai aur dono domains ki lifecycle mix hoti hai.
  - *Pure `store_credit_accounts` wrapper rejected:* Medusa jaisa gift-card = wallet hack guest buyers ke refunds todta hai aur card-level PIN/disable/expiry control nahi deta.
- **Global Rust & Cloudflare Laws:** `#![forbid(unsafe_code)]`, `wasm32-unknown-unknown` portable, zero `f32`/`f64` (sirf `i64`/`i128` minor units aur `bps` / `rust_decimal`), zero `mod.rs`, sabhi `.rs` files `<= 450` lines, zero prod `.unwrap()/expect()/panic!/slice[i]`, zero SQL `FOREIGN KEY` constraints (`<= 90` params/stmt, `<= 100` stmts/batch).

---

## 2. Exact Boundary & Zero Duplication vs Existing `storeos-v2` Crates

1. **`storeos-customer` (`store_credit_accounts` + `customers.loyalty_*`):**
   - `store_credit_accounts` aur `store_credit_transactions` (`Allocate | Authorize | Capture | Release | Credit | Debit | Expire`) **reused** honge — duplicate wallet table nahi banegi.
   - Customer apna Gift Card apne logged-in `StoreCredit` wallet mein convert/claim kar sakega (via explicit caller/flow calling `storeos-gift-card` claim debit + `storeos-customer::adjust_store_credit`, ya loyalty reward `STORE_CREDIT_CONVERT`).
   - `customers.loyalty_tier` aur `customers.loyalty_points` cache columns ke liye `storeos-loyalty` canonical ledger hoga; Har earn/burn/tier-change/guest-merge ke saath `customers.{loyalty_tier, loyalty_points}` atomically ya domain-event/flow hook se sync rahega (`customer_merge` mein loyalty accounts + lots merge honge; DPDP export/erasure PII scrub karega).
2. **`storeos-cart` & `storeos-order` (`CreditLineKind` + `OrderCreditLineKind`):**
   - Dono crates pehle se `GiftCard | StoreCredit | LoyaltyPoints` post-tax tender lines (`cart_credit_lines`, `order_credit_lines`, multi-seller `allocate_credit_lines`) rakhte hain.
   - `storeos-cart::apply_credit_line` aur `order_credit_lines` ke saath clean provider/verifier trait ya two-phase hold ID (`reference_id` = `gift_card_hold_id` / `loyalty_hold_id`, `cart_credit_lines.reference_id`) judega taaki hold -> capture -> release -> original-card refund loop-free (no circular Cargo dependencies between `cart`/`order`/`gift_card`/`loyalty`) chale via shared trait or `storeos-kernel` IDs.
   - **Refund Invariant:** Gift Card se paid item return hone par refund **wapas usi original `GiftCard`** par jaayega (guest buyer safe); COD `CodRefundMode::StoreWalletOnly` rule sirf cash COD orders par laagu rahega.
3. **`storeos-tax` (India GST SPV vs MPV — CGST Sec 12(4) & 13(4)):**
   - Existing `TaxableLineInput.is_giftcard: bool` ko enrich karke explicit `VoucherKind::{Mpv, Spv}` support add hoga:
     - **MPV (Multi-Purpose Voucher — Default General Card):** Purchase par `0` GST; redemption par full GST product invoice par lagta hai (`GiftCard`/`LoyaltyPoints` post-tax tender hai, `taxable_minor` kam nahi karta).
     - **SPV (Single-Purpose Voucher):** Specific HSN/SAC + tax rate purchase par hi pata hota hai -> GST card purchase par hi charge hota hai (CGST+SGST equal / IGST per PoS); SPV redeem karte waqt order line par dubara GST nahi lagta (`spv_pretaxed_minor` offset).
4. **`storeos-kernel` Upgrades:**
   - `types/ids.rs`: `GiftCardId`, `GiftCardDesignId`, `GiftCardBatchId`, `GiftCardHoldId`, `GiftCardTxId`, `LoyaltyProgramId`, `LoyaltyTierId`, `LoyaltyRuleId`, `LoyaltyRewardId`, `LoyaltyAccountId`, `LoyaltyLotId`, `LoyaltyHoldId`, `LoyaltyTxId`.
   - `rbac.rs` & `rbac_filter.rs`: Resources `"gift_card"`, `"gift_card_batch"`, `"gift_card_design"`, `"loyalty_program"`, `"loyalty_account"`, `"loyalty_rule"`, `"loyalty_reward"`; customer self-service permissions `"store_gift_card"` (lookup/apply/claim) & `"store_loyalty"` (read/hold/redeem own); redact `"pin_hash"`, `"pin_hmac"`, `"code_hmac"`, `"assigned_email_hmac"`, `"recipient_contact_sealed"`.
   - `events.rs`: `DomainEvent` variants for `GiftCardIssued`, `GiftCardRedeemed`, `GiftCardRefunded`, `GiftCardDeactivated`, `LoyaltyPointsAwarded`, `LoyaltyPointsRedeemed`, `LoyaltyTierChanged`.
5. **`storeos-notification` Integration:**
   - Scheduled gift card delivery (`scheduled_send_at_ms`) aur loyalty tier/milestone alerts `OutboxMutation` / `NotificationEventEnvelope` emit karenge (card code `ephemeral_secrets_flag = true` ke saath bhejkar notification logs mein `[REDACTED]` rakha jaayega).

---

## 3. `storeos-gift-card` Specification (`store_db`)

### A. Tables (Zero SQL FKs)
1. **`gift_card_policies`** (`shop_id PK`): `default_code_prefix`, `default_expiry_days` (`Option<i64>`), `require_pin_by_default`, `max_cards_per_checkout` (`DEFAULT 5`), `hold_ttl_secs` (`DEFAULT 900`), `allow_wallet_conversion`, `max_failed_pin_attempts` (`DEFAULT 5`), `lockout_base_secs` (`DEFAULT 60`), `wallet_pass_brand_json`, `version`, `updated_at_ms`.
2. **`gift_card_designs`**: `id`, `shop_id`, `name`, `occasion_tag`, `banner_image_url` (SSRF HTTPS checked), `background_hex`, `foreground_hex`, `accent_hex`, `layout_json`, `is_active`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
3. **`gift_card_batches`**: `id`, `shop_id`, `idempotency_key` (`UNIQUE(shop_id, idempotency_key)`), `prefix`, `code_length` (`12..=24`), `quantity` (`1..=5000`), `generated_count`, `currency_code`, `initial_minor`, `voucher_kind` (`'MPV'|'SPV'`), `spv_hsn_sac`, `spv_gst_rate_bps`, `design_id`, `expires_at_ms`, `status` (`'PENDING'|'COMPLETED'|'FAILED'`), `created_at_ms`, `updated_at_ms`.
4. **`gift_cards`**:
   - `id`, `shop_id`, `batch_id`, `code_hmac TEXT NOT NULL` (`UNIQUE(shop_id, code_hmac)` — Crockford Base32 `getrandom`, min 80-bit entropy, tenant-scoped HMAC-SHA256), `code_masked`, `last4`
   - `pin_hash_phc TEXT` (optional `Argon2idEdge`/salted HMAC PHC hash), `pin_required INTEGER NOT NULL DEFAULT 0`
   - `currency_code`, `initial_minor`, `balance_minor`, `authorized_minor` (`>= 0`, `D1_MAX_SAFE_INT` safe)
   - `voucher_kind` (`'MPV'|'SPV'`), `spv_tax_paid_minor`, `spv_hsn_sac`
   - `source_order_id`, `source_line_item_id`, `design_id`, `recipient_name`, `recipient_contact_sealed`, `gift_message`, `scheduled_send_at_ms`, `delivery_dispatched_at_ms`
   - `assigned_customer_id`, `assigned_email_hmac` (optional owner lock; user delete par card deactivate hote waqt `assigned_email_hmac` preserve rahega!)
   - `qr_payload`, `wallet_pass_manifest_json` (Apple `.pkpass` & Google Wallet JSON manifest — raw code kabhi manifest mein store nahi hoga!)
   - `status` (`'ACTIVE'|'DEPLETED'|'EXPIRED'|'FROZEN'|'DISABLED'|'VOIDED'`), `expires_at_ms`, `failed_attempts`, `locked_until_ms`, `last_used_on_ms`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
5. **`gift_card_holds`**: `id`, `shop_id`, `card_id`, `idempotency_key` (`UNIQUE(shop_id, idempotency_key)`), `holder_type` (`'CART'|'ORDER'`), `holder_id`, `amount_minor`, `status` (`'HELD'|'CAPTURED'|'RELEASED'|'EXPIRED'`), `expires_at_ms`, `version`, `created_at_ms`, `updated_at_ms`.
6. **`gift_card_transactions`**: `id`, `shop_id`, `card_id`, `idempotency_key` (`UNIQUE(shop_id, idempotency_key)`), `tx_kind` (`'ISSUE'|'AUTHORIZE'|'CAPTURE'|'RELEASE'|'REFUND'|'CONVERT_TO_WALLET'|'ADJUST'|'EXPIRE'|'DEACTIVATE'|'VOID'`), `amount_minor`, `balance_after_minor`, `hold_id`, `reference_type`, `reference_id`, `note`, `actor_id`, `created_at_ms`.

### B. Gift Card Security, Hold Stealing & Refund Workflows
- **Zero-Plaintext Code & Timing-Safe Check:** Issue karte waqt raw code caller ko **sirf ek baar** return + outbox delivery ke liye diya jaata hai; DB mein sirf `code_hmac` + `last4` + `code_masked` bachta hai. Miss hone par bhi dummy constant-time hash verify chalega + `NegativeAuthCache` & `InMemoryLeakyBucket` IP/cart throttle hoga + uniform error `INVALID_GIFT_CARD_OR_PIN` milega.
- **Two-Phase Cart Hold + Auto-Release:** `authorize_gift_card_hold` pehle expired ya stale incomplete-cart holds (`holder_type = 'CART'` & `expires_at_ms <= now_ms` ya explicitly overridden `release_stale_cart_holds = true`) atomically release karta hai taaki abandoned carts balance na phasaayen, phir OCC `WHERE balance_minor - authorized_minor >= ? AND version = ?` se hold lagata hai.
- **Refund & Order Voiding:**
  - Purchased gift card line cancel/refund hone par unused card permanently `VOIDED` hota hai (agar partially spent ho chuka ho to configurable fail-closed `GIFT_CARD_PARTIALLY_USED`).
  - Order paid via gift card refund hone par `refund_to_gift_card` amount `<= captured_minor - refunded_minor` wapas original card `balance_minor` par jodta hai (agar card `DEPLETED` ya `EXPIRED` ho chuka tha aur `reactivate_expired_on_refund = true` ho to re-activate/extend karta hai, warna policy error).
- **Bulk Issuance & Scheduled Delivery:** `create_gift_card_batch` entropy check `possibilities / 2 >= quantity` enforce karta hai aur `<= 90` params chunking se D1-safe inserts karta hai. `sweep_scheduled_deliveries` & `sweep_expired_cards` bounded (`LIMIT 100`) batch jobs honge.

---

## 4. `storeos-loyalty` Specification (`store_db`)

### A. Tables (Zero SQL FKs)
1. **`loyalty_programs`**: `id`, `shop_id`, `name`, `points_label` (e.g. `"Coins"`), `is_active`, `earn_points_per_unit`, `spend_unit_minor`, `min_order_minor`, `redemption_value_per_point_minor`, `min_redeem_points`, `max_redeem_bps`, `exclude_tax`, `exclude_shipping`, `exclude_giftcard_purchase`, `exclude_credit_tender`, `point_expiry_days` (`Option<i64>`), `clawback_policy` (`'ALLOW_NEGATIVE_DEBT'|'BLOCK_CANCEL_IF_SPENT'`), `tier_eval_window_days` (`Option<i64>` — lifetime vs rolling), `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
2. **`loyalty_tiers`**: `id`, `shop_id`, `program_id`, `slug`, `name`, `rank`, `min_spend_minor` (`0` mandatory for lowest tier), `earn_multiplier_bps` (`10000` = 1.0x), `extra_perks_json`, `badge_color`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
3. **`loyalty_rules`**: `id`, `shop_id`, `program_id`, `rule_kind` (`'ORDER_EARN'|'EVENT_BONUS'|'CATEGORY_MULTIPLIER'|'MILESTONE'`), `event_name`, `conditions_json`, `bonus_points`, `multiplier_bps`, `max_points_cap`, `starts_at_ms`, `ends_at_ms`, `once_per_customer`, `is_active`, `priority`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
4. **`loyalty_rewards`**: `id`, `shop_id`, `program_id`, `reward_kind` (`'CHECKOUT_CREDIT'|'COUPON_DISCOUNT'|'STORE_CREDIT_CONVERT'|'FREE_SHIPPING'`), `title`, `points_cost`, `reward_value_minor`, `discount_bps`, `discount_cap_minor`, `min_tier_rank`, `stock_remaining`, `is_active`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`.
5. **`loyalty_accounts`**: `id`, `shop_id`, `program_id`, `customer_id` (`UNIQUE(shop_id, program_id, customer_id)`), `points_balance` (`INTEGER`), `held_points` (`INTEGER`), `debt_points` (`INTEGER`), `lifetime_earned`, `lifetime_redeemed`, `lifetime_spend_minor`, `current_tier_id`, `current_tier_slug`, `version`, `created_at_ms`, `updated_at_ms`.
6. **`loyalty_points_lots`**: `id`, `shop_id`, `account_id`, `program_id`, `source_type` (`'ORDER'|'RULE'|'REFUND_RESTORE'|'ADMIN'|'MERGE'`), `source_id`, `points_issued`, `points_remaining`, `expires_at_ms`, `created_at_ms`.
7. **`loyalty_holds`**: `id`, `shop_id`, `account_id`, `idempotency_key` (`UNIQUE(shop_id, idempotency_key)`), `holder_type`, `holder_id`, `points_held`, `value_minor`, `status` (`'HELD'|'CAPTURED'|'RELEASED'|'EXPIRED'`), `expires_at_ms`, `version`, `created_at_ms`, `updated_at_ms`.
8. **`loyalty_transactions`**: `id`, `shop_id`, `account_id`, `idempotency_key` (`UNIQUE(shop_id, idempotency_key)`), `tx_kind` (`'EARN'|'HOLD'|'CAPTURE'|'RELEASE'|'REDEEM_REWARD'|'EXPIRE'|'CLAWBACK'|'DEBT_SETTLE'|'ADJUST'|'MERGE'`), `points_delta`, `balance_after`, `lot_id`, `hold_id`, `reference_type`, `reference_id`, `note`, `created_at_ms`.

### B. Loyalty Math, FIFO Draw, Tiers & Clawbacks
- **Earn Formula (Zero Float):**
  - `eligible_minor` strips tax/shipping/giftcard-purchase/paid-by-credit-tender per program toggles (`net_eligible = (order_subtotal - excluded).max(0)`).
  - `base_points = (eligible_minor as i128 * earn_points_per_unit as i128) / spend_unit_minor as i128`.
  - Tier multiplier applies cleanly via integer bps rounding: `(base_points * earn_multiplier_bps as i128) / 10_000`.
  - Agar customer ka purana `debt_points > 0` ho, to naya award pehle debt settle karta hai aur bacha hua positive balance `loyalty_points_lots` mein jaata hai!
- **FIFO Burn (`authorize_loyalty_hold` -> `capture_loyalty_hold`):**
  - `available = (points_balance - held_points - debt_points).max(0)`.
  - Capture ke waqt earliest-expiring unexpired lots (`ORDER BY CASE WHEN expires_at_ms IS NULL THEN 1 ELSE 0 END ASC, expires_at_ms ASC, created_at_ms ASC, id ASC`) se points deduct hote hain + `loyalty_transactions` mein exact lot trace banta hai.
- **Order Cancel / Return Clawback:**
  - `ALLOW_NEGATIVE_DEBT` *(Default)*: Order ke redeemed points positive restoration lot banate hain **aur** order ke earned points revoke kiye jaate hain — pehle unspent `source_id = order_id` lots reduce hote hain, aur agar points pehle hi kharch ho chuke hon to excess `debt_points` + negative `points_balance` record hota hai jo future orders ke earn se cover hoga.
  - `BLOCK_CANCEL_IF_SPENT` *(Configurable strict ERPNext mode)*: Agar `source_id = order_id` lot mein `points_remaining < points_to_clawback` ho to cancellation/return reject hota hai (`LOYALTY_POINTS_ALREADY_REDEEMED`).

---

## 5. Planned Verification Suites (`rusqlite` Real SQLite + `wasm32`)

1. **`storeos-gift-card` (`tests_gift_card_security_gst.rs`, `tests_gift_card_holds_refunds_batches.rs`):**
   - Zero-plaintext `code_hmac`, dummy verification on miss, IP/PIN brute-force lockout, uniform `INVALID_GIFT_CARD_OR_PIN`, masked Storefront vs Admin projection (`rbac_filter`).
   - 2-phase hold + stale cart hold auto-release + concurrent checkout OCC double-spend abort + partial multi-card stacking + original-card refund (including guest buyer & deactivated/expired edge cases) + purchased-card cancel voiding.
   - Bulk batch generation (`<= 90` params D1 chunks + entropy guard) + custom design templates + wallet pass manifest + SPV vs MPV India GST tax calculation (`storeos-tax`).
2. **`storeos-loyalty` (`tests_loyalty_tiers_fifo.rs`, `tests_loyalty_clawback_rewards_merge.rs`):**
   - Multi-tier auto-upgrade (`Bronze -> Silver -> Gold`), zero-float `bps` multiplier math, giftcard-purchase/tax/shipping exclusions, reward catalog stock & `STORE_CREDIT_CONVERT` into `storeos-customer`.
   - FIFO earliest-expiring lot draw, expiry sweep, `ALLOW_NEGATIVE_DEBT` debt settlement vs `BLOCK_CANCEL_IF_SPENT`, customer guest-to-user merge + `customers.{loyalty_tier, loyalty_points}` sync, D1 OCC race aborts.


---

## 6. Builder-Check Technical & Product Settlements (`#1–#8`)

1. **India GST SPV vs MPV Exact Math (`storeos-tax` + `storeos-gift-card`):**
   - **MPV:** Issuance par `0` GST (`is_giftcard = true`); redemption par cart/order invoice mein full GST lagta hai (`GiftCard` sirf post-tax tender hai).
   - **SPV:** Issuance par HSN/SAC rate se GST charge hota hai aur card par `spv_tax_paid_minor` + `spv_hsn_sac` store hota hai (`balance_minor` tax-inclusive rehta hai). SPV sirf matching `hsn_code == card.spv_hsn_sac` lines par apply hoga. Checkout par buyer SPV face value se poora price pay karta hai, jabki `GstInvoiceLineInput` par naya field `spv_pretaxed_offset_minor` pass hokar `calculate_indian_gst_document` & `gst_credit_notes` mein dubara output GST liability add hone se rokta hai!
2. **Mixed-Tender Partial Return Split (`storeos-order` — Default Proposal):**
   - `OrderSummaryTotals` mein `refundable_credit_remaining_minor` alag track hoga (taaki gateway `paid_total_minor` cap aur gift-card/loyalty caps mix na hon).
   - **Default Reverse Priority:** Partial return / claim refund par pehle **Cash/Gateway (`UPI/Card`)**, phir **Original `GiftCard`**, phir **`LoyaltyPoints`** wapas honge (`Proportional` mode optional policy setting se available rahega).
   - `CodRefundMode::StoreWalletOnly` ke andar: COD cash hissa `StoreCredit` wallet mein aur `GiftCard` se pay hua hissa **wapas original `GiftCard`** par hi jayega (`ReturnRefundMethod` `GiftCardRefund` / split plan support karega).
3. **Cross-Crate D1 Atomicity (`cart`, `order`, `customer`, `gift_card`, `loyalty`):**
   - Circular dependencies avoid karne ke liye har crate decoupled rahega aur shared `store_db` par composable `build_*_stmts` SQL builders + idempotent compensating release hooks expose karega (plus `cart::merge_guest_cart_into_customer` mein `cart_credit_lines` merge/release conflict handling fix hogi).
4. **Purchased Gift Card Activation & Multi-Quantity (`Default Proposal`):**
   - Digital Gift Cards par **COD blocked** (`requires_prepaid_capture = true` default) aur card sirf **Payment `Captured`** hone par `ACTIVE` mint hoga (order pending/failed par zero live code!).
   - Line `quantity = N` par **N alag-alag `gift_cards` rows** (`N` distinct codes) issue honge, `source_line_item_id` + unit index par idempotent unique constraint ke saath. `CartLineItemDto` / `OrderLineItemDto` par optional structured `gift_card_meta` / validated JSON contract pass hoga.
5. **Loyalty Multi-Program, `currency_code`, & `customers.loyalty_points` Sync:**
   - `loyalty_programs` mein explicit **`currency_code TEXT NOT NULL DEFAULT 'INR'`** add hoga (`1` active default program per `(shop_id, currency_code)` unless multi-program explicit ID pass ho).
   - `customers.loyalty_points` par always non-negative spendable `(points_balance - held_points - debt_points).max(0)` sync hoga aur `customers.loyalty_tier` par `current_tier_slug` update hoga.
6. **Loyalty Earn Trigger (`Default Proposal`) & Rolling Spend Ledger:**
   - `earn_trigger` configurable per program (`ON_PLACED | ON_PAID | ON_DELIVERED | AFTER_RETURN_WINDOW`): **Default = `ON_PAID` (Prepaid) / `ON_DELIVERED` (COD)** taaki RTO/fake COD se points loot na ho.
   - `storeos-loyalty` mein apna **`loyalty_spend_events`** table (`id, shop_id, account_id, order_id, currency_code, amount_minor, occurred_at_ms`) + `allow_tier_downgrade: bool` add hoga taaki rolling-window tier upgrades & downgrades `storeos-order` par bina direct dependency chalein.
7. **`loyalty_rewards` Two-Phase Hold & Pre-Tax vs Post-Tax:**
   - `CHECKOUT_CREDIT` / `STORE_CREDIT_CONVERT`: Post-tax tender (`CreditLineKind::LoyaltyPoints` / `adjust_store_credit`, `loyalty_holds.stock_reserved`).
   - `COUPON_DISCOUNT` / `FREE_SHIPPING`: Two-phase `loyalty_holds` lock karke pre-tax promotion voucher / `cart_adjustments` mint karta hai taaki CGST Sec 15(3)(a) discount GST ko legally sahi tarah reduce kare aur abandoned checkout par points + `stock_remaining` wapas release hon.
8. **DPDP Customer Erasure vs Paid Gift Card Balance (`storeos-customer` + `storeos-gift-card`):**
   - Customer account delete/anonymize hone par uska **asli khareeda hua Gift Card paisa zabt nahi hoga**: `anonymize_customer_erasure` `assigned_customer_id = NULL`, `assigned_email_hmac = NULL`, `recipient_contact_sealed = NULL` kar dega (100% DPDP PII scrub!), jabki remaining active paid balance bearer code se use karne layak bacha rahega (jab tak merchant policy strict block na set kare).
