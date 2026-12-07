//! Row decoders (Part 2: jobs, delivery logs, preferences, suppressions, bell feed, push, relays, digests).

use crate::errors::FailureCode;
use crate::models::OrchestratorChannel;
use crate::models_ops::{
    DigestCadence, InAppNotificationDto, MessageRelayDto, NotificationDeliveryLogDto,
    NotificationDigestScheduleDto, NotificationJobDto, NotificationJobStatus,
    NotificationPreferenceDto, PhoneSuppressionDto, PushSubscriptionDto,
};
use serde_json::{Map, Value};
use std::str::FromStr;
use storeos_kernel::types::EngineError;
use storeos_mailbox::{NotificationProviderKind, SuppressionReason};
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id,
};

fn parse_enum<E: FromStr>(raw: &str, col: &str) -> Result<E, EngineError> {
    E::from_str(raw.trim()).map_err(|_| {
        EngineError::Permanent(format!("Corrupted enum value '{raw}' in column '{col}'"))
    })
}

pub fn decode_job_row(row: &Map<String, Value>) -> Result<NotificationJobDto, EngineError> {
    let pref_prov = match row_opt_str(row, "preferred_provider") {
        Some(s) if !s.trim().is_empty() => Some(NotificationProviderKind::parse(&s)?),
        _ => None,
    };
    let failure_code = match row_opt_str(row, "failure_code") {
        Some(s) if !s.trim().is_empty() => Some(parse_enum::<FailureCode>(&s, "failure_code")?),
        _ => None,
    };
    Ok(NotificationJobDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        idempotency_key: row_str(row, "idempotency_key")?,
        rule_id: row_opt_typed_id(row, "rule_id")?,
        event_name: row_str(row, "event_name")?,
        trigger_type: row_opt_str(row, "trigger_type"),
        resource_type: row_opt_str(row, "resource_type"),
        resource_id: row_opt_str(row, "resource_id"),
        receiver_id: row_opt_str(row, "receiver_id"),
        order_group_id: row_opt_str(row, "order_group_id"),
        seller_id: row_opt_str(row, "seller_id"),
        channel: parse_enum::<OrchestratorChannel>(&row_str(row, "channel")?, "channel")?,
        topic_key: row_str(row, "topic_key")?,
        is_marketing: row_bool(row, "is_marketing")?,
        is_otp: row_bool(row, "is_otp")?,
        recipient_masked: row_str(row, "recipient_masked")?,
        template_key: row_str(row, "template_key")?,
        locale_code: row_str(row, "locale_code")?,
        preferred_provider: pref_prov,
        original_notification_id: row_opt_typed_id(row, "original_notification_id")?,
        status: parse_enum::<NotificationJobStatus>(&row_str(row, "status")?, "status")?,
        delivery_rank: row_i64(row, "delivery_rank")?,
        failure_code,
        is_byo: row_bool(row, "is_byo")?,
        attempts: row_i64(row, "attempts")?,
        max_attempts: row_i64(row, "max_attempts")?,
        next_run_at_ms: row_i64(row, "next_run_at_ms")?,
        external_id: row_opt_str(row, "external_id"),
        mailbox_notification_id: row_opt_str(row, "mailbox_notification_id"),
        has_ephemeral_secret: row_opt_str(row, "ephemeral_secrets_sealed")
            .is_some_and(|s| !s.is_empty()),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_delivery_log_row(row: &Map<String, Value>) -> Result<NotificationDeliveryLogDto, EngineError> {
    let failure_code = match row_opt_str(row, "failure_code") {
        Some(s) if !s.trim().is_empty() => Some(parse_enum::<FailureCode>(&s, "failure_code")?),
        _ => None,
    };
    let payload_val: Value = serde_json::from_str(&row_str(row, "payload_redacted_json")?)
        .map_err(|e| EngineError::Permanent(format!("Invalid delivery log payload JSON: {e}")))?;
    Ok(NotificationDeliveryLogDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        job_id: row_typed_id(row, "job_id")?,
        attempt_no: row_i64(row, "attempt_no")?,
        channel: parse_enum::<OrchestratorChannel>(&row_str(row, "channel")?, "channel")?,
        provider_handle: row_str(row, "provider_handle")?,
        status: parse_enum::<NotificationJobStatus>(&row_str(row, "status")?, "status")?,
        delivery_rank: row_i64(row, "delivery_rank")?,
        failure_code,
        external_id: row_opt_str(row, "external_id"),
        http_status: row_opt_i64(row, "http_status"),
        sms_encoding: row_opt_str(row, "sms_encoding"),
        sms_segments: row_opt_i64(row, "sms_segments"),
        payload_redacted_json: payload_val,
        detail: row_opt_str(row, "detail"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_preference_row(row: &Map<String, Value>) -> Result<NotificationPreferenceDto, EngineError> {
    Ok(NotificationPreferenceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        channel: parse_enum::<OrchestratorChannel>(&row_str(row, "channel")?, "channel")?,
        topic_key: row_str(row, "topic_key")?,
        opted_in: row_bool(row, "opted_in")?,
        locale_code: row_str(row, "locale_code")?,
        timezone: row_str(row, "timezone")?,
        updated_source: row_str(row, "updated_source")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_phone_suppression_row(row: &Map<String, Value>) -> Result<PhoneSuppressionDto, EngineError> {
    Ok(PhoneSuppressionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        phone_e164: row_str(row, "phone_e164")?,
        reason: SuppressionReason::parse(&row_str(row, "reason")?)?,
        source_provider: row_str(row, "source_provider")?,
        detail: row_opt_str(row, "detail"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_in_app_row(row: &Map<String, Value>) -> Result<InAppNotificationDto, EngineError> {
    let req_privs: Vec<String> = serde_json::from_str(&row_str(row, "required_privileges_json")?)
        .map_err(|e| EngineError::Permanent(format!("Invalid required_privileges JSON: {e}")))?;
    Ok(InAppNotificationDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        surface: row_str(row, "surface")?,
        recipient_user_id: row_opt_str(row, "recipient_user_id"),
        recipient_seller_id: row_opt_str(row, "recipient_seller_id"),
        recipient_customer_id: row_opt_typed_id(row, "recipient_customer_id")?,
        category: row_str(row, "category")?,
        title: row_str(row, "title")?,
        body: row_str(row, "body")?,
        action_url: row_opt_str(row, "action_url"),
        required_privileges: req_privs,
        admin_only: row_bool(row, "admin_only")?,
        is_failure_group: row_bool(row, "is_failure_group")?,
        failure_group_key: row_opt_str(row, "failure_group_key"),
        occurrence_count: row_i64(row, "occurrence_count")?,
        is_read: row_bool(row, "is_read")?,
        read_at_ms: row_opt_i64(row, "read_at_ms"),
        dismissed_at_ms: row_opt_i64(row, "dismissed_at_ms"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_push_sub_row(row: &Map<String, Value>) -> Result<PushSubscriptionDto, EngineError> {
    Ok(PushSubscriptionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        subscriber_type: row_str(row, "subscriber_type")?,
        subscriber_id: row_str(row, "subscriber_id")?,
        endpoint_url: row_str(row, "endpoint_url")?,
        p256dh_key: row_str(row, "p256dh_key")?,
        is_active: row_bool(row, "is_active")?,
        failure_count: row_i64(row, "failure_count")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_relay_row(row: &Map<String, Value>) -> Result<MessageRelayDto, EngineError> {
    Ok(MessageRelayDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_str(row, "order_id")?,
        seller_id: row_str(row, "seller_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        buyer_alias_email: row_str(row, "buyer_alias_email")?,
        seller_alias_email: row_str(row, "seller_alias_email")?,
        closes_at_ms: row_i64(row, "closes_at_ms")?,
        is_closed: row_bool(row, "is_closed")?,
    })
}

pub fn decode_digest_row(row: &Map<String, Value>) -> Result<NotificationDigestScheduleDto, EngineError> {
    let perms: Vec<String> =
        serde_json::from_str(&row_str(row, "recipient_role_permissions_json")?)
            .map_err(|e| EngineError::Permanent(format!("Invalid digest perms JSON: {e}")))?;
    Ok(NotificationDigestScheduleDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        recipient_user_id: row_str(row, "recipient_user_id")?,
        recipient_role_permissions: perms,
        cadence: parse_enum::<DigestCadence>(&row_str(row, "cadence")?, "cadence")?,
        timezone: row_str(row, "timezone")?,
        is_enabled: row_bool(row, "is_enabled")?,
        auto_backed_off: row_bool(row, "auto_backed_off")?,
        last_active_at_ms: row_i64(row, "last_active_at_ms")?,
        last_sent_at_ms: row_opt_i64(row, "last_sent_at_ms"),
        next_run_at_ms: row_i64(row, "next_run_at_ms")?,
    })
}
