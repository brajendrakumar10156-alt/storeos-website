//! Shared Authority Gate, 3-Layer Anti-Bot OTP Firewall, CustomBridge spec resolver,
//! and DLT / Meta WhatsApp dispatch preparation helpers (`service_shared.rs`).

use crate::errors::FailureCode;
use crate::models::{EmailDeliveryMode, OrchestratorChannel, StoreNotificationPolicyDto};
use crate::models_ops::{CreateNotificationItemInput, NotificationJobStatus};
use crate::repository_ops::{increment_otp_shield_counters_atomic, utc_day_label};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::gateway::InMemoryLeakyBucket;
use storeos_kernel::security::{hmac::sha256_hex, sanitize::canonicalize_email_key};
use storeos_kernel::types::{Actor, EngineError, RequestContext, SecretString, ShopId};
use storeos_mailbox::{
    dispatch_helpers::enforce_otp_rate_limit, NotificationHttpTransport, NotificationLane,
    NotificationProviderKind, PlatformSecretsMap,
};
use storeos_mod_common::guard_write;

pub struct NotificationRuntimeContext<'a> {
    pub store_db: &'a dyn SqlStore,
    pub mail_db: &'a dyn SqlStore,
    pub sink: &'a dyn EventSink,
    pub transport: &'a dyn NotificationHttpTransport,
    pub platform_secrets: &'a PlatformSecretsMap,
    pub master_seal_key: &'a SecretString,
    pub ip_bucket: Option<&'a InMemoryLeakyBucket>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelRouteDecision {
    Execute {
        mailbox_lane: NotificationLane,
        strict_byo_only: bool,
        allow_custom_from: bool,
        resolved_preferred_provider: Option<NotificationProviderKind>,
    },
    HoldSandbox,
    FailClosed(FailureCode),
}

pub fn guard_dispatch_actor(ctx: &RequestContext, item: &CreateNotificationItemInput) -> Result<(), EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    match &ctx.actor {
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. } => Ok(()),
        Actor::PublishableStorefront { .. } => {
            if !item.is_otp {
                return Err(EngineError::Forbidden {
                    resource: "notification".into(),
                    operation: "storefront_non_otp_denied".into(),
                });
            }
            if !matches!(
                item.channel,
                OrchestratorChannel::Email | OrchestratorChannel::Sms | OrchestratorChannel::Whatsapp
            ) {
                return Err(EngineError::Forbidden {
                    resource: "notification".into(),
                    operation: "storefront_channel_denied".into(),
                });
            }
            if !matches!(
                item.template_key.trim(),
                "auth_login_otp" | "buyer_cod_otp" | "auth_password_reset"
            ) {
                return Err(EngineError::Forbidden {
                    resource: "notification".into(),
                    operation: "storefront_otp_template_denied".into(),
                });
            }
            if item.from_email_override.is_some()
                || item.from_name_override.is_some()
                || item.preferred_provider.is_some()
                || item.bridge_id.is_some()
                || item.rule_id.is_some()
                || item.original_notification_id.is_some()
                || item.delay_until_ms.is_some()
                || item.bot_challenge_verified
            {
                return Err(EngineError::Forbidden {
                    resource: "notification".into(),
                    operation: "storefront_override_denied".into(),
                });
            }
            if item.data.keys().any(|k| {
                matches!(
                    k.to_ascii_lowercase().as_str(),
                    "subject" | "html" | "text" | "body" | "pre_rendered_subject" | "pre_rendered_html" | "pre_rendered_text"
                )
            }) {
                return Err(EngineError::Forbidden {
                    resource: "notification".into(),
                    operation: "storefront_content_override_denied".into(),
                });
            }
            if item.client_ip_hash.as_deref().map(str::trim).unwrap_or("").is_empty() {
                return Err(EngineError::Validation {
                    code: "CLIENT_IP_HASH_REQUIRED",
                    message: "Storefront OTP dispatch requires non-empty client_ip_hash".into(),
                });
            }
            Ok(())
        }
        _ => guard_write(ctx, &ctx.shop_id, "notification", "write"),
    }
}

pub fn classify_delivery_failure(err: &EngineError) -> (NotificationJobStatus, FailureCode, bool) {
    match err {
        EngineError::Unauthorized(_) => (
            NotificationJobStatus::DeadLetter,
            FailureCode::MissingByoCredential,
            true,
        ),
        EngineError::RateLimited { .. } => (
            NotificationJobStatus::FailedRetryable,
            FailureCode::RateLimited,
            false,
        ),
        EngineError::CircuitOpen { .. } | EngineError::Transient(_) => (
            NotificationJobStatus::FailedRetryable,
            FailureCode::Provider5xx,
            false,
        ),
        EngineError::Validation { code, .. } => {
            let fc = if matches!(
                *code,
                "INVALID_HTTPS_URL" | "SSRF_BLOCKED_IP" | "UNTRUSTED_BRIDGE_REDIRECT" | "INVALID_APPS_SCRIPT_URL"
            ) {
                FailureCode::SsrfBlocked
            } else if code.contains("DLT") {
                FailureCode::DltValidationFailed
            } else if code.contains("WHATSAPP_24H") {
                FailureCode::Whatsapp24hWindowClosed
            } else {
                FailureCode::UnknownPermanent
            };
            (NotificationJobStatus::DeadLetter, fc, true)
        }
        _ => (
            NotificationJobStatus::DeadLetter,
            FailureCode::UnknownPermanent,
            true,
        ),
    }
}

fn pick_platform_email_provider(
    policy: &StoreNotificationPolicyDto,
    preferred: Option<NotificationProviderKind>,
    platform_secrets: &PlatformSecretsMap,
) -> Option<NotificationProviderKind> {
    if let Some(p) = preferred {
        return Some(p);
    }
    policy
        .platform_email_priority
        .iter()
        .find(|p| p.allows_platform_secret() && platform_secrets.contains_key(p))
        .copied()
        .or_else(|| policy.platform_email_priority.first().copied())
}

pub async fn decide_channel_routing(
    rt: &NotificationRuntimeContext<'_>,
    shop_id: &ShopId,
    policy: &StoreNotificationPolicyDto,
    item: &CreateNotificationItemInput,
) -> Result<ChannelRouteDecision, EngineError> {
    if item.channel == OrchestratorChannel::Sms {
        if !policy.byo_sms_enabled {
            return Ok(ChannelRouteDecision::FailClosed(FailureCode::MissingByoCredential));
        }
        return Ok(ChannelRouteDecision::Execute {
            mailbox_lane: NotificationLane::MerchantBranded,
            strict_byo_only: true,
            allow_custom_from: true,
            resolved_preferred_provider: item.preferred_provider,
        });
    }
    if item.channel == OrchestratorChannel::Whatsapp {
        if !policy.byo_whatsapp_enabled {
            return Ok(ChannelRouteDecision::FailClosed(FailureCode::MissingByoCredential));
        }
        return Ok(ChannelRouteDecision::Execute {
            mailbox_lane: NotificationLane::MerchantBranded,
            strict_byo_only: true,
            allow_custom_from: true,
            resolved_preferred_provider: item.preferred_provider,
        });
    }
    if item.channel == OrchestratorChannel::Webhook {
        let has_wh_bridge = rt
            .store_db
            .query_one_opt(
                "SELECT id FROM custom_channel_bridges
                 WHERE shop_id = ? AND channel IN ('WEBHOOK', 'EMAIL') AND is_enabled = 1 AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into()],
            )
            .await?
            .is_some();
        let prov = if has_wh_bridge || item.bridge_id.is_some() {
            Some(NotificationProviderKind::CustomEmailBridge)
        } else {
            return Ok(ChannelRouteDecision::FailClosed(FailureCode::MissingByoCredential));
        };
        return Ok(ChannelRouteDecision::Execute {
            mailbox_lane: NotificationLane::MerchantBranded,
            strict_byo_only: true,
            allow_custom_from: false,
            resolved_preferred_provider: prov,
        });
    }
    if !matches!(item.channel, OrchestratorChannel::Email) {
        return Ok(ChannelRouteDecision::FailClosed(FailureCode::UnknownPermanent));
    }

    if item.is_otp {
        if policy.email_delivery_mode == EmailDeliveryMode::MerchantByoOnly {
            return Ok(ChannelRouteDecision::Execute {
                mailbox_lane: NotificationLane::MerchantBranded,
                strict_byo_only: true,
                allow_custom_from: policy.branded_sender_enabled,
                resolved_preferred_provider: item.preferred_provider,
            });
        }
        if !policy.platform_otp_enabled {
            return Ok(ChannelRouteDecision::FailClosed(FailureCode::Unauthorized));
        }
        return Ok(ChannelRouteDecision::Execute {
            mailbox_lane: NotificationLane::PlatformTransactional,
            strict_byo_only: false,
            allow_custom_from: false,
            resolved_preferred_provider: pick_platform_email_provider(
                policy,
                item.preferred_provider,
                rt.platform_secrets,
            ),
        });
    }

    match policy.email_delivery_mode {
        EmailDeliveryMode::PlatformOtpOnlySandbox => Ok(ChannelRouteDecision::HoldSandbox),
        EmailDeliveryMode::MerchantByoOnly => Ok(ChannelRouteDecision::Execute {
            mailbox_lane: NotificationLane::MerchantBranded,
            strict_byo_only: true,
            allow_custom_from: policy.branded_sender_enabled,
            resolved_preferred_provider: item.preferred_provider,
        }),
        EmailDeliveryMode::PlatformManaged => {
            if !policy.store_email_sending_enabled {
                return Ok(ChannelRouteDecision::HoldSandbox);
            }
            let lane = if policy.branded_sender_enabled {
                NotificationLane::MerchantBranded
            } else {
                NotificationLane::PlatformTransactional
            };
            Ok(ChannelRouteDecision::Execute {
                mailbox_lane: lane,
                strict_byo_only: false,
                allow_custom_from: policy.branded_sender_enabled,
                resolved_preferred_provider: pick_platform_email_provider(
                    policy,
                    item.preferred_provider,
                    rt.platform_secrets,
                ),
            })
        }
        EmailDeliveryMode::ByoPreferredWithPlatformFallback => {
            let has_mail_byo = rt
                .mail_db
                .query_one_opt(
                    "SELECT id FROM notification_provider_configs
                     WHERE shop_id = ? AND channel = 'EMAIL' AND is_byo = 1 AND is_enabled = 1
                       AND provider != 'LOCAL_STUB' AND secret_enc IS NOT NULL AND length(secret_enc) > 0
                       AND deleted_at_ms IS NULL LIMIT 1",
                    vec![shop_id.into()],
                )
                .await?
                .is_some();
            let has_bridge_byo = rt
                .store_db
                .query_one_opt(
                    "SELECT id FROM custom_channel_bridges
                     WHERE shop_id = ? AND channel = 'EMAIL' AND is_enabled = 1 AND deleted_at_ms IS NULL LIMIT 1",
                    vec![shop_id.into()],
                )
                .await?
                .is_some();
            if has_mail_byo || has_bridge_byo {
                return Ok(ChannelRouteDecision::Execute {
                    mailbox_lane: NotificationLane::MerchantBranded,
                    strict_byo_only: true,
                    allow_custom_from: policy.branded_sender_enabled,
                    resolved_preferred_provider: item.preferred_provider,
                });
            }
            if !policy.store_email_sending_enabled || !policy.allow_platform_email_fallback {
                return Ok(ChannelRouteDecision::HoldSandbox);
            }
            let lane = if policy.branded_sender_enabled {
                NotificationLane::MerchantBranded
            } else {
                NotificationLane::PlatformTransactional
            };
            Ok(ChannelRouteDecision::Execute {
                mailbox_lane: lane,
                strict_byo_only: false,
                allow_custom_from: policy.branded_sender_enabled,
                resolved_preferred_provider: pick_platform_email_provider(
                    policy,
                    item.preferred_provider,
                    rt.platform_secrets,
                ),
            })
        }
    }
}

pub async fn enforce_otp_bot_shield(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    policy: &StoreNotificationPolicyDto,
    item: &CreateNotificationItemInput,
    clean_recipient: &str,
    strict_byo: bool,
    now_ms: i64,
) -> Result<(), EngineError> {
    let trusted_bot_verified = item.bot_challenge_verified
        && matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. });
    let ip_raw = item
        .client_ip_hash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("anon_ip");

    if let Some(bucket) = rt.ip_bucket
        && !trusted_bot_verified
    {
        let key = format!("otp_ip:{}:{}", ctx.shop_id.as_str(), ip_raw);
        let decision = bucket.try_consume(&key, 1, u64::try_from(now_ms.max(0)).unwrap_or(0));
        if !decision.allowed {
            return Err(EngineError::RateLimited {
                retry_after_secs: decision.reset_after_secs.max(60),
            });
        }
    }

    enforce_otp_rate_limit(
        rt.mail_db,
        &ctx.shop_id,
        clean_recipient,
        policy.otp_per_recipient_daily_limit,
        now_ms,
    )
    .await?;

    let day = utc_day_label(now_ms);
    let ip_win = now_ms.max(0) / 600_000;
    let ip_bucket_key = format!("{ip_win}:{}", sha256_hex(ip_raw.as_bytes()));
    let canon_recip = if item.channel == OrchestratorChannel::Email {
        canonicalize_email_key(clean_recipient)
    } else {
        clean_recipient.trim().to_ascii_lowercase()
    };
    let recip_bucket_key = format!("{day}:{}", sha256_hex(canon_recip.as_bytes()));

    increment_otp_shield_counters_atomic(
        rt.store_db,
        &ctx.shop_id,
        &ip_bucket_key,
        policy.otp_per_ip_10m_limit,
        &recip_bucket_key,
        policy.otp_per_recipient_daily_limit,
        &day,
        policy.platform_otp_daily_cap,
        !strict_byo,
        now_ms,
    )
    .await
}
