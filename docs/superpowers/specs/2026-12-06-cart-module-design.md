# StoreOS V2 — `cart` Module (`storeos-cart`) Architecture & 20-Repo Parity Spec

**Date:** 2026-12-06  
**Crate Path:** `packages/modules/cart` (`storeos-cart`)  
**Status:** Approved for Implementation (Stage 1 20-Repo Audit Completed)  
**Target Environment:** Cloudflare Workers (`wasm32-unknown-unknown`), Cloudflare D1 SQLite (OCC safe, `<= 90` params/stmt, `<= 100` stmts/batch, integer `D1_MAX_SAFE_INT` minor units), Native Rust Async Runtime (`--offline`)

---

## 1. Mission & Positioning

`storeos-cart` is the authoritative basket, pricing-totals, adjustment/tax ledger, multi-seller split-checkout preparation, guest-to-customer session merge, B2B procurement validation, abandoned-cart recovery, and 1-click reorder engine for **StoreOS V2**.

It synthesizes **100% `Medusa.js` Cart module + core-flows parity** with security, concurrency, compliance, and omnichannel capabilities audited across the 20 local reference ecosystems:

- **Medusa (`cart` + `core-flows/cart`):** Full 9-entity normalized data model (`Cart`, `LineItem`, `LineItemAdjustment`, `LineItemTaxLine`, `ShippingMethod`, `ShippingMethodAdjustment`, `ShippingMethodTaxLine`, `Address`, `CreditLine`), tax-inclusive vs tax-exclusive totals engine (`decorate_cart_totals`), cart workflows (`create`, `add`, `update_line`, `remove_line`, `update_cart`, `refresh_items`, `refresh_shipping`, `update_promotions`, `transfer_customer`, `credit_lines`, `complete`).
- **StoreOS V1 (`re stotre os`):** Zero client price trust (`assert_authoritative_cart_totals` / `PriceTampered`), B2B MOQ enforcement, WhatsApp 1-click `/c/{token}` reorder links, monotonic abandoned win-back stages (`1=30m`, `2=2h`, `3=6h`), loyalty adjustments, and Advance-COD / free-shipping progress meters.
- **Mercur (`workflows/cart`):** Multi-seller basket validation, per-seller fulfillment split (`OrderGroup` vs single `Order`), `shipping_profile_id` coverage validation, automatic orphan seller shipping-method cleanup, seller-scoped vs platform-wide promo enforcement, and sequential weighted proportional credit-line allocation (`allocate_credit_lines_across_sellers`).
- **Saleor (`checkout`):** `completing_started_at_ms` completion claim fence, `authorize_status` & `charge_status` payment reconciliation (`NONE | PARTIAL | FULL | OVERCHARGED`), Click & Collect (`collection_point_id`) delivery method reconciliation, and external shipping method snapshot IDs.
- **Solidus (`order_merger`, `order_mutex`):** Short-TTL atomic DB lock (`cart_locks`) paired with linearizable `LockCoordinator`, plus currency-matched line merge with custom comparison checksum (`line_checksum_sha256`) so personalized/gift-wrapped lines never collapse together.
- **Spree (`api/v3/store/carts*`):** Dedicated sub-resources & security fences — signed-in ownership required to apply `StoreCredit`, paired `(kind, value)` copy-snapshot for cart tax identifier (`GSTIN` / `VAT`), B2B `po_number` + `po_document_ref`, `company_id` & `preferred_stock_location_id`, `use_shipping` billing address copy, completion fence during read (`show`), returning-shopper `sweep_cart_health` (`warnings[]` without failing reads), and idempotent split-checkout `OrderGroup` responses.
- **Vendure (`order-calculator`, `order-merger`, `stock-lock-order`):** Deterministic sorted variant/location lock ordering (`sort_stock_lock_keys`) eliminating AB-BA deadlocks, independent `recalculate_shipping` vs `recalculate_shipping_promotions` refresh flags.
- **Shopware (`CartContextHasher`, `Processor`, `CartReorderRoute`):** Canonical SHA-256 `context_hash_sha256` verifying zero cart drift between buyer review and checkout completion, plus reorder product-only filtering (`LineKind::Product` only — never cloning historical discount/credit lines).
- **EverShop (`cartRecovery`, `cartRecoveryToken`, `cartSession`):** **Email-scanner-safe 2-step abandoned recovery** (`inspect_recovery_link` read-only -> `confirm_restore_recovery_link` single-use consume), plus sign-out session release (`release_cart_session`) preventing shared-device PII/cart leaks.
- **Odoo & ERPNext & OroCommerce (`website_sale`, `quotation`, `CheckoutBundle`):** Guest-to-customer transfer & abandoned delay eligibility checks, B2B quote export snapshot, kit/bundle parent-child line links (`parent_line_item_id`), `min_order_total_minor` / `max_order_total_minor` & company `single_order_limit_minor` / approval threshold readiness states (`PendingApproval`).

---

## 2. Explicit Medusa Gaps Fixed in `storeos-cart`

1. **Strict Payment-to-Total Verification (`PAYMENT_TOTAL_MISMATCH`):** Unlike Medusa `completeCartWorkflow` (which authorizes whatever stale amount sits on a payment session without comparing against `cart.total`), `storeos-cart` verifies `context_hash_sha256` and exact payable total (`VerifiedServerAmount` / Advance-COD threshold) before allowing completion.
2. **Client Price / `is_custom_price` Escalation Prevention:** Storefront actors (`Actor::PublishableStorefront`) are hard-blocked from enabling `is_custom_price` or overriding DB prices (`EngineError::Forbidden` / `EngineError::PriceTampered`). Only authorized merchant/admin actors can apply custom prices, and `unit_price_minor <= unit_mrp_minor` is enforced when MRP is set.
3. **Zero-Float Exact Decimal Engine:** Every calculation (tax-inclusive extraction, proportional credit split, multi-rate GST/VAT lines, discount proration) uses `rust_decimal` (`MidpointAwayFromZero` / banker rounding per currency config) + checked `i64` / `i128` minor units (`rate_ppm` with `1_000_000 = 100%`). No `f32`/`f64`.
4. **D1 Atomic OCC & Bounded Statements:** Every `UPDATE` increments `version = version + 1` with `WHERE shop_id = ? AND id = ? AND version = ? RETURNING id` plus outbox atomicity guard (`AND changes() = 1` or D1-safe single batch verification), chunking queries to `<= 90` `?` params and `<= 100` statements per atomic batch.
5. **Email-Scanner-Safe Recovery & Logout Session Isolation:** Recovery tokens store only `sha256` digests, do not consume on `GET`, bind customer carts to customer login, and allow explicit session detachment on sign-out.
6. **Multi-Seller Split Coverage & Automatic Orphan Shipping Cleanup:** Removing/updating a seller's last item automatically cleans orphaned shipping methods and preserves proportional credit-line allocation with deterministic remainder distribution.

---

## 3. Kernel, RBAC, Events & Link Registry Extensions

### 3.1 `storeos-kernel` Updates
- **`types/ids.rs` Typed IDs:** Add `CartLineItemId` (`"cali"`), `CartLineAdjustmentId` (`"cala"`), `CartLineTaxLineId` (`"calt"`), `CartShippingMethodId` (`"casm"`), `CartShippingAdjustmentId` (`"casa"`), `CartShippingTaxLineId` (`"cast"`), `CartAddressId` (`"caaddr"`), `CartCreditLineId` (`"cacl"`), `CartPromoCodeId` (`"capr"`), `CartRecoveryTokenId` (`"cartok"`), `ReorderLinkId` (`"reord"`).
- **`events.rs` `DomainEvent` Variants:**
  - `CartCreated { shop_id: ShopId, cart_id: CartId, currency_code: CurrencyCode, customer_id: Option<CustomerId> }`
  - `CartUpdated { shop_id: ShopId, cart_id: CartId, customer_id: Option<CustomerId>, version: i64 }`
  - `CartLineMutated { shop_id: ShopId, cart_id: CartId, line_item_id: CartLineItemId, variant_id: Option<VariantId>, quantity: i64 }`
  - `CartTransferred { shop_id: ShopId, cart_id: CartId, from_customer_id: Option<CustomerId>, to_customer_id: CustomerId }`
  - `CartMerged { shop_id: ShopId, source_cart_id: CartId, target_cart_id: CartId, customer_id: CustomerId }`
  - `CartCompleted { shop_id: ShopId, cart_id: CartId, order_id: Option<OrderId>, total_minor: Paise }`
  - `CartAbandonedWinbackAdvanced { shop_id: ShopId, cart_id: CartId, stage: u8, channel: String }`
  - `CartRecoveryRestored { shop_id: ShopId, source_cart_id: CartId, restored_cart_id: CartId }`
- **`rbac.rs` & `presets.rs`:**
  - Add `"cart"` (with `"read" | "write" | "create" | "update" | "delete" | "recover" | "complete"`) to `CORE_POLICY_RESOURCES`.
  - Allow `"store_cart"` `"read" | "write"` (already present for Customer & Guest; preserve!) and gate B2B company/credit/custom-price ops strictly inside service layer.
  - Add `"cart:read"`, `"cart:write"` to appropriate staff presets (`CatalogOps` read/list carts, `SupportAgent` / `OrderManager` read/update/recover, `Marketer` abandoned winback read/recover).
- **`rbac_filter.rs`:** Register field filter policies redacting `session_token_sha256`, internal cost/risk flags, or admin metadata from storefront responses.

### 3.2 `storeos-mod-common` Link Registry
Add decoupled graph links:
- `cart` <-> `sales_channel` (`cart.sales_channel_id` -> `sales_channel.id`)
- `cart` <-> `region` (`cart.region_id` -> `region.id`)
- `cart` <-> `customer` (`cart.customer_id` -> `customer.id`)
- `cart` <-> `company` (`cart.company_id` -> `company.id`)
- `cart` <-> `payment_collection` (`payment_collection` via cart link)
- `cart` <-> `order` / `order_group` (`cart.completed_order_id`, `cart.completed_order_group_id`)
- `cart_line_item` <-> `product_variant` (`variant_id`), `seller` (`seller_id`)
- `cart_shipping_method` <-> `shipping_option` (`shipping_option_id`), `stock_location` (`collection_point_id`)

---

## 4. Database Schema (D1 SQLite, Prefix `cart_*`)

13 normalized tables with strict `shop_id` tenant scoping, `D1_MAX_SAFE_INT` minor integers, ISO-8601/ms epoch ints, and composite indexes:

1. `carts`: Core aggregate header, B2B PO & company refs, guest token SHA-256, tax identifier override snapshot, free-shipping threshold, `status` (`ACTIVE | COMPLETED | ABANDONED | MERGED`), `context_hash_sha256`, `completion_claimed_at_ms`, `abandoned_winback_stage`, `completed_order_id`, `completed_order_group_id`, `last_op_id`, `version`, `expires_at_ms`, `metadata_json`, timestamps + soft delete. Unique `(shop_id, session_token_sha256)` when not null.
2. `cart_addresses`: Normalized shipping & billing addresses (`address_kind = 'SHIPPING' | 'BILLING'`), optional `customer_address_id` provenance, unique active per `(shop_id, cart_id, address_kind)`.
3. `cart_line_items`: Full product/variant/seller/profile/HSN snapshot, purchase bounds (`min_purchase`, `max_purchase`, `purchase_steps`), `unit_price_minor`, `compare_at_unit_price_minor`, `unit_mrp_minor`, `parent_line_item_id`, `line_kind`, `line_checksum_sha256`, flags (`requires_shipping`, `is_discountable`, `is_giftcard`, `is_tax_inclusive`, `is_custom_price`, `is_custom_or_preorder`, `on_sale_excluded_from_promo`), `version`, metadata.
4. `cart_line_item_adjustments`: Promotion/manual discounts attached to line items (`amount_minor >= 0`, `is_tax_inclusive`, `promotion_id`, `code`, `seller_id`, `provider_id`).
5. `cart_line_item_tax_lines`: Tax rate (`rate_ppm`), fixed or computed tax minor, `tax_component` (`CGST | SGST | IGST | CESS | VAT | STANDARD`), `tax_rate_id`, `provider_id`, `data_json`.
6. `cart_shipping_methods`: Selected shipping options (`seller_id`, `shipping_option_id`, `shipping_profile_id`, `collection_point_id`, `external_shipping_method_id`, `amount_minor >= 0`, `is_tax_inclusive`, `data_json`).
7. `cart_shipping_method_adjustments`: Shipping promotion discounts (`amount_minor >= 0`, `is_tax_inclusive`, `promotion_id`, `code`, `seller_id`).
8. `cart_shipping_method_tax_lines`: Shipping tax lines (`rate_ppm`, `tax_component`, `provider_id`).
9. `cart_credit_lines`: Applied store credits, gift cards, loyalty points, company credit allocations (`kind`, `reference`, `reference_id`, `code_or_label`, `amount_minor > 0`).
10. `cart_promotion_codes`: Explicit entered + automatic promotion codes tracked per cart with `seller_id` scope tag.
11. `cart_locks`: Short-TTL atomic lease row (`shop_id`, `cart_id`, `owner_token`, `acquired_at_ms`, `expires_at_ms`) for DB-level mutual exclusion alongside `LinearizableLock`.
12. `cart_recovery_tokens`: Salted `token_sha256`, `stage` (`1..=3`), `channel`, `expires_at_ms`, `consumed_at_ms`, `consumed_by_cart_id`.
13. `cart_reorder_links`: Salted `token_sha256`, `source_order_id`, `customer_id`, `items_snapshot_json`, `max_uses`, `used_count`, `expires_at_ms`.
14. `cart_idempotency_keys`: `(shop_id, idempotency_key)` -> `operation`, `request_hash`, `response_json`, `created_at_ms`, `expires_at_ms`.

---

## 5. Modular File Layout (`packages/modules/cart/src/`, Every File `<= 450` Lines, Zero `mod.rs`)

- `lib.rs`: `#![forbid(unsafe_code)]` module exports + `CartModuleService` unified facade re-export.
- `errors.rs`: Typed `CartModuleError` (`thiserror`) cleanly converting into `EngineError`.
- `migrations.rs`: `SCHEMA_VERSION`, idempotent `DDL_STATEMENTS`, `apply_migrations`.
- `models.rs`: Core enums (`CartStatus`, `AddressKind`, `CartLineKind`, `CreditLineKind`, `RecoveryChannel`, `RecoveryDecisionKind`, `PaymentCoverageStatus`, `CheckoutReadinessStatus`, `PromotionActionKind`) + primary aggregate DTOs (`CartDto`, `HydratedCartDto`, `CartAddressDto`, `CartLineItemDto`, `CartShippingMethodDto`, `CartAdjustmentDto`, `CartTaxLineDto`, `CartCreditLineDto`, `CartTotalsBreakdown`, `LineItemTotalsBreakdown`, `ShippingMethodTotalsBreakdown`, `SellerSplitSummary`).
- `models_ops.rs`: DTOs for locks, recovery tokens, reorder links, checkout readiness, checkout preview, split-checkout plan, quote export snapshot, sweep warnings, abandoned cart candidates.
- `inputs.rs`: All request/command/filter structs (`CreateCartInput`, `UpdateCartInput`, `AddCartLineInput`, `UpdateCartLineInput`, `UpsertCartAddressInput`, `AddShippingMethodInput`, `ApplyCreditLineInput`, `EvaluatePreviewInput`, `CompleteCartValidationInput`, `MergeCartsInput`, `IssueRecoveryTokenInput`, `IssueReorderLinkInput`, `CartFilter`, `SweepHealthCatalogState`).
- `validators.rs`: Currency validation, minor-unit/D1 bounds (`Paise::validate_d1_safe`), purchase step & MOQ (`(qty - min) % step == 0`), Legal Metrology MRP check, GSTIN/VAT pair check, session token hashing (`constant_time_eq`), pincode validation (`lookup_india_pincode`), custom price actor enforcement, metadata size/key hygiene.
- `engine_totals.rs`: **Zero-float exact `rust_decimal` totals engine** computing all 32 Medusa cart totals, per-line totals, shipping totals, tax-inclusive extraction, tax-exclusive summation, double-tax-free discount handling, credit-line offsets, free-shipping meter, and COD/Prepaid split.
- `engine_context_hash.rs`: Deterministic `CartContextHasher` (`SHA-256` canonical serialization of currency, addresses, lines + adjustments + taxes + checksums, shipping methods + collection points, credits, tax identifier), plus solidus/vendure line matching & merge planner (`plan_cart_merge`) and sorted stock lock ordering (`sort_stock_lock_keys`).
- `engine_splits.rs`: Mercur + Spree V3 multi-seller validation (`validate_seller_shipping_coverage`, `find_orphan_shipping_methods`), sequential weighted proportional `allocate_credit_lines_across_sellers`, seller split plan construction, and B2B order amount limit / approval threshold / payment coverage readiness evaluation (`evaluate_checkout_readiness`).
- `decoders.rs` & `decoders_ops.rs`: Fail-closed SQLite row decoders for all 14 tables.
- `repository.rs` & `repository_ops.rs`: Parameter-bounded D1 read/write queries (`hydrate_cart`, paginated `list_carts`, batch child loading chunked `<= 90` params, OCC versioned mutations, atomic outbox + idempotency helpers).
- `service_crud.rs`: `create_cart`, `retrieve_cart`, `list_and_count_carts`, `update_cart` (with currency/region/shipping-to-billing copy, completion fence), `transfer_cart_customer` (ownership transfer + email override rule), `release_cart_session` (logout cleanup), `abandon_or_delete_cart`, `merge_guest_cart_into_customer`.
- `service_items_shipping.rs`: `add_line_items`, `update_line_item`, `remove_line_items` (with automatic orphan seller shipping cleanup!), `add_shipping_method`, `remove_shipping_method`, `apply_or_remove_credit_line`, `replace_adjustments_and_tax_lines`.
- `service_orchestration.rs`: `evaluate_checkout_preview` (price tamper shield + promo hooks + free-shipping + COD pincode check + extensions), `validate_and_claim_completion` (lock acquisition + context hash verification + seller/shipping/tax/B2B/payment-coverage verification + completion claim fence), `finalize_cart_completed_occ` (OCC completion + outbox), `release_completion_claim`, `sweep_cart_health` (unbuyable lines + expired coupon sweep returning `warnings[]`), `export_b2b_quote_snapshot`.
- `service_recovery.rs`: `list_abandoned_carts_for_winback`, `advance_winback_stage`, `issue_recovery_token`, `inspect_recovery_link` (scanner-safe read-only), `confirm_restore_recovery_link` (single-use atomic restore/merge), `issue_reorder_link` (Product-only snapshot filter per Shopware!), `redeem_reorder_link`.
- `service.rs`: Clean public `CartModuleService` facade delegating all operations cleanly, plus `redact_for_actor`.
- `test_sqlite.rs`, `tests_totals_security.rs`, `tests_lifecycle_merge.rs`, `tests_multiseller_recovery.rs`: Real SQLite (`rusqlite` `RealSqliteStore`) + concurrency `RaceSqlStore` TDD suites covering every edge case!

---

## 6. Verification Acceptance Criteria

1. Zero `.rs` files exceeding `450` lines; zero `mod.rs` files; zero competitor strings in `packages/*`.
2. `#![forbid(unsafe_code)]`; zero `.unwrap()` / `.expect()` / `panic!()` / `slice[i]` in non-test code.
3. Full real-SQLite test suite verifying:
   - Exact totals parity (tax-exclusive, tax-inclusive, line + shipping discounts, double-tax avoidance on inclusive items, JPY 0-decimal & BHD 3-decimal & INR 2-decimal rounding).
   - Client price tamper detection, `is_custom_price` storefront privilege escalation block, MRP cap violation block, MOQ & step increment bounds.
   - Multi-seller split plan, sequential proportional credit-line allocation (exact sum, zero rounding loss), orphan shipping cleanup on item deletion, Click & Collect clearing, COD blocked pincode check.
   - `CartContextHasher` mismatch rejection, `PAYMENT_TOTAL_MISMATCH` block, completion claim fence (`completion_claimed_at_ms`), OCC race double-complete conflict under `RaceSqlStore`.
   - Solidus/Vendure custom checksum merge + cross-currency block + logout session isolation.
   - EverShop scanner-safe 2-step recovery + login check + single-use replay rejection + StoreOS V1 /c/ reorder product-only filter + returning-shopper health sweep warnings.
   - B2B single-order limit / approval threshold / PO number + doc ref / paired GSTIN tax-identifier enforcement.
4. `cargo clippy --workspace --all-targets --offline -- -D warnings` (exit 0).
5. `cargo test --workspace --offline` (exit 0, 0 failures, 0 skipped).
6. `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (exit 0).
