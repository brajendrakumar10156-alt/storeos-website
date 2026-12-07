//! Atomic guest-to-registered customer merge: transfers addresses, group links, notes,
//! consents, wishlists, seller links, and non-conflicting store credits in one D1 transaction,
//! guarding against cross-account takeover.

use crate::customers_service::build_history_stmt;
use crate::models::CustomerStatus;
use crate::pii_crypto::CustomerPiiKeys;
use crate::repository::CustomerRepository;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CustomerId, EngineError, RequestContext};
use storeos_mod_common::{commit_with_outbox, guard_write, is_storefront_actor, OutboxMutation};

pub async fn merge_guest_into_customer(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    guest_customer_id: &CustomerId,
    target_account_id: &CustomerId,
    now_ms: i64,
) -> Result<(), EngineError> {
    if guest_customer_id == target_account_id {
        return Err(EngineError::Validation {
            code: "SAME_CUSTOMER_MERGE",
            message: "Cannot merge customer record into itself".to_string(),
        });
    }

    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(target_account_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_account_merge_blocked".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "customer", "update")?;
    }

    let guest = CustomerRepository::find_customer_by_id(
        store,
        &ctx.shop_id,
        guest_customer_id,
        false,
        Some(keys),
    )
    .await?
    .ok_or_else(|| EngineError::NotFound {
        entity: "guest_customer".to_string(),
        id: guest_customer_id.to_string(),
    })?;

    let target = CustomerRepository::find_customer_by_id(
        store,
        &ctx.shop_id,
        target_account_id,
        false,
        Some(keys),
    )
    .await?
    .ok_or_else(|| EngineError::NotFound {
        entity: "target_customer".to_string(),
        id: target_account_id.to_string(),
    })?;

    if guest.has_account {
        return Err(EngineError::Validation {
            code: "SOURCE_NOT_GUEST",
            message: "Only guest (has_account=false) customer rows can be merged into an account"
                .to_string(),
        });
    }
    if !target.has_account {
        return Err(EngineError::Validation {
            code: "TARGET_NOT_ACCOUNT",
            message: "Merge target must be a registered account (has_account=true)".to_string(),
        });
    }
    if guest.status == CustomerStatus::Redacted || target.status == CustomerStatus::Redacted {
        return Err(EngineError::Validation {
            code: "MERGING_REDACTED_CUSTOMER_FORBIDDEN",
            message: "Cannot merge redacted customer records".to_string(),
        });
    }

    // Storefront self-merge requires matching verified email OR matching verified phone to block takeover!
    if is_storefront_actor(&ctx.actor) {
        let email_matches = target.email_verified
            && matches!((&guest.email, &target.email), (Some(ge), Some(te)) if ge.eq_ignore_ascii_case(te));
        let phone_matches = target.phone_verified
            && matches!((&guest.phone, &target.phone), (Some(gp), Some(tp)) if gp == tp);
        if !email_matches && !phone_matches {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "guest_identity_mismatch".to_string(),
            });
        }
    }

    let target_existing_addrs = CustomerRepository::fetch_addresses_for_customer(
        store,
        &ctx.shop_id,
        target_account_id,
        None,
    )
    .await?;
    let target_has_addrs = !target_existing_addrs.is_empty();

    let guest_credits = CustomerRepository::fetch_store_credit_accounts(
        store,
        &ctx.shop_id,
        guest_customer_id,
    )
    .await?;
    let target_credits = CustomerRepository::fetch_store_credit_accounts(
        store,
        &ctx.shop_id,
        target_account_id,
    )
    .await?;
    for g in &guest_credits {
        if (g.balance_minor > 0 || g.authorized_minor > 0)
            && target_credits.iter().any(|t| {
                t.currency_code == g.currency_code
                    && (t.balance_minor > 0 || t.authorized_minor > 0)
            })
        {
            return Err(EngineError::Validation {
                code: "STORE_CREDIT_MERGE_CONFLICT",
                message: format!(
                    "Both guest and target accounts hold active {} store credit balances; reconcile before merging",
                    g.currency_code
                ),
            });
        }
    }

    let mut stmts = Vec::new();
    // Move guest addresses over without triggering unique default collision if target already has defaults.
    if target_has_addrs {
        stmts.push(SqlStmt::new(
            "UPDATE customer_addresses
             SET customer_id = ?, is_default_shipping = 0, is_default_billing = 0, updated_at_ms = ?
             WHERE shop_id = ? AND customer_id = ? AND deleted_at_ms IS NULL",
            vec![
                target_account_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                guest_customer_id.into(),
            ],
        ));
    } else {
        stmts.push(SqlStmt::new(
            "UPDATE customer_addresses
             SET customer_id = ?, updated_at_ms = ?
             WHERE shop_id = ? AND customer_id = ? AND deleted_at_ms IS NULL",
            vec![
                target_account_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                guest_customer_id.into(),
            ],
        ));
    }

    stmts.push(SqlStmt::new(
        "UPDATE OR IGNORE customer_group_members SET customer_id = ? WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "DELETE FROM customer_group_members WHERE shop_id = ? AND customer_id = ?",
        vec![(&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE OR IGNORE seller_customer_links SET customer_id = ? WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "DELETE FROM seller_customer_links WHERE shop_id = ? AND customer_id = ?",
        vec![(&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE OR IGNORE customer_wishlists SET customer_id = ? WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "DELETE FROM customer_wishlists WHERE shop_id = ? AND customer_id = ?",
        vec![(&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE customer_notes SET customer_id = ?, updated_at_ms = ? WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), now_ms.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE customer_consents SET customer_id = ? WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE OR IGNORE store_credit_accounts SET customer_id = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), now_ms.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "UPDATE OR IGNORE company_members SET customer_id = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND customer_id = ?",
        vec![target_account_id.into(), now_ms.into(), (&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    stmts.push(SqlStmt::new(
        "DELETE FROM company_members WHERE shop_id = ? AND customer_id = ?",
        vec![(&ctx.shop_id).into(), guest_customer_id.into()],
    ));
    let next_order_count = target
        .order_count
        .checked_add(guest.order_count)
        .ok_or(EngineError::MathOverflow)?;
    let next_order_total = target
        .order_total_minor
        .checked_add(guest.order_total_minor)
        .ok_or(EngineError::MathOverflow)?;
    let next_loyalty = target
        .loyalty_points
        .checked_add(guest.loyalty_points)
        .ok_or(EngineError::MathOverflow)?;
    let target_upd_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE customers
         SET order_count = ?, order_total_minor = ?,
             loyalty_points = ?, updated_at_ms = ?, version = version + 1
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            next_order_count.into(),
            next_order_total.into(),
            next_loyalty.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            target_account_id.into(),
            target.version.into(),
        ],
    ));
    let guest_del_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE customers
         SET deleted_at_ms = ?, email_hmac = NULL, phone_hmac = NULL, updated_at_ms = ?, version = version + 1
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            now_ms.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            guest_customer_id.into(),
            guest.version.into(),
        ],
    ));
    stmts.push(build_history_stmt(
        ctx,
        target_account_id,
        "GUEST_CUSTOMER_MERGED",
        serde_json::json!({ "source_guest_id": guest_customer_id }),
        now_ms,
    ));

    let outbox = OutboxMutation::from_event(DomainEvent::CustomerMerged {
        shop_id: ctx.shop_id.clone(),
        source_guest_id: guest_customer_id.clone(),
        target_customer_id: target_account_id.clone(),
    })?;
    let results = commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    if results.get(target_upd_idx).is_none_or(|r| r.rows_affected == 0)
        || results.get(guest_del_idx).is_none_or(|r| r.rows_affected == 0)
    {
        return Err(EngineError::Conflict {
            message: "Concurrent modification interrupted guest customer merge".to_string(),
        });
    }
    Ok(())
}
