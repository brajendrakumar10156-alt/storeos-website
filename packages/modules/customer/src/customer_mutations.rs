//! Customer OCC updates, storefront self-service profile updates (protected fields stripped),
//! cascading soft-delete, and restore operations.

use crate::customers_service::{
    build_history_stmt, retrieve_customer, seal_customer_contact_and_tax,
};
use crate::inputs::{UpdateCustomerInput, UpdateSelfProfileInput};
use crate::models::{CustomerDto, CustomerStatus};
use crate::pii_crypto::CustomerPiiKeys;
use crate::repository::{opt_i64_sql, opt_id_sql, opt_text_sql, CustomerRepository};
use crate::validators::{normalize_locale, normalize_optional_email, normalize_optional_phone};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CustomerId, EngineError, RequestContext};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, guard_write, normalize_optional_clean, OutboxMutation,
};

pub async fn update_customer_occ(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: UpdateCustomerInput,
    now_ms: i64,
) -> Result<CustomerDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer", "update")?;
    let prev = CustomerRepository::find_customer_by_id(
        store,
        &ctx.shop_id,
        &input.customer_id,
        false,
        Some(keys),
    )
    .await?
    .ok_or_else(|| EngineError::NotFound {
        entity: "customer".to_string(),
        id: input.customer_id.to_string(),
    })?;
    if prev.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on customer {}: expected v{}, current v{}",
                prev.id, input.expected_version, prev.version
            ),
        });
    }

    let first_name = match input.first_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_NAME", "first_name", 80)?,
        None => prev.first_name,
    };
    let last_name = match input.last_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_NAME", "last_name", 80)?,
        None => prev.last_name,
    };
    let company_name = match input.company_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_COMPANY", "company_name", 120)?,
        None => prev.company_name,
    };
    let email = match input.email {
        Some(opt) => normalize_optional_email(opt.as_deref())?,
        None => prev.email,
    };
    let phone = match input.phone {
        Some(opt) => normalize_optional_phone(opt.as_deref())?,
        None => prev.phone,
    };
    let gst_cat = input.gst_category.unwrap_or(prev.gst_category);
    let raw_gstin = input.gstin.unwrap_or(prev.gstin);
    let raw_pan = input.pan_number.unwrap_or(prev.pan_number);
    let sealed = seal_customer_contact_and_tax(
        keys,
        &ctx.shop_id,
        &prev.id,
        email.as_deref(),
        phone.as_deref(),
        gst_cat,
        raw_gstin.as_deref(),
        raw_pan.as_deref(),
    )?;

    let status = input.status.unwrap_or(prev.status);
    let on_hold = match input.on_hold_until_ms {
        Some(v) => v,
        None => {
            if status == CustomerStatus::Active {
                None
            } else {
                prev.on_hold_until_ms
            }
        }
    };
    let loyalty_pts = prev
        .loyalty_points
        .saturating_add(input.loyalty_points_delta.unwrap_or(0))
        .max(0);
    let rto_score = input
        .rto_risk_score
        .unwrap_or(prev.rto_risk_score.unwrap_or(0))
        .clamp(0, 100);
    let (_, meta_json) = clean_metadata_map(Some(input.metadata.unwrap_or(prev.metadata)))?;
    let (_, priv_meta_json) = clean_metadata_map(Some(
        input
            .private_metadata
            .unwrap_or_else(|| prev.private_metadata.unwrap_or_default()),
    ))?;

    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET
                account_type = ?, status = ?, on_hold_until_ms = ?,
                email_masked = ?, email_hmac = ?, email_sealed = ?, email_verified = ?,
                phone_masked = ?, phone_hmac = ?, phone_sealed = ?, phone_verified = ?,
                first_name = ?, last_name = ?, company_name = ?,
                gstin_masked = ?, gstin_hmac = ?, gstin_sealed = ?, gst_category = ?, pan_number = ?,
                bound_sales_channel_id = ?, preferred_locale = ?, primary_company_id = ?,
                loyalty_tier = ?, loyalty_points = ?, rto_risk_score = ?, rto_risk_notes = ?,
                internal_note = ?, metadata_json = ?, private_metadata_json = ?,
                version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                input.account_type.unwrap_or(prev.account_type).as_str().into(),
                status.as_str().into(),
                opt_i64_sql(on_hold),
                opt_text_sql(sealed.email_masked.as_deref()),
                opt_text_sql(sealed.email_hmac.as_deref()),
                opt_text_sql(sealed.email_sealed.as_deref()),
                input.email_verified.unwrap_or(prev.email_verified).into(),
                opt_text_sql(sealed.phone_masked.as_deref()),
                opt_text_sql(sealed.phone_hmac.as_deref()),
                opt_text_sql(sealed.phone_sealed.as_deref()),
                input.phone_verified.unwrap_or(prev.phone_verified).into(),
                opt_text_sql(first_name.as_deref()),
                opt_text_sql(last_name.as_deref()),
                opt_text_sql(company_name.as_deref()),
                opt_text_sql(sealed.gstin_masked.as_deref()),
                opt_text_sql(sealed.gstin_hmac.as_deref()),
                opt_text_sql(sealed.gstin_sealed.as_deref()),
                gst_cat.as_str().into(),
                opt_text_sql(sealed.clean_pan.as_deref()),
                opt_id_sql(
                    input
                        .bound_sales_channel_id
                        .unwrap_or(prev.bound_sales_channel_id)
                        .as_ref(),
                ),
                normalize_locale(input.preferred_locale.as_deref().or(Some(&prev.preferred_locale)))?
                    .into(),
                opt_id_sql(
                    input
                        .primary_company_id
                        .unwrap_or(prev.primary_company_id)
                        .as_ref(),
                ),
                opt_text_sql(input.loyalty_tier.unwrap_or(prev.loyalty_tier).as_deref()),
                loyalty_pts.into(),
                rto_score.into(),
                opt_text_sql(input.rto_risk_notes.unwrap_or(prev.rto_risk_notes).as_deref()),
                opt_text_sql(input.internal_note.unwrap_or(prev.internal_note).as_deref()),
                meta_json.into(),
                priv_meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&prev.id).into(),
                input.expected_version.into(),
            ],
        ),
        build_history_stmt(ctx, &prev.id, "CUSTOMER_UPDATED", serde_json::json!({}), now_ms),
    ];

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("customer.updated", serde_json::json!({ "customer_id": prev.id })),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict updating customer {}", prev.id),
        });
    }
    retrieve_customer(store, ctx, keys, &prev.id).await
}

/// Storefront self-service profile mutation strictly stripping protected admin/risk/credit/group fields.
pub async fn update_self_profile(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    input: UpdateSelfProfileInput,
    now_ms: i64,
) -> Result<CustomerDto, EngineError> {
    if ctx.actor.customer_id() != Some(customer_id) {
        return Err(EngineError::Forbidden {
            resource: "store_customer_profile".to_string(),
            operation: "cross_customer_update_blocked".to_string(),
        });
    }
    guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;

    let prev =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    if prev.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on self profile {}: expected v{}, current v{}",
                prev.id, input.expected_version, prev.version
            ),
        });
    }

    let first_name = match input.first_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_NAME", "first_name", 80)?,
        None => prev.first_name,
    };
    let last_name = match input.last_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_NAME", "last_name", 80)?,
        None => prev.last_name,
    };
    let company_name = match input.company_name {
        Some(opt) => normalize_optional_clean(opt, "INVALID_COMPANY", "company_name", 120)?,
        None => prev.company_name,
    };
    let gst_cat = input.gst_category.unwrap_or(prev.gst_category);
    let raw_gstin = input.gstin.unwrap_or(prev.gstin);
    let raw_pan = input.pan_number.unwrap_or(prev.pan_number);
    let sealed = seal_customer_contact_and_tax(
        keys,
        &ctx.shop_id,
        &prev.id,
        prev.email.as_deref(),
        prev.phone.as_deref(),
        gst_cat,
        raw_gstin.as_deref(),
        raw_pan.as_deref(),
    )?;
    let locale = normalize_locale(input.preferred_locale.as_deref().or(Some(&prev.preferred_locale)))?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata.unwrap_or(prev.metadata)))?;

    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET
                first_name = ?, last_name = ?, company_name = ?,
                gstin_masked = ?, gstin_hmac = ?, gstin_sealed = ?, gst_category = ?, pan_number = ?,
                preferred_locale = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                opt_text_sql(first_name.as_deref()),
                opt_text_sql(last_name.as_deref()),
                opt_text_sql(company_name.as_deref()),
                opt_text_sql(sealed.gstin_masked.as_deref()),
                opt_text_sql(sealed.gstin_hmac.as_deref()),
                opt_text_sql(sealed.gstin_sealed.as_deref()),
                gst_cat.as_str().into(),
                opt_text_sql(sealed.clean_pan.as_deref()),
                locale.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&prev.id).into(),
                input.expected_version.into(),
            ],
        ),
        build_history_stmt(
            ctx,
            &prev.id,
            "CUSTOMER_SELF_UPDATED",
            serde_json::json!({}),
            now_ms,
        ),
    ];

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.self_updated",
            serde_json::json!({ "customer_id": prev.id }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict updating customer {}", prev.id),
        });
    }
    retrieve_customer(store, ctx, keys, &prev.id).await
}

pub async fn soft_delete_customer_occ(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    customer_id: &CustomerId,
    expected_version: i64,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer", "delete")?;
    let existing =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, None)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    if existing.version != expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict deleting customer {}: expected v{}, current v{}",
                existing.id, expected_version, existing.version
            ),
        });
    }

    let next_ver = expected_version
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                expected_version.into(),
            ],
        ),
        SqlStmt::new(
            "UPDATE customer_addresses SET deleted_at_ms = ?, is_default_shipping = 0, is_default_billing = 0, updated_at_ms = ?
             WHERE shop_id = ? AND customer_id = ? AND deleted_at_ms IS NULL
               AND EXISTS (SELECT 1 FROM customers WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NOT NULL)",
            vec![
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                next_ver.into(),
            ],
        ),
        SqlStmt::new(
            "DELETE FROM customer_group_members WHERE shop_id = ? AND customer_id = ?
               AND EXISTS (SELECT 1 FROM customers WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NOT NULL)",
            vec![
                (&ctx.shop_id).into(),
                customer_id.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                next_ver.into(),
            ],
        ),
        SqlStmt::new(
            "DELETE FROM customer_wishlists WHERE shop_id = ? AND customer_id = ?
               AND EXISTS (SELECT 1 FROM customers WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NOT NULL)",
            vec![
                (&ctx.shop_id).into(),
                customer_id.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                next_ver.into(),
            ],
        ),
        SqlStmt::new(
            "DELETE FROM seller_customer_links WHERE shop_id = ? AND customer_id = ?
               AND EXISTS (SELECT 1 FROM customers WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NOT NULL)",
            vec![
                (&ctx.shop_id).into(),
                customer_id.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
                next_ver.into(),
            ],
        ),
        build_history_stmt(
            ctx,
            customer_id,
            "CUSTOMER_SOFT_DELETED",
            serde_json::json!({}),
            now_ms,
        ),
    ];

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.soft_deleted",
            serde_json::json!({ "customer_id": customer_id }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict deleting customer {customer_id}"),
        });
    }
    Ok(())
}

pub async fn restore_customer(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    now_ms: i64,
) -> Result<CustomerDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer", "update")?;
    let deleted =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, true, None)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    if deleted.status == CustomerStatus::Redacted {
        return Err(EngineError::Validation {
            code: "CANNOT_RESTORE_ERASED_CUSTOMER",
            message: "Irreversibly anonymized GDPR customer cannot be restored".to_string(),
        });
    }
    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NOT NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), customer_id.into()],
        ),
        build_history_stmt(
            ctx,
            customer_id,
            "CUSTOMER_RESTORED",
            serde_json::json!({}),
            now_ms,
        ),
    ];
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.restored",
            serde_json::json!({ "customer_id": customer_id }),
        ),
        now_ms,
    )
    .await?;
    retrieve_customer(store, ctx, keys, customer_id).await
}
