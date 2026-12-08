# StoreOS V2 — Dual-Mode Shopify-Style Website Builder, Deterministic Auto-Wiring & `saas_control` Isolated D1 Design Spec (Hinglish)

> **Status:** Draft Design Specification (`2026-12-07` — Brainstorming Complete, Review Pending in ~1 Hour; **Zero Code Written Yet**)
> **Baseline Already Built & Verified:** `storeos-v2` Core + 29 Modules + `packages/storeos` (`887` `.rs` files, `245,349` LOC, **325/325 tests passing**, `clippy --workspace --all-targets -- -D warnings` 0 warnings; release `.wasm` binaries Cloudflare ke updated **`64 MiB` uncompressed** limit se kaafi chhote — legacy `3 MB` compressed cap ab removed hai).
> **Core Principle:** **Zero AI Dependency Today** (`Deterministic Rule-Based Auto-Wiring Engine`), **Plug-and-Play AI Layer Later** (`/ai/chat` + `/ai/mcp` via same `BuilderCommand` JSON patches).

---

## 1. Intent, Goals, Non-Goals & Anti-Goals

### Intent & Why
StoreOS V2 ka complete Commerce, GST Tax, Fulfillment, Multi-Vendor, Rider GPS, aur SaaS Platform Billing Rust backend already ready hai. Ab iske upar merchants ko bina code likhe **3D animated & multi-style ecommerce websites** banane, chalaane, aur publish karne ka system banana hai — **Shopify ke dono engines (`Hydrogen React` + `Dawn Liquid/MiniJinja`)** aur **V1 (`re stotre os`) ke isolated `d1_pool_slots`** ke saath.

### Primary Goals
1. **Dual-Engine Storefront Rendering (`storefront_engine = "react_headless" | "minijinja_ssr"` per store):**
   - **Form 1 — Option A (Primary Default): Headless React/Next.js + Drag-and-Drop Builder (`Shopify Hydrogen` model):**
     - Same React Section Registry builder Studio mein bhi render hogi aur live Storefront par bhi (`1:1` look, `0` duplicate UI coding).
     - Full 3D (`three` + `@react-three/fiber` + `@react-three/drei`), smooth animations (`motion/react` — MIT License), Tailwind CSS Tokens, Next.js SSR / Edge SEO Meta tags, aur Shopkeeper Browser WASM PDF + WebGPU media compression.
   - **Form 2 — Option B (Equal Citizen Support): Sandboxed `MiniJinja` HTML Theme Engine (`Shopify Dawn/Liquid` model):**
     - Jo merchant/developer custom HTML/CSS/`MiniJinja` theme templates (`layout/theme.html`, `sections/*.html`, `templates/*.json`) likhna ya upload karna chahe, Rust Edge Worker sandboxed `minijinja` (`3.1.0`, already in [Cargo.toml](file:///C:/Users/satya/Documents/storeos-v2/Cargo.toml#L128)) se poori HTML website serve karega.
     - Both modes **exact same `templates/index.json` + D1 store data** share karte hain!
2. **Deterministic Automatic Wiring Engine (Zero AI Needed Today):**
   - Existing [StoreOnboardingService](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/store/src/provisioning_service.rs#L174-L195) (`company`, `store`, `{slug}.storeos.in`, `policy`, `brand`, `sequences`) aur [StorefrontBootstrapService](file:///C:/Users/satya/Documents/storeos-v2/packages/modules/store/src/bootstrap_service.rs#L16-L42) (`/store/context`) ko extend karke store signup par apne aap ready pages, menus, products/collections bindings, payment/COD readiness, GST invoice & tracking routes connect kare.
   - Har builder edit typed **`BuilderCommand`** JSON patches emit karega taaki future AI (`/ai/chat` + `/ai/mcp` — DeepSeek/Gemini) bina rewrite kiye upar se plug ho sake.
3. **Isolated Paid D1 Database Slots (`saas_control` — `DB_MASTER` + `DB_POOL_001..999`):**
   - V1 [re stotre os auth.rs](file:///C:/Users/satya/Documents/re%20stotre%20os/apps/engine-worker/src/auth.rs#L292-L307) & [main.rs](file:///C:/Users/satya/Documents/re%20stotre%20os/apps/engine-cli/src/main.rs#L211) wala `d1_pool_slots` (`DB_MASTER` lookup -> `pod_id` + `d1_slot` -> `env.d1(&slot_name)`) V2 ke [worker_entry.rs](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/src/worker_entry.rs#L62-L75) resolver mein wire hoga:
     - **`$5/mo` Cloudflare Paid Tier (`100,000` D1 DBs included):** Paid / ₹299+ merchants ko apna **alag isolated D1 database (`DB_POOL_xxx`)**.
     - **`$0` Cloudflare Free Tier (`max 10` DBs):** Free/Trial dev slots cleanly fallback pools share karte hain (`RequestContext` strict `shop_id` enforcement har case mein active rehta hai).
4. **Future-Ready Companion Layers (Aligned Roadmap):**
   - **Browser WASM/WebGPU Shopkeeper Tools** + **5 UI Surfaces** (`Storefront`, `Merchant Studio`, `Vendor`, `Rider`, `Platform`) + **3 Isolated Sandbox Simulators** (**Fake Bank/UPI**, **Fake Payment Gateway**, **Fake Shipping/Courier**) live staging dry-run ke liye.

### Non-Goals & Anti-Goals (Hard Rules)
- **NO GSAP in Visual Builder:** GSAP ki "No Charge" license visual no-code animation builder SaaS par restriction lagati hai -> strictly use **`motion` (`motion/react` — MIT License)** + **Three.js / R3F (MIT)** + **CSS animations**.
- **NO Pure Freeform XY (`position: absolute`) Figma Canvas:** Desktop-only free drag-drop mobile ecommerce checkout tod deta hai -> use **Figma-inspired Auto-Layout (`Row/Column`, Gap, Padding, Tokens)** responsive containers. *(Optional Figma -> StoreOS JSON Importer Phase 2 extension ke roop mein deferred.)*
- **NO Unsandboxed `MiniJinja` Execution:** Har merchant Jinja template strictly **`fuel` CPU/loop cap**, **`AutoEscape::Html`**, **`UndefinedBehavior::Strict`**, aur zero FS/network access ke saath run hogi; theme static files R2/B2 CDN par rahengi (D1 bloat nahi).
- **NO Hardcoded Secrets / Cross-Tenant Pool Leaks:** `validate_d1_pool_slot` strictly allowlisted (`DB_MASTER` / `DB_POOL_001..999` / `STORE_DB`) aur app-layer `shop_id` checks **hamesha** enabled rahenge chahe DB alag ho!

---

## 2. Dual Architecture Overview (`Option A` + `MiniJinja Option B`)

```text
                       Incoming Request (`https://dukaan.storeos.in/...`)
                                            │
                                            ▼
                     [ Cloudflare Edge / `saas_control` Router ]
                       1. Host lookup in `DB_MASTER` (`BILLING_DB`)
                       2. Resolves `shop_id`, `d1_slot` (`DB_POOL_042` / `STORE_DB`),
                          and `storefront_engine` (`react_headless` | `minijinja_ssr`)
                                            │
              ┌─────────────────────────────┴─────────────────────────────┐
              ▼                                                           ▼
   [ Form 1: Option A (`react_headless`) ]                 [ Form 2: Option B (`minijinja_ssr`) ]
   • Cloudflare Pages Next.js/React Renderer               • Rust Worker `storeos_theme_ssr` module
   • Calls `< 2 ms` `/store/context` + `/store/theme` JSON • Loads `templates/*.json` + `sections/*.html`
     (via REST or optional `/graphql`)                       from R2/B2 + Edge Cache (`Cache::default()`)
   • Renders identical React Sections + Three.js 3D        • Runs sandboxed `MiniJinja` (`fuel` limited)
     (`R3F`) + `Motion` + CSS Tokens + SEO Meta Shell      • Emits raw HTML + `<canvas>` 3D script islands
```

### Commercial-Safe Tool Stack (All Verified MIT / Apache-2.0)
| Role | Tool / Crate | License | Notes |
|---|---|---|---|
| **Drag & Drop Studio** | `@dnd-kit/core` + `@dnd-kit/sortable` | **MIT** | Layer tree & nested block canvas reorder |
| **3D Scenes & `.glb` Viewer** | `three` + `@react-three/fiber` + `@react-three/drei` | **MIT** | Lazy-loaded via `IntersectionObserver`, custom GLSL shaders, 2D fallback on low-RAM phones |
| **Animations & Micro-Motion** | `motion` (`motion/react`) + `@lottiefiles/dotlottie-react` | **MIT** | Prototype triggers (`On Hover`, `On Scroll`, `On Click`) + vector `.lottie`; GSAP excluded intentionally (visual builder license restriction) |
| **Figma Color / RichText / Cmd-K** | `react-colorful` + `Tiptap` + `cmdk` | **MIT** | Hex/RGBA/Gradient picker, inline canvas text editing, `Ctrl+K` quick jump |
| **State + Undo/Redo + Style Copy** | `zustand` + immutable JSON Patch history | **MIT** | Optimistic studio preview, `Ctrl+Z/Y`, Copy-Paste style, Layer Lock/Hide |
| **Auto-Form & Schema Validation** | `zod` (TS) + `serde` schema (Rust) | **MIT / Apache-2.0** | Shopify-style schema-driven right-panel sliders/pickers + future `/ai/mcp` tool validation |
| **Multi-Mode Tokens & Styling** | Tailwind CSS + `:root` CSS Variables | **MIT** | Figma Variables & Modes (`Light`, `Dark`, `Festive`, `Desktop`/`Mobile`) + Color Schemes |
| **Preview Sandbox** | Isolated `iframe` + `postMessage` bridge | **Web Std** | Studio admin CSS isolated from merchant store CSS/fonts |
| **Classic Theme & Linter Engine** | `minijinja` (`3.1.0`) + `Theme Check` validator | **Apache-2.0** | Already in [Cargo.toml](file:///C:/Users/satya/Documents/storeos-v2/Cargo.toml#L128); sandboxed `fuel` loop-guard + `AutoEscape` + SEO/syntax check |
| **Optional GraphQL** | `async-graphql` + `async-graphql-axum` | **MIT / Apache-2.0** | Optional feature/Worker (`limit_depth` + `limit_complexity`) if enabled alongside REST |

---

## 3. Unified Shopify OS 2.0/Horizon + Figma Hybrid Schema (Section-Wise & Full-Theme)

Dono Website Modes (`Option A React` aur `Option B MiniJinja`) **ek hi canonical JSON schema** padhenge (`draft` aur `published` versions alag rows/objects mein), jisme Shopify ki reliability aur Figma ki unlimited styling ek saath fit hoti hai:

### Shopify + Figma Feature Mapping Table (Verified via 7-Hour Video Visual Audit)
| Shopify Deep Engine (`Symmetry` + `Horizon` + Admin) | Figma Deep Design System | StoreOS Unified Architecture (`Option A + B`) |
|---|---|---|
| **Horizon Nested Theme Blocks + `Direction/Gap/Fit/Fill/Custom`** | **Frames + `Auto-Layout` (`Hug`/`Fill`/`Fixed`/`Wrap`) + `Slots`** | Recursive **`BlockNode`** tree (`row`/`col`/`grid`, gap, padding, `fit`/`fill`/`custom`, desktop/mobile overrides) |
| **4-Group Left Rail (`Header`, `Template`, `Footer`, `Overlay`)** | **Global Symbols & Modal Overlay Frames** | Global `header_json`, per-page `template` sections, global `footer_json` (+ `Cross-page promos`), aur **`overlay_group`** (`Cart Drawer` w/ Multi-currency Free Shipping Bar + `Pop-up`) + `Password` VIP waitlist page |
| **Brand Assets Dynamic Source + `Color Schemes` + `3 Button Shapes`** | **Variables + Multi-Mode Scoping + Component Styles** | **`DynamicSource`** brand tokens (`Primary`/`Contrast`/`Secondary`), **`TokenSchemes`** (`Default`/`1`/`2`/`Dark`/`Festive`), aur **`ButtonShape`** (`Sharp 0px` / `Slightly rounded` / `Pill`) + `All-caps` |
| **Section `{% schema %}` + `presets[]` + Cross-page Copy-Paste** | **Component Properties (`Boolean`/`Text`/`InstanceSwap`)** | `zod` + `serde` schema auto-generating builder sliders/dropdowns, **`Inline Edit Modal`**, aur cross-page Section **Copy/Paste** |
| **Metafields / Metaobjects / Swatch Textures (`Variant Grouping`)** | **Dynamic Data Sources** | **`data_bindings`** resolving D1 `products`, `collections`, custom metaobjects, **`red.png` / hex swatches + Alt-text variant gallery grouping**, `policies`, `upi/cod` |
| **App Blocks, App Embeds, `Customer Events`, & `Customer Privacy`** | **Overlay / Plugin Frame** | **Global App Embeds** (`app_embeds_json`), **`Customer Events`** (Sandboxed Pixels), **`Customer Privacy`** (Cookie GDPR banner), **`hCaptcha`**, aur **`Webhooks` (XML/JSON)** |
| **Contextual Overrides (`Markets`) & B2B Theme Filters** | **Mode Variants** | Region / Currency / Language / B2B **`Quantity Pricing`** & **`Quick Order List`** overrides (green-diamond market diff) |
| **`Theme Check` Linter + `SimGym` Tester + `Try Theme` Preview** | **Node Validation + Layer Lock/Hide** | Pre-Publish `validate_before_publish` (`Theme Check` + dead IDs + payment/COD guard) + **`SimGym`-style simulated shopper QA** + sharable mobile Preview Link |

### Full-Theme Level vs Section-Wise Storage Split (`D1` + `R2/B2`, Zero FKs, `<= 90` params)
1. **Full Theme Level (`builder_themes`):**
   - `id`, `shop_id`, `theme_name`, `storefront_engine` (`react_headless` | `minijinja_ssr`), `style_preset`, `color_schemes_json` (palette schemes), `variable_modes_json` (Figma Variables/Modes), `header_json`, `footer_json`, `app_embeds_json` (global toggles), `navigation_json`, `draft_version`, `published_version`, `r2_bundle_prefix` (for Option B `.html`/`.css` custom assets), `version` (OCC).
2. **Section-Wise Page Level (`builder_pages` + `builder_section_presets`):**
   - `builder_pages`: `id`, `shop_id`, `theme_id`, `page_kind` (`home` | `catalog` | `product` | `cart` | `checkout` | `tracking` | `custom`), `handle`, `seo_title`, `seo_description`, `context_key` (e.g. `default` / `b2b` / `in`), `draft_layout_json`, `published_layout_json`, `version` (OCC).
   - **`builder_section_presets` (Reusable Section Library):** Merchant kisi bhi custom Auto-Layout/3D section ko naam dekar save kare -> kisi bhi page par ya theme change ke baad direct drop kar sake!
3. **R2/B2 Storage (`Custom Assets & Option B Templates`):**
   - `.glb` 3D models, compressed `.webp`/`.avif` product images (`/admin/files/presign`), aur Option B merchants ki custom `.html`/`.css` theme bundles.

### Recursive `BlockNode` Tree Example (Figma Auto-Layout + Shopify Nested Blocks + Surface Effects)
```json
{
  "order": ["sec_hero_3d", "sec_featured_col"],
  "sections": {
    "sec_hero_3d": {
      "type": "hero_2d_3d",
      "visible": true,
      "color_scheme": "scheme_neon_dark",
      "auto_layout": {
        "direction": "row",
        "wrap": true,
        "gap_px": 24,
        "padding_px": [48, 32, 48, 32],
        "width_mode": "fill",
        "height_mode": "hug",
        "mobile_override": { "direction": "column", "disable_3d_low_power": true }
      },
      "surface_style": {
        "fills": [{ "kind": "linear_gradient", "css": "135deg, #0f172a, #1e1b4b" }],
        "backdrop_blur_px": 12,
        "radius_px": [24, 24, 24, 24],
        "shadow": "0 20px 50px rgba(0,0,0,0.4)"
      },
      "motion_trigger": { "on_scroll": "fade_up_stagger", "on_hover": "3d_tilt_soft" },
      "blocks": {
        "order": ["blk_heading", "blk_cta", "blk_3d_model"],
        "items": {
          "blk_heading": { "type": "atomic_heading", "props": { "text": "Next-Gen Footwear" } },
          "blk_cta": { "type": "atomic_buy_button", "props": { "label": "Shop Now" } },
          "blk_3d_model": {
            "type": "atomic_3d_model",
            "props": {
              "model_url": "/cdn/{shop_id}/models/sneaker.glb",
              "fallback_image_url": "/cdn/{shop_id}/img/sneaker.webp",
              "auto_rotate": true
            }
          }
        }
      },
      "data_bindings": {
        "cta_route": "/collections/new-arrivals",
        "featured_product_id": "prod_01J..."
      }
    }
  }
}
```

### Full MVP Registry (`14` Sections + `18` Atomic & PDP Composable Blocks)
* **14 Ready Sections (4-Group Storefront Coverage):** `announcement_bar` (rotating msgs + countdown), `navbar_header` (sticky/transparent + 3-level Mega Menu w/ Promo Card + Featured Link + `Logo <h1>` toggle), `hero_2d_3d` (Focal Point pin + Mobile portrait + `25%` overlay + Background Video), `logo_list_usp` (`Why Choose Us` icons), `featured_collection`, `collection_list` (with subcollection icon strip), `product_grid_filter` (`OR`/`AND` facets + `Search Synonyms` + background blending), `product_detail_buybox` (Sticky Media + Zoom + Variant Grouping), `interactive_hotspots` (Desktop & Mobile `%` X/Y pins), `comparison_table`, `reviews_trust_strip` (UGC + testimonials + Q&A), `faq_accordion` / `rich_text`, `cart_drawer_and_checkout` (Overlay Drawer + multi-currency Free Shipping bar + Passwordless OTP/UPI/COD/GST), `footer_links` (3-col + policies + newsletter).
* **18 Atomic & Buy-Box Blocks (Unlimited Combos Inside `ContainerSlot`):** `atomic_container_slot` (`Flex/Grid/Fit/Fill/Custom`), `atomic_heading`, `atomic_richtext` (`Tiptap` + custom icon box), `atomic_webgpu_image`, `atomic_3d_model`, `atomic_lottie_anim`, `atomic_price_tag` (compare-at + unit price), `atomic_buy_button` (`Sharp`/`Slightly Rounded`/`Pill` + Sticky Mobile ATC bar), `atomic_swatch_picker` (hex + `.png` texture + `alt` image grouping), `atomic_size_guide_modal`, `atomic_fit_rating_scale` (*Runs Small — True to Size — Runs Large*), `atomic_custom_option` (engraving/monogram input), `atomic_complementary_products`, `atomic_badge`, `atomic_countdown`, `atomic_inventory_urgency`, `atomic_metafield_value`, `atomic_divider_spacer`.
* **StoreOS Beats Shopify Gaps Natively (Zero Paid Apps Needed):**
  * **Editable `Manual ↔ Smart` Collections** (Shopify locks this forever), **Native Max Discount Cap** (e.g., *30% off up to ₹500 max* inside existing `promotion` crate), **Custom Order ID Prefix/Suffix (`#20...`)**, **Inline Bulk Spreadsheet Editor**, **Unified Store-Credit + Self-Serve Returns**, **0% UPI + COD RTO Guard + Baked GST Invoice**, plus **Native Funnel (`Sessions -> Cart -> Checkout -> Order`), Cohort Retention, `Live View` Globe, Core Web Vitals (`LCP`/`INP`/`CLS`), & `Trigger -> Condition -> Action` Flow Rules**.
* **3-Panel Studio UX Extras:** `Inspector` blue hover bounding-box & padding guides, nested Layer Tree (`Lock`, `Hide`, `Rename`), inline text edit, cross-page Section Copy-Paste, `Edit` Inline Modal, `Ctrl+Z/Y`, `Ctrl+K`, **`HTML for <head>` + Global/Section Custom CSS**, `Copy Preview Link`, `Edit default theme content`, aur Phase 2 **Figma Plugin Node-Tree JSON Importer**.

---

## 4. Deterministic Automatic Wiring Engine (Zero AI Today -> AI Hook Later)

### 4-Stage Pipeline
1. **Onboarding Blueprint Rule Engine (`No AI`):**
   - Inputs: `shop_id`, `category` (`fashion` | `electronics` | `kirana` | `jewellery` | `digital`), `style_preset`, `storefront_engine`.
   - Generates all **6 default pages** (`home`, `catalog`, `product`, `cart`, `checkout`, `tracking`), Header + Footer menus (pulling `store_policies`), and default tokens matching brand colors (`store_brand_profiles`).
2. **Dynamic Commerce Binding Resolver:**
   - Queries merchant's live D1 catalog/payment/shipping state (`storeos-product`, `storeos-payment`, `storeos-stock-location`):
     - Agar collections/products exist -> binds actual `collection_id` / `product_id`; agar empty ho toh clean onboarding sample placeholders + checklist card dikhata hai (`"Add 1st Product"`).
     - Payment readiness check -> `UPI` / `Razorpay` / `COD` switches auto-reflect on product & checkout sections.
     - Order invoice & tracking pages auto-wire to `/store/orders/:id/invoice-payload` & `/store/tracking/:token`.
3. **Pre-Publish Integrity Guard & `Theme Check` Linter (`validate_before_publish`):**
   - Publish click karne par verify karta hai:
     - Kam se kam 1 valid navigation link + Footer present hai.
     - Kisi wired `collection_id` / `product_id` / `metafield` mein dead deleted ID nahi hai.
     - Checkout section enabled hone par kam se kam 1 active payment method (`payment` module) OR `COD` configured hai.
     - SEO title/description/image alt sanity checks + Option B (`minijinja_ssr`) templates `Theme Check`-style syntax, `AutoEscape`, `fuel` CPU/loop bound test render pass karte hain bina error ke!
4. **Typed `BuilderCommand` Patch Contract (Future `/ai/chat` + `/ai/mcp` Plug-In):**
   - Har mutation ek deterministic command struct hoga:
     - `ApplyStylePreset`, `UpdateThemeTokens`, `AddSection`, `MoveSection`, `UpdateSectionSettings`, `BindSectionData`, `PublishThemeVersion`, `RollbackThemeVersion`.
   - **Aaj:** Visual Studio UI & Onboarding Rules yeh commands emit karte hain.
   - **Kal (Jab AI / DeepSeek / Gemini API add karein):** `/ai/chat` aur `/ai/mcp` tools **wahi `BuilderCommand` list** emit karenge — zero extra builder backend code!

---

## 5. Companion Roadmap (After This Builder Spec Approval)

1. **Milestone B1 (`Backend Infra + Builder Engine`):**
   - `saas_control` (`d1_pool_slots` `DB_POOL_001..999` + dynamic D1 binding switcher in [worker_entry.rs](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/src/worker_entry.rs))
   - `storeos-builder` crate + REST `/admin/builder/*` & `/store/theme` + `MiniJinja` sandboxed SSR renderer (`Option B`) + optional `/graphql` (`async-graphql`, `< 64 MiB` uncompressed WASM gate checked)
2. **Milestone B2 (`Frontend Apps + 3D + Shopkeeper Client Compute`):**
   - Next.js / React Headless Storefront + Drag-and-Drop 3-Panel Visual Studio (`@dnd-kit`, `Three.js/R3F`, `Motion`, `Zustand`, `Zod`)
   - Shopkeeper Browser WebGPU image compressor + `storeos-tax` WASM instant A4/80mm PDF generator
   - Admin, Vendor, Rider & Platform Control Tower UIs
3. **Milestone B3 (`Isolated Dev Sandbox Simulators`):**
   - Separate dev/staging apps (**Fake Bank / UPI Collect + UTR**, **Fake Razorpay/Stripe Gateway with HMAC webhooks**, **Fake Delhivery/Shiprocket Courier**) end-to-end website flow bina real KYC/paise verify karne ke liye + **`SimGym`-style Pre-Publish Shopper Simulator** + `Trigger -> Condition -> Action` Flow automation hooks.

### Research & Video Reference Corpus (`2-Day Zero-Skip Track`)
* **Video 1 Audited (7-Hour Merchant & Visual Builder Course):** [COMPLETE_COURSE_BLUEPRINT.md](file:///C:/Users/satya/Documents/shopify_tutorials/COMPLETE_COURSE_BLUEPRINT.md) & [COMPLETE_TOOLS_AND_2DAY_WORKFLOW_MAP.md](file:///C:/Users/satya/Documents/shopify_tutorials/COMPLETE_TOOLS_AND_2DAY_WORKFLOW_MAP.md) (`1,324` UI frames + full transcript; zero-skip list of all `[USED]` vs `[SEEN/SKIPPED]` tools).
* **Next 6 Missing Video Modules (2-Day Acquisition Queue before coding):** (1) Horizon Nested Theme Blocks (`blocks/*.liquid` + Flexbox), (2) OS 2.0 `Edit Code` (`Liquid`, `{% schema %}`, Cart & Section Rendering AJAX API, `Shopify CLI`), (3) Winter '26 (`SimGym`, `Rollouts`, `Sidekick`), (4) `Orders`/`Drafts`/`Returns`/`POs`/`Transfers`/`Segments`/`Shopify Flow`/`Finance`/`Bundles`/`Subscriptions`, (5) `Hydrogen` + Remix + Storefront GraphQL (`Option A`), (6) `Shopify Functions` (WASM) + `Checkout UI Extensions` + `Web Pixels` (`Customer Events`) + `B2B Companies & Quick Order`.

---

## 6. Open Decisions for Review (After 1 Hour — Before `writing-plans`)

1. **GraphQL Timing:** Kya **Milestone B1** mein builder ke saath hi optional **`/graphql` (`async-graphql` + `cargo fetch`)** include karein, ya pehle pure REST + JSON par B1 complete karke `/graphql` separate toggle mein lagayein?
2. **Default Store Onboarding:** Naya merchant signup karte hi Automatic Wiring Engine uske liye **ready-to-publish 6-page website** (`Option A` default, `Option B MiniJinja` toggleable) auto-create kare?
3. **First Implementation Target Next:** 1 ghante baad pehle **Rust Backend (`saas_control` + `storeos-builder` + `MiniJinja` SSR)** start karein ya **Frontend Drag-and-Drop Studio Prototype**?
