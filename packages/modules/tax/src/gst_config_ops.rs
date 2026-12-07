//! `TaxConfig` & `TaxGstinProfile` persistence operations for `GstService`.

use crate::decoders::{opt_i64_sql, opt_text_sql};
use crate::models_gst::{TaxConfigDto, TaxGstinProfileDto};
use crate::models_gst_inputs::{SaveTaxConfigInput, UpsertGstinProfileInput};
use crate::repository_gst::GstRepository;
use crate::validators::{
    normalize_opt_province, validate_doc_number_rule46b, validate_fiscal_year, validate_gst_hsn_sac,
    validate_pincode_6, validate_rate_ppm,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, RequestContext, TaxGstinProfileId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_write, require_non_empty, OutboxMutation,
};
use storeos_region::validate_gstin_15_mod36;

pub(crate) async fn save_tax_config_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: SaveTaxConfigInput,
    now_ms: i64,
) -> Result<TaxConfigDto, EngineError> {
    guard_owner_or_admin(ctx, &ctx.shop_id, "tax_config", "update")?;
    validate_rate_ppm(input.composition_rate_ppm)?;
    let seller_state_code =
        normalize_opt_province("IN", input.seller_state_code.as_deref(), false)?;
    let sac = validate_gst_hsn_sac(&input.shipping_sac_code)?;
    if !sac.is_service {
        return Err(EngineError::Validation {
            code: "INVALID_SHIPPING_SAC",
            message: "shipping_sac_code must be a 99* SAC service code".to_string(),
        });
    }
    if input.annual_turnover_minor < 0
        || input.eway_threshold_minor < 0
        || input.einvoice_turnover_threshold_minor < 0
        || input.b2cl_threshold_minor < 0
        || input.cash_rounding_interval_minor < 0
        || input.fixed_shipping_tax_bps < 0
    {
        return Err(EngineError::Validation {
            code: "NEGATIVE_TAX_CONFIG_VALUE",
            message: "Thresholds and rates must be non-negative".to_string(),
        });
    }

    let existing = GstRepository::find_tax_config(store, &ctx.shop_id).await?;
    let is_update = existing.is_some();
    let next_ver = existing.as_ref().map_or(1, |c| c.version + 1);
    let stmts = if let Some(prev) = existing {
        vec![
            SqlStmt::new(
                "UPDATE tax_configs SET
                    gst_mode = ?, composition_rate_ppm = ?, default_gstin_profile_id = ?, seller_state_code = ?,
                    annual_turnover_minor = ?, eway_threshold_minor = ?, einvoice_turnover_threshold_minor = ?,
                    require_verified_gstin = ?, enable_tcs_tds = ?, b2cl_threshold_minor = ?, rounding_mode = ?,
                    cash_rounding_interval_minor = ?, shipping_tax_strategy = ?, fixed_shipping_tax_bps = ?,
                    shipping_sac_code = ?, seller_upi_vpa = ?, version = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND version = ?",
                vec![
                    input.gst_mode.as_str().into(), input.composition_rate_ppm.into(),
                    input.default_gstin_profile_id.as_ref().map_or(SqlValue::Null, Into::into),
                    opt_text_sql(seller_state_code.as_deref()), input.annual_turnover_minor.into(),
                    input.eway_threshold_minor.into(), input.einvoice_turnover_threshold_minor.into(),
                    i64::from(input.require_verified_gstin).into(), i64::from(input.enable_tcs_tds).into(),
                    input.b2cl_threshold_minor.into(), input.rounding_mode.as_str().into(),
                    input.cash_rounding_interval_minor.into(), input.shipping_tax_strategy.as_str().into(),
                    input.fixed_shipping_tax_bps.into(), sac.code.clone().into(),
                    opt_text_sql(input.seller_upi_vpa.as_deref()), next_ver.into(), now_ms.into(),
                    (&ctx.shop_id).into(), prev.version.into(),
                ],
            ),
            SqlStmt::new(
                "INSERT INTO tax_configs (shop_id, gst_mode, shipping_sac_code, version, updated_at_ms)
                 SELECT shop_id, gst_mode, shipping_sac_code, version, updated_at_ms
                 FROM tax_configs WHERE shop_id = ? AND changes() = 0",
                vec![(&ctx.shop_id).into()],
            ),
        ]
    } else {
        vec![SqlStmt::new(
            "INSERT INTO tax_configs (
                shop_id, gst_mode, composition_rate_ppm, default_gstin_profile_id, seller_state_code,
                annual_turnover_minor, eway_threshold_minor, einvoice_turnover_threshold_minor,
                require_verified_gstin, enable_tcs_tds, b2cl_threshold_minor, rounding_mode,
                cash_rounding_interval_minor, shipping_tax_strategy, fixed_shipping_tax_bps,
                shipping_sac_code, seller_upi_vpa, version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
            vec![
                (&ctx.shop_id).into(), input.gst_mode.as_str().into(), input.composition_rate_ppm.into(),
                input.default_gstin_profile_id.as_ref().map_or(SqlValue::Null, Into::into),
                opt_text_sql(seller_state_code.as_deref()), input.annual_turnover_minor.into(),
                input.eway_threshold_minor.into(), input.einvoice_turnover_threshold_minor.into(),
                i64::from(input.require_verified_gstin).into(), i64::from(input.enable_tcs_tds).into(),
                input.b2cl_threshold_minor.into(), input.rounding_mode.as_str().into(),
                input.cash_rounding_interval_minor.into(), input.shipping_tax_strategy.as_str().into(),
                input.fixed_shipping_tax_bps.into(), sac.code.clone().into(),
                opt_text_sql(input.seller_upi_vpa.as_deref()), now_ms.into(),
            ],
        )]
    };

    let mutation = OutboxMutation::named(
        "tax.config.saved",
        json!({ "shop_id": ctx.shop_id, "gst_mode": input.gst_mode.as_str(), "version": next_ver }),
    );
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if is_update && res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "TaxConfig modified concurrently".to_string() });
    }

    Ok(TaxConfigDto {
        shop_id: ctx.shop_id.clone(), gst_mode: input.gst_mode,
        composition_rate_ppm: input.composition_rate_ppm,
        default_gstin_profile_id: input.default_gstin_profile_id,
        seller_state_code, annual_turnover_minor: input.annual_turnover_minor,
        eway_threshold_minor: input.eway_threshold_minor,
        einvoice_turnover_threshold_minor: input.einvoice_turnover_threshold_minor,
        require_verified_gstin: input.require_verified_gstin, enable_tcs_tds: input.enable_tcs_tds,
        b2cl_threshold_minor: input.b2cl_threshold_minor, rounding_mode: input.rounding_mode,
        cash_rounding_interval_minor: input.cash_rounding_interval_minor,
        shipping_tax_strategy: input.shipping_tax_strategy,
        fixed_shipping_tax_bps: input.fixed_shipping_tax_bps, shipping_sac_code: sac.code,
        seller_upi_vpa: input.seller_upi_vpa, version: next_ver, updated_at_ms: now_ms,
    })
}

pub(crate) async fn upsert_gstin_profile_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertGstinProfileInput,
    now_ms: i64,
) -> Result<TaxGstinProfileDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_config", "update")?;
    let gstin = validate_gstin_15_mod36(&input.gstin)?;
    let state_code = gstin.get(..2).unwrap_or("27").to_string();
    let pan_number = gstin.get(2..12).unwrap_or("").to_string();
    let legal_name = require_non_empty(&input.legal_name, "INVALID_LEGAL_NAME", "legal_name", 160)?;
    let addr1 = require_non_empty(&input.address_line_1, "INVALID_ADDRESS", "address_line_1", 200)?;
    let city = require_non_empty(&input.city, "INVALID_CITY", "city", 80)?;
    let pincode = validate_pincode_6(&input.pincode)?;
    let fiscal_year = validate_fiscal_year(&input.fiscal_year)?;
    let inv_prefix = validate_doc_number_rule46b(&input.invoice_prefix)?;
    let cn_prefix = validate_doc_number_rule46b(&input.credit_note_prefix)?;
    if let (Some(f), Some(t)) = (input.lut_valid_from_ms, input.lut_valid_to_ms) && f > t {
        return Err(EngineError::Validation { code: "INVALID_LUT_DATES", message: "lut_valid_from_ms > lut_valid_to_ms".to_string() });
    }

    let existing = GstRepository::find_gstin_profile_by_scope(
        store, &ctx.shop_id, input.seller_id.as_ref(), &gstin, &fiscal_year,
    ).await?;
    let is_update = existing.is_some();

    let (stmts, dto) = if let Some(prev) = existing {
        let next_v = prev.version + 1;
        let s1 = SqlStmt::new(
            "UPDATE tax_gstin_profiles SET
                location_id = ?, legal_name = ?, trade_name = ?, address_line_1 = ?,
                address_line_2 = ?, city = ?, pincode = ?, lut_number = ?, lut_valid_from_ms = ?,
                lut_valid_to_ms = ?, invoice_prefix = ?, credit_note_prefix = ?,
                version = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                opt_text_sql(input.location_id.as_deref()), legal_name.clone().into(),
                opt_text_sql(input.trade_name.as_deref()), addr1.clone().into(),
                opt_text_sql(input.address_line_2.as_deref()), city.clone().into(),
                pincode.clone().into(), opt_text_sql(input.lut_number.as_deref()),
                opt_i64_sql(input.lut_valid_from_ms), opt_i64_sql(input.lut_valid_to_ms),
                inv_prefix.clone().into(), cn_prefix.clone().into(), next_v.into(),
                now_ms.into(), (&ctx.shop_id).into(), (&prev.id).into(), prev.version.into(),
            ],
        );
        let s2 = SqlStmt::new(
            "INSERT INTO tax_gstin_profiles (id, shop_id, gstin, pan_number, legal_name, address_line_1, city, pincode, state_code, fiscal_year, updated_at_ms)
             SELECT id, shop_id, gstin, pan_number, legal_name, address_line_1, city, pincode, state_code, fiscal_year, updated_at_ms
             FROM tax_gstin_profiles WHERE shop_id = ? AND id = ? AND changes() = 0",
            vec![(&ctx.shop_id).into(), (&prev.id).into()],
        );
        let mut dto = prev;
        dto.location_id = input.location_id; dto.legal_name = legal_name; dto.trade_name = input.trade_name;
        dto.address_line_1 = addr1; dto.address_line_2 = input.address_line_2; dto.city = city;
        dto.pincode = pincode; dto.lut_number = input.lut_number; dto.lut_valid_from_ms = input.lut_valid_from_ms;
        dto.lut_valid_to_ms = input.lut_valid_to_ms; dto.invoice_prefix = inv_prefix;
        dto.credit_note_prefix = cn_prefix; dto.version = next_v; dto.updated_at_ms = now_ms;
        (vec![s1, s2], dto)
    } else {
        let id = TaxGstinProfileId::new();
        let s = SqlStmt::new(
            "INSERT INTO tax_gstin_profiles (
                id, shop_id, seller_id, location_id, gstin, pan_number, legal_name, trade_name,
                address_line_1, address_line_2, city, pincode, state_code, lut_number,
                lut_valid_from_ms, lut_valid_to_ms, fiscal_year, invoice_prefix, credit_note_prefix,
                next_invoice_seq, next_cn_seq, is_active, version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 1, 1, 1, ?)",
            vec![
                (&id).into(), (&ctx.shop_id).into(),
                input.seller_id.as_ref().map_or(SqlValue::Null, Into::into),
                opt_text_sql(input.location_id.as_deref()), gstin.clone().into(),
                pan_number.clone().into(), legal_name.clone().into(),
                opt_text_sql(input.trade_name.as_deref()), addr1.clone().into(),
                opt_text_sql(input.address_line_2.as_deref()), city.clone().into(),
                pincode.clone().into(), state_code.clone().into(),
                opt_text_sql(input.lut_number.as_deref()), opt_i64_sql(input.lut_valid_from_ms),
                opt_i64_sql(input.lut_valid_to_ms), fiscal_year.clone().into(),
                inv_prefix.clone().into(), cn_prefix.clone().into(), now_ms.into(),
            ],
        );
        let dto = TaxGstinProfileDto {
            id, shop_id: ctx.shop_id.clone(), seller_id: input.seller_id,
            location_id: input.location_id, gstin, pan_number, legal_name,
            trade_name: input.trade_name, address_line_1: addr1,
            address_line_2: input.address_line_2, city, pincode, state_code,
            lut_number: input.lut_number, lut_valid_from_ms: input.lut_valid_from_ms,
            lut_valid_to_ms: input.lut_valid_to_ms, fiscal_year, invoice_prefix: inv_prefix,
            credit_note_prefix: cn_prefix, next_invoice_seq: 1, next_cn_seq: 1,
            is_active: true, version: 1, updated_at_ms: now_ms,
        };
        (vec![s], dto)
    };

    let mutation = OutboxMutation::named(
        "tax.gstin_profile.upserted",
        json!({ "shop_id": ctx.shop_id, "id": dto.id, "gstin": dto.gstin, "fy": dto.fiscal_year }),
    );
    let res = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    if is_update && res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "TaxGstinProfile modified concurrently".to_string() });
    }
    Ok(dto)
}
