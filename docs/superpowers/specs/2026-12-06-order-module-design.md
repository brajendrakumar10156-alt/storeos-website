# StoreOS V2 `order` (`storeos-order`) Design Specification (Hinglish)

> **Status:** Approved via `/plan` (`2026-12-06`) — Stage-1 20-Repo Parity Audit ke baad aur Admin-Panel dynamic configuration + strict login + Anti-RTO requirements ke saath finalized.

## 1. Mission & Zero-Duplication Boundary

`packages/modules/order` (`storeos-order`) pure commerce order lifecycle ko pure Rust + Cloudflare Workers WASM + D1 SQLite ke upar zero-float (`rust_decimal` / `i64`/`i128` minor units), atomic OCC, aur RBAC isolation ke saath handle karega:
- **Cart -> Order Placement (`Single` aur `Split OrderGroup`):** `storeos-cart` (`validate_and_claim_completion`) se verified totals (`VerifiedServerAmount`) aur multi-seller `MultiSellerSplitPlan` lekar sequential order numbers (`storeos-store::StoreSequenceService`) ke saath `Order` ya `OrderGroup` + seller child orders banayega.
- **Zero-Duplication Sibling Delegation:**
  - **GST Invoice / Rule 46B / CDNR Credit Note / NIC e-Invoice / e-Waybill:** `storeos-tax` ko delegate (order table par `invoice_id` aur `tax_identifier_*` snapshot).
  - **Promo Claim/Commit/Partial Reversal:** `storeos-promotion` ko delegate (`PreDispatchCancel` / `PostDeliveryReturn`).
  - **Payment Collections, Captures, Refunds:** `storeos-payment` ko delegate (+ `attach_order_to_collection` hook).
  - **Reservations & RMA Restock:** `storeos-inventory` ko delegate (+ `attach_order_to_reservation` & `restock_returned_inventory` hooks).
  - **Pick-Pack-Ship, NDR/RTO & Advance COD:** `storeos-fulfillment` ke `assess_rto_risk` / `calculate_advance_cod_split` ko reuse aur courier NDR/RTO events ko `orders` status + `customer_rto_hashes` ke saath sync karega.

## 2. 100% Admin-Panel Dynamic Policies (`store_order_policies`)

Code mein koi bhi fee, limit, threshold, ya lock mode zabardasti hardcoded nahi hoga — sab kuch per-shop `store_order_policies` + `store_strategy_rules` (`StrategyRuleSet`) ke through Admin Panel se change hoga:
- **Concurrent Change Mode (`order_change_lock_mode`):**
  - `Hybrid` *(Default)*: Ek `order_id` par 1 active `OrderEdit`, lekin alag unreturned items par parallel `Return` / `Claim` allowed (per-item remaining quantity guard ke saath).
  - `StrictSingle`: Ek `order_id` par ek waqt mein sirf 1 active change ticket.
- **Checkout Login & Guest View (`require_login_for_checkout`, `allow_guest_cancel`):**
  - Default **`require_login_for_checkout = true`** (bina login order blocked!) aur **`allow_guest_cancel = false`** (guest tracking link par sirf Read-Only tracking; cancel/return/claim ke liye login zaroori). Admin Panel se future mein toggle kiya jaa sakega.
- **Cancel Modes (`NeverCancel` | `TimeWindow` w/ `cancel_window_mins` | `BeforeShipment`)**.
- **Return, QC & Fees:** `return_enabled`, `refund_enabled`, `exchange_enabled`, `return_window_days`, `require_unboxing_video`, `require_open_box_otp_above_minor`, `require_qc_before_refund`, `require_pack_photo`, `cod_refund_mode` (`StoreWalletOnly` vs `PayoutAfterQc`), `remorse_restocking_fee_minor`, `exchange_bonus_bps`, `max_returns_per_customer_30d`.
- **Anti-RTO Firewall (`V1 Full Parity + V2 Upgrades`):**
  - `rto_shield_enabled`, `rto_cod_otp_threshold`, `rto_hide_cod_threshold`, `rto_cod_surcharge_minor`.
  - Zero-PII `customer_rto_hashes (shop_id, phone_sha256, rto_count)` + cross-store `rto_global_hash_hit` + PIN-tree + vague Hinglish landmark + `prior_buyer_cancel_count` + Advance-COD split + `cod_upi_swap_token_sha256` (ship/RTO ke baad locked!) + Admin `analytics_rto_summary`.

## 3. Security, Versioning, B2B & Chargeback Protection

- **Hyperswitch Dispute Firewall:** `refundable_remaining = captured_total - refunded_total - active_disputed_total` — dispute open hone par utna paisa freeze rehta hai taaki refund + chargeback dono se double nuksaan na ho.
- **Versioned OrderEdits & Revert:** `OrderChange` + `OrderChangeAction` virtual preview mein `pending_difference = (current_order_total - pending_return_total - transaction_total)`; confirm par `version -> version + 1` atomic copy + `order_locks` mutex abort guard; `revert_last_version` & `undo_last_change` cleanup.
- **B2B Controls:** `po_number` duplicate block (`allow_multiple_po`), `po_date <= ship_until`, approval holds (`RequiresAction` / `OnHold`), buyer `customer_notes` vs RBAC-redacted `internal_note`, `% delivered` / `% billed` tracking, orthogonal `is_locked` & `invoicing_closed` guards.
- **Salted Token Security:** `guest_token_sha256`, `pay_link_token_sha256`, `cod_upi_swap_token_sha256`, `open_box_otp_sha256`, aur `transfer_token_sha256` sab shop-salted SHA-256 + `constant_time_eq` se verify honge aur `FieldFilterPolicy` se strip rahenge.

## 4. Real SQLite Testing & Completion Gates

Sabhi workflows `rusqlite` real SQLite DB mein test honge (`tests_placement_fsm.rs`, `tests_edits_versions.rs`, `tests_returns_qc_claims.rs`, `tests_multiseller_b2b_disputes.rs`, `tests_security_policies.rs`) — plus full workspace `clippy -D warnings`, `cargo test --workspace --offline`, aur `wasm32-unknown-unknown` builds, har file `<= 450` lines aur `0` `mod.rs`.
