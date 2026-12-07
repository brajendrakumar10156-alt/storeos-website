# StoreOS V2 — Multi-Store 20-Repo Zero-Gap Implementation Plan

**Spec:** `C:\Users\satya\Documents\storeos-v2\docs\superpowers\specs\2026-12-06-multistore-upgrade-design.md`  
**Execution Discipline:** Strictly follow `AGENTS.md`:
1. Live-read matching local reference files (`<= 100` lines) **while** implementing each wave (no coding from memory!).
2. Strictly TDD (`RED -> GREEN`) against real SQLite (`rusqlite` `SqliteTestStore`) and unit tests in `kernel`.
3. Every `.rs` file strictly `<= 450` lines; zero `mod.rs`; zero `unwrap`/`expect`/`panic!`/`[i]`; zero competitor brand names in `packages/*`.
4. Full offline workspace verification (`clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`).

---

## Wave 1: Pure-Rust Crates + `storeos-kernel` + `storeos-rbac` + `storeos-mod-common`
- **Cargo (`Cargo.toml`, `packages/core/kernel/Cargo.toml`):**
  - Add `idna = "1.1.0"` and `ipnet = "2.12.2"` to `[workspace.dependencies]` and `storeos-kernel` + `storeos-store` (verify offline resolve + `wasm32` compile!).
- **IDs & Links (`kernel/src/types/ids.rs`, `common/src/schema.rs`):**
  - Add `StoreCompanyId`, `StoreRedirectId`, `StoreSequenceId`, `StoreSequenceRangeId`.
  - Register `store_companies`, `store_domains`, `store_policies`, `store_brand_profiles`, `store_redirects`, `store_sequences`, `store_sequence_ranges` in `register_core_module_links`.
- **RBAC (`kernel/src/rbac.rs`, `rbac/src/presets.rs`):**
  - Add `"store_company"`, `"store_domain"`, `"store_policy"`, `"store_brand"`, `"store_redirect"`, `"store_sequence"` to `CORE_POLICY_RESOURCES`.
  - Protect `"gate_password_sha256"`, `"gate_password_salt"`, `"verification_token"`, `"cf_custom_hostname_id"` in `SECRET_CREDENTIAL_FIELDS` / `public_hidden_fields`.
  - Check existing line count of `rbac.rs` (`759` -> wait: `rbac.rs` was already 759 lines! Split only if practical or extract cleanly if touched so modified files obey discipline — let's check line count before editing `rbac.rs` and extract `rbac/field_filter.rs` or keep new/edited files crisp!).
- **Host, Punycode, Reserved Host Guard (`kernel/src/security/sanitize.rs`):**
  - Add `NormalizedHost`, `normalize_host_with_port`, `idna` UTS-46 normalization in `normalize_and_verify_host`, shared `validate_reserved_platform_host`, and `sanitize_route_path_prefix`.
  - Add tenant DEK helper (`seal_with_tenant_dek` / `unseal_with_tenant_dek`) in `security/auth_tokens.rs`.
- **Trusted Proxy Host + TLS SNI + Fixed `cloudflare_edge()` (`kernel/src/gateway/trusted_proxy.rs`):**
  - Back `IpCidr` with `ipnet::IpNet`.
  - Fix `cloudflare_edge()` populated IPv4/IPv6 Cloudflare CIDRs; require `is_trusted_peer` in `extract_client_ip` & `sanitize_outbound_forwarded_headers`.
  - Add `extract_trusted_host` & TLS `handshake_sni` correlation (`split_proxy_tests.rs` if `trusted_proxy.rs` nears 450 lines!).
- **CSRF, Origin & Dynamic Verified-Domain CORS (`kernel/src/gateway/csrf_cors.rs`):**
  - Add `CanonicalOrigin`, `parse_canonical_http_origin`, fix `verify_sec_fetch_site` / `verify_sec_fetch_site_strict`, add `CorsResponsePolicy::from_verified_domains`, normalize ports in `response_headers`.
- **Composite Rate-Limit Key (`kernel/src/gateway/throttle.rs`):**
  - Add `RateLimitScopeKey` builder (`tenant:domain:key:shop:ip`).

## Wave 2: `storeos-store` Schema v2 + Entities + Services
*(Keep every `.rs` file `<= 450` lines by cleanly organizing cohesive files!)*
- **`migrations.rs` & `migrations_v2.rs`**: Versioned `v1 -> v2` incremental D1 migrations via `apply_versioned_migrations` (`store_companies`, `stores` v2 columns, `store_locales` v2 columns, `store_domains` v2 columns + `(punycode_domain, path_prefix)` index, `store_policies` v2 columns, `store_brand_profiles`, `store_redirects`, `store_sequences`, `store_sequence_ranges`).
- **`models.rs` & `domain_models.rs`**:
  - Enforce read-only/derived `stores.primary_domain` invariant on direct writes; expand `StoreMode`, `StoreOperationalStatus`, `WeightUnit`, `UnitSystem`, `DomainKind`, `StoreLocaleDto` (`is_default`, `display_name`, `url_prefix`, `is_published`), `StoreDomainDto` (`path_prefix`, `punycode_domain`, `quarantine_until_ms`, `extra_cors_origins`, etc.).
- **`company_models.rs`, `company_repository.rs`, `company_service.rs`**:
  - Legal entities (`StoreCompanyDto`, `CreateStoreCompanyInput`, `UpdateStoreCompanyInput`, transaction lock, active-store delete block).
- **`brand_models.rs`, `brand_repository.rs`, `brand_service.rs`**:
  - Per-store brand identity, SEO metadata, legal/grievance officer, mail sender & email theme, custom head/footer scripts, GDPR cookie mode & blocked 3rd-party domains.
- **`redirect_service.rs` & `sequence_service.rs`**:
  - `StoreRedirectService` (`301`/`302`/`308`/`404`/`410`, open-redirect blocker, self-loop blocker).
  - `StoreSequenceService` (`{ABBR}`, `{FY}`, `{YYYY}`, `{YY}`, `{MM}`, `{DD}`, `{SEQ}`, OCC range allocation).
- **`policy_service.rs` & `access_gate_service.rs`**:
  - Maintenance `ipnet` CIDR list parsing + matching, coming-soon + salted password gate hashing (`sha2` + `hmac` + `salt`) + constant-time password/unlock token verify, B2B/B2C mode invariant validator (`checkout_account_mode`, `storefront_access_mode`, `signup_mode`, `commerce_mode`, `min_order_minor` / `max_order_minor`).
- **`domain_service.rs`, `domain_repository.rs`, `lifecycle_service.rs`, `service.rs`**:
  - Support platform subdomain provisioning (`{slug}.storeos.in`) alongside strict custom domain rejection of `.storeos.in`.
  - Host + path prefix uniqueness & prefix-overlap guard, 30-day quarantine enforcement on reclaim, soft-delete store cascade to `store_domains`, DNS re-verification & demotion (`reverify_or_demote_domain`), default single locale guard (`set_default_store_locale`), slug availability check.
- **`route_resolver.rs` & `bootstrap_service.rs`**:
  - Fail-closed `resolve_route_v2` (host:port -> longest path prefix -> verified+SSL -> operational/subscription/maintenance CIDR/password gate -> bot-safe Geo-IP -> `hreflang` alternates -> `X-Robots-Tag` -> rewrite/redirect -> derived `CorsResponsePolicy`).
  - 1-call cached `StorefrontBootstrapDto` (`bootstrap_storefront`) & first-run `provision_store_defaults`.

## Wave 3: Sibling Modules Hardening (`sales_channel`, `api_key`, `mailbox`)
- **`packages/modules/sales_channel`**:
  - Split `repository.rs` (`524` lines) -> `repository.rs` + `repository_marketing.rs`, and `tests.rs` (`617` lines) -> `tests.rs` + `tests_feeds_pixels.rs` (both `< 400` lines).
  - Add v2 channel columns (`default_country_code`, `default_currency_code`, `default_locale_code`, `allowed_*_json`, `maintenance_*`, `tax_calculation_type`), write-time default membership validation, `ChannelFeedService::build_robots_txt`, and active `store_domains.sales_channel_id` deletion guard.
- **`packages/modules/api_key`**:
  - Tighten `validate_allowed_origins(origins, is_live)` (restrict `http://localhost` to `pk_test_`), add optional `allowed_domain_ids` scoping + `assert_publishable_key_matches_edge_host`.
- **`packages/modules/mailbox`**:
  - Reuse shared kernel `validate_reserved_platform_host`, require DNS TXT proof or `PlatformAdmin`/`SystemJob` verification in `confirm_domain_verification` (closing self-certification bypass), update `tests_dispatch_domain.rs` (splitting if `> 450` lines) & `tests_inbox_security.rs`.

## Wave 4: TDD Tests & Full Workspace Gate
- Add comprehensive real-SQLite TDD tests in `packages/modules/store/src/tests_multistore_v2.rs`, `tests_company_seq_brand.rs`, `tests_gate_redirect_bootstrap.rs` + unit tests in `kernel`, `sales_channel`, `api_key`, `mailbox`.
- Audit file line counts (`<= 450` across every modified/created file), `0` `mod.rs`, `0` competitor brand strings in `packages/*`.
- Run `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace --offline`, `cargo build --workspace --lib --target wasm32-unknown-unknown --offline`.
