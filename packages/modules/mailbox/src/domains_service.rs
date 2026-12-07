//! Unified Website (`CNAME` + `TXT`) & Custom Email Domain (`DKIM`, `SPF`, `DMARC`, `MX`) verification.
//! Works Day 1 even while `inbox_enabled == false`, preventing cross-tenant domain hijacking.

use crate::decoders::decode_domain_row;
use crate::inputs::{ConfirmDomainVerificationInput, RegisterMailDomainInput};
use crate::models::{
    DnsRecordSpec, DnsVerificationStatus, MailDomainConfigDto, MailMxMode,
    NotificationProviderKind,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::security::sanitize::validate_reserved_platform_host;
use storeos_kernel::types::{Actor, EngineError, MailDomainConfigId, RequestContext, ShopId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_read, guard_write, validate_email_basic,
    OutboxMutation,
};

pub const DEFAULT_PLATFORM_MAIL_HOST: &str = "mail.storeos.in";
pub const DEFAULT_PLATFORM_SENDER: &str = "noreply@mail.storeos.in";
pub const DEFAULT_WEBSITE_CNAME_TARGET: &str = "shops.storeos.in";

/// Registers a unified Website + Email domain verification record (works Day-1 even when `inbox_enabled == false`).
pub async fn register_domain(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RegisterMailDomainInput,
    now_ms: i64,
) -> Result<MailDomainConfigDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "mail_domain", "create")?;
    let host = validate_reserved_platform_host(&input.host, None)?;

    let dup_self = mail_db
        .query_one_opt(
            "SELECT id FROM mail_domain_configs WHERE shop_id = ? AND LOWER(host) = LOWER(?) AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), host.as_str().into()],
        )
        .await?;
    if dup_self.is_some() {
        return Err(EngineError::Conflict {
            message: format!("Domain '{host}' is already registered on this store"),
        });
    }
    let dup_other = mail_db
        .query_one_opt(
            "SELECT id FROM mail_domain_configs WHERE shop_id != ? AND LOWER(host) = LOWER(?) AND (email_status = 'VERIFIED' OR website_status = 'VERIFIED') AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), host.as_str().into()],
        )
        .await?;
    if dup_other.is_some() {
        return Err(EngineError::Conflict {
            message: format!("Domain '{host}' is already verified by another store"),
        });
    }

    let default_from = match input.default_from_email {
        Some(raw) if !raw.trim().is_empty() => {
            let clean = validate_email_basic(&raw, "INVALID_EMAIL")?;
            assert_email_matches_host(&clean, &host)?;
            Some(clean)
        }
        _ => Some(format!("support@{host}")),
    };
    let reply_to = match input.reply_to_email {
        Some(raw) if !raw.trim().is_empty() => Some(validate_email_basic(&raw, "INVALID_EMAIL")?),
        _ => None,
    };

    let id = MailDomainConfigId::new();
    let txt_name = format!("_storeos-verify.{host}");
    let txt_value = format!("storeos-site-verification={}", id.as_str());
    let dkim_records = build_dns_specs_for_provider(input.email_provider, &host, input.mx_mode);
    let spf_record = build_spf_record(input.email_provider);
    let dmarc_record = format!("v=DMARC1; p=quarantine; rua=mailto:dmarc@{host}");
    let dkim_json = serde_json::to_string(&dkim_records)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    let stmt = SqlStmt::new(
        "INSERT INTO mail_domain_configs (
            id, shop_id, host, website_cname_target, website_txt_name, website_txt_value,
            website_status, email_provider, external_domain_id, dkim_records_json,
            spf_record, dmarc_record, mx_mode, email_status, default_from_email,
            reply_to_email, version, updated_at_ms, deleted_at_ms
        ) VALUES (?, ?, ?, ?, ?, ?, 'PENDING', ?, NULL, ?, ?, ?, ?, 'PENDING', ?, ?, 1, ?, NULL)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            host.as_str().into(),
            DEFAULT_WEBSITE_CNAME_TARGET.into(),
            txt_name.into(),
            txt_value.into(),
            input.email_provider.as_str().into(),
            dkim_json.into(),
            spf_record.into(),
            dmarc_record.into(),
            input.mx_mode.as_str().into(),
            default_from.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            reply_to.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            now_ms.into(),
        ],
    );

    commit_with_outbox(
        mail_db,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "mailbox.domain.registered",
            json!({ "domain_id": id.as_str(), "host": host }),
        ),
        now_ms,
    )
    .await?;

    get_domain_by_id(mail_db, &ctx.shop_id, &id).await
}

pub async fn confirm_domain_verification(
    mail_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ConfirmDomainVerificationInput,
    now_ms: i64,
) -> Result<MailDomainConfigDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "mail_domain", "verify")?;
    let cur = get_domain_by_id(mail_db, &ctx.shop_id, &input.domain_id).await?;

    let clash = mail_db
        .query_one_opt(
            "SELECT id FROM mail_domain_configs WHERE shop_id != ? AND LOWER(host) = LOWER(?) AND (email_status = 'VERIFIED' OR website_status = 'VERIFIED') AND deleted_at_ms IS NULL LIMIT 1",
            vec![(&ctx.shop_id).into(), cur.host.as_str().into()],
        )
        .await?;
    if clash.is_some() {
        return Err(EngineError::Conflict {
            message: format!("Domain '{}' was already verified by another store", cur.host),
        });
    }

    let is_privileged = matches!(
        ctx.actor,
        Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }
    );
    if (input.verify_website || input.verify_email) && !is_privileged {
        let expected_txt = cur.website_txt_value.as_bytes();
        let txt_matched = input
            .observed_txt_records
            .iter()
            .any(|rec| constant_time_eq(rec.trim().as_bytes(), expected_txt));
        if !txt_matched {
            return Err(EngineError::Validation {
                code: "DOMAIN_DNS_PROOF_REQUIRED",
                message: "Observed DNS TXT verification token mismatch; verify DNS record first"
                    .to_string(),
            });
        }
    }

    let next_web = if input.verify_website {
        DnsVerificationStatus::Verified
    } else {
        cur.website_status
    };
    let next_email = if input.verify_email {
        DnsVerificationStatus::Verified
    } else {
        cur.email_status
    };
    let ext_id = input.external_domain_id.or(cur.external_domain_id);
    let mut dkim = cur.dkim_records;
    if let Some(dkim_val) = input.dkim_value_override {
        for rec in &mut dkim {
            if rec.role.contains("dkim") {
                rec.value = dkim_val.clone();
                if input.verify_email {
                    rec.status = DnsVerificationStatus::Verified;
                }
            }
        }
    } else if input.verify_email {
        for rec in &mut dkim {
            rec.status = DnsVerificationStatus::Verified;
        }
    }
    let dkim_json =
        serde_json::to_string(&dkim).map_err(|e| EngineError::Permanent(e.to_string()))?;

    let stmt = SqlStmt::new(
        "UPDATE mail_domain_configs
         SET website_status = ?, email_status = ?, external_domain_id = ?,
             dkim_records_json = ?, version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            next_web.as_str().into(),
            next_email.as_str().into(),
            ext_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            dkim_json.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&cur.id).into(),
            cur.version.into(),
        ],
    );
    let mutation = OutboxMutation::from_event(DomainEvent::MailDomainVerified {
        shop_id: ctx.shop_id.clone(),
        domain_id: cur.id.clone(),
        host: cur.host.clone(),
    })?;
    let res = commit_with_outbox(mail_db, sink, ctx, vec![stmt], mutation, now_ms).await?;
    if res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent modification during domain verification".to_string(),
        });
    }
    get_domain_by_id(mail_db, &ctx.shop_id, &cur.id).await
}

pub async fn list_domains(
    mail_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<MailDomainConfigDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "mail_domain", "read")?;
    let res = mail_db
        .query_all(
            "SELECT * FROM mail_domain_configs WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY updated_at_ms DESC LIMIT 50",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_domain_row).collect()
}

pub async fn find_verified_domain_for_sender(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    sender_email: &str,
) -> Result<Option<MailDomainConfigDto>, EngineError> {
    let (_, domain_part) = sender_email.split_once('@').unwrap_or(("", ""));
    let clean_dom = domain_part.trim().to_ascii_lowercase();
    if clean_dom == DEFAULT_PLATFORM_MAIL_HOST {
        return Ok(None);
    }
    let res = mail_db
        .query_all(
            "SELECT * FROM mail_domain_configs WHERE shop_id = ? AND email_status = 'VERIFIED' AND deleted_at_ms IS NULL",
            vec![shop_id.into()],
        )
        .await?;
    for row in &res.rows {
        let dto = decode_domain_row(row)?;
        let h = dto.host.to_ascii_lowercase();
        if clean_dom == h || clean_dom.ends_with(&format!(".{h}")) {
            return Ok(Some(dto));
        }
    }
    Err(EngineError::Validation {
        code: "UNVERIFIED_SENDER_DOMAIN",
        message: format!("Sender domain '{clean_dom}' is not verified for this store"),
    })
}

async fn get_domain_by_id(
    mail_db: &dyn SqlStore,
    shop_id: &ShopId,
    id: &MailDomainConfigId,
) -> Result<MailDomainConfigDto, EngineError> {
    let row = mail_db
        .query_one_opt(
            "SELECT * FROM mail_domain_configs WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![shop_id.into(), id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "mail_domain_config".to_string(),
            id: id.as_str().to_string(),
        })?;
    decode_domain_row(&row)
}

fn assert_email_matches_host(email: &str, host: &str) -> Result<(), EngineError> {
    let domain = email.split_once('@').map(|(_, d)| d).unwrap_or("");
    if domain.eq_ignore_ascii_case(host)
        || domain
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", host.to_ascii_lowercase()))
    {
        Ok(())
    } else {
        Err(EngineError::Validation {
            code: "SENDER_DOMAIN_MISMATCH",
            message: format!("Sender email '{email}' must belong to domain '{host}'"),
        })
    }
}

fn build_spf_record(provider: NotificationProviderKind) -> String {
    match provider {
        NotificationProviderKind::Resend => "v=spf1 include:_spf.resend.com ~all".to_string(),
        NotificationProviderKind::ZeptoMail => "v=spf1 include:zcsend.net ~all".to_string(),
        NotificationProviderKind::AmazonSes => "v=spf1 include:amazonses.com ~all".to_string(),
        NotificationProviderKind::ElasticEmail => "v=spf1 include:_spf.elasticemail.com ~all".to_string(),
        NotificationProviderKind::Brevo => "v=spf1 include:spf.brevo.com ~all".to_string(),
        NotificationProviderKind::SendGrid => "v=spf1 include:sendgrid.net ~all".to_string(),
        _ => "v=spf1 include:_spf.resend.com ~all".to_string(),
    }
}

fn build_dns_specs_for_provider(
    provider: NotificationProviderKind,
    host: &str,
    mx_mode: MailMxMode,
) -> Vec<DnsRecordSpec> {
    let mut specs = vec![
        DnsRecordSpec {
            role: "website_cname".to_string(),
            record_type: "CNAME".to_string(),
            name: host.to_string(),
            value: DEFAULT_WEBSITE_CNAME_TARGET.to_string(),
            priority: None,
            status: DnsVerificationStatus::Pending,
        },
        DnsRecordSpec {
            role: "dkim_key".to_string(),
            record_type: "TXT".to_string(),
            name: match provider {
                NotificationProviderKind::Resend => format!("resend._domainkey.send.{host}"),
                NotificationProviderKind::ZeptoMail => format!("zepto._domainkey.{host}"),
                NotificationProviderKind::ElasticEmail => format!("api._domainkey.{host}"),
                _ => format!("s1._domainkey.{host}"),
            },
            value: "pending-provider-dkim-key".to_string(),
            priority: None,
            status: DnsVerificationStatus::Pending,
        },
        DnsRecordSpec {
            role: "spf".to_string(),
            record_type: "TXT".to_string(),
            name: format!("send.{host}"),
            value: build_spf_record(provider),
            priority: None,
            status: DnsVerificationStatus::Pending,
        },
    ];
    match mx_mode {
        MailMxMode::ExternalCoexist => specs.push(DnsRecordSpec {
            role: "mx_bounce_subdomain".to_string(),
            record_type: "MX".to_string(),
            name: format!("send.{host}"),
            value: "feedback-smtp.ap-south-1.amazonses.com".to_string(),
            priority: Some(10),
            status: DnsVerificationStatus::Pending,
        }),
        MailMxMode::CloudflareForward | MailMxMode::ResendInbound | MailMxMode::ManagedInbox => {
            specs.push(DnsRecordSpec {
                role: "mx_inbound_root".to_string(),
                record_type: "MX".to_string(),
                name: host.to_string(),
                value: if mx_mode == MailMxMode::ResendInbound {
                    "inbound-smtp.resend.com".to_string()
                } else {
                    "route1.mx.cloudflare.net".to_string()
                },
                priority: Some(10),
                status: DnsVerificationStatus::Pending,
            });
        }
    }
    specs
}
