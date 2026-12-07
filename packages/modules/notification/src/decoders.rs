//! Row decoders (Part 1: policies, provider routes, custom bridges, templates, rules).

use crate::models::{
    CustomChannelBridgeDto, DltAndWaTemplateDto, NotificationProviderRouteDto, NotificationRuleDto,
    OrchestratorChannel, StoreNotificationPolicyDto,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::EngineError;
use storeos_mailbox::NotificationProviderKind;
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_str, row_typed_id,
};

fn parse_enum<E: FromStr>(raw: &str, col: &str) -> Result<E, EngineError> {
    E::from_str(raw.trim()).map_err(|_| {
        EngineError::Permanent(format!("Corrupted enum value '{raw}' in column '{col}'"))
    })
}

pub fn decode_policy_row(row: &Map<String, Value>) -> Result<StoreNotificationPolicyDto, EngineError> {
    let prio_raw = row_str(row, "platform_email_priority_json")?;
    let prio_strs: Vec<String> = serde_json::from_str(&prio_raw)
        .map_err(|e| EngineError::Permanent(format!("Invalid priority JSON: {e}")))?;
    let mut prio = Vec::with_capacity(prio_strs.len());
    for s in prio_strs {
        prio.push(NotificationProviderKind::parse(&s)?);
    }

    Ok(StoreNotificationPolicyDto {
        shop_id: row_typed_id(row, "shop_id")?,
        platform_otp_enabled: row_bool(row, "platform_otp_enabled")?,
        store_email_sending_enabled: row_bool(row, "store_email_sending_enabled")?,
        branded_sender_enabled: row_bool(row, "branded_sender_enabled")?,
        allow_platform_email_fallback: row_bool(row, "allow_platform_email_fallback")?,
        email_delivery_mode: parse_enum(&row_str(row, "email_delivery_mode")?, "email_delivery_mode")?,
        platform_otp_daily_cap: row_i64(row, "platform_otp_daily_cap")?,
        otp_per_recipient_daily_limit: row_i64(row, "otp_per_recipient_daily_limit")?,
        otp_per_ip_10m_limit: row_i64(row, "otp_per_ip_10m_limit")?,
        platform_email_priority: prio,
        high_bounce_pause_threshold_bps: row_i64(row, "high_bounce_pause_threshold_bps")?,
        byo_sms_enabled: row_bool(row, "byo_sms_enabled")?,
        byo_whatsapp_enabled: row_bool(row, "byo_whatsapp_enabled")?,
        india_dlt_enabled: row_bool(row, "india_dlt_enabled")?,
        dlt_principal_entity_id: row_opt_str(row, "dlt_principal_entity_id"),
        meta_whatsapp_24h_enforced: row_bool(row, "meta_whatsapp_24h_enforced")?,
        quiet_hours_enabled: row_bool(row, "quiet_hours_enabled")?,
        quiet_hours_start_min: row_i64(row, "quiet_hours_start_min")?,
        quiet_hours_end_min: row_i64(row, "quiet_hours_end_min")?,
        store_timezone: row_str(row, "store_timezone")?,
        multiseller_dedup_enabled: row_bool(row, "multiseller_dedup_enabled")?,
        admin_failure_bell_enabled: row_bool(row, "admin_failure_bell_enabled")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_route_row(row: &Map<String, Value>) -> Result<NotificationProviderRouteDto, EngineError> {
    Ok(NotificationProviderRouteDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        channel: parse_enum(&row_str(row, "channel")?, "channel")?,
        provider_handle: row_str(row, "provider_handle")?,
        mailbox_provider: NotificationProviderKind::parse(&row_str(row, "mailbox_provider")?)?,
        is_byo: row_bool(row, "is_byo")?,
        priority_rank: row_i64(row, "priority_rank")?,
        is_enabled: row_bool(row, "is_enabled")?,
        rate_per_min_cap: row_i64(row, "rate_per_min_cap")?,
        breaker_state: row_str(row, "breaker_state")?,
        failure_streak: row_i64(row, "failure_streak")?,
        cooldown_until_ms: row_opt_i64(row, "cooldown_until_ms"),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_bridge_row(row: &Map<String, Value>) -> Result<CustomChannelBridgeDto, EngineError> {
    let hdr_raw = row_str(row, "custom_headers_json")?;
    let custom_headers: Vec<(String, String)> = serde_json::from_str(&hdr_raw)
        .map_err(|e| EngineError::Permanent(format!("Invalid bridge headers JSON: {e}")))?;

    Ok(CustomChannelBridgeDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        preset_kind: parse_enum(&row_str(row, "preset_kind")?, "preset_kind")?,
        channel: parse_enum(&row_str(row, "channel")?, "channel")?,
        mailbox_provider: NotificationProviderKind::parse(&row_str(row, "mailbox_provider")?)?,
        endpoint_url: row_str(row, "endpoint_url")?,
        auth_header_name: row_opt_str(row, "auth_header_name"),
        hmac_header_name: row_opt_str(row, "hmac_header_name"),
        body_auth_token_field: row_opt_str(row, "body_auth_token_field"),
        custom_headers,
        payload_template: row_opt_str(row, "payload_template"),
        dlt_pe_id: row_opt_str(row, "dlt_pe_id"),
        dlt_sender_id: row_opt_str(row, "dlt_sender_id"),
        dlt_template_id: row_opt_str(row, "dlt_template_id"),
        is_enabled: row_bool(row, "is_enabled")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_dlt_wa_template_row(row: &Map<String, Value>) -> Result<DltAndWaTemplateDto, EngineError> {
    Ok(DltAndWaTemplateDto {
        id: storeos_kernel::types::UlidId::parse(&row_str(row, "id")?)?,
        shop_id: row_typed_id(row, "shop_id")?,
        template_key: row_str(row, "template_key")?,
        locale_code: row_str(row, "locale_code")?,
        channel: parse_enum(&row_str(row, "channel")?, "channel")?,
        pe_id: row_opt_str(row, "pe_id"),
        telemarketer_id: row_opt_str(row, "telemarketer_id"),
        sender_id: row_opt_str(row, "sender_id"),
        dlt_template_id: row_opt_str(row, "dlt_template_id"),
        dlt_category: row_opt_str(row, "dlt_category"),
        body_text: row_str(row, "body_text")?,
        wa_template_name: row_opt_str(row, "wa_template_name"),
        wa_category: row_opt_str(row, "wa_category"),
        approval_status: parse_enum(&row_str(row, "approval_status")?, "approval_status")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_rule_row(row: &Map<String, Value>) -> Result<NotificationRuleDto, EngineError> {
    let cascade_raw = row_str(row, "channel_cascade_json")?;
    let cascade_strs: Vec<String> = serde_json::from_str(&cascade_raw)
        .map_err(|e| EngineError::Permanent(format!("Invalid rule cascade JSON: {e}")))?;
    let mut channel_cascade = Vec::with_capacity(cascade_strs.len());
    for s in cascade_strs {
        channel_cascade.push(OrchestratorChannel::from_str(s.trim()).map_err(|_| {
            EngineError::Permanent(format!("Invalid channel in cascade: {s}"))
        })?);
    }

    Ok(NotificationRuleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        event_glob: row_str(row, "event_glob")?,
        is_credential_safe: row_bool(row, "is_credential_safe")?,
        sort_order: row_i64(row, "sort_order")?,
        stop_processing: row_bool(row, "stop_processing")?,
        is_enabled: row_bool(row, "is_enabled")?,
        pre_condition_json: row_opt_str(row, "pre_condition_json"),
        post_condition_json: row_opt_str(row, "post_condition_json"),
        audience_type: parse_enum(&row_str(row, "audience_type")?, "audience_type")?,
        audience_role_key: row_opt_str(row, "audience_role_key"),
        channel_cascade,
        template_key: row_str(row, "template_key")?,
        topic_key: row_str(row, "topic_key")?,
        delay_secs: row_i64(row, "delay_secs")?,
        cooldown_secs: row_i64(row, "cooldown_secs")?,
        order_group_dedup: row_bool(row, "order_group_dedup")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
