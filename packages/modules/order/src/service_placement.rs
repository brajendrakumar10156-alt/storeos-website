//! Atomic cart-to-order placement: login/RTO firewall, VerifiedServerAmount, AdvanceCOD split,
//! B2B PO checks, and salted SHA-256 token hashing (`storeos-order`).

use crate::engine_fsm::evaluate_policy_rto_verdict;
use crate::errors::{conflict_err, not_found_err, val_err};
use crate::inputs::PlaceOrderFromCartInput;
use crate::models::{HydratedOrderGroupDto, OrderPaymentMode};
use crate::models_ops::StoreOrderPolicyDto;
use crate::repository::OrderRepository;
use crate::repository_ops::OrderOpsRepository;
use crate::service_ledger_sql::OrderSecretHashes;
use crate::service_placement_commit::persist_order_group_and_hooks;
use crate::service_placement_map::is_vague_address;
use crate::service_shared::guard_order_write;
use crate::validators::{
    ensure_checkout_login_policy, phone_rto_sha256, shop_salted_sha256, validate_b2b_po_dates,
    validate_raw_token, MAX_ORDER_LINES,
};
use std::collections::HashSet;
use storeos_cart::inputs::CompleteCartValidationInput;
use storeos_cart::models::HydratedCartDto;
use storeos_cart::models_ops::CartCompletionClaimOutcome;
use storeos_cart::CartModuleService;
use storeos_fulfillment::engine_cod_rto::calculate_advance_cod_split;
use storeos_fulfillment::models_logistics::{AdvanceCodKind, RtoSignals};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, Paise, RequestContext};
use storeos_mod_common::validate_clean_metadata;
use storeos_payment::repository::PaymentRepository;
use storeos_stock_location::pincode::lookup_india_pincode;

pub struct OrderPlacementService;

impl OrderPlacementService {
    pub async fn place_order_from_cart_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: PlaceOrderFromCartInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedOrderGroupDto, EngineError> {
        guard_order_write(ctx, "create")?;
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_ORDER_METADATA")?;

        let policy = OrderOpsRepository::get_store_policy(store, &ctx.shop_id, now_ms).await?;
        ensure_checkout_login_policy(&ctx.actor, &policy)?;

        if let Some(existing_group) =
            OrderRepository::find_order_group_by_cart(store, &ctx.shop_id, &input.cart_id).await?
            && let Some(hydrated_group) =
                OrderRepository::hydrate_order_group(store, &ctx.shop_id, &existing_group.id).await?
        {
            return Ok(hydrated_group);
        }

        let cart = CartModuleService::retrieve_cart(store, ctx, &input.cart_id, guest_session_token)
            .await?;
        if cart.items.is_empty() || cart.items.len() > MAX_ORDER_LINES {
            return Err(val_err(
                "INVALID_CART_LINE_COUNT",
                format!("Cart must have 1..={MAX_ORDER_LINES} items"),
            ));
        }

        let covered_from_collection = match &input.payment_collection_id {
            Some(col_id) => {
                let col = PaymentRepository::find_collection_by_id(store, &ctx.shop_id, col_id)
                    .await?
                    .ok_or_else(|| not_found_err("payment_collection", col_id.to_string()))?;
                col.captured_minor.0.max(col.authorized_minor.0)
            }
            None => 0,
        };
        let effective_covered = input.payment_covered_minor.unwrap_or(covered_from_collection);

        let is_cod = matches!(input.payment_mode, OrderPaymentMode::Cod | OrderPaymentMode::AdvanceCod);
        let adv_bps = input.advance_cod_policy.and_then(|p| match p.kind {
            AdvanceCodKind::PercentageOfOrder { advance_bps } => Some(i64::from(advance_bps)),
            AdvanceCodKind::FixedAdvance { .. } => None,
        });

        let avail_profiles: HashSet<_> = cart
            .shipping_methods
            .iter()
            .filter_map(|sm| sm.shipping_profile_id.clone())
            .collect();
        let orderable_sellers: HashSet<_> =
            cart.items.iter().filter_map(|i| i.seller_id.clone()).collect();

        let claim = CartModuleService::validate_and_claim_completion(
            store,
            ctx,
            CompleteCartValidationInput {
                cart_id: input.cart_id.clone(),
                expected_version: input.expected_cart_version,
                expected_context_hash: input.expected_cart_context_hash.clone(),
                payment_covered_minor: effective_covered,
                advance_prepaid_bps: adv_bps,
                is_cod_payment: is_cod,
                allow_guest_checkout: !policy.require_login_for_checkout,
                available_shipping_profile_ids: avail_profiles,
                shipping_option_seller_map: input.option_seller_map.clone(),
                orderable_seller_ids: orderable_sellers,
                cod_blocked_pins: input.cod_blocked_pins.clone(),
                b2b_min_order_total_minor: None,
                b2b_max_order_total_minor: None,
                company_single_order_limit_minor: input.company_single_order_limit_minor,
                approval_threshold_minor: input.requires_b2b_approval_above_minor,
                require_b2b_approval_if_exceeded: input.is_b2b_order,
                idempotency_key: None,
            },
            guest_session_token,
            now_ms,
        )
        .await?;

        let result = Self::complete_claimed_placement(
            store,
            sink,
            ctx,
            &input,
            &policy,
            &cart,
            &claim,
            effective_covered,
            now_ms,
        )
        .await;

        if result.is_err() && !claim.already_completed {
            let _ = CartModuleService::release_completion_claim(
                store,
                ctx,
                &input.cart_id,
                claim.lock_owner_token.as_deref(),
                now_ms,
            )
            .await;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn complete_claimed_placement(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: &PlaceOrderFromCartInput,
        policy: &StoreOrderPolicyDto,
        cart: &HydratedCartDto,
        claim: &CartCompletionClaimOutcome,
        effective_covered: i64,
        now_ms: i64,
    ) -> Result<HydratedOrderGroupDto, EngineError> {
        if claim.already_completed
            && let Some(ref gid) = claim.completed_order_group_id
            && let Some(hydrated_group) =
                OrderRepository::hydrate_order_group(store, &ctx.shop_id, gid).await?
        {
            return Ok(hydrated_group);
        }

        let readiness = claim
            .readiness
            .as_ref()
            .ok_or_else(|| conflict_err("Cart readiness report missing during order placement"))?;

        if let Some(client_tot) = input.client_submitted_total_minor
            && client_tot != readiness.payable_total_minor
        {
            return Err(val_err(
                "ORDER_TOTAL_TAMPERED",
                format!(
                    "Client submitted total {client_tot} disagrees with server authoritative total {}",
                    readiness.payable_total_minor
                ),
            ));
        }
        for li in &cart.items {
            if let Some(client_unit) = input.client_submitted_line_prices.get(li.id.as_str())
                && *client_unit != li.unit_price_minor
            {
                return Err(val_err("LINE_PRICE_TAMPERED", format!("Tampered unit price on line '{}'", li.id)));
            }
        }

        let clean_po = validate_b2b_po_dates(
            cart.cart.po_number.as_deref(),
            input.po_date_ms,
            input.ship_until_ms,
        )?;
        if !policy.allow_multiple_po
            && let (Some(po), Some(cid)) = (clean_po.as_deref(), cart.cart.customer_id.as_ref())
            && OrderRepository::count_active_duplicate_po(store, &ctx.shop_id, cid, po).await? > 0
        {
            return Err(conflict_err(format!("Duplicate PO number '{po}' already exists for this customer")));
        }

        let ship_pin = cart
            .shipping_address
            .as_ref()
            .and_then(|a| a.postal_code.as_deref())
            .or(cart.cart.shipping_pincode.as_deref());
        let blocked_vec: Vec<String> = input.cod_blocked_pins.iter().cloned().collect();
        let pin_info = ship_pin.and_then(|p| lookup_india_pincode(p, &blocked_vec).ok());
        let high_risk_pincode = pin_info.as_ref().is_some_and(|i| i.high_rto_risk);
        let phone = cart.shipping_address.as_ref().and_then(|a| a.phone.clone());
        let rto_hash_count = match phone.as_deref() {
            Some(ph) => match phone_rto_sha256(&ctx.shop_id, ph) {
                Ok(h) => OrderOpsRepository::lookup_customer_rto_hash_count(store, &ctx.shop_id, &h).await?,
                Err(_) => 0,
            },
            None => 0,
        };
        let prior_cancels = match cart.cart.customer_id.as_ref() {
            Some(cid) => OrderRepository::count_prior_buyer_cancellations(store, &ctx.shop_id, cid).await?,
            None => 0,
        };
        let global_hit = input.rto_global_hash_hit || rto_hash_count > 0;
        let signals = RtoSignals {
            global_rto_hash_hit: global_hit,
            high_risk_pincode,
            vague_landmark: is_vague_address(cart.shipping_address.as_ref()),
            order_total_minor: Paise(readiness.payable_total_minor),
            night_order_hour: input.night_order_hour,
            prior_buyer_cancel_count: prior_cancels,
        };
        let (rto_assess, hide_cod, cod_otp_req) = evaluate_policy_rto_verdict(policy, &signals);
        if input.payment_mode == OrderPaymentMode::Cod && hide_cod {
            return Err(val_err(
                "COD_BLOCKED_BY_RTO_SHIELD",
                format!(
                    "COD disabled for high RTO risk score {} (>= {} threshold)",
                    rto_assess.score, policy.rto_hide_cod_threshold
                ),
            ));
        }

        if input.payment_mode == OrderPaymentMode::AdvanceCod {
            let adv_pol = input.advance_cod_policy.ok_or_else(|| {
                val_err("MISSING_ADVANCE_COD_POLICY", "AdvanceCod placement requires advance_cod_policy")
            })?;
            let split = calculate_advance_cod_split(&adv_pol, Paise(readiness.payable_total_minor))?;
            if effective_covered < split.prepaid_now.0 {
                return Err(val_err(
                    "ADVANCE_COD_SHORTFALL",
                    format!("Advance COD requires {} minor prepaid coverage, found {effective_covered}", split.prepaid_now.0),
                ));
            }
        }

        let open_box_otp_required = policy
            .require_open_box_otp_above_minor
            .is_some_and(|thr| readiness.payable_total_minor >= thr);
        let secrets = build_secret_hashes(ctx, input, open_box_otp_required)?;

        persist_order_group_and_hooks(
            store,
            sink,
            ctx,
            input,
            policy,
            cart,
            claim,
            readiness,
            effective_covered,
            i64::from(rto_assess.score),
            rto_assess.reasons,
            global_hit,
            cod_otp_req,
            open_box_otp_required,
            clean_po,
            pin_info.map(|i| i.state_code),
            phone,
            &secrets,
            now_ms,
        )
        .await
    }
}

fn build_secret_hashes(
    ctx: &RequestContext,
    input: &PlaceOrderFromCartInput,
    open_box_otp_required: bool,
) -> Result<OrderSecretHashes, EngineError> {
    let guest = match input.guest_lookup_token.as_deref() {
        Some(t) => Some(shop_salted_sha256(
            &ctx.shop_id,
            "order_guest",
            &validate_raw_token(t, "INVALID_GUEST_TOKEN", "Guest lookup token")?,
        )),
        None => None,
    };
    let swap = match input.cod_upi_swap_token.as_deref() {
        Some(t) => Some(shop_salted_sha256(
            &ctx.shop_id,
            "cod_upi_swap",
            &validate_raw_token(t, "INVALID_SWAP_TOKEN", "COD UPI swap token")?,
        )),
        None => None,
    };
    let pay = match input.pay_link_token.as_deref() {
        Some(t) => Some(shop_salted_sha256(
            &ctx.shop_id,
            "order_pay_link",
            &validate_raw_token(t, "INVALID_PAY_LINK_TOKEN", "Pay link token")?,
        )),
        None => None,
    };
    let open_box = match input.open_box_otp_plain.as_deref() {
        Some(o) => Some(shop_salted_sha256(
            &ctx.shop_id,
            "open_box_otp",
            &validate_raw_token(o, "INVALID_OPEN_BOX_OTP", "Open-box OTP")?,
        )),
        None if open_box_otp_required => {
            return Err(val_err(
                "OPEN_BOX_OTP_REQUIRED",
                "High-value order requires open_box_otp_plain per StoreOrderPolicy",
            ));
        }
        None => None,
    };
    Ok(OrderSecretHashes {
        guest_token_sha256: guest,
        cod_upi_swap_token_sha256: swap,
        pay_link_token_sha256: pay,
        open_box_otp_sha256: open_box,
        last_op_id: None,
    })
}
