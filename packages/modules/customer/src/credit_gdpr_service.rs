//! DPDP/GDPR structured Data Export and atomic Right-to-Erasure PII Anonymization.

use crate::customers_service::build_history_stmt;
use crate::models::{CustomerStatus, GdprExportBundleDto};
use crate::pii_crypto::{
    redact_address_for_actor, redact_customer_for_actor, CustomerPiiKeys,
};
use crate::repository::CustomerRepository;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CustomerId, EngineError, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

/// DPDP/GDPR structured Data Export scoped strictly to authorized admin/PII staff or self storefront account.
pub async fn export_customer_gdpr_bundle(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    now_ms: i64,
) -> Result<GdprExportBundleDto, EngineError> {
    let is_self = is_storefront_actor(&ctx.actor);
    if is_self {
        if ctx.actor.customer_id() != Some(customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_gdpr_export_blocked".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")?;
    } else {
        guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    }

    let mut customer =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    redact_customer_for_actor(&ctx.actor, &mut customer);

    let mut addresses = CustomerRepository::fetch_addresses_for_customer(
        store,
        &ctx.shop_id,
        customer_id,
        Some(keys),
    )
    .await?;
    for a in &mut addresses {
        redact_address_for_actor(&ctx.actor, a);
    }

    let groups =
        CustomerRepository::fetch_groups_for_customer(store, &ctx.shop_id, customer_id, None)
            .await?;
    let consents = CustomerRepository::fetch_consents(store, &ctx.shop_id, customer_id).await?;
    let notes =
        CustomerRepository::fetch_notes(store, &ctx.shop_id, customer_id, is_self).await?;
    let store_credits =
        CustomerRepository::fetch_store_credit_accounts(store, &ctx.shop_id, customer_id).await?;

    Ok(GdprExportBundleDto {
        exported_at_ms: now_ms,
        customer,
        addresses,
        groups,
        consents,
        notes,
        store_credits,
    })
}

/// DPDP Right-to-Erasure & GDPR Anonymization: irreversibly scrubs PII across `customers` and
/// customer-owned `customer_addresses` (keeping city/state/country for tax audit integrity while
/// NEVER mutating shared B2B company addresses), revokes links, and marks status `REDACTED`.
pub async fn anonymize_customer_erasure(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    customer_id: &CustomerId,
    now_ms: i64,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_erasure_blocked".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "customer", "delete")?;
    }

    let existing =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, true, None)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
    if existing.status == CustomerStatus::Redacted {
        return Ok(());
    }

    let stmts = vec![
        SqlStmt::new(
            "UPDATE customers SET
                status = 'REDACTED', email_masked = 'redacted@example.invalid', email_hmac = NULL, email_sealed = NULL,
                email_verified = 0, phone_masked = NULL, phone_hmac = NULL, phone_sealed = NULL, phone_verified = 0,
                first_name = 'Redacted', last_name = 'Redacted', company_name = NULL,
                gstin_masked = NULL, gstin_hmac = NULL, gstin_sealed = NULL, pan_number = NULL,
                rto_risk_notes = NULL, internal_note = NULL, metadata_json = '{}', private_metadata_json = '{}',
                erased_at_ms = ?, deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ?",
            vec![
                now_ms.into(),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
            ],
        ),
        // Only anonymize addresses directly owned by this customer (skip B2B shared company addresses!).
        SqlStmt::new(
            "UPDATE customer_addresses SET
                recipient_name = 'Redacted', first_name = 'Redacted', last_name = 'Redacted',
                house = NULL, street = NULL, landmark = NULL, line_1 = 'Redacted', line_2 = NULL,
                courier_line = COALESCE(city, '') || ', ' || COALESCE(country_code, 'IN'),
                phone_masked = NULL, phone_sealed = NULL, is_default_shipping = 0, is_default_billing = 0,
                metadata_json = '{}', deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND customer_id = ? AND company_id IS NULL",
            vec![
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                customer_id.into(),
            ],
        ),
        SqlStmt::new(
            "DELETE FROM customer_group_members WHERE shop_id = ? AND customer_id = ?",
            vec![(&ctx.shop_id).into(), customer_id.into()],
        ),
        SqlStmt::new(
            "DELETE FROM customer_wishlists WHERE shop_id = ? AND customer_id = ?",
            vec![(&ctx.shop_id).into(), customer_id.into()],
        ),
        SqlStmt::new(
            "DELETE FROM seller_customer_links WHERE shop_id = ? AND customer_id = ?",
            vec![(&ctx.shop_id).into(), customer_id.into()],
        ),
        SqlStmt::new(
            "DELETE FROM customer_notes WHERE shop_id = ? AND customer_id = ?",
            vec![(&ctx.shop_id).into(), customer_id.into()],
        ),
        build_history_stmt(
            ctx,
            customer_id,
            "GDPR_ERASURE_COMPLETED",
            serde_json::json!({ "erased_at_ms": now_ms }),
            now_ms,
        ),
    ];

    let outbox = OutboxMutation::from_event(DomainEvent::CustomerErased {
        shop_id: ctx.shop_id.clone(),
        customer_id: customer_id.clone(),
    })?;
    commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms)
        .await
        .map(|_| ())
}
