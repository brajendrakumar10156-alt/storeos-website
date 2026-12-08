//! Admin Mailbox Policy, Domains, Providers, Templates, Aliases, CRM Threads & Webhooks (`surface-billing-ops`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_kernel::types::{
    MailDomainConfigId, MailThreadId, NotificationProviderId, SecretString,
};
use storeos_mailbox::inputs::{
    AddSuppressionInput, ConfigureForwardingInput, ConfirmDomainVerificationInput,
    RegisterMailDomainInput, RegisterWebhookInput, ReplyThreadInput, UpdateThreadStatusInput,
    UpsertMailAliasInput, UpsertProviderConfigInput, UpsertTemplateInput,
};
use storeos_mailbox::{
    MailboxService, MailMxMode, MailThreadStatus, MemoryMailBlobStore, MemoryNotificationTransport,
    NotificationChannel, NotificationProviderKind, SuppressionReason,
};

const MAIL_REDACT: &[&str] = &[
    "api_secret", "sealed_credentials", "signing_secret", "sealed_secret", "secret_enc",
    "smtp_pass", "dkim_private_key",
];

pub fn admin_comms_mail_router() -> Router<AppState> {
    Router::new()
        .route("/admin/mailbox/policy", get(get_mail_policy_h))
        .route("/admin/mailbox/forwarding", axum::routing::put(configure_forwarding_h))
        .route("/admin/mailbox/domains", get(list_domains_h).post(register_domain_h))
        .route("/admin/mailbox/domains/{id}/verify", post(verify_domain_h))
        .route("/admin/mailbox/providers", get(list_providers_h).post(upsert_provider_h))
        .route("/admin/mailbox/templates", post(upsert_template_h))
        .route("/admin/mailbox/suppressions", get(list_suppressions_h).post(add_suppression_h))
        .route("/admin/mailbox/aliases", get(list_aliases_h).post(upsert_alias_h))
        .route("/admin/mailbox/threads", get(list_threads_h))
        .route("/admin/mailbox/threads/{id}/messages", get(get_thread_msgs_h))
        .route("/admin/mailbox/threads/{id}/status", post(update_thread_status_h))
        .route("/admin/mailbox/threads/{id}/reply", post(reply_thread_h))
        .route("/admin/mailbox/webhooks", get(list_webhooks_h).post(register_webhook_h))
        .route("/admin/mailbox/archive-closed", post(archive_closed_h))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct VerifyDomainReq {
    verify_website: Option<bool>, verify_email: Option<bool>,
    external_domain_id: Option<String>, dkim_value_override: Option<String>,
    observed_txt_records: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertProviderReq {
    provider: NotificationProviderKind, channel: NotificationChannel, is_byo: bool,
    is_platform_lane: bool, is_enabled: bool, #[serde(default)] from_email: Option<String>,
    #[serde(default)] from_name: Option<String>, #[serde(default)] region_or_endpoint: Option<String>,
    #[serde(default)] api_secret: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ThreadListQ { status: Option<MailThreadStatus>, limit: Option<i64> }

#[derive(Debug, Deserialize)]
struct ThreadStatusReq { status: MailThreadStatus, #[serde(default)] assigned_staff_id: Option<String> }

#[derive(Debug, Deserialize)]
struct ReplyThreadReq {
    from_alias_email: String, body_text: String, #[serde(default)] body_html: Option<String>,
    #[serde(default)] attachment_keys: Vec<String>, #[serde(default)] use_byo_provider: bool,
    #[serde(default)] provider_id: Option<NotificationProviderId>, #[serde(default)] reply_bridge_domain: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RegisterWebhookReq { target_url: String, event_globs: Vec<String>, signing_secret: String, #[serde(default = "def_true")] is_enabled: bool }
fn def_true() -> bool { true }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ArchiveClosedReq { older_than_ms: Option<i64>, cutoff_days: Option<i64> }

async fn get_mail_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::get_mail_policy(env.mail(), &admin.ctx, env.now_ms()).await?, &[])
    })).await
}

async fn configure_forwarding_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<ConfigureForwardingInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::configure_forwarding(env.mail(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?, &[])
    })).await
}

async fn list_domains_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_domains(env.mail(), &admin.ctx).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct RegisterDomainReq {
    host: String, email_provider: NotificationProviderKind, mx_mode: MailMxMode,
    #[serde(default)] default_from_email: Option<String>, #[serde(default)] reply_to_email: Option<String>,
}

async fn register_domain_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<RegisterDomainReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = RegisterMailDomainInput { host: req.host, email_provider: req.email_provider, mx_mode: req.mx_mode, default_from_email: req.default_from_email, reply_to_email: req.reply_to_email };
        to_filtered_api_value(&admin.ctx, &MailboxService::register_domain(env.mail(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn verify_domain_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, body: Option<Json<VerifyDomainReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let domain_id = MailDomainConfigId::parse(&id)?;
        let req = body.map(|b| b.0).unwrap_or_default();
        let inp = ConfirmDomainVerificationInput {
            domain_id, verify_website: req.verify_website.unwrap_or(true), verify_email: req.verify_email.unwrap_or(false),
            external_domain_id: req.external_domain_id, dkim_value_override: req.dkim_value_override, observed_txt_records: req.observed_txt_records,
        };
        to_filtered_api_value(&admin.ctx, &MailboxService::confirm_domain_verification(env.mail(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_providers_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_provider_configs(env.mail(), &admin.ctx).await?, MAIL_REDACT)
    })).await
}

async fn upsert_provider_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertProviderReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertProviderConfigInput {
            provider: req.provider, channel: req.channel, is_byo: req.is_byo, is_platform_lane: req.is_platform_lane,
            is_enabled: req.is_enabled, from_email: req.from_email, from_name: req.from_name,
            region_or_endpoint: req.region_or_endpoint, api_secret: req.api_secret.map(SecretString::new),
        };
        to_filtered_api_value(&admin.ctx, &MailboxService::upsert_provider_config(env.mail(), &env.event_sink, &admin.ctx, &env.webhook_secret, inp, env.now_ms()).await?, MAIL_REDACT)
    })).await
}

async fn upsert_template_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertTemplateInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::upsert_template(env.mail(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?, &[])
    })).await
}

async fn list_suppressions_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_suppressions(env.mail(), &admin.ctx).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct AddSuppressionReq { email: String, reason: SuppressionReason, source_provider: String, #[serde(default)] detail: Option<String> }

async fn add_suppression_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<AddSuppressionReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = AddSuppressionInput { email: req.email, reason: req.reason, source_provider: req.source_provider, detail: req.detail };
        to_filtered_api_value(&admin.ctx, &MailboxService::add_suppression(env.mail(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_aliases_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_aliases(env.mail(), &admin.ctx).await?, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct UpsertAliasReq {
    alias_email: String, display_name: String, #[serde(default)] domain_id: Option<MailDomainConfigId>,
    #[serde(default)] forward_to_email: Option<String>, #[serde(default)] auto_reply_text: Option<String>,
    #[serde(default = "def_true")] is_enabled: bool,
}

async fn upsert_alias_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertAliasReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertMailAliasInput { alias_email: req.alias_email, display_name: req.display_name, domain_id: req.domain_id, forward_to_email: req.forward_to_email, auto_reply_text: req.auto_reply_text, is_enabled: req.is_enabled };
        to_filtered_api_value(&admin.ctx, &MailboxService::upsert_alias(env.mail(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_threads_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<ThreadListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_threads(env.mail(), &admin.ctx, q.status, q.limit.unwrap_or(50), env.now_ms()).await?, &[])
    })).await
}

async fn get_thread_msgs_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let tid = MailThreadId::parse(&id)?;
        let vault = MemoryMailBlobStore::default();
        to_filtered_api_value(&admin.ctx, &MailboxService::get_thread_messages_hydrated(env.mail(), &vault, &admin.ctx, &tid, env.now_ms()).await?, &[])
    })).await
}

async fn update_thread_status_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<ThreadStatusReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let thread_id = MailThreadId::parse(&id)?;
        let inp = UpdateThreadStatusInput { thread_id, status: req.status, assigned_staff_id: req.assigned_staff_id };
        to_filtered_api_value(&admin.ctx, &MailboxService::update_thread_status(env.mail(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn reply_thread_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(req): Json<ReplyThreadReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let thread_id = MailThreadId::parse(&id)?;
        let vault = MemoryMailBlobStore::default();
        let transport = MemoryNotificationTransport::default();
        let inp = ReplyThreadInput {
            thread_id, from_alias_email: req.from_alias_email, body_text: req.body_text, body_html: req.body_html,
            attachment_keys: req.attachment_keys, use_byo_provider: req.use_byo_provider, provider_id: req.provider_id, reply_bridge_domain: req.reply_bridge_domain,
        };
        to_filtered_api_value(&admin.ctx, &MailboxService::reply_to_thread(env.mail(), &env.event_sink, &vault, &transport, None, &env.webhook_secret, &env.jwt_secret, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_webhooks_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &MailboxService::list_webhook_endpoints(env.mail(), &admin.ctx).await?, MAIL_REDACT)
    })).await
}

async fn register_webhook_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<RegisterWebhookReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = RegisterWebhookInput { target_url: req.target_url, event_globs: req.event_globs, signing_secret: SecretString::new(req.signing_secret), is_enabled: req.is_enabled };
        to_filtered_api_value(&admin.ctx, &MailboxService::register_webhook_endpoint(env.mail(), &env.event_sink, &admin.ctx, &env.webhook_secret, inp, env.now_ms()).await?, MAIL_REDACT)
    })).await
}

async fn archive_closed_h(State(s): State<AppState>, admin: MerchantAdminCtx, body: Option<Json<ArchiveClosedReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let req = body.map(|b| b.0).unwrap_or_default();
        let older_than_ms = req.older_than_ms.unwrap_or_else(|| env.now_ms() - req.cutoff_days.unwrap_or(30) * 86_400_000);
        let archived = MailboxService::archive_closed_threads_to_b2(env.mail(), &env.event_sink, &MemoryMailBlobStore::default(), &admin.ctx, older_than_ms, env.now_ms()).await?;
        Ok(json!({ "archived": archived }))
    })).await
}
