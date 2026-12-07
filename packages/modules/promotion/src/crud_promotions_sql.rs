//! SQL statement builders for promotion aggregates and child tables (`rules`, `set_groups`, `tier_slabs`).

use crate::models::{
    PromotionAppMethodRecord, PromotionRecord, PromotionRuleRecord, PromotionSetGroupDto,
    PromotionTierSlabDto,
};
use crate::models_requests::{
    CreateApplicationMethodInput, CreateRuleInput, CreateSetGroupInput, CreateTierSlabInput,
};
use crate::validators::{
    validate_bps, validate_flat_rule_input, validate_non_neg_safe_minor,
};
use storeos_kernel::db::{SqlStmt, SqlValue};
use storeos_kernel::types::{
    EngineError, PromotionAppMethodId, PromotionId, PromotionRuleId, PromotionSetGroupId,
    PromotionTierSlabId, ShopId,
};

pub fn push_rules_stmts(
    shop_id: &ShopId,
    pid: &PromotionId,
    inputs: Vec<CreateRuleInput>,
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
) -> Result<Vec<PromotionRuleRecord>, EngineError> {
    let mut rules = Vec::with_capacity(inputs.len());
    for r in inputs {
        validate_flat_rule_input(&r.attribute, &r.operator)?;
        let rid = PromotionRuleId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO promotion_rules (id, shop_id, promotion_id, scope, match_policy, attribute, operator, description, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&rid).into(),
                shop_id.into(),
                pid.into(),
                r.scope.to_string().into(),
                r.match_policy.to_string().into(),
                r.attribute.clone().into(),
                r.operator.clone().into(),
                r.description.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
            ],
        ));
        for (val_idx, val) in r.values.iter().enumerate() {
            stmts.push(SqlStmt::new(
                "INSERT INTO promotion_rule_values (id, shop_id, promotion_rule_id, value, created_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, NULL)",
                vec![
                    format!("prv:{}:{val_idx}", rid.as_str()).into(),
                    shop_id.into(),
                    (&rid).into(),
                    val.clone().into(),
                    now_ms.into(),
                ],
            ));
        }
        rules.push(PromotionRuleRecord {
            id: rid,
            promotion_id: pid.clone(),
            scope: r.scope,
            match_policy: r.match_policy,
            attribute: r.attribute,
            operator: r.operator,
            values: r.values,
            description: r.description,
        });
    }
    Ok(rules)
}

pub fn push_set_groups_stmts(
    shop_id: &ShopId,
    pid: &PromotionId,
    inputs: Vec<CreateSetGroupInput>,
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
) -> Result<Vec<PromotionSetGroupDto>, EngineError> {
    let mut out = Vec::with_capacity(inputs.len());
    for sg in inputs {
        let sgid = PromotionSetGroupId::new();
        let fr_json = serde_json::to_string(&sg.filter_rules)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        stmts.push(SqlStmt::new(
            "INSERT INTO promotion_set_groups (id, shop_id, promotion_id, group_key, packager_key, sorter_key, min_value, discount_scope, filter_rules_json, sort_order, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&sgid).into(),
                shop_id.into(),
                pid.into(),
                sg.group_key.clone().into(),
                sg.packager_key.to_string().into(),
                sg.sorter_key.to_string().into(),
                sg.min_value.into(),
                sg.discount_scope.to_string().into(),
                fr_json.into(),
                i64::from(sg.sort_order).into(),
                now_ms.into(),
            ],
        ));
        out.push(PromotionSetGroupDto {
            id: sgid,
            promotion_id: pid.clone(),
            group_key: sg.group_key,
            packager_key: sg.packager_key,
            sorter_key: sg.sorter_key,
            min_value: sg.min_value,
            discount_scope: sg.discount_scope,
            filter_rules: sg.filter_rules,
            sort_order: sg.sort_order,
        });
    }
    Ok(out)
}

pub fn push_tier_slabs_stmts(
    shop_id: &ShopId,
    pid: &PromotionId,
    inputs: Vec<CreateTierSlabInput>,
    now_ms: i64,
    stmts: &mut Vec<SqlStmt>,
) -> Result<Vec<PromotionTierSlabDto>, EngineError> {
    let mut out = Vec::with_capacity(inputs.len());
    for sl in inputs {
        validate_non_neg_safe_minor(sl.min_val, "tier_slab.min_val")?;
        if let Some(mx) = sl.max_val {
            validate_non_neg_safe_minor(mx, "tier_slab.max_val")?;
            if mx < sl.min_val {
                return Err(crate::errors::PromotionModuleError::Validation {
                    code: "INVALID_TIER_SLAB_RANGE",
                    message: "tier_slab.max_val must be >= min_val".to_string(),
                }
                .into());
            }
        }
        validate_non_neg_safe_minor(sl.value, "tier_slab.value")?;
        validate_non_neg_safe_minor(sl.apply_recursion_over, "tier_slab.apply_recursion_over")?;
        if sl.recurse_every_qty < 0 {
            return Err(crate::errors::PromotionModuleError::Validation {
                code: "NEGATIVE_MINOR_AMOUNT",
                message: "tier_slab.recurse_every_qty cannot be negative".to_string(),
            }
            .into());
        }
        let slid = PromotionTierSlabId::new();
        stmts.push(SqlStmt::new(
            "INSERT INTO promotion_tier_slabs (id, shop_id, promotion_id, currency_code, slab_kind, min_val, max_val, calc_kind, value, free_variant_id, is_recursive, apply_recursion_over, recurse_every_qty, round_free_qty, sort_order, created_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&slid).into(),
                shop_id.into(),
                pid.into(),
                sl.currency_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                sl.slab_kind.to_string().into(),
                sl.min_val.into(),
                sl.max_val.map(Into::into).unwrap_or(SqlValue::Null),
                sl.calc_kind.to_string().into(),
                sl.value.into(),
                sl.free_variant_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                i64::from(sl.is_recursive).into(),
                sl.apply_recursion_over.into(),
                sl.recurse_every_qty.into(),
                i64::from(sl.round_free_qty).into(),
                i64::from(sl.sort_order).into(),
                now_ms.into(),
            ],
        ));
        out.push(PromotionTierSlabDto {
            id: slid,
            promotion_id: pid.clone(),
            currency_code: sl.currency_code,
            slab_kind: sl.slab_kind,
            min_val: sl.min_val,
            max_val: sl.max_val,
            calc_kind: sl.calc_kind,
            value: sl.value,
            free_variant_id: sl.free_variant_id,
            is_recursive: sl.is_recursive,
            apply_recursion_over: sl.apply_recursion_over,
            recurse_every_qty: sl.recurse_every_qty,
            round_free_qty: sl.round_free_qty,
            sort_order: sl.sort_order,
        });
    }
    Ok(out)
}

pub fn build_insert_promo_stmt(
    p: &PromotionRecord,
    code_hmac: Option<&str>,
    created_by: &str,
) -> Result<SqlStmt, EngineError> {
    let ex_json =
        serde_json::to_string(&p.exclusion_ids).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let ch_json =
        serde_json::to_string(&p.channel_ids).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let co_json =
        serde_json::to_string(&p.country_codes).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let cu_json =
        serde_json::to_string(&p.currency_codes).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let cg_json = serde_json::to_string(&p.customer_group_ids)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let ci_json =
        serde_json::to_string(&p.customer_ids).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let lbl_json = if p.localized_labels.is_object() {
        serde_json::to_string(&p.localized_labels)
            .map_err(|e| EngineError::Permanent(e.to_string()))?
    } else {
        "{}".to_string()
    };
    let sch_json =
        serde_json::to_string(&p.schedules).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let ast_json = p
        .rule_ast
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
    let meta_json = if p.metadata.is_object() {
        serde_json::to_string(&p.metadata).map_err(|e| EngineError::Permanent(e.to_string()))?
    } else {
        "{}".to_string()
    };

    Ok(SqlStmt::new(
        "INSERT INTO promotions (
            id, shop_id, seller_id, campaign_id, code, code_hmac, promo_type, status,
            is_automatic, is_tax_inclusive, gst_discount_mode, lane, stacking_mode,
            exclusive_scope, selection_strategy, priority, prevent_combination, exclusion_ids_json,
            bitmask_flags, allow_fx_conversion, allow_buy_item_as_target, usage_limit,
            usage_claims_count, used_count, per_customer_limit, per_card_alias_limit,
            only_for_staff, skip_on_sale_items, stack_with_catalog_promos, skip_on_b2b_negotiated,
            block_quotes_and_rfp, payment_offer_mismatch_policy, cost_bearer, shared_platform_bps,
            shareable_path, channel_ids_json, country_codes_json, currency_codes_json,
            customer_group_ids_json, customer_ids_json, localized_labels_json, schedules_json,
            starts_at_ms, ends_at_ms, rule_ast_json, metadata_json, created_by,
            version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&p.id).into(),
            (&p.shop_id).into(),
            p.seller_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            p.campaign_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
            p.code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            code_hmac.map(Into::into).unwrap_or(SqlValue::Null),
            p.promo_type.to_string().into(),
            p.status.to_string().into(),
            i64::from(p.is_automatic).into(),
            i64::from(p.is_tax_inclusive).into(),
            p.gst_discount_mode.to_string().into(),
            p.lane.to_string().into(),
            p.stacking_mode.to_string().into(),
            p.exclusive_scope.to_string().into(),
            p.selection_strategy.to_string().into(),
            i64::from(p.priority).into(),
            i64::from(p.prevent_combination).into(),
            ex_json.into(),
            i64::from(p.bitmask.bits()).into(),
            i64::from(p.allow_fx_conversion).into(),
            i64::from(p.allow_buy_item_as_target).into(),
            p.usage_limit.map(Into::into).unwrap_or(SqlValue::Null),
            p.per_customer_limit.map(Into::into).unwrap_or(SqlValue::Null),
            p.per_card_alias_limit.map(Into::into).unwrap_or(SqlValue::Null),
            i64::from(p.only_for_staff).into(),
            i64::from(p.skip_on_sale_items).into(),
            i64::from(p.stack_with_catalog_promos).into(),
            i64::from(p.skip_on_b2b_negotiated).into(),
            i64::from(p.block_quotes_and_rfp).into(),
            p.payment_offer_mismatch_policy.to_string().into(),
            p.cost_bearer.to_string().into(),
            i64::from(p.shared_platform_bps).into(),
            p.shareable_path.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            ch_json.into(),
            co_json.into(),
            cu_json.into(),
            cg_json.into(),
            ci_json.into(),
            lbl_json.into(),
            sch_json.into(),
            p.starts_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
            p.ends_at_ms.map(Into::into).unwrap_or(SqlValue::Null),
            ast_json.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            meta_json.into(),
            created_by.into(),
            p.created_at_ms.into(),
            p.updated_at_ms.into(),
        ],
    ))
}

pub fn build_insert_app_method_stmt(
    am: &PromotionAppMethodRecord,
    now_ms: i64,
) -> Result<SqlStmt, EngineError> {
    let meta = if am.metadata.is_object() {
        serde_json::to_string(&am.metadata).map_err(|e| EngineError::Permanent(e.to_string()))?
    } else {
        "{}".to_string()
    };
    Ok(SqlStmt::new(
        "INSERT INTO promotion_application_methods (
            id, shop_id, promotion_id, calc_kind, target_type, allocation, target_selection,
            value_minor, rate_bps, max_discount_minor, currency_code, apply_every_nth,
            apply_to_quantity, max_quantity, buy_rules_min_quantity, first_item_value,
            additional_item_value, threshold_minor, gift_variant_id, gift_qty,
            free_shipping_override, picker_mode, margin_kind, margin_value, metadata_json,
            version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&am.id).into(),
            (&am.shop_id).into(),
            (&am.promotion_id).into(),
            am.calc_kind.to_string().into(),
            am.target_type.to_string().into(),
            am.allocation.map(|a| a.to_string().into()).unwrap_or(SqlValue::Null),
            am.target_selection.to_string().into(),
            am.value_minor.into(),
            i64::from(am.rate_bps).into(),
            am.max_discount_minor.map(Into::into).unwrap_or(SqlValue::Null),
            am.currency_code.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            am.apply_every_nth.map(Into::into).unwrap_or(SqlValue::Null),
            am.apply_to_quantity.map(Into::into).unwrap_or(SqlValue::Null),
            am.max_quantity.map(Into::into).unwrap_or(SqlValue::Null),
            am.buy_rules_min_quantity.map(Into::into).unwrap_or(SqlValue::Null),
            am.first_item_value.into(),
            am.additional_item_value.into(),
            am.threshold_minor.into(),
            am.gift_variant_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            am.gift_qty.into(),
            i64::from(am.free_shipping_override).into(),
            am.picker_mode.to_string().into(),
            am.margin_kind.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            am.margin_value.into(),
            meta.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    ))
}

pub fn build_app_method_from_input(
    shop_id: &ShopId,
    pid: &PromotionId,
    am_in: CreateApplicationMethodInput,
    now_ms: i64,
) -> Result<(PromotionAppMethodRecord, SqlStmt), EngineError> {
    validate_bps(am_in.rate_bps, "rate_bps")?;
    validate_non_neg_safe_minor(am_in.value_minor, "value_minor")?;
    if let Some(m) = am_in.max_discount_minor {
        validate_non_neg_safe_minor(m, "max_discount_minor")?;
    }
    validate_non_neg_safe_minor(am_in.first_item_value, "first_item_value")?;
    validate_non_neg_safe_minor(am_in.additional_item_value, "additional_item_value")?;
    validate_non_neg_safe_minor(am_in.threshold_minor, "threshold_minor")?;
    validate_non_neg_safe_minor(am_in.margin_value, "margin_value")?;
    for (opt_v, lbl) in [
        (am_in.apply_every_nth, "apply_every_nth"),
        (am_in.apply_to_quantity, "apply_to_quantity"),
        (am_in.max_quantity, "max_quantity"),
        (am_in.buy_rules_min_quantity, "buy_rules_min_quantity"),
        (Some(am_in.gift_qty), "gift_qty"),
    ] {
        if let Some(v) = opt_v
            && v < 0
        {
            return Err(crate::errors::PromotionModuleError::Validation {
                code: "NEGATIVE_QUANTITY",
                message: format!("Field '{lbl}' cannot be negative"),
            }
            .into());
        }
    }
    let am = PromotionAppMethodRecord {
        id: PromotionAppMethodId::new(),
        shop_id: shop_id.clone(),
        promotion_id: pid.clone(),
        calc_kind: am_in.calc_kind,
        target_type: am_in.target_type,
        allocation: am_in.allocation,
        target_selection: am_in.target_selection,
        value_minor: am_in.value_minor,
        rate_bps: am_in.rate_bps,
        max_discount_minor: am_in.max_discount_minor,
        currency_code: am_in.currency_code,
        apply_every_nth: am_in.apply_every_nth,
        apply_to_quantity: am_in.apply_to_quantity,
        max_quantity: am_in.max_quantity,
        buy_rules_min_quantity: am_in.buy_rules_min_quantity,
        first_item_value: am_in.first_item_value,
        additional_item_value: am_in.additional_item_value,
        threshold_minor: am_in.threshold_minor,
        gift_variant_id: am_in.gift_variant_id,
        gift_qty: am_in.gift_qty,
        free_shipping_override: am_in.free_shipping_override,
        picker_mode: am_in.picker_mode,
        margin_kind: am_in.margin_kind,
        margin_value: am_in.margin_value,
        metadata: am_in.metadata,
        version: 1,
    };
    let stmt = build_insert_app_method_stmt(&am, now_ms)?;
    Ok((am, stmt))
}
