//! DNS TXT+CNAME verification, periodic re-verification/demotion, TLS status & primary promotion.

use crate::domain_models::{DomainSslStatus, DomainVerificationStatus, StoreDomainDto};
use crate::domain_repository::StoreDomainRepository;
use storeos_kernel::db::{SqlQueryResult, SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::gateway::CorsResponsePolicy;
use storeos_kernel::security::hmac::constant_time_eq;
use storeos_kernel::types::{EngineError, RequestContext, ShopId, StoreDomainId};
use storeos_mod_common::{commit_with_outbox, guard_owner_or_admin, OutboxMutation};

pub async fn verify_domain_dns_and_cname_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    domain_id: &StoreDomainId,
    observed_txt_records: &[String],
    observed_cname_targets: Option<&[String]>,
    now_ms: i64,
) -> Result<StoreDomainDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
    let mut dom = load_domain_for_shop(store, &ctx.shop_id, domain_id).await?;
    let expected_bytes = dom.verification_token.as_bytes();
    let txt_matched = observed_txt_records
        .iter()
        .any(|rec| constant_time_eq(rec.trim().as_bytes(), expected_bytes));
    let cname_matched = match observed_cname_targets {
        Some(targets) => targets.iter().any(|c| {
            c.trim()
                .trim_end_matches('.')
                .eq_ignore_ascii_case(&dom.dns_cname_target)
        }),
        None => true,
    };
    let verified = txt_matched && cname_matched;
    let next_status = if verified {
        DomainVerificationStatus::Verified
    } else {
        DomainVerificationStatus::Failed
    };
    let next_ssl = if verified {
        dom.ssl_status
    } else {
        DomainSslStatus::Failed
    };
    let next_verified_at = if verified {
        dom.verified_at_ms.or(Some(now_ms))
    } else {
        None
    };
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE store_domains
             SET verification_status = ?, ssl_status = ?, verified_at_ms = ?,
                 verified_rechecked_at_ms = ?, last_checked_at_ms = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_status.as_str().into(),
                next_ssl.as_str().into(),
                next_verified_at.map_or(SqlValue::Null, Into::into),
                now_ms.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                domain_id.into(),
                dom.version.into(),
            ],
        )],
        OutboxMutation::named(
            if verified {
                "store.domain_verified"
            } else {
                "store.domain_verification_failed"
            },
            serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": domain_id }),
        ),
        now_ms,
    )
    .await?;
    ensure_row_updated(&res, "Concurrent store domain verification conflict")?;
    dom.verification_status = next_status;
    dom.ssl_status = next_ssl;
    dom.verified_at_ms = next_verified_at;
    dom.verified_rechecked_at_ms = Some(now_ms);
    dom.last_checked_at_ms = Some(now_ms);
    dom.version = dom.version.saturating_add(1);
    dom.updated_at_ms = now_ms;
    Ok(dom)
}

pub async fn set_domain_ssl_status_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    domain_id: &StoreDomainId,
    expected_version: i64,
    ssl_status: DomainSslStatus,
    now_ms: i64,
) -> Result<StoreDomainDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
    let mut dom = load_domain_for_shop(store, &ctx.shop_id, domain_id).await?;
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![SqlStmt::new(
            "UPDATE store_domains SET ssl_status = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                ssl_status.as_str().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                domain_id.into(),
                expected_version.into(),
            ],
        )],
        OutboxMutation::named(
            "store.domain_ssl_updated",
            serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": domain_id, "ssl_status": ssl_status.as_str() }),
        ),
        now_ms,
    )
    .await?;
    ensure_row_updated(&res, "Store domain not found or stale version")?;
    dom.ssl_status = ssl_status;
    dom.version = expected_version.saturating_add(1);
    dom.updated_at_ms = now_ms;
    Ok(dom)
}

pub async fn set_primary_store_domain_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    domain_id: &StoreDomainId,
    expected_version: i64,
    now_ms: i64,
) -> Result<StoreDomainDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
    let mut dom = load_domain_for_shop(store, &ctx.shop_id, domain_id).await?;
    if dom.verification_status != DomainVerificationStatus::Verified {
        return Err(EngineError::Validation {
            code: "DOMAIN_NOT_VERIFIED",
            message: "Domain must be DNS-verified before setting as primary".to_string(),
        });
    }
    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        vec![
            SqlStmt::new(
                "UPDATE store_domains SET is_primary = 0, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id != ? AND is_primary = 1 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), domain_id.into()],
            ),
            SqlStmt::new(
                "UPDATE store_domains
                 SET is_primary = 1, is_redirect_to_primary = 0, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND verification_status = 'VERIFIED' AND deleted_at_ms IS NULL",
                vec![
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    domain_id.into(),
                    expected_version.into(),
                ],
            ),
            SqlStmt::new(
                "UPDATE stores SET primary_domain = ?, version = version + 1, updated_at_ms = ?
                 WHERE id = ? AND deleted_at_ms IS NULL",
                vec![dom.domain.clone().into(), now_ms.into(), (&ctx.shop_id).into()],
            ),
        ],
        OutboxMutation::named(
            "store.primary_domain_updated",
            serde_json::json!({ "shop_id": ctx.shop_id, "domain_id": domain_id, "domain": dom.domain }),
        ),
        now_ms,
    )
    .await?;
    if res.get(1).is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Concurrent update or domain unverified when promoting primary domain"
                .to_string(),
        });
    }
    dom.is_primary = true;
    dom.is_redirect_to_primary = false;
    dom.version = expected_version.saturating_add(1);
    dom.updated_at_ms = now_ms;
    Ok(dom)
}

pub async fn derive_verified_cors_policy_impl(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    allow_dev_localhost: bool,
    allow_credentials: bool,
) -> Result<CorsResponsePolicy, EngineError> {
    let doms = StoreDomainRepository::list_domains_for_shop(store, shop_id).await?;
    let mut verified_hosts = Vec::new();
    let mut extras = Vec::new();
    for d in doms {
        if d.verification_status == DomainVerificationStatus::Verified {
            verified_hosts.push(d.punycode_domain);
            extras.extend(d.extra_cors_origins);
        }
    }
    CorsResponsePolicy::from_verified_domains(
        &verified_hosts,
        &extras,
        allow_dev_localhost,
        allow_credentials,
        3_600,
    )
}

pub(crate) async fn load_domain_for_shop(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    domain_id: &StoreDomainId,
) -> Result<StoreDomainDto, EngineError> {
    StoreDomainRepository::find_domain_by_id(store, shop_id, domain_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "store_domain".to_string(),
            id: domain_id.to_string(),
        })
}

pub(crate) fn ensure_row_updated(res: &[SqlQueryResult], msg: &str) -> Result<(), EngineError> {
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: msg.to_string(),
        });
    }
    Ok(())
}
