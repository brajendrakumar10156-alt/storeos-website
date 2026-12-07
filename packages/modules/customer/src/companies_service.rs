//! B2B Company hierarchy (`parent_company_id` cycle guard), Mod-36 GSTIN + PAN validation,
//! buyer/approver role management, and membership-scoped access guards.

use crate::inputs::{AddCompanyMemberInput, CreateCompanyInput, UpdateCompanyInput};
use crate::models::{CompanyDto, CompanyMemberDto};
use crate::pii_crypto::{
    blind_index_gstin, mask_gstin_preview, redact_company_for_actor, seal_company_gstin,
    CustomerPiiKeys,
};
use crate::repository::{opt_i64_sql, opt_id_sql, opt_text_sql, CustomerRepository};
use crate::validators::validate_gstin_with_category_and_pan;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CompanyId, CompanyMemberId, EngineError, Paise, RequestContext, UlidId,
};
use storeos_mod_common::{
    actor_label_for_audit, clean_metadata_map, commit_with_outbox, guard_read, guard_write,
    is_storefront_actor, merge_clean_metadata, normalize_optional_clean, require_non_empty,
    OutboxMutation,
};

pub async fn create_company(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: CreateCompanyInput,
    now_ms: i64,
) -> Result<CompanyDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "company", "create")?;
    let name = require_non_empty(&input.name, "INVALID_COMPANY_NAME", "company name", 160)?;
    if input.credit_limit_minor < 0 || input.overdue_threshold_minor < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_CREDIT_LIMIT",
            message: "credit_limit_minor and overdue_threshold_minor must be >= 0".to_string(),
        });
    }
    Paise(input.credit_limit_minor).validate_d1_safe()?;
    Paise(input.overdue_threshold_minor).validate_d1_safe()?;
    if let Some(app_t) = input.approval_threshold_minor
        && app_t < 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_APPROVAL_THRESHOLD",
            message: "approval_threshold_minor must be >= 0".to_string(),
        });
    }

    let comp_id = CompanyId::new();
    if let Some(ref parent_id) = input.parent_company_id {
        CustomerRepository::check_company_parent_cycle(store, &ctx.shop_id, &comp_id, parent_id)
            .await?;
    }

    let (clean_gstin, clean_pan, gst_state_code) = validate_gstin_with_category_and_pan(
        input.gst_category,
        input.gstin.as_deref(),
        input.pan_number.as_deref(),
    )?;
    let gstin_masked = clean_gstin.as_deref().map(mask_gstin_preview);
    let gstin_hmac = clean_gstin
        .as_deref()
        .map(|g| blind_index_gstin(keys, &ctx.shop_id, g))
        .transpose()?;
    let gstin_sealed = clean_gstin
        .as_deref()
        .map(|g| seal_company_gstin(keys, &ctx.shop_id, &comp_id, g))
        .transpose()?;
    let tax_code = normalize_optional_clean(input.tax_code, "INVALID_TAX_CODE", "tax_code", 48)?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO companies (
            id, shop_id, parent_company_id, name, gstin_masked, gstin_hmac, gstin_sealed,
            gst_category, pan_number, gst_state_code, tax_exempt, tax_code, payment_terms_days,
            credit_limit_minor, used_credit_minor, overdue_threshold_minor, overdue_balance_minor,
            approval_threshold_minor, bypass_credit_check, status, sales_rep_user_id,
            metadata_json, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, 0, ?, ?, 'ACTIVE', ?, ?, 1, ?, ?)",
        vec![
            (&comp_id).into(),
            (&ctx.shop_id).into(),
            opt_id_sql(input.parent_company_id.as_ref()),
            name.into(),
            opt_text_sql(gstin_masked.as_deref()),
            opt_text_sql(gstin_hmac.as_deref()),
            opt_text_sql(gstin_sealed.as_deref()),
            input.gst_category.as_str().into(),
            opt_text_sql(clean_pan.as_deref()),
            opt_text_sql(gst_state_code.as_deref()),
            input.tax_exempt.into(),
            opt_text_sql(tax_code.as_deref()),
            input.payment_terms_days.max(0).into(),
            input.credit_limit_minor.into(),
            input.overdue_threshold_minor.into(),
            opt_i64_sql(input.approval_threshold_minor),
            input.bypass_credit_check.into(),
            opt_id_sql(input.sales_rep_user_id.as_ref()),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    if input.credit_limit_minor > 0 {
        let lid = UlidId::new();
        let actor = actor_label_for_audit(&ctx.actor);
        stmts.push(SqlStmt::new(
            "INSERT INTO company_credit_ledger (id, shop_id, company_id, tx_kind, amount_minor, balance_after_minor, reference_id, note, created_by, created_at_ms)
             VALUES (?, ?, ?, 'LIMIT_ADJUST', ?, 0, NULL, 'Initial company credit limit', ?, ?)",
            vec![lid.into(), (&ctx.shop_id).into(), (&comp_id).into(), input.credit_limit_minor.into(), actor.into(), now_ms.into()],
        ));
    }

    let outbox = OutboxMutation::from_event(DomainEvent::CompanyCreditUpdated {
        shop_id: ctx.shop_id.clone(),
        company_id: comp_id.clone(),
        credit_limit_minor: input.credit_limit_minor,
        used_credit_minor: 0,
    })?;
    commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    retrieve_company(store, ctx, keys, &comp_id).await
}

pub async fn retrieve_company(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    company_id: &CompanyId,
) -> Result<CompanyDto, EngineError> {
    let is_member = if is_storefront_actor(&ctx.actor) {
        let Some(cust_id) = ctx.actor.customer_id() else {
            return Err(EngineError::Forbidden {
                resource: "company".to_string(),
                operation: "guest_company_access_blocked".to_string(),
            });
        };
        guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")?;
        let mem = CustomerRepository::find_company_member(store, &ctx.shop_id, company_id, cust_id)
            .await?;
        let active_mem = mem.as_ref().is_some_and(|m| m.is_active);
        if !active_mem {
            return Err(EngineError::Forbidden {
                resource: "company".to_string(),
                operation: "non_member_company_blocked".to_string(),
            });
        }
        true
    } else {
        guard_read(ctx, &ctx.shop_id, "company", "read")?;
        false
    };

    let mut dto =
        CustomerRepository::find_company_by_id(store, &ctx.shop_id, company_id, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "company".to_string(),
                id: company_id.to_string(),
            })?;
    redact_company_for_actor(&ctx.actor, &mut dto, is_member);
    Ok(dto)
}

pub async fn update_company_occ(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: UpdateCompanyInput,
    now_ms: i64,
) -> Result<CompanyDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "company", "update")?;
    let prev = CustomerRepository::find_company_by_id(
        store,
        &ctx.shop_id,
        &input.company_id,
        Some(keys),
    )
    .await?
    .ok_or_else(|| EngineError::NotFound {
        entity: "company".to_string(),
        id: input.company_id.to_string(),
    })?;
    if prev.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on company {}: expected v{}, current v{}",
                prev.id, input.expected_version, prev.version
            ),
        });
    }

    let parent_id = match input.parent_company_id {
        Some(opt) => opt,
        None => prev.parent_company_id,
    };
    if let Some(ref p_id) = parent_id {
        CustomerRepository::check_company_parent_cycle(store, &ctx.shop_id, &prev.id, p_id).await?;
    }

    let name = match input.name {
        Some(n) => require_non_empty(&n, "INVALID_COMPANY_NAME", "company name", 160)?,
        None => prev.name,
    };
    let gst_cat = input.gst_category.unwrap_or(prev.gst_category);
    let raw_gstin = input.gstin.unwrap_or(prev.gstin);
    let raw_pan = input.pan_number.unwrap_or(prev.pan_number);
    let (clean_gstin, clean_pan, gst_state_code) =
        validate_gstin_with_category_and_pan(gst_cat, raw_gstin.as_deref(), raw_pan.as_deref())?;
    let gstin_masked = clean_gstin.as_deref().map(mask_gstin_preview);
    let gstin_hmac = clean_gstin
        .as_deref()
        .map(|g| blind_index_gstin(keys, &ctx.shop_id, g))
        .transpose()?;
    let gstin_sealed = clean_gstin
        .as_deref()
        .map(|g| seal_company_gstin(keys, &ctx.shop_id, &prev.id, g))
        .transpose()?;

    let new_limit = input.credit_limit_minor.unwrap_or(prev.credit_limit_minor);
    if new_limit < prev.used_credit_minor {
        return Err(EngineError::Validation {
            code: "CREDIT_LIMIT_BELOW_USED_BALANCE",
            message: format!(
                "Cannot reduce credit limit ({new_limit}) below currently utilized credit ({})",
                prev.used_credit_minor
            ),
        });
    }
    let (_, meta_json) = merge_clean_metadata(input.metadata, prev.metadata)?;
    let stmt = SqlStmt::new(
        "UPDATE companies SET
            parent_company_id = ?, name = ?, gstin_masked = ?, gstin_hmac = ?, gstin_sealed = ?,
            gst_category = ?, pan_number = ?, gst_state_code = ?, tax_exempt = ?, tax_code = ?,
            payment_terms_days = ?, credit_limit_minor = ?, overdue_threshold_minor = ?,
            overdue_balance_minor = ?, approval_threshold_minor = ?, bypass_credit_check = ?,
            status = ?, sales_rep_user_id = ?, metadata_json = ?,
            version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            opt_id_sql(parent_id.as_ref()),
            name.into(),
            opt_text_sql(gstin_masked.as_deref()),
            opt_text_sql(gstin_hmac.as_deref()),
            opt_text_sql(gstin_sealed.as_deref()),
            gst_cat.as_str().into(),
            opt_text_sql(clean_pan.as_deref()),
            opt_text_sql(gst_state_code.as_deref()),
            input.tax_exempt.unwrap_or(prev.tax_exempt).into(),
            opt_text_sql(input.tax_code.unwrap_or(prev.tax_code).as_deref()),
            input.payment_terms_days.unwrap_or(prev.payment_terms_days).max(0).into(),
            new_limit.into(),
            input.overdue_threshold_minor.unwrap_or(prev.overdue_threshold_minor).max(0).into(),
            input.overdue_balance_minor.unwrap_or(prev.overdue_balance_minor).max(0).into(),
            opt_i64_sql(input.approval_threshold_minor.unwrap_or(prev.approval_threshold_minor)),
            input.bypass_credit_check.unwrap_or(prev.bypass_credit_check).into(),
            input.status.unwrap_or(prev.status).as_str().into(),
            opt_id_sql(input.sales_rep_user_id.unwrap_or(prev.sales_rep_user_id).as_ref()),
            meta_json.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&prev.id).into(),
            input.expected_version.into(),
        ],
    );
    let outbox = OutboxMutation::from_event(DomainEvent::CompanyCreditUpdated {
        shop_id: ctx.shop_id.clone(),
        company_id: prev.id.clone(),
        credit_limit_minor: new_limit,
        used_credit_minor: prev.used_credit_minor,
    })?;
    let res = commit_with_outbox(store, sink, ctx, vec![stmt], outbox, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict updating company {}", prev.id),
        });
    }
    retrieve_company(store, ctx, keys, &prev.id).await
}

pub async fn add_company_member(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AddCompanyMemberInput,
    now_ms: i64,
) -> Result<CompanyMemberDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "company", "update")?;
    let _comp = CustomerRepository::find_company_by_id(store, &ctx.shop_id, &input.company_id, None)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "company".to_string(),
            id: input.company_id.to_string(),
        })?;
    let _cust =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, &input.customer_id, false, None)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: input.customer_id.to_string(),
            })?;
    if let Some(lim) = input.single_order_limit_minor
        && lim < 0
    {
        return Err(EngineError::Validation {
            code: "INVALID_SINGLE_ORDER_LIMIT",
            message: "single_order_limit_minor must be >= 0".to_string(),
        });
    }

    let existing = CustomerRepository::find_company_member(
        store,
        &ctx.shop_id,
        &input.company_id,
        &input.customer_id,
    )
    .await?;

    let stmt = if let Some(ref prev) = existing {
        SqlStmt::new(
            "UPDATE company_members
             SET role = ?, single_order_limit_minor = ?, is_active = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![
                input.role.as_str().into(),
                opt_i64_sql(input.single_order_limit_minor),
                input.is_active.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&prev.id).into(),
            ],
        )
    } else {
        let new_id = CompanyMemberId::new();
        SqlStmt::new(
            "INSERT INTO company_members (id, shop_id, company_id, customer_id, role, single_order_limit_minor, is_active, version, created_at_ms, updated_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
            vec![
                new_id.into(),
                (&ctx.shop_id).into(),
                (&input.company_id).into(),
                (&input.customer_id).into(),
                input.role.as_str().into(),
                opt_i64_sql(input.single_order_limit_minor),
                input.is_active.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )
    };

    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "company.member_upserted",
            serde_json::json!({ "company_id": input.company_id, "customer_id": input.customer_id }),
        ),
        now_ms,
    )
    .await?;

    CustomerRepository::find_company_member(
        store,
        &ctx.shop_id,
        &input.company_id,
        &input.customer_id,
    )
    .await?
    .ok_or_else(|| EngineError::Permanent("Persisted company member missing after commit".to_string()))
}
