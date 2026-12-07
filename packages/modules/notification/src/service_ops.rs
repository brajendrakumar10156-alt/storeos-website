//! Unified `NotificationModuleService` Facade (Part 2):
//! Preferences, RFC 8058 Unsubscribe, In-App Bell Feed, Admin Digests, Relay & Web Push.

use crate::inputs::{
    CreateInAppInput, ListInAppQuery, RegisterPushSubscriptionInput, UpsertDigestScheduleInput,
    UpsertPreferenceInput,
};
use crate::models::OrchestratorChannel;
use crate::models_ops::{
    BellFeedPage, DigestDataProvider, InAppNotificationDto, MessageRelayDto,
    NotificationDigestScheduleDto, NotificationJobDto, NotificationPreferenceDto,
    PhoneSuppressionDto, PushSubscriptionDto,
};
use crate::service::NotificationModuleService;
use crate::service_bell::{
    create_in_app_notification, dismiss_in_app, list_in_app_notifications, mark_in_app_read,
};
use crate::service_digests::{record_digest_user_activity, run_due_digests, upsert_digest_schedule};
use crate::service_dispatch::NotificationRuntimeContext;
use crate::service_preferences::{
    build_list_unsubscribe_headers, handle_rfc8058_unsubscribe, list_phone_suppressions,
    record_phone_suppression, upsert_notification_preference, RecordPhoneSuppressionInput,
};
use crate::service_push::{
    dispatch_web_push_for_subscriber, register_push_subscription, PushDeliveryOutcome,
};
use crate::service_relay::{create_or_get_relay_channel, relay_anonymized_message};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerId, EngineError, InAppNotificationId, MessageRelayId, RequestContext, SecretString,
    ShopId, UserId,
};

impl NotificationModuleService {
    pub async fn upsert_preference(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertPreferenceInput,
        now_ms: i64,
    ) -> Result<NotificationPreferenceDto, EngineError> {
        upsert_notification_preference(store_db, sink, ctx, input, now_ms).await
    }

    pub fn build_list_unsubscribe_headers(
        base_url: &str,
        hmac_secret: &SecretString,
        shop_id: &ShopId,
        recipient: &str,
        channel: OrchestratorChannel,
        topic_key: &str,
        exp_ms: i64,
    ) -> Result<Vec<(String, String)>, EngineError> {
        build_list_unsubscribe_headers(base_url, hmac_secret, shop_id, recipient, channel, topic_key, exp_ms)
    }

    pub async fn handle_rfc8058_unsubscribe(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        hmac_secret: &SecretString,
        http_method: &str,
        token: &str,
        now_ms: i64,
    ) -> Result<NotificationPreferenceDto, EngineError> {
        handle_rfc8058_unsubscribe(store_db, sink, ctx, hmac_secret, http_method, token, now_ms).await
    }

    pub async fn record_phone_suppression(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordPhoneSuppressionInput<'_>,
        now_ms: i64,
    ) -> Result<PhoneSuppressionDto, EngineError> {
        record_phone_suppression(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_phone_suppressions(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<PhoneSuppressionDto>, EngineError> {
        list_phone_suppressions(store_db, ctx).await
    }

    pub async fn create_in_app_notification(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateInAppInput,
        now_ms: i64,
    ) -> Result<InAppNotificationDto, EngineError> {
        create_in_app_notification(store_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_in_app_notifications(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
        query: ListInAppQuery,
        caller_privileges: &[String],
        caller_is_admin: bool,
        caller_seller_id: Option<&str>,
    ) -> Result<BellFeedPage, EngineError> {
        list_in_app_notifications(store_db, ctx, query, caller_privileges, caller_is_admin, caller_seller_id).await
    }

    pub async fn mark_in_app_read(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InAppNotificationId,
        caller_privileges: &[String],
        caller_is_admin: bool,
        now_ms: i64,
    ) -> Result<InAppNotificationDto, EngineError> {
        mark_in_app_read(store_db, sink, ctx, id, caller_privileges, caller_is_admin, now_ms).await
    }

    pub async fn dismiss_in_app(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &InAppNotificationId,
        caller_privileges: &[String],
        caller_is_admin: bool,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        dismiss_in_app(store_db, sink, ctx, id, caller_privileges, caller_is_admin, now_ms).await
    }

    pub async fn upsert_digest_schedule(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        input: UpsertDigestScheduleInput,
        now_ms: i64,
    ) -> Result<NotificationDigestScheduleDto, EngineError> {
        upsert_digest_schedule(store_db, sink, ctx, master_seal_key, input, now_ms).await
    }

    pub async fn record_digest_user_activity(
        store_db: &dyn SqlStore,
        ctx: &RequestContext,
        user_id: &UserId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        record_digest_user_activity(store_db, ctx, user_id, now_ms).await
    }

    pub async fn run_due_digests(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        data_provider: &dyn DigestDataProvider,
        inactivity_cutoff_ms: i64,
        now_ms: i64,
    ) -> Result<Vec<NotificationJobDto>, EngineError> {
        run_due_digests(rt, ctx, data_provider, inactivity_cutoff_ms, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_or_get_relay_channel(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        order_id: &str,
        seller_id: &str,
        customer_id: CustomerId,
        buyer_email: &str,
        seller_email: &str,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<MessageRelayDto, EngineError> {
        create_or_get_relay_channel(
            store_db, sink, ctx, master_seal_key, order_id, seller_id, customer_id, buyer_email,
            seller_email, ttl_ms, now_ms,
        )
        .await
    }

    pub async fn relay_anonymized_message(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        relay_id: &MessageRelayId,
        sender_role: &str,
        subject: &str,
        body_text: &str,
        now_ms: i64,
    ) -> Result<Option<NotificationJobDto>, EngineError> {
        relay_anonymized_message(rt, ctx, relay_id, sender_role, subject, body_text, now_ms).await
    }

    pub async fn register_push_subscription(
        store_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        input: RegisterPushSubscriptionInput,
        now_ms: i64,
    ) -> Result<PushSubscriptionDto, EngineError> {
        register_push_subscription(store_db, sink, ctx, master_seal_key, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_web_push_for_subscriber(
        rt: &NotificationRuntimeContext<'_>,
        ctx: &RequestContext,
        subscriber_type: &str,
        subscriber_id: &str,
        vapid_subject: &str,
        vapid_private_key: &SecretString,
        title: &str,
        body: &str,
        now_ms: i64,
    ) -> Result<Vec<PushDeliveryOutcome>, EngineError> {
        dispatch_web_push_for_subscriber(
            rt, ctx, subscriber_type, subscriber_id, vapid_subject, vapid_private_key, title, body,
            now_ms,
        )
        .await
    }
}
