//! Flagship Checkout Saga (`complete_cart_checkout_saga`):
//! Lock-bounded Inventory Reservation -> **Drop All Locks Before PSP Call** ->
//! External PSP Authorization -> Atomic Payment Capture & Order Placement ->
//! LIFO Zero-Outbox Rollback Compensation -> Optional Platform GMV Fee Ledger.

use crate::adapters::lock_store::OwnedLocalLockStore;
use crate::state::LocalEnv;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use storeos_cart::inputs::EvaluatePreviewInput;
use storeos_cart::CartModuleService;
use storeos_inventory::{CreateReservationInput, InventoryService};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::MemoryEventSink;
use storeos_locking::LockCoordinator;
use storeos_kernel::types::{
    Actor, BoxLocal, CartId, CurrencyCode, EngineError, InventoryItemId, LocationId, Paise,
    PaymentCollectionId, PaymentSessionId, RequestContext, ReservationId, ShopId,
    SubscriptionState,
};
use storeos_order::inputs::PlaceOrderFromCartInput;
use storeos_order::models::{HydratedOrderGroupDto, OrderPaymentMode};
use storeos_order::repository_ops::OrderOpsRepository;
use storeos_order::OrderModuleService;
use storeos_payment::models::{
    AuthorizeSessionInput, CreatePaymentCollectionInput, CreatePaymentSessionInput,
    PaymentMethodKind,
};
use storeos_payment::PaymentModuleService;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorizePspRequest {
    pub shop_id: ShopId,
    pub cart_id: CartId,
    pub collection_id: PaymentCollectionId,
    pub session_id: PaymentSessionId,
    pub amount_minor: Paise,
    pub currency: CurrencyCode,
    pub provider_id: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorizePspResponse {
    pub provider_payment_id: String,
    pub verified_amount_minor: Paise,
    pub verified_currency: CurrencyCode,
    pub method_kind: PaymentMethodKind,
    pub utr_12digit: Option<String>,
}

pub trait CheckoutPspTransport {
    fn authorize_payment<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        req: &'a AuthorizePspRequest,
    ) -> BoxLocal<'a, AuthorizePspResponse>;
}

#[derive(Default)]
pub struct DefaultOfflineCheckoutPsp;

impl CheckoutPspTransport for DefaultOfflineCheckoutPsp {
    fn authorize_payment<'a>(
        &'a self,
        _store: &'a dyn SqlStore,
        req: &'a AuthorizePspRequest,
    ) -> BoxLocal<'a, AuthorizePspResponse> {
        Box::pin(async move {
            Ok(AuthorizePspResponse {
                provider_payment_id: format!("pay_{}", storeos_kernel::types::UlidId::new()),
                verified_amount_minor: req.amount_minor,
                verified_currency: req.currency,
                method_kind: if req.provider_id == "cod" {
                    PaymentMethodKind::CashOnDelivery
                } else {
                    PaymentMethodKind::UpiIntent
                },
                utr_12digit: None,
            })
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CheckoutSagaInput {
    pub cart_id: CartId,
    pub expected_cart_version: i64,
    pub payment_provider_id: String,
    pub payment_mode: OrderPaymentMode,
    pub guest_session_token: Option<String>,
    pub reservation_lines: Vec<(InventoryItemId, LocationId, i64)>,
    pub idempotency_key: String,
}

async fn compensate_reservations_quietly(
    env: &LocalEnv,
    shop_id: &ShopId,
    reservation_ids: &[ReservationId],
    event_group_id: &str,
    now_ms: i64,
) {
    if let Ok(mut comp_ctx) = RequestContext::try_new(
        shop_id.clone(),
        Actor::SystemJob {
            shop_id: Some(shop_id.clone()),
            job_name: "checkout_saga_compensate".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    ) {
        comp_ctx.resiliency.prevent_release_events = true;
        comp_ctx.event_group_id = Some(event_group_id.to_string());
        if !reservation_ids.is_empty() {
            let silent_sink = MemoryEventSink::default();
            let _ = InventoryService::release_reservations(
                env.store(), &silent_sink, &comp_ctx, reservation_ids, now_ms,
            )
            .await;
        }
    }
    let _ = env
        .store()
        .exec_batch_atomic(vec![storeos_kernel::db::SqlStmt::new(
            "DELETE FROM outbox_events WHERE shop_id = ? AND event_group_id = ? AND status = 'PENDING'",
            vec![shop_id.into(), event_group_id.into()],
        )])
        .await;
}

pub async fn complete_cart_checkout_saga(
    env: &Rc<LocalEnv>,
    caller_ctx: &RequestContext,
    psp: &dyn CheckoutPspTransport,
    input: CheckoutSagaInput,
) -> Result<HydratedOrderGroupDto, EngineError> {
    Box::pin(complete_cart_checkout_saga_inner(env, caller_ctx, psp, input)).await
}

async fn or_compensate<T>(
    env: &LocalEnv,
    shop_id: &ShopId,
    ids: &[ReservationId],
    event_group_id: &str,
    now_ms: i64,
    res: Result<T, EngineError>,
) -> Result<T, EngineError> {
    if let Err(err) = res {
        compensate_reservations_quietly(env, shop_id, ids, event_group_id, now_ms).await;
        return Err(err);
    }
    res
}

async fn complete_cart_checkout_saga_inner(
    env: &Rc<LocalEnv>,
    caller_ctx: &RequestContext,
    psp: &dyn CheckoutPspTransport,
    input: CheckoutSagaInput,
) -> Result<HydratedOrderGroupDto, EngineError> {
    let now_ms = env.now_ms();
    let shop_id = caller_ctx.shop_id.clone();

    let policy = OrderOpsRepository::get_store_policy(env.store(), &shop_id, now_ms).await?;
    if policy.require_login_for_checkout && !caller_ctx.actor.is_authenticated_customer() {
        return Err(EngineError::Unauthorized(
            "Store policy requires authenticated customer login for checkout".to_string(),
        ));
    }

    let cart = CartModuleService::retrieve_cart(
        env.store(),
        caller_ctx,
        &input.cart_id,
        input.guest_session_token.as_deref(),
    )
    .await?;

    let preview = CartModuleService::evaluate_checkout_preview(
        env.store(),
        caller_ctx,
        EvaluatePreviewInput {
            cart_id: input.cart_id.clone(),
            client_submitted_total_minor: None,
            client_submitted_line_prices: HashMap::new(),
            is_cod_payment: matches!(
                input.payment_mode,
                OrderPaymentMode::Cod | OrderPaymentMode::AdvanceCod
            ),
            prepaid_advance_bps: None,
            cod_blocked_pins: HashSet::new(),
            customer_pincode: cart.cart.shipping_pincode.clone(),
        },
        None,
        input.guest_session_token.as_deref(),
    )
    .await?;
    if !preview.extension_issues.is_empty() {
        return Err(EngineError::Validation {
            code: "CHECKOUT_PREVIEW_BLOCKED",
            message: preview.extension_issues.join("; "),
        });
    }

    let saga_group_id = format!("chk_{}", input.idempotency_key);
    let mut saga_ctx = RequestContext::try_new(
        shop_id.clone(),
        Actor::SystemJob {
            shop_id: Some(shop_id.clone()),
            job_name: "checkout_saga".to_string(),
        },
        caller_ctx.default_currency,
        caller_ctx.subscription,
    )?;
    saga_ctx.event_group_id = Some(saga_group_id.clone());

    // Phase 1: Lock-protected inventory hold (LockCoordinator automatically drops ALL DB locks on return!)
    let mut reserved_ids: Vec<(ReservationId, i64)> = Vec::new();
    let mut just_id_list: Vec<ReservationId> = Vec::new();
    let lock_store = Rc::new(OwnedLocalLockStore(Rc::clone(env)));
    if !input.reservation_lines.is_empty() {
        let coord = LockCoordinator::new(lock_store.clone());
        let res_inputs: Vec<CreateReservationInput> = input
            .reservation_lines
            .iter()
            .enumerate()
            .map(|(idx, (item_id, loc_id, qty))| CreateReservationInput {
                inventory_item_id: item_id.clone(), location_id: loc_id.clone(),
                order_id: None, cart_id: Some(input.cart_id.clone()), line_item_id: None,
                idempotency_key: Some(format!("{}_res_{idx}", input.idempotency_key)),
                quantity: *qty, allow_backorder: false, is_allocated: false,
                expected_version: None, ttl_ms: Some(900_000),
                description: Some("Checkout hold".to_string()), external_id: None, metadata: None,
            })
            .collect();
        let created = InventoryService::create_reservations_locked(
            env.store(), &env.event_sink, &coord, &saga_ctx, res_inputs, 30, now_ms,
        )
        .await?;
        for r in created {
            just_id_list.push(r.id.clone());
            reserved_ids.push((r.id, r.version));
        }
    }

    // Create PaymentCollection & PaymentSession WITHOUT any silent release events until authorized
    let payable_minor = Paise(preview.totals.total_minor.max(1));
    let mut silent_ctx = saga_ctx.clone();
    silent_ctx.resiliency.prevent_release_events = true;
    let silent_sink = MemoryEventSink::default();

    let col_res = PaymentModuleService::create_payment_collection(
        env.store(), &silent_sink, &silent_ctx,
        CreatePaymentCollectionInput {
            order_id: None, region_id: cart.cart.region_id.clone(),
            currency_code: cart.cart.currency_code, amount_minor: payable_minor, metadata: Map::new(),
        },
        now_ms,
    )
    .await;
    let collection = or_compensate(env, &shop_id, &just_id_list, &saga_group_id, now_ms, col_res).await?;

    let sess_res = PaymentModuleService::create_payment_session(
        env.store(), lock_store.as_ref(), &silent_sink, &silent_ctx,
        CreatePaymentSessionInput {
            payment_collection_id: collection.id.clone(),
            provider_id: input.payment_provider_id.clone(),
            idempotency_key: format!("sess_{}", input.idempotency_key),
            pass_gateway_fee_to_buyer: false, gateway_fee_bps: 0,
            provider_order_id: None, workflow_response_key: None,
            ttl_ms: Some(900_000), data: Map::new(),
        },
        now_ms,
    )
    .await;
    let session = or_compensate(env, &shop_id, &just_id_list, &saga_group_id, now_ms, sess_res).await?;

    // Phase 2: External Async PSP HTTP Call — ZERO DB locks held during network I/O!
    let psp_req = AuthorizePspRequest {
        shop_id: shop_id.clone(), cart_id: input.cart_id.clone(),
        collection_id: collection.id.clone(), session_id: session.id.clone(),
        amount_minor: payable_minor, currency: cart.cart.currency_code,
        provider_id: input.payment_provider_id.clone(), idempotency_key: input.idempotency_key.clone(),
    };
    let psp_res = psp.authorize_payment(env.store(), &psp_req).await;
    let psp_resp = or_compensate(env, &shop_id, &just_id_list, &saga_group_id, now_ms, psp_res).await?;

    // Phase 3: Authorize payment session & place immutable Order Group atomically
    let auth_res = PaymentModuleService::authorize_payment_session(
        env.store(), lock_store.as_ref(), &env.event_sink, &saga_ctx,
        AuthorizeSessionInput {
            session_id: session.id, provider_payment_id: psp_resp.provider_payment_id,
            method_kind: psp_resp.method_kind, verified_amount_minor: psp_resp.verified_amount_minor,
            verified_currency: psp_resp.verified_currency, utr_12digit: psp_resp.utr_12digit,
            webhook_verified: false, connector_data: Map::new(),
        },
        now_ms,
    )
    .await;
    let _payment = or_compensate(env, &shop_id, &just_id_list, &saga_group_id, now_ms, auth_res).await?;

    let grp_res = OrderModuleService::place_order_from_cart_occ(
        env.store(), &env.event_sink, &saga_ctx,
        PlaceOrderFromCartInput {
            cart_id: input.cart_id, expected_cart_version: input.expected_cart_version,
            expected_cart_context_hash: Some(preview.context_hash_sha256),
            payment_mode: input.payment_mode,
            payment_collection_id: Some(collection.id.clone()),
            payment_covered_minor: Some(psp_resp.verified_amount_minor.0),
            reservation_ids: reserved_ids.clone(),
            ..Default::default()
        },
        input.guest_session_token.as_deref(),
        now_ms,
    )
    .await;
    let group = or_compensate(env, &shop_id, &just_id_list, &saga_group_id, now_ms, grp_res).await?;

    if let Some(primary) = group.orders.first() {
        let _ = PaymentModuleService::attach_order_to_collection(
            env.store(),
            &env.event_sink,
            &saga_ctx,
            &collection.id,
            collection.version,
            &primary.order.id,
            now_ms,
        )
        .await;
        for (res_id, res_ver) in &reserved_ids {
            let _ = InventoryService::attach_order_to_reservation(
                env.store(),
                &env.event_sink,
                &saga_ctx,
                res_id,
                *res_ver,
                &primary.order.id,
                now_ms,
            )
            .await;
        }
    }

    // Phase 4: Record Platform GMV Fee when platform billing surface is compiled
    #[cfg(feature = "surface-billing-ops")]
    if let Some(primary) = group.orders.first() {
        record_platform_order_fee_if_subscribed(
            env,
            &shop_id,
            primary,
            &input.payment_provider_id,
            &input.idempotency_key,
            now_ms,
        )
        .await;
    }

    Ok(group)
}

#[cfg(feature = "surface-billing-ops")]
async fn record_platform_order_fee_if_subscribed(
    env: &LocalEnv,
    shop_id: &ShopId,
    primary: &storeos_order::models::HydratedOrderDto,
    gateway_id: &str,
    idem_key: &str,
    now_ms: i64,
) {
    use storeos_platform_billing::{PlatformBillingService, RecordOrderFeeInput};
    let Ok(plat_ctx) = RequestContext::try_new(
        shop_id.clone(),
        Actor::PlatformAdmin {
            user_id: storeos_kernel::types::UserId::new(),
        },
        primary.order.currency_code,
        SubscriptionState::Active,
    )
    .map(|c| c.with_platform_permissions(vec!["platform_fee_rule:update".to_string()])) else {
        return;
    };
    let qty: i64 = primary.items.iter().map(|i| i.quantity).sum();
    let _ = PlatformBillingService::record_order_platform_fee(
        env.billing(),
        &env.event_sink,
        &plat_ctx,
        RecordOrderFeeInput {
            shop_id: shop_id.clone(),
            order_id: primary.order.id.to_string(),
            gateway_id: Some(gateway_id.to_string()),
            partner_id: None,
            entry_kind: Some("ORDER_FEE".to_string()),
            currency_code: primary.order.currency_code,
            item_subtotal_minor: Paise(primary.summary.item_subtotal_minor),
            tax_minor: Paise(primary.summary.tax_total_minor),
            shipping_minor: Paise(primary.summary.shipping_total_minor),
            platform_promo_discount_minor: Paise(0),
            qty: qty.max(1),
            fx_rate_bps: None,
            partner_share_bps_override: None,
            idempotency_key: format!("gmv_{idem_key}"),
        },
        now_ms,
    )
    .await;
}
