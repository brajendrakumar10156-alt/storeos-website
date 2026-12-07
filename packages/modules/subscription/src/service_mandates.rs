//! Zero-Plaintext Sealed e-Mandate Vault (`service_mandates.rs`).

use crate::inputs::RegisterMandateInput;
use crate::models::{MandateStatus, SubscriptionCryptoKeys, SubscriptionMandateDto};
use crate::repository::{opt_i64_sql, opt_str_sql, SubscriptionRepository};
use crate::service::{assert_sub_customer_scope, guard_sub_read, guard_sub_write};
use crate::validators::validate_mandate_transition;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::{compute_hmac_sha256_hex, sha256_hex};
use storeos_kernel::types::{
    CustomerId, EngineError, Paise, RequestContext, SecretString, ShopId, SubscriptionMandateId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, is_storefront_actor, require_non_empty,
    OutboxMutation,
};

pub async fn register_mandate(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    keys: &SubscriptionCryptoKeys, input: RegisterMandateInput, now_ms: i64,
) -> Result<SubscriptionMandateDto, EngineError> {
    assert_sub_customer_scope(ctx, &input.customer_id, "register_mandate")?;
    guard_sub_write(ctx, "store_subscription_mandate", "subscription_mandate", "create")?;
    if is_storefront_actor(&ctx.actor) && input.activate_immediately {
        return Err(EngineError::Forbidden {
            resource: "subscription".into(),
            operation: "storefront_direct_mandate_activation_denied".into(),
        });
    }
    let _ = SubscriptionRepository::verify_store_and_customer_active(store, &ctx.shop_id, &input.customer_id).await?;
    let provider_id = require_non_empty(&input.provider_id, "INVALID_PROVIDER_ID", "provider_id", 64)?.to_ascii_lowercase();
    let masked = require_non_empty(&input.masked_instrument, "INVALID_MASKED_INSTRUMENT", "masked_instrument", 128)?;
    let raw_ref = require_non_empty(&input.provider_mandate_ref, "INVALID_MANDATE_REF", "provider_mandate_ref", 160)?;
    if input.provider_mandate_token.expose_secret().trim().is_empty() {
        return Err(EngineError::Validation { code: "EMPTY_MANDATE_TOKEN", message: "provider_mandate_token required".into() });
    }
    input.max_amount_minor.validate_d1_safe()?;
    if input.max_amount_minor.0 <= 0 {
        return Err(EngineError::Validation { code: "INVALID_MANDATE_CAP", message: "max_amount_minor must be positive".into() });
    }
    let (metadata, meta_json) = clean_metadata_map(Some(input.metadata))?;

    let mandate_id = SubscriptionMandateId::new();
    let sealed_token = seal_secret_v2(
        &keys.master_seal_key,
        &format!("sub_mandate_tok:{}:{mandate_id}", ctx.shop_id),
        &input.provider_mandate_token,
    )?;
    let sealed_cust = input
        .provider_customer_id
        .as_ref()
        .filter(|s| !s.expose_secret().trim().is_empty())
        .map(|s| seal_secret_v2(&keys.master_seal_key, &format!("sub_mandate_cust:{}:{mandate_id}", ctx.shop_id), s))
        .transpose()?;
    let ref_hmac = compute_hmac_sha256_hex(
        keys.hmac_index_key.expose_secret().as_bytes(),
        format!("sub_mandate_ref:{}:{provider_id}:{raw_ref}", ctx.shop_id).as_bytes(),
    )?;
    let ip_hash = input
        .customer_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|ip| sha256_hex(ip.as_bytes()));

    let status = if input.activate_immediately { MandateStatus::Active } else { MandateStatus::PendingAuth };
    let accepted_at = if input.activate_immediately { Some(now_ms) } else { None };
    let freq = input
        .frequency_hint
        .map(|f| require_non_empty(&f, "INVALID_FREQ_HINT", "frequency_hint", 40))
        .transpose()?
        .unwrap_or_else(|| "AS_PRESENTED".to_string());

    let dto = SubscriptionMandateDto {
        id: mandate_id,
        shop_id: ctx.shop_id.clone(),
        customer_id: input.customer_id,
        provider_id,
        mandate_kind: input.mandate_kind,
        usage_mode: input.usage_mode,
        status,
        masked_instrument: masked,
        currency_code: input.currency_code,
        max_amount_minor: input.max_amount_minor,
        total_debited_minor: Paise::ZERO,
        debit_count: 0,
        frequency_hint: freq,
        starts_at_ms: now_ms,
        valid_until_ms: input.valid_until_ms,
        customer_accepted_at_ms: accepted_at,
        revoked_at_ms: None,
        revoke_reason: None,
        last_debited_at_ms: None,
        metadata,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };

    let stmt = SqlStmt::new(
        "INSERT INTO subscription_mandates (
            id, shop_id, customer_id, provider_id, mandate_kind, usage_mode, status,
            provider_mandate_ref_hmac, provider_mandate_token_sealed, provider_customer_id_sealed,
            masked_instrument, currency_code, max_amount_minor, total_debited_minor, debit_count,
            frequency_hint, starts_at_ms, valid_until_ms, customer_accepted_at_ms, customer_ip_hash,
            revoked_at_ms, revoke_reason, last_debited_at_ms, metadata_json, version, created_at_ms, updated_at_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?, 1, ?, ?)",
        vec![
            (&dto.id).into(), (&dto.shop_id).into(), (&dto.customer_id).into(), dto.provider_id.as_str().into(),
            dto.mandate_kind.as_str().into(), dto.usage_mode.as_str().into(), dto.status.as_str().into(),
            ref_hmac.into(), sealed_token.into(), opt_str_sql(sealed_cust.as_deref()),
            dto.masked_instrument.as_str().into(), dto.currency_code.as_str().into(), dto.max_amount_minor.0.into(),
            dto.frequency_hint.as_str().into(), dto.starts_at_ms.into(), opt_i64_sql(dto.valid_until_ms),
            opt_i64_sql(dto.customer_accepted_at_ms), opt_str_sql(ip_hash.as_deref()), meta_json.into(),
            now_ms.into(), now_ms.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "subscription_mandate.registered",
        json!({ "shop_id": ctx.shop_id, "mandate_id": dto.id, "status": dto.status.as_str() }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
    Ok(dto)
}

pub async fn activate_mandate(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    mandate_id: &SubscriptionMandateId, expected_version: i64, now_ms: i64,
) -> Result<SubscriptionMandateDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden { resource: "subscription".into(), operation: "activate_mandate".into() });
    }
    guard_sub_write(ctx, "store_subscription_mandate", "subscription_mandate", "update")?;
    let m = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mandate_id.to_string() })?;
    validate_mandate_transition(m.status, MandateStatus::Active)?;
    if m.version != expected_version {
        return Err(EngineError::Conflict { message: "Mandate version mismatch".into() });
    }
    let stmt = SqlStmt::new(
        "UPDATE subscription_mandates SET status = 'ACTIVE', customer_accepted_at_ms = COALESCE(customer_accepted_at_ms, ?), version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
        vec![now_ms.into(), now_ms.into(), mandate_id.into(), (&ctx.shop_id).into(), expected_version.into()],
    );
    let res = commit_with_outbox(
        store, sink, ctx, vec![stmt],
        OutboxMutation::named("subscription_mandate.activated", json!({ "shop_id": ctx.shop_id, "mandate_id": mandate_id })),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "Concurrent mandate activation conflict".into() });
    }
    SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mandate_id.to_string() })
}

pub async fn revoke_mandate(
    store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
    mandate_id: &SubscriptionMandateId, expected_version: i64, reason: Option<String>, now_ms: i64,
) -> Result<SubscriptionMandateDto, EngineError> {
    guard_sub_write(ctx, "store_subscription_mandate", "subscription_mandate", "update")?;
    let m = SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mandate_id.to_string() })?;
    assert_sub_customer_scope(ctx, &m.customer_id, "revoke_mandate")?;
    validate_mandate_transition(m.status, MandateStatus::Revoked)?;
    if m.version != expected_version {
        return Err(EngineError::Conflict { message: "Mandate version mismatch".into() });
    }
    let clean_reason = reason.map(|r| r.trim().chars().take(240).collect::<String>());
    let stmt = SqlStmt::new(
        "UPDATE subscription_mandates SET status = 'REVOKED', revoked_at_ms = ?, revoke_reason = ?, version = version + 1, updated_at_ms = ? WHERE id = ? AND shop_id = ? AND version = ?",
        vec![now_ms.into(), opt_str_sql(clean_reason.as_deref()), now_ms.into(), mandate_id.into(), (&ctx.shop_id).into(), expected_version.into()],
    );
    let ev = DomainEvent::SubscriptionMandateRevoked {
        shop_id: ctx.shop_id.clone(),
        mandate_id: mandate_id.clone(),
        customer_id: m.customer_id,
    };
    let res = commit_with_outbox(store, sink, ctx, vec![stmt], OutboxMutation::from_event(ev)?, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "Concurrent mandate revoke conflict".into() });
    }
    SubscriptionRepository::find_mandate_by_id(store, &ctx.shop_id, mandate_id)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mandate_id.to_string() })
}

pub async fn list_customer_mandates(
    store: &dyn SqlStore, ctx: &RequestContext, customer_id: &CustomerId,
) -> Result<Vec<SubscriptionMandateDto>, EngineError> {
    guard_sub_read(ctx, "store_subscription_mandate", "subscription_mandate", "read")?;
    assert_sub_customer_scope(ctx, customer_id, "list_customer_mandates")?;
    SubscriptionRepository::list_customer_mandates(store, &ctx.shop_id, customer_id).await
}

pub async fn unseal_mandate_token(
    store: &dyn SqlStore, shop_id: &ShopId, mandate_id: &SubscriptionMandateId,
    keys: &SubscriptionCryptoKeys,
) -> Result<SecretString, EngineError> {
    let row = store
        .query_one_opt(
            "SELECT provider_mandate_token_sealed FROM subscription_mandates WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![shop_id.into(), mandate_id.into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "subscription_mandate".into(), id: mandate_id.to_string() })?;
    let sealed = row
        .get("provider_mandate_token_sealed")
        .and_then(|v| v.as_str())
        .ok_or_else(|| EngineError::Permanent("Missing sealed mandate token".into()))?;
    unseal_secret_v2(&keys.master_seal_key, &format!("sub_mandate_tok:{shop_id}:{mandate_id}"), sealed)
}
