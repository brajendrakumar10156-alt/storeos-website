# StoreOS V2 `tax` Module Design (`packages/modules/tax` / `storeos-tax`)

**Status:** Verified Architecture Spec — Ready for Sign-Off  
**Target Crate:** `C:\Users\satya\Documents\storeos-v2\packages\modules\tax` (`storeos-tax`)  
**Scope:** 100% Medusa `tax` module parity + full V1 `tax_ca` preservation + multi-platform enterprise tax, India GST (multi-branch / multi-seller, NIC e-Invoice JSON v1.1, e-Waybill, Sec 9(5) ECO, Sec 194Q/194O/206C/393 TDS/TCS), PDF/XLSX rendering, and CA GSTR-1/3B export pack.

---

## 1. Design Goals & Architectural Boundaries

1. **Zero Feature Loss:** Preserve every Medusa `@medusajs/tax` entity/rule/calculation behavior (`TaxProvider`, `TaxRegion`, `TaxRate`, `TaxRateRule`, `getTaxLines`), every V1 `tax_ca` & `core-wasm::gst` capability (`ZeroGst`, `MrpInclusive`, `ExclusiveB2B`, HSN summary, CDNR credit notes, E-Way/E-Invoice flags, A4 & 80mm PDF receipts, CA GSTR-1/3B JSON/CSV/Tally XML), and close all cross-platform precision, rule-matching, multi-provider, and D1 security gaps.
2. **Module Boundary & Zero Client Trust (Follows `storeos-pricing` Model):**
   - `storeos-tax` sits below `cart`, `order`, and `core-flows` in the workspace dependency graph (`region`, `currency` in `[dependencies]`; `stock_location`, `product`, `customer`, `pricing` in `[dev-dependencies]` only — zero circular edges and zero cross-module SQL table joins).
   - **Authoritative Server Persistence:** `tax_configs`, `tax_gstin_profiles`, `tax_regions`, `tax_rates`, `tax_rate_rules`, `tax_providers`, `tax_lines`, `gst_invoices`, `gst_invoice_lines`, `gst_credit_notes`, and `tax_exemption_certificates` are always read from `storeos-tax`'s own D1 tables (`shop_id`-scoped).
   - **Caller Contract:** `PublishableStorefront` actors are explicitly blocked (`guard_write` / `!is_storefront_actor`) from mutating tax configs, manual tax overrides, issuing GST invoices/credit notes, or exporting CA packs. `get_tax_lines` is allowed for storefront quote previews using DB-persisted tax regions/rates, while `generate_gst_invoice` / `issue_credit_or_debit_note` require trusted internal/admin actors and resolve seller GSTIN/state/mode/thresholds strictly from `tax_configs` + `tax_gstin_profiles` (never trusting client DTO flags). Future `cart`/`order`/`core-flows` hydrate catalog HSN, company GST category, and godown state cleanly into `TaxService` inputs.
3. **Sans-I/O External Adapter Boundary (Follows `storeos-payment` Model):**
   - `storeos-tax` stays **100% sans-I/O** and `wasm32-unknown-unknown` clean (no HTTP client dependency inside the module crate).
   - `provider.rs` defines the async `TaxProvider` trait (`SystemTaxProvider` built-in default), typed error separation (`ProviderUnavailable` vs `CalculationRefused`), and sans-I/O `TaxHttpRequest` / `TaxHttpResponse` envelopes validated via `storeos_kernel::security::sanitize::validate_public_https_url` + private/link-local IP rejection + redirect/auth-header stripping contracts for runtime execution in `apps/engine-worker`.
4. **Codebase Standards:**
   - `#![forbid(unsafe_code)]`, zero `.unwrap()`, `.expect()`, `panic!()`, zero `[i]` direct slice indexing, zero floats for monetary calculations.
   - Zero `mod.rs`; every file `<= 450` lines; zero third-party/competitor brand names anywhere inside `packages/`.
   - Strict `--offline` Cargo dependencies (`storeos-kernel`, `storeos-mod-common`, `storeos-region`, `storeos-currency`, `serde`, `serde_json`, `rust_decimal`, `rust_xlsxwriter`, `pdf-writer`, `sha2`, `ulid`; dev-deps: `rusqlite`, `futures`, `storeos-stock-location`, `storeos-product`, `storeos-customer`, `storeos-pricing`).

---

## 2. Workspace Touchpoints (Additive Extensions Outside `tax`)

1. **`packages/core/kernel/src/types/ids.rs`:**
   - Add typed ULID wrappers (`define_typed_ids!`):
     - `TaxRegionId` (`"txreg"`), `TaxRateId` (`"txr"`), `TaxRateRuleId` (`"txrule"`), `TaxProviderConfigId` (`"txprov"`), `TaxLineId` (`"txline"`), `TaxIdentifierId` (`"txid"`), `TaxExemptionCertId` (`"txex"`), `TaxGstinProfileId` (`"txgst"`), `GstInvoiceId` (`"gstinv"`), `GstInvoiceLineId` (`"gstinvl"`), `GstCreditNoteId` (`"gstcn"`), `EwayBillId` (`"ewb"`), `CaExportBatchId` (`"caexp"`), `TaxWithholdingEntryId` (`"whld"`), `LowerDeductionCertId` (`"ldc"`).
   - **Note on `tax_providers` identifier:** Matches `storeos-payment` (`PaymentProviderConfigId` ULID row PK + validated `provider_id: String` slug such as `"tp_system"`, `"tp_custom:<slug>"`). `tax_regions.provider_id` and `tax_lines.provider_id` reference validated `provider_id` strings (consistent with `region.payment_providers: Vec<String>`).
2. **`packages/core/kernel/src/rbac.rs`:**
   - Preserve `"tax_region"` and `"gst_report"` in `CORE_POLICY_RESOURCES`; add `"tax_rate"`, `"tax_rate_rule"`, `"tax_provider"`, `"tax_config"`, `"tax_exemption"`, `"tax_identifier"`, `"gst_invoice"`, `"gst_credit_note"`, `"eway_bill"` (`policy_service.rs` dynamically chunks by 85).
3. **`packages/modules/region/src/subdivisions.rs` & `stock_location/src/validators.rs`:**
   - Lift `validate_gstin_15_mod36`, `extract_pan_from_gstin`, and `normalize_opt_gst_state_code(raw, allow_foreign_96)` into `storeos_region::subdivisions` (`01..=38`, `97` domestic + `"96"` Overseas when `allow_foreign_96 = true`). Re-export `validate_gstin_15_mod36` from `storeos_stock_location` so Mod-36 logic has one single source of truth.
4. **`packages/modules/common/src/schema.rs`:**
   - Extend `register_core_module_links` alongside `("orders", "id", "gst_invoices", "order_id", false)` to register `tax_regions`, `tax_rates`, `tax_rate_rules`, `tax_lines`, `gst_invoice_lines`, `gst_credit_notes`, `eway_bills`, and `tax_exemption_certificates`.

---

## 3. Data Model & D1/SQLite Schema (`MODULE_KEY = "tax"`, `SCHEMA_VERSION = 1`)

- All monetary columns are integer minor units (`INTEGER`, `|v| <= D1_MAX_SAFE_INT` = `9_007_199_254_740_991`).
- All tax rates are integer **parts-per-million (`rate_ppm: i64`, `0..=1_000_000` where `180_000` = `18.0000%`, `88_750` = `8.875%`)**, avoiding float/bps truncation.
- All PII identifier columns (`tax_identifiers` & `pan_number`) avoid literal `"pan"` keys (which `kernel::reject_pci_or_bank_json` blocks) and use `pan_number_sealed` / `pan_number_hmac` / `pan_number_masked` or `value_sealed` / `value_hmac` / `value_masked` via `storeos_kernel::security::crypto::{seal_secret_v2, open_secret_v2, hmac_sha256_hex}`. Unsealed PAN/GSTIN strings on statutory `gst_invoices` are protected by `gst_report:read` / `finance:read` / `customers_pii:read` guards and masked outside finance/CA scopes.

### 3.1 Core Medusa-Parity + Sub-National Jurisdiction Tables

1. **`tax_providers`**
   - `id TEXT PRIMARY KEY` (`TaxProviderConfigId` ULID), `shop_id TEXT NOT NULL`, `provider_id TEXT NOT NULL` (`"tp_system"` | `"tp_custom:<slug>"`), `name TEXT NOT NULL`, `is_enabled INTEGER NOT NULL DEFAULT 1`, `is_system INTEGER NOT NULL DEFAULT 0`, `capabilities_json TEXT NOT NULL`, `config_masked_json TEXT NOT NULL DEFAULT '{}'`, `sealed_credentials TEXT`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - Partial unique index: `UNIQUE(shop_id, provider_id) WHERE deleted_at_ms IS NULL`.
   - Security: Raw API tokens MUST live only in `sealed_credentials` (`seal_secret_v2`), never in `config_masked_json` (enforced via `validate_clean_metadata`), and are stripped from every `TaxProviderDto`.

2. **`tax_regions`**
   - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `country_code TEXT NOT NULL`, `province_code TEXT`, `postal_pattern TEXT`, `postal_range_start INTEGER`, `postal_range_end INTEGER`, `parent_id TEXT`, `provider_id TEXT`, `default_combinable INTEGER NOT NULL DEFAULT 0`, `default_tax_rate_ppm INTEGER NOT NULL DEFAULT 0`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_by TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - CHECKs: `parent_id IS NULL OR provider_id IS NULL`, `parent_id IS NULL OR province_code IS NOT NULL OR postal_pattern IS NOT NULL OR postal_range_start IS NOT NULL`, `postal_range_start IS NULL OR postal_range_end IS NULL OR postal_range_start <= postal_range_end`.
   - Partial unique indexes:
     - `UNIQUE(shop_id, country_code) WHERE province_code IS NULL AND postal_pattern IS NULL AND postal_range_start IS NULL AND deleted_at_ms IS NULL`
     - `UNIQUE(shop_id, country_code, COALESCE(province_code, ''), COALESCE(postal_pattern, ''), COALESCE(postal_range_start, -1), COALESCE(postal_range_end, -1)) WHERE deleted_at_ms IS NULL AND (province_code IS NOT NULL OR postal_pattern IS NOT NULL OR postal_range_start IS NOT NULL)`

3. **`tax_rates`**
   - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `tax_region_id TEXT NOT NULL`, `name TEXT NOT NULL`, `code TEXT NOT NULL`, `rate_ppm INTEGER NOT NULL`, `cess_ppm INTEGER NOT NULL DEFAULT 0`, `fixed_per_qty_minor INTEGER NOT NULL DEFAULT 0`, `tax_scope TEXT NOT NULL DEFAULT 'ALL'` (`ALL | GOODS | SERVICE | SHIPPING | COMMISSION`), `is_default INTEGER NOT NULL DEFAULT 0`, `is_combinable INTEGER NOT NULL DEFAULT 0`, `is_compound INTEGER NOT NULL DEFAULT 0`, `price_include_override INTEGER`, `customer_group_id TEXT`, `effective_from_ms INTEGER`, `expires_at_ms INTEGER`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_by TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - Partial unique index: `UNIQUE(shop_id, tax_region_id) WHERE is_default = 1 AND deleted_at_ms IS NULL`.

4. **`tax_rate_rules`**
   - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `tax_rate_id TEXT NOT NULL`, `reference TEXT NOT NULL` (`product | product_type | product_category | product_collection | product_tag | shipping_option | customer_group | hsn_prefix`), `reference_id TEXT NOT NULL`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_by TEXT`, `created_at_ms INTEGER NOT NULL`, `deleted_at_ms INTEGER`.
   - Partial unique index: `UNIQUE(shop_id, tax_rate_id, reference, reference_id) WHERE deleted_at_ms IS NULL`.

### 3.2 Multi-Provider `tax_lines` Ledger, Encrypted `tax_identifiers` & Exemptions

5. **`tax_lines`**
   - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `target_kind TEXT NOT NULL` (`LINE_ITEM | SHIPPING_METHOD | FEE | SURCHARGE`), `target_id TEXT NOT NULL`, `order_or_cart_id TEXT NOT NULL`, `provider_id TEXT NOT NULL`, `tax_rate_id TEXT`, `code TEXT NOT NULL`, `description TEXT`, `rate_ppm INTEGER NOT NULL`, `amount_minor INTEGER NOT NULL`, `is_inclusive INTEGER NOT NULL DEFAULT 0`, `is_manual INTEGER NOT NULL DEFAULT 0`, `is_frozen INTEGER NOT NULL DEFAULT 0`, `taxability_reason TEXT NOT NULL DEFAULT 'STANDARD_RATED'`, `country_code TEXT NOT NULL`, `state_code TEXT`, `original_tax_line_id TEXT`, `data_json TEXT NOT NULL DEFAULT '{}'`, `metadata_json TEXT NOT NULL DEFAULT '{}'`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.

6. **`tax_identifiers`** & **`tax_exemption_certificates`**
   - `tax_identifiers`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `owner_kind TEXT NOT NULL` (`CUSTOMER | COMPANY | SELLER | CART_OVERRIDE | ORDER_SNAPSHOT`), `owner_id TEXT NOT NULL`, `identifier_kind TEXT NOT NULL` (`GSTIN | PAN_NUMBER | TAN_NUMBER | VAT_ID | UIN`), `value_sealed TEXT NOT NULL`, `value_hmac TEXT NOT NULL`, `value_masked TEXT NOT NULL`, `country_code TEXT NOT NULL`, `state_code TEXT`, `gst_category TEXT NOT NULL`, `verification_status TEXT NOT NULL DEFAULT 'UNVERIFIED'` (`UNVERIFIED | VERIFIED | REJECTED`), `is_frozen INTEGER NOT NULL DEFAULT 0`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.
     - Resolution rule: `CART_OVERRIDE > COMPANY > CUSTOMER` (preferring `VERIFIED`, accepting Mod-36 checksummed `UNVERIFIED` GSTIN for B2B SME checkout unless shop enables `require_verified_gstin = true`).
   - `tax_exemption_certificates`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `customer_id TEXT`, `company_id TEXT`, `country_code TEXT NOT NULL`, `state_code TEXT`, `reason_code TEXT NOT NULL` (uppercase e.g. `RESALE | SEZ | EXPORT | GOVT | DIPLOMATIC | NONPROFIT`), `certificate_number TEXT NOT NULL`, `status TEXT NOT NULL DEFAULT 'PENDING'` (`PENDING | VERIFIED | EXPIRED | REVOKED`), `valid_from_ms INTEGER NOT NULL`, `expires_at_ms INTEGER`, `item_overrides_json TEXT NOT NULL DEFAULT '[]'`, `version INTEGER NOT NULL DEFAULT 1`, `created_at_ms INTEGER NOT NULL`, `updated_at_ms INTEGER NOT NULL`.
   - `CompanyDto.tax_exempt = true` (passed by trusted caller) is honored even without a certificate row (`CUSTOMER_EXEMPT`), while per-certificate jurisdiction & per-line `ItemOverride` validation fails safe (unknown item overrides rejected rather than over-exempted).

### 3.3 India GST Multi-Branch Profiles, Self-Contained Invoices, Credit/Debit Notes & Withholding

7. **`tax_configs`** (Shop-wide policy defaults)
   - `shop_id TEXT PRIMARY KEY`, `gst_mode TEXT NOT NULL` (`ZERO_GST | MRP_INCLUSIVE | EXCLUSIVE_B2B | COMPOSITION`), `composition_rate_ppm INTEGER NOT NULL DEFAULT 0`, `default_gstin_profile_id TEXT`, `seller_state_code TEXT` (nullable for non-India stores; required when India GST enabled), `annual_turnover_minor INTEGER NOT NULL DEFAULT 0`, `eway_threshold_minor INTEGER NOT NULL DEFAULT 5000000`, `einvoice_turnover_threshold_minor INTEGER NOT NULL DEFAULT 5000000000`, `require_verified_gstin INTEGER NOT NULL DEFAULT 0`, `enable_tcs_tds INTEGER NOT NULL DEFAULT 0`, `b2cl_threshold_minor INTEGER NOT NULL DEFAULT 10000000`, `rounding_mode TEXT NOT NULL DEFAULT 'PER_LINE'` (`PER_LINE | GLOBAL_SLAB`), `cash_rounding_interval_minor INTEGER NOT NULL DEFAULT 0`, `shipping_tax_strategy TEXT NOT NULL DEFAULT 'HIGHEST_ITEM_RATE'`, `fixed_shipping_tax_bps INTEGER NOT NULL DEFAULT 0`, `shipping_sac_code TEXT NOT NULL DEFAULT '996812'`, `seller_upi_vpa TEXT`, `version INTEGER NOT NULL DEFAULT 1`, `updated_at_ms INTEGER NOT NULL`.

8. **`tax_gstin_profiles`** (Solves Multi-Branch Warehouse `gstin_branch` + Multi-Seller Invoices + Seller LUT + Rule 46(b) FY Sequences!)
   - `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `seller_id TEXT` (NULL = primary merchant; set = marketplace seller), `location_id TEXT` (optional branch/godown binding), `gstin TEXT NOT NULL`, `pan_number TEXT NOT NULL`, `legal_name TEXT NOT NULL`, `trade_name TEXT`, `address_line_1 TEXT NOT NULL`, `address_line_2 TEXT`, `city TEXT NOT NULL`, `pincode TEXT NOT NULL`, `state_code TEXT NOT NULL`, `lut_number TEXT`, `lut_valid_from_ms INTEGER`, `lut_valid_to_ms INTEGER`, `fiscal_year TEXT NOT NULL` (`"2025-26"`), `invoice_prefix TEXT NOT NULL DEFAULT 'INV'`, `credit_note_prefix TEXT NOT NULL DEFAULT 'CN'`, `next_invoice_seq INTEGER NOT NULL DEFAULT 1`, `next_cn_seq INTEGER NOT NULL DEFAULT 1`, `is_active INTEGER NOT NULL DEFAULT 1`, `version INTEGER NOT NULL DEFAULT 1`, `updated_at_ms INTEGER NOT NULL`.
   - Sequence allocation executes inside atomic `UPDATE tax_gstin_profiles SET next_invoice_seq = next_invoice_seq + 1 ... RETURNING next_invoice_seq - 1` inside the same D1 batch as `gst_invoices` INSERT (zero sequence gaps on rollback!).

9. **`gst_invoices`** & **`gst_invoice_lines`** (100% DB Self-Contained for PDF/NIC/CA Pack)
   - `gst_invoices`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `order_id TEXT NOT NULL`, `gstin_profile_id TEXT NOT NULL`, `seller_id TEXT`, `fiscal_year TEXT NOT NULL`, `invoice_number TEXT NOT NULL` (`<= 16` chars `[A-Za-z0-9-/]`), `document_kind TEXT NOT NULL` (`TAX_INVOICE | BILL_OF_SUPPLY | INVOICE_CUM_BILL_OF_SUPPLY | SELF_INVOICE`), `supply_type TEXT NOT NULL`, `gst_mode TEXT NOT NULL`, `gstr_section TEXT NOT NULL`, `is_reverse_charge INTEGER NOT NULL DEFAULT 0`, `is_lut_wop INTEGER NOT NULL DEFAULT 0`, `seller_gstin TEXT`, `seller_state_code TEXT NOT NULL`, `buyer_gstin TEXT`, `buyer_pan_number_masked TEXT`, `buyer_state_code TEXT NOT NULL`, `buyer_gst_category TEXT NOT NULL`, `seller_snapshot_json TEXT NOT NULL`, `buyer_snapshot_json TEXT NOT NULL`, `dispatch_snapshot_json TEXT`, `ship_snapshot_json TEXT`, `export_snapshot_json TEXT`, `taxable_minor INTEGER NOT NULL`, `cgst_minor INTEGER NOT NULL`, `sgst_minor INTEGER NOT NULL`, `igst_minor INTEGER NOT NULL`, `cess_minor INTEGER NOT NULL DEFAULT 0`, `tcs_minor INTEGER NOT NULL DEFAULT 0`, `tds_minor INTEGER NOT NULL DEFAULT 0`, `round_off_minor INTEGER NOT NULL DEFAULT 0`, `total_minor INTEGER NOT NULL`, `requires_eway_bill INTEGER NOT NULL DEFAULT 0`, `requires_einvoice INTEGER NOT NULL DEFAULT 0`, `irn_status TEXT NOT NULL DEFAULT 'NOT_APPLICABLE'`, `irn TEXT`, `ack_no TEXT`, `ack_dt TEXT`, `signed_qr_code TEXT`, `signed_invoice_jwt TEXT`, `einvoice_payload_json TEXT`, `hsn_summary_json TEXT NOT NULL`, `upi_qr_payload TEXT`, `is_frozen INTEGER NOT NULL DEFAULT 1`, `status TEXT NOT NULL DEFAULT 'ISSUED'` (`ISSUED | CANCELLED`), `issued_at_ms INTEGER NOT NULL`.
   - Partial unique indexes:
     - `UNIQUE(shop_id, invoice_number)`
     - `UNIQUE(shop_id, order_id, COALESCE(seller_id, ''), seller_state_code, COALESCE(seller_gstin, '')) WHERE status = 'ISSUED'` (prevents duplicate active invoices on order retry while allowing re-issue after formal cancellation).
   - `gst_invoice_lines`: `id TEXT PRIMARY KEY`, `shop_id TEXT NOT NULL`, `gst_invoice_id TEXT NOT NULL`, `source_line_id TEXT NOT NULL`, `sku TEXT NOT NULL`, `title TEXT NOT NULL`, `hsn_code TEXT NOT NULL`, `is_service INTEGER NOT NULL DEFAULT 0`, `is_eco_9_5 INTEGER NOT NULL DEFAULT 0`, `uqc TEXT NOT NULL DEFAULT 'NOS'`, `qty INTEGER NOT NULL`, `unit_price_minor INTEGER NOT NULL`, `discount_minor INTEGER NOT NULL`, `taxable_minor INTEGER NOT NULL`, `gst_rate_ppm INTEGER NOT NULL`, `cess_ppm INTEGER NOT NULL DEFAULT 0`, `cgst_minor INTEGER NOT NULL`, `sgst_minor INTEGER NOT NULL`, `igst_minor INTEGER NOT NULL`, `cess_minor INTEGER NOT NULL DEFAULT 0`, `line_total_minor INTEGER NOT NULL`, `gstr_section TEXT NOT NULL`.

10. **`gst_credit_notes`**, **`eway_bills`**, **`lower_deduction_certs`**, **`tax_withholding_entries`**, **`ca_export_batches`**
    - `gst_credit_notes`: `id`, `shop_id`, `refund_id`, `original_invoice_id`, `note_kind` (`CREDIT_NOTE | DEBIT_NOTE`), `adjustment_kind` (`STANDARD | PRICE_ADJUSTMENT`), `note_number` (`<= 16` chars), `gstr_section`, `reason`, `buyer_gstin`, `buyer_state_code`, `taxable_minor`, `cgst_minor`, `sgst_minor`, `igst_minor`, `cess_minor`, `round_off_minor`, `total_minor`, `hsn_summary_json`, `recorded_share_lines_json`, `irn`, `issued_at_ms`, `UNIQUE(shop_id, note_number)`.
    - `eway_bills`: `id`, `shop_id`, `gst_invoice_id`, `transaction_type`, `dispatch_pincode`, `delivery_pincode`, `distance_km`, `transporter_id`, `vehicle_no`, `ewb_number`, `ewb_valid_until_ms`, `status`, `created_at_ms`.
    - `lower_deduction_certs`: `id`, `shop_id`, `pan_number_sealed`, `pan_number_hmac`, `pan_number_masked`, `section_code`, `certificate_no`, `reduced_rate_ppm`, `limit_minor`, `utilized_minor`, `valid_from_ms`, `valid_to_ms`.
    - `tax_withholding_entries`: `id`, `shop_id`, `financial_year` (`"2025-26"`), `gst_invoice_id`, `credit_note_id`, `pan_number_hmac`, `pan_number_masked`, `section_code`, `base_kind`, `taxable_base_minor`, `withheld_minor`, `status`, `ldc_id`, `created_at_ms`.
    - `ca_export_batches`: `id`, `shop_id`, `period_yyyymm`, `b2b_count`, `b2cl_count`, `b2cs_count`, `exp_count`, `sez_count`, `cdnr_count`, `cdnur_count`, `outward_taxable_minor`, `net_tax_minor`, `payload_sha256`, `created_at_ms`.

---

## 4. Core Calculation & Precedence Semantics

### 4.1 4-Tier `resolve_price_include` (Fixes `ExclusiveB2B` vs `region.is_tax_inclusive`)
For every taxable line, tax-inclusiveness resolves strictly in this priority order:
1. `tax_rate.price_include_override` (`Some(true|false)`)
2. Explicit `PricePreferenceDto` / line override (`is_tax_inclusive`)
3. Active `tax_configs.gst_mode` when operating in India (`country_code == "IN"`): `MrpInclusive => true`, `ExclusiveB2B => false`, `ZeroGst | Composition => false`
4. Region fallback (`region.is_tax_inclusive`)

### 4.2 Rule Matching, Time Window & Discounts (`engine_rules.rs` + `engine_calc.rs`)
1. **Gift Cards & Disabled Auto-Tax:** Skip `is_giftcard = true`. If `!force_tax_calculation && !automatic_taxes`, skip calculation cleanly and keep manual `tax_lines` untouched (`"none"`).
2. **Geographic Specificity Cascade:** Normalize `country_code` (ISO-2 uppercase) and `province_code` (TIN `"27"` or `"IN-MH"` via `lookup_india_state` or generic province string):
   - Rank matching regions: `postal_exact > postal_range > province > country_root` (must link to valid country parent `province_code IS NULL`).
3. **Rule Filter & 7+Tier Priority:** Filter active `tax_rates` by `effective_from_ms <= tax_date_ms < expires_at_ms`, `customer_group_id` match (preferring group-specific over `NULL`), and `tax_scope`:
   - Sub-region (`postal`/`province`): (1) `shipping_option | product` > (2) `product_type` > (3) `category | collection | tag | hsn_prefix` > (4) `is_default`
   - Country root: (5) `shipping_option | product` > (6) `product_type | taxonomy | hsn_prefix` > (7) `is_default` (or `default_tax_rate_ppm`).
4. **Combinability:** Take `r0 = prioritized[0]`. If `r0.is_combinable`, append direct `parent_id` rate (`additive` unless `is_compound = true` explicitly enabled). Return ALL matched `TaxLine`s per item.
5. **Pre-Tax Promo Apportionment & Exemption Stripping:**
   - If caller passes order-level promo discount (`order_discount_minor > 0`), apportion across discountable items using integer largest-remainder before tax calculation so cart tax totals match NIC e-Invoice discounts identically.
   - **Saleor Exemption Fix:** When `price_includes_tax = true` and item/buyer is exempt (`TAX_STATE_FREE`, `SEZ_LUT`, `EXPORT_WOP`, verified `TaxExemptionCertificate`, `CompanyDto.tax_exempt`), always extract net base using the resolved base rate (`net = round_half_up(gross * 1_000_000 / (1_000_000 + R_ppm))`) and set `tax = 0`, `gross = net`.
6. **Precision, Rounding & Shipping Strategies:**
   - `rust_decimal::Decimal` (`MidpointAwayFromZero` half-up) + `i128` overflow-safe math -> `Paise::validate_d1_safe()`.
   - Modes: `PER_LINE` vs `GLOBAL_SLAB` (sum bases per `(rate_ppm, code)`, round once, smooth penny allocation via largest fractional remainders) + Cash interval rounding (`round_off_minor`) + Zero-decimal currency gross preservation (`JPY` rule: `tax = gross - net`).
   - All 4 Shipping Strategies: `FIXED_RATE_BPS`, `HIGHEST_ITEM_RATE`, `WEIGHTED_BLENDED`, and `PROPORTIONAL_SPLIT` (`TaxRuleShares` net<->gross weight conversion across active item slabs + largest-remainder cent distribution).
   - `RecordedShare` + `LargestRemainder` immutable credit-note allocation capped against `SUM(credited_minor) <= original_minor`.

---

## 5. India GST, TDS/TCS, e-Invoice JSON v1.1 & CA Exports

1. **8 GST Treatments & Cross-Border Behavior (`engine_gst.rs`):**
   - `Unregistered | Consumer`, `RegisteredRegular`, `Composition`, `Sez`, `Overseas`, `DeemedExport`, `UinHolders`.
   - Non-India shipping addresses (`country_code != "IN"`):
     - `get_tax_lines` evaluates matching non-India `tax_regions` when configured (e.g., US/UK/EU tax), OR `gst_invoice` applies India Export rules (`EXPWP` IGST or `EXPWOP` 0% under active `tax_gstin_profiles.lut_number`).
     - In `ZeroGst` or `Composition` seller mode, domestic India buyer tax is forced to `0` (`Bill of Supply` title; `B2B GSTIN` billing rejected cleanly unless `MrpInclusive` or `ExclusiveB2B`).
   - Place of Supply `"01..=38 | 97 | 96"` + equal `CGST == SGST` + `round_off` via `storeos_kernel::types::money::Paise::split_equal_cgst_sgst`.
   - Explicit `is_eco_9_5` flag on invoice lines drives `ECO_9_5` GSTR-1 section tagging.
2. **Withholding Tax Rules (`194Q`, `194O`, `206C1H`, `393`) (`compliance.rs`):**
   - Controlled by `tax_configs.enable_tcs_tds` (default `false` for 0% Sec 52 D2C safety).
   - Configurable policy per shop/section (`WithholdingRuleConfig`: `section_code`, `threshold_minor`, `rate_ppm`, `no_pan_rate_ppm`, `only_on_excess`, `base_includes_gst`, `add_to_invoice_total`):
     - **TCS (`206C1H`):** added to `gst_invoices.tcs_minor` and increases `total_minor` (`ValDtls.OthChrg` in NIC JSON).
     - **TDS (`194Q`, `194O`, IT Act 2025 `393`):** recorded in `tds_minor` + `tax_withholding_entries` per `financial_year` (`"2025-26"`), deducted during payment settlement while leaving statutory GST `total_minor` intact.
     - Lower Deduction Certificate (`lower_deduction_certs`) cap checks + proportional reversal on credit notes.
3. **NIC e-Invoice JSON v1.1, e-Waybill, PDF & CA Pack:**
   - **NIC v1.1 (`einvoice.rs`):** Deterministic builder from persisted `gst_invoices` + `gst_invoice_lines` (`TranDtls`, `DocDtls`, `SellerDtls`, `BuyerDtls` with `URP`/`96`/`999999`, `DispDtls`, `ShipDtls`, `ExpDtls`, `ItemList`, `ValDtls`), collapsing negative promo lines into item `Discount` grouped by `(HsnCd, GstRt)`, supporting `2150` duplicate IRN JWT verification (`±1` `TotInvVal`), row lock state transitions (`PENDING` -> `GENERATED`), and immutability freeze (`is_frozen = 1`).
   - **e-Waybill (`compliance.rs`):** Blocks services-only invoices (`hsn.starts_with("99")`), validates 6-digit pincodes, requires `distance_km > 0` for same-pincode transfers, blocks EWB-by-IRN for `CRN`/`DBN`.
   - **Pure-Rust PDF (`pdf_invoice.rs`):** `pdf-writer` A4 GST Invoice (`Tax Invoice | Bill of Supply | Invoice-cum-Bill of Supply | Self-Invoice` + Copy legend + HSN Summary + Reverse Charge/LUT legend + UPI QR data payload) & 80mm POS receipt.
   - **CA Monthly Pack (`ca_export.rs`):** Persists `ca_export_batches` with SHA-256 digest and generates Portal `GSTR-1` JSON (all buckets: B2B, B2CL, B2CS, EXPWP/EXPWOP, SEZWP/SEZWOP, CDNR, CDNUR, ECO 9(5), Nil/Exempt, HSN), `GSTR-3B` net signed summary, CSV (`sanitize_csv_cell`), Tally XML (`escape_xml`), and multi-sheet `.xlsx` (`rust_xlsxwriter`).

---

## 6. Module Layout (`<= 450` Lines/File, Zero `mod.rs`)

Directory: `C:\Users\satya\Documents\storeos-v2\packages\modules\tax\`
- `Cargo.toml`
- `src/lib.rs`
- `src/migrations.rs`
- `src/models.rs` & `src/models_gst.rs`
- `src/validators.rs`
- `src/decoders.rs`
- `src/repository.rs` & `src/repository_gst.rs`
- `src/engine_rules.rs`, `src/engine_calc.rs`, `src/engine_gst.rs`
- `src/provider.rs`
- `src/region_rate_service.rs`, `src/calculation_service.rs`, `src/gst_service.rs`
- `src/einvoice.rs`, `src/compliance.rs`, `src/pdf_invoice.rs`, `src/ca_export.rs`, `src/service.rs`
- `src/tests_medusa_parity.rs`, `src/tests_gst_compliance.rs`, `src/tests_security_sqlite.rs`

---

## 7. Verification Gates

1. Workspace `Cargo.toml` registration (`packages/modules/tax`).
2. `cargo clippy --workspace --all-targets --offline -- -D warnings` (0 warnings).
3. `cargo test --workspace --offline` (all unit + `RealSqliteStore` integration tests green).
4. `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (full Edge WASM compile).
5. File-length check (`<= 450` lines/file) and zero competitor brand names across `packages/`.
