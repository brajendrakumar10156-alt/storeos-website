//! Shared tenant/buyer RBAC scope guards, timezone/GST context resolvers,
//! OCC audit helpers & portal HMAC digests (`service_helpers.rs`).

use crate::models::{SubscriptionCryptoKeys, SubscriptionItemDto};
use crate::models_ops::SubscriptionEventDto;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    CustomerId, EngineError, Paise, RequestContext, SecretString, ShopId, SubscriptionCycleId,
    SubscriptionEventId, SubscriptionId,
};
use storeos_mod_common::{
    actor_label_for_audit, guard_read, guard_write, is_storefront_actor, IST_OFFSET_SECS,
};
use storeos_tax::models_gst::GstMode;
use storeos_tax::repository_gst::GstRepository;
use storeos_tax::validators::normalize_opt_province;

#[derive(Clone, Debug)]
pub(crate) struct ResolvedTaxPartyContext {
    pub seller_state_code: String,
    pub buyer_state_code: String,
    pub seller_gstin: Option<String>,
    pub buyer_gstin: Option<String>,
    pub force_zero_gst: bool,
}

pub(crate) fn guard_sub_read(
    ctx: &RequestContext,
    storefront_res: &str,
    admin_res: &str,
    operation: &str,
) -> Result<(), EngineError> {
    let res = if is_storefront_actor(&ctx.actor) { storefront_res } else { admin_res };
    guard_read(ctx, &ctx.shop_id, res, operation)
}

pub(crate) fn guard_sub_write(
    ctx: &RequestContext,
    storefront_res: &str,
    admin_res: &str,
    operation: &str,
) -> Result<(), EngineError> {
    let res = if is_storefront_actor(&ctx.actor) { storefront_res } else { admin_res };
    guard_write(ctx, &ctx.shop_id, res, operation)
}

pub(crate) fn assert_sub_customer_scope(
    ctx: &RequestContext,
    owner_customer_id: &CustomerId,
    operation: &str,
) -> Result<(), EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if is_storefront_actor(&ctx.actor) {
        let auth_cust = ctx.actor.customer_id();
        if auth_cust != Some(owner_customer_id) {
            return Err(EngineError::Forbidden {
                resource: "subscription".to_string(),
                operation: operation.to_string(),
            });
        }
    }
    Ok(())
}

pub(crate) fn resolve_store_tz_offset(
    store_tz: &str,
    tz_override: Option<String>,
    offset_override: Option<i32>,
) -> Result<(String, i32), EngineError> {
    let tz_name = tz_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| store_tz.trim().to_string());
    let final_name = if tz_name.is_empty() {
        "Asia/Kolkata".to_string()
    } else {
        tz_name
    };
    let offset = match offset_override {
        Some(sec) => {
            if !(-43_200..=50_400).contains(&sec) {
                return Err(EngineError::Validation {
                    code: "INVALID_TZ_OFFSET",
                    message: "timezone_offset_secs_override out of -43200..=50400 bounds".into(),
                });
            }
            sec
        }
        None => match final_name.as_str() {
            "UTC" | "Etc/UTC" | "Europe/London" => 0,
            "Asia/Dubai" => 14_400,
            "Asia/Singapore" => 28_800,
            "America/New_York" => -18_000,
            _ => IST_OFFSET_SECS,
        },
    };
    Ok((final_name, offset))
}

pub(crate) async fn resolve_seller_tax_context(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    seller_state_override: Option<&str>,
    buyer_state_override: Option<&str>,
    buyer_gstin: Option<&str>,
) -> Result<ResolvedTaxPartyContext, EngineError> {
    let cfg = GstRepository::find_tax_config(store, shop_id).await?;
    let mut force_zero_gst = cfg.as_ref().is_none_or(|c| {
        matches!(c.gst_mode, GstMode::ZeroGst | GstMode::Composition)
    });
    let mut seller_gstin = None;
    let mut cfg_state = cfg.as_ref().and_then(|c| c.seller_state_code.clone());
    if let Some(ref c) = cfg
        && let Some(ref pid) = c.default_gstin_profile_id
        && let Some(profile) = GstRepository::find_gstin_profile_by_id(store, shop_id, pid).await?
        && profile.is_active
    {
        seller_gstin = Some(profile.gstin);
        cfg_state = Some(profile.state_code);
        force_zero_gst = matches!(c.gst_mode, GstMode::ZeroGst | GstMode::Composition);
    }

    let raw_seller = seller_state_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(cfg_state)
        .unwrap_or_else(|| "27".to_string());
    let seller_state_code = normalize_opt_province("IN", Some(&raw_seller), false)?
        .unwrap_or_else(|| "27".to_string());
    let buyer_state_code = normalize_opt_province("IN", buyer_state_override, true)?
        .unwrap_or_else(|| seller_state_code.clone());
    let clean_bgstin = match buyer_gstin.map(str::trim).filter(|s| !s.is_empty()) {
        Some(g) => {
            if g.len() != 15 || !g.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(EngineError::Validation {
                    code: "INVALID_BUYER_GSTIN",
                    message: "buyer_gstin must be 15 ASCII alphanumeric characters".into(),
                });
            }
            Some(g.to_ascii_uppercase())
        }
        None => None,
    };

    Ok(ResolvedTaxPartyContext {
        seller_state_code,
        buyer_state_code,
        seller_gstin,
        buyer_gstin: clean_bgstin,
        force_zero_gst,
    })
}

pub(crate) fn compute_items_subtotal_and_discount(
    items: &[SubscriptionItemDto],
    discount_bps: u32,
) -> Result<(Paise, Paise), EngineError> {
    let mut sub_acc: i64 = 0;
    for it in items.iter().filter(|i| i.is_active) {
        let line = it.unit_amount_minor.checked_mul_qty(it.qty)?;
        sub_acc = sub_acc.checked_add(line.0).ok_or(EngineError::MathOverflow)?;
        let _ = Paise(sub_acc).validate_d1_safe()?;
    }
    let subtotal = Paise(sub_acc);
    let disc = if discount_bps > 0 {
        subtotal.mul_bps_half_up(discount_bps)?.0.min(sub_acc)
    } else {
        0
    };
    Ok((subtotal, Paise(disc)))
}

pub(crate) fn build_event_dto(
    ctx: &RequestContext,
    sub_id: &SubscriptionId,
    cycle_id: Option<&SubscriptionCycleId>,
    kind: &str,
    summary: &str,
    payload: Map<String, Value>,
    now_ms: i64,
) -> SubscriptionEventDto {
    SubscriptionEventDto {
        id: SubscriptionEventId::new(),
        shop_id: ctx.shop_id.clone(),
        subscription_id: sub_id.clone(),
        cycle_id: cycle_id.cloned(),
        event_kind: kind.to_string(),
        actor_label: actor_label_for_audit(&ctx.actor),
        summary: summary.to_string(),
        payload,
        created_at_ms: now_ms,
    }
}

/// Inserts an immutable `subscription_events` row while asserting the immediately preceding
/// `UPDATE` modified exactly 1 row (`CASE WHEN changes() = 1`), rolling back races atomically.
pub(crate) fn insert_occ_guarded_event_stmt(ev: &SubscriptionEventDto) -> Result<SqlStmt, EngineError> {
    let json = serde_json::to_string(&ev.payload).map_err(|e| EngineError::Permanent(e.to_string()))?;
    Ok(SqlStmt::new(
        "INSERT INTO subscription_events (id, shop_id, subscription_id, cycle_id, event_kind, actor_label, summary, payload_json, created_at_ms)
         VALUES (?, CASE WHEN changes() = 1 THEN ? ELSE NULL END, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&ev.id).into(),
            (&ev.shop_id).into(),
            (&ev.subscription_id).into(),
            ev.cycle_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            ev.event_kind.as_str().into(),
            ev.actor_label.as_str().into(),
            ev.summary.as_str().into(),
            json.into(),
            ev.created_at_ms.into(),
        ],
    ))
}

pub(crate) fn compute_portal_secret_hmac(
    keys: &SubscriptionCryptoKeys,
    shop_id: &ShopId,
    sub_id: &SubscriptionId,
    secret: &SecretString,
) -> Result<String, EngineError> {
    let msg = format!("sub_portal:{shop_id}:{sub_id}:{}", secret.expose_secret().trim());
    compute_hmac_sha256_hex(keys.hmac_index_key.expose_secret().as_bytes(), msg.as_bytes())
}
