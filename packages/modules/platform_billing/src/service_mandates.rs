//! Zero-Plaintext AES-GCM Sealed Platform e-Mandate Vault (`service_mandates.rs`).

use crate::inputs::RegisterPlatformMandateInput;
use crate::models::{PlatformCryptoKeys, PlatformMandateDto, PlatformMandateStatus};
use crate::repository_mandates::PlatformMandateRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, commit_pb_statements, guard_operator_write, guard_tenant_self_serve,
    make_audit_event,
};
use crate::validators::validate_mandate_transition;
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::{EventSink, PlatformBillingEvent};
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    EngineError, Paise, PlatformMandateId, RequestContext, SecretString, ShopId,
};
use storeos_mod_common::{clean_metadata_map, require_non_empty};

pub async fn register_mandate(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &PlatformCryptoKeys,
    input: RegisterPlatformMandateInput,
    now_ms: i64,
) -> Result<PlatformMandateDto, EngineError> {
    guard_tenant_self_serve(ctx, &input.shop_id, "platform_mandate", "create")?;
    if input.activate_immediately
        && !matches!(ctx.actor, storeos_kernel::types::Actor::PlatformAdmin { .. })
    {
        return Err(EngineError::Forbidden {
            resource: "platform_mandate".to_string(),
            operation: "direct_activation_requires_admin_or_webhook".to_string(),
        });
    }
    let provider_id = require_non_empty(&input.provider_id, "INVALID_PROVIDER_ID", "Provider ID", 64)?
        .to_ascii_lowercase();
    let masked = require_non_empty(
        &input.masked_instrument,
        "INVALID_MASKED_INSTRUMENT",
        "Masked instrument",
        128,
    )?;
    let raw_ref = require_non_empty(&input.raw_mandate_ref, "INVALID_MANDATE_REF", "Mandate ref", 160)?;
    let raw_tok = require_non_empty(
        &input.raw_mandate_token,
        "EMPTY_MANDATE_TOKEN",
        "Mandate token",
        256,
    )?;
    input.max_amount_minor.validate_d1_safe()?;
    if input.max_amount_minor.0 <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_MANDATE_CAP",
            message: "max_amount_minor must be positive".to_string(),
        });
    }
    let (metadata, _) = clean_metadata_map(Some(input.metadata))?;

    let mandate_id = PlatformMandateId::new();
    let tok_secret = SecretString::new(raw_tok);
    let sealed_token = seal_secret_v2(
        &keys.master_seal_key,
        &format!("pb_mandate_tok:{}:{mandate_id}", input.shop_id),
        &tok_secret,
    )?;
    let sealed_cust = input
        .raw_provider_customer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw_c| {
            let cs = SecretString::new(raw_c.to_string());
            seal_secret_v2(
                &keys.master_seal_key,
                &format!("pb_mandate_cust:{}:{mandate_id}", input.shop_id),
                &cs,
            )
        })
        .transpose()?;
    let ref_hmac = compute_hmac_sha256_hex(
        keys.hmac_index_key.expose_secret().as_bytes(),
        format!("pb_mandate_ref:{}:{provider_id}:{raw_ref}", input.shop_id).as_bytes(),
    )?;

    let status = if input.activate_immediately {
        PlatformMandateStatus::Active
    } else {
        PlatformMandateStatus::PendingAuth
    };
    let accepted_at = if input.activate_immediately { Some(now_ms) } else { None };
    let dto = PlatformMandateDto {
        id: mandate_id,
        shop_id: input.shop_id.clone(),
        provider_id,
        mandate_kind: input.mandate_kind,
        status,
        masked_instrument: masked,
        currency_code: input.currency_code,
        max_amount_minor: input.max_amount_minor,
        total_debited_minor: Paise::ZERO,
        debit_count: 0,
        starts_at_ms: now_ms,
        valid_until_ms: input.valid_until_ms,
        customer_accepted_at_ms: accepted_at,
        revoked_at_ms: None,
        revoke_reason: None,
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let stmt = PlatformMandateRepository::insert_mandate_stmt(
        &dto,
        Some(&ref_hmac),
        Some(&sealed_token),
        sealed_cust.as_deref(),
    )?;
    let audit = make_audit_event(
        ctx,
        &dto.shop_id,
        "platform_mandate.registered",
        format!("Registered {:?} mandate {}", dto.mandate_kind, dto.masked_instrument),
        json!({ "mandate_id": dto.id, "status": dto.status.as_str() }),
        now_ms,
    );
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        (
            "platform_billing.mandate_registered",
            json!({ "shop_id": dto.shop_id, "mandate_id": dto.id, "status": dto.status.as_str() }),
        ),
        now_ms,
    )
    .await?;
    Ok(dto)
}

pub async fn activate_mandate(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    shop_id: &ShopId,
    mandate_id: &PlatformMandateId,
    expected_version: i64,
    now_ms: i64,
) -> Result<PlatformMandateDto, EngineError> {
    guard_operator_write(ctx, "platform_mandate", "update")?;
    let mut m = PlatformMandateRepository::find_mandate_by_id(store, shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_mandate".to_string(),
            id: mandate_id.to_string(),
        })?;
    if m.version != expected_version {
        return Err(EngineError::Conflict {
            message: "Mandate version mismatch".to_string(),
        });
    }
    validate_mandate_transition(m.status, PlatformMandateStatus::Active)?;
    m.status = PlatformMandateStatus::Active;
    m.customer_accepted_at_ms = m.customer_accepted_at_ms.or(Some(now_ms));
    m.updated_at_ms = now_ms;

    let stmt = PlatformMandateRepository::update_mandate_stmt(&m, expected_version);
    let audit = make_audit_event(
        ctx,
        shop_id,
        "platform_mandate.activated",
        format!("Activated mandate {}", m.masked_instrument),
        json!({ "mandate_id": m.id }),
        now_ms,
    );
    let res = commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        (
            "platform_billing.mandate_activated",
            json!({ "shop_id": shop_id, "mandate_id": m.id }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Concurrent mandate activation conflict".to_string(),
        });
    }
    PlatformMandateRepository::find_mandate_by_id(store, shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_mandate".to_string(),
            id: mandate_id.to_string(),
        })
}

pub async fn revoke_mandate(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    mandate_id: &PlatformMandateId,
    expected_version: i64,
    reason: Option<String>,
    now_ms: i64,
) -> Result<PlatformMandateDto, EngineError> {
    guard_tenant_self_serve(ctx, &ctx.shop_id, "platform_mandate", "update")?;
    let mut m = PlatformMandateRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_mandate".to_string(),
            id: mandate_id.to_string(),
        })?;
    if m.version != expected_version {
        return Err(EngineError::Conflict {
            message: "Mandate version mismatch".to_string(),
        });
    }
    validate_mandate_transition(m.status, PlatformMandateStatus::Revoked)?;
    let clean_reason = reason
        .map(|r| r.trim().chars().take(240).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "revoked_by_tenant".to_string());
    m.status = PlatformMandateStatus::Revoked;
    m.revoked_at_ms = Some(now_ms);
    m.revoke_reason = Some(clean_reason.clone());
    m.updated_at_ms = now_ms;

    let stmt = PlatformMandateRepository::update_mandate_stmt(&m, expected_version);
    let audit = make_audit_event(
        ctx,
        &m.shop_id,
        "platform_mandate.revoked",
        format!("Revoked mandate {}: {clean_reason}", m.masked_instrument),
        json!({ "mandate_id": m.id, "reason": clean_reason }),
        now_ms,
    );
    let res = commit_pb_statements(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        PlatformBillingEvent::MandateRevoked {
            mandate_id: m.id.clone(),
            reason: clean_reason,
        },
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Concurrent mandate revocation conflict".to_string(),
        });
    }
    PlatformMandateRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "platform_mandate".to_string(),
            id: mandate_id.to_string(),
        })
}

pub async fn list_mandates(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    shop_id: &ShopId,
) -> Result<Vec<PlatformMandateDto>, EngineError> {
    guard_tenant_self_serve(ctx, shop_id, "platform_mandate", "read")?;
    PlatformMandateRepository::list_mandates_for_shop(store, shop_id).await
}

pub async fn unseal_mandate_token(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    mandate_id: &PlatformMandateId,
    keys: &PlatformCryptoKeys,
) -> Result<SecretString, EngineError> {
    let (_dto, tok_sealed, _) =
        PlatformMandateRepository::find_mandate_with_sealed_secrets(store, shop_id, mandate_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_mandate".to_string(),
                id: mandate_id.to_string(),
            })?;
    let sealed = tok_sealed.ok_or_else(|| {
        EngineError::Permanent("Missing sealed provider_mandate_token".to_string())
    })?;
    unseal_secret_v2(
        &keys.master_seal_key,
        &format!("pb_mandate_tok:{shop_id}:{mandate_id}"),
        &sealed,
    )
}
