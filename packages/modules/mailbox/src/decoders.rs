//! Fail-closed SQL row decoders for `storeos-mailbox`.

use crate::models::{
    DnsRecordSpec, DnsVerificationStatus, EmailSuppressionDto, MailAliasDto, MailDomainConfigDto,
    MailMessageDto, MailMxMode, MailThreadDto, MailThreadStatus, NotificationChannel,
    NotificationLane, NotificationProviderConfigDto, NotificationProviderKind,
    NotificationRecordDto, NotificationStatus, NotificationTemplateDto, StoreMailPolicyDto,
    SuppressionReason, WebhookDeliveryDto, WebhookEndpointDto,
};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn decode_policy_row(row: &Map<String, Value>) -> Result<StoreMailPolicyDto, EngineError> {
    Ok(StoreMailPolicyDto {
        shop_id: row_typed_id(row, "shop_id")?,
        mail_pool_slot: row_str(row, "mail_pool_slot")?,
        inbox_enabled: row_bool(row, "inbox_enabled")?,
        inbox_credits: row_i64(row, "inbox_credits")?,
        storage_quota_bytes: row_i64(row, "storage_quota_bytes")?,
        used_b2_bytes: row_i64(row, "used_b2_bytes")?,
        min_msg_charge_bytes: row_i64(row, "min_msg_charge_bytes")?,
        max_stored_messages: row_i64(row, "max_stored_messages")?,
        stored_msg_count: row_i64(row, "stored_msg_count")?,
        otp_daily_limit: row_i64(row, "otp_daily_limit")?,
        forwarding_enabled: row_bool(row, "forwarding_enabled")?,
        forwarding_fallback_on_exhausted: row_bool(row, "forwarding_fallback_on_exhausted")?,
        forwarding_target_email: row_opt_str(row, "forwarding_target_email"),
        forwarding_verified: row_bool(row, "forwarding_verified")?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_domain_row(row: &Map<String, Value>) -> Result<MailDomainConfigDto, EngineError> {
    let raw_dkim = row_str(row, "dkim_records_json")?;
    let dkim_records: Vec<DnsRecordSpec> = serde_json::from_str(&raw_dkim)
        .map_err(|e| EngineError::Permanent(format!("Corrupt dkim_records_json: {e}")))?;
    Ok(MailDomainConfigDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        host: row_str(row, "host")?,
        website_cname_target: row_str(row, "website_cname_target")?,
        website_txt_name: row_str(row, "website_txt_name")?,
        website_txt_value: row_str(row, "website_txt_value")?,
        website_status: DnsVerificationStatus::parse(&row_str(row, "website_status")?)?,
        email_provider: NotificationProviderKind::parse(&row_str(row, "email_provider")?)?,
        external_domain_id: row_opt_str(row, "external_domain_id"),
        dkim_records,
        spf_record: row_str(row, "spf_record")?,
        dmarc_record: row_str(row, "dmarc_record")?,
        mx_mode: MailMxMode::parse(&row_str(row, "mx_mode")?)?,
        email_status: DnsVerificationStatus::parse(&row_str(row, "email_status")?)?,
        default_from_email: row_opt_str(row, "default_from_email"),
        reply_to_email: row_opt_str(row, "reply_to_email"),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_provider_row(
    row: &Map<String, Value>,
) -> Result<NotificationProviderConfigDto, EngineError> {
    Ok(NotificationProviderConfigDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        provider: NotificationProviderKind::parse(&row_str(row, "provider")?)?,
        channel: NotificationChannel::parse(&row_str(row, "channel")?)?,
        is_byo: row_bool(row, "is_byo")?,
        is_platform_lane: row_bool(row, "is_platform_lane")?,
        is_enabled: row_bool(row, "is_enabled")?,
        from_email: row_opt_str(row, "from_email"),
        from_name: row_opt_str(row, "from_name"),
        region_or_endpoint: row_opt_str(row, "region_or_endpoint"),
        has_secret: row_opt_str(row, "secret_enc").is_some_and(|s| !s.is_empty()),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_notification_row(
    row: &Map<String, Value>,
) -> Result<NotificationRecordDto, EngineError> {
    Ok(NotificationRecordDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        idempotency_key: row_str(row, "idempotency_key")?,
        lane: NotificationLane::parse(&row_str(row, "lane")?)?,
        channel: NotificationChannel::parse(&row_str(row, "channel")?)?,
        provider: NotificationProviderKind::parse(&row_str(row, "provider")?)?,
        is_byo: row_bool(row, "is_byo")?,
        credit_deducted: row_i64(row, "credit_deducted")?,
        template_key: row_str(row, "template_key")?,
        from_addr: row_str(row, "from_addr")?,
        to_masked: row_str(row, "to_masked")?,
        status: NotificationStatus::parse(&row_str(row, "status")?)?,
        external_id: row_opt_str(row, "external_id"),
        error_message: row_opt_str(row, "error_message"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_template_row(
    row: &Map<String, Value>,
) -> Result<NotificationTemplateDto, EngineError> {
    Ok(NotificationTemplateDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        template_key: row_str(row, "template_key")?,
        locale_code: row_str(row, "locale_code")?,
        channel: NotificationChannel::parse(&row_str(row, "channel")?)?,
        subject_tpl: row_str(row, "subject_tpl")?,
        html_tpl: row_str(row, "html_tpl")?,
        text_tpl: row_str(row, "text_tpl")?,
        is_active: row_bool(row, "is_active")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_alias_row(row: &Map<String, Value>) -> Result<MailAliasDto, EngineError> {
    Ok(MailAliasDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        domain_id: row_opt_typed_id(row, "domain_id")?,
        alias_email: row_str(row, "alias_email")?,
        display_name: row_str(row, "display_name")?,
        forward_to_email: row_opt_str(row, "forward_to_email"),
        auto_reply_text: row_opt_str(row, "auto_reply_text"),
        is_enabled: row_bool(row, "is_enabled")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_thread_row(row: &Map<String, Value>) -> Result<MailThreadDto, EngineError> {
    Ok(MailThreadDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        thread_key: row_str(row, "thread_key")?,
        rfc_root_msg_id: row_opt_str(row, "rfc_root_msg_id"),
        customer_email: row_str(row, "customer_email")?,
        order_id: row_opt_str(row, "order_id"),
        subject: row_str(row, "subject")?,
        snippet_160: row_str(row, "snippet_160")?,
        status: MailThreadStatus::parse(&row_str(row, "status")?)?,
        assigned_staff_id: row_opt_str(row, "assigned_staff_id"),
        message_count: row_i64(row, "message_count")?,
        last_message_at_ms: row_i64(row, "last_message_at_ms")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_message_row(row: &Map<String, Value>) -> Result<MailMessageDto, EngineError> {
    let raw_keys = row_str(row, "attachment_keys_json")?;
    let attachment_keys: Vec<String> = serde_json::from_str(&raw_keys)
        .map_err(|e| EngineError::Permanent(format!("Corrupt attachment_keys_json: {e}")))?;
    Ok(MailMessageDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        thread_id: row_typed_id(row, "thread_id")?,
        direction: row_str(row, "direction")?,
        message_id_header: row_opt_str(row, "message_id_header"),
        in_reply_to: row_opt_str(row, "in_reply_to"),
        from_addr: row_str(row, "from_addr")?,
        to_addr: row_str(row, "to_addr")?,
        subject: row_str(row, "subject")?,
        snippet_160: row_str(row, "snippet_160")?,
        body_b2_key: row_str(row, "body_b2_key")?,
        body_sha256: row_str(row, "body_sha256")?,
        compressed_bytes: row_i64(row, "compressed_bytes")?,
        raw_bytes: row_i64(row, "raw_bytes")?,
        attachment_keys,
        credit_deducted: row_i64(row, "credit_deducted")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_suppression_row(row: &Map<String, Value>) -> Result<EmailSuppressionDto, EngineError> {
    Ok(EmailSuppressionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        email: row_str(row, "email")?,
        reason: SuppressionReason::parse(&row_str(row, "reason")?)?,
        source_provider: row_str(row, "source_provider")?,
        detail: row_opt_str(row, "detail"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_webhook_endpoint_row(row: &Map<String, Value>) -> Result<WebhookEndpointDto, EngineError> {
    let raw_globs = row_str(row, "event_globs_json")?;
    let event_globs: Vec<String> = serde_json::from_str(&raw_globs)
        .map_err(|e| EngineError::Permanent(format!("Corrupt event_globs_json: {e}")))?;
    Ok(WebhookEndpointDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        target_url: row_str(row, "target_url")?,
        event_globs,
        is_enabled: row_bool(row, "is_enabled")?,
        has_secret: !row_str(row, "secret_enc")?.is_empty(),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_webhook_delivery_row(
    row: &Map<String, Value>,
) -> Result<WebhookDeliveryDto, EngineError> {
    Ok(WebhookDeliveryDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        endpoint_id: row_typed_id(row, "endpoint_id")?,
        event_name: row_str(row, "event_name")?,
        payload: row_json_map(row, "payload_json")?,
        signature_header: row_str(row, "signature_header")?,
        status: row_str(row, "status")?,
        http_status: row_opt_i64(row, "http_status"),
        attempts: row_i64(row, "attempts")?,
        next_retry_at_ms: row_i64(row, "next_retry_at_ms")?,
        last_error: row_opt_str(row, "last_error"),
    })
}
