# Standalone Admin Panel UI Design

## Maksad

`apps/admin-panel` mein ek independent Next.js merchant admin UI banana hai. Yeh is stage par backend, auth, API, database, MCP, aur existing routes se bilkul unlinked rahega.

## Scope

- Responsive sidebar aur mobile menu state
- Store switcher, global search input, profile aur notification controls
- Overview dashboard: KPI, sales chart, inventory watch, recent orders, activity
- Navigation groups: commerce, operations aur business
- Local-only demo interactions aur clear non-authoritative notices

## Reference Synthesis aur Clean-Room Boundary

- StoreOS V1 aur Medusa se isolated app-shell aur responsive sidebar behavior verify hua.
- Mercur aur Vendure pattern se stable nav identifiers aur grouped navigation li gayi.
- TailAdmin aur EverShop pattern se shell/header/sidebar/content composition li gayi.
- OwnPay aur ERPNext pattern se period chooser, KPI trend, chart, aur recent transaction layout liya gaya.
- Kong aur APISIX pattern se control-plane UI ko actual security authority se alag rakha gaya.
- Spree, Solidus, Shopware, OroCommerce, Odoo, ERPNext, EverShop aur OwnPay se sirf behavior concepts use hue; koi source, dependency, asset, ya line translation use nahi hua.

## Integration Guard

Is folder mein `fetch`, server action, API route, auth provider, shared workspace import, ya `.env` read nahi hoga. Future hookup ko typed service boundary, RBAC scope checks, tenant/store context, loading/error/empty states, aur audit logging ke saath separate change mein add karna hoga.

## Verification Checklist

- Har source file `450` lines se neeche hai.
- UI ke sare values local demo data hain.
- Network request ya existing StoreOS API linkage nahi hai.
- Responsive navigation aur dashboard interactions browser-local hain.
