//! Core customer creation, tenant-keyed blind-index lookups, non-destructive OAuth/checkout upserts,
//! shared contact/GSTIN sealing helper, and retrieval with RBAC PII redaction.

use crate::address_sql::build_address_insert_stmt;
use crate::inputs::{CreateCustomerInput, CustomerFilter, UpsertCustomerInput};
use crate::models::{CustomerDto, CustomerStatus, GstCategory};
use crate::pii_crypto::{
    blind_index_email, blind_index_gstin, blind_index_phone, format_email_masked,
    format_phone_masked, mask_gstin_preview, redact_customer_for_actor, seal_customer_field,
    CustomerPiiKeys,
};
use crate::repository::{opt_i64_sql, opt_id_sql, opt_text_sql, CustomerRepository};
use crate::validators::{
    normalize_locale, normalize_optional_email, normalize_optional_phone, validate_and_format_address,
    validate_gstin_with_category_and_pan,
};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CustomerAddressId, CustomerId, EngineError, PaginatedResponse, RequestContext, ShopId, UlidId,
};
use storeos_mod_common::{
    actor_label_for_audit, clean_metadata_map, commit_with_outbox, guard_read, guard_write,
    is_storefront_actor, normalize_optional_clean, OutboxMutation,
};

pub(crate) struct SealedCustomerIdentity {
    pub email_masked: Option<String>,
    pub email_hmac: Option<String>,
    pub email_sealed: Option<String>,
    pub phone_masked: Option<String>,
    pub phone_hmac: Option<String>,
    pub phone_sealed: Option<String>,
    pub gstin_masked: Option<String>,
    pub gstin_hmac: Option<String>,
    pub gstin_sealed: Option<String>,
    pub clean_pan: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn seal_customer_contact_and_tax(
    keys: &CustomerPiiKeys,
    shop_id: &ShopId,
    cust_id: &CustomerId,
    email: Option<&str>,
    phone: Option<&str>,
    gst_category: GstCategory,
    raw_gstin: Option<&str>,
    raw_pan: Option<&str>,
) -> Result<SealedCustomerIdentity, EngineError> {
    let (clean_gstin, clean_pan, _) =
        validate_gstin_with_category_and_pan(gst_category, raw_gstin, raw_pan)?;
    Ok(SealedCustomerIdentity {
        email_masked: format_email_masked(email),
        email_hmac: email.map(|e| blind_index_email(keys, shop_id, e)).transpose()?,
        email_sealed: email.map(|e| seal_customer_field(keys, shop_id, cust_id, e)).transpose()?,
        phone_masked: format_phone_masked(phone),
        phone_hmac: phone.map(|p| blind_index_phone(keys, shop_id, p)).transpose()?,
        phone_sealed: phone.map(|p| seal_customer_field(keys, shop_id, cust_id, p)).transpose()?,
        gstin_masked: clean_gstin.as_deref().map(mask_gstin_preview),
        gstin_hmac: clean_gstin
            .as_deref()
            .map(|g| blind_index_gstin(keys, shop_id, g))
            .transpose()?,
        gstin_sealed: clean_gstin
            .as_deref()
            .map(|g| seal_customer_field(keys, shop_id, cust_id, g))
            .transpose()?,
        clean_pan,
    })
}

pub async fn admin_create_customer(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: CreateCustomerInput,
    now_ms: i64,
) -> Result<CustomerDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer", "create")?;
    let email = normalize_optional_email(input.email.as_deref())?;
    let phone = normalize_optional_phone(input.phone.as_deref())?;
    let first_name = normalize_optional_clean(input.first_name, "INVALID_NAME", "first_name", 80)?;
    let last_name = normalize_optional_clean(input.last_name, "INVALID_NAME", "last_name", 80)?;
    let company_name = normalize_optional_clean(input.company_name, "INVALID_COMPANY", "company_name", 120)?;

    if email.is_none() && phone.is_none() && first_name.is_none() && company_name.is_none() {
        return Err(EngineError::Validation {
            code: "MISSING_CUSTOMER_IDENTITY",
            message: "Customer requires at least email, phone, name, or company_name".to_string(),
        });
    }

    let cust_id = CustomerId::new();
    let sealed = seal_customer_contact_and_tax(
        keys,
        &ctx.shop_id,
        &cust_id,
        email.as_deref(),
        phone.as_deref(),
        input.gst_category,
        input.gstin.as_deref(),
        input.pan_number.as_deref(),
    )?;

    if let Some(ref eh) = sealed.email_hmac
        && CustomerRepository::find_by_email_hmac(store, &ctx.shop_id, eh, input.has_account, None)
            .await?
            .is_some()
    {
        return Err(EngineError::Conflict {
            message: "Customer with this email already exists for this account tier".to_string(),
        });
    }
    if let Some(ref ph) = sealed.phone_hmac
        && CustomerRepository::find_by_phone_hmac(store, &ctx.shop_id, ph, input.has_account, None)
            .await?
            .is_some()
    {
        return Err(EngineError::Conflict {
            message: "Customer with this phone already exists for this account tier".to_string(),
        });
    }

    let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
    let (_, priv_meta_json) = clean_metadata_map(Some(input.private_metadata))?;
    let rto_score = input.rto_risk_score.unwrap_or(0).clamp(0, 100);
    let rto_notes = normalize_optional_clean(input.rto_risk_notes, "INVALID_NOTE", "rto_risk_notes", 512)?;
    let internal_note = normalize_optional_clean(input.internal_note, "INVALID_NOTE", "internal_note", 1024)?;
    let locale = normalize_locale(input.preferred_locale.as_deref())?;
    let creator = actor_label_for_audit(&ctx.actor);

    let mut stmts = vec![SqlStmt::new(
        "INSERT INTO customers (
            id, shop_id, account_type, status, email_masked, email_hmac, email_sealed, email_verified,
            phone_masked, phone_hmac, phone_sealed, phone_verified, first_name, last_name, company_name,
            gstin_masked, gstin_hmac, gstin_sealed, gst_category, pan_number, has_account,
            bound_sales_channel_id, preferred_locale, primary_company_id, rto_risk_score, rto_risk_notes,
            internal_note, created_by, metadata_json, private_metadata_json, double_opt_in_hash,
            double_opt_in_sent_at_ms, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, 'ACTIVE', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        vec![
            (&cust_id).into(),
            (&ctx.shop_id).into(),
            input.account_type.as_str().into(),
            opt_text_sql(sealed.email_masked.as_deref()),
            opt_text_sql(sealed.email_hmac.as_deref()),
            opt_text_sql(sealed.email_sealed.as_deref()),
            input.email_verified.into(),
            opt_text_sql(sealed.phone_masked.as_deref()),
            opt_text_sql(sealed.phone_hmac.as_deref()),
            opt_text_sql(sealed.phone_sealed.as_deref()),
            input.phone_verified.into(),
            opt_text_sql(first_name.as_deref()),
            opt_text_sql(last_name.as_deref()),
            opt_text_sql(company_name.as_deref()),
            opt_text_sql(sealed.gstin_masked.as_deref()),
            opt_text_sql(sealed.gstin_hmac.as_deref()),
            opt_text_sql(sealed.gstin_sealed.as_deref()),
            input.gst_category.as_str().into(),
            opt_text_sql(sealed.clean_pan.as_deref()),
            input.has_account.into(),
            opt_id_sql(input.bound_sales_channel_id.as_ref()),
            locale.into(),
            opt_id_sql(input.primary_company_id.as_ref()),
            rto_score.into(),
            opt_text_sql(rto_notes.as_deref()),
            opt_text_sql(internal_note.as_deref()),
            creator.into(),
            meta_json.into(),
            priv_meta_json.into(),
            opt_text_sql(input.double_opt_in_hash.as_deref()),
            opt_i64_sql(input.double_opt_in_hash.as_ref().map(|_| now_ms)),
            now_ms.into(),
            now_ms.into(),
        ],
    )];

    let mut ship_assigned = false;
    let mut bill_assigned = false;
    for (idx, addr_in) in input.addresses.iter().take(10).enumerate() {
        let valid = validate_and_format_address(addr_in)?;
        let is_ship = !ship_assigned && addr_in.is_default_shipping.unwrap_or(idx == 0);
        let is_bill = !bill_assigned && addr_in.is_default_billing.unwrap_or(idx == 0);
        if is_ship {
            ship_assigned = true;
        }
        if is_bill {
            bill_assigned = true;
        }
        let addr_id = CustomerAddressId::new();
        stmts.push(build_address_insert_stmt(
            &addr_id,
            ctx,
            keys,
            Some(&cust_id),
            None,
            &valid,
            is_ship,
            is_bill,
            addr_in.is_locked_snapshot,
            now_ms,
        )?);
    }

    stmts.push(build_history_stmt(
        ctx,
        &cust_id,
        "CUSTOMER_CREATED",
        serde_json::json!({ "has_account": input.has_account }),
        now_ms,
    ));

    let outbox = OutboxMutation::from_event(DomainEvent::CustomerSignedUp {
        shop_id: ctx.shop_id.clone(),
        customer_id: cust_id.clone(),
    })?;
    commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    retrieve_customer(store, ctx, keys, &cust_id).await
}

pub async fn upsert_customer_preserving_fields(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: UpsertCustomerInput,
    now_ms: i64,
) -> Result<CustomerDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "customer".to_string(),
            operation: "storefront_arbitrary_upsert_blocked".to_string(),
        });
    }
    guard_write(ctx, &ctx.shop_id, "customer", "update")?;

    let email = normalize_optional_email(input.email.as_deref())?;
    let phone = normalize_optional_phone(input.phone.as_deref())?;
    let email_hmac = email
        .as_deref()
        .map(|e| blind_index_email(keys, &ctx.shop_id, e))
        .transpose()?;
    let phone_hmac = phone
        .as_deref()
        .map(|p| blind_index_phone(keys, &ctx.shop_id, p))
        .transpose()?;

    let existing = if let Some(ref eh) = email_hmac {
        CustomerRepository::find_by_email_hmac(store, &ctx.shop_id, eh, input.has_account, Some(keys)).await?
    } else if let Some(ref ph) = phone_hmac {
        CustomerRepository::find_by_phone_hmac(store, &ctx.shop_id, ph, input.has_account, Some(keys)).await?
    } else {
        None
    };

    let Some(prev) = existing else {
        let verified_email = email.is_some() && input.has_account;
        return admin_create_customer(
            store,
            sink,
            ctx,
            keys,
            CreateCustomerInput {
                email,
                phone,
                first_name: input.first_name,
                last_name: input.last_name,
                company_name: input.company_name,
                has_account: input.has_account,
                email_verified: verified_email,
                bound_sales_channel_id: input.bound_sales_channel_id,
                preferred_locale: input.preferred_locale,
                metadata: input.metadata.unwrap_or_default(),
                ..Default::default()
            },
            now_ms,
        )
        .await;
    };

    let first_name = match input.first_name {
        Some(f) => normalize_optional_clean(Some(f), "INVALID_NAME", "first_name", 80)?,
        None => prev.first_name.clone(),
    };
    let last_name = match input.last_name {
        Some(l) => normalize_optional_clean(Some(l), "INVALID_NAME", "last_name", 80)?,
        None => prev.last_name.clone(),
    };
    let company_name = match input.company_name {
        Some(c) => normalize_optional_clean(Some(c), "INVALID_COMPANY", "company_name", 120)?,
        None => prev.company_name.clone(),
    };

    let new_phone = phone.or_else(|| prev.phone.clone());
    let new_phone_masked = format_phone_masked(new_phone.as_deref());
    let new_phone_hmac = new_phone
        .as_deref()
        .map(|p| blind_index_phone(keys, &ctx.shop_id, p))
        .transpose()?;
    let new_phone_sealed = new_phone
        .as_deref()
        .map(|p| seal_customer_field(keys, &ctx.shop_id, &prev.id, p))
        .transpose()?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata.unwrap_or_else(|| prev.metadata.clone())))?;

    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET
                first_name = ?, last_name = ?, company_name = ?,
                phone_masked = ?, phone_hmac = ?, phone_sealed = ?,
                metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                opt_text_sql(first_name.as_deref()),
                opt_text_sql(last_name.as_deref()),
                opt_text_sql(company_name.as_deref()),
                opt_text_sql(new_phone_masked.as_deref()),
                opt_text_sql(new_phone_hmac.as_deref()),
                opt_text_sql(new_phone_sealed.as_deref()),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&prev.id).into(),
                prev.version.into(),
            ],
        ),
        build_history_stmt(
            ctx,
            &prev.id,
            "CUSTOMER_UPSERTED",
            serde_json::json!({ "preserved_fields": true }),
            now_ms,
        ),
    ];

    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("customer.upserted", serde_json::json!({ "customer_id": prev.id })),
        now_ms,
    )
    .await?;

    retrieve_customer(store, ctx, keys, &prev.id).await
}

pub async fn retrieve_customer(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
) -> Result<CustomerDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_read_blocked".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")?;
    } else {
        guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    }

    let mut dto =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    if dto.status == CustomerStatus::Redacted {
        return Err(EngineError::NotFound {
            entity: "customer".to_string(),
            id: customer_id.to_string(),
        });
    }
    redact_customer_for_actor(&ctx.actor, &mut dto);
    Ok(dto)
}

pub async fn list_customers(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    filter: &CustomerFilter,
) -> Result<PaginatedResponse<CustomerDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    let mut page = CustomerRepository::fetch_customers(store, &ctx.shop_id, filter, keys).await?;
    for c in &mut page.items {
        redact_customer_for_actor(&ctx.actor, c);
    }
    Ok(page)
}

pub(crate) fn build_history_stmt(
    ctx: &RequestContext,
    customer_id: &CustomerId,
    event_type: &str,
    data: serde_json::Value,
    now_ms: i64,
) -> SqlStmt {
    let hid = UlidId::new();
    let json = data.to_string();
    SqlStmt::new(
        "INSERT INTO customer_history (id, shop_id, customer_id, event_type, actor_label, data_json, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        vec![
            hid.into(),
            (&ctx.shop_id).into(),
            customer_id.into(),
            event_type.into(),
            actor_label_for_audit(&ctx.actor).into(),
            json.into(),
            now_ms.into(),
        ],
    )
}
