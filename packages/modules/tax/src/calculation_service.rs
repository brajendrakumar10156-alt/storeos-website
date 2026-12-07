//! Multi-provider TaxLine ledger sync, freeze guard & facade for encrypted identities/exemptions (`storeos-tax`).

use crate::decoders::opt_text_sql;
use crate::migrations::SYSTEM_TAX_PROVIDER_ID;
use crate::models::{ReplacementPolicy, TaxLineDto};
use crate::models_gst::{TaxExemptionCertDto, TaxIdentifierDto, TaxIdentifierKind};
use crate::models_gst_inputs::{
    CreateTaxExemptionCertInput, ReviewTaxExemptionCertInput, UpsertTaxIdentifierInput,
};
use crate::models_inputs::{
    CalculatedTaxLine, CalculatedTaxSummary, ManualTaxLineInput, ShippingTaxableInput,
    TaxCalculationContext, TaxableLineInput,
};
use crate::provider::{SystemTaxProvider, TaxProvider};
use crate::repository::TaxRepository;
use crate::repository_gst::GstRepository;
use crate::tax_identity_service::{
    create_exemption_cert_impl, resolve_tax_identifier_impl, review_exemption_cert_impl,
    upsert_tax_identifier_impl, ResolvedTaxIdentifier,
};
use crate::validators::{
    normalize_opt_province, validate_country_iso2, validate_provider_slug, validate_rate_ppm,
};
use serde_json::{json, Map};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::rbac::{enforce_permission, enforce_tenant_access};
use storeos_kernel::types::{
    CompanyId, CustomerId, EngineError, RequestContext, SecretString, ShopId, TaxLineId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, require_non_empty,
    OutboxMutation,
};

pub struct TaxCalculationService;

impl TaxCalculationService {
    #[allow(clippy::too_many_arguments)]
    pub async fn calculate_and_sync_tax_lines(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        calc_ctx: &TaxCalculationContext,
        items: &[TaxableLineInput],
        shipping: &[ShippingTaxableInput],
        policy: ReplacementPolicy,
        now_ms: i64,
    ) -> Result<CalculatedTaxSummary, EngineError> {
        enforce_tenant_access(ctx, &calc_ctx.shop_id)?;
        if is_storefront_actor(&ctx.actor) {
            ctx.require_store_mutation()?;
            enforce_permission(ctx, "store_cart", "write")?;
        } else if policy == ReplacementPolicy::None {
            guard_read(ctx, &calc_ctx.shop_id, "tax_rate", "read")?;
        } else {
            guard_write(ctx, &calc_ctx.shop_id, "tax_rate", "update")?;
        }

        let doc_id = require_non_empty(&calc_ctx.order_or_cart_id, "INVALID_TAX_DOC_ID", "order_or_cart_id", 128)?;
        let country_code = validate_country_iso2(&calc_ctx.country_code)?;
        let state_code = normalize_opt_province(&country_code, calc_ctx.province_code.as_deref(), true)?;

        let regions = TaxRepository::list_active_regions_for_country(store, &calc_ctx.shop_id, &country_code).await?;
        let active_provider_id = regions
            .iter()
            .find(|r| r.parent_id.is_none())
            .and_then(|r| r.provider_id.clone())
            .unwrap_or_else(|| SYSTEM_TAX_PROVIDER_ID.to_string());

        let existing = TaxRepository::list_tax_lines_for_document(store, &calc_ctx.shop_id, &doc_id).await?;
        if policy != ReplacementPolicy::None
            && existing
                .iter()
                .any(|l| l.is_frozen && !l.is_manual && l.provider_id == active_provider_id)
        {
            return Err(EngineError::InvalidStateTransition {
                entity: "tax_line",
                from: "FROZEN".to_string(),
                to: "CALCULATED".to_string(),
            });
        }

        let mut merged_ctx = calc_ctx.clone();
        merged_ctx.country_code = country_code.clone();
        merged_ctx.province_code = state_code.clone();
        if is_storefront_actor(&ctx.actor) {
            merged_ctx.is_buyer_exempt = false;
            merged_ctx.active_exemption_certs.clear();
        }
        if merged_ctx.customer_id.is_some() || merged_ctx.company_id.is_some() {
            let db_certs = GstRepository::list_exemption_certs_for_party(
                store,
                &calc_ctx.shop_id,
                merged_ctx.customer_id.as_ref().map(|c| c.as_str()),
                merged_ctx.company_id.as_ref().map(|c| c.as_str()),
                &country_code,
            )
            .await?;
            for cert in db_certs {
                if !merged_ctx.active_exemption_certs.iter().any(|c| c.id == cert.id) {
                    merged_ctx.active_exemption_certs.push(cert);
                }
            }
        }
        if country_code == "IN"
            && let Some(cfg) = GstRepository::find_tax_config(store, &calc_ctx.shop_id).await?
        {
            merged_ctx.india_gst_mode = Some(cfg.gst_mode);
            merged_ctx.rounding_mode = cfg.rounding_mode;
            merged_ctx.cash_rounding_interval_minor = cfg.cash_rounding_interval_minor;
            merged_ctx.shipping_strategy = cfg.shipping_tax_strategy;
        }

        let mut summary = SystemTaxProvider
            .estimate_tax_lines(store, &merged_ctx, items, shipping)
            .await?;
        for l in &mut summary.tax_lines {
            l.provider_id = active_provider_id.clone();
        }

        if summary.preserve_existing_manual_only || policy == ReplacementPolicy::None {
            return Ok(summary);
        }

        let mut stmts = Vec::new();
        match policy {
            ReplacementPolicy::Replace => {
                stmts.push(SqlStmt::new(
                    "DELETE FROM tax_lines
                     WHERE shop_id = ? AND order_or_cart_id = ? AND provider_id = ? AND is_manual = 0 AND is_frozen = 0",
                    vec![(&calc_ctx.shop_id).into(), doc_id.clone().into(), active_provider_id.into()],
                ));
            }
            ReplacementPolicy::Upsert => {
                for item in items {
                    stmts.push(SqlStmt::new(
                        "DELETE FROM tax_lines
                         WHERE shop_id = ? AND order_or_cart_id = ? AND provider_id = ?
                           AND target_kind = 'LINE_ITEM' AND target_id = ? AND is_manual = 0 AND is_frozen = 0",
                        vec![(&calc_ctx.shop_id).into(), doc_id.clone().into(), active_provider_id.clone().into(), item.line_id.clone().into()],
                    ));
                }
                for ship in shipping {
                    stmts.push(SqlStmt::new(
                        "DELETE FROM tax_lines
                         WHERE shop_id = ? AND order_or_cart_id = ? AND provider_id = ?
                           AND target_kind = 'SHIPPING_METHOD' AND target_id = ? AND is_manual = 0 AND is_frozen = 0",
                        vec![(&calc_ctx.shop_id).into(), doc_id.clone().into(), active_provider_id.clone().into(), ship.shipping_method_id.clone().into()],
                    ));
                }
            }
            ReplacementPolicy::None => {}
        }

        for line in &summary.tax_lines {
            stmts.push(build_calculated_tax_line_insert(
                &calc_ctx.shop_id, &doc_id, &country_code, state_code.as_deref(), line, now_ms,
            ));
        }

        let mutation = OutboxMutation::named(
            "tax.lines.synced",
            json!({ "shop_id": calc_ctx.shop_id, "order_or_cart_id": doc_id, "line_count": summary.tax_lines.len(), "tax_total_minor": summary.tax_total_minor }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(summary)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn apply_manual_tax_lines(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_or_cart_id: &str,
        country_code: &str,
        state_code: Option<&str>,
        provider_id: &str,
        lines: Vec<ManualTaxLineInput>,
        now_ms: i64,
    ) -> Result<Vec<TaxLineDto>, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "tax_line".to_string(),
                operation: "manual_override".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "tax_rate", "update")?;
        let doc_id = require_non_empty(order_or_cart_id, "INVALID_TAX_DOC_ID", "order_or_cart_id", 128)?;
        let country = validate_country_iso2(country_code)?;
        let state = normalize_opt_province(&country, state_code, true)?;
        let prov = validate_provider_slug(provider_id)?;

        let existing = TaxRepository::list_tax_lines_for_document(store, &ctx.shop_id, &doc_id).await?;
        if existing.iter().any(|l| l.is_frozen && l.provider_id == prov) {
            return Err(EngineError::InvalidStateTransition {
                entity: "tax_line", from: "FROZEN".to_string(), to: "MANUAL".to_string(),
            });
        }

        let mut stmts = Vec::with_capacity(lines.len());
        let mut out = Vec::with_capacity(lines.len());
        for inp in lines {
            let code = require_non_empty(&inp.code, "INVALID_TAX_CODE", "Tax code", 48)?;
            let target_id = require_non_empty(&inp.target_id, "INVALID_TAX_TARGET", "target_id", 128)?;
            validate_rate_ppm(inp.rate_ppm)?;
            if inp.amount_minor < 0 {
                return Err(EngineError::Validation { code: "NEGATIVE_TAX_AMOUNT", message: "Manual tax amount cannot be negative".to_string() });
            }
            let id = TaxLineId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO tax_lines (
                    id, shop_id, target_kind, target_id, order_or_cart_id, provider_id, tax_rate_id,
                    code, description, rate_ppm, amount_minor, is_inclusive, is_manual, is_frozen,
                    taxability_reason, country_code, state_code, original_tax_line_id, data_json,
                    metadata_json, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, 1, 0, ?, ?, ?, NULL, '{}', '{}', ?, ?)",
                vec![
                    (&id).into(), (&ctx.shop_id).into(), inp.target_kind.as_str().into(),
                    target_id.clone().into(), doc_id.clone().into(), prov.clone().into(),
                    code.clone().into(), opt_text_sql(inp.description.as_deref()),
                    inp.rate_ppm.into(), inp.amount_minor.into(), i64::from(inp.is_inclusive).into(),
                    inp.taxability_reason.as_str().into(), country.clone().into(),
                    opt_text_sql(state.as_deref()), now_ms.into(), now_ms.into(),
                ],
            ));
            out.push(TaxLineDto {
                id, shop_id: ctx.shop_id.clone(), target_kind: inp.target_kind, target_id,
                order_or_cart_id: doc_id.clone(), provider_id: prov.clone(), tax_rate_id: None,
                code, description: inp.description, rate_ppm: inp.rate_ppm, amount_minor: inp.amount_minor,
                is_inclusive: inp.is_inclusive, is_manual: true, is_frozen: false,
                taxability_reason: inp.taxability_reason, country_code: country.clone(),
                state_code: state.clone(), original_tax_line_id: None, data: json!({}),
                metadata: Map::new(), created_at_ms: now_ms, updated_at_ms: now_ms,
            });
        }

        let mutation = OutboxMutation::named(
            "tax.lines.manual_applied",
            json!({ "shop_id": ctx.shop_id, "order_or_cart_id": doc_id, "count": out.len() }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(out)
    }

    pub async fn freeze_order_tax_lines(
        store: &dyn SqlStore, ctx: &RequestContext, order_or_cart_id: &str, now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "tax_rate", "update")?;
        let doc_id = require_non_empty(order_or_cart_id, "INVALID_TAX_DOC_ID", "order_or_cart_id", 128)?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE tax_lines SET is_frozen = 1, updated_at_ms = ? WHERE shop_id = ? AND order_or_cart_id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), doc_id.into()],
            )])
            .await?;
        Ok(())
    }

    pub async fn upsert_tax_identifier(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        master_key: &SecretString, input: UpsertTaxIdentifierInput, now_ms: i64,
    ) -> Result<TaxIdentifierDto, EngineError> {
        upsert_tax_identifier_impl(store, sink, ctx, master_key, input, now_ms).await
    }

    pub async fn resolve_tax_identifier(
        store: &dyn SqlStore, ctx: &RequestContext, master_key: &SecretString,
        cart_override_id: Option<&str>, company_id: Option<&CompanyId>,
        customer_id: Option<&CustomerId>, kind: TaxIdentifierKind,
    ) -> Result<Option<ResolvedTaxIdentifier>, EngineError> {
        resolve_tax_identifier_impl(store, ctx, master_key, cart_override_id, company_id, customer_id, kind).await
    }

    pub async fn create_tax_exemption_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: CreateTaxExemptionCertInput, now_ms: i64,
    ) -> Result<TaxExemptionCertDto, EngineError> {
        create_exemption_cert_impl(store, sink, ctx, input, now_ms).await
    }

    pub async fn review_tax_exemption_cert(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: ReviewTaxExemptionCertInput, now_ms: i64,
    ) -> Result<TaxExemptionCertDto, EngineError> {
        review_exemption_cert_impl(store, sink, ctx, input, now_ms).await
    }
}

fn build_calculated_tax_line_insert(
    shop_id: &ShopId, doc_id: &str, country_code: &str, state_code: Option<&str>,
    line: &CalculatedTaxLine, now_ms: i64,
) -> SqlStmt {
    let id = TaxLineId::new();
    let data = json!({ "net_minor": line.net_minor, "gross_minor": line.gross_minor, "name": line.name });
    SqlStmt::new(
        "INSERT INTO tax_lines (
            id, shop_id, target_kind, target_id, order_or_cart_id, provider_id, tax_rate_id,
            code, description, rate_ppm, amount_minor, is_inclusive, is_manual, is_frozen,
            taxability_reason, country_code, state_code, original_tax_line_id, data_json,
            metadata_json, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, ?, ?, NULL, ?, '{}', ?, ?)",
        vec![
            (&id).into(), shop_id.into(), line.target_kind.as_str().into(),
            line.target_id.clone().into(), doc_id.into(), line.provider_id.clone().into(),
            line.tax_rate_id.as_ref().map_or(SqlValue::Null, Into::into),
            line.code.clone().into(), line.name.clone().into(), line.rate_ppm.into(),
            line.tax_minor.into(), i64::from(line.is_inclusive).into(),
            line.taxability_reason.as_str().into(), country_code.into(),
            opt_text_sql(state_code), data.to_string().into(), now_ms.into(), now_ms.into(),
        ],
    )
}
