//! Admin Notification Policy, Custom Bridges, DLT/WA Templates, Rules, Routes, Bell & Suppressions (`surface-billing-ops`).

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::exec_json;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use storeos_kernel::types::{Actor, CustomerId, InAppNotificationId, NotificationRuleId, SecretString};
use storeos_mailbox::{MemoryNotificationTransport, PlatformSecretsMap, SuppressionReason};
use storeos_notification::inputs::{
    CreateInAppInput, ListInAppQuery, RegisterCustomBridgeInput, UpdateMerchantPolicyInput,
    UpsertDltOrWaTemplateInput, UpsertNotificationRuleInput, UpsertPreferenceInput,
    UpsertProviderRouteInput,
};
use storeos_notification::models::{
    BridgePresetKind, OrchestratorChannel, RuleAudienceType, TemplateApprovalStatus,
};
use storeos_notification::service::NotificationModuleService;
use storeos_notification::service_dispatch::NotificationRuntimeContext;
use storeos_notification::service_preferences::RecordPhoneSuppressionInput;

const BRIDGE_REDACT: &[&str] = &["auth_secret_sealed", "auth_token", "sealed_secret"];

pub fn admin_comms_router() -> Router<AppState> {
    Router::new()
        .route("/admin/notifications/policy", get(get_policy_h).put(update_policy_h))
        .route("/admin/notifications/bridges", get(list_bridges_h).post(register_bridge_h))
        .route("/admin/notifications/dlt-templates", post(upsert_dlt_tpl_h))
        .route("/admin/notifications/rules", get(list_rules_h).post(upsert_rule_h))
        .route("/admin/notifications/routes", get(list_routes_h).post(upsert_route_h))
        .route("/admin/notifications/bell", get(list_bell_h).post(create_bell_h))
        .route("/admin/notifications/bell/{id}/read", post(mark_bell_read_h))
        .route("/admin/notifications/bell/{id}", delete(dismiss_bell_h))
        .route("/admin/notifications/preferences", post(upsert_pref_h))
        .route("/admin/notifications/suppressions", get(list_suppressions_h).post(record_suppression_h))
        .route("/admin/notifications/drain", post(drain_jobs_h))
}

#[derive(Debug, Deserialize)]
struct RegisterBridgeReq {
    name: String, preset_kind: BridgePresetKind, channel: OrchestratorChannel, endpoint_url: String,
    auth_token: String, #[serde(default)] auth_header_name: Option<String>,
    #[serde(default)] hmac_header_name: Option<String>, #[serde(default)] body_auth_token_field: Option<String>,
    #[serde(default)] custom_headers: Vec<(String, String)>, #[serde(default)] payload_template: Option<String>,
    #[serde(default)] dlt_pe_id: Option<String>, #[serde(default)] dlt_sender_id: Option<String>,
    #[serde(default)] dlt_template_id: Option<String>, #[serde(default = "def_true")] is_enabled: bool,
}
fn def_true() -> bool { true }

#[derive(Debug, Deserialize)]
struct UpsertRuleReq {
    #[serde(default)] rule_id: Option<NotificationRuleId>, name: String, event_glob: String,
    #[serde(default)] is_credential_safe: bool, #[serde(default)] sort_order: i64,
    #[serde(default)] stop_processing: bool, #[serde(default = "def_true")] is_enabled: bool,
    #[serde(default)] pre_condition_json: Option<String>, #[serde(default)] post_condition_json: Option<String>,
    audience_type: RuleAudienceType, #[serde(default)] audience_role_key: Option<String>,
    channel_cascade: Vec<OrchestratorChannel>, template_key: String, #[serde(default)] topic_key: Option<String>,
    #[serde(default)] delay_secs: i64, #[serde(default)] cooldown_secs: i64, #[serde(default)] order_group_dedup: bool,
}

#[derive(Debug, Deserialize)]
struct CreateBellReq {
    #[serde(default = "def_admin")] surface: String, #[serde(default)] recipient_user_id: Option<String>,
    #[serde(default)] recipient_seller_id: Option<String>, #[serde(default)] recipient_customer_id: Option<CustomerId>,
    category: String, title: String, body: String, #[serde(default)] action_url: Option<String>,
    #[serde(default)] required_privileges: Vec<String>, #[serde(default)] admin_only: bool,
    #[serde(default)] failure_group_key: Option<String>,
}
fn def_admin() -> String { "ADMIN".to_string() }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct BellListQ { surface: Option<String>, cursor_created_at_ms: Option<i64>, cursor_id: Option<InAppNotificationId>, limit: Option<i64> }

#[derive(Debug, Deserialize)]
struct UpsertPrefReq {
    #[serde(default)] customer_id: Option<CustomerId>, channel: OrchestratorChannel,
    target_recipient: String, topic_key: String, opted_in: bool,
    #[serde(default)] locale_code: Option<String>, #[serde(default)] timezone: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PhoneSuppressReq { raw_phone: String, reason: SuppressionReason, source_provider: String, #[serde(default)] detail: Option<String> }

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DrainReq { limit: Option<i64> }

#[derive(Debug, Deserialize)]
struct UpsertDltTplReq {
    template_key: String, #[serde(default)] locale_code: Option<String>, channel: OrchestratorChannel,
    #[serde(default)] pe_id: Option<String>, #[serde(default)] telemarketer_id: Option<String>,
    #[serde(default)] sender_id: Option<String>, #[serde(default)] dlt_template_id: Option<String>,
    #[serde(default)] dlt_category: Option<String>, body_text: String, #[serde(default)] wa_template_name: Option<String>,
    #[serde(default)] wa_category: Option<String>, approval_status: TemplateApprovalStatus,
    #[serde(default)] variables_sample: Map<String, Value>,
}

fn caller_bell_perms(actor: &Actor) -> (Vec<String>, bool) {
    match actor {
        Actor::MerchantMember { is_owner, permissions, .. } => (permissions.clone(), *is_owner),
        Actor::PlatformAdmin { .. } => (vec![], true),
        _ => (vec![], false),
    }
}

async fn get_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::get_policy(env.store(), &admin.ctx, env.now_ms()).await?, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MerchantPolicyReq {
    email_delivery_mode: Option<storeos_notification::models::EmailDeliveryMode>,
    byo_sms_enabled: Option<bool>, byo_whatsapp_enabled: Option<bool>, india_dlt_enabled: Option<bool>,
    dlt_principal_entity_id: Option<String>, meta_whatsapp_24h_enforced: Option<bool>,
    quiet_hours_enabled: Option<bool>, quiet_hours_start_min: Option<i64>, quiet_hours_end_min: Option<i64>,
    store_timezone: Option<String>, multiseller_dedup_enabled: Option<bool>, admin_failure_bell_enabled: Option<bool>,
    attempt_platform_otp_enabled: Option<bool>, attempt_store_email_sending_enabled: Option<bool>,
    attempt_branded_sender_enabled: Option<bool>, attempt_allow_platform_email_fallback: Option<bool>,
}

async fn update_policy_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<MerchantPolicyReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpdateMerchantPolicyInput {
            email_delivery_mode: req.email_delivery_mode, byo_sms_enabled: req.byo_sms_enabled,
            byo_whatsapp_enabled: req.byo_whatsapp_enabled, india_dlt_enabled: req.india_dlt_enabled,
            dlt_principal_entity_id: req.dlt_principal_entity_id, meta_whatsapp_24h_enforced: req.meta_whatsapp_24h_enforced,
            quiet_hours_enabled: req.quiet_hours_enabled, quiet_hours_start_min: req.quiet_hours_start_min,
            quiet_hours_end_min: req.quiet_hours_end_min, store_timezone: req.store_timezone,
            multiseller_dedup_enabled: req.multiseller_dedup_enabled, admin_failure_bell_enabled: req.admin_failure_bell_enabled,
            attempt_platform_otp_enabled: req.attempt_platform_otp_enabled,
            attempt_store_email_sending_enabled: req.attempt_store_email_sending_enabled,
            attempt_branded_sender_enabled: req.attempt_branded_sender_enabled,
            attempt_allow_platform_email_fallback: req.attempt_allow_platform_email_fallback,
        };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::update_merchant_policy(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_bridges_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::list_custom_bridges(env.store(), &admin.ctx).await?, BRIDGE_REDACT)
    })).await
}

async fn register_bridge_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<RegisterBridgeReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = RegisterCustomBridgeInput {
            name: req.name, preset_kind: req.preset_kind, channel: req.channel, endpoint_url: req.endpoint_url,
            auth_token: SecretString::new(req.auth_token), auth_header_name: req.auth_header_name,
            hmac_header_name: req.hmac_header_name, body_auth_token_field: req.body_auth_token_field,
            custom_headers: req.custom_headers, payload_template: req.payload_template,
            dlt_pe_id: req.dlt_pe_id, dlt_sender_id: req.dlt_sender_id, dlt_template_id: req.dlt_template_id, is_enabled: req.is_enabled,
        };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::register_custom_bridge(env.store(), env.mail(), &env.event_sink, &admin.ctx, &env.webhook_secret, inp, env.now_ms()).await?, BRIDGE_REDACT)
    })).await
}

async fn upsert_dlt_tpl_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertDltTplReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertDltOrWaTemplateInput {
            template_key: req.template_key, locale_code: req.locale_code, channel: req.channel,
            pe_id: req.pe_id, telemarketer_id: req.telemarketer_id, sender_id: req.sender_id,
            dlt_template_id: req.dlt_template_id, dlt_category: req.dlt_category, body_text: req.body_text,
            wa_template_name: req.wa_template_name, wa_category: req.wa_category, approval_status: req.approval_status, variables_sample: req.variables_sample,
        };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::upsert_dlt_or_wa_template(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_rules_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::list_notification_rules(env.store(), &admin.ctx).await?, &[])
    })).await
}

async fn upsert_rule_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertRuleReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertNotificationRuleInput {
            rule_id: req.rule_id, name: req.name, event_glob: req.event_glob, is_credential_safe: req.is_credential_safe,
            sort_order: req.sort_order, stop_processing: req.stop_processing, is_enabled: req.is_enabled,
            pre_condition_json: req.pre_condition_json, post_condition_json: req.post_condition_json,
            audience_type: req.audience_type, audience_role_key: req.audience_role_key,
            channel_cascade: req.channel_cascade, template_key: req.template_key, topic_key: req.topic_key,
            delay_secs: req.delay_secs, cooldown_secs: req.cooldown_secs, order_group_dedup: req.order_group_dedup,
        };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::upsert_notification_rule(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_routes_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::list_provider_routes(env.store(), &admin.ctx).await?, &[])
    })).await
}

async fn upsert_route_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertProviderRouteInput>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::upsert_provider_route(env.store(), &env.event_sink, &admin.ctx, req, env.now_ms()).await?, &[])
    })).await
}

async fn list_bell_h(State(s): State<AppState>, admin: MerchantAdminCtx, Query(q): Query<BellListQ>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let (privs, is_admin) = caller_bell_perms(&admin.ctx.actor);
        let lq = ListInAppQuery { surface: q.surface.unwrap_or_else(def_admin), cursor_created_at_ms: q.cursor_created_at_ms, cursor_id: q.cursor_id, limit: q.limit.unwrap_or(20) };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::list_in_app_notifications(env.store(), &admin.ctx, lq, &privs, is_admin, None).await?, &[])
    })).await
}

async fn create_bell_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<CreateBellReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::CREATED, move |env| Box::pin(async move {
        let inp = CreateInAppInput {
            surface: req.surface, recipient_user_id: req.recipient_user_id, recipient_seller_id: req.recipient_seller_id,
            recipient_customer_id: req.recipient_customer_id, category: req.category, title: req.title, body: req.body,
            action_url: req.action_url, required_privileges: req.required_privileges, admin_only: req.admin_only, failure_group_key: req.failure_group_key,
        };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::create_in_app_notification(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn mark_bell_read_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let nid = InAppNotificationId::parse(&id)?;
        let (privs, is_admin) = caller_bell_perms(&admin.ctx.actor);
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::mark_in_app_read(env.store(), &env.event_sink, &admin.ctx, &nid, &privs, is_admin, env.now_ms()).await?, &[])
    })).await
}

async fn dismiss_bell_h(State(s): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let nid = InAppNotificationId::parse(&id)?;
        let (privs, is_admin) = caller_bell_perms(&admin.ctx.actor);
        NotificationModuleService::dismiss_in_app(env.store(), &env.event_sink, &admin.ctx, &nid, &privs, is_admin, env.now_ms()).await?;
        Ok(json!({ "dismissed": true, "id": nid }))
    })).await
}

async fn upsert_pref_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<UpsertPrefReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = UpsertPreferenceInput { customer_id: req.customer_id, channel: req.channel, target_recipient: req.target_recipient, topic_key: req.topic_key, opted_in: req.opted_in, locale_code: req.locale_code, timezone: req.timezone };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::upsert_preference(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn list_suppressions_h(State(s): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::list_phone_suppressions(env.store(), &admin.ctx).await?, &[])
    })).await
}

async fn record_suppression_h(State(s): State<AppState>, admin: MerchantAdminCtx, Json(req): Json<PhoneSuppressReq>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let inp = RecordPhoneSuppressionInput { raw_phone: &req.raw_phone, reason: req.reason, source_provider: &req.source_provider, detail: req.detail.as_deref() };
        to_filtered_api_value(&admin.ctx, &NotificationModuleService::record_phone_suppression(env.store(), &env.event_sink, &admin.ctx, inp, env.now_ms()).await?, &[])
    })).await
}

async fn drain_jobs_h(State(s): State<AppState>, admin: MerchantAdminCtx, body: Option<Json<DrainReq>>) -> Response {
    exec_json(&s, admin.edge.request_id, StatusCode::OK, move |env| Box::pin(async move {
        let limit = body.and_then(|b| b.0.limit).unwrap_or(20).clamp(1, 100);
        let transport = MemoryNotificationTransport::default();
        let secrets = PlatformSecretsMap::default();
        let rt = NotificationRuntimeContext { store_db: env.store(), mail_db: env.mail(), sink: &env.event_sink, transport: &transport, platform_secrets: &secrets, master_seal_key: &env.webhook_secret, ip_bucket: None };
        let drained = NotificationModuleService::drain_due_notification_jobs(&rt, &admin.ctx, None, limit, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &drained, &[])
    })).await
}
