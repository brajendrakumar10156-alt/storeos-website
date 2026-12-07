//! ShippingOption, Rule, Slab & PackageType CRUD service (`storeos-fulfillment`).

use crate::models::ShippingOptionDto;
use crate::models_inputs::{CreatePackageTypeInput, CreateShippingOptionInput};
use crate::models_logistics::PackageTypeDto;
use crate::providers_builtin::resolve_fulfillment_provider;
use crate::repository::FulfillmentCatalogRepository;
use crate::validators::{
    validate_json_metadata, validate_non_overlapping_slabs, validate_option_rule_syntax,
    validate_positive_dim_mm, validate_provider_id, validate_safe_paise,
    validate_volumetric_divisor,
};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, PackageTypeId, RequestContext, ShippingOptionId, ShippingOptionRuleId,
    ShippingPriceSlabId,
};
use storeos_mod_common::{guard_write, require_non_empty};

pub struct FulfillmentOptionService;

impl FulfillmentOptionService {
    pub async fn create_shipping_option(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateShippingOptionInput,
        now_ms: i64,
    ) -> Result<ShippingOptionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "shipping_option", "create")?;
        let name = require_non_empty(&input.name, "INVALID_OPTION_NAME", "ShippingOption", 96)?;
        let prov = validate_provider_id(&input.provider_id)?;
        let _ = resolve_fulfillment_provider(&prov)?;
        let flat_amt = validate_safe_paise(input.flat_amount_minor, "INVALID_FLAT_AMOUNT")?;
        let vol_div = validate_volumetric_divisor(input.volumetric_divisor)?;
        validate_non_overlapping_slabs(&input.slabs)?;
        validate_json_metadata(&input.metadata)?;

        let sz =
            FulfillmentCatalogRepository::find_service_zone(store, &ctx.shop_id, &input.service_zone_id)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "service_zone".into(),
                    id: input.service_zone_id.to_string(),
                })?;
        if let Some(ref pid) = input.shipping_profile_id {
            let prof = FulfillmentCatalogRepository::find_shipping_profile(store, &ctx.shop_id, pid)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "shipping_profile".into(),
                    id: pid.to_string(),
                })?;
            if let (Some(opt_s), Some(prof_s)) = (&input.seller_id, &prof.seller_id)
                && opt_s != prof_s
            {
                return Err(EngineError::Forbidden {
                    resource: "shipping_option".into(),
                    operation: "cross_seller_profile".into(),
                });
            }
        }
        if FulfillmentCatalogRepository::find_shipping_option_type(
            store,
            &ctx.shop_id,
            &input.shipping_option_type_id,
        )
        .await?
        .is_none()
        {
            return Err(EngineError::NotFound {
                entity: "shipping_option_type".into(),
                id: input.shipping_option_type_id.to_string(),
            });
        }

        let oid = ShippingOptionId::new();
        let data_s =
            serde_json::to_string(&input.data).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let meta_s = serde_json::to_string(&input.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let seller_eff = input.seller_id.or(sz.seller_id);

        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO shipping_options (id, shop_id, seller_id, service_zone_id, shipping_profile_id, shipping_option_type_id, provider_id, name, price_type, flat_amount_minor, currency_code, is_return, is_admin_only, is_tax_inclusive, is_locked_contract, override_cost_minor, volumetric_divisor, free_over_minor, min_weight_grams, max_weight_grams, min_order_total_minor, max_order_total_minor, estimated_min_days, estimated_max_days, data_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&oid).into(),
                (&ctx.shop_id).into(),
                seller_eff.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                (&input.service_zone_id).into(),
                input.shipping_profile_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                (&input.shipping_option_type_id).into(),
                prov.into(),
                name.into(),
                input.price_type.to_string().into(),
                flat_amt.into(),
                input.currency_code.as_str().into(),
                SqlValue::Bool(input.is_return),
                SqlValue::Bool(input.is_admin_only),
                SqlValue::Bool(input.is_tax_inclusive),
                SqlValue::Bool(input.is_locked_contract),
                input.override_cost_minor.map(|p| SqlValue::Int(p.0)).unwrap_or(SqlValue::Null),
                vol_div.into(),
                input.free_over_minor.map(|p| SqlValue::Int(p.0)).unwrap_or(SqlValue::Null),
                input.min_weight_grams.map(Into::into).unwrap_or(SqlValue::Null),
                input.max_weight_grams.map(Into::into).unwrap_or(SqlValue::Null),
                input.min_order_total_minor.map(|p| SqlValue::Int(p.0)).unwrap_or(SqlValue::Null),
                input.max_order_total_minor.map(|p| SqlValue::Int(p.0)).unwrap_or(SqlValue::Null),
                i64::from(input.estimated_min_days).into(),
                i64::from(input.estimated_max_days).into(),
                data_s.into(),
                meta_s.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for rule in input.rules {
            let (attr, norm_val) =
                validate_option_rule_syntax(&rule.attribute, rule.operator, &rule.value)?;
            let rid = ShippingOptionRuleId::new();
            let val_s =
                serde_json::to_string(&norm_val).map_err(|e| EngineError::Permanent(e.to_string()))?;
            stmts.push(SqlStmt::new(
                "INSERT INTO shipping_option_rules (id, shop_id, shipping_option_id, attribute, operator, value_json, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&rid).into(),
                    (&ctx.shop_id).into(),
                    (&oid).into(),
                    attr.into(),
                    rule.operator.to_string().into(),
                    val_s.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        for (idx, slab) in input.slabs.into_iter().enumerate() {
            let sid = ShippingPriceSlabId::new();
            let base = validate_safe_paise(slab.base_price_minor, "INVALID_SLAB_BASE")?;
            let unit = validate_safe_paise(slab.per_unit_price_minor, "INVALID_SLAB_UNIT")?;
            stmts.push(SqlStmt::new(
                "INSERT INTO shipping_price_slabs (id, shop_id, shipping_option_id, calc_basis, from_value_minor, to_value_minor, base_price_minor, per_unit_price_minor, unit_step_minor, margin_bps, fixed_margin_minor, sort_order, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&sid).into(),
                    (&ctx.shop_id).into(),
                    (&oid).into(),
                    slab.calc_basis.to_string().into(),
                    slab.from_value_minor.into(),
                    slab.to_value_minor.map(Into::into).unwrap_or(SqlValue::Null),
                    base.into(),
                    unit.into(),
                    slab.unit_step_minor.into(),
                    i64::from(slab.margin_bps).into(),
                    slab.fixed_margin_minor.into(),
                    i64::try_from(idx).unwrap_or(0).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        store.exec_batch_atomic(stmts).await?;
        FulfillmentCatalogRepository::find_shipping_option(store, &ctx.shop_id, &oid)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "shipping_option".into(),
                id: oid.to_string(),
            })
    }

    pub async fn create_package_type(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreatePackageTypeInput,
        now_ms: i64,
    ) -> Result<PackageTypeDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "package_type", "create")?;
        let name = require_non_empty(&input.name, "INVALID_PKG_NAME", "PackageType name", 64)?;
        let code = require_non_empty(&input.code, "INVALID_PKG_CODE", "PackageType code", 32)?;
        validate_positive_dim_mm(input.length_mm, "length_mm")?;
        validate_positive_dim_mm(input.width_mm, "width_mm")?;
        validate_positive_dim_mm(input.height_mm, "height_mm")?;
        if input.tare_weight_grams < 0 || input.max_weight_grams <= 0 {
            return Err(EngineError::Validation {
                code: "INVALID_PKG_WEIGHT",
                message: "tare_weight_grams >= 0 and max_weight_grams > 0 required".to_string(),
            });
        }
        let id = PackageTypeId::new();
        let mut stmts = Vec::new();
        if input.is_default {
            stmts.push(SqlStmt::new(
                "UPDATE package_types SET is_default = 0, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND is_default = 1 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into()],
            ));
        }
        stmts.push(SqlStmt::new(
            "INSERT INTO package_types (id, shop_id, name, code, length_mm, width_mm, height_mm, tare_weight_grams, max_weight_grams, max_l_plus_girth_mm, is_reusable, shipper_package_code, is_default, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                name.into(),
                code.into(),
                input.length_mm.into(),
                input.width_mm.into(),
                input.height_mm.into(),
                input.tare_weight_grams.into(),
                input.max_weight_grams.into(),
                input.max_l_plus_girth_mm.map(Into::into).unwrap_or(SqlValue::Null),
                SqlValue::Bool(input.is_reusable),
                input.shipper_package_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                SqlValue::Bool(input.is_default),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        store.exec_batch_atomic(stmts).await?;
        FulfillmentCatalogRepository::find_package_type(store, &ctx.shop_id, &id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "package_type".into(),
                id: id.to_string(),
            })
    }
}
