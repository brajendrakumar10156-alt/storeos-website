# Cloudflare Platform Official Limits & StoreOS V2 Engineering Reference (Hinglish)

> **Verified Official Source:** User-captured Cloudflare Dashboard (`dash.cloudflare.com/workers/plans`) + `developers.cloudflare.com/workers/platform/limits/` (`2026-12-08`)
> **Code Constants:** [`features.rs`](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/src/features.rs), [`config.rs`](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/src/runtime/config.rs), [`wrangler.commerce.toml`](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/wrangler.commerce.toml), [`wrangler.billing.toml`](file:///C:/Users/satya/Documents/storeos-v2/packages/storeos/wrangler.billing.toml)

---

## 1. Workers Runtime Limits (`Free $0` vs `Paid $5/mo` vs `Enterprise`)

| Feature / Metric | Workers Free (`$0`) | Workers Paid (`$5/mo + usage`) | Enterprise | StoreOS V2 Impact |
|---|---|---|---|---|
| **Worker Size (`Uncompressed`)** | **`64 MiB`** (`67,108,864 B`) | **`64 MiB`** | `Custom` | Legacy `3 MB`/`10 MB` gzip caps **hat gaye hain**! Hamare WASMs abhi `7.38 MiB` (`11.53%`) aur `12.65 MiB` (`19.76%`) hain. |
| **Worker Startup Time** | **`1 second`** | **`1 second`** | `Custom` | Global scope (handler ke bahar) lazy/light rakho — heavy schema generation top-level par mat chalao (`Error 10021`). |
| **Memory per Isolate** | **`128 MB`** | **`128 MB`** | `Custom` | Stream payloads; unbounded buffers/exports `HeavyJobRunner` par bhejo. |
| **CPU Time (HTTP Request)** | **`10 ms`** | **`5 min`** *(default `30s`)* | `Custom` | I/O wait (`fetch()`, `D1`, `KV`) CPU time mein **count nahi hota**! Free par `Pbkdf2Sha256` use karein. |
| **CPU Time (Cron Trigger)** | **`10 ms`** | **`5 min`** *(`< 1h` interval)* / **`15 min`** *(`>= 1h` interval)* | `Custom` | Hourly / daily GST & billing sweeps Paid plan par `15 min` active CPU le sakte hain! |
| **Daily Requests** | **`100,000 / day`** (UTC) | **No limit** *(10M/mo included, phir `$0.30/1M`)* | `Custom` | `PlatformQuotaDetector` `75%`/`85%` par telemetry shed karke checkout bachata hai. |
| **External Subrequests (`fetch`)** | **`50 / request`** | **`10,000 / request`** *(up to 10M configurable)* | `Custom` | External carrier/PSP calls + redirects count hote hain. |
| **Internal Service Subrequests** | **`1,000 / request`** | Matches configured (`10,000`) | `Custom` | Internal `D1`/`KV`/`R2` bindings par Free tier par bhi `1,000` hops milte hain. |
| **Simultaneous Open Connections** | **`6`** *(waiting for headers)* | **`6`** *(waiting for headers)* | `Custom` | Ek waqt 6 connections header-wait mein rehte hain; `7`th queue hota hai; `response.body.cancel()` safe rakhein. |
| **Env Vars / Secrets** | `64 / Worker` (`5 KB` each) | `128 / Worker` (`5 KB` each) | `Custom` | Secrets concise rakhein (`JWT_SECRET`, `WEBHOOK_SECRET`, Master Key). |
| **Number of Workers** | **`100`** / account | **`5,001`** / account | `Custom` | Unlimited tenant Workers ke liye `Workers for Platforms` (`$25/mo` base). |
| **Cron Triggers / Account** | **`5`** | **`1,000`** | `Custom` | `wrangler.billing.toml` `3 / 5` Free triggers use karta hai. |
| **Static Asset Files / Version** | **`20,000`** (`25 MiB` max/file) | **`100,000`** (`25 MiB` max/file) | `Custom` | `_redirects`: `2,000` static + `100` dynamic (`2,100` total); `_headers`: `100` rules (`2,000` chars/line). |
| **Version Retention** | `30 days` (`100` recent) | `30 days` (`100` recent) | `Custom` | Safe instant rollback (`100` versions). |

---

## 2. Wall Time, HTTP Request/Response, Cache & Log Limits

- **Wall Time:** HTTP request = **Unlimited** (client connected rahe); **`ctx.waitUntil()` = `30 seconds`** after response/disconnect; Cron / DO Alarm / Queue Consumer = **`15 minutes`**; Durable Object RPC/HTTP & Workflow step = Unlimited.
- **Request Limits:** URL max `16 KB`; Request headers `128 KB`; Response headers `128 KB`; Response body = No enforced limit.
- **Incoming Request Body (`by Zone Plan`):** Free `100 MB`, Pro `100 MB`, Business `200 MB`, Enterprise up to `5 GB` (`413` on exceed); DO / Container outbound body default `100 MiB`.
- **Cache API:** Max object `512 MB` (`5 GB` CDN Enterprise); Calls per request `50` (Free) / `1,000` (Paid, shares subrequest quota).
- **Per-Request Log Data:** `256 KB` max (`console.log()`, exceptions, headers, metadata).
- **Routes / Domains (Single Zone):** `1,000` routes/zone (`50` on `wrangler dev --remote`), `100` custom domains/zone, `1,000` routed zones/Worker. *(Multi-tenant `Cloudflare for SaaS`: first `100` custom hostnames FREE, then `$0.10/hostname/mo` up to `50,000` across Free/Pro/Business.)*

---

## 3. Storage, Database, AI, CI & Email Services (`Free` vs `Paid $5/mo`)

| Service | Free Plan (`$0`) | Workers Paid (`$5/mo`) | StoreOS V2 Notes |
|---|---|---|---|
| **D1 (SQLite)** | `10` DBs, `500 MB`/DB, `5 GB` account total, `5M` reads/day, `100k` writes/day, `50` queries/req | `50,000` max DBs (Dashboard) / `10 GB`/DB, `1 TB` account max (`$0.75/GB-mo`), `25B` reads/mo (`$0.001/1M`), `50M` writes/mo (`$1.00/1M`), `1,000` queries/req | Row/String/BLOB max `2 MB`, SQL max `100 KB`, query duration max `30s`, result max `50 MB`. Export to VPS SQLite via `wrangler d1 export --remote --output=db.sql` (`--compatibility=sqlite3_cli_only` for FTS5). |
| **Workers KV** | `1 GB` stored, `100k` reads/day, `1k` write/del/list/day (`1,000` namespaces) | `$0.50/GB-mo`, `$0.50/1M` reads, `$5.00/1M` write/del/list | Max key `512 B`, metadata `1,024 B`, value `25 MiB`, `1 write/sec` same key, `1,000` ops/req. |
| **Cloudflare R2** | `0` egress fees (`10 GB` Free allowance standard) | `0` egress fees | Max object `5 TiB`, single-part `5 GiB`, same-key write `1/sec`. |
| **Queues** | `10,000` ops/day included | `$0.40 / 1M` ops | `128 KB`/msg, `100` batch / `256 KB` `sendBatch`, `5,000 msg/s`, `14d` max retention, `25 GB`/queue backlog. |
| **Durable Objects (SQLite)** | Trial/Free scope (`1–5 GB`) | `10 GB`/DO, `30s` default CPU (up to `5 min` via `limits.cpu_ms`) | Exact linearizable inventory/OTP/webhook locks. |
| **Hyperdrive (Postgres/MySQL)** | `100,000` queries/day | **Unlimited queries** (`$0` egress) | Sirf Postgres/MySQL backends ke liye (StoreOS D1/SQLite ko abhi zaroorat nahi). |
| **Vectorize (Semantic AI)** | `5M` stored dims, `30M` queried dims/mo, `100` indexes | `10M` stored (`$0.05/100M`), `50M` queried (`$0.01/1M`), `50k` default indexes | `1,536` max dims/vector; `D1 FTS5` 90% searches zero-cost sambhalta hai. |
| **Workers AI / Gateway / Search** | `10,000` neurons/day, `100` AI Search, `10` AI Gateways | `$0.011 / 1k` neurons, `5,000` AI Search, `20` Gateways | AI Gateway repeated prompts cache karke AI bills ghatata hai. |
| **Observability & Logpush** | `0.5 GB/day` (`7 days`), Logpush off | `50 GB/mo` (`$0.25/GB`) + `10 GB-mo` storage (`$0.10/GB`), Logpush `$0.05/1M` | Request debug logs `7 days` retention. |
| **Workers Builds (CI/CD)** | **`3,000 min/mo`**, `1` concurrent (`20 min` timeout, `2 vCPU`, `8 GB RAM`, `20 GB` disk) | `6,000 min/mo` (`+$0.005/min`), `6` concurrent (`4 vCPU`) | Repo deploy CI ke liye badhiya; runtime PDF/video jobs `HeavyJobRunner` par rahenge. |
| **Email Sending** | Verified own emails only (Public customers ❌) | **Included (`3,000/mo` free, phir `$0.35 / 1,000`)** | `$0` Free launch par **`storeos-mailbox`** (`Resend` / `ZeptoMail` / `AWS SES` / `BYO SMTP`) chalega! |
