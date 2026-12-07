//! Sub-operations for `TaxRegionRateService`: TaxProvider config sealing, TaxRate CRUD & TaxRateRule replacement (`storeos-tax`).

use crate::decoders::{opt_bool_i64_sql, opt_i64_sql, opt_text_sql};
use crate::migrations::SYSTEM_TAX_PROVIDER_ID;
use crate::models::{TaxProviderDto, TaxRateDto, TaxRateRuleDto};
use crate::models_inputs::{
    CreateTaxRateInput, CreateTaxRateRuleInput, ProviderConfigInput, UpdateTaxRateInput,
};
use crate::repository::TaxRepository;
use crate::validators::{validate_provider_slug, validate_rate_ppm, validate_tax_metadata};
use serde_json::{json, Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::seal_secret_v2;
use storeos_kernel::types::{
    reject_pci_or_bank_json, EngineError, RequestContext, SecretString, TaxProviderConfigId,
    TaxRateId, TaxRateRuleId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_write, require_non_empty, OutboxMutation,
};

const D1_RULE_CHUNK: usize = 80;

pub(crate) fn serialize_clean_meta(meta: &Map<String, Value>) -> Result<String, EngineError> {
    let val = validate_tax_metadata(meta)?;
    serde_json::to_string(&val)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize metadata: {e}")))
}

pub(crate) async fn upsert_provider_config_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_key: &SecretString,
    input: ProviderConfigInput,
    now_ms: i64,
) -> Result<TaxProviderDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_provider", "update")?;
    let provider_id = validate_provider_slug(&input.provider_id)?;
    let name = require_non_empty(&input.name, "INVALID_PROVIDER_NAME", "Provider name", 120)?;
    let masked_val = validate_tax_metadata(&input.config_masked)?;
    reject_pci_or_bank_json(&masked_val)?;
    let masked_json = serde_json::to_string(&masked_val)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize provider config: {e}")))?;
    let caps_json = serde_json::to_string(&input.capabilities)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize provider caps: {e}")))?;

    let existing = TaxRepository::list_providers(store, &ctx.shop_id)
        .await?
        .into_iter()
        .find(|p| p.provider_id == provider_id);

    let sealed_creds = match input.raw_credentials_json {
        Some(ref raw) if !raw.trim().is_empty() => Some(seal_secret_v2(
            master_key,
            &format!("tax_provider:{}:{provider_id}", ctx.shop_id),
            &SecretString::new(raw.as_str()),
        )?),
        _ => None,
    };

    let is_system = provider_id == SYSTEM_TAX_PROVIDER_ID;
    let (stmt, id, created_at_ms, has_credentials) = if let Some(prev) = existing {
        let keep_creds = sealed_creds.is_none() && prev.has_credentials;
        let stmt = if let Some(ref sealed) = sealed_creds {
            SqlStmt::new(
                "UPDATE tax_providers
                 SET name = ?, is_enabled = ?, capabilities_json = ?, config_masked_json = ?,
                     sealed_credentials = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    name.clone().into(), i64::from(input.is_enabled).into(), caps_json.into(),
                    masked_json.into(), sealed.clone().into(), now_ms.into(),
                    (&ctx.shop_id).into(), (&prev.id).into(),
                ],
            )
        } else {
            SqlStmt::new(
                "UPDATE tax_providers
                 SET name = ?, is_enabled = ?, capabilities_json = ?, config_masked_json = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![
                    name.clone().into(), i64::from(input.is_enabled).into(), caps_json.into(),
                    masked_json.into(), now_ms.into(), (&ctx.shop_id).into(), (&prev.id).into(),
                ],
            )
        };
        (stmt, prev.id, prev.created_at_ms, keep_creds || sealed_creds.is_some())
    } else {
        let id = TaxProviderConfigId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO tax_providers (
                id, shop_id, provider_id, name, is_enabled, is_system, capabilities_json,
                config_masked_json, sealed_credentials, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&id).into(), (&ctx.shop_id).into(), provider_id.clone().into(), name.clone().into(),
                i64::from(input.is_enabled).into(), i64::from(is_system).into(), caps_json.into(),
                masked_json.into(), opt_text_sql(sealed_creds.as_deref()), now_ms.into(), now_ms.into(),
            ],
        );
        (stmt, id, now_ms, sealed_creds.is_some())
    };

    let mutation = OutboxMutation::named(
        "tax.provider.upserted",
        json!({ "shop_id": ctx.shop_id, "id": id, "provider_id": provider_id }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

    Ok(TaxProviderDto {
        id, shop_id: ctx.shop_id.clone(), provider_id, name, is_enabled: input.is_enabled,
        is_system, capabilities: input.capabilities, config_masked: input.config_masked,
        has_credentials, created_at_ms, updated_at_ms: now_ms,
    })
}

pub(crate) async fn create_tax_rate_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreateTaxRateInput,
    now_ms: i64,
) -> Result<TaxRateDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate", "create")?;
    if TaxRepository::find_region_by_id(store, &ctx.shop_id, &input.tax_region_id, false).await?.is_none() {
        return Err(EngineError::NotFound { entity: "TaxRegion".to_string(), id: input.tax_region_id.to_string() });
    }
    let name = require_non_empty(&input.name, "INVALID_TAX_RATE_NAME", "Tax rate name", 120)?;
    let code = require_non_empty(&input.code, "INVALID_TAX_RATE_CODE", "Tax rate code", 48)?;
    validate_rate_ppm(input.rate_ppm)?;
    validate_rate_ppm(input.cess_ppm)?;
    if input.fixed_per_qty_minor < 0 {
        return Err(EngineError::Validation { code: "NEGATIVE_FIXED_TAX", message: "fixed_per_qty_minor must be >= 0".to_string() });
    }
    if let (Some(f), Some(t)) = (input.effective_from_ms, input.expires_at_ms) && f > t {
        return Err(EngineError::Validation { code: "INVALID_RATE_WINDOW", message: "effective_from_ms > expires_at_ms".to_string() });
    }
    let meta_json = serialize_clean_meta(&input.metadata)?;
    let id = TaxRateId::new();
    let actor_label = actor_label_for_audit(&ctx.actor);

    let stmt = SqlStmt::new(
        "INSERT INTO tax_rates (
            id, shop_id, tax_region_id, name, code, rate_ppm, cess_ppm, fixed_per_qty_minor,
            tax_scope, is_default, is_combinable, is_compound, price_include_override,
            customer_group_id, effective_from_ms, expires_at_ms, metadata_json,
            created_by, version, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
        vec![
            (&id).into(), (&ctx.shop_id).into(), (&input.tax_region_id).into(),
            name.clone().into(), code.clone().into(), input.rate_ppm.into(),
            input.cess_ppm.into(), input.fixed_per_qty_minor.into(), input.tax_scope.as_str().into(),
            i64::from(input.is_default).into(), i64::from(input.is_combinable).into(),
            i64::from(input.is_compound).into(), opt_bool_i64_sql(input.price_include_override),
            opt_text_sql(input.customer_group_id.as_deref()), opt_i64_sql(input.effective_from_ms),
            opt_i64_sql(input.expires_at_ms), meta_json.into(), actor_label.clone().into(),
            now_ms.into(), now_ms.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "tax.rate.created",
        json!({ "shop_id": ctx.shop_id, "id": id, "tax_region_id": input.tax_region_id }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

    Ok(TaxRateDto {
        id, shop_id: ctx.shop_id.clone(), tax_region_id: input.tax_region_id, name, code,
        rate_ppm: input.rate_ppm, cess_ppm: input.cess_ppm, fixed_per_qty_minor: input.fixed_per_qty_minor,
        tax_scope: input.tax_scope, is_default: input.is_default, is_combinable: input.is_combinable,
        is_compound: input.is_compound, price_include_override: input.price_include_override,
        customer_group_id: input.customer_group_id, effective_from_ms: input.effective_from_ms,
        expires_at_ms: input.expires_at_ms, metadata: input.metadata, created_by: Some(actor_label),
        version: 1, created_at_ms: now_ms, updated_at_ms: now_ms, deleted_at_ms: None,
    })
}

pub(crate) async fn update_tax_rate_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    rate_id: &TaxRateId,
    input: UpdateTaxRateInput,
    now_ms: i64,
) -> Result<TaxRateDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate", "update")?;
    let mut rate = TaxRepository::find_rate_by_id(store, &ctx.shop_id, rate_id, false)
        .await?
        .ok_or_else(|| EngineError::NotFound { entity: "TaxRate".to_string(), id: rate_id.to_string() })?;
    if rate.version != input.expected_version {
        return Err(EngineError::Conflict { message: "TaxRate version mismatch".to_string() });
    }
    if let Some(n) = input.name { rate.name = require_non_empty(&n, "INVALID_TAX_RATE_NAME", "Tax rate name", 120)?; }
    if let Some(c) = input.code { rate.code = require_non_empty(&c, "INVALID_TAX_RATE_CODE", "Tax rate code", 48)?; }
    if let Some(ppm) = input.rate_ppm { rate.rate_ppm = validate_rate_ppm(ppm)?; }
    if let Some(cess) = input.cess_ppm { rate.cess_ppm = validate_rate_ppm(cess)?; }
    if let Some(d) = input.is_default { rate.is_default = d; }
    if let Some(c) = input.is_combinable { rate.is_combinable = c; }
    if let Some(c) = input.is_compound { rate.is_compound = c; }
    if let Some(p) = input.price_include_override { rate.price_include_override = p; }
    if let Some(e) = input.effective_from_ms { rate.effective_from_ms = e; }
    if let Some(e) = input.expires_at_ms { rate.expires_at_ms = e; }
    if let Some(m) = input.metadata { rate.metadata = m; }
    let meta_json = serialize_clean_meta(&rate.metadata)?;
    rate.version += 1;
    rate.updated_at_ms = now_ms;

    let stmt = SqlStmt::new(
        "UPDATE tax_rates
         SET name = ?, code = ?, rate_ppm = ?, cess_ppm = ?, is_default = ?, is_combinable = ?,
             is_compound = ?, price_include_override = ?, effective_from_ms = ?, expires_at_ms = ?,
             metadata_json = ?, version = ?, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            rate.name.clone().into(), rate.code.clone().into(), rate.rate_ppm.into(),
            rate.cess_ppm.into(), i64::from(rate.is_default).into(), i64::from(rate.is_combinable).into(),
            i64::from(rate.is_compound).into(), opt_bool_i64_sql(rate.price_include_override),
            opt_i64_sql(rate.effective_from_ms), opt_i64_sql(rate.expires_at_ms),
            meta_json.into(), rate.version.into(), now_ms.into(),
            (&ctx.shop_id).into(), rate_id.into(), input.expected_version.into(),
        ],
    );
    let mutation = OutboxMutation::named("tax.rate.updated", json!({ "shop_id": ctx.shop_id, "id": rate_id }));
    let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
    if res.first().is_some_and(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict { message: "TaxRate modified concurrently".to_string() });
    }
    Ok(rate)
}

pub(crate) async fn delete_tax_rate_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    rate_id: &TaxRateId,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate", "delete")?;
    if TaxRepository::find_rate_by_id(store, &ctx.shop_id, rate_id, false).await?.is_none() {
        return Err(EngineError::NotFound { entity: "TaxRate".to_string(), id: rate_id.to_string() });
    }
    let stmts = vec![
        SqlStmt::new(
            "UPDATE tax_rate_rules SET deleted_at_ms = ? WHERE shop_id = ? AND tax_rate_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), rate_id.into()],
        ),
        SqlStmt::new(
            "UPDATE tax_rates SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), rate_id.into()],
        ),
    ];
    let mutation = OutboxMutation::named("tax.rate.deleted", json!({ "shop_id": ctx.shop_id, "id": rate_id }));
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    Ok(())
}

pub(crate) async fn create_rules_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    inputs: Vec<CreateTaxRateRuleInput>,
    now_ms: i64,
) -> Result<Vec<TaxRateRuleDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate_rule", "create")?;
    let actor_label = actor_label_for_audit(&ctx.actor);
    let mut stmts = Vec::with_capacity(inputs.len());
    let mut out = Vec::with_capacity(inputs.len());
    for inp in inputs {
        if TaxRepository::find_rate_by_id(store, &ctx.shop_id, &inp.tax_rate_id, false).await?.is_none() {
            return Err(EngineError::NotFound { entity: "TaxRate".to_string(), id: inp.tax_rate_id.to_string() });
        }
        let (stmt, dto) = build_rule_insert(ctx, &actor_label, inp, now_ms)?;
        stmts.push(stmt);
        out.push(dto);
    }
    let mutation = OutboxMutation::named("tax.rate_rules.created", json!({ "shop_id": ctx.shop_id, "count": out.len() }));
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    Ok(out)
}

pub(crate) async fn delete_rules_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    rule_ids: &[TaxRateRuleId],
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate_rule", "delete")?;
    if rule_ids.is_empty() {
        return Ok(());
    }
    let mut stmts = Vec::new();
    for chunk in rule_ids.chunks(D1_RULE_CHUNK) {
        let ph = vec!["?"; chunk.len()].join(",");
        let mut params: Vec<SqlValue> = Vec::with_capacity(2 + chunk.len());
        params.push(now_ms.into());
        params.push((&ctx.shop_id).into());
        for id in chunk {
            params.push(id.into());
        }
        stmts.push(SqlStmt::new(
            format!("UPDATE tax_rate_rules SET deleted_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND id IN ({ph})"),
            params,
        ));
    }
    let mutation = OutboxMutation::named("tax.rate_rules.deleted", json!({ "shop_id": ctx.shop_id, "count": rule_ids.len() }));
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    Ok(())
}

pub(crate) async fn set_rules_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    rate_id: &TaxRateId,
    inputs: Vec<CreateTaxRateRuleInput>,
    now_ms: i64,
) -> Result<Vec<TaxRateRuleDto>, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_rate_rule", "update")?;
    if TaxRepository::find_rate_by_id(store, &ctx.shop_id, rate_id, false).await?.is_none() {
        return Err(EngineError::NotFound { entity: "TaxRate".to_string(), id: rate_id.to_string() });
    }
    let actor_label = actor_label_for_audit(&ctx.actor);
    let mut stmts = vec![SqlStmt::new(
        "UPDATE tax_rate_rules SET deleted_at_ms = ? WHERE shop_id = ? AND tax_rate_id = ? AND deleted_at_ms IS NULL",
        vec![now_ms.into(), (&ctx.shop_id).into(), rate_id.into()],
    )];
    let mut out = Vec::with_capacity(inputs.len());
    for inp in inputs {
        if &inp.tax_rate_id != rate_id {
            return Err(EngineError::Validation { code: "RULE_RATE_ID_MISMATCH", message: "All rules must match rate_id".to_string() });
        }
        let (stmt, dto) = build_rule_insert(ctx, &actor_label, inp, now_ms)?;
        stmts.push(stmt);
        out.push(dto);
    }
    let mutation = OutboxMutation::named("tax.rate_rules.replaced", json!({ "shop_id": ctx.shop_id, "tax_rate_id": rate_id, "count": out.len() }));
    commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
    Ok(out)
}

fn build_rule_insert(
    ctx: &RequestContext,
    actor_label: &str,
    inp: CreateTaxRateRuleInput,
    now_ms: i64,
) -> Result<(SqlStmt, TaxRateRuleDto), EngineError> {
    let ref_id = require_non_empty(&inp.reference_id, "INVALID_RULE_REF_ID", "Rule reference_id", 128)?;
    let meta_json = serialize_clean_meta(&inp.metadata)?;
    let id = TaxRateRuleId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO tax_rate_rules (
            id, shop_id, tax_rate_id, reference, reference_id, metadata_json, created_by, created_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&id).into(), (&ctx.shop_id).into(), (&inp.tax_rate_id).into(),
            inp.reference.as_str().into(), ref_id.clone().into(), meta_json.into(),
            actor_label.into(), now_ms.into(),
        ],
    );
    Ok((stmt, TaxRateRuleDto {
        id, shop_id: ctx.shop_id.clone(), tax_rate_id: inp.tax_rate_id,
        reference: inp.reference, reference_id: ref_id, metadata: inp.metadata,
        created_by: Some(actor_label.to_string()), created_at_ms: now_ms, deleted_at_ms: None,
    }))
}
