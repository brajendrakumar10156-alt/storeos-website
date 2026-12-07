//! Partner Registration (AES-GCM & Blind-Index PAN), 3-Tier GMV Fee Precedence,
//! Commission Superseding & Floor Proportional Refund Reversals (`service_fees.rs`).

use crate::engine_fees_tds::{compute_platform_fee_minor, compute_proportional_reversal};
use crate::inputs::{
    RecordOrderFeeInput, RegisterPlatformPartnerInput, ReverseOrderFeeInput,
    UpsertPlatformFeeRuleInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformFeeMode, PlatformFeeScope, PlatformLedgerStatus,
};
use crate::models_ledger::{
    PlatformFeeLedgerEntryDto, PlatformFeeRuleDto, PlatformFeeTierSlab, PlatformPartnerDto,
};
use crate::repository_ledger::PlatformLedgerRepository;
use crate::repository_subs::PlatformSubscriptionRepository;
use crate::service_helpers::{commit_pb_named_mutation, guard_operator_write, make_audit_event};
use crate::validators::{validate_fee_rule_input, validate_opt_pan};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    EngineError, Paise, PlatformFeeLedgerId, PlatformPartnerId, RequestContext, SecretString,
};
use storeos_mod_common::{require_non_empty, sanitize_slug};
use storeos_tax::validators::mask_tax_identifier;

fn scope_rank(scope: PlatformFeeScope) -> u8 {
    match scope {
        PlatformFeeScope::TenantGateway => 4,
        PlatformFeeScope::Tenant => 3,
        PlatformFeeScope::Plan => 2,
        PlatformFeeScope::Global => 1,
    }
}

fn calc_bps_half_up_local(base: i64, bps: u32) -> Result<i64, EngineError> {
    if base <= 0 || bps == 0 {
        return Ok(0);
    }
    let val = i128::from(base)
        .checked_mul(i128::from(bps))
        .and_then(|v| v.checked_add(5_000))
        .and_then(|v| v.checked_div(10_000))
        .ok_or(EngineError::MathOverflow)?;
    i64::try_from(val).map_err(|_| EngineError::MathOverflow)
}

pub async fn register_platform_partner(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &PlatformCryptoKeys,
    input: RegisterPlatformPartnerInput,
    now_ms: i64,
) -> Result<PlatformPartnerDto, EngineError> {
    guard_operator_write(ctx, "platform_partner", "create")?;
    if input.default_share_bps > 10_000 {
        return Err(EngineError::Validation {
            code: "INVALID_SHARE_BPS",
            message: "default_share_bps must lie in 0..=10000".to_string(),
        });
    }
    let slug = sanitize_slug(&input.slug, "INVALID_PARTNER_SLUG", 64)?;
    let legal_name = require_non_empty(&input.legal_name, "INVALID_LEGAL_NAME", "Legal name", 160)?;
    let (clean_pan_opt, entity_kind_opt) = validate_opt_pan(input.pan_number.as_deref())?;
    let partner_id = PlatformPartnerId::new();

    let pan_hmac = clean_pan_opt
        .as_deref()
        .map(|p| {
            compute_hmac_sha256_hex(
                keys.hmac_index_key.expose_secret().as_bytes(),
                format!("pb_partner_pan:{p}").as_bytes(),
            )
        })
        .transpose()?;
    let pan_masked = clean_pan_opt.as_deref().map(mask_tax_identifier);

    let sealed_acct = input
        .raw_payout_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            seal_secret_v2(
                &keys.master_seal_key,
                &format!("pb_partner_acct:{partner_id}"),
                &SecretString::new(raw.to_string()),
            )
        })
        .transpose()?;

    let dto = PlatformPartnerDto {
        id: partner_id,
        shop_id: input.shop_id,
        partner_kind: input.partner_kind,
        slug,
        legal_name,
        default_share_bps: input.default_share_bps,
        platform_take_bps: 10_000 - input.default_share_bps,
        min_payout_minor: input.min_payout_minor.unwrap_or(Paise::ZERO),
        receivable_balance_minor: Paise::ZERO,
        tds_section: input.tds_section.unwrap_or_else(|| "194O".to_string()),
        tds_rate_bps: input.tds_rate_bps.unwrap_or(100),
        no_pan_tds_rate_bps: input.no_pan_tds_rate_bps.unwrap_or(500),
        pan_masked,
        pan_entity_kind: entity_kind_opt,
        status: "ACTIVE".to_string(),
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let stmt = PlatformLedgerRepository::insert_partner_stmt(
        &dto,
        pan_hmac.as_deref(),
        sealed_acct.as_deref(),
    );
    let audit = make_audit_event(
        ctx,
        &ctx.shop_id,
        "platform_partner.registered",
        format!("Registered partner '{}' ({} bps share)", dto.slug, dto.default_share_bps),
        json!({ "partner_id": dto.id, "share_bps": dto.default_share_bps }),
        now_ms,
    );
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        ("platform_billing.partner_registered", json!({ "partner_id": dto.id })),
        now_ms,
    )
    .await?;
    Ok(dto)
}

pub async fn upsert_fee_rule(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertPlatformFeeRuleInput,
    now_ms: i64,
) -> Result<PlatformFeeRuleDto, EngineError> {
    guard_operator_write(ctx, "platform_fee_rule", "create")?;
    validate_fee_rule_input(&input)?;
    let rule = PlatformFeeRuleDto {
        id: format!("pfr_{}", storeos_kernel::types::UlidId::new()),
        scope_kind: input.scope_kind,
        shop_id: input.shop_id,
        plan_key: input.plan_key.map(|k| k.trim().to_ascii_lowercase()),
        gateway_id: input.gateway_id.map(|g| g.trim().to_ascii_lowercase()),
        priority: input.priority,
        fee_mode: input.fee_mode,
        fee_bps: input.fee_bps,
        flat_minor: input.flat_minor,
        min_fee_minor: input.min_fee_minor,
        max_fee_minor: input.max_fee_minor,
        tiers: input.tiers,
        currency_code: input.currency_code,
        basis_include_tax: input.basis_include_tax,
        basis_include_shipping: input.basis_include_shipping,
        promo_bearer: input
            .promo_bearer
            .unwrap_or_else(|| "SELLER".to_string())
            .to_ascii_uppercase(),
        fee_gst_rate_bps: input.fee_gst_rate_bps,
        is_active: true,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let stmt = PlatformLedgerRepository::insert_fee_rule_stmt(&rule)?;
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        ("platform_billing.fee_rule_upserted", json!({ "rule_id": rule.id })),
        now_ms,
    )
    .await?;
    Ok(rule)
}

pub async fn record_order_platform_fee(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: RecordOrderFeeInput,
    now_ms: i64,
) -> Result<PlatformFeeLedgerEntryDto, EngineError> {
    guard_operator_write(ctx, "platform_fee_rule", "update")?;
    if let Some(existing) =
        PlatformLedgerRepository::find_fee_entry_by_idem(store, &input.idempotency_key).await?
    {
        return Ok(existing);
    }

    let sub_opt = PlatformSubscriptionRepository::find_subscription_by_shop(store, &input.shop_id).await?;
    let overrides = PlatformSubscriptionRepository::find_overrides_by_shop(store, &input.shop_id).await?;
    let all_rules = PlatformLedgerRepository::list_active_fee_rules(store).await?;
    let norm_gw = input.gateway_id.as_deref().map(|g| g.trim().to_ascii_lowercase());
    let plan_key_ref = sub_opt.as_ref().map(|s| s.plan_key.as_str());

    let mut matching: Vec<&PlatformFeeRuleDto> = all_rules
        .iter()
        .filter(|r| {
            r.currency_code == input.currency_code
                && match r.scope_kind {
                    PlatformFeeScope::TenantGateway => {
                        r.shop_id.as_ref() == Some(&input.shop_id)
                            && r.gateway_id.as_deref() == norm_gw.as_deref()
                    }
                    PlatformFeeScope::Tenant => r.shop_id.as_ref() == Some(&input.shop_id),
                    PlatformFeeScope::Plan => r.plan_key.as_deref() == plan_key_ref,
                    PlatformFeeScope::Global => true,
                }
        })
        .collect();
    matching.sort_by(|a, b| {
        (scope_rank(b.scope_kind), b.priority, b.created_at_ms)
            .cmp(&(scope_rank(a.scope_kind), a.priority, a.created_at_ms))
    });
    let winning_rule = matching.first().copied();

    // 3-tier precedence: 1. Rule -> 2. Tenant Override -> 3. Plan Snapshot
    let (mode, fee_bps, flat_minor, min_cap, max_cap, tiers, inc_tax, inc_ship, promo_bearer, fee_gst_bps) =
        if let Some(rule) = winning_rule {
            (
                rule.fee_mode,
                rule.fee_bps,
                rule.flat_minor,
                rule.min_fee_minor,
                rule.max_fee_minor,
                rule.tiers.clone(),
                rule.basis_include_tax,
                rule.basis_include_shipping,
                rule.promo_bearer.as_str(),
                rule.fee_gst_rate_bps,
            )
        } else if let Some(ov_bps) = overrides.as_ref().and_then(|o| o.override_gmv_fee_bps) {
            (
                PlatformFeeMode::PercentBps,
                ov_bps,
                Paise::ZERO,
                None,
                None,
                Vec::new(),
                false,
                false,
                "SELLER",
                0,
            )
        } else if let Some(ref sub) = sub_opt {
            let p = &sub.plan_snapshot;
            let parsed_tiers: Vec<PlatformFeeTierSlab> =
                serde_json::from_str(&p.platform_fee_tiers_json).unwrap_or_default();
            (
                p.platform_fee_mode,
                p.platform_fee_bps,
                p.platform_fee_flat_minor,
                p.platform_fee_min_minor,
                p.platform_fee_max_minor,
                parsed_tiers,
                false,
                false,
                "SELLER",
                0,
            )
        } else {
            (PlatformFeeMode::None, 0, Paise::ZERO, None, None, Vec::new(), false, false, "SELLER", 0)
        };

    let mut basis = input.item_subtotal_minor.0;
    if inc_tax { basis = basis.saturating_add(input.tax_minor.0); }
    if inc_ship { basis = basis.saturating_add(input.shipping_minor.0); }
    if promo_bearer != "PLATFORM" {
        basis = basis.saturating_sub(input.platform_promo_discount_minor.0);
    }
    let basis = basis.max(0);

    let platform_fee = compute_platform_fee_minor(
        mode,
        Paise(basis),
        input.qty,
        fee_bps,
        flat_minor,
        min_cap,
        max_cap,
        &tiers,
    )?;
    let fee_tax = calc_bps_half_up_local(platform_fee.0, fee_gst_bps)?;

    let partner_share = if let Some(ref pid) = input.partner_id {
        let partner = PlatformLedgerRepository::find_partner_by_id(store, pid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "platform_partner".to_string(),
                id: pid.to_string(),
            })?;
        let share_bps = input.partner_share_bps_override.unwrap_or(partner.default_share_bps);
        if share_bps > 10_000 {
            return Err(EngineError::Validation {
                code: "INVALID_PARTNER_SHARE_BPS",
                message: "partner_share_bps_override must be <= 10000".into(),
            });
        }
        calc_bps_half_up_local(basis, share_bps)?
    } else {
        0
    };

    let entry_kind = input
        .entry_kind
        .unwrap_or_else(|| "ORDER_FEE".to_string())
        .to_ascii_uppercase();
    let entry = PlatformFeeLedgerEntryDto {
        id: PlatformFeeLedgerId::new(),
        shop_id: input.shop_id.clone(),
        partner_id: input.partner_id,
        entry_kind: entry_kind.clone(),
        source_ref_type: "ORDER".to_string(),
        source_ref_id: input.order_id.clone(),
        idempotency_key: input.idempotency_key,
        currency_code: input.currency_code,
        gross_minor: basis,
        platform_fee_minor: platform_fee.0,
        partner_share_minor: partner_share,
        fee_tax_minor: fee_tax,
        fx_rate_bps: input.fx_rate_bps.unwrap_or(100),
        payout_batch_id: None,
        status: PlatformLedgerStatus::Pending,
        created_at_ms: now_ms,
    };

    // Atomically mark any prior unbatched PENDING fee entry on this order as SUPERSEDED
    let stmts = vec![
        PlatformLedgerRepository::supersede_unbatched_order_fees_stmt(
            &input.shop_id,
            &input.order_id,
            &entry_kind,
        ),
        PlatformLedgerRepository::insert_fee_ledger_stmt(&entry),
    ];
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        stmts,
        None,
        ("platform_billing.fee_ledger_recorded", json!({ "order_id": input.order_id, "fee_minor": platform_fee.0 })),
        now_ms,
    )
    .await?;
    Ok(entry)
}

pub async fn reverse_order_fee_on_refund(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ReverseOrderFeeInput,
    now_ms: i64,
) -> Result<PlatformFeeLedgerEntryDto, EngineError> {
    guard_operator_write(ctx, "platform_fee_rule", "update")?;
    if let Some(existing) =
        PlatformLedgerRepository::find_fee_entry_by_idem(store, &input.idempotency_key).await?
    {
        return Ok(existing);
    }
    let originals = PlatformLedgerRepository::list_non_superseded_order_fee_entries(
        store,
        &input.shop_id,
        &input.order_id,
    )
    .await?;
    let orig = originals.first().ok_or_else(|| EngineError::NotFound {
        entity: "platform_fee_ledger_entry".to_string(),
        id: input.order_id.clone(),
    })?;
    let (rev_fee, rev_share) = compute_proportional_reversal(
        orig.platform_fee_minor,
        orig.partner_share_minor,
        input.refund_amount_minor.0,
        input.order_gross_minor.0,
    )?;
    let (rev_tax, _) = compute_proportional_reversal(
        orig.fee_tax_minor,
        0,
        input.refund_amount_minor.0,
        input.order_gross_minor.0,
    )?;

    let rev_entry = PlatformFeeLedgerEntryDto {
        id: PlatformFeeLedgerId::new(),
        shop_id: input.shop_id.clone(),
        partner_id: orig.partner_id.clone(),
        entry_kind: "FEE_REVERSAL".to_string(),
        source_ref_type: "REFUND".to_string(),
        source_ref_id: format!("{}:{}", input.order_id, input.refund_id),
        idempotency_key: input.idempotency_key,
        currency_code: orig.currency_code,
        gross_minor: -input.refund_amount_minor.0,
        platform_fee_minor: -rev_fee,
        partner_share_minor: -rev_share,
        fee_tax_minor: -rev_tax,
        fx_rate_bps: orig.fx_rate_bps,
        payout_batch_id: None,
        status: PlatformLedgerStatus::Pending,
        created_at_ms: now_ms,
    };
    let stmt = PlatformLedgerRepository::insert_fee_ledger_stmt(&rev_entry);
    commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        None,
        ("platform_billing.fee_reversed", json!({ "refund_id": input.refund_id })),
        now_ms,
    )
    .await?;
    Ok(rev_entry)
}
