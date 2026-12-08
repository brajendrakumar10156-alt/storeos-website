# StoreOS V2 Orchestrator Phase 1: Complete Backend HTTP API Gateway Plan

> **For agentic execution:** Execute sequentially Task 1 → Task 10 with strict Red-Green-Refactor TDD (`superpowers:test-driven-development`). After each task, verify single-surface compilation (`surface-commerce` + `surface-billing-ops`), workspace tests, and `<= 450` lines/file rule.

**Goal:** `packages/storeos` (`storeos-orchestrator`) mein baaki saare missing Section 5 HTTP API routes implement karna across all `27` existing Rust domain modules (`auth`, `store`, `region`, `currency`, `sales_channel`, `product`, `inventory`, `stock_location`, `pricing`, `promotion`, `customer`, `gift_card`, `loyalty`, `subscription`, `cart`, `order`, `fulfillment`, `tracking`, `payment`, `tax`, `file`, `notification`, `mailbox`, `user`, `rbac`, `api_key`, `platform_billing`) taaki har domain service live HTTP endpoint aur UI-ready contract ke saath wired ho — Cloudflare Workers **`64 MiB` uncompressed** WASM limit & fast `< 1s` cold-start discipline ke andar.

**Spec:** [`2026-12-07-storeos-orchestrator-design.md`](../specs/2026-12-07-storeos-orchestrator-design.md) (`Section 5 API Surface`, `Section 3 Feature Gating`, `Section 4 Gateway Security`).

**Architecture:**
- **`0 mod.rs` & `<= 450` lines/file:** Saari nayi route files `packages/storeos/src/routes/<name>.rs` ke roop mein hongi aur `packages/storeos/src/routes.rs` mein declare hongi. Existing `admin_core.rs` (`381` lines) aur `admin_ops.rs` (`371` lines) limit ke paas hain, isliye nayi routes clean domain-grouped sub-routers mein jaayengi.
- **2-Worker Cloudflare Surface Split (`< 64 MiB` Uncompressed Each, Fast Cold-Start):**
  - `#[cfg(feature = "surface-commerce")]`: `storefront_catalog`, `storefront_orders_subs` (Customer/Order), commerce routes inside `admin_store` (`region`, `currency`, `sales_channel`), `admin_catalog`, `admin_inventory`, `admin_pricing_promo`, `admin_customers_retention` (`Loyalty`), `admin_orders_ops`, `admin_fulfillments_ops`, `admin_finance_ops` (`payment` half), `vendor_extra`, `rider_extra`.
  - `#[cfg(feature = "surface-billing-ops")]`: `admin_subscriptions`, `storefront_subscriptions`, `admin_comms_mail` (`mailbox` routes), `platform_extra` (`PlatformBillingService` controls/coupons/tenants/fees/snapshots/payouts), platform mail/notification policies.
  - **Shared (Ungated on both surfaces):** `auth_extra`, `admin_store` (store/domains/company/brand/policies/redirects/sequences), `admin_access` (`user`, `rbac`, `api_key`), `admin_comms` (`notification`), `admin_finance_ops` (`tax`, `file`), `/platform/heavy-jobs/{id}`.
- **Request/Response Contract:**
  - Success JSON: `ApiResponse::{ok, created, paged, with_replay_status}` (`{ "data": ..., "request_id": "...", "cursor": ..., "has_more": false }`).
  - Redaction & Security: Har DTO serialization `to_filtered_api_value(&ctx, &dto, &disallowed_fields)` ke through jaata hai (secrets, `cogs_minor`, `internal_note`, `private_metadata` strip hote hain).
  - Auth & RBAC Guards: Har `/admin/*` handler apni first line mein exact `CORE_POLICY_RESOURCES` key par `admin.guard_read(res, "read")` / `admin.guard_write(res, op)` call karta hai (`MerchantAdminCtx` fail-closed + cookie CSRF). Har `/platform/*` handler `PlatformAdminCtx` + `guard_platform_{read,write}` use karta hai. Har `/store/*` customer route `ctx.actor.customer_id()` require karta hai aur cross-customer IDOR par `404 NotFound` mask karta hai.
  - Idempotency & OCC: Financial/stateful mutations (`payments`, `refunds`, `payouts`, `transfers`, `gift-cards/issue`, `subscriptions`) `with_idempotency` ya `expected_version` OCC check enforce karte hain.
- **Offline Cargo Discipline:** Har command `$env:CARGO_INCREMENTAL='0'` aur `--offline` flags ke saath chalega. Zero `unwrap()`, zero `expect()`, zero `[i]` indexing production code mein.

---

## Review Focus (Top 5 Failure Modes & Owning Tests)

1. **Cross-Customer / Cross-Tenant IDOR Leakage (`/store/orders/{id}`, `/store/subscriptions/{id}`, `/vendor/*`, `/rider/tasks*`):** Agar authenticated customer A customer B ka `order_id` ya `subscription_id` fetch/mutate kare, response `404 NOT_FOUND` hona chahiye (`mask_cross_tenant_error`), `200`/`403` leak nahi.
   - *Covered in:* Task 3 (`storefront_customer_order_idor_returns_404`) aur Task 9 (`vendor_and_rider_cross_entity_idor_returns_404`).
2. **Storefront Product Search & Draft/Window Visibility Bypass (`GET /store/products?q=`, `GET /store/products/{id_or_handle}`):** Draft, archived, ya future `release_at_ms` wale products query params (`q`, `category_id`, `collection_id`) ya direct handle lookup se leak nahi hone chahiye; hidden fields (`cogs_minor`, `internal_note`) redact hone chahiye.
   - *Covered in:* Task 2 (`storefront_search_filters_and_hides_draft_or_future_products`).
3. **RBAC Resource Name Mismatch Blocking Real Staff Roles (`403 Forbidden`):** Handlers ko sirf exact `packages/core/kernel/src/rbac.rs` `CORE_POLICY_RESOURCES` strings (`product`, `inventory_item`, `price_set`, `campaign`, `promotion`, `store_domain`, `rbac_role`, `api_key`, etc.) use karni chahiye; non-privileged `Catalog`/`Support` preset token se unauthorized write `403` aur authorized read `200` aana chahiye.
   - *Covered in:* Task 5 (`staff_catalog_preset_can_edit_products_but_blocked_from_billing_and_rbac`).
4. **Cloudflare 2-Worker Feature Isolation Break & `> 64 MiB` WASM Bloat:** Koi galti se `surface-commerce`-only crate ungated route file mein import ho gaya toh `surface-billing-ops` single-feature build fail ho jayegi, aur `.wasm` size Cloudflare ke **`64 MiB` (`67,108,864` bytes) uncompressed** ceiling se kaafi neeche rehna chahiye (`opt-level = "z"` for `< 1s` startup).
   - *Covered in:* Task 10 (`dual_surface_feature_matrix_and_wasm_budget_pass`).
5. **Cookie-Based Session CSRF / Unverified Payment Offer / Secret Key Leakage (`/auth/mfa/*`, `/admin/api-keys`, `/admin/mailbox/providers`):** Browser cookie session bina CSRF header ke POST reject hona chahiye, aur API responses mein `secret_hash`, `api_secret`, `signing_secret`, `password_hash` kabhi serialize nahi hone chahiye.
   - *Covered in:* Task 1 (`auth_refresh_revocation_and_mfa_challenge_flow`) & Task 9 (`access_and_mailbox_responses_never_leak_raw_secrets`).

---

## Pre-Execution Interfaces & File Layout

| File | Surface Gate | Owns Domain Crates | Target Max LOC |
| :--- | :--- | :--- | :--- |
| `src/routes/auth_extra.rs` | Ungated | `storeos_auth` (OTP, OAuth, MFA, Password Reset, Verify, Refresh) | `<= 360` |
| `src/routes/storefront.rs` + `src/routes/storefront_catalog.rs` | `surface-commerce` | `storeos_product`, `storeos_store`, `storeos_stock_location` | `<= 350` each |
| `src/routes/storefront_orders_subs.rs` | `surface-commerce` | `storeos_cart`, `storeos_fulfillment`, `storeos_promotion`, `storeos_gift_card`, `storeos_customer`, `storeos_order`, `storeos_subscription` | `<= 420` |
| `src/routes/admin_store.rs` | Store ungated + channel/region/fx `surface-commerce` | `storeos_store`, `storeos_region`, `storeos_currency`, `storeos_sales_channel` | `<= 420` |
| `src/routes/admin_catalog.rs` | `surface-commerce` | `storeos_product` (Variants, Matrix, Options, Categories, Collections, Tags, Attributes, PIM, Smart Views, Combos) | `<= 430` |
| `src/routes/admin_inventory.rs` | `surface-commerce` | `storeos_inventory`, `storeos_stock_location` (Lots, FEFO, Suppliers, Geofence, Holidays, EDD, Zones) | `<= 420` |
| `src/routes/admin_pricing_promo.rs` | `surface-commerce` | `storeos_pricing`, `storeos_promotion` | `<= 410` |
| `src/routes/admin_customers_retention.rs` | `surface-commerce` | `storeos_customer`, `storeos_gift_card`, `storeos_loyalty`, `storeos_subscription` | `<= 430` |
| `src/routes/admin_orders_ops.rs` | `surface-commerce` | `storeos_order` (Drafts, Changes/Edits, B2B Approve, Pack, Cancel, Returns, QC, Claims, Exchanges, Policy, RTO) | `<= 420` |
| `src/routes/admin_fulfillments_ops.rs` | `surface-commerce` | `storeos_fulfillment`, `storeos_tracking` (Zones, Options, Slabs, AWB, Slips, Manifests, NDR, RVP, Tasks, Riders, Vehicles) | `<= 420` |
| `src/routes/admin_finance_ops.rs` | Tax/Files ungated + Payment `surface-commerce` | `storeos_payment`, `storeos_tax`, `storeos_file` | `<= 420` |
| `src/routes/admin_comms.rs` + `src/routes/admin_comms_mail.rs` | Notif ungated + Mail `surface-billing-ops` | `storeos_notification`, `storeos_mailbox` | `<= 380` each |
| `src/routes/admin_access.rs` | Ungated | `storeos_user`, `storeos_rbac`, `storeos_api_key` | `<= 410` |
| `src/routes/vendor_extra.rs` + `src/routes/rider_extra.rs` | `surface-commerce` | Vendor & Rider portal workflows + `stock_location`/`pricing`/`order`/`tracking` | `<= 340` each |
| `src/routes/platform_extra.rs` | `surface-billing-ops` + `/platform/heavy-jobs/{id}` ungated | `storeos_platform_billing`, `storeos_mailbox` (admin policy), `storeos_notification` (admin policy) | `<= 380` |

> **Rule note:** Agar koi individual file write karte waqt `~410` lines touch kare, turant 2 clean sibling files (`*_ext.rs` / `*_ops.rs`) mein split karein — `450` lines kabhi cross nahi karni.

---

### Task 1: Auth Extended Routes (`routes/auth_extra.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/routes/public_auth.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/auth_extra.rs`, `packages/storeos/src/tests_phase1_auth_storefront.rs`

**Interfaces to use:**
- `AuthService::refresh_token(store, ctx, policy, scope, current_jwt, jwt_secret, now_ms)` (`storeos_auth::service`)
- `AuthService::verify_mfa_challenge_and_issue_token(...)`, `MfaService::{start_mfa, enable_totp_factor, disable_mfa}`
- `OtpService::{configure_otp_provider, create_otp_challenge, verify_otp_challenge}`
- `OAuthService::{begin_oauth_redirect, consume_oauth_state, link_and_issue_oauth_identity}` (verify exact callback fn name in `oauth_service.rs` lines 231-435 before editing!)
- `PasswordResetService::{create_password_reset_token, complete_password_reset}`
- `VerificationService::{request_verification, confirm_verification}`

**Steps:**
1. Inspect `oauth_service.rs:231-350` & `mfa_service.rs:201-320` for exact `complete_oauth` / `verify_totp` signatures before writing code.
2. **Red Test (`tests_phase1_auth_storefront.rs`):** Write failing tests:
   - `auth_otp_send_verify_and_cooldown_rate_limit`
   - `auth_refresh_revocation_and_mfa_challenge_flow`
   - `auth_password_reset_single_use_and_verification_confirm`
   Run `$env:CARGO_INCREMENTAL='0'; cargo test -p storeos-orchestrator --offline auth_otp_send_verify` -> FAIL (404).
3. **Implement `routes/auth_extra.rs`:** Wire `/auth/{actor_type}/otp/{send,verify}`, `/auth/otp/provider` (`MerchantAdminCtx`), `/auth/oauth/{provider}/{start,callback}`, `/auth/oauth/provider` (`MerchantAdminCtx`), `/auth/mfa/{start,enable,challenge/verify,disable}`, `/auth/password/{reset-request,reset}`, `/auth/verify/{request,confirm}`. Fix `/auth/token/refresh` in `public_auth.rs` to delegate to `AuthService::refresh_token` and merge `auth_extra_router()` in `lib.rs`.
4. **Green & Verify:** Run `auth_otp_send_verify`, `auth_refresh_revocation`, `auth_password_reset` tests -> PASS.

---

### Task 2: Storefront Catalog, Search & Pickup Routes (`routes/storefront.rs`, `routes/storefront_catalog.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/routes/storefront.rs`
- Create: `packages/storeos/src/routes/storefront_catalog.rs`

**Interfaces to use:**
- `ProductQueries` / `ProductService::{list_and_count_products, retrieve_product, compute_facet_buckets, list_and_count_categories, list_tags, resolve_redirect}`
- `StockLocationService::{list_public_pickup_locations, resolve_locations_for_destination}`
- `StoreRedirectService::resolve_path`

**Steps:**
1. **Red Test (in `tests_phase1_auth_storefront.rs`):** Add `storefront_search_filters_and_hides_draft_or_future_products` & `storefront_facets_categories_redirects_and_pickup_locations` asserting `GET /store/products?q=Kurta&category_id=...` returns matching active product, excludes Draft/future products, strips `cogs_minor`/`internal_note`, and `GET /store/facets` returns computed facet buckets. Run -> FAIL (`q` ignored / 404).
2. **Implement:**
   - Extend `list_products_handler` in `storefront.rs` to parse `StoreProductQuery` (`q`, `category_id`, `collection_id`, `tag_id`, `product_type_id`, `attribute_key`, `attribute_value`, `cursor`, `limit`) into `ProductFilter`.
   - Create `storefront_catalog.rs` with `GET /store/products/{id_or_handle}` (try ULID `ProductId::parse`, else query active handle via repo/filter + enforce `StorefrontCtx` publish window), `GET /store/facets`, `GET /store/categories`, `GET /store/tags`, `GET /store/redirects/resolve`, `GET /store/locations/pickup`, `POST /store/shipping/resolve-pincode`. Merge into `storefront_router()`.
3. **Green & Verify:** Run tests -> PASS.

---

### Task 3: Storefront Cart, Customer, Orders & Subscriptions (`routes/storefront_orders_subs.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/routes/storefront.rs`
- Create: `packages/storeos/src/routes/storefront_orders_subs.rs`

**Interfaces to use:**
- `CartModuleService::{update_cart, update_or_remove_line_item, add_shipping_method, apply_credit_line, sync_adjustments_and_tax_lines, inspect_recovery_link, confirm_restore_recovery_link, redeem_reorder_link}`
- `FulfillmentQuotingService::quote_shipping_for_cart`, `PromotionService::evaluate_cart_authoritative`, `GiftCardService::verify_and_quote`
- `CustomerService::{update_self_profile, list_customer_addresses, upsert_customer_address, delete_customer_address, add_wishlist_item, list_wishlist}`
- `OrderModuleService::{list_orders, get_order, get_order_redacted_json, swap_cod_to_upi_occ, request_return}`
- `SubscriptionService::{list_plans, subscribe_customer, confirm_initial_checkout, list_subscriptions, retrieve_subscription, pause_subscription, resume_subscription, skip_next_cycle, cancel_subscription}`

**Steps:**
1. **Red Test (in `tests_phase1_auth_storefront.rs`):** Add:
   - `storefront_cart_line_patch_delete_and_promo_quote_flow`
   - `storefront_customer_profile_address_wishlist_and_subs`
   - `storefront_customer_order_idor_returns_404`
   Run -> FAIL (404).
2. **Implement `routes/storefront_orders_subs.rs`:** Enforce `ctx.actor.customer_id()` on `/store/customers/me*`, `/store/orders*` (or guest token lookup endpoint `POST /store/orders/guest-lookup`), `/store/subscriptions*`; enforce cart ownership (`customer_id` / `session_token` check) on cart mutations; mask foreign entity IDs via `mask_cross_tenant_error(..., "order" | "subscription", &id)` into `404`. Split into `storefront_orders_subs.rs` (`<= 420` lines; move cart routes to `storefront_cart_ops.rs` if exceeding 400 lines!).
3. **Green & Verify:** Run all storefront tests -> PASS.

---

### Task 4: Admin Store, Domains, Company, Brand, Policies, Sequences, Regions, Currencies & Channels (`routes/admin_store.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/admin_store.rs`, `packages/storeos/src/tests_phase1_admin_store_catalog.rs`

**Interfaces to use:**
- `StoreService` + `StoreDomainService` + `StoreCompanyService` + `StoreBrandService` + `StorePolicyService` + `StoreRedirectService` + `StoreSequenceService`
- `#[cfg(feature = "surface-commerce")]`: `RegionService`, `CurrencyService`, `SalesChannelService`, `ChannelPixelService`, `ChannelAffiliateSeoService`

**Steps:**
1. Inspect exact signatures of `StoreDomainService`, `StoreBrandService`, `StorePolicyService`, `ChannelPixelService`, `ChannelAffiliateSeoService` (`<= 100`-line `read_file` calls).
2. **Red Test (`tests_phase1_admin_store_catalog.rs`):** Add `admin_store_brand_domain_policy_sequence_and_region_currency_channel_crud` verifying `/admin/stores`, `/admin/stores/domains`, `/admin/stores/company`, `/admin/stores/brand`, `/admin/stores/policies`, `/admin/stores/sequences`, `/admin/regions`, `/admin/currencies`, `/admin/sales-channels`. Run -> FAIL (404).
3. **Implement `routes/admin_store.rs`:** Map all endpoints cleanly with exact `CORE_POLICY_RESOURCES` guards (`store`, `store_domain`, `store_company`, `store_brand`, `store_policy`, `store_redirect`, `store_sequence`, `region`, `currency`, `sales_channel`) and strip `gateway_secret` via `to_filtered_api_value(..., &["gateway_secret", "meta_capi_token", "tiktok_token"])`. Gate commerce-only channel/region/currency subroutes with `#[cfg(feature = "surface-commerce")]` (if split needed for 450-line budget, extract channel/region/fx into `admin_channel_geo.rs`).
4. **Green & Verify:** Run store/channel tests -> PASS.

---

### Task 5: Admin Catalog & PIM (`routes/admin_catalog.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/admin_catalog.rs`

**Interfaces to use:** `ProductService` (`retrieve_product`, `update_product`, `moderate_or_transition_status`, `soft_delete_product`, `create_variant`, `update_variant`, `list_and_count_variants`, `soft_delete_variant`, `link_variant_inventory_item`, `generate_variants_matrix`, `create_option`, `add_option_exclusion`, `add_product_image`, `link_variant_image`, `upsert_swatch`, `create_category`, `update_category`, `get_category`, `list_and_count_categories`, `list_category_descendants`, `create_collection`, `update_collection`, `sync_smart_collection`, `list_collections`, `create_tag`, `list_tags`, `create_product_type`, `create_attribute`, `assign_attribute_value`, `list_attributes`, `compute_facet_buckets`, `register_download`, `list_downloads`, `link_cross_sell`, `list_cross_sells`, `create_combo_group`, `add_combo_item`, `upsert_redirect`, `save_smart_view`, `list_smart_views`, `apply_live_grid_edits`).

**Steps:**
1. **Red Test (`tests_phase1_admin_store_catalog.rs`):** Add `admin_catalog_full_pim_and_rbac_matrix` testing product get/patch/moderate/delete, variants + matrix, categories + descendants, smart collection sync, attributes + facet buckets, AND `staff_catalog_preset_can_edit_products_but_blocked_from_billing_and_rbac`. Run -> FAIL.
2. **Implement `routes/admin_catalog.rs`** (`<= 430` lines; split `admin_catalog_pim.rs` if > 400 lines) with guards `product`, `product_variant`, `product_category`, `product_collection`, `smart_view`, merged under `#[cfg(feature = "surface-commerce")]`.
3. **Green & Verify:** Run catalog tests -> PASS.

---

### Task 6: Admin Inventory & Stock Locations (`routes/admin_inventory.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/admin_inventory.rs`

**Interfaces to use:**
- `InventoryService` (`create_inventory_items`, `retrieve_inventory_item`, `list_and_count_inventory_items`, `update_inventory_item`, `soft_delete_inventory_items`, `restore_inventory_item`, `create_inventory_levels`, `update_inventory_level`, `delete_inventory_level`, `batch_inventory_levels`, `adjust_inventory`, `list_stock_movements`, `create_reservations`, `update_reservation`, `release_reservations`, `fulfill_reservations`, `list_and_count_reservations`, `register_lot`, `set_lot_quarantine`, `deduct_fefo`, `register_dropship_supplier`, `list_dropship_suppliers`)
- `StockLocationService` (`create_stock_location`, `retrieve_stock_location`, `list_and_count_stock_locations`, `update_stock_location`, `soft_delete_stock_locations`, `restore_stock_locations`, `link_fulfillment_sets`, `upsert_service_zones`, `list_service_zones`, `set_location_geofence`, `get_location_geo`, `upsert_location_holiday`, `list_location_holidays`, `compute_location_promised_edd`, `resolve_locations_for_destination`)

**Steps:**
1. **Red Test (`tests_phase1_admin_store_catalog.rs`):** Add `admin_inventory_lots_fefo_reservations_and_stock_location_geofence`. Run -> FAIL.
2. **Implement `routes/admin_inventory.rs`** (`<= 430` lines; split `admin_stock_locations.rs` if needed) with `inventory_item`, `inventory_level`, `reservation_item`, `stock_location` guards under `#[cfg(feature = "surface-commerce")]`.
3. **Green & Verify:** Run inventory/location tests -> PASS.

---

### Task 7: Admin Pricing, Promotions, Customers, Gift Cards, Loyalty & Subscriptions (`routes/admin_pricing_promo.rs` + `routes/admin_customers_retention.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/admin_pricing_promo.rs`, `packages/storeos/src/routes/admin_customers_retention.rs`, `packages/storeos/src/tests_phase1_pricing_orders.rs`

**Interfaces to use:** `PricingService`, `PromotionService`, `CustomerService` (incl. `service_b2b_gdpr`), `GiftCardService`, `LoyaltyService`, `SubscriptionService`.

**Steps:**
1. Inspect remaining DTO inputs (`gift_card`, `loyalty`, `subscription`, `promotion` rules) via `< 100`-line reads.
2. **Red Test (`tests_phase1_pricing_orders.rs`):** Add:
   - `admin_pricing_lists_rules_and_promotion_code_batches_e2e`
   - `admin_customer_company_credit_gift_card_loyalty_and_subs_lifecycle`
   Run -> FAIL.
3. **Implement** `admin_pricing_promo.rs` (`<= 410` lines) + `admin_customers_retention.rs` (split into `admin_customers.rs` & `admin_retention.rs` if > 400 lines) with `price_set`, `price_list`, `campaign`, `promotion`, `customer`, `customer_group`, `company`, `store_credit`, `gift_card`, `loyalty_program`, `subscription` guards under `#[cfg(feature = "surface-commerce")]`. Note: redact plaintext codes / PIN hashes (`code_hash`, `pin_hash`, `sealed_*`) on reads!
4. **Green & Verify:** Run pricing/promo/retention tests -> PASS.

---

### Task 8: Admin Orders, Fulfillments, Tracking, Payments, Tax & Files (`routes/admin_orders_ops.rs` + `routes/admin_fulfillments_ops.rs` + `routes/admin_finance_ops.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `packages/storeos/src/routes/admin_orders_ops.rs`, `packages/storeos/src/routes/admin_fulfillments_ops.rs`, `packages/storeos/src/routes/admin_finance_ops.rs`

**Interfaces to use:**
- `OrderModuleService`: list, get, drafts, B2B approve, lock, scan-pack, complete, cancel, order changes (`begin`/`add_action`/`preview`/`confirm`/`decline`/`revert`), return reasons, request/approve/QC/refund returns, claims, exchanges, policy, RTO analytics.
- `FulfillmentZoneService`, `FulfillmentOptionService`, `FulfillmentLifecycleService`, `IndiaLogisticsOpsService`, `WarehouseDispatchService`, `FulfillmentAnomalyService`, `DispatchService`, `FleetService`.
- `PaymentModuleService` (`surface-commerce`), `TaxService` + `GstService` + `FileService` (ungated on both surfaces; reuse existing `/admin/gst/*` & `/admin/files/presign` in `admin_ops.rs` without route collision!).

**Steps:**
1. Inspect exact `fulfillment`, `tracking`, `payment`, `tax`, `file` service signatures before writing handlers.
2. **Red Test (`tests_phase1_pricing_orders.rs`):** Add:
   - `admin_order_draft_edit_return_qc_claim_and_rto_analytics`
   - `admin_fulfillment_awb_manifest_ndr_and_delivery_dispatch`
   - `admin_payment_capture_refund_tax_region_einvoice_and_files_crud`
   Run -> FAIL.
3. **Implement** cleanly split `.rs` files (`<= 420` lines each; if any nears 410 lines, split into focused sibling file) with OCC & `with_idempotency` on refunds/captures/AWB booking.
4. **Green & Verify:** Run order/fulfillment/finance tests -> PASS.

---

### Task 9: Admin Comms, Access Control, Vendor, Rider & Platform (`routes/admin_comms.rs`, `routes/admin_comms_mail.rs`, `routes/admin_access.rs`, `routes/vendor_extra.rs`, `routes/rider_extra.rs`, `routes/platform_extra.rs`)

**Files:**
- Modify: `packages/storeos/src/routes.rs`, `packages/storeos/src/lib.rs`
- Create: `routes/admin_comms.rs`, `routes/admin_comms_mail.rs`, `routes/admin_access.rs`, `routes/vendor_extra.rs`, `routes/rider_extra.rs`, `routes/platform_extra.rs`, `tests_phase1_comms_access_ops.rs`

**Steps:**
1. **Red Test (`tests_phase1_comms_access_ops.rs`):** Add:
   - `admin_notification_and_mailbox_domains_threads_webhooks`
   - `admin_users_invites_rbac_roles_and_api_keys_no_secret_leak` (`access_and_mailbox_responses_never_leak_raw_secrets`)
   - `vendor_and_rider_cross_entity_idor_returns_404`
   - `platform_controls_coupons_tenants_fees_and_heavy_jobs_status`
   Run -> FAIL.
2. **Implement** all 6 focused modules (`<= 380` lines each):
   - `admin_comms.rs`: `NotificationModuleService` endpoints (ungated)
   - `admin_comms_mail.rs`: `MailboxService` endpoints (`#[cfg(feature = "surface-billing-ops")]`), explicitly redacting `api_secret`, `signing_secret`, `password_sealed`
   - `admin_access.rs`: `UserService`, `RbacService`, `ApiKeyService` (ungated), never exposing `key_hash`/`salt` after creation
   - `vendor_extra.rs` & `rider_extra.rs`: scoped `/vendor/*` and `/rider/*` portals (`#[cfg(feature = "surface-commerce")]`), enforcing `vendor_id` / `rider_id` ownership (`404` mask on foreign resources!)
   - `platform_extra.rs`: `PlatformBillingService` controls/plans/coupons/tenants/fee-rules/snapshots/billing-sweep/payout-outcome (`#[cfg(feature = "surface-billing-ops")]`) + `GET /platform/heavy-jobs/{id}` (ungated)
3. **Green & Verify:** Run `tests_phase1_comms_access_ops` tests -> PASS.

---

### Task 10: Final Feature Matrix, Line-Limit Audit, Clippy, Workspace Tests & `< 64 MiB` WASM Gate

**Verification Commands (`run_command`, all strictly `--offline` + `$env:CARGO_INCREMENTAL='0'`):**
1. Line-count & `0 mod.rs` gate across entire repo:
   ```powershell
   Get-ChildItem -Path "C:\Users\satya\Documents\storeos-v2\packages" -Recurse -Filter "*.rs" | Where-Object { (Get-Content $_.FullName).Count -gt 450 -or $_.Name -eq 'mod.rs' }
   ```
   -> Expect empty output (`0` violations).
2. Dual-surface native compilation check:
   ```powershell
   $env:CARGO_INCREMENTAL='0'; cargo check -p storeos-orchestrator --no-default-features --features runtime-native,surface-commerce --offline
   $env:CARGO_INCREMENTAL='0'; cargo check -p storeos-orchestrator --no-default-features --features runtime-native,surface-billing-ops --offline
   ```
   -> Expect `0` errors.
3. Clippy & full workspace test suite:
   ```powershell
   $env:CARGO_INCREMENTAL='0'; cargo clippy --workspace --all-targets --offline -- -D warnings
   $env:CARGO_INCREMENTAL='0'; cargo test --workspace --offline
   ```
   -> Expect `0` warnings and `0` test failures.
4. Cloudflare WASM release build & **`< 67,108,864` bytes (`64 MiB` uncompressed)** size gate (plus gzip reference metric) for BOTH workers (`surface-commerce` and `surface-billing-ops`):
   - Build both `--target wasm32-unknown-unknown --release --offline`, measure exact raw bytes (`< 64 MiB`) + gzipped bytes!
5. Cleanup temporary scratch/test `.gz` artifacts after recording exact byte metrics, update `update_steps`, and proceed to Phase 2 (`storeos-search` 20-repo recon + design)!
