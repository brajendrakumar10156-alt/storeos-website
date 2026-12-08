# StoreOS V2 Workspace Law: Zero Shortcuts, Full 20-Repo Parity & 100% Cloudflare Ready

> **PERMANENT OPERATING LAW:** Before designing, auditing, upgrading, or writing ANY code (backend crate OR UI screen) in `storeos-v2`, every rule below is mandatory without exception — **taaki ek bhi cheez ki kami na rahe**.

---

## 0. Zero-Shortcut & Unlimited-LOC Full-Build Law (`NO COMPROMISE`)

- **100% Feature Depth — Never Cut Corners:** NEVER stub, mock away, simplify, defer silently, or skip edge cases, validations, compliance rules, multi-store/multi-channel isolation, UI screens, or state transitions to save time or lines of code. Build full production completeness cleanly even if the total workspace reaches `5 Lakh`, `50 Lakh`, or `10 Crore` LOC.
- **Scale Through Clean Modularity (`<= 450` Lines/File):** Unlimited total LOC comes ONLY from complete coverage across every backend domain, workflow saga, API route, edge worker, CLI, SDK, and Admin/Studio/Storefront UI screen — **never** from god files. Keep every `.rs` / `.ts` / `.tsx` source file focused and `<= 450` lines (zero `mod.rs`), extracting well-named shared helpers with zero duplicated logic.

---

## 1. Mandatory 3-Stage 20-Repo Parity Law (`Before Spec + While Coding + Before Done`)

NEVER design, upgrade, or code ANY module (`cart`, `order`, `fulfillment`, `store` / multi-store, `sales_channel`, `gateway`, `search`, `studio`, UI, etc.) from memory alone. Every single feature — **including upgrades to already-created crates** — MUST execute ALL 3 stages against EVERY local reference repository on disk (`C:\Users\satya\Documents\` + `Downloads\Autodesk\_ref-tailadmin`):

- **Stage 1 — Parallel 20-Repo Pre-Read (Before Writing Any Code or Spec):**
  Spawn parallel research subagents (`<= 100`-line `read_file` chunks) across ALL matching local repos (`re stotre os`, `StoreOS`, `medusa`, `mercur`, `hyperswitch`, `saleor`, `solidus`, `spree`, `vendure`, `evershop`, `shopware`, `orocommerce`, `odoo`, `erpnext`, `ownpay`, `kong`, `apisix`, `bolt.diy`, `ref-mail-parser`, `ref-postal-mime`, `ref-resend-rust`, `_ref-tailadmin`) to map EVERY feature, table column, validation, edge case, and Medusa weakness BEFORE finalizing `docs/superpowers/specs/<date>-<module>-design.md`.
- **Stage 2 — Active Reference Reading *While* Writing Every Line of Code (Zero Memory Coding):**
  Design complete hone ke baad bhi memory se code mat likho! Har ek file, function, validation rule, formula, FSM guard, ya edge-case handler likhte **waqt hi** unhi 20 local reference repos ki matching file/function ko live read (`<= 100`-line chunks) karke cross-verify karo — taaki **ek bhi line, rounding case, regex/host rule, header trust boundary, ya business logic galti se bhi galat na likha jaaye**.
  *(Clean-room rule Section 2 strict rahega: GPL/AGPL/LGPL/OSL repos se sirf exact behavior, edge cases & formulas verify karo aur 100% original pure-Rust code likho!)*
- **Stage 3 — Zero-Gap Verification Checklist Before Calling Done:**
  Audit the finished crate against every item in the `.md` spec and 20-repo gap matrix (every item must have real SQLite TDD tests, never stub-only, plus clean `clippy`, `test`, and `wasm32` gates).

Every crate, workflow, API surface, and UI flow MUST combine **100% full `Medusa.js` parity** PLUS the best-in-class capabilities synthesized from **ALL reference ecosystems**:

1. **Priority 1 — `Medusa.js` (`medusa` — MIT Core Blueprint):**
   - Full module boundaries (`store`, `rbac`, `user`, `api_key`, `auth`, `sales_channel`, `currency`, `region`, `file`, `payment`, `stock_location`, `inventory`, `product`, `pricing`, `customer`, `tax`, `promotion`, `fulfillment`, `cart`, `order`, `gift_card`, `loyalty`, `subscription`, `marketplace`, `notification`, `translation`, `index`, `search`, `analytics`, `settings`, `core-flows`, `link` registry).
   - Clean granular layout (`repositories`, `services`, `validators`, `models`, `migrations`, `providers`, workflow steps + LIFO compensation).
2. **Priority 2 — `Hyperswitch` (`hyperswitch` — Apache-2.0 Security & Payment Champion):**
   - Governs ALL auth/crypto/payment/precision code: strict `Intent` vs `Attempt` FSM, GSM gateway error mapping, fail-closed over-capture/over-refund guards, smart failover routing, circuit breakers (`InMemorySemianBreaker`), per-tenant AAD encryption (`seal_secret_v2`), `SecretString` + `zeroize`, `rust_decimal` fixed-point math (`0/2/3/4` decimals, zero floats), SSRF host checks, webhook source/replay verification, multi-tier org/merchant/business-profile isolation.
3. **Priority 3 — Full 20-Repo Local Ecosystem Reference Vault (`C:\Users\satya\Documents\`):**
   1. **`StoreOS V1` (`re stotre os` & `StoreOS`)**: Cloudflare Workers WASM, multi-pool D1 sharding (`DB_MASTER` + `DB_POOL_*`), zero-egress Backblaze B2, India GST, NIC e-Invoice, e-Waybill, TDS/TCS, PIN-tree & COD-RTO firewall, 5 Indian Couriers, SaaS control tower, **Craft AI Website Builder (`themeDna`, `cutoutStudio`, `cf_ai` Workers AI)**, **Full MCP JSON-RPC Server (`POST/GET /mcp`)**, and **FTS5 + Fuzzy + Meilisearch Search Engine**.
   2. **`Medusa.js` (`medusa` v1 + v2)**: Modular commerce contracts, entity links, DAG workflows w/ compensation, idempotent carts, **cross-module `@medusajs/index` Query Index**, and **pluggable `search` providers** — while fixing every Medusa limitation (e.g. single-store bottleneck, weak multi-domain routing, missing declarative rules/B2B).
   3. **`Hyperswitch` (`hyperswitch`)**: Enterprise payment orchestration, multi-tier merchant/profile isolation, zero-PCI hygiene, crypto envelopes, routing, disputes/payouts/mandates discipline.
   4. **`MercurJS` (`mercur`)**: Multi-vendor marketplace, seller KYC, commissions, split checkouts, seller storefronts, escrow payouts, offers, order-groups.
   5. **`Saleor` (`saleor`)**: Multi-channel + multi-warehouse strict allocation, `SiteSettings`, external app webhook isolation, `60%+` automated test discipline.
   6. **`Solidus` (`solidus`)**: Ultra-lean domain core, store isolation, + exhaustive Order/Payment/Return transition matrix tests.
   7. **`Spree` (`spree` — *concept-only where GPL/license applies*)**: Mature multi-store (`Spree::Store` domains/branding/seo/mail/legal), promotion/coupon calculators, adjustments, RMA, checkout step FSM.
   8. **`Vendure` (`vendure` — *GPLv3 concept-only*)**: Strict `OrderStateMachine` transition guards, token-scoped channels, typed facet/channel filtering, crisp Admin UI UX.
   9. **`EverShop` (`evershop` — *concept-only*)**: Clean extension hook points & fast modular storefront blocks.
   10. **`Shopware` (`shopware` — *concept-only*)**: `SalesChannelDomain` host+path routing, maintenance IP allowlists, snippets, declarative **Rule Builder**, & visual **Shopping Experiences** CMS blocks.
   11. **`OroCommerce` (`orocommerce` — *concept-only*)**: Multi-website B2B localization/company hierarchies, buyer approval workflows, force-login gates, RFQ quotes -> Net-30 credit ledger & partial repayments.
   12. **`Odoo` (`odoo` — *concept-only*)**: Multi-website + multi-company domain routing, per-website robots/sitemap/menus/geo-IP/order-sequences, unified commerce + India GST + omnichannel inbox.
   13. **`ERPNext / Frappe` (`erpnext` — *GPLv3 concept-only*)**: Website Settings, naming series, dynamic custom fields, FEFO batch/expiry tracking, strict India statutory invoicing.
   14. **`OwnPay` (`ownpay`)**: Sovereign gateway/UPI intent flows, collection ledgers, settlement reconciliation.
   15. **`Kong` (`kong`)**: Enterprise gateway security plugins, SNI/Host/Certificate matching, ACL, HMAC auth, granular API key scopes/rotation, tiered rate limiting, CORS & IP allow/deny lists.
   16. **`Apache APISIX` (`apisix`)**: Virtual host + path-prefix routing, trusted proxy `X-Forwarded-Host` anti-spoofing, anti-bot/WAF guards, upstream circuit breaking, response scrubbing, multi-tenant edge policies.
   17. **`Bolt.diy` & UI/Mail Refs (`bolt.diy`, `_ref-tailadmin`, `ref-mail-parser`, `ref-postal-mime`, `ref-resend-rust`)**: Live AI Web Builder streaming preview patterns, Admin Tailwind layouts, pure-Rust MIME/email parsing & transactional mail delivery.

---

## 2. Clean-Room, Copyleft & Commercial License Boundary

- **Target License:** StoreOS V2 is built as a **proprietary / closed commercial SaaS codebase** (workspace `Cargo.toml` license metadata finalized when ready). NEVER introduce `GPL` / `AGPL` / `LGPL` / `OSL` dependencies or copied code.
- **Zero Forbidden Copy:** NEVER copy or line-translate source code from `GPLv3` / `LGPL` / `OSL-3.0` platforms (`Vendure`, `EverShop`, `ERPNext`, `Odoo`, `OroCommerce`), OR proprietary Medusa Enterprise folders (`medusa/packages/modules/{rbac, audit, providers/auth-oidc}`).
- **Hyperswitch / Permissive Code Rule:** Write **100% original pure-Rust `wasm32`-compatible code** modeled on Hyperswitch/Kong/APISIX security invariants — avoid upstream Postgres/diesel/native-C dependencies incompatible with Cloudflare Workers WASM & D1 SQLite.
- Keep `packages/*` completely free of third-party competitor brand names.

### Mandatory Native-Rust Upgrade & Vetted Crate Selection Law (`DON'T JUST PORT — UPGRADE WITH RUST`)

Whenever adapting concepts from JS/TS (`Medusa`, `Vendure`, `EverShop`), Python/PHP (`Odoo`, `ERPNext`, `Shopware`, `OroCommerce`), Ruby (`Spree`, `Solidus`), or Lua (`Kong`, `APISIX`), NEVER do a plain 1:1 port — **UPGRADE every design using native Rust & pure-Rust WASM-safe crates**:

- **Mandatory Rust Language Concepts (Compile-Time Correctness):**
  1. **Typed Newtypes & Type-State Enforcements:** Use `TypedId<Tag>`, `CurrencyCode`, `Paise` (`D1_MAX_SAFE_INT` guarded), `VerifiedServerAmount`, and verified projections (`StorePublicRouteDomainDto` vs admin `StoreDomainDto`) so tenant IDs, currencies, unverified domains, or sensitive tokens cannot leak or mix at compile time.
  2. **Exhaustive State Machines (`enum` FSM):** Model Order/Payment/Return/Fulfillment/Verification states with exhaustive `match` transition guards (zero catch-all `_ =>` fallbacks on state transitions or permissions — fail closed!).
  3. **Zero-Float Exact Math & Compact Bitmasks:** Always use `rust_decimal` (explicit half-up / banker rounding) + checked integer minor arithmetic (`i128` intermediate where needed) and `bitflags` instead of loose floats or unbounded boolean columns.
  4. **Zero-Copy Borrowing & Bounded Memory:** Parse/normalize with slices (`&str`, `Cow<'_, str>`), bounded D1 chunks (`<= 90` params, `<= 100` stmts), and `PageSize` limits (`<= 100`) to protect Cloudflare Worker `128 MiB` RAM.
- **Check Best Vetted Pure-Rust Crates First:** Never hand-roll cryptography, fixed-point decimals, date/timezone calendars, URL/IDNA host parsing, bitmasks, compression, MIME/HTML sanitization, template rendering, PDFs, or `.xlsx` workbooks when a permissive (`MIT`/`Apache-2.0`/`BSD`), pure-Rust, `wasm32-unknown-unknown`-safe crate exists.
- **Approved Workspace & Candidate Pure-Rust Tools:**
  - *Already vetted in `Cargo.toml`:* `rust_decimal` (money/FX/tax math), `chrono` (`alloc` scheduling/TZ), `bitflags` (compact flags), `hmac` + `sha2` + `subtle` + `constant_time_eq` (constant-time tokens/webhooks/blind-indexes), `zeroize` (secret erasure), `getrandom` (`js` WASM CSPRNG), `argon2` (`alloc` KDF), `url` (IDNA/host/URL parser), `thiserror`, `strum`, `itertools`, `indexmap`, `minijinja` (HTML/email/Liquid templates), `pdf-writer` (invoices), `rust_xlsxwriter` (exports), `lz4_flex` (fast KV/edge compression), `infer` + `image` + `image-webp` + `ravif` (media magic-bytes + AVIF/WebP), `ulid`, `axum` + `http`.
  - *Candidate crates (when domain needs CIDR, fuzzy matching, HTML cleanup, AEAD, or safe regex):* `ipnet` (IP/CIDR allowlist), `strsim` (fuzzy search), `ammonia` (XSS HTML sanitize), `aes-gcm` + `hkdf`, `regex-lite` (ReDoS-safe linear NFA) — **MUST verify before adding:**
    1. Permissive license (`MIT` / `Apache-2.0` / `BSD`, zero `GPL`/`AGPL`/`LGPL`),
    2. Zero native C/OpenSSL/ring/mmap/`std::fs` dependencies breaking `wasm32-unknown-unknown` or exceeding Cloudflare Workers' `64 MiB` uncompressed upload ceiling (`Free` & `Paid`; legacy `3 MB`/`10 MB` compressed caps removed — compact binaries still protect `1s` startup & `128 MB` RAM),
    3. Offline cache + `--offline` `wasm32-unknown-unknown` build passes cleanly.

---

## 3. 100% Cloudflare Workers + D1 + Edge Execution Law (`MUST RUN IN CLOUDFLARE`)

Every crate, API handler, background job, and UI integration MUST work seamlessly inside Cloudflare Workers (`worker = 0.9`, `D1`, `KV`, `Queues`, `Durable Objects`, `Cron`, `Backblaze B2 / R2`):

- **`wasm32-unknown-unknown` Portability:** `std::fs`, `SystemTime::now()`, `tokio` `"full"`/`"net"`/`"rt-multi-thread"`, and native C libraries MUST stay excluded from default WASM paths (`tokio` default features strictly `default-features = false`, using `sync`/`macros` only). Wrap `!Send` JS/D1/KV handles strictly in `apps/edge-worker`.
- **D1 Atomic OCC & Query Bounds (`No Silent Partial Batch Commits`):**
  - Because SQLite/D1 `.batch()` does NOT roll back downstream statements when an `UPDATE ... WHERE version = ?` matches `0 rows`, EVERY multi-statement OCC write MUST include an atomic constraint abort (`CASE WHEN changes() = 1` on `NOT NULL` inserts, OR duplicate-PK `SELECT ... WHERE changes() = 0` rollback guard) AND post-commit `rows_affected` check.
  - Enforce `<= 90` bound `?` parameters per statement (`chunk_slices`), `<= 100` statements per batch, mandatory `LIMIT` (`PageSize`), and `FTS5` / blind-index prefix queries instead of `LIKE '%...'` full-table scans.
- **Worker `128 MiB` RAM / CPU / Subrequest Shield:**
  - Never decompress giant archives or build unbounded export buffers synchronously in HTTP request paths (`<= 250` rows direct stream; larger XLSX/CA/report exports run via `202 Accepted` Cloudflare Queue jobs uploading to Backblaze B2 + presigned URL).
  - Never run CPU-heavy Argon2 recovery loops inside hot Worker request paths (use keyed HMAC lookup `LIMIT 1`). Enforce `AbortController` timeouts across body streams and outbound HTTP calls. Enforce linearizable distributed locking (`Durable Objects` / Upstash `LinearizableKey`) for idempotency, OTP cooldowns, payment webhooks, and inventory reservations.
- **No ORM Bloat:** Use `serde` + `SqlStore` + fail-closed `row_*` decoders (zero MikroORM/Diesel/SeaORM reflection overhead) so WASM binary size stays tight.

---

## 4. Coding, Security, Testing & Execution Sequence Laws

- **Rust Safety:** `#![forbid(unsafe_code)]`, zero `.unwrap()`, `.expect()`, `panic!()`, or `[i]` slicing in non-test code (`clippy::indexing_slicing` clean across `--all-targets`); no `mod.rs` files (`foo.rs` + `foo/*.rs`); `<= 450` lines/file max.
- **Mandatory Concurrency & Real SQLite Testing (`Saleor` / `Solidus` Standard):** Every domain crate MUST test against real SQLite (`rusqlite` / `RealSqliteStore`, never leaving `StubSqlStore`-only gaps unverified) covering **OCC race rollbacks, double-spend/replay, illegal FSM transitions, price/exemption tampering, RBAC/storefront/platform-admin isolation, and SSRF/formula/XSS sanitization**.
- **Bottom-Up Approach A Sequence & Hardening:**
  1. `tax` (`DONE`, 20/20 verified) -> `promotion` -> `fulfillment` -> `cart` -> `order`
  2. `gift_card` + `loyalty` -> `subscription` -> `marketplace` -> `notification` -> `translation` -> **`index` + `search` (`D1 FTS5` + Typo Fuzzy + `Meilisearch` + `Algolia` + `Typesense` + Cloudflare Vectorize `@cf/baai/bge-m3` Hybrid Semantic Search)** -> `analytics` -> **`storefront_studio` (Craft Visual + AI Website Builder, `cf_ai`, `themeDna`, `cutoutStudio`, Draft/Live Revisions, OKLCH/WCAG, Custom Domains)** -> `saas_control`
  3. **Hardening Sweep Across Earlier 19 Crates (`24_PARALLEL_19_CRATE_VS_13_PLATFORMS_AUDIT.md`)**: Eliminate every P0 security/OCC/DoW bug, move remaining `StubSqlStore` crates to `rusqlite`, split all `>450`-line files.
  4. `core-flows` + `packages/api` (Admin / Store / Platform / Partner / Hooks / **Full MCP Server `POST/GET /mcp` wired to BOTH Commerce ops & AI Website Builder page/theme/block/publish tools w/ strict `WRITE_SCOPED` `allowed_tools` RBAC**) + `apps/edge-worker` + `apps/native-server` + `@storeos/sdk` + **Full UI Suite (`Admin Dashboard` + `AI Visual Website Builder & Craft Studio` + `Multi-Theme Buyer Storefront UI` + `MCP/Headless Connector`)**.
- **AI Website Builder, Search & MCP Mandatory Guarantees:**
  - **AI Website Builder + MCP Integration:** External AI assistants (`Claude`, `ChatGPT`, `Cursor`, `Antigravity`) and internal Workers AI agents MUST be able to inspect, create, edit, re-theme (`themeDna` / OKLCH tokens), reorder Craft blocks, generate hero copy/images/cutouts, and publish storefront pages safely via `POST /mcp` JSON-RPC 2.0 (scoped per store/key/tool, soft-lock & revision-safe) — AND headless external frontends connect via 1-call `storefront/bootstrap` + `/api/auth/*` Better Auth proxy + `pk_live_*` CORS binding + `@storeos/sdk`.
  - **Medusa v1/v2 + V1 Hybrid Search Engine:** Every product, category, collection, translated attribute, B2B/vendor facet, and CMS page syncs atomically via queue jobs into unified `products_{shop_id}` indexes across **D1 FTS5 + Trigram Fuzzy**, **Meilisearch**, **Algolia**, **Typesense**, and **Cloudflare Vectorize (`@cf/baai/bge-m3` multilingual semantic search)** so search never falls back to slow unindexed `LIKE '%...'` scans.
- **Mandatory Completion Gate After Every Module / Edit:**
  1. Max file length `<= 450` lines (`0` `mod.rs`, `0` prod `unwrap/expect/panic!`, `0` competitor names in `packages/*`)
  2. `cargo clippy --workspace --all-targets --offline -- -D warnings` (`0` warnings)
  3. `cargo test --workspace --offline` (`0` failures, `0` skipped)
  4. `cargo build --workspace --lib --target wasm32-unknown-unknown --offline` (`0` errors)

---

## 5. Mandatory Hinglish Language Law (Chat + Har `.md` File)

- **Sabhi Jawab Aur `.md` Files Hinglish Mein Honge:** User ke saath har chat reply, explanation, aur workspace/artifact mein banne wali har `.md` file (`spec`, `plan`, `walkthrough`, `audit`, `report`, `guide`, `README`) aasan aur clear **Hinglish** mein likhni hai.
- **Technical Identifiers Exact Rahenge:** Sirf Rust code identifiers, struct/enum/fn names, SQL column/table names, file paths, aur `cargo`/CLI commands exact English/technical syntax mein rakho (inline backticks ya code blocks mein), baaki poora samjhane ka prose, headings explanation, tables, alerts, aur decisions **100% Hinglish** mein likho.
