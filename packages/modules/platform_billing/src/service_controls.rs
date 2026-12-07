//! Platform-wide global feature flags, FX, Seller GST/LUT & RBI defaults (`service_controls.rs`).

use crate::inputs::UpsertGlobalControlsInput;
use crate::models::PlatformGlobalControlsDto;
use crate::repository::PlatformBillingRepository;
use crate::service_helpers::{
    commit_pb_named_mutation, guard_operator_read, guard_operator_write, make_audit_event,
};
use crate::validators::{
    validate_gst_rate_bps, validate_rbi_policy_bounds, validate_tax_party_fields,
};
use serde_json::json;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, RequestContext};
use storeos_mod_common::{clean_metadata_map, require_non_empty};
use storeos_tax::validators::validate_gst_hsn_sac;

pub async fn get_global_controls(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    now_ms: i64,
) -> Result<PlatformGlobalControlsDto, EngineError> {
    guard_operator_read(ctx, "platform_controls")?;
    PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await
}

pub async fn update_global_controls(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertGlobalControlsInput,
    now_ms: i64,
) -> Result<PlatformGlobalControlsDto, EngineError> {
    guard_operator_write(ctx, "platform_controls", "update")?;
    let mut ctrl = PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await?;
    let expected_ver = ctrl.version;

    if let Some(v) = input.self_signup_enabled { ctrl.self_signup_enabled = v; }
    if let Some(v) = input.turnstile_required_on_signup { ctrl.turnstile_required_on_signup = v; }
    if let Some(v) = input.allow_new_free_trials { ctrl.allow_new_free_trials = v; }
    if let Some(v) = input.allow_ai_generation { ctrl.allow_ai_generation = v; }
    if let Some(v) = input.allow_custom_domains { ctrl.allow_custom_domains = v; }
    if let Some(v) = input.maintenance_mode { ctrl.maintenance_mode = v; }
    if let Some(fx) = input.usd_inr_effective_rate_bps {
        if fx == 0 || fx > 10_000_000 {
            return Err(EngineError::Validation {
                code: "INVALID_FX_RATE",
                message: "usd_inr_effective_rate_bps must be positive".to_string(),
            });
        }
        ctrl.usd_inr_effective_rate_bps = fx;
    }
    if let Some(legal) = input.seller_legal_name {
        ctrl.seller_legal_name = require_non_empty(&legal, "INVALID_LEGAL_NAME", "Legal name", 160)?;
    }
    if let Some(st) = input.seller_state_code {
        let (_, clean_st, clean_gstin) = validate_tax_party_fields(
            "IN",
            Some(&st),
            input.seller_gstin.as_ref().and_then(|o| o.as_deref()),
        )?;
        ctrl.seller_state_code = clean_st;
        if input.seller_gstin.is_some() {
            ctrl.seller_gstin = clean_gstin;
        }
    } else if let Some(gstin_opt) = input.seller_gstin {
        let (_, _, clean_gstin) =
            validate_tax_party_fields("IN", Some(&ctrl.seller_state_code), gstin_opt.as_deref())?;
        ctrl.seller_gstin = clean_gstin;
    }
    if let Some(lut_opt) = input.seller_lut_number {
        ctrl.seller_lut_number = lut_opt
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
    }
    if let Some(from_opt) = input.seller_lut_valid_from_ms {
        ctrl.seller_lut_valid_from_ms = from_opt;
    }
    if let Some(until_opt) = input.seller_lut_valid_until_ms {
        ctrl.seller_lut_valid_until_ms = until_opt;
    }
    if let Some(sac) = input.default_sac_code {
        let cls = validate_gst_hsn_sac(&sac)?;
        if !cls.is_service {
            return Err(EngineError::Validation {
                code: "INVALID_SAAS_SAC",
                message: "default_sac_code must start with 99".to_string(),
            });
        }
        ctrl.default_sac_code = cls.code;
    }
    if let Some(bps) = input.default_gst_rate_bps {
        ctrl.default_gst_rate_bps = validate_gst_rate_bps(bps)?;
    }
    if let Some(g) = input.default_grace_period_days { ctrl.default_grace_period_days = g.min(90); }
    if let Some(d) = input.default_dunning_max_attempts { ctrl.default_dunning_max_attempts = d.clamp(1, 10); }
    if let Some(r) = input.default_require_rbi_pre_debit { ctrl.default_require_rbi_pre_debit = r; }
    if let Some(l) = input.default_pre_debit_lead_hours { ctrl.default_pre_debit_lead_hours = l; }
    if let Some(a) = input.default_auto_debit_afa_limit_minor { ctrl.default_auto_debit_afa_limit_minor = a; }
    validate_rbi_policy_bounds(
        ctrl.default_require_rbi_pre_debit,
        ctrl.default_pre_debit_lead_hours,
        ctrl.default_auto_debit_afa_limit_minor.0,
    )?;
    if let Some(sec) = input.default_tds_section {
        ctrl.default_tds_section = require_non_empty(&sec, "INVALID_TDS_SEC", "TDS section", 24)?;
    }
    if let Some(th) = input.default_tds_fy_threshold_minor {
        th.validate_d1_safe()?;
        ctrl.default_tds_fy_threshold_minor = th;
    }
    if let Some(r) = input.default_tds_rate_bps {
        if r > 10_000 {
            return Err(EngineError::Validation { code: "INVALID_TDS_BPS", message: "rate <= 10000".into() });
        }
        ctrl.default_tds_rate_bps = r;
    }
    if let Some(r) = input.default_no_pan_tds_rate_bps {
        if r > 10_000 {
            return Err(EngineError::Validation { code: "INVALID_TDS_BPS", message: "rate <= 10000".into() });
        }
        ctrl.default_no_pan_tds_rate_bps = r;
    }
    if let Some(m) = input.metadata {
        let (clean, _) = clean_metadata_map(Some(m))?;
        ctrl.metadata = clean;
    }
    ctrl.updated_at_ms = now_ms;

    let stmt = PlatformBillingRepository::update_global_controls_stmt(&ctrl, expected_ver)?;
    let audit = make_audit_event(
        ctx,
        &ctx.shop_id,
        "platform_controls.updated",
        "Updated platform global controls",
        json!({ "version": expected_ver + 1 }),
        now_ms,
    );
    let res = commit_pb_named_mutation(
        store,
        sink,
        ctx,
        vec![stmt],
        Some(audit),
        ("platform_billing.controls_updated", json!({ "version": expected_ver + 1 })),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Global controls version conflict; retry".to_string(),
        });
    }
    PlatformBillingRepository::get_or_init_global_controls(store, now_ms).await
}
