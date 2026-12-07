# StoreOS V2 `fulfillment` Module Design (`packages/modules/fulfillment` / `storeos-fulfillment`)

**Status:** Finalized Zero-Gap Design Spec — 20-Repo Parity Audited & Cloudflare D1 Ready  
**Target Crate:** `C:\Users\satya\Documents\storeos-v2\packages\modules\fulfillment` (`storeos-fulfillment`)  
**Scope:** 100% `Medusa` (`@medusajs/fulfillment`) parity + multi-platform synthesis across 20 reference ecosystems (`StoreOS V1`, `StoreOS`, `Mercur`, `Hyperswitch`, `OwnPay`, `Saleor`, `Solidus`, `Spree`, `Vendure`, `Shopware`, `EverShop`, `Odoo`, `ERPNext`, `OroCommerce`, + `storeos-v2` sibling crates) — clean-room Rust, zero shortcuts, 100% Cloudflare Workers + D1 ready.

---

## 1. Goals, Scope Boundaries, Non-Goals & Anti-Goals

### 1.1 Goals
1. **Complete Medusa Fulfillment Core Parity:**
   - `FulfillmentSet` (`Shipping` | `Pickup` | `Hyperlocal` | `Dropship`), `ServiceZone`, `GeoZone` (`Country` | `Province` | `City` | `Zip`), `ShippingProfile`, `ShippingOptionType`, `ShippingOption` (`Flat` | `Calculated` | `MatrixSlab`), `ShippingOptionRule` (`In` | `Nin` | `Eq` | `Ne` | `Gt` | `Gte` | `Lt` | `Lte` with nested context lookup), `FulfillmentProvider` registry & trait (`BoxLocal`), `Fulfillment`, `FulfillmentItem`, `FulfillmentLabel`, `FulfillmentAddress`, plus `createFulfillment`, `createReturnFulfillment`, `cancelFulfillment`, `validateShippingOption`, `listShippingOptionsForContext`, `calculateShippingOptionsPrices`, and profile delete-protection guards.
2. **Multi-Warehouse, Multi-Seller & Dropship Orchestration (`Mercur` + `Solidus` + `Spree` + `Shopware` + `Odoo`):**
   - Seller isolation (`seller_id: Option<SellerId>`) on `FulfillmentSet`, `ShippingProfile`, `ShippingOption`, and `Fulfillment`; seller cart/order shipping coverage enforcement (`validate_seller_shipping_coverage`).
   - Deterministic `engine_splitter.rs` grouping shippable vs digital (`requires_shipping == false`) items, isolating `DropshipLocal` items by `dropship_supplier_id`, allocating across `StockLocation` priority (`ResolvedGodownDto`), separating on-hand vs backorder portions (`DeliveryPositionSplitter`), and keeping warehouse splits deterministic and explainable.
3. **Volumetric Weight, Box Limits & Greedy Bin-Packing (`Odoo` + `ERPNext` + `OroCommerce` + `Shopware`):**
   - Integer-exact volumetric math (`length_mm * width_mm * height_mm` / configurable `volumetric_divisor` in `cm3/kg`, e.g., `5000` Air / `4000` or `6000` Surface), `chargeable_grams = max(gross_grams, volumetric_grams)`.
   - `PackageTypeDto` (`tare_weight_grams`, `max_weight_grams`, `max_l_plus_girth_mm`, `is_reusable`, `shipper_package_code`) + `plan_parcels` greedy sequential box-splitting enforcing girth (`L + 2W + 2H`) and carrier parcel limits (e.g., UPS `70kg`, FedEx `68.04kg` / `419.1cm`).
   - Slab pricing matrix (`ShippingPriceSlab`: non-overlapping `[from_value, to_value]` slabs across `Fixed`, `NetTotal`, `NetWeight`, `VolumetricWeight`, `ChargeableWeight`, `Volume`, `ItemCount` + `base_price + variable * per_unit + margin_bps + fixed_margin` + `free_over_minor` threshold while keeping actual carrier cost intact for owner margin accounting).
4. **Strict Fulfillment State Machine, 1/2/3-Step Pick-Pack-Ship & Manifests (`Vendure` + `ERPNext` + `Odoo` + `Solidus`):**
   - `FulfillmentWorkflowMode`: `OneStepShipOnly`, `TwoStepPickShip`, `ThreeStepPickPackShip`.
   - Strict FSM (`FulfillmentStatus`): `Pending -> Picking -> Packing -> Packed -> Manifested -> PickedUp -> InTransit -> ReachedHub -> OutForDelivery -> (Delivered | DeliveryAttemptFailed -> NdrPending -> (OutForDelivery | RtoInitiated -> RtoInTransit -> RtoDelivered))` + `Canceled` guard blocking cancellation once `PickedUp`/`Shipped`/`Delivered` (`Medusa` + `Vendure`).
   - `PackingSlip`: case range `from_case_no..=to_case_no`, strict `sum(packed_qty) <= fulfillment_item.qty` & optional `require_full_pack_before_ship` gate.
   - `PickupManifest`: one fulfillment cannot belong to two active manifests simultaneously (`ERPNext Delivery Trip` invariant); tracks `driver_name`, `vehicle_no`, `lr_no`, dock/vehicle `max_weight_grams` utilization (`Odoo`).
5. **India D2C Superpowers, Security & Financial Isolation (`StoreOS V1` + `Hyperswitch` + `OwnPay` + `storeos-tax` + `storeos-payment`):**
   - Reuses `storeos_stock_location::pincode::lookup_india_pincode` (`<120 KB` radix bit-tree) + merchant `cod_blocked_pins` + state zone mapping.
   - `RtoSignals` scoring (`0..=100`, `>= 80` hide COD, `>= 50` COD OTP) & `AdvanceCodPolicy` split (`PercentageOfOrder` / `FixedAdvance`).
   - Multi-carrier scoring (`rank_courier_quotes`) + extension hook integration (`ExtensionRegistry::customize_delivery` / `store_strategy_rules`).
   - Encrypted BYO & Partner Aggregator `carrier_configs` sealed via `storeos_kernel::security::tenant_dek::{seal_with_tenant_dek, unseal_with_tenant_dek}` + per-provider `InMemorySemianBreaker` circuit breaker + SSRF `host_guard` for `custom:*` adapters.
   - Verified courier webhooks (`Actor::WebhookVerifier`, `kernel::security::hmac` constant-time HMAC, replay skew check, SHA-256 `dedup_hash` idempotency, automatic NDR trigger, RVP QC pass/fail tracking, W3C SSE stream formatter).
   - NDR buyer workflow (`ndr_events`: `DeliverTomorrow`, `UpdateAddress`, `CancelToRto`) & COD remittance reconciliation (`crf_batches`: `crf_id`, `bank_utr`, `remitted_at_ms`) strictly redacted from Storefront & non-finance staff via `FieldFilterPolicy`.
   - India GST Rule 138 e-Waybill compliance gate (`eway_threshold_minor >= 5_000_000` paise, Road `vehicle_no` `R`/`O` ODC vs Rail/Air/Ship `trans_doc_no`, NIC 15-char `transporter_id`, delivery challan / stock transfer mode, cancel/delete lock when EWB is active, handoff DTO to `storeos-tax::ComplianceService`).
   - Vector PDF A4/thermal shipping labels (`pdf-writer`) & formula-safe Excel dispatch/remittance export (`rust_xlsxwriter` + `sanitize_csv_cell`).

### 1.2 Non-Goals & Anti-Goals
- **Non-Goals:** Order header totals/edits and Cart orchestration live in upcoming `packages/modules/cart` and `packages/modules/order` (integrated later in `core-flows`); tax invoice / IRN persistence lives in `storeos-tax`.
- **Anti-Goals:** Zero floats (`f32`/`f64`) anywhere in weight/dimension/rate/COD math, zero runtime cycles to `cart`/`order`/`tax`/`payment`/`inventory`, zero leaked `bank_utr`/`freight_cost_minor`/`api_token_enc` fields, zero client-trusted shipping costs or serviceability flags at checkout.

---

## 2. Workspace Touchpoints (Clean Zero-Cycle DAG)

1. **`C:\Users\satya\Documents\storeos-v2\Cargo.toml`:**
   - Add `"packages/modules/fulfillment"` to `[workspace].members`.
   - Add `storeos-fulfillment = { path = "packages/modules/fulfillment" }` to `[workspace.dependencies]`.
   - Ensure crate deps reuse existing workspace declarations: `storeos-kernel`, `storeos-mod-common`, `storeos-currency`, `storeos-region`, `storeos-stock-location`, `bitflags`, `chrono`, `thiserror`, `strum`, `serde`, `serde_json`, `rust_decimal`, `pdf-writer`, `rust_xlsxwriter`, `sha2`, `hmac`, `constant_time_eq`, `zeroize`, `hex`, `ulid`, `url`. Dev-deps: `rusqlite`, `futures`, `storeos-store`, `storeos-inventory`, `storeos-product`, `storeos-tax`, `storeos-payment`.
2. **`C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\types\ids.rs` & `src\types.rs`:**
   - Append to `define_typed_ids!` & re-exports:
     - `FulfillmentSetId => FulfillmentSetTag`
     - `ServiceZoneId => ServiceZoneTag`
     - `GeoZoneId => GeoZoneTag`
     - `ShippingProfileId => ShippingProfileTag`
     - `ShippingOptionTypeId => ShippingOptionTypeTag`
     - `ShippingOptionId => ShippingOptionTag`
     - `ShippingOptionRuleId => ShippingOptionRuleTag`
     - `ShippingPriceSlabId => ShippingPriceSlabTag`
     - `FulfillmentItemId => FulfillmentItemTag`
     - `FulfillmentLabelId => FulfillmentLabelTag`
     - `PackageTypeId => PackageTypeTag`
     - `FulfillmentParcelId => FulfillmentParcelTag`
     - `PackingSlipId => PackingSlipTag`
     - `PickupManifestId => PickupManifestTag`
     - `CarrierConfigId => CarrierConfigTag`
     - `TrackingEventId => TrackingEventTag`
     - `NdrEventId => NdrEventTag`
     - `CodRemittanceBatchId => CodRemittanceBatchTag`
3. **`C:\Users\satya\Documents\storeos-v2\packages\core\kernel\src\rbac.rs`, `src\rbac_filter.rs`, `src\events.rs`, & `packages\modules\rbac\src\presets.rs`:**
   - Add `"fulfillment_set"`, `"service_zone"`, `"geo_zone"`, `"shipping_profile"`, `"package_type"`, `"packing_slip"`, `"pickup_manifest"`, `"carrier_config"`, `"ndr_event"`, `"cod_remittance"` to `CORE_POLICY_RESOURCES`.
   - Extend `enforce_permission` (`rbac.rs`) for `Actor::PublishableStorefront`:
     - Customer & Guest: allow `("store_shipping", "read")` (pincode checks, option quotes, pickup stores, redacted tracking timeline).
     - Authenticated Customer (`customer_id: Some(_)`): also allow `("store_shipment", "read")` and `("store_ndr", "write")`.
   - Extend `SECRET_CREDENTIAL_FIELDS` & `FieldFilterPolicy` (`rbac_filter.rs`):
     - `SECRET_CREDENTIAL_FIELDS`: add `"api_key_sealed"`, `"carrier_token_sealed"`, `"partner_sub_account_id"`.
     - `public_hidden_fields`: add `"bank_utr"`, `"crf_id"`, `"freight_cost_minor"`, `"carrier_cost_minor"`, `"platform_fee_minor"`, `"rto_charge_minor"`, `"net_remitted_minor"`.
     - `collect_staff_blocked_fields` (when missing `finance:read` & `analytics:read`): also strip `"freight_cost_minor"`, `"carrier_cost_minor"`, `"platform_fee_minor"`, `"rto_charge_minor"`, `"bank_utr"`, `"crf_id"`, `"net_remitted_minor"`.
   - Extend `StaffRolePreset::Packer` (`presets.rs`) & `PACKER_DEFAULT_PERMISSIONS` (`rbac.rs`): add `"fulfillment:read"`, `"shipment:read"`, `"package_type:read"`, `"packing_slip:create"`, `"packing_slip:read"`, `"pickup_manifest:create"`, `"pickup_manifest:read"`; add `"shipping_option:*"`, `"shipping_profile:*"`, `"fulfillment_set:*"`, `"service_zone:*"`, `"geo_zone:*"`, `"package_type:*"`, `"packing_slip:*"`, `"pickup_manifest:*"`, `"ndr_event:*"` to `Manager`.
   - Add typed `DomainEvent` variants in `kernel/src/events.rs`: `FulfillmentCreated`, `FulfillmentPacked`, `ShipmentManifested`, `ShipmentStatusUpdated`, `ShipmentDelivered`, `NdrRaised`, `ReturnFulfillmentCreated`, `CodRemittanceReconciled`.
4. **`C:\Users\satya\Documents\storeos-v2\packages\modules\common\src\links_registry.rs`:**
   - Register decoupled table edges in `register_core_module_links`:
     - `("stores", "id", "fulfillment_sets", "shop_id", true)`
     - `("fulfillment_sets", "id", "service_zones", "fulfillment_set_id", true)`
     - `("service_zones", "id", "geo_zones", "service_zone_id", true)`
     - `("stores", "id", "shipping_profiles", "shop_id", true)`
     - `("stores", "id", "shipping_option_types", "shop_id", true)`
     - `("service_zones", "id", "shipping_options", "service_zone_id", true)`
     - `("shipping_profiles", "id", "shipping_options", "shipping_profile_id", false)`
     - `("shipping_option_types", "id", "shipping_options", "shipping_option_type_id", false)`
     - `("shipping_options", "id", "shipping_option_rules", "shipping_option_id", true)`
     - `("shipping_options", "id", "shipping_price_slabs", "shipping_option_id", true)`
     - `("shipping_options", "id", "fulfillments", "shipping_option_id", false)`
     - `("stock_locations", "id", "fulfillments", "location_id", false)`
     - `("fulfillments", "id", "fulfillment_items", "fulfillment_id", true)`
     - `("fulfillments", "id", "fulfillment_labels", "fulfillment_id", true)`
     - `("fulfillments", "id", "fulfillment_parcels", "fulfillment_id", true)`
     - `("fulfillments", "id", "packing_slips", "fulfillment_id", true)`
     - `("pickup_manifests", "id", "fulfillments", "pickup_manifest_id", false)`
     - `("fulfillments", "id", "shipment_tracking_events", "fulfillment_id", true)`
     - `("fulfillments", "id", "ndr_events", "fulfillment_id", true)`
     - `("stores", "id", "carrier_configs", "shop_id", true)`
     - `("stores", "id", "package_types", "shop_id", true)`
     - `("stores", "id", "cod_remittance_batches", "shop_id", true)`

---

## 3. Data Model & D1/SQLite Schema (`MODULE_KEY = "fulfillment"`, `SCHEMA_VERSION = 1`)

- Every mutable parent table uses `version INTEGER NOT NULL DEFAULT 1` with OCC `WHERE shop_id = ? AND id = ? AND version = ?`.
- Zero float columns: weights in integer grams (`weight_grams`), lengths in millimeters (`length_mm`/`width_mm`/`height_mm`), volumes derived deterministically, money in `Paise` integer minor units (`|v| <= D1_MAX_SAFE_INT`).
- All 18 D1 SQLite tables:
  1. `fulfillment_providers` (`id TEXT PRIMARY KEY`, `is_enabled INTEGER NOT NULL DEFAULT 1`, `capabilities_json TEXT NOT NULL DEFAULT '{}'`, `created_at_ms`, `updated_at_ms`)
  2. `fulfillment_sets` (`id`, `shop_id`, `seller_id`, `name`, `set_type`, `metadata_json`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`; unique `(shop_id, name) WHERE deleted_at_ms IS NULL`)
  3. `service_zones` (`id`, `shop_id`, `seller_id`, `fulfillment_set_id`, `name`, `metadata_json`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  4. `geo_zones` (`id`, `shop_id`, `service_zone_id`, `zone_type`, `is_excluded`, `country_code`, `province_code`, `city`, `postal_expression`, `postal_range_start`, `postal_range_end`, `metadata_json`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  5. `shipping_profiles` (`id`, `shop_id`, `seller_id`, `name`, `profile_type`, `metadata_json`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`; unique `(shop_id, name) WHERE deleted_at_ms IS NULL`)
  6. `shipping_option_types` (`id`, `shop_id`, `label`, `description`, `code`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`; unique `(shop_id, code) WHERE deleted_at_ms IS NULL`)
  7. `shipping_options` (`id`, `shop_id`, `seller_id`, `service_zone_id`, `shipping_profile_id`, `shipping_option_type_id`, `provider_id`, `name`, `price_type`, `flat_amount_minor`, `currency_code`, `is_return`, `is_admin_only`, `is_tax_inclusive`, `is_locked_contract`, `override_cost_minor`, `volumetric_divisor`, `free_over_minor`, `min_weight_grams`, `max_weight_grams`, `min_order_total_minor`, `max_order_total_minor`, `estimated_min_days`, `estimated_max_days`, `data_json`, `metadata_json`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  8. `shipping_option_rules` (`id`, `shop_id`, `shipping_option_id`, `attribute`, `operator`, `value_json`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  9. `shipping_price_slabs` (`id`, `shop_id`, `shipping_option_id`, `calc_basis`, `from_value_minor`, `to_value_minor`, `base_price_minor`, `per_unit_price_minor`, `unit_step_minor`, `margin_bps`, `fixed_margin_minor`, `sort_order`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  10. `package_types` (`id`, `shop_id`, `name`, `code`, `length_mm`, `width_mm`, `height_mm`, `tare_weight_grams`, `max_weight_grams`, `max_l_plus_girth_mm`, `is_reusable`, `shipper_package_code`, `is_default`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  11. `carrier_configs` (`id`, `shop_id`, `seller_id`, `mode`, `provider_id`, `partner_sub_account_id`, `sealed_credentials`, `sealed_webhook_secret`, `endpoint_url`, `is_active`, `priority_rank`, `default_volumetric_divisor`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  12. `pickup_manifests` (`id`, `shop_id`, `seller_id`, `location_id`, `provider_id`, `manifest_number`, `status`, `dock_code`, `transporter_id`, `driver_name`, `driver_phone`, `vehicle_no`, `lr_no`, `max_weight_grams`, `total_weight_grams`, `parcel_count`, `dispatched_at_ms`, `completed_at_ms`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  13. `fulfillments` (`id`, `shop_id`, `seller_id`, `order_id`, `order_group_id`, `location_id`, `shipping_option_id`, `provider_id`, `pickup_manifest_id`, `workflow_mode`, `status`, `tracking_status`, `is_return`, `requires_shipping`, `awb_number`, `carrier_name`, `carrier_mode`, `zone_label`, `destination_pincode`, `weight_grams`, `volumetric_grams`, `chargeable_grams`, `freight_cost_minor`, `platform_fee_minor`, `collectable_cod_minor`, `cod_advance_paid_minor`, `value_of_goods_minor`, `requires_eway_bill`, `eway_bill_id`, `ewb_number`, `eway_status`, `crf_batch_id`, `crf_id`, `bank_utr`, `cod_remitted_at_ms`, `delivery_otp_required`, `delivery_otp_verified`, `pod_signature_ref`, `pod_photo_url`, `packed_by`, `marked_shipped_by`, `created_by`, `packed_at_ms`, `shipped_at_ms`, `delivered_at_ms`, `canceled_at_ms`, `rto_initiated_at_ms`, `rto_delivered_at_ms`, `delivery_address_json`, `data_json`, `metadata_json`, `version`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  14. `fulfillment_items` (`id`, `shop_id`, `fulfillment_id`, `line_item_id`, `variant_id`, `inventory_item_id`, `title`, `sku`, `barcode`, `hsn_code`, `quantity`, `packed_quantity`, `unit_weight_grams`, `length_mm`, `width_mm`, `height_mm`, `lot_code`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  15. `fulfillment_labels` (`id`, `shop_id`, `fulfillment_id`, `tracking_number`, `tracking_url`, `label_url`, `case_no`, `is_return_label`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  16. `fulfillment_parcels` (`id`, `shop_id`, `fulfillment_id`, `package_type_id`, `case_no`, `length_mm`, `width_mm`, `height_mm`, `net_weight_grams`, `tare_weight_grams`, `gross_weight_grams`, `volumetric_grams`, `chargeable_grams`, `tracking_number`, `created_at_ms`, `deleted_at_ms`)
  17. `packing_slips` (`id`, `shop_id`, `fulfillment_id`, `slip_number`, `from_case_no`, `to_case_no`, `status`, `net_weight_grams`, `gross_weight_grams`, `packed_by`, `items_json`, `created_at_ms`, `updated_at_ms`, `deleted_at_ms`)
  18. `shipment_tracking_events`, `ndr_events`, `cod_remittance_batches` (20 tables total — split cleanly across `migrations.rs` & `migrations_secondary.rs` so each stays `< 380` lines!).

---

## 4. Clean Architecture & Crate File Map (All `.rs` files `<= 450` lines, `0` `mod.rs`)

```text
packages/modules/fulfillment/src/
  lib.rs                   # #![forbid(unsafe_code)] + clean re-exports
  errors.rs                # FulfillmentModuleError -> EngineError mapping
  migrations.rs            # Tables 1..10 + apply_migrations
  migrations_secondary.rs  # Tables 11..20 + secondary D1 indexes
  models.rs                # Core DTOs & strum enums (FulfillmentSet, Zones, Options, Status FSM)
  models_logistics.rs      # Parcel, PackageType, PackingSlip, PickupManifest, e-Waybill, COD CRF
  models_inputs.rs         # Request DTOs for catalog, booking, packing, manifest, NDR, webhooks
  validators.rs            # Dimension/weight bounds, postal range, GST/EWB Rule 138, rule syntax
  decoders.rs              # Safe row_* SQL decoding (zero unwrap/slice[i])
  decoders_ops.rs          # Secondary row decoders (parcels, packing slips, manifests, NDR, CRF)
  engine_rules.rs          # Medusa dot-path rule engine (In/Nin/Eq/Ne/Gt/Gte/Lt/Lte) + Saleor UK/IE/IN postal matching
  engine_packaging.rs      # Integer volumetric weight, girth, greedy bin packing, slab calculator
  engine_splitter.rs       # Multi-seller + Dropship + Warehouse allocation + OnHand/Backorder splitter
  engine_fsm.rs            # Strict Fulfillment/PackingSlip/Manifest/RMA state machine transitions
  engine_cod_rto.rs        # India RTO risk scorer (0..=100), Advance COD split, multi-carrier ranking
  provider_traits.rs       # FulfillmentProvider trait (BoxLocal), carrier circuit-breaker + SSRF guard
  providers_builtin.rs     # Manual default + India carrier adapters (Delhivery/Shiprocket/Nimbus/Ekart/Xpressbees/BlueDart) & custom:*
  repository.rs            # Zone, Profile, Option, Rule, Slab, PackageType, CarrierConfig D1 queries
  repository_ops.rs        # Fulfillment, Item, Label, Parcel, PackingSlip, Manifest, NDR, CRF queries
  service_zones.rs         # CRUD for FulfillmentSets, ServiceZones, GeoZones, ShippingProfiles, Options, Rules, Slabs
  service_quoting.rs       # Context eligibility + multi-seller validation + split + parcel + slab + hook pricing
  service_fulfillments.rs  # Create Fulfillment / Return Fulfillment / Pick / Pack / Ship / Manifest / Cancel
  service_india_ops.rs     # Carrier booking, encrypted BYO creds, NDR actions, COD CRF/UTR settle, EWB sync
  webhooks.rs              # Actor::WebhookVerifier HMAC + replay skew + dedup_hash + QC tracking + SSE frame
  exports.rs               # pdf-writer A4/Thermal AWB label PDF + rust_xlsxwriter manifest & CRF XLSX
  test_sqlite.rs           # Shared SqliteTestStore & RaceSqlStore (dev/test helper)
  tests_quoting.rs         # Rule matching, GeoZone postal ranges, multi-seller split, volumetric slabs
  tests_warehouse_fsm.rs   # FSM transitions, packing slip qty gates, manifest double-book, EWB lock
  tests_india_security.rs  # TENANT_DEK secrets, webhook replay/dedup, NDR, COD CRF redaction, PDF/XLSX
```

---

## 5. Critical Invariants & Edge Cases Verified Across All 20 Repos

1. **Client Zero-Trust on Rates, Serviceability & COD Split:** Storefront `calculate_cart_shipping` & `book_fulfillment` always recompute chargeable weight, slab rates, PIN serviceability (`storeos-stock-location::pincode`), and `ExtensionRegistry::customize_delivery` server-side inside Rust.
2. **Encrypted Credentials & Financial Redaction:** `carrier_configs.sealed_credentials` & `sealed_webhook_secret` use per-tenant DEK envelope (`tenant_dek::seal_with_tenant_dek`); Storefront and `Packer` / non-finance staff receive stripped DTOs missing `freight_cost_minor`, `platform_fee_minor`, `bank_utr`, `crf_id`, and `rto_risk_score`.
3. **E-Waybill Integrity Guard (`Rule 138`):** If `eway_status IN ('CHALLAN', 'GENERATED', 'EXTENDED')`, canceling/voiding the fulfillment fails closed until the e-Waybill is first cancelled (`NIC` reason code `1..=4`). Consignments `>= 5_000_000` paise (`₹50,000`, non-services, non-ZeroGst) auto-flag `requires_eway_bill = true` and verify Road `vehicle_no` / `transporter_id` or Air/Rail/Ship `trans_doc_no`.
4. **Manifest & Packing Slip Mutual Exclusion:** A fulfillment can belong to at most one non-cancelled `PickupManifest`, and cannot transition past `Packed` while `require_full_pack_before_ship` has unpacked quantities or active packing slips sum below line qty.
5. **Cross-Seller Cart Leakage Prevention:** Multi-seller evaluation filters inventory & shipping options strictly per `seller_id` before evaluating `Flat` / `MatrixSlab` / `free_over_minor` thresholds (`Mercur` parity).
6. **Atomic D1 OCC & Webhook Idempotency:** All stateful mutations verify `WHERE shop_id = ? AND id = ? AND version = ?`; inbound tracking webhooks verify HMAC + replay skew + unique `dedup_hash` (`(provider, awb, status, event_time_ms)`), making duplicate courier webhooks strictly idempotent.
