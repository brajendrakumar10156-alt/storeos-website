//! Address SQL builders, snapshot cloning, and in-place OCC update statements.

use crate::models::CustomerAddressDto;
use crate::pii_crypto::{
    format_phone_masked, redact_address_for_actor, seal_address_phone, CustomerPiiKeys,
};
use crate::repository::{opt_id_sql, opt_text_sql, CustomerRepository};
use crate::validators::ValidatedAddressPayload;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CompanyId, CustomerAddressId, CustomerId, EngineError, RequestContext, ShopId, UlidId,
};
use storeos_mod_common::{actor_label_for_audit, commit_with_outbox, OutboxMutation};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_replacement_from_snapshot(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    snapshot: &CustomerAddressDto,
    valid: &ValidatedAddressPayload,
    def_ship: bool,
    def_bill: bool,
    now_ms: i64,
) -> Result<CustomerAddressDto, EngineError> {
    let new_id = CustomerAddressId::new();
    let mut stmts = vec![SqlStmt::new(
        "UPDATE customer_addresses
         SET is_default_shipping = 0, is_default_billing = 0, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
        vec![now_ms.into(), (&ctx.shop_id).into(), (&snapshot.id).into()],
    )];
    append_default_clear_stmts(&ctx.shop_id, customer_id, def_ship, def_bill, &mut stmts);
    stmts.push(build_address_insert_stmt(
        &new_id,
        ctx,
        keys,
        Some(customer_id),
        None,
        valid,
        def_ship,
        def_bill,
        false,
        now_ms,
    )?);
    stmts.push(history_addr_stmt(
        ctx,
        customer_id,
        "ADDRESS_CLONED_FROM_SNAPSHOT",
        &new_id,
        now_ms,
    ));

    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.address_updated",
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn update_existing_address_in_place(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: &CustomerId,
    existing: &CustomerAddressDto,
    valid: &ValidatedAddressPayload,
    set_ship: bool,
    set_bill: bool,
    now_ms: i64,
) -> Result<CustomerAddressDto, EngineError> {
    let phone_masked = format_phone_masked(valid.phone_e164.as_deref());
    let phone_sealed = valid
        .phone_e164
        .as_deref()
        .map(|p| seal_address_phone(keys, &ctx.shop_id, &existing.id, p))
        .transpose()?;

    let mut stmts = Vec::new();
    append_default_clear_stmts(&ctx.shop_id, customer_id, set_ship, set_bill, &mut stmts);
    let update_idx = stmts.len();
    stmts.push(SqlStmt::new(
        "UPDATE customer_addresses SET
            label = ?, address_kind = ?, recipient_name = ?, first_name = ?, last_name = ?,
            company = ?, house = ?, street = ?, landmark = ?, line_1 = ?, line_2 = ?, city = ?,
            province = ?, gst_state_code = ?, postal_code = ?, country_code = ?, courier_line = ?,
            is_vague_landmark = ?, cod_eligible_hint = ?, phone_masked = ?, phone_sealed = ?,
            is_default_shipping = ?, is_default_billing = ?, metadata_json = ?,
            version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            opt_text_sql(valid.label.as_deref()),
            valid.address_kind.as_str().into(),
            opt_text_sql(valid.recipient_name.as_deref()),
            opt_text_sql(valid.first_name.as_deref()),
            opt_text_sql(valid.last_name.as_deref()),
            opt_text_sql(valid.company.as_deref()),
            opt_text_sql(valid.house.as_deref()),
            opt_text_sql(valid.street.as_deref()),
            opt_text_sql(valid.landmark.as_deref()),
            valid.line_1.clone().into(),
            opt_text_sql(valid.line_2.as_deref()),
            opt_text_sql(valid.city.as_deref()),
            opt_text_sql(valid.province.as_deref()),
            opt_text_sql(valid.gst_state_code.as_deref()),
            opt_text_sql(valid.postal_code.as_deref()),
            valid.country_code.clone().into(),
            valid.courier_line.clone().into(),
            valid.is_vague_landmark.into(),
            valid.cod_eligible_hint.into(),
            opt_text_sql(phone_masked.as_deref()),
            opt_text_sql(phone_sealed.as_deref()),
            set_ship.into(),
            set_bill.into(),
            valid.metadata_json.clone().into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&existing.id).into(),
            existing.version.into(),
        ],
    ));
    stmts.push(history_addr_stmt(
        ctx,
        customer_id,
        "ADDRESS_UPDATED",
        &existing.id,
        now_ms,
    ));

    let res = commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.address_updated",
            serde_json::json!({ "customer_id": customer_id, "address_id": existing.id }),
        ),
        now_ms,
    )
    .await?;
    if res.get(update_idx).is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict updating address {}", existing.id),
        });
    }

    let mut dto =
        CustomerRepository::find_address_by_id(store, &ctx.shop_id, &existing.id, Some(keys))
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer_address".to_string(),
                id: existing.id.to_string(),
            })?;
    redact_address_for_actor(&ctx.actor, &mut dto);
    Ok(dto)
}

pub(crate) fn append_default_clear_stmts(
    shop_id: &ShopId,
    customer_id: &CustomerId,
    clear_ship: bool,
    clear_bill: bool,
    stmts: &mut Vec<SqlStmt>,
) {
    if clear_ship {
        stmts.push(SqlStmt::new(
            "UPDATE customer_addresses SET is_default_shipping = 0
             WHERE shop_id = ? AND customer_id = ? AND is_default_shipping = 1 AND deleted_at_ms IS NULL",
            vec![shop_id.into(), customer_id.into()],
        ));
    }
    if clear_bill {
        stmts.push(SqlStmt::new(
            "UPDATE customer_addresses SET is_default_billing = 0
             WHERE shop_id = ? AND customer_id = ? AND is_default_billing = 1 AND deleted_at_ms IS NULL",
            vec![shop_id.into(), customer_id.into()],
        ));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_address_insert_stmt(
    id: &CustomerAddressId,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    customer_id: Option<&CustomerId>,
    company_id: Option<&CompanyId>,
    valid: &ValidatedAddressPayload,
    is_default_shipping: bool,
    is_default_billing: bool,
    is_locked_snapshot: bool,
    now_ms: i64,
) -> Result<SqlStmt, EngineError> {
    let phone_masked = format_phone_masked(valid.phone_e164.as_deref());
    let phone_sealed = valid
        .phone_e164
        .as_deref()
        .map(|p| seal_address_phone(keys, &ctx.shop_id, id, p))
        .transpose()?;

    Ok(SqlStmt::new(
        "INSERT INTO customer_addresses (
            id, shop_id, customer_id, company_id, label, address_kind, recipient_name, first_name,
            last_name, company, house, street, landmark, line_1, line_2, city, province,
            gst_state_code, postal_code, country_code, courier_line, is_vague_landmark,
            cod_eligible_hint, phone_masked, phone_sealed, is_default_shipping,
            is_default_billing, is_locked_snapshot, metadata_json, version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
        vec![
            id.into(),
            (&ctx.shop_id).into(),
            opt_id_sql(customer_id),
            opt_id_sql(company_id),
            opt_text_sql(valid.label.as_deref()),
            valid.address_kind.as_str().into(),
            opt_text_sql(valid.recipient_name.as_deref()),
            opt_text_sql(valid.first_name.as_deref()),
            opt_text_sql(valid.last_name.as_deref()),
            opt_text_sql(valid.company.as_deref()),
            opt_text_sql(valid.house.as_deref()),
            opt_text_sql(valid.street.as_deref()),
            opt_text_sql(valid.landmark.as_deref()),
            valid.line_1.clone().into(),
            opt_text_sql(valid.line_2.as_deref()),
            opt_text_sql(valid.city.as_deref()),
            opt_text_sql(valid.province.as_deref()),
            opt_text_sql(valid.gst_state_code.as_deref()),
            opt_text_sql(valid.postal_code.as_deref()),
            valid.country_code.clone().into(),
            valid.courier_line.clone().into(),
            valid.is_vague_landmark.into(),
            valid.cod_eligible_hint.into(),
            opt_text_sql(phone_masked.as_deref()),
            opt_text_sql(phone_sealed.as_deref()),
            is_default_shipping.into(),
            is_default_billing.into(),
            is_locked_snapshot.into(),
            valid.metadata_json.clone().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    ))
}

pub(crate) fn history_addr_stmt(
    ctx: &RequestContext,
    customer_id: &CustomerId,
    event_type: &str,
    addr_id: &CustomerAddressId,
    now_ms: i64,
) -> SqlStmt {
    let hid = UlidId::new();
    let data = serde_json::json!({ "address_id": addr_id }).to_string();
    SqlStmt::new(
        "INSERT INTO customer_history (id, shop_id, customer_id, event_type, actor_label, data_json, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        vec![
            hid.into(),
            (&ctx.shop_id).into(),
            customer_id.into(),
            event_type.into(),
            actor_label_for_audit(&ctx.actor).into(),
            data.into(),
            now_ms.into(),
        ],
    )
}
