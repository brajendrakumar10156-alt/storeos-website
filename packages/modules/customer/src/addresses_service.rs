//! Unified customer address book service: India courier + international ISO validation,
//! three-state default slots, partial-unique default protection, order-snapshot immutability,
//! auto-promotion of next active default on delete, and self-scoped storefront guards.

use crate::address_sql::{
    append_default_clear_stmts, build_address_insert_stmt, history_addr_stmt,
    insert_replacement_from_snapshot, update_existing_address_in_place,
};
use crate::inputs::UpsertAddressInput;
use crate::models::{CustomerAddressDto, CustomerStatus};
use crate::pii_crypto::{redact_address_for_actor, CustomerPiiKeys};
use crate::repository::CustomerRepository;
use crate::validators::{validate_and_format_address, MAX_ADDRESSES_PER_CUSTOMER};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CustomerAddressId, CustomerId, EngineError, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, OutboxMutation,
};

fn guard_address_access(
    ctx: &RequestContext,
    target_customer_id: &CustomerId,
    is_write: bool,
    op: &str,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(target_customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_address_blocked".to_string(),
            });
        }
        return if is_write {
            guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")
        } else {
            guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")
        };
    }
    if is_write {
        guard_write(ctx, &ctx.shop_id, "customer_address", op)
    } else {
        guard_read(ctx, &ctx.shop_id, "customer_address", op)
    }
}

pub async fn list_customer_addresses(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
) -> Result<Vec<CustomerAddressDto>, EngineError> {
    guard_address_access(ctx, customer_id, false, "read")?;
    let mut rows =
        CustomerRepository::fetch_addresses_for_customer(store, &ctx.shop_id, customer_id, Some(keys))
            .await?;
    for row in &mut rows {
        redact_address_for_actor(&ctx.actor, row);
    }
    Ok(rows)
}

pub async fn upsert_customer_address(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    input: UpsertAddressInput,
    now_ms: i64,
) -> Result<CustomerAddressDto, EngineError> {
    let op = if input.id.is_some() { "update" } else { "create" };
    guard_address_access(ctx, customer_id, true, op)?;

    let cust = CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, None)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer".to_string(),
            id: customer_id.to_string(),
        })?;
    if cust.status == CustomerStatus::Redacted {
        return Err(EngineError::Validation {
            code: "CUSTOMER_REDACTED",
            message: "Cannot modify addresses of an erased customer".to_string(),
        });
    }

    let existing_list =
        CustomerRepository::fetch_addresses_for_customer(store, &ctx.shop_id, customer_id, None)
            .await?;
    let valid = validate_and_format_address(&input)?;

    if let Some(ref existing_id) = input.id {
        let existing = existing_list
            .iter()
            .find(|a| &a.id == existing_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer_address".to_string(),
                id: existing_id.to_string(),
            })?;
        let expected_ver = input.expected_version.unwrap_or(existing.version);
        if expected_ver != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "OCC conflict on customer_address {}: expected v{}, current v{}",
                    existing.id, expected_ver, existing.version
                ),
            });
        }
        let set_ship = input.is_default_shipping.unwrap_or(existing.is_default_shipping);
        let set_bill = input.is_default_billing.unwrap_or(existing.is_default_billing);

        if existing.is_locked_snapshot {
            return insert_replacement_from_snapshot(
                store,
                sink,
                ctx,
                keys,
                customer_id,
                existing,
                &valid,
                set_ship,
                set_bill,
                now_ms,
            )
            .await;
        }
        return update_existing_address_in_place(
            store, sink, ctx, keys, customer_id, existing, &valid, set_ship, set_bill, now_ms,
        )
        .await;
    }

    if existing_list.len() >= MAX_ADDRESSES_PER_CUSTOMER {
        return Err(EngineError::Validation {
            code: "MAX_ADDRESSES_EXCEEDED",
            message: format!("Customer may hold at most {MAX_ADDRESSES_PER_CUSTOMER} active addresses"),
        });
    }
    let has_duplicate = existing_list.iter().any(|a| {
        a.line_1.eq_ignore_ascii_case(&valid.line_1)
            && a.postal_code.as_deref() == valid.postal_code.as_deref()
            && a.country_code == valid.country_code
    });
    if has_duplicate {
        return Err(EngineError::Conflict {
            message: "Identical address already exists in customer address book".to_string(),
        });
    }

    let is_first = existing_list.is_empty();
    let set_ship = input.is_default_shipping.unwrap_or(is_first);
    let set_bill = input.is_default_billing.unwrap_or(is_first);
    let new_id = CustomerAddressId::new();

    let mut stmts = Vec::new();
    append_default_clear_stmts(&ctx.shop_id, customer_id, set_ship, set_bill, &mut stmts);
    stmts.push(build_address_insert_stmt(
        &new_id,
        ctx,
        keys,
        Some(customer_id),
        None,
        &valid,
        set_ship,
        set_bill,
        input.is_locked_snapshot,
        now_ms,
    )?);
    stmts.push(history_addr_stmt(ctx, customer_id, "ADDRESS_CREATED", &new_id, now_ms));

    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.address_created",
            serde_json::json!({ "customer_id": customer_id, "address_id": new_id }),
        ),
        now_ms,
    )
    .await?;

    let mut dto =
        CustomerRepository::find_address_by_id(store, &ctx.shop_id, &new_id, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer_address".to_string(),
                id: new_id.to_string(),
            })?;
    redact_address_for_actor(&ctx.actor, &mut dto);
    Ok(dto)
}

pub async fn delete_customer_address(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    customer_id: &CustomerId,
    address_id: &CustomerAddressId,
    expected_version: Option<i64>,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_address_access(ctx, customer_id, true, "delete")?;
    let all =
        CustomerRepository::fetch_addresses_for_customer(store, &ctx.shop_id, customer_id, None)
            .await?;
    let target = all
        .iter()
        .find(|a| &a.id == address_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_address".to_string(),
            id: address_id.to_string(),
        })?;
    let exp = expected_version.unwrap_or(target.version);
    if exp != target.version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict deleting address {}: expected v{}, current v{}",
                target.id, exp, target.version
            ),
        });
    }

    let mut stmts = vec![SqlStmt::new(
        "UPDATE customer_addresses
         SET deleted_at_ms = ?, is_default_shipping = 0, is_default_billing = 0, version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            now_ms.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            address_id.into(),
            exp.into(),
        ],
    )];

    if let Some(next_addr) = all.iter().find(|a| &a.id != address_id && !a.is_locked_snapshot) {
        if target.is_default_shipping {
            stmts.push(SqlStmt::new(
                "UPDATE customer_addresses SET is_default_shipping = 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&next_addr.id).into()],
            ));
        }
        if target.is_default_billing {
            stmts.push(SqlStmt::new(
                "UPDATE customer_addresses SET is_default_billing = 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&next_addr.id).into()],
            ));
        }
    }
    stmts.push(history_addr_stmt(
        ctx,
        customer_id,
        "ADDRESS_DELETED",
        address_id,
        now_ms,
    ));

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.address_deleted",
            serde_json::json!({ "customer_id": customer_id, "address_id": address_id }),
        ),
        now_ms,
    )
    .await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict deleting address {address_id}"),
        });
    }
    Ok(())
}
