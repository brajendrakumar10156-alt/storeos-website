//! Shared domain event, outbox, RBAC, pricing & cryptographic helpers for `storeos-platform-billing`.

use crate::models::{
    PlatformCouponDiscountKind, PlatformGlobalControlsDto, PlatformPlanCouponDto, PlatformPlanDto,
};
use crate::models_ops::PlatformEventDto;
use crate::repository_events::PlatformEventRepository;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink, PlatformBillingEvent};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    CurrencyCode, EngineError, Paise, PlatformEventId, RequestContext, SecretString, ShopId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_platform_read, guard_platform_write,
    guard_self_serve_billing, is_storefront_actor, OutboxMutation,
};

pub fn make_audit_event(
    ctx: &RequestContext,
    shop_id: &ShopId,
    event_kind: &str,
    summary: impl Into<String>,
    payload: Value,
    now_ms: i64,
) -> PlatformEventDto {
    PlatformEventDto {
        id: PlatformEventId::new(),
        shop_id: shop_id.clone(),
        actor_label: actor_label_for_audit(&ctx.actor),
        event_kind: event_kind.to_string(),
        summary: summary.into(),
        payload,
        created_at_ms: now_ms,
    }
}

pub async fn commit_pb_statements(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    mut stmts: Vec<SqlStmt>,
    audit_event: Option<PlatformEventDto>,
    domain_event: PlatformBillingEvent,
    now_ms: i64,
) -> Result<Vec<storeos_kernel::db::SqlQueryResult>, EngineError> {
    if let Some(ev) = audit_event {
        stmts.push(PlatformEventRepository::insert_event_stmt(&ev)?);
    }
    let dom = DomainEvent::PlatformBilling {
        shop_id: ctx.shop_id.clone(),
        event: domain_event,
    };
    commit_with_outbox(store, sink, ctx, stmts, OutboxMutation::from_event(dom)?, now_ms).await
}

pub async fn commit_pb_named_mutation(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    mut stmts: Vec<SqlStmt>,
    audit_event: Option<PlatformEventDto>,
    named_mutation: (&'static str, Value),
    now_ms: i64,
) -> Result<Vec<storeos_kernel::db::SqlQueryResult>, EngineError> {
    if let Some(ev) = audit_event {
        stmts.push(PlatformEventRepository::insert_event_stmt(&ev)?);
    }
    let (event_name, payload) = named_mutation;
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(event_name, payload),
        now_ms,
    )
    .await
}

pub fn guard_operator_read(ctx: &RequestContext, resource: &str) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: "read".to_string(),
        });
    }
    guard_platform_read(ctx, resource, "read")
}

pub fn guard_operator_write(
    ctx: &RequestContext,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        });
    }
    guard_platform_write(ctx, resource, operation)
}

pub fn guard_tenant_self_serve(
    ctx: &RequestContext,
    target_shop_id: &ShopId,
    resource: &str,
    operation: &str,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: resource.to_string(),
            operation: operation.to_string(),
        });
    }
    guard_self_serve_billing(ctx, target_shop_id, resource, operation)
}

pub fn resolve_plan_price_for_currency(
    plan: &PlatformPlanDto,
    currency: CurrencyCode,
) -> (Paise, Option<Paise>) {
    if let Some(entry) = plan.prices.get(currency.as_str()) {
        return (
            Paise(entry.price_minor.max(0)),
            entry.intro_price_minor.map(|v| Paise(v.max(0))),
        );
    }
    if currency == plan.default_currency {
        return (plan.price_minor, plan.intro_price_minor);
    }
    (plan.price_minor, plan.intro_price_minor)
}

pub fn compute_coupon_discount_minor(
    coupon: &PlatformPlanCouponDto,
    charge_minor: Paise,
    currency: CurrencyCode,
    plan_key: &str,
    using_intro_price: bool,
    now_ms: i64,
) -> Result<Paise, EngineError> {
    if !coupon.is_active {
        return Err(EngineError::Validation {
            code: "COUPON_INACTIVE",
            message: "Coupon is inactive".to_string(),
        });
    }
    if let Some(from_ms) = coupon.valid_from_ms
        && now_ms < from_ms
    {
        return Err(EngineError::Validation {
            code: "COUPON_NOT_YET_VALID",
            message: "Coupon validity window has not started".to_string(),
        });
    }
    if let Some(until_ms) = coupon.valid_until_ms
        && now_ms > until_ms
    {
        return Err(EngineError::Validation {
            code: "COUPON_EXPIRED",
            message: "Coupon has expired".to_string(),
        });
    }
    if let Some(max_r) = coupon.max_redemptions
        && coupon.redeemed_count >= max_r
    {
        return Err(EngineError::Validation {
            code: "COUPON_EXHAUSTED",
            message: "Coupon maximum redemptions reached".to_string(),
        });
    }
    if !coupon.eligible_plan_keys.is_empty()
        && !coupon
            .eligible_plan_keys
            .iter()
            .any(|k| k.eq_ignore_ascii_case(plan_key))
    {
        return Err(EngineError::Validation {
            code: "COUPON_PLAN_INELIGIBLE",
            message: format!("Coupon '{}' is not valid for plan '{plan_key}'", coupon.code),
        });
    }
    if using_intro_price && !coupon.stack_with_intro {
        return Err(EngineError::Validation {
            code: "COUPON_NO_INTRO_STACK",
            message: "Coupon cannot stack with introductory promotional pricing".to_string(),
        });
    }
    if let Some(c_cur) = coupon.currency_code
        && c_cur != currency
    {
        return Err(EngineError::Validation {
            code: "COUPON_CURRENCY_MISMATCH",
            message: format!("Coupon '{}' requires currency {}", coupon.code, c_cur.as_str()),
        });
    }
    if charge_minor.0 <= 0 {
        return Ok(Paise::ZERO);
    }

    let raw = match coupon.discount_kind {
        PlatformCouponDiscountKind::PercentBps => {
            let v = i128::from(charge_minor.0)
                .checked_mul(i128::from(coupon.value))
                .and_then(|n| n.checked_add(5_000))
                .and_then(|n| n.checked_div(10_000))
                .ok_or(EngineError::MathOverflow)?;
            i64::try_from(v).map_err(|_| EngineError::MathOverflow)?
        }
        PlatformCouponDiscountKind::FlatMinor => coupon.value,
    };
    let mut capped = raw.max(0).min(charge_minor.0);
    if let Some(max_disc) = coupon.max_discount_minor {
        capped = capped.min(max_disc.0.max(0));
    }
    Ok(Paise(capped))
}

pub fn active_lut_tuple(ctrl: &PlatformGlobalControlsDto) -> Option<(&str, i64, i64)> {
    match (
        ctrl.seller_lut_number.as_deref(),
        ctrl.seller_lut_valid_from_ms,
        ctrl.seller_lut_valid_until_ms,
    ) {
        (Some(num), Some(from_ms), Some(until_ms)) => Some((num, from_ms, until_ms)),
        _ => None,
    }
}

pub fn compute_domain_binding_hash(hmac_key: &SecretString, host: &str) -> Result<String, EngineError> {
    let norm = host.trim().to_ascii_lowercase();
    compute_hmac_sha256_hex(
        hmac_key.expose_secret().as_bytes(),
        format!("pb_domain:{norm}").as_bytes(),
    )
}

pub fn empty_meta() -> Map<String, Value> {
    Map::new()
}
