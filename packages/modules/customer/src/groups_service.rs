//! CustomerGroups (with seller marketplace isolation & system-default delete protection)
//! and marketplace `seller_customer_links`.

use crate::inputs::{CreateCustomerGroupInput, UpdateCustomerGroupInput};
use crate::models::CustomerGroupDto;
use crate::repository::{opt_id_sql, opt_text_sql, CustomerRepository};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerGroupId, CustomerGroupMemberId, CustomerId, EngineError, RequestContext, SellerId,
    UlidId,
};
use storeos_mod_common::{
    actor_label_for_audit, clean_metadata_map, commit_with_outbox, dedup_typed_ids, guard_write,
    merge_clean_metadata, normalize_optional_clean, require_non_empty, OutboxMutation,
};

pub async fn create_customer_group(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreateCustomerGroupInput,
    now_ms: i64,
) -> Result<CustomerGroupDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer_group", "create")?;
    let name = require_non_empty(&input.name, "INVALID_GROUP_NAME", "group name", 80)?;
    let desc = input.description.trim().chars().take(512).collect::<String>();
    let tax_code = normalize_optional_clean(input.tax_code, "INVALID_TAX_CODE", "tax_code", 48)?;
    let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
    let id = CustomerGroupId::new();
    let creator = actor_label_for_audit(&ctx.actor);

    let stmt = SqlStmt::new(
        "INSERT INTO customer_groups (
            id, shop_id, name, description, seller_id, is_system_default, registration_active,
            only_company_registration, default_payment_terms_days, tax_code, created_by,
            metadata_json, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            name.into(),
            desc.into(),
            opt_id_sql(input.seller_id.as_ref()),
            input.is_system_default.into(),
            input.registration_active.into(),
            input.only_company_registration.into(),
            input.default_payment_terms_days.max(0).into(),
            opt_text_sql(tax_code.as_deref()),
            creator.into(),
            meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("customer.group_created", serde_json::json!({ "group_id": id })),
        now_ms,
    )
    .await?;

    CustomerRepository::find_group_by_id(store, &ctx.shop_id, &id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: id.to_string(),
        })
}

pub async fn update_customer_group_occ(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpdateCustomerGroupInput,
    now_ms: i64,
) -> Result<CustomerGroupDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer_group", "update")?;
    let prev = CustomerRepository::find_group_by_id(store, &ctx.shop_id, &input.group_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: input.group_id.to_string(),
        })?;
    if prev.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on group {}: expected v{}, current v{}",
                prev.id, input.expected_version, prev.version
            ),
        });
    }

    let name = match input.name {
        Some(n) => require_non_empty(&n, "INVALID_GROUP_NAME", "group name", 80)?,
        None => prev.name,
    };
    let desc = input
        .description
        .map(|d| d.trim().chars().take(512).collect())
        .unwrap_or(prev.description);
    let tax_code = match input.tax_code {
        Some(opt) => normalize_optional_clean(opt, "INVALID_TAX_CODE", "tax_code", 48)?,
        None => prev.tax_code,
    };
    let (_, meta_json) = merge_clean_metadata(input.metadata, prev.metadata)?;

    let stmt = SqlStmt::new(
        "UPDATE customer_groups SET
            name = ?, description = ?, registration_active = ?, only_company_registration = ?,
            default_payment_terms_days = ?, tax_code = ?, metadata_json = ?,
            version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            name.into(),
            desc.into(),
            input.registration_active.unwrap_or(prev.registration_active).into(),
            input
                .only_company_registration
                .unwrap_or(prev.only_company_registration)
                .into(),
            input
                .default_payment_terms_days
                .unwrap_or(prev.default_payment_terms_days)
                .max(0)
                .into(),
            opt_text_sql(tax_code.as_deref()),
            meta_json.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&prev.id).into(),
            input.expected_version.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("customer.group_updated", serde_json::json!({ "group_id": prev.id })),
        now_ms,
    )
    .await?;

    CustomerRepository::find_group_by_id(store, &ctx.shop_id, &prev.id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: prev.id.to_string(),
        })
}

pub async fn soft_delete_customer_group(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    group_id: &CustomerGroupId,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer_group", "delete")?;
    let prev = CustomerRepository::find_group_by_id(store, &ctx.shop_id, group_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: group_id.to_string(),
        })?;
    if prev.is_system_default {
        return Err(EngineError::Validation {
            code: "SYSTEM_DEFAULT_GROUP_PROTECTED",
            message: "System default customer group cannot be deleted".to_string(),
        });
    }

    let stmts = vec![
        SqlStmt::new(
            "UPDATE customer_groups SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
             WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), group_id.into()],
        ),
        SqlStmt::new(
            "DELETE FROM customer_group_members WHERE shop_id = ? AND customer_group_id = ?",
            vec![(&ctx.shop_id).into(), group_id.into()],
        ),
    ];
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named("customer.group_deleted", serde_json::json!({ "group_id": group_id })),
        now_ms,
    )
    .await
    .map(|_| ())
}

pub async fn add_customers_to_group(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    group_id: &CustomerGroupId,
    customer_ids: Vec<CustomerId>,
    seller_scope: Option<&SellerId>,
    now_ms: i64,
) -> Result<usize, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer_group", "update")?;
    let group = CustomerRepository::find_group_by_id(store, &ctx.shop_id, group_id)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: group_id.to_string(),
        })?;
    if let Some(seller) = seller_scope
        && group.seller_id.as_ref() != Some(seller)
    {
        return Err(EngineError::NotFound {
            entity: "customer_group".to_string(),
            id: group_id.to_string(),
        });
    }

    let unique = dedup_typed_ids(&customer_ids);
    let creator = actor_label_for_audit(&ctx.actor);
    let mut stmts = Vec::new();
    for cid in &unique {
        let exists = CustomerRepository::find_customer_by_id(store, &ctx.shop_id, cid, false, None)
            .await?
            .is_some();
        if !exists {
            return Err(EngineError::NotFound {
                entity: "customer".to_string(),
                id: cid.to_string(),
            });
        }
        if let Some(seller) = seller_scope
            && !CustomerRepository::is_seller_linked_to_customer(store, &ctx.shop_id, seller, cid)
                .await?
        {
            return Err(EngineError::NotFound {
                entity: "customer".to_string(),
                id: cid.to_string(),
            });
        }
        let mid = CustomerGroupMemberId::new();
        stmts.push(SqlStmt::new(
            "INSERT OR IGNORE INTO customer_group_members (id, shop_id, customer_group_id, customer_id, created_by, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                mid.into(),
                (&ctx.shop_id).into(),
                group_id.into(),
                cid.into(),
                creator.clone().into(),
                now_ms.into(),
            ],
        ));
    }
    let count = unique.len();
    if count > 0 {
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "customer.group_members_added",
                serde_json::json!({ "group_id": group_id, "count": count }),
            ),
            now_ms,
        )
        .await?;
    }
    Ok(count)
}

pub async fn link_seller_customer(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    seller_id: &SellerId,
    customer_id: &CustomerId,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer", "update")?;
    let exists =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, customer_id, false, None)
            .await?
            .is_some();
    if !exists {
        return Err(EngineError::NotFound {
            entity: "customer".to_string(),
            id: customer_id.to_string(),
        });
    }
    let link_id = UlidId::new();
    let stmt = SqlStmt::new(
        "INSERT OR IGNORE INTO seller_customer_links (id, shop_id, seller_id, customer_id, created_at_ms)
         VALUES (?, ?, ?, ?, ?)",
        vec![
            link_id.into(),
            (&ctx.shop_id).into(),
            seller_id.into(),
            customer_id.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "customer.seller_linked",
            serde_json::json!({ "seller_id": seller_id, "customer_id": customer_id }),
        ),
        now_ms,
    )
    .await
    .map(|_| ())
}
