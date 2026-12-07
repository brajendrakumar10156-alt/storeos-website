//! Unified `MailboxService` facade operating strictly on an isolated `mail_db: &dyn SqlStore`
//! (`MAIL_POOL_*` / `MailDO` SQLite) and Private Mail B2 Vault (`MailBlobStore`) — NEVER shared with commerce `store_db`.

use crate::aliases_service::{list_aliases, upsert_alias};
use crate::blob_vault::MailBlobStore;
use crate::dispatch_helpers::list_notifications;
use crate::dispatch_service::dispatch_notification;
use crate::domains_service::{confirm_domain_verification, list_domains, register_domain};
use crate::exports::{export_notifications_xlsx, export_threads_xlsx};
use crate::inbox_bridge::{
    archive_closed_threads_to_b2, compute_reply_bridge_address, get_thread_messages_hydrated,
    list_threads, update_thread_status, verify_reply_bridge_address,
};
use crate::inbox_reply::reply_to_thread;
use crate::inbox_service::ingest_inbound_email;
use crate::providers_config_service::{
    add_suppression, list_provider_configs, list_suppressions, upsert_provider_config,
    upsert_template,
};
use crate::inputs::{
    AddSuppressionInput, ConfigureForwardingInput, ConfirmDomainVerificationInput,
    DispatchTransactionalInput, GrantInboxCreditsInput, IngestInboundEmailInput,
    RecordWebhookAttemptInput, RegisterMailDomainInput, RegisterWebhookInput, ReplyThreadInput,
    SetPlatformInboxPolicyInput, UpdateThreadStatusInput, UpsertMailAliasInput,
    UpsertProviderConfigInput, UpsertTemplateInput,
};
use crate::models::{
    EmailSuppressionDto, HydratedMailMessageDto, IngestOutcome, MailAliasDto, MailDomainConfigDto,
    MailThreadDto, MailThreadStatus, NotificationProviderConfigDto, NotificationProviderKind,
    NotificationRecordDto, NotificationTemplateDto, StoreMailPolicyDto, WebhookDeliveryDto,
    WebhookEndpointDto,
};
use crate::policy_service::{
    configure_forwarding, get_mail_policy, grant_inbox_credits, set_platform_inbox_policy,
};
use crate::providers::traits::NotificationHttpTransport;
use crate::providers::WebhookBounceFeedback;
use crate::webhooks_service::{
    list_webhook_endpoints, process_provider_feedback_webhook, queue_webhook_delivery,
    record_webhook_attempt, register_webhook_endpoint,
};
use serde_json::{Map, Value};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, MailThreadId, RequestContext, SecretString, ShopId};

pub struct MailboxService;

impl MailboxService {
    pub async fn get_mail_policy(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<StoreMailPolicyDto, EngineError> {
        get_mail_policy(mail_db, ctx, now_ms).await
    }

    pub async fn set_platform_inbox_policy(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SetPlatformInboxPolicyInput,
        now_ms: i64,
    ) -> Result<StoreMailPolicyDto, EngineError> {
        set_platform_inbox_policy(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn grant_inbox_credits(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: GrantInboxCreditsInput,
        now_ms: i64,
    ) -> Result<StoreMailPolicyDto, EngineError> {
        grant_inbox_credits(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn configure_forwarding(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ConfigureForwardingInput,
        now_ms: i64,
    ) -> Result<StoreMailPolicyDto, EngineError> {
        configure_forwarding(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn register_domain(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RegisterMailDomainInput,
        now_ms: i64,
    ) -> Result<MailDomainConfigDto, EngineError> {
        register_domain(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn confirm_domain_verification(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ConfirmDomainVerificationInput,
        now_ms: i64,
    ) -> Result<MailDomainConfigDto, EngineError> {
        confirm_domain_verification(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_domains(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<MailDomainConfigDto>, EngineError> {
        list_domains(mail_db, ctx).await
    }

    pub async fn upsert_provider_config(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        input: UpsertProviderConfigInput,
        now_ms: i64,
    ) -> Result<NotificationProviderConfigDto, EngineError> {
        upsert_provider_config(mail_db, sink, ctx, master_seal_key, input, now_ms).await
    }

    pub async fn list_provider_configs(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<NotificationProviderConfigDto>, EngineError> {
        list_provider_configs(mail_db, ctx).await
    }

    pub async fn upsert_template(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertTemplateInput,
        now_ms: i64,
    ) -> Result<NotificationTemplateDto, EngineError> {
        upsert_template(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn add_suppression(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddSuppressionInput,
        now_ms: i64,
    ) -> Result<EmailSuppressionDto, EngineError> {
        add_suppression(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_suppressions(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<EmailSuppressionDto>, EngineError> {
        list_suppressions(mail_db, ctx).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_notification(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        transport: &dyn NotificationHttpTransport,
        platform_default_secret: Option<&SecretString>,
        master_seal_key: &SecretString,
        input: DispatchTransactionalInput,
        now_ms: i64,
    ) -> Result<NotificationRecordDto, EngineError> {
        dispatch_notification(
            mail_db,
            sink,
            ctx,
            transport,
            platform_default_secret,
            master_seal_key,
            input,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_orchestrated_notification(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        transport: &dyn NotificationHttpTransport,
        platform_secrets: &crate::providers::PlatformSecretsMap,
        master_seal_key: &SecretString,
        input: crate::inputs::DispatchOrchestratedInput,
        now_ms: i64,
    ) -> Result<NotificationRecordDto, EngineError> {
        crate::dispatch_service::dispatch_orchestrated_notification(
            mail_db,
            sink,
            ctx,
            transport,
            platform_secrets,
            master_seal_key,
            input,
            now_ms,
        )
        .await
    }

    pub async fn list_notifications(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
        limit: i64,
    ) -> Result<Vec<NotificationRecordDto>, EngineError> {
        list_notifications(mail_db, ctx, limit).await
    }

    pub async fn upsert_alias(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertMailAliasInput,
        now_ms: i64,
    ) -> Result<MailAliasDto, EngineError> {
        upsert_alias(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn list_aliases(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<MailAliasDto>, EngineError> {
        list_aliases(mail_db, ctx).await
    }

    pub async fn ingest_inbound_email(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        vault: &dyn MailBlobStore,
        ctx: &RequestContext,
        input: IngestInboundEmailInput,
        now_ms: i64,
    ) -> Result<IngestOutcome, EngineError> {
        ingest_inbound_email(mail_db, sink, vault, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn reply_to_thread(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        vault: &dyn MailBlobStore,
        transport: &dyn NotificationHttpTransport,
        platform_default_secret: Option<&SecretString>,
        master_seal_key: &SecretString,
        bridge_secret: &SecretString,
        ctx: &RequestContext,
        input: ReplyThreadInput,
        now_ms: i64,
    ) -> Result<IngestOutcome, EngineError> {
        reply_to_thread(
            mail_db,
            sink,
            vault,
            transport,
            platform_default_secret,
            master_seal_key,
            bridge_secret,
            ctx,
            input,
            now_ms,
        )
        .await
    }

    pub fn compute_reply_bridge_address(
        bridge_secret: &SecretString,
        shop_id: &ShopId,
        thread_id: &MailThreadId,
        bridge_domain: &str,
    ) -> Result<String, EngineError> {
        compute_reply_bridge_address(bridge_secret, shop_id, thread_id, bridge_domain)
    }

    pub fn verify_reply_bridge_address(
        bridge_secret: &SecretString,
        shop_id: &ShopId,
        to_addr: &str,
    ) -> Result<MailThreadId, EngineError> {
        verify_reply_bridge_address(bridge_secret, shop_id, to_addr)
    }

    pub async fn list_threads(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
        status_filter: Option<MailThreadStatus>,
        limit: i64,
        now_ms: i64,
    ) -> Result<Vec<MailThreadDto>, EngineError> {
        list_threads(mail_db, ctx, status_filter, limit, now_ms).await
    }

    pub async fn get_thread_messages_hydrated(
        mail_db: &dyn SqlStore,
        vault: &dyn MailBlobStore,
        ctx: &RequestContext,
        thread_id: &MailThreadId,
        now_ms: i64,
    ) -> Result<Vec<HydratedMailMessageDto>, EngineError> {
        get_thread_messages_hydrated(mail_db, vault, ctx, thread_id, now_ms).await
    }

    pub async fn update_thread_status(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateThreadStatusInput,
        now_ms: i64,
    ) -> Result<MailThreadDto, EngineError> {
        update_thread_status(mail_db, sink, ctx, input, now_ms).await
    }

    pub async fn archive_closed_threads_to_b2(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        vault: &dyn MailBlobStore,
        ctx: &RequestContext,
        older_than_ms: i64,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        archive_closed_threads_to_b2(mail_db, sink, vault, ctx, older_than_ms, now_ms).await
    }

    pub async fn register_webhook_endpoint(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        input: RegisterWebhookInput,
        now_ms: i64,
    ) -> Result<WebhookEndpointDto, EngineError> {
        register_webhook_endpoint(mail_db, sink, ctx, master_seal_key, input, now_ms).await
    }

    pub async fn list_webhook_endpoints(
        mail_db: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<WebhookEndpointDto>, EngineError> {
        list_webhook_endpoints(mail_db, ctx).await
    }

    pub async fn queue_webhook_delivery(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_seal_key: &SecretString,
        event_name: &str,
        payload: Map<String, Value>,
        now_ms: i64,
    ) -> Result<Vec<WebhookDeliveryDto>, EngineError> {
        queue_webhook_delivery(
            mail_db,
            sink,
            ctx,
            master_seal_key,
            event_name,
            payload,
            now_ms,
        )
        .await
    }

    pub async fn record_webhook_attempt(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordWebhookAttemptInput,
        now_ms: i64,
    ) -> Result<WebhookDeliveryDto, EngineError> {
        record_webhook_attempt(mail_db, sink, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_provider_feedback_webhook(
        mail_db: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        provider: NotificationProviderKind,
        payload: &Value,
        expected_hmac_secret: Option<&SecretString>,
        signed_bytes_and_hex: Option<(&[u8], &str)>,
        now_ms: i64,
    ) -> Result<WebhookBounceFeedback, EngineError> {
        process_provider_feedback_webhook(
            mail_db,
            sink,
            ctx,
            provider,
            payload,
            expected_hmac_secret,
            signed_bytes_and_hex,
            now_ms,
        )
        .await
    }

    pub fn export_notifications_xlsx(
        ctx: &RequestContext,
        records: &[NotificationRecordDto],
    ) -> Result<Vec<u8>, EngineError> {
        export_notifications_xlsx(ctx, records)
    }

    pub fn export_threads_xlsx(
        ctx: &RequestContext,
        threads: &[MailThreadDto],
    ) -> Result<Vec<u8>, EngineError> {
        export_threads_xlsx(ctx, threads)
    }
}
