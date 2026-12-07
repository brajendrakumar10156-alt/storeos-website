//! Masked telephony relay (`+91-XXXXXX1234`), pluggable `TelephonyBridge` (Exotel/Knowlarity/etc.)
//! & cryptographic tracking-link buyer call gate (`storeos-tracking`). Zero raw phone numbers returned.

use crate::errors::TrackingModuleError;
use crate::models_telemetry::MaskedPhoneSessionDto;
use crate::repository_fleet::FleetRepository;
use crate::repository_tasks::TasksRepository;
use crate::service_dispatch::ensure_task_rider_owner;
use crate::service_fleet::mask_phone_idempotent;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use storeos_fulfillment::tracking_links::TrackingLinkService;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::types::{
    Actor, BoxLocal, DeliveryTaskId, EngineError, LinearizableKey, RequestContext, SecretString,
    ShopId, UlidId,
};
use storeos_mod_common::{
    guard_write, is_storefront_actor, normalize_optional_clean, require_non_empty, row_i64,
    row_str, row_typed_id,
};

const DEFAULT_SESSION_TTL_MS: i64 = 30 * 60 * 1_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpsertTelephonyConfigInput {
    pub provider_slug: String,
    pub virtual_did_number: String,
    pub webhook_secret: String,
    pub endpoint_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskedBridgeCallRequest {
    pub shop_id: ShopId,
    pub session_id: String,
    pub provider_slug: String,
    pub virtual_did_masked: String,
    pub callee_masked_display: String,
    pub caller_role: String,
    pub callee_role: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeCallOutcome {
    pub provider_call_ref: String,
    pub accepted: bool,
}

pub trait TelephonyBridge {
    fn place_masked_call<'a>(
        &'a self,
        req: &'a MaskedBridgeCallRequest,
    ) -> BoxLocal<'a, BridgeCallOutcome>;
}

#[derive(Debug, Default)]
pub struct MemoryTelephonyBridge {
    pub calls: RefCell<Vec<MaskedBridgeCallRequest>>,
}

impl TelephonyBridge for MemoryTelephonyBridge {
    fn place_masked_call<'a>(
        &'a self,
        req: &'a MaskedBridgeCallRequest,
    ) -> BoxLocal<'a, BridgeCallOutcome> {
        Box::pin(async move {
            self.calls.borrow_mut().push(req.clone());
            Ok(BridgeCallOutcome {
                provider_call_ref: format!("call-{}", req.session_id),
                accepted: true,
            })
        })
    }
}

pub struct PhoneRelayService;

impl PhoneRelayService {
    pub async fn upsert_telephony_config(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        master_key: &SecretString,
        input: UpsertTelephonyConfigInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "telephony_relay", "create")?;
        if matches!(ctx.actor, Actor::Rider { .. }) {
            return Err(EngineError::Forbidden {
                resource: "telephony_relay_config".to_string(),
                operation: "create".to_string(),
            });
        }
        let slug = require_non_empty(&input.provider_slug, "INVALID_PROVIDER_SLUG", "Provider slug", 48)?
            .to_ascii_lowercase();
        let did_masked = mask_phone_idempotent(&input.virtual_did_number)?;
        let wh_secret =
            require_non_empty(&input.webhook_secret, "INVALID_WEBHOOK_SECRET", "Webhook secret", 256)?;
        let sealed_secret = seal_secret_v2(
            master_key,
            &format!("{}:telephony_webhook:{slug}", ctx.shop_id),
            &SecretString::new(wh_secret),
        )?;
        let clean_url = normalize_optional_clean(
            input.endpoint_url,
            "INVALID_TELEPHONY_URL",
            "Endpoint URL",
            256,
        )?;
        let cfg_id = UlidId::new().to_string();

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO telephony_relay_configs (id, shop_id, provider_slug, virtual_did_number, webhook_secret_sealed, endpoint_url, is_active, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, 1, 1, ?, ?)
                 ON CONFLICT(shop_id, provider_slug) DO UPDATE SET
                   virtual_did_number = excluded.virtual_did_number,
                   webhook_secret_sealed = excluded.webhook_secret_sealed,
                   endpoint_url = excluded.endpoint_url,
                   is_active = 1,
                   version = version + 1,
                   updated_at_ms = excluded.updated_at_ms",
                vec![
                    cfg_id.into(),
                    (&ctx.shop_id).into(),
                    slug.into(),
                    did_masked.into(),
                    sealed_secret.into(),
                    clean_url.map_or(SqlValue::Null, SqlValue::Text),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(())
    }

    pub async fn initiate_masked_call_rider(
        store: &dyn SqlStore,
        lock: &dyn LinearizableLock,
        bridge: &dyn TelephonyBridge,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        callee_phone_raw_or_masked: &str,
        now_ms: i64,
    ) -> Result<MaskedPhoneSessionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "telephony_relay", "create")?;
        let task = TasksRepository::find_task_by_id(store, &ctx.shop_id, task_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "delivery_task",
                id: task_id.to_string(),
            })?;
        ensure_task_rider_owner(ctx, &task)?;
        if task.task_status.is_terminal() {
            return Err(EngineError::Conflict {
                message: "Cannot initiate masked phone call after terminal task state".to_string(),
            });
        }
        let callee_masked = mask_phone_idempotent(callee_phone_raw_or_masked)?;
        let caller_id = match &ctx.actor {
            Actor::Rider { rider_id, .. } => rider_id.to_string(),
            Actor::MerchantMember { user_id, .. } => user_id.to_string(),
            _ => ctx.shop_id.to_string(),
        };
        Self::execute_masked_bridge(
            store,
            lock,
            bridge,
            ctx,
            &task.id,
            task.order_id.as_ref().map(|o| o.as_str().to_string()),
            ("RIDER", &caller_id),
            ("BUYER", &callee_masked),
            now_ms,
        )
        .await
    }

    pub async fn initiate_masked_call_by_token(
        store: &dyn SqlStore,
        lock: &dyn LinearizableLock,
        bridge: &dyn TelephonyBridge,
        ctx: &RequestContext,
        signing_secret: &[u8],
        raw_token: &str,
        now_ms: i64,
    ) -> Result<MaskedPhoneSessionDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_telephony_relay", "create")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "telephony_relay", "create")?;
        }
        let tracking = TrackingLinkService::get_buyer_tracking_by_token(
            store,
            ctx,
            signing_secret,
            raw_token,
            now_ms,
        )
        .await?;
        let active_ship = tracking
            .shipments
            .iter()
            .find(|s| !s.is_delivered && !s.is_rto)
            .ok_or_else(|| EngineError::Conflict {
                message: "All shipments on tracking token are terminal".to_string(),
            })?;
        let task = TasksRepository::find_task_by_fulfillment(
            store,
            &ctx.shop_id,
            &active_ship.fulfillment_id,
        )
        .await?
        .ok_or_else(|| TrackingModuleError::NotFound {
            entity: "delivery_task",
            id: active_ship.fulfillment_id.to_string(),
        })?;
        if task.task_status.is_terminal() {
            return Err(EngineError::Conflict {
                message: "Cannot bridge call for terminal delivery task".to_string(),
            });
        }
        let rider_id = task.assigned_rider_id.ok_or_else(|| EngineError::Conflict {
            message: "No rider currently assigned to active task".to_string(),
        })?;
        let rider = FleetRepository::find_rider_by_id(store, &ctx.shop_id, &rider_id)
            .await?
            .ok_or_else(|| TrackingModuleError::NotFound {
                entity: "rider",
                id: rider_id.to_string(),
            })?;
        let rider_masked = mask_phone_idempotent(&rider.phone_masked)?;
        let caller_id = match &ctx.actor {
            Actor::PublishableStorefront {
                customer_id: Some(cid),
                ..
            } => cid.to_string(),
            Actor::MerchantMember { user_id, .. } => user_id.to_string(),
            _ => "buyer".to_string(),
        };
        Self::execute_masked_bridge(
            store,
            lock,
            bridge,
            ctx,
            &task.id,
            Some(tracking.order_id.to_string()),
            ("BUYER", &caller_id),
            ("RIDER", &rider_masked),
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_masked_bridge(
        store: &dyn SqlStore,
        lock: &dyn LinearizableLock,
        bridge: &dyn TelephonyBridge,
        ctx: &RequestContext,
        task_id: &DeliveryTaskId,
        order_id: Option<String>,
        (caller_actor, caller_id): (&str, &str),
        (callee_role, callee_masked_display): (&str, &str),
        now_ms: i64,
    ) -> Result<MaskedPhoneSessionDto, EngineError> {
        let cfg_row = store
            .query_one_opt(
                "SELECT provider_slug, virtual_did_number FROM telephony_relay_configs
                 WHERE shop_id = ? AND is_active = 1 ORDER BY updated_at_ms DESC LIMIT 1",
                vec![(&ctx.shop_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Conflict {
                message: "No active masked telephony relay provider configured".to_string(),
            })?;
        let provider_slug = row_str(&cfg_row, "provider_slug")?;
        let virtual_did_masked = mask_phone_idempotent(&row_str(&cfg_row, "virtual_did_number")?)?;

        let sess_id = UlidId::new().to_string();
        let lock_key = LinearizableKey::PhoneRelaySession {
            shop_id: ctx.shop_id.clone(),
            session_id: format!("{task_id}_{caller_actor}_{callee_role}"),
        }
        .to_scoped_key()?;
        let lock_owner = lock.acquire_lock(&lock_key, 10).await?.ok_or_else(|| {
            EngineError::Conflict {
                message: "Masked phone relay bridge busy; retry shortly".to_string(),
            }
        })?;

        let res = async {
            let outcome = bridge
                .place_masked_call(&MaskedBridgeCallRequest {
                    shop_id: ctx.shop_id.clone(),
                    session_id: sess_id.clone(),
                    provider_slug,
                    virtual_did_masked: virtual_did_masked.clone(),
                    callee_masked_display: callee_masked_display.to_string(),
                    caller_role: caller_actor.to_string(),
                    callee_role: callee_role.to_string(),
                })
                .await?;
            if !outcome.accepted {
                return Err(EngineError::Transient(
                    "Telephony bridge rejected masked call request".to_string(),
                ));
            }
            let expires_at_ms = now_ms.saturating_add(DEFAULT_SESSION_TTL_MS);
            store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "INSERT INTO masked_phone_sessions (id, shop_id, delivery_task_id, order_id, caller_actor, caller_id, callee_role, proxy_number_masked, callee_masked_display, expires_at_ms, call_count, last_called_at_ms, created_at_ms)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
                    vec![
                        sess_id.clone().into(),
                        (&ctx.shop_id).into(),
                        task_id.into(),
                        order_id.map_or(SqlValue::Null, SqlValue::Text),
                        caller_actor.into(),
                        caller_id.into(),
                        callee_role.into(),
                        virtual_did_masked.into(),
                        callee_masked_display.into(),
                        expires_at_ms.into(),
                        now_ms.into(),
                        now_ms.into(),
                    ],
                )])
                .await?;
            let row = store
                .query_one_opt(
                    "SELECT id, shop_id, delivery_task_id, caller_actor, callee_role, proxy_number_masked, callee_masked_display, expires_at_ms, call_count
                     FROM masked_phone_sessions WHERE shop_id = ? AND id = ?",
                    vec![(&ctx.shop_id).into(), sess_id.clone().into()],
                )
                .await?
                .ok_or(TrackingModuleError::NotFound {
                    entity: "masked_phone_session",
                    id: sess_id,
                })?;
            Ok(MaskedPhoneSessionDto {
                id: row_str(&row, "id")?,
                shop_id: row_typed_id(&row, "shop_id")?,
                delivery_task_id: row_typed_id(&row, "delivery_task_id")?,
                caller_actor: row_str(&row, "caller_actor")?,
                callee_role: row_str(&row, "callee_role")?,
                proxy_number_masked: row_str(&row, "proxy_number_masked")?,
                callee_masked_display: row_str(&row, "callee_masked_display")?,
                expires_at_ms: row_i64(&row, "expires_at_ms")?,
                call_count: row_i64(&row, "call_count")?,
            })
        }
        .await;

        let _ = lock.release_lock(&lock_key, &lock_owner).await;
        res
    }
}
