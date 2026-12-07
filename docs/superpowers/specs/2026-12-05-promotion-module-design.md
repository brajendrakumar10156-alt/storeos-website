# StoreOS V2 `promotion` Module Design (`packages/modules/promotion` / `storeos-promotion`)

**Status:** Finalized Design Spec — Builder-Checked & Admin-Configurable Ready for Founder Go-Ahead  
**Target Crate:** `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion` (`storeos-promotion`)  
**Scope:** 100% `Medusa` (`@medusajs/promotion`) parity + multi-platform synthesis across all 16 reference ecosystems (`StoreOS V1`, `Hyperswitch`, `Mercur`, `Saleor`, `Solidus`, `Spree`, `Vendure`, `EverShop`, `Shopware`, `OroCommerce`, `Odoo`, `ERPNext`, `OwnPay`, `Kong`, `Apache APISIX`) — zero shortcuts, 100% admin-configurable, 100% Cloudflare Workers + D1 ready.

---

## 1. Goals, Scope Boundaries, Non-Goals & Anti-Goals

### 1.1 Goals
1. **100% Admin-Configurable Multi-Platform Engine (No Rigid Coupon Hardcoding):**
   - Admin/Merchant chooses every business rule directly per campaign/promotion (with safe, non-abusive defaults): discount type (`Fixed`, `Percentage`, `FixedUnitPrice`, `FlexiRate`, `PriceSack`, `PercentWithCap`, `TieredSlab`, `BuyGet`, `SetBundle`, `AutoGift`, `PaymentOffer`), tax basis (`is_tax_inclusive` toggle), GST mode (`Sec 15(3)(a)` pre-supply vs `Sec 15(3)(b)` post-supply), stacking/exclusive scope (`None` | `SameLaneOnly` | `MerchandiseLanes1To3` | `GlobalSitewideExclusive`), selection strategy (`BestCustomerValue` | `Priority`), multi-currency FX toggle (`allow_fx_conversion`), and post-delivery return budget policy (`restore_budget_on_return`).
   - **Medusa:** `Campaign`, `CampaignBudget` (`Spend`, `Usage`, `UseByAttribute`, `SpendByAttribute` + `CampaignBudgetUsage`), `Promotion` (`Standard`, `BuyGet`, `is_automatic`, `is_tax_inclusive`, `limit`, `used`), `ApplicationMethod` (`Fixed`, `Percentage`, `Each`/`Across`/`Once`, `CheapestFirst`/`MostExpensiveFirst`), `PromotionRule` (`RULE`, `BUY_RULE`, `TARGET_RULE`), `computeActions`, `registerUsage`, `revertUsage`.
   - **Shopware + Oro + ERPNext:** Full declarative boolean **Rule Builder AST** (`And`/`Or`/`Xor`/`Not`/`MatchAllLineItems`/`FilterGoods` + temporal `Weekday`/`TimeRange`/`DateRange` + `VisitPathMatches`), **`PromotionSetGroup`** multi-bucket bundles, sorted graduation (`EveryNth`, `Cheapest`, `MostExpensive`, `Horizontal`/`Vertical` picker), pattern batch coupons (`VIP-%s%s-%d%d%d` + complexity floor), **ERPNext qty/amount Tier Slabs** (`Rate` price override, `Margin` modifier, and recursive `is_recursive` freebies), **B2B Contract / Quote-RFP / CustomerGroup scoping**, and **India GST Section 15(3)** Pre-Supply Trade (`HsnGstRateDiscount`) vs Post-Supply Cash Discount modes.
   - **Spree + Solidus + Saleor + Vendure + EverShop:** Staged **`PromotionLane`** pipeline (`LineCatalog -> BundleSetBuyGet -> OrderBasket -> Shipping -> PaymentOffer`), `BestInLane` / `Exclusive` competition, `Priority` + bidirectional exclusions, **dynamic post-discount condition re-testing**, pruning ineffective `0`-benefit promotions so usage caps aren't wasted, `FlexiRate` / `PriceSack` / `PercentWithCap` calculators, materialized catalog variant discounts, stock-aware auto-gift line injection, cart coupon hold/steal & parked retry, lifetime paid spend & `NthOrder` / win-back rules, and **`LargestRemainder` two-level order/unit partial-return reversal**.
   - **Mercur:** Seller-scoped promotions (`seller_id: Option<SellerId>`), pre-filtering to seller items *before* `Across` splitting (fixing cross-seller leak), `order_group_id` single-redemption deduplication on split checkouts, per-seller share attribution (`seller_shares_json`), and `CostBearer` (`Seller` | `Platform` | `Shared`) split settlement.
   - **Hyperswitch + OwnPay + Kong + APISIX:** Payment/BIN (`6–9` digits)/Issuer/CardNetwork (`RuPay`/`Visa`/`Mastercard`)/PAN-free HMAC `card_alias` velocity limits, **UPI (`app_name`, `@vpa` handle, `UpiSource`: `UpiCc`/`UpiAccount`) / Wallet / EMI** offers, Offer Quote (`payment_offer_quotes`) -> Lock -> Capture/Mismatch Handling -> Revoke-on-Failure lifecycle, surcharge/MDR guards, blind-index `hmac` constant-time coupon lookup, `NegativeAuthCache` + atomic sliding rate limiting hooks, and anti-oracle uniform storefront error codes.
   - **StoreOS V1 Preservation (All V1 Bugs Eliminated):** Exact bit positions `1<<0..1<<4` (`PREPAID_ONLY`, `FIRST_ORDER`, `EXCLUDE_SALE`, `STACKABLE`, `EXCLUSIVE`) + V2 additive bits `1<<5..`, `/discount/{CODE}` `shareable_path` redirect link (separate from `VisitPathMatches` AST rule), and **`store_strategy_rules`** aligned 1:1 with `kernel::extensions::strategy_rules` (`BlockCheckout`, `SuppressCod`, `RequireAdvanceCodPct`, `SurchargeCod`, `HideMethod`, `HideCourier`, `AdjustCourierFee`, `FreeCourier`) rebuilt with strict D1 OCC `version` guards and post-promo `CartSnapshot.subtotal` evaluation.
2. **Zero Client Trust & Cloudflare D1 Safety:**
   - All promotions, budgets, rules, batch coupons, payment offer quotes, and redemptions resolve authoritatively from `storeos-promotion`'s D1 tables (`shop_id`-scoped). Caller-supplied prices, prepaid/first-order booleans, sale flags, and `campaign_budget` payloads are ignored (`is_storefront_actor` restricted cleanly).
   - Every D1 multi-statement batch enforces **atomic OCC constraint aborts** (`CASE WHEN changes() = 1` on `NOT NULL` inserts OR duplicate-PK `SELECT ... WHERE changes() = 0`), strict `<= 90` SQL bind params, `<= 100` batch statements, `LIMIT`/`PageSize`, and `D1_MAX_SAFE_INT`.

### 1.2 Non-Goals & Anti-Goals
- **Non-Goals (Separate Upcoming Crates per `AGENTS.md`):** Stored-value Gift Card wallets (`digital_gift_cards`) and earn/burn Loyalty Points ledgers belong in upcoming `packages/modules/gift_card` + `loyalty` crates (this crate provides clean coupon/promo hooks for reward-item injection and promo usage, not wallet balances).
- **Anti-Goals:** No `eval` / arbitrary script runtime, no client-trusted promo discounts at cart completion, no direct runtime dependency cycles to `product`/`pricing`/`tax`/`customer`/`payment`/`cart`/`order`, and no unindexed `LIKE '%...'` scans on hot paths.

---

## 2. Architectural Approach (`Option 2` + `Choice C`) & Curated Pure-Rust Stack

### 2.1 Architecture Choice
- **Fast D1 Pre-Filter Columns** (`status`, `is_automatic`, `starts_at_ms`, `ends_at_ms`, `sales_channel`, `currency`, `country`) fetch active candidate promotions in bounded batches (`<= 80` IDs/query).
- **Pure-Rust In-Memory `engine_*` Pipeline (`wasm32` safe, zero SQL roundtrips per rule):** Evaluates indexed `promotion_rules`, `PromotionSetGroup`, `PromotionTierSlab`, and composable `RuleAstNode` across 5 ordered **Lanes** (`LineCatalog` -> `BundleSetBuyGet` -> `OrderBasket` -> `Shipping` -> `PaymentOffer`), respecting admin-configured `priority DESC`, bidirectional exclusions, `BestInLane`/`Exclusive` speculative comparison, dynamic post-discount condition re-testing, and `0`-benefit pruning.
- **India GST & Multi-Vendor Integration:** Emits both checkout `payable_discount_minor` (compatible with `storeos_tax::TaxCalculationService`) and pre-tax `Vec<HsnGstRateDiscount>` (matching `storeos_tax::einvoice::HsnGstRateDiscount`), free gift requests, strategy mutations, and per-seller `(seller_cost_minor, platform_cost_minor)` breakdowns (`seller_shares_json`) for `storeos-cart`, `storeos-order`, `storeos-tax`, and `core-flows`.

### 2.2 Curated Offline Pure-Rust WASM-Safe Crates (Verified in `Cargo.lock`)
Zero unapproved crates, zero `unsafe`, 100% `wasm32-unknown-unknown` compatible:
- `bitflags = "2.13"` — exact V1 (`1<<0..1<<4`) + V2 (`1<<5..`) `PromoBitmask` flags.
- `chrono = { version = "0.4", default-features = false, features = ["alloc", "serde"] }` — explicit-timestamp (`eval_time_ms` + `timezone_offset_secs`) weekday/time-of-day/account-age AST checks with **zero OS clock calls**.
- `rust_decimal = "1.43"` — exact intermediate tax extraction (`is_tax_inclusive`) & cap proration before integer minor conversion.
- `thiserror = "2.0"` — structured internal promo error taxonomy converted cleanly into `EngineError`.
- `hmac = "0.12"`, `sha2 = "0.10"`, `constant_time_eq`, `subtle = "2.6"`, `zeroize = "1.9"` — tenant-pepper blind-index HMAC coupon/quote hashing & timing-safe signature verification.
- `getrandom = { version = "0.2", features = ["js"] }` — CSPRNG unique coupon batch code generation (without unapproved `rand`).
- `indexmap = "2.14"`, `itertools = "0.14"`, `strum = "0.28"` — deterministic insertion-ordered evaluation maps & enum parsing.
- `rust_xlsxwriter = "0.104"` — formula-safe batch coupon & Sec 15(3) reconciliation workbook export.

---

## 3. Workspace Touchpoints (Additive Extensions Outside `promotion`)

1. **`C:\Users\satya\Documents\storeos-v2\Cargo.toml`:**
   - Add `"packages/modules/promotion"` to `[workspace].members` and `storeos-promotion = { path = "packages/modules/promotion" }` to `[workspace.dependencies]`.
   - Ensure `[workspace.dependencies]` entries for `bitflags`, `chrono` (`default-features = false, features = ["alloc", "serde"]`), `indexmap`, `itertools`, `strum`, `thiserror`, `constant_time_eq`, `zeroize` are available cleanly on `wasm32-unknown-unknown`.
   - `promotion/Cargo.toml` runtime deps (strict zero-cycle DAG): `storeos-kernel`, `storeos-mod-common`, `storeos-currency`, `storeos-region`, `bitflags`, `chrono`, `thiserror`, `indexmap`, `itertools`, `strum`, `serde`, `serde_json`, `rust_decimal`, `rust_xlsxwriter`, `sha2`, `hmac`, `subtle`, `constant_time_eq`, `zeroize`, `hex`, `ulid`, `getrandom`. Dev-deps: `rusqlite`, `futures`, `storeos-product`, `storeos-pricing`, `storeos-customer`, `storeos-tax`, `storeos-payment`, `storeos-sales-channel`.
2. **`C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\types\ids.rs`:**
   - Append to `define_typed_ids!`:
     - `CampaignId => CampaignTag`
     - `CampaignBudgetId => CampaignBudgetTag`
     - `CampaignBudgetUsageId => CampaignBudgetUsageTag`
     - `PromotionId => PromotionTag`
     - `PromotionAppMethodId => PromotionAppMethodTag`
     - `PromotionRuleId => PromotionRuleTag`
     - `PromotionSetGroupId => PromotionSetGroupTag`
     - `PromotionTierSlabId => PromotionTierSlabTag`
     - `PromotionCodeBatchId => PromotionCodeBatchTag`
     - `PromotionCodeId => PromotionCodeTag`
     - `PromotionRedemptionId => PromotionRedemptionTag`
     - `PaymentOfferQuoteId => PaymentOfferQuoteTag`
     - `RedemptionReversalId => RedemptionReversalTag`
     - `StrategyRuleId => StrategyRuleTag`
3. **`C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\rbac.rs` & `packages\modules\rbac\src\presets.rs`:**
   - Keep `"campaign"` and `"promotion"` in `CORE_POLICY_RESOURCES`; add `"promotion_rule"`, `"promotion_code"`, `"promotion_redemption"`, `"payment_offer_quote"`, `"strategy_rule"`.
   - Extend `FieldFilterPolicy::default()` (`rbac.rs`) `public_hidden_fields` with `"code_hmac"`, `"code_sealed"`, `"customer_identity_hmac"`, `"card_alias_hmac"`, `"instrument_fingerprint_hmac"`, `"quote_hmac"`.
   - Update `enforce_permission` (`rbac.rs`) for `Actor::PublishableStorefront`: permit `("store_promotion", "read")` for authenticated customers and guests (mutations remain gated via `"store_cart"` write and redacted via `FieldFilterPolicy`).
   - Add `"campaign:*"`, `"promotion_rule:*"`, `"promotion_code:*"`, `"promotion_redemption:*"`, `"payment_offer_quote:*"`, `"strategy_rule:*"` alongside `"promotion:*"` in `StaffRolePreset::Manager`.
4. **`C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\schema.rs`:**
   - Register module links in `register_core_module_links`:
     - `("stores", "id", "campaigns", "shop_id", true)`, `("campaigns", "id", "campaign_budgets", "campaign_id", true)`, `("campaign_budgets", "id", "campaign_budget_usages", "budget_id", true)`
     - `("stores", "id", "promotions", "shop_id", true)`, `("campaigns", "id", "promotions", "campaign_id", false)`, `("sellers", "id", "promotions", "seller_id", false)`
     - `("promotions", "id", "promotion_application_methods", "promotion_id", true)`, `("promotions", "id", "promotion_rules", "promotion_id", true)`, `("promotion_rules", "id", "promotion_rule_values", "promotion_rule_id", true)`
     - `("promotions", "id", "promotion_set_groups", "promotion_id", true)`, `("promotions", "id", "promotion_tier_slabs", "promotion_id", true)`
     - `("promotions", "id", "promotion_code_batches", "promotion_id", true)`, `("promotion_code_batches", "id", "promotion_codes", "batch_id", true)`, `("promotions", "id", "promotion_codes", "promotion_id", true)`
     - `("promotions", "id", "promotion_redemptions", "promotion_id", false)`, `("promotion_redemptions", "id", "promotion_redemption_reversals", "redemption_id", true)`, `("promotions", "id", "payment_offer_quotes", "promotion_id", true)`, `("stores", "id", "store_strategy_rules", "shop_id", true)`, `("stores", "id", "catalog_materialized_discounts", "shop_id", true)`.

---

## 4. Data Model & D1/SQLite Schema (`MODULE_KEY = "promotion"`, `SCHEMA_VERSION = 1`)

- All monetary amounts and budget caps are integer minor units (`INTEGER`, `|v| <= D1_MAX_SAFE_INT`).
- All percentages are integer **basis points (`rate_bps`: `0..=10_000` where `1_500 = 15%`)** or parts-per-million (`100_000 = 10%`), with `rust_decimal::Decimal` (`MidpointAwayFromZero`) + `LargestRemainder` penny distribution.
- Every mutable parent entity carries `version INTEGER NOT NULL DEFAULT 1` with OCC `WHERE id = ? AND version = ?`.

### 4.1 Tables (14 D1 Tables + Indexes)

1. **`campaigns`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `seller_id TEXT`, `name TEXT NOT NULL`, `description TEXT`, `campaign_identifier TEXT NOT NULL`, `restore_budget_on_return INTEGER NOT NULL DEFAULT 0` (Admin toggle: pre-dispatch cancellation always restores; post-delivery return refund defaults `0` to prevent budget cycling unless enabled), `starts_at_ms INTEGER`, `ends_at_ms INTEGER`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_by TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `UNIQUE(shop_id, campaign_identifier) WHERE deleted_at_ms IS NULL`.
2. **`campaign_budgets`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `campaign_id TEXT NOT NULL`, `budget_type TEXT NOT NULL` (`SPEND` | `USAGE` | `USE_BY_ATTRIBUTE` | `SPEND_BY_ATTRIBUTE`), `currency_code TEXT`, `allow_fx_conversion INTEGER NOT NULL DEFAULT 0`, `attribute_key TEXT` (`customer_id` | `customer_identity_hmac` | `card_alias_hmac`), `limit_minor INTEGER`, `used_minor INTEGER NOT NULL DEFAULT 0`, `limit_per_attr_minor INTEGER`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `UNIQUE(shop_id, campaign_id) WHERE deleted_at_ms IS NULL`; CHECK `used_minor >= 0`, `(limit_minor IS NULL OR limit_minor >= 0)`.
3. **`campaign_budget_usages`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `budget_id TEXT NOT NULL`, `attribute_value_hmac TEXT NOT NULL`, `attribute_value_masked TEXT NOT NULL`, `used_minor INTEGER NOT NULL DEFAULT 0`, `version INTEGER NOT NULL DEFAULT 1`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `UNIQUE(shop_id, budget_id, attribute_value_hmac) WHERE deleted_at_ms IS NULL`; CHECK `used_minor >= 0`.
4. **`promotions`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `seller_id TEXT`, `campaign_id TEXT`, `code TEXT` (nullable canonical uppercase code for non-batch / auto promos), `code_hmac TEXT` (nullable keyed HMAC-SHA256 blind index), `promo_type TEXT NOT NULL` (`STANDARD` | `BUY_GET` | `SET_BUNDLE` | `TIERED_SCHEME` | `AUTO_GIFT` | `PAYMENT_OFFER`), `status TEXT NOT NULL DEFAULT 'DRAFT'` (`DRAFT` | `ACTIVE` | `INACTIVE` | `ARCHIVED`), `is_automatic INTEGER NOT NULL DEFAULT 0`, `is_tax_inclusive INTEGER NOT NULL DEFAULT 0` (Admin toggle: `true` reduces tax-inclusive MRP directly & extracts pre-tax share; `false` reduces pre-tax base), `gst_discount_mode TEXT NOT NULL DEFAULT 'PRE_SUPPLY_SEC_15_3_A'` (`PRE_SUPPLY_SEC_15_3_A` | `POST_SUPPLY_CASH_15_3_B`), `lane TEXT NOT NULL DEFAULT 'ORDER_BASKET'` (`LINE_CATALOG` | `BUNDLE_SET_BUY_GET` | `ORDER_BASKET` | `SHIPPING` | `PAYMENT_OFFER`), `stacking_mode TEXT NOT NULL DEFAULT 'STACKABLE'` (`STACKABLE` | `EXCLUSIVE` | `BEST_IN_LANE`), `exclusive_scope TEXT NOT NULL DEFAULT 'MERCHANDISE_LANES_1_TO_3'` (`NONE` | `SAME_LANE_ONLY` | `MERCHANDISE_LANES_1_TO_3` | `GLOBAL_SITEWIDE`), `selection_strategy TEXT NOT NULL DEFAULT 'BEST_CUSTOMER_VALUE'` (`BEST_CUSTOMER_VALUE` | `PRIORITY`), `priority INTEGER NOT NULL DEFAULT 0`, `prevent_combination INTEGER NOT NULL DEFAULT 0`, `exclusion_ids_json TEXT NOT NULL DEFAULT '[]'`, `bitmask_flags INTEGER NOT NULL DEFAULT 0`, `allow_fx_conversion INTEGER NOT NULL DEFAULT 0`, `allow_buy_item_as_target INTEGER NOT NULL DEFAULT 0`, `usage_limit INTEGER`, `usage_claims_count INTEGER NOT NULL DEFAULT 0`, `used_count INTEGER NOT NULL DEFAULT 0`, `per_customer_limit INTEGER`, `per_card_alias_limit INTEGER`, `only_for_staff INTEGER NOT NULL DEFAULT 0`, `skip_on_sale_items INTEGER NOT NULL DEFAULT 0`, `stack_with_catalog_promos INTEGER NOT NULL DEFAULT 1`, `skip_on_b2b_negotiated INTEGER NOT NULL DEFAULT 0`, `block_quotes_and_rfp INTEGER NOT NULL DEFAULT 1`, `payment_offer_mismatch_policy TEXT NOT NULL DEFAULT 'REJECT_PAYMENT'` (`REJECT_PAYMENT` | `DOWNGRADE_TO_FULL_CAPTURE`), `cost_bearer TEXT NOT NULL DEFAULT 'SELLER'` (`SELLER` | `PLATFORM` | `SHARED`), `shared_platform_bps INTEGER NOT NULL DEFAULT 0`, `shareable_path TEXT`, `channel_ids_json TEXT NOT NULL DEFAULT '[]'`, `country_codes_json TEXT NOT NULL DEFAULT '[]'`, `currency_codes_json TEXT NOT NULL DEFAULT '[]'`, `customer_group_ids_json TEXT NOT NULL DEFAULT '[]'`, `starts_at_ms INTEGER`, `ends_at_ms INTEGER`, `rule_ast_json TEXT`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_by TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `UNIQUE(shop_id, code_hmac) WHERE code_hmac IS NOT NULL AND deleted_at_ms IS NULL`; CHECK `shared_platform_bps BETWEEN 0 AND 10000`, `usage_claims_count >= 0`, `used_count >= 0`.
5. **`promotion_application_methods`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `calc_kind TEXT NOT NULL` (`FIXED` | `PERCENTAGE` | `FIXED_UNIT_PRICE` | `FLEXI_RATE` | `PRICE_SACK` | `PERCENT_WITH_CAP` | `TIERED_SLAB`), `target_type TEXT NOT NULL` (`ITEMS` | `ORDER` | `SHIPPING_METHODS` | `SET` | `SET_GROUP` | `GIFT_ITEM` | `ITEMS_PLUS_SHIPPING` | `PAYMENT_FEE`), `allocation TEXT` (`EACH` | `ACROSS` | `ONCE`), `target_selection TEXT NOT NULL DEFAULT 'MOST_EXPENSIVE_FIRST'` (`MOST_EXPENSIVE_FIRST` | `CHEAPEST_FIRST` | `EVERY_NTH` | `PROPORTIONAL`), `value_minor INTEGER NOT NULL DEFAULT 0`, `rate_bps INTEGER NOT NULL DEFAULT 0`, `max_discount_minor INTEGER`, `currency_code TEXT`, `apply_every_nth INTEGER`, `apply_to_quantity INTEGER`, `max_quantity INTEGER`, `buy_rules_min_quantity INTEGER`, `first_item_value INTEGER NOT NULL DEFAULT 0`, `additional_item_value INTEGER NOT NULL DEFAULT 0`, `threshold_minor INTEGER NOT NULL DEFAULT 0`, `gift_variant_id TEXT`, `gift_qty INTEGER NOT NULL DEFAULT 0`, `free_shipping_override INTEGER NOT NULL DEFAULT 0`, `picker_mode TEXT NOT NULL DEFAULT 'HORIZONTAL'` (`HORIZONTAL` | `VERTICAL`), `margin_kind TEXT`, `margin_value INTEGER NOT NULL DEFAULT 0`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `UNIQUE(shop_id, promotion_id) WHERE deleted_at_ms IS NULL`.
6. **`promotion_rules` & `promotion_rule_values`**:
   - `promotion_rules`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `scope TEXT NOT NULL` (`RULE` | `BUY_RULE` | `TARGET_RULE`), `match_policy TEXT NOT NULL DEFAULT 'ALL'` (`ALL` | `ANY` | `NONE`), `attribute TEXT NOT NULL`, `operator TEXT NOT NULL` (`EQ`|`NE`|`IN`|`NIN`|`GT`|`GTE`|`LT`|`LTE`|`BETWEEN`|`EMPTY`|`PREFIX`), `description TEXT`, `created_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - `promotion_rule_values`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_rule_id TEXT NOT NULL`, `value TEXT NOT NULL`, `created_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
7. **`promotion_set_groups`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `group_key TEXT NOT NULL`, `packager_key TEXT NOT NULL` (`COUNT` | `PRICE_UNIT_GROSS` | `PRICE_UNIT_NET`), `sorter_key TEXT NOT NULL DEFAULT 'PRICE_ASC'` (`PRICE_ASC` | `PRICE_DESC`), `min_value INTEGER NOT NULL`, `discount_scope TEXT NOT NULL DEFAULT 'WHOLE_SET'` (`WHOLE_SET` | `THIS_GROUP_ONLY`), `filter_rules_json TEXT NOT NULL`, `sort_order INTEGER NOT NULL DEFAULT 0`, `created_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
8. **`promotion_tier_slabs`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `currency_code TEXT`, `slab_kind TEXT NOT NULL` (`AMOUNT` | `QUANTITY`), `min_val INTEGER NOT NULL`, `max_val INTEGER`, `calc_kind TEXT NOT NULL` (`RATE` | `PERCENT_BPS` | `FIXED_MINOR` | `FREE_QTY`), `value INTEGER NOT NULL`, `free_variant_id TEXT`, `is_recursive INTEGER NOT NULL DEFAULT 0`, `apply_recursion_over INTEGER NOT NULL DEFAULT 0`, `recurse_every_qty INTEGER NOT NULL DEFAULT 0`, `round_free_qty INTEGER NOT NULL DEFAULT 1`, `sort_order INTEGER NOT NULL DEFAULT 0`, `created_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
9. **`promotion_code_batches` & `promotion_codes`**:
   - `promotion_code_batches`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `pattern TEXT NOT NULL`, `requested_count INTEGER NOT NULL`, `generated_count INTEGER NOT NULL DEFAULT 0`, `per_code_usage_limit INTEGER NOT NULL DEFAULT 1`, `hold_ttl_ms INTEGER NOT NULL DEFAULT 900000`, `status TEXT NOT NULL DEFAULT 'PENDING'` (`PENDING` | `READY` | `FAILED`), `created_by TEXT`, `created_at_ms INTEGER NOT NULL`.
   - `promotion_codes`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `batch_id TEXT`, `code_hmac TEXT NOT NULL`, `code_masked TEXT NOT NULL`, `code_sealed TEXT`, `status TEXT NOT NULL DEFAULT 'UNUSED'` (`UNUSED` | `HELD` | `CLAIMED` | `USED` | `REVOKED`), `usage_limit INTEGER NOT NULL DEFAULT 1`, `usage_claims_count INTEGER NOT NULL DEFAULT 0`, `used_count INTEGER NOT NULL DEFAULT 0`, `held_cart_id TEXT`, `held_until_ms INTEGER`, `claimed_by_customer_id TEXT`, `used_order_id TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.
   - `UNIQUE(shop_id, code_hmac)`.
10. **`promotion_redemptions`** (Atomic Idempotent Usage & Proration Ledger):
    - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `campaign_id TEXT`, `promotion_code_id TEXT`, `order_or_cart_id TEXT NOT NULL`, `order_group_id TEXT`, `deduction_key TEXT NOT NULL` (`{order_group_or_doc_id}:{promotion_id}`), `customer_id TEXT`, `customer_identity_hmac TEXT`, `card_alias_hmac TEXT`, `currency_code TEXT NOT NULL`, `fx_rate_ppm INTEGER NOT NULL DEFAULT 1000000`, `status TEXT NOT NULL` (`CLAIMED` | `COMMITTED` | `RELEASED` | `REVERSED`), `claimed_discount_minor INTEGER NOT NULL`, `reversed_discount_minor INTEGER NOT NULL DEFAULT 0`, `seller_cost_minor INTEGER NOT NULL DEFAULT 0`, `platform_cost_minor INTEGER NOT NULL DEFAULT 0`, `seller_shares_json TEXT NOT NULL DEFAULT '[]'`, `hsn_gst_shares_json TEXT NOT NULL DEFAULT '[]'`, `line_shares_json TEXT NOT NULL DEFAULT '[]'`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.
    - `UNIQUE(shop_id, deduction_key)`.
11. **`promotion_redemption_reversals`** (Idempotent Split-Order Cancel & Post-Delivery Return Ledger):
    - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `redemption_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `reversal_idempotency_key TEXT NOT NULL` (`{return_or_cancel_id}:{seller_order_or_line_id}:{promotion_id}`), `reversal_kind TEXT NOT NULL` (`PRE_DISPATCH_CANCEL` | `POST_DELIVERY_RETURN`), `seller_id TEXT`, `reversed_discount_minor INTEGER NOT NULL`, `seller_reversed_minor INTEGER NOT NULL DEFAULT 0`, `platform_reversed_minor INTEGER NOT NULL DEFAULT 0`, `budget_restored INTEGER NOT NULL DEFAULT 0`, `line_reversals_json TEXT NOT NULL DEFAULT '[]'`, `hsn_gst_reversals_json TEXT NOT NULL DEFAULT '[]'`, `created_at_ms INTEGER NOT NULL`.
    - `UNIQUE(shop_id, reversal_idempotency_key)`.
12. **`payment_offer_quotes`** (Bank/BIN/UPI/EMI Instant-Offer Lock):
    - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `order_or_cart_id TEXT NOT NULL`, `instrument_fingerprint_hmac TEXT NOT NULL`, `quote_hmac TEXT NOT NULL`, `eligible_base_minor INTEGER NOT NULL`, `offer_discount_minor INTEGER NOT NULL`, `cashback_minor INTEGER NOT NULL DEFAULT 0`, `currency_code TEXT NOT NULL`, `status TEXT NOT NULL` (`QUOTED` | `LOCKED` | `CONSUMED` | `EXPIRED` | `VOID`), `expires_at_ms INTEGER NOT NULL`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.
    - `INDEX(shop_id, order_or_cart_id, status)`.
13. **`catalog_materialized_discounts`**: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `variant_id TEXT NOT NULL`, `sales_channel_id TEXT NOT NULL`, `currency_code TEXT NOT NULL`, `promotion_id TEXT NOT NULL`, `discounted_unit_minor INTEGER NOT NULL`, `original_unit_minor INTEGER NOT NULL`, `stack_with_cart_promos INTEGER NOT NULL DEFAULT 1`, `starts_at_ms INTEGER`, `ends_at_ms INTEGER`, `is_dirty INTEGER NOT NULL DEFAULT 0`, `updated_at_ms INTEGER NOT NULL`.
    - `UNIQUE(shop_id, variant_id, sales_channel_id, currency_code)`.
14. **`store_strategy_rules`** (`kernel::extensions::strategy_rules` Persistent D1 Backing):
    - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `name TEXT NOT NULL`, `rule_kind TEXT NOT NULL` (`CART_VALIDATION` | `PAYMENT_CUSTOMIZATION` | `DELIVERY_CUSTOMIZATION`), `match_mode TEXT NOT NULL` (`ALL` | `ANY`), `conditions_json TEXT NOT NULL` (canonical `Vec<StrategyCondition>`), `extended_ast_json TEXT` (optional extended `RuleAstNode` guard), `action_json TEXT NOT NULL` (canonical `StrategyAction` supporting all 8 variants including `RequireAdvanceCodPct`), `priority INTEGER NOT NULL DEFAULT 100` (sorted **ascending** matching `StrategyRuleSet::new`!), `is_active INTEGER NOT NULL DEFAULT 1`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.

---

## 5. Evaluation, Calculation, GST, Marketplace & Security Semantics

### 5.1 Input Context & Zero Client Trust (`PromotionEvalContext`)
- Callers (`cart`, `order`, `checkout` flows, `admin`, or `storefront` preview) supply:
  - `shop_id`, `order_or_cart_id`, `order_group_id: Option<String>`, `document_kind` (`Cart` | `Order` | `Checkout` | `Quote` | `Rfp`), `store_gst_mode` (`GstMode`), `sales_channel_id`, `country_code`, `province_code`, `postal_code`, `currency_code`, `fx_table: Option<FxExchangeTable>`, `eval_time_ms`, `timezone_offset_secs`.
  - Customer metrics **hydrated server-side by caller (never raw storefront flags)**: `customer_id`, `customer_group_ids`, `company_id`, `is_staff`, `completed_orders_count`, `days_since_last_completed_order`, `lifetime_paid_spend_minor`, `customer_identity_hmac`, `rto_risk_score`, `disable_promotions`.
  - Line items (`PromotionLineInput`): `line_id`, `product_id`, `variant_id`, `seller_id`, `product_type_id`, `category_ids`, `collection_ids`, `tag_ids`, `hsn_code`, `gst_rate_ppm`, `is_discountable`, `is_giftcard`, `is_b2b_negotiated`, `has_materialized_catalog_discount`, `catalog_stacks_with_cart`, `compare_at_unit_minor`, `unit_price_minor` (pre-tax base or store's native unit base), `tax_inclusive_unit_minor` (MRP-inclusive unit price when known), `quantity`, `weight_grams`, `volume_cm3`, `free_shipping_ineligible`.
  - Shipping methods (`PromotionShippingInput`): `shipping_method_id`, `shipping_option_id`, `courier_id`, `seller_id`, `amount_minor`, `tax_inclusive_amount_minor`.
  - Payment instrument context (`PromotionPaymentInput`): `method_kind`, `card_bin` (`6..9` chars), `card_network`, `issuer_bank_code`, `card_type`, `card_segment`, `card_country`, `card_alias_hmac`, `upi_app_name`, `upi_handle_suffix`, `upi_source`, `wallet_provider`, `emi_tenure_months`, `gateway_fee_minor`, `is_prepaid` (derived **server-side** strictly from non-COD `method_kind` or prepaid session metadata).
  - Entered coupon codes (`Vec<String>`) & page path (`visit_path: Option<String>`).
- **Quote/RFP Hard Guard:** If `document_kind` is `Quote | Rfp` (or `disable_promotions == true`), any promo with `block_quotes_and_rfp == true` is rejected (`PROMOTIONS_DISABLED_FOR_DOCUMENT`).
- **Guest `per_customer_limit` & `FIRST_ORDER` Policy:**
  - During cart **preview**, if neither `customer_id` nor `customer_identity_hmac` is present on a `per_customer_limit` or `FIRST_ORDER` (`1<<1`) promo, return a non-fatal customer-friendly hint (`RequiresSignInOrContactIdentity`).
  - During atomic checkout **claim**, absence of both `customer_id` and `customer_identity_hmac` **fails closed** (`EngineError::Validation`).

### 5.2 Bitmask + 5-Lane + Dynamic Re-Test + Speculative Exclusive Pipeline (`engine_eval.rs`)
1. **Batch Code & Standard Code Resolution:** Normalize candidate coupon strings (`trim().to_ascii_uppercase()`), hash via tenant `hmac_sha256_hex("storeos:promo:code:v1:{shop_id}:{norm}")`, and look up `promotions` / `promotion_codes` with `constant_time_eq`.
   - Storefront responses mask invalid/expired/exhausted/ineligible codes behind uniform `RejectionCode::PromotionNotApplicable` (`COUPON_NOT_APPLICABLE`), emitting detailed `EligibilityDiagnostic` only to merchant/admin callers (`PreviewDiagnostics`).
   - Separate V1 `shareable_path` (`/discount/{CODE}` storefront one-click auto-apply URL) from AST `VisitPathMatches` (URL-gated campaign rules).
2. **Pre-Filter, Currency & Ordering:**
   - Filter by `status == Active`, `[starts_at_ms, ends_at_ms)`, `sales_channel`, `country`, `only_for_staff`, remaining capacity (counting **`used_count + usage_claims_count`**), and currency (`%` promos match any currency; `Fixed`/`TierSlab`/spend-budget require matching `currency_code` unless `allow_fx_conversion == true` with `FxExchangeTable`).
   - Group candidates into the 5 ordered **Lanes**:
     1. `LineCatalog`
     2. `BundleSetBuyGet`
     3. `OrderBasket`
     4. `Shipping`
     5. `PaymentOffer`
   - Sort deterministically inside each lane: `(priority DESC, promo_type_rank [BuyGet/Set > Standard], manual_coupon_tiebreak, effective_value DESC, id ASC)`.
3. **Bitmask, Exclusion, & Speculative `Exclusive` Competition:**
   - **V1 Binary Bitmask Parity (`bitflags`):** Exact V1 bits `PREPAID_ONLY (1<<0)`, `FIRST_ORDER (1<<1)`, `EXCLUDE_SALE (1<<2)`, `STACKABLE (1<<3)`, `EXCLUSIVE (1<<4)` plus V2 additive bits (`BEST_IN_LANE`, `MIN_MARGIN_GUARD`, `STACK_WITH_CATALOG`).
   - **Per-Item Eligibility:** Exclude `is_giftcard`, `!is_discountable`, items with `compare_at_unit_minor > unit_price_minor` or `has_materialized_catalog_discount` when `(skip_on_sale_items || bitmask.contains(EXCLUDE_SALE) || !catalog_stacks_with_cart)`, `is_b2b_negotiated` when `skip_on_b2b_negotiated`, and lines whose `seller_id != promo.seller_id` when `promo.seller_id.is_some()`.
   - **Speculative `Exclusive` & `BestInLane`:** When an `Exclusive` (or `prevent_combination == true`) candidate triggers with `exclusive_scope = MerchandiseLanes1To3`, the engine compares the speculative `Exclusive` outcome against the combined `Stackable` adjustments across L1–L3 using `selection_strategy` (`BestCustomerValue` default vs `Priority`): if `Exclusive` wins, earlier L1/L2 promotion adjustments are cleanly rolled back while **L4 Shipping & L5 PaymentOffer** remain eligible unless `exclusive_scope == GlobalSitewide`. Also enforces bidirectional `exclusion_ids_json`.
4. **Dynamic Re-Test & Zero-Benefit Pruning:**
   - Every promotion re-evaluates `rule_ast` & `min_subtotal` against **updated running subtotals** after earlier discounts apply.
   - Any promotion yielding `0` discount AND `0` gifts/free-shipping is pruned with zero usage consumption.
5. **Post-Promo Strategy Rules Bridge:**
   - Final post-promo cart net payable populates `CartSnapshot.subtotal` fed into `engine_strategy.rs` -> `kernel::extensions::strategy_rules::StrategyRuleSet` (ascending `priority`), enforcing COD advance %, COD suppression, checkout validation, and courier overrides on true net cart totals.

### 5.3 Calculation Modes & Precision (`engine_calc.rs`, `engine_bundles.rs`)
- **Tax-Inclusive / Ex-Tax Unified Contract:**
  - Under `is_tax_inclusive == true`, calculations operate on `tax_inclusive_unit_minor`, clamp against gross, convert back via `rust_decimal` `qty_ratio / (1 + tax_rate_ppm / 1_000_000)` with `LargestRemainder`, and emit:
    - `payable_discount_minor` (`line_discount_minor` / `order_discount_minor` for `TaxCalculationService`), AND
    - exact **ex-GST** `Vec<HsnGstRateDiscount>` (matching `storeos_tax::einvoice::build_nic_einvoice_json_v1_1`, which always subtracts ex-GST `discount_minor` from `taxable_minor`).
- **Standard Line/Order/Shipping (`EACH`, `ACROSS`, `ONCE`):**
  - `FIXED`, `PERCENTAGE`, `PERCENT_WITH_CAP`, `FIXED_UNIT_PRICE` (`max(0, base_unit - tier_rate) * qty`), `FLEXI_RATE` (`first_item + additional * (qty - 1)` capped by `max_quantity`), `PRICE_SACK` (`base >= threshold`).
  - `TIERED_SLAB` (`PromotionTierSlab`): matches highest qualifying slab (`RATE` override, `PERCENT_BPS`, `FIXED_MINOR`, `FREE_QTY`), optional `margin_kind`/`margin_value`, and exact recursive formula:
    - `txn_qty = qualifying_qty - apply_recursion_over`; `free = round_free_qty ? floor(txn_qty / recurse_every_qty) * free_qty : exact`; plus initial `free_qty` when `apply_recursion_over == min_val`.
- **`BUY_GET` (`engine_bundles.rs`):** Reserves **non-target-eligible buy units BEFORE dual-eligible buy+target units**; tracks `remaining_buy_qty` & `remaining_target_qty` per line item to prevent double-counting (unless `allow_buy_item_as_target == true`); supports `MOST_EXPENSIVE_FIRST`, `CHEAPEST_FIRST`, `EVERY_NTH`, and `PROPORTIONAL`.
- **`SET_BUNDLE` (`PromotionSetGroup`):** Uses `HorizontalPicker` (pools all groups before counting/sorting) or `VerticalPicker` (evaluates inside each group independently) across `COUNT`/`PRICE_UNIT_GROSS`/`PRICE_UNIT_NET` packagers.
- **`AUTO_GIFT`:** Emits stock-checked `GiftLineRecommendation` bounded by caller-verified available inventory.

### 5.4 India GST Sec 15(3), Marketplace Split Settlement & Partial Returns (`engine_gst_split.rs`)
- **Pre-Supply Trade Discount (`Section 15(3)(a)` — default):** Computes ex-GST `Vec<HsnGstRateDiscount>` via `LargestRemainder` across `(hsn_code, gst_rate_ppm)` buckets.
- **Post-Supply Cash Discount (`Section 15(3)(b)`):** Leaves GST unchanged (`hsn_gst_shares = []`), emits `post_tax_cash_discount_minor` for invoice grand-total / commercial Credit Note settlement.
- **Marketplace Split Settlement & Idempotent Partial Returns:**
  - Platform-funded/shared promos (`CostBearer::SELLER | PLATFORM | SHARED`) record exact per-seller breakdown in `seller_shares_json`.
  - Split-checkout orders share `deduction_key = "{order_group_id}:{promotion_id}"` so budgets decrement once globally while attributing each seller's sub-order share cleanly.
  - `prorate_return_reversal` allocates two-level `LargestRemainder` across `(line_id, return_qty)` strictly bounded by remaining un-reversed discount and idempotent on `promotion_redemption_reversals.reversal_idempotency_key` (`return_id`/`seller_order_id`). Pre-dispatch cancel always credits back budget/usage; post-delivery return respects `campaigns.restore_budget_on_return` (default `0`).

### 5.5 Atomic D1 Claims, Coupon Hold Consistency, Payment Offer Quotes & Anti-Abuse
- **Batch Code Generation & Consistent Hold Rules (`code_batch_ops.rs`):**
  - Uses `getrandom::getrandom` CSPRNG + complexity floor validation + tenant HMAC blind index (`code_hmac`) + `seal_secret_v2` (`code_sealed`) inserted in `<= 80`-statement D1 chunks.
  - **Hold Consistency Rule:**
    - When `usage_limit == 1` (single-use unique batch code): applying to Cart A atomically transitions `UNUSED -> HELD` (`held_cart_id = cart_a`, `held_until_ms = now + hold_ttl_ms`). Unexpired holds (`held_until_ms > now_ms`) **block stealing by Cart B**; expired holds (`held_until_ms <= now_ms`) reclaim atomically via SQL `WHERE status = 'UNUSED' OR (status = 'HELD' AND held_until_ms <= ?)`.
    - When `usage_limit > 1` (multi-use batch code): skips single-cart `HELD` locks and enforces concurrent counter bounds (`used_count + usage_claims_count + 1 <= usage_limit`) inside checkout claims.
- **Two-Phase Claim / Commit / Release Lifecycle (`redemption_ops.rs`):**
  1. `claim_promotions_for_checkout`: atomic D1 `.batch()` checking `deduction_key`, incrementing `promotions.usage_claims_count`, `campaign_budgets.used_minor`, `campaign_budget_usages.used_minor`, `promotion_codes.usage_claims_count`, inserting `promotion_redemptions` (`CLAIMED`) with `CASE WHEN changes() = 1` / duplicate-PK OCC rollback guard and strict `rows_affected == 1` check.
  2. `commit_claimed_promotions`: atomically transitions `CLAIMED -> COMMITTED` (updating `used_count`, `promotion_codes`, and `payment_offer_quotes -> CONSUMED`).
  3. `release_or_revoke_promotions`: idempotent `WHERE status = 'CLAIMED'` -> `RELEASED` with rollback of budgets & codes (eliminating double-decrement races).
- **Payment Offer Quotes (`payment_offer_quotes`):**
  - `create_payment_offer_quote` creates 15-min HMAC-signed quote against `ItemsPlusShipping` (or `PaymentFee`), validates `order_amount > discount_amount` & `per_card_alias_limit`, and `verify_and_lock_payment_offer` handles gateway BIN/VPA confirmation or applies Admin's `payment_offer_mismatch_policy` (`RejectPayment` vs `DowngradeToFullCapture`).

---

## 6. Crate File Layout (`<= 450` Lines/File, Zero `mod.rs`)

Directory: `C:\Users\satya\Documents\storeos-v2\packages\modules\promotion\`
- `Cargo.toml`, `src/lib.rs` (`#![forbid(unsafe_code)]`)
- `src/migrations.rs` & `src/migrations_secondary.rs` (14 tables + indexes, `<= 450` lines each)
- `src/models.rs`, `src/models_rules.rs`, `src/models_inputs.rs`, `src/models_eval.rs`
- `src/errors.rs` (`thiserror`-derived domain error conversion to `EngineError`)
- `src/validators.rs`, `src/decoders.rs`, `src/decoders_rules.rs`
- `src/repository.rs`, `src/repository_codes.rs`, `src/repository_quotes.rs`
- `src/engine_rules.rs` (AST + temporal `chrono` + payment BIN/UPI/EMI + `VisitPathMatches` + B2B/RTO)
- `src/engine_bundles.rs` (`BuyXGetY` non-target-first + anti-double-dip, `SetGroup` `Horizontal`/`Vertical`, `TieredSlab` recursive/margin, `AutoGift`)
- `src/engine_calc.rs` (5-lane pipeline, speculative `Exclusive`, `BestInLane`, dynamic re-test, `0`-pruning, `is_tax_inclusive`, `FlexiRate`/`PriceSack`/`PercentWithCap`, `LargestRemainder`)
- `src/engine_gst_split.rs` (`Sec 15(3)(a)` HSN+GST, `Sec 15(3)(b)` cash discount, multi-seller `CostBearer`, two-level return reversal)
- `src/engine_strategy.rs` (`store_strategy_rules` -> `kernel::extensions::strategy_rules` bridge on post-promo subtotal)
- `src/catalog_materializer.rs`, `src/crud_campaigns.rs`, `src/crud_promotions.rs`, `src/code_batch_ops.rs`
- `src/redemption_ops.rs`, `src/payment_quote_ops.rs`, `src/export_xlsx.rs`, `src/service.rs`
- Real SQLite + `RaceSqlStore` OCC tests: `src/test_sqlite.rs`, `src/tests_rules_ast.rs`, `src/tests_lanes_calc.rs`, `src/tests_gst_marketplace.rs`, `src/tests_payment_security_occ.rs`, `src/tests_cross_module_e2e.rs`

---

## 7. Mandatory Completion Gates (Run After Every Edit Pass)

1. Zero `mod.rs`; EVERY `.rs` file strictly `<= 450` lines; zero `.unwrap()`/`.expect()`/`panic!()` outside tests; zero `[i]` indexing; `#![forbid(unsafe_code)]`; **zero competitor brand names anywhere inside `packages/`**.
2. `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings).
3. `cargo test --workspace --offline` (100% pass across all crates).
4. `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (clean Edge WASM compile).
