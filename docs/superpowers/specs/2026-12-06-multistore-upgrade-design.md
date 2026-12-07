# StoreOS V2 — Zero-Gap Multi-Store, Multi-Domain & Edge Security Design Spec

**Date:** 2026-12-06  
**Status:** Approved Architecture — Pre-Implementation Blueprint  
**Target Scope:** `storeos-kernel`, `storeos-mod-common`, `storeos-rbac`, `storeos-store`, `storeos-sales-channel`, `storeos-api-key`, `storeos-mailbox`  
**20-Repo Parity Baseline:** Synthesized after direct line-level inspection of all local reference codebases:
- Commerce & SaaS Cores: `StoreOS V1`, `Medusa`, `Mercur`, `Shopware`, `Saleor`, `Vendure`, `Spree`, `Solidus`, `EverShop`, `bolt.diy`
- ERP / Multi-Website / Multi-Company: `Odoo`, `ERPNext`, `OroCommerce`
- Edge Gateways & Payment Security: `Hyperswitch`, `Kong`, `Apache APISIX`, `OwnPay`

---

## 1. Non-Negotiable Architecture & Rust Quality Contract (`AGENTS.md`)

1. **Zero Competitor Branding:** Zero third-party platform names inside `packages/*`.
2. **File & Module Discipline:** Every `.rs` source and test file strictly `<= 450` lines. Zero `mod.rs` files (`<name>.rs` + `<name>/...` only).
3. **WASM & D1 Discipline:** `#![forbid(unsafe_code)]`, zero `.unwrap()`, zero `.expect()`, zero `panic!`, zero unchecked `[i]` slicing in production, zero floats (`f32`/`f64`) for money/weights/rates, bounded D1 batches (`<= 90` params, `<= 100` stmts, `LIMIT`), and offline `wasm32-unknown-unknown` build green.
4. **Verified Pure-Rust Crates Added Offline (`Cargo.lock` + `.cargo` verified):**
   - `idna = "1.1"` (already in `Cargo.lock`, `no_std + alloc`, MIT/Apache-2.0) -> RFC 3490 / UTS-46 Punycode IDNA normalization, stopping Unicode homograph domain spoofing.
   - `ipnet = "2.12"` (cached offline, `MIT OR Apache-2.0`, zero C deps) -> RFC-compliant IPv4/IPv6 CIDR parsing & membership checks for `TrustedProxyPolicy` and Store/Channel maintenance IP allowlists.
   - Reusing already-approved workspace crates: `hmac`, `sha2`, `constant_time_eq`, `subtle`, `zeroize`, `argon2`, `url`, `rust_decimal`, `chrono`, `thiserror`, `hex`, `getrandom`.

---

## 2. Complete 20-Repo Gap Closure Matrix

| # | Capability / Hardening Area | Reference Benchmark Sources | Target Crates & Modules |
|---|---|---|---|
| **1** | **Legal Entity (`Company != Store`) & Resource Isolation** | Odoo (`res.company`), ERPNext (`Company`, `CompanyRestriction`), OroCommerce (`Organization`, `SameOrganization`), Hyperswitch (`Org -> Merchant -> Profile`) | `kernel::types::ids`, `store::{company_models, company_repository, company_service}` |
| **2** | **Host, IDNA Punycode, Port, Subdomain & Path-Prefix Routing** | Shopware (`SalesChannelDomain`, `RequestTransformer`), Odoo (`domain_punycode`), EverShop (`localeResolution`), StoreOS V1 | `kernel::security::sanitize`, `store::{models, domain_models, domain_service, route_resolver}` |
| **3** | **Split-Brain & Domain Hijack Elimination** | OwnPay, APISIX, Kong, Medusa, StoreOS V1 | `kernel::security::sanitize` (shared reserved host guard), `store` (`stores.primary_domain` synced only via `store_domains`), `mailbox::domains_service` (DNS proof enforced) |
| **4** | **Trusted Edge Host, SNI-vs-Host Correlation & Safe Redirects** | Kong, APISIX, OwnPay (`CURLOPT_RESOLVE` + IP pinning concepts) | `kernel::gateway::trusted_proxy` (`extract_trusted_host`, Cloudflare CIDR enforcement, duplicate `Host` rejection, TLS SNI check) |
| **5** | **Strict Fail-Closed Routing, DNS Re-Verify & Quarantine** | OwnPay (`DnsVerificationJob`), Medusa, Shopware | `store::domain_service`, `store::lifecycle_service`, `store::route_resolver` (`Verified` + `Active` SSL + non-quarantined + cascade delete) |
| **6** | **Dynamic Verified-Domain CORS, Strict `Sec-Fetch-Site` & Scoped Keys** | Spree (`AllowedOrigin`), Saleor (`cors_handler`), Kong/APISIX bug fixes, OwnPay API key fix, Hyperswitch rate limits | `kernel::gateway::csrf_cors`, `kernel::gateway::throttle`, `kernel::rbac`, `api_key::{models, token, crud_service, auth_service}` |
| **7** | **Store Lifecycle (`Paused`/`Suspended`/`Halted`), Maintenance CIDR & Password Gate** | Shopware (`IpUtils` CIDR allowlist), Saleor (`allow_storefront_traffic`), Spree (`storefront_access`), StoreOS V1 (`coming_soon` + unlock), OwnPay (`StatusGuard`) | `store::{access_gate_service, policy_service, route_resolver}` |
| **8** | **B2B / B2C Access, Account Scope, Checkout Policy & Order Caps** | Odoo (`ecommerce_access`, `specific_user_account`, `account_on_checkout`), OroCommerce (`guest_checkout`, `min/max_order_amount`, `Consents`), Spree (`Market`) | `store::{models, policy_models, policy_service}` |
| **9** | **Locale Completeness, Bot-Safe Geo-IP, `hreflang`, Redirects & SEO/Robots** | Odoo (`is_a_bot`, `website.rewrite`, `robots.txt` non-canonical `Disallow: /`), OroCommerce (`Firewall`, `RobotsTxt`), Shopware (`HreflangLoader`), EverShop (`expandLocales`) | `store::{locale_service, redirect_service, route_resolver}`, `sales_channel::feed_service` |
| **10** | **Concurrent / Fiscal Document Sequences (`{ABBR}-{FY}-{SEQ}`)** | Odoo (`ir.sequence` gapless), ERPNext (`naming_series`), Spree (`document_number_format`), StoreOS V1 (`order_id_suffix`, `next_order_seq`) | `store::{sequence_models, sequence_repository, sequence_service}` |
| **11** | **Storefront Identity: Brand, Legal, Grievance, Email Sender & Theme/GDPR** | Spree (`Store`, `Policy`, `EmailBranding`), Saleor (`SiteSettings`), OroCommerce (`SellerInfoProvider`), Odoo (`cookies_bar`), StoreOS V1 | `store::{brand_models, brand_repository, brand_service}` |
| **12** | **Channel Constraints, Sparse Config Fallback, Provisioning & 1-Call Bootstrap** | OroCommerce (`FallbackBundle`), Spree (`ProvisionDefaults`), Vendure (`ChannelAware`), Shopware (`SalesChannelValidator`), StoreOS V1 (`StorefrontBootstrap`) | `store::{bootstrap_service, domain_models}`, `sales_channel::{models, lifecycle_service, migrations}` |

---

## 3. Kernel & Shared Cross-Crate Upgrades (`storeos-kernel`, `storeos-mod-common`, `storeos-rbac`)

### 3.1 Typed IDs (`packages/core/kernel/src/types/ids.rs`)
Add zero-cost phantom-tagged ULID types to `define_typed_ids!`:
- `StoreCompanyId => StoreCompanyTag`
- `StoreRedirectId => StoreRedirectTag`
- `StoreSequenceId => StoreSequenceTag`
- `StoreSequenceRangeId => StoreSequenceRangeTag`

### 3.2 Host, IDNA Punycode & Shared Reserved Host Guard (`packages/core/kernel/src/security/sanitize.rs`)
1. Add `NormalizedHost`:
   - `pub hostname: String` (canonical ASCII Punycode lowercase via `idna::domain_to_ascii_strict`, no trailing dot, no port, no brackets)
   - `pub port: Option<u16>` (`1..=65535`)
   - `pub host_with_port: String` (`[v6]` / `[v6]:port` / `host` / `host:port`)
2. Keep `normalize_and_verify_host(raw: &str)` backwards compatible while backing DNS conversion with `idna` (`strict`, rejecting empty labels, `_`, spaces, `@`, `\`, `/`, `%`, leading/trailing `-`, labels `> 63`, total `> 253`).
3. Add `normalize_host_with_port(raw: &str) -> Result<NormalizedHost, EngineError>` so gateway/CORS/CSRF callers NEVER drop ports silently.
4. Add shared `validate_reserved_platform_host(hostname: &str, allow_platform_subdomain_slug: Option<&str>) -> Result<(), EngineError>`:
   - Blocks `storeos.in`, `mail.storeos.in`, `shops.storeos.in`, `cname.storeos.in`, `.workers.dev`, `.pages.dev`, `.localhost`, `.local`, `.internal`, `localhost`, metadata hosts, raw IPs, single-label hosts, and wildcard `*`.
   - Allows `<slug>.storeos.in` **strictly and only** when `allow_platform_subdomain_slug` matches normalized `<slug>` for explicit platform subdomain provisioning (`DomainKind::PlatformSubdomain`).
   - Invoked by BOTH `storeos-store` and `storeos-mailbox` (single source of truth).
5. Add canonical `sanitize_route_path_prefix(raw: &str) -> Result<String, EngineError>`:
   - Normalizes empty or `"/"` -> `"/"`.
   - Non-root paths (`"/en"`, `"/us-west"`) cleaned via segment check: lowercase ASCII `[a-z0-9-_]`, no `..`, no `?`/`#`/`//`, leading `/`, no trailing `/` (`<= 64` bytes).

### 3.3 Edge Trusted Proxy Host, TLS SNI Correlation & CIDR Engine (`packages/core/kernel/src/gateway/trusted_proxy.rs`)
1. Back `IpCidr` cleanly with `ipnet::IpNet` (re-exporting `IpCidr` wrapper for zero breaking changes across existing callers while inheriting standard RFC v4/v6 CIDR containment).
2. Fix **critical `cloudflare_edge()` trust bypass bug**:
   - `TrustedProxyPolicy::cloudflare_edge()` populates documented Cloudflare edge IPv4/IPv6 CIDR blocks (`173.245.48.0/20`, `103.21.244.0/22`, `103.22.200.0/22`, `103.31.4.0/22`, `141.101.64.0/18`, `108.162.192.0/18`, `190.93.240.0/20`, `188.114.96.0/20`, `197.234.240.0/22`, `198.41.128.0/17`, `162.158.0.0/15`, `104.16.0.0/13`, `104.24.0.0/14`, `172.64.0.0/13`, `131.0.72.0/22`, `2400:cb00::/32`, `2606:4700::/32`, `2803:f800::/32`, `2405:b500::/32`, `2405:8100::/32`, `2a06:98c0::/29`, `2c0f:f248::/32`) plus provides `TrustedProxyPolicy::unverified_edge_dev()` ONLY for tests without peer IP if needed.
   - Enforce **`direct_peer_ip.is_some_and(|ip| policy.is_trusted_peer(ip))`** inside BOTH `extract_client_ip` (`CF-Connecting-IP`) AND `sanitize_outbound_forwarded_headers` so direct-to-origin spoofing is impossible.
3. Add `ResolvedEdgeHost` and `extract_trusted_host(policy, direct_peer_ip, handshake_sni, headers)`:
   - Reject missing/empty/duplicate conflicting `Host` headers (Kong/OwnPay split-host prevention).
   - Extract `X-Forwarded-Host` or RFC 7239 `Forwarded` (`host=`) ONLY when `direct_peer_ip` matches `policy.trusted_cidrs`; reject multi-value comma lists containing differing hosts or `@`/control characters.
   - Normalize via `normalize_host_with_port`.
   - If `handshake_sni` is provided over TLS, verify case-insensitive/Punycode match between `handshake_sni` and resolved `hostname` unless an explicit same-tenant multi-SAN proof applies (blocking Kong/APISIX TLS SNI vs HTTP `Host` domain fronting).

### 3.4 CORS & CSRF Hardening (`packages/core/kernel/src/gateway/csrf_cors.rs`)
1. Add shared strict origin parser `parse_canonical_http_origin(raw: &str, allow_http_loopback: bool) -> Option<CanonicalOrigin>`:
   - Case-insensitive scheme (`https://` always; `http://` ONLY for `localhost`, `127.0.0.1`, `[::1]` when `allow_http_loopback == true`).
   - Normalizes default ports (`https -> 443`, `http -> 80`), strips trailing `:port` cleanly via `normalize_host_with_port`, rejects wildcards `*`, paths `/`, queries `?`, `#`, `@`, `\`.
2. Fix `verify_sec_fetch_site(method, sec_fetch_site, origin, expected_host)` & add `verify_sec_fetch_site_strict(..., expected_scheme: &str, expected_port: u16)`:
   - Case-insensitive `https://` / `http://` prefix check + canonical `(scheme, host, port)` verification so `http://shop.com:9999` CANNOT satisfy `https://shop.com`.
3. Fix `CorsResponsePolicy`:
   - `validate()` rejects empty origins, `"null"`, `*` with `allow_credentials = true`, arbitrary wildcard strings (`**`, `*.com`), and non-canonical origin strings when `require_canonical_origins = true`.
   - Add `CorsResponsePolicy::from_verified_domains(verified_domains: &[String], extra_origins: &[String], allow_dev_localhost: bool)`.
   - `response_headers()` compares parsed `CanonicalOrigin` equality (`https://shop.com:443` == `https://shop.com`) and ALWAYS emits `Vary: Origin`.

### 3.5 Hierarchical Rate-Limit Key & Tenant DEK Envelope (`kernel/src/gateway/throttle.rs`, `kernel/src/rbac.rs`, `kernel/src/security/auth_tokens.rs`)
1. Add `RateLimitScopeKey` in `throttle.rs` (Hyperswitch isolated buckets):
   - Formats clean collision-free composite keys binding `(tier, host_or_domain_id, publishable_key_id, shop_id, client_ip)` without delimiter collisions (`|` escaped/ULID-safe).
2. Add `"store_company"`, `"store_domain"`, `"store_policy"`, `"store_brand"`, `"store_redirect"`, `"store_sequence"` to `CORE_POLICY_RESOURCES` in `rbac.rs`, and add `"gate_password_sha256"`, `"gate_password_salt"`, `"verification_token"`, `"cf_custom_hostname_id"` to `SECRET_CREDENTIAL_FIELDS` / `public_hidden_fields` in `FieldFilterPolicy` so public storefront serialization can NEVER leak domain tokens or password hashes!
3. Update `packages/modules/common/src/schema.rs` (`register_core_module_links`) with `store_companies`, `store_domains`, `store_policies`, `store_brand_profiles`, `store_redirects`, `store_sequences`, `store_sequence_ranges`.
4. Per-shop DEK sealing (`auth_tokens.rs`): add lightweight deterministic envelope helper `seal_with_tenant_dek` / `unseal_with_tenant_dek` wrapping a per-shop 32-byte DEK via `seal_secret_v2` (master KEK) so tenant secrets use tenant-isolated keys without changing Cloudflare bundle size.

---

## 4. `storeos-store` Zero-Gap Data Model & Versioned D1 Schema (`SCHEMA_VERSION = 2`)

All migrations run idempotently via `apply_versioned_migrations` (`v1 -> v2`, preserving all existing v1 databases non-destructively):

### 4.1 `store_companies` (Legal Entity Boundary)
```sql
CREATE TABLE IF NOT EXISTS store_companies (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    name TEXT NOT NULL,
    code TEXT NOT NULL,
    legal_name TEXT NOT NULL,
    tax_id TEXT,
    country_code TEXT NOT NULL DEFAULT 'IN',
    reporting_currency TEXT NOT NULL DEFAULT 'INR',
    address_json TEXT NOT NULL DEFAULT '{}',
    fiscal_year_start_month INTEGER NOT NULL DEFAULT 4,
    fiscal_year_start_day INTEGER NOT NULL DEFAULT 1,
    has_posted_transactions INTEGER NOT NULL DEFAULT 0,
    accounts_frozen_before_ms INTEGER,
    is_active INTEGER NOT NULL DEFAULT 1,
    version INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    deleted_at_ms INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_store_companies_code ON store_companies(shop_id, code) WHERE deleted_at_ms IS NULL;
```
- **Invariants:** Once `has_posted_transactions == 1`, `code` and `reporting_currency` are immutable (`COMPANY_LOCKED_AFTER_TRANSACTIONS`). Cannot soft-delete/deactivate a company referenced by an active `store`.

### 4.2 `stores` (v2 columns added cleanly via `ALTER TABLE`)
- `company_id TEXT` (links to `store_companies.id`; auto-provisioned if created via `provision_store_defaults`)
- `default_country_code TEXT NOT NULL DEFAULT 'IN'`
- `store_mode TEXT NOT NULL DEFAULT 'ONLINE_PG'` (`ONLINE_PG` | `WHATSAPP_ONLY` | `DROPSHIP_LOCAL_COD` | `PRINT_ON_DEMAND` | `MARKETPLACE`)
- `operational_status TEXT NOT NULL DEFAULT 'ACTIVE'` (`ACTIVE` | `PAUSED` | `SUSPENDED`)
- `weight_unit TEXT NOT NULL DEFAULT 'kg'` (`kg` | `g` | `lb` | `oz`)
- `unit_system TEXT NOT NULL DEFAULT 'METRIC'` (`METRIC` | `IMPERIAL`)
- `next_order_seq INTEGER NOT NULL DEFAULT 1`
- `order_id_suffix TEXT NOT NULL DEFAULT ''`
- **Split-Brain Lock:** `stores.primary_domain` is NO LONGER free-text-writable in `create_store`/`update_store` (`INVALID_DIRECT_DOMAIN_WRITE` unless synced exclusively by `StoreDomainService` / `provision_store_defaults` after verifying uniqueness across BOTH `stores.primary_domain`, `store_domains`, AND `mail_domain_configs`).

### 4.3 `store_locales` (v2 columns)
- `display_name TEXT NOT NULL DEFAULT ''`
- `url_prefix TEXT NOT NULL DEFAULT '/'`
- `is_default INTEGER NOT NULL DEFAULT 0` (enforced: strictly `1` default locale when locales non-empty!)
- `is_published INTEGER NOT NULL DEFAULT 1`

### 4.4 `store_domains` (v2 columns + quarantine + path prefix)
- `domain_kind TEXT NOT NULL DEFAULT 'CUSTOM_SUBDOMAIN'` (`PLATFORM_SUBDOMAIN` | `CUSTOM_APEX` | `CUSTOM_SUBDOMAIN`)
- `punycode_domain TEXT NOT NULL DEFAULT ''`
- `path_prefix TEXT NOT NULL DEFAULT '/'`
- `dns_cname_target TEXT NOT NULL DEFAULT 'cname.storeos.in'`
- `dns_txt_name TEXT NOT NULL DEFAULT ''` (`_storeos-verify.<punycode_domain>`)
- `cf_custom_hostname_id TEXT`
- `ssl_validation_errors_json TEXT NOT NULL DEFAULT '[]'`
- `verified_rechecked_at_ms INTEGER`
- `quarantine_until_ms INTEGER` (30-day default cooldown or configurable; cannot be reclaimed by another store until `now_ms > quarantine_until_ms`!)
- `extra_cors_origins_json TEXT NOT NULL DEFAULT '[]'`
- `snippet_set_key TEXT`
- `theme_key TEXT`
- `hreflang_use_only_locale INTEGER NOT NULL DEFAULT 0`
- `is_external_storefront INTEGER NOT NULL DEFAULT 0`
- `canonical_scheme TEXT NOT NULL DEFAULT 'https'`
- `last_checked_at_ms INTEGER`
- **Unique Host + Prefix Index & Overlap Guard:** Drop old host-only unique index in `v2` migration (or create `idx_store_domains_host_prefix ON store_domains(punycode_domain, path_prefix) WHERE deleted_at_ms IS NULL`), checking BOTH exact `(punycode_domain, path_prefix)` collision across all active + still-quarantined domains AND cross-tenant mixed-path ownership (another `shop_id` CANNOT hijack a subpath under an apex domain verified by Tenant A without explicit sharing policy!).

### 4.5 `store_policies` (v2 columns — Complete Access, B2B/B2C, Maintenance CIDR & Compliance)
- Maintenance & Access Gate:
  - `maintenance_ip_allowlist_json TEXT NOT NULL DEFAULT '[]'` (parsed & validated via `ipnet::IpNet`)
  - `allow_admin_preview_in_maintenance INTEGER NOT NULL DEFAULT 1`
  - `coming_soon_enabled INTEGER NOT NULL DEFAULT 0`
  - `password_gate_enabled INTEGER NOT NULL DEFAULT 0`
  - `gate_password_sha256 TEXT` (`argon2` PHC hash or HMAC salted SHA-256 — never returned in storefront DTOs!)
  - `gate_password_salt TEXT`
  - `waitlist_enabled INTEGER NOT NULL DEFAULT 0`
  - `public_allowlist_paths_json TEXT NOT NULL DEFAULT '["/login","/privacy","/terms"]'`
- Storefront / B2B / Checkout Modes:
  - `storefront_access_mode TEXT NOT NULL DEFAULT 'PUBLIC'` (`PUBLIC` | `LOGIN_REQUIRED` | `PRICES_HIDDEN` | `TRAFFIC_BLOCKED`)
  - `customer_account_scope TEXT NOT NULL DEFAULT 'COMPANY_SHARED'` (`COMPANY_SHARED` | `STORE_ISOLATED`)
  - `signup_mode TEXT NOT NULL DEFAULT 'OPEN'` (`OPEN` | `APPROVAL_REQUIRED` | `INVITE_ONLY` | `DISABLED`)
  - `checkout_account_mode TEXT NOT NULL DEFAULT 'OPTIONAL'` (`OPTIONAL` | `GUEST_ONLY` | `ACCOUNT_REQUIRED`)
  - `commerce_mode TEXT NOT NULL DEFAULT 'STANDARD'` (`STANDARD` | `QUOTE_ONLY_NO_PRICE` | `QUOTE_ONLY_WITH_PRICE` | `CATALOG_READONLY`)
  - `default_customer_group_id TEXT`
  - `allowed_registration_group_ids_json TEXT NOT NULL DEFAULT '[]'`
  - `min_order_minor INTEGER` (`>= 0`, `<= D1_MAX_SAFE_INT`)
  - `max_order_minor INTEGER` (`>= min_order_minor`, `<= D1_MAX_SAFE_INT`)
  - `capture_method TEXT NOT NULL DEFAULT 'AUTOMATIC'` (`AUTOMATIC` | `MANUAL`)
  - `allocation_strategy TEXT NOT NULL DEFAULT 'PRIORITIZE_SORTING_ORDER'`
  - `tax_calculation_strategy TEXT NOT NULL DEFAULT 'VERTICAL'` (`VERTICAL` | `HORIZONTAL` | `SHIP_ADDRESS`)
  - `auto_confirm_orders INTEGER NOT NULL DEFAULT 1`
  - `allow_unpaid_orders INTEGER NOT NULL DEFAULT 0`
  - `abandoned_cart_ttl_secs INTEGER NOT NULL DEFAULT 86400`
  - `track_price_history_days INTEGER NOT NULL DEFAULT 30`
  - `address_requires_phone INTEGER NOT NULL DEFAULT 1`
  - `address_requires_company INTEGER NOT NULL DEFAULT 0`
  - `cookie_banner_mode TEXT NOT NULL DEFAULT 'ESSENTIAL'` (`OFF` | `ESSENTIAL` | `OPT_IN`)
  - `blocked_third_party_domains_json TEXT NOT NULL DEFAULT '[]'`
  - `required_consent_ids_json TEXT NOT NULL DEFAULT '[]'`
- **State Invariant Enforcement:**
  - `checkout_account_mode == GuestOnly` forces `allow_guest_checkout = true`; `AccountRequired` forces `allow_guest_checkout = false`.
  - If `min_order_minor` & `max_order_minor` both set, `max_order_minor >= min_order_minor`.
  - Setting `password_gate_enabled = true` requires either an existing password hash or non-empty `new_gate_password` (`>= min_password_length` / `>= 8`).

### 4.6 `store_brand_profiles` (Brand, SEO, Legal, Sender, Email Branding & Compliance)
`shop_id PK`, `display_name`, `tagline`, `logo_url`, `dark_logo_url`, `favicon_url`, `social_og_image_url`, `brand_kit_json`, `homepage_path` (`'/'`), `navigation_menu_json`, `footer_menu_json`, `seo_title`, `seo_title_template`, `seo_description`, `seo_keywords_json`, `social_schema_json`, `custom_head_html`, `custom_footer_html`, `legal_business_name`, `gstin`, `support_email`, `support_phone`, `whatsapp_number`, `business_address_json`, `social_links_json`, `copyright_text`, `privacy_policy_url`, `terms_policy_url`, `refund_policy_url`, `shipping_policy_url`, `grievance_officer_json`, `default_from_email`, `default_from_name`, `reply_to_email`, `bcc_email`, `email_branding_json`, `cdn_base_url`, `robots_txt_mode` (`AUTO` | `CUSTOM`), `custom_robots_txt`, `llms_txt_override`, `version`, `updated_at_ms`.
- **HTML & URL Safety:** `logo_url`, `favicon_url`, `social_og_image_url`, `cdn_base_url`, policy URLs validated strictly (`https://` or safe `/relative` path); `custom_head_html`/`custom_footer_html` strictly merchant-owner/admin writable, length-capped (`<= 8192`), rejecting dangerous inline handlers if flagged or explicitly labeled trusted admin script snippets.

### 4.7 `store_redirects` (Explicit Rewrites + Safe Slug History)
```sql
CREATE TABLE IF NOT EXISTS store_redirects (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    source_path TEXT NOT NULL,
    target_path TEXT NOT NULL,
    redirect_code INTEGER NOT NULL DEFAULT 301,
    match_mode TEXT NOT NULL DEFAULT 'EXACT',
    auto_generated INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    version INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    deleted_at_ms INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_store_redirects_source ON store_redirects(shop_id, source_path) WHERE deleted_at_ms IS NULL AND is_active = 1;
```
- **Invariants:** `redirect_code IN (301, 302, 308, 404, 410)`, `source_path != target_path` (prevents self-redirect loops), `target_path` must start with `/` (internal relative) OR `https://<verified_store_domain>` (zero open redirects!), `route_resolver` marks `requires_auth_recheck = true` whenever a redirect resolves (OroCommerce Firewall invariant).

### 4.8 `store_sequences` + `store_sequence_ranges`
```sql
CREATE TABLE IF NOT EXISTS store_sequences (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    company_id TEXT,
    doc_type TEXT NOT NULL,
    sequence_code TEXT NOT NULL,
    template TEXT NOT NULL,
    mode TEXT NOT NULL DEFAULT 'GAPLESS_LOCKED',
    fiscal_reset TEXT NOT NULL DEFAULT 'FISCAL_YEAR',
    padding INTEGER NOT NULL DEFAULT 6,
    next_value INTEGER NOT NULL DEFAULT 1,
    last_issued_at_ms INTEGER,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at_ms INTEGER NOT NULL,
    deleted_at_ms INTEGER,
    UNIQUE(shop_id, doc_type, sequence_code)
);
CREATE TABLE IF NOT EXISTS store_sequence_ranges (
    id TEXT PRIMARY KEY,
    shop_id TEXT NOT NULL,
    sequence_id TEXT NOT NULL,
    period_key TEXT NOT NULL,
    next_value INTEGER NOT NULL DEFAULT 1,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(sequence_id, period_key)
);
```
- **Token Template Engine:** Formats `{ABBR}` (company code), `{FY}` (e.g. `25-26` using company's `fiscal_year_start_month`/`day`!), `{YYYY}`, `{YY}`, `{MM}`, `{DD}`, `{SEQ}` (zero-padded via `padding`), executing atomic OCC `UPDATE ... WHERE version = ?` (looping/retrying safely under contention or returning `Conflict` on exhausted retries) and validating integer bounds!

---

## 5. Edge Route Resolution, Access Gate, CORS & Bootstrap Pipeline

1. **Input:** `ResolveRouteRequest { raw_host, request_path, peer_ip, handshake_sni, headers, cf_country_code, accept_language, user_agent, gate_unlock_token, signed_unlock_secret, strict_verified, allow_dev_localhost }`.
2. **Step 1 — Host & SNI Normalization:** `normalize_host_with_port` + `idna` -> match `store_domains` by `(punycode_domain, longest_matching_path_prefix)` preferring exact `host:port` over `host`, falling back to `stores.primary_domain` **ONLY** when `strict_verified == false`.
3. **Step 2 — Fail-Closed Domain & Lifecycle Checks:**
   - Reject unverified (`verification_status != Verified`) or inactive SSL (`ssl_status != Active`) when `strict_verified == true`.
   - Reject soft-deleted or `operational_status == Suspended` or `subscription == Halted` (returns fail-closed `AccessDecision::Blocked { status: 403/404 }` without leaking private store settings!).
   - Canonical primary redirect (`is_redirect_to_primary && !is_primary && effective_path` -> `301`/`308` using `canonical_scheme://primary_domain`, guarding against redirect loops!).
4. **Step 3 — Access Gate & Maintenance CIDR Decision:**
   - If `operational_status == Paused` -> `AccessDecision::StorePaused (503)`.
   - If `is_maintenance_mode`: evaluate `client_ip` (`extract_client_ip` via `ipnet`) against `maintenance_ip_allowlist` -> `Allowed` if matched, else `Maintenance (503)` unless `allow_admin_preview && is_admin`.
   - If `password_gate_enabled` or `coming_soon_enabled`: verify HMAC unlock token (`gate:<shop_id>:<salt_fingerprint>`) using `constant_time_eq` -> `Allowed` or `PasswordChallenge` (exempting configured `public_allowlist_paths`).
   - If `storefront_access_mode` == `TrafficBlocked` -> `Blocked (401)`. If `LoginRequired` and caller unauthenticated -> `LoginRequired` unless path in `public_allowlist_paths`.
5. **Step 4 — Bot-Safe Geo-IP, Locale, Currency & `hreflang`:**
   - Detect crawlers (`Googlebot`, `Bingbot`, `Slurp`, `DuckDuckBot`, `Baiduspider`, `YandexBot`, `facebookexternalhit`, `Twitterbot`, `GPTBot`, `ClaudeBot`, `PerplexityBot`). Bots skip Geo-IP dynamic currency/region swaps (`used_geo_ip = false`) so canonical SEO prices stay indexable.
   - Non-bots without explicit domain/user override map `cf_country_code` / `accept_language` to published `store_locales` & `store_currencies`.
   - Build complete `hreflang_alternates` across verified domains & published locales (`hreflang`, `href`, `is_x_default`) + `x_robots_tag` (`Some("noindex, nofollow")` when non-primary/platform subdomain!).
6. **Step 5 — Rewrite / Redirect Lookup + Derived CORS:**
   - Check `store_redirects` on `effective_path` (flagging `requires_auth_recheck`).
   - Compute dynamic `CorsResponsePolicy` from **verified + SSL-active `store_domains`** (`https://<domain>`) + validated `extra_cors_origins_json`.
7. **Step 6 — 1-Call `StorefrontBootstrapDto` (`bootstrap_service.rs`):**
   - Aggregates `StoreRouteContextDto` + public `StorePolicyDto` + `StoreBrandProfileDto` + `StoreCompanyPublicSummary` + `locales` + `currencies` + `access_decision` + `cors_origins` (pre-redacted via `FieldFilterPolicy`, zero secrets!).

---

## 6. Sibling Module Hardening (`sales_channel`, `api_key`, `mailbox`)

1. **`storeos-sales-channel` (`packages/modules/sales_channel`):**
   - Split `repository.rs` (`524` lines) -> `repository.rs` + `repository_marketing.rs`, and `tests.rs` (`617` lines) -> `tests.rs` + `tests_feeds_pixels.rs` so **100% of files are `<= 450` lines**.
   - Schema `v2` (or column additions): `default_country_code`, `default_currency_code`, `default_locale_code`, `allowed_currencies_json`, `allowed_locales_json`, `allowed_countries_json`, `maintenance_mode`, `maintenance_ip_allowlist_json`, `tax_calculation_type`, `seo_search_console_configs.domain_id` optional scoping.
   - Add `ChannelFeedService::build_robots_txt(hostname, canonical_host, is_private_storefront, public_allowlist_paths, custom_rules, sitemaps)` returning `Disallow: /` on non-canonical hosts (Odoo/OroCommerce parity!).
   - Guard `sales_channel/lifecycle_service.rs::assert_no_default_channels` against deleting any `sales_channel_id` still referenced by active `store_domains.sales_channel_id`.
2. **`storeos-api-key` (`packages/modules/api_key`):**
   - Schema `v2` / column `allowed_domain_ids_json` (`Option<Vec<StoreDomainId>>`).
   - Fix `validate_allowed_origins` in `api_key/token.rs`: pass `is_live: bool` (block `http://localhost` / `http://127.0.0.1` / `http://[::1]` on `pk_live_` production keys; allow on `pk_test_`), parse IPv6 cleanly, reject paths/queries/wildcards.
   - Add `assert_publishable_key_matches_edge_host(key_dto, resolved_shop_id, resolved_domain_id, resolved_sales_channel_id, origin)` closing OwnPay's cross-tenant custom-domain API key confusion bug!
3. **`storeos-mailbox` (`packages/modules/mailbox`):**
   - Reuse `storeos_kernel::security::sanitize::validate_reserved_platform_host` in `domains_service.rs::register_domain`.
   - Fix **critical verification bypass** in `confirm_domain_verification`: check ALL active `PENDING`/`VERIFIED` locks cleanly and require `observed_txt_records` containing `cur.website_txt_value` (`constant_time_eq`) OR explicit `Actor::PlatformAdmin` / `Actor::SystemJob` verified provider assertion (merchants can NEVER self-flip `VERIFIED` via boolean flags alone!).

---

## 7. Real SQLite TDD Plan (Zero Mocks on Core Logic)

Every added invariant & state transition verified against real in-memory SQLite (`rusqlite` via `SqliteTestStore`):
1. `store_companies` creation, duplicate `code` block, transaction freeze lock (`code` / `reporting_currency` immutable once `has_posted_transactions = 1`), active-store deletion block.
2. Split-brain protection: rejecting direct write to `stores.primary_domain` outside verified `store_domains` flow; soft-delete store cascading soft-delete + quarantine to `store_domains`; blocking hijack during `quarantine_until_ms`.
3. IDNA Punycode domain normalization, `(punycode_domain, path_prefix)` longest-prefix matching (`example.com/in` vs `example.com/us` + `effective_path`), host+prefix collision rejection, platform `{slug}.storeos.in` vs forbidden custom `.storeos.in`.
4. Maintenance IP CIDR allowlist (`ipnet` IPv4 & IPv6), Coming-Soon + Salted Password Gate HMAC unlock verify, `Paused`/`Suspended`/`Halted`/`LoginRequired` fail-closed route decisions.
5. Bot-safe Geo-IP fallback (`Googlebot` skips Geo-IP currency swap), `hreflang` + `x-default` generation, `X-Robots-Tag: noindex, nofollow` on alias host, redirect resolution (`301`/`308`/`410`, loop prevention, open-redirect rejection).
6. Concurrent OCC document sequence allocation (`INV-ACME-25-26-000001`, FY rollover & version retry).
7. Kernel security tests: `TrustedProxyPolicy::cloudflare_edge()` rejects spoofed `CF-Connecting-IP` from non-Cloudflare peer IP; `extract_trusted_host` rejects duplicate/conflicting `Host` headers & SNI mismatch; `CorsResponsePolicy::from_verified_domains` canonicalizes ports/schemes; `verify_sec_fetch_site_strict` blocks scheme downgrade; `api_key` blocks `http://localhost` on `pk_live_` and blocks cross-domain key swap; `mailbox` blocks unverified merchant `confirm_domain_verification`.

---

## 8. MercurJS Multi-Store & Multi-Vendor Parity Addendum

Inspected `C:\Users\satya\Documents\mercur` (`v2.4.2-canary.9`, `modules/seller`, `api/vendor`, `api/store/sellers`, `api/utils/sellers.ts`, `restrict-vendor-fields.ts`, `ensure-seller-middleware.ts`, `apps/storefront/src/proxy.ts`):
1. **Scheduled Holiday / Vacation Closure Window (`closed_from_ms`, `closed_to_ms`, `closure_note`)**:
   - Store / seller supports temporary scheduled closure windows while remaining structurally active (`operational_status == Active`), plus minute-bucket cache safety (`(now_ms / 60_000) * 60_000`) during storefront visibility & bootstrap checks (`AccessDecision::ScheduledClosure`).
2. **Slug/Handle Availability Check (`check_slug_availability`)**:
   - Structured `{ slug, available, reason: Option<"invalid" | "reserved" | "taken"> }` matching marketplace/storefront onboarding UX.
3. **Live Membership Store-Switcher Guard (`verify_member_store_switch`, `list_accessible_stores_for_member`)**:
   - Store switching queries active `shop_memberships` (`deleted_at_ms IS NULL`) in real time with zero stale cache, ensuring removed members lose access on the very next request (`ensureSellerMiddleware` pattern), while suspended store owners retain read-only self-profile inspection for notice/billing resolution.
4. **Private Seller/Bank/Professional Field Redaction**:
   - `FieldFilterPolicy::default()` blocks `"payment_details"`, `"professional_details"`, `"member_invites"`, `"seller_members"` recursively alongside credential/PII keys.
5. **Cross-Storefront Locale/Country Prefix Redirect**:
   - Storefront routing respects `CF-IPCountry` / URL path prefix fallback (`/us/...`, `/in/...`) with canonical rewrite/redirect headers.

