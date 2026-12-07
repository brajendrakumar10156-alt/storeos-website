//! Unified `NotificationModuleService` Facade (Part 1):
//! 4-Switch Authority Policies, Bridges, DLT/WA Templates, Batch Dispatch, Rules & Queue/DLR.

use crate::inputs::{
    RegisterCustomBridgeInput, SetPlatformNotificationPolicyInput, UpdateMerchantPolicyInput,
    UpsertDltOrWaTemplateInput, UpsertNotificationRuleInput, UpsertProviderRouteInput,
};
use crate::models::{
    CustomChannelBridgeDto, DltAndWaTemplateDto, NotificationProviderRouteDto,
    NotificationRuleDto, StoreNotificationPolicyDto,
};
use crate::models_ops::{
    CreateNotificationItemInput, NotificationBatchResult, NotificationEventEnvelope,
    NotificationJobDto,
};
use crate::service_bridges_templates::{
    list_custom_bridges, record_whatsapp_inbound_ping, register_custom_bridge,
    upsert_dlt_or_wa_template,
};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use crate::service_policies::{
    get_policy, set_platform_notification_policy, update_merchant_policy,
};
use crate::service_queue_dlr::{
    drain_due_notification_jobs, ingest_provider_dlr_webhook, list_provider_routes,
    upsert_provider_route,
};
use crate::service_rules::{evaluate_event_and_enqueue, list_notification_rules, upsert_notification_rule};
use serde_json::Value;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::types::{EngineError, RequestContext, SecretString, ShopId};
use storeos_mailbox::NotificationProviderKind;

pub struct NotificationModuleService;

impl NotificationModuleService {
    pub async fn get_policy(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<StoreNotificationPolicyDto, EngineError> {
        get_policy(store_db, ctx, now_ms).await
    }

    pub async fn update_merchant_policy(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateMerchantPolicyInput,
        now_ms: i64,
    ) -> Result<StoreNotificationPolicyDto, EngineError> {
        update_merchant_policy(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn set_platform_policy(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SetPlatformNotificationPolicyInput,
        now_ms: i64,
    ) -> Result<StoreNotificationPolicyDto, EngineError> {
        set_platform_notification_policy(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn register_custom_bridge(
        store_db: &dyn SqlStore,
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        input: RegisterCustomBridgeInput,
        now_ms: i64,
    ) -> Result<CustomChannelBridgeDto, EngineError> {
        register_custom_bridge(store_db, mail_db, sink, ctx, master_seal_key, input, now_ms).await
    }

    pub async fn list_custom_bridges(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<CustomChannelBridgeDto>, EngineError> {
        list_custom_bridges(store_db, ctx).await
    }

    pub async fn upsert_dlt_or_wa_template(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertDltOrWaTemplateInput,
        now_ms: i64,
    ) -> Result<DltAndWaTemplateDto, EngineError> {
        upsert_dlt_or_wa_template(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn record_whatsapp_inbound_ping(
        store_db: &dyn SqlStore,
        shop_id: &ShopId,
        raw_phone: &str,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        record_whatsapp_inbound_ping(store_db, shop_id, raw_phone, now_ms).await
    }

    pub async fn create_notifications(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        items: &[CreateNotificationItemInput],
        now_ms: i64,
    ) -> Result<NotificationBatchResult, EngineError> {
        create_notifications(rt, ctx, items, now_ms).await
    }

    pub async fn upsert_notification_rule(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertNotificationRuleInput,
        now_ms: i64,
    ) -> Result<NotificationRuleDto, EngineError> {
        upsert_notification_rule(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_notification_rules(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<NotificationRuleDto>, EngineError> {
        list_notification_rules(store_db, ctx).await
    }

    pub async fn evaluate_event_and_enqueue(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        env: &NotificationEventEnvelope,
        now_ms: i64,
    ) -> Result<NotificationBatchResult, EngineError> {
        evaluate_event_and_enqueue(rt, ctx, env, now_ms).await
    }

    pub async fn upsert_provider_route(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertProviderRouteInput,
        now_ms: i64,
    ) -> Result<NotificationProviderRouteDto, EngineError> {
        upsert_provider_route(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_provider_routes(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<NotificationProviderRouteDto>, EngineError> {
        list_provider_routes(store_db, ctx).await
    }

    pub async fn drain_due_notification_jobs(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        breaker: Option<&InMemorySemianBreaker>,
        limit: i64,
        now_ms: i64,
    ) -> Result<Vec<NotificationJobDto>, EngineError> {
        drain_due_notification_jobs(rt, ctx, breaker, limit, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_provider_dlr_webhook(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        provider: NotificationProviderKind,
        payload: &Value,
        expected_hmac_secret: Option<&SecretString>,
        signed_bytes_and_hex: Option<(&[u8], &str)>,
        fallback_email: Option<&str>,
        now_ms: i64,
    ) -> Result<Option<NotificationJobDto>, EngineError> {
        ingest_provider_dlr_webhook(
            rt,
            ctx,
            provider,
            payload,
            expected_hmac_secret,
            signed_bytes_and_hex,
            fallback_email,
            now_ms,
        )
        .await
    }
}
