//! Top-level `CurrencyService` facade combining ISO-4217 seeding, priority-sorted multi-tenant
//! queries (`INR -> BDT -> South Asia/GCC -> International`), FX conversion, and MCP guards.

use crate::catalog::{find_currency_seed, CURRENCY_CATALOG};
use crate::fx_service::{
    apply_cash_rounding, upsert_fx_rates, validate_mcp_settlement_operation,
    validate_merchant_only_mcp_update, FxExchangeTable,
};
use crate::models::{
    CurrencyDto, CurrencyFilter, CurrencyRateFactorDto, FxConversionOutcome, FxQuoteRecordDto,
    MarketPriorityTier, McpAuthorizedSettlement, McpCaptureHistoryItem, McpSettlementAmount,
    UpsertFxRateInput, UpsertShopCurrencyInput,
};
use crate::repository::{format_rounding_decimal, CurrencyRepository};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, PaginatedResponse, RequestContext,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, require_non_empty,
    OutboxMutation,
};

pub struct CurrencyService;

impl CurrencyService {
    /// Seeds all 160 active ISO-4217 currencies (plus optional legacy codes) into `shop_currencies`,
    /// enabling `INR` (default) + `BDT` + optional starter codes immediately.
    pub async fn seed_default_currencies(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        default_currency: CurrencyCode,
        initial_enabled: &[CurrencyCode],
        include_legacy: bool,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "currency", "create")?;

        let mut stmts = Vec::new();
        for seed in CURRENCY_CATALOG {
            if seed.is_legacy && !include_legacy {
                continue;
            }
            let code = CurrencyCode::parse(seed.code)?;
            let is_default = code == default_currency;
            let is_enabled = is_default
                || code == CurrencyCode::INR
                || code == CurrencyCode::BDT
                || code == CurrencyCode::NPR
                || code == CurrencyCode::PKR
                || initial_enabled.contains(&code);

            stmts.push(SqlStmt::new(
                "INSERT OR IGNORE INTO shop_currencies (
                    shop_id, code, numeric_code, symbol, symbol_native, name, name_plural,
                    decimal_digits, rounding_minor_units, tax_inclusive_pricing,
                    is_enabled, is_default, is_legacy, market_tier, priority_rank, version, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?, ?, 1, ?)",
                vec![
                    (&ctx.shop_id).into(),
                    seed.code.into(),
                    opt_text_sql(seed.numeric_code),
                    seed.symbol.into(),
                    seed.symbol_native.into(),
                    seed.name.into(),
                    seed.name_plural.into(),
                    i64::from(seed.decimal_digits).into(),
                    i64::from(seed.rounding_minor_units).into(),
                    is_enabled.into(),
                    is_default.into(),
                    seed.is_legacy.into(),
                    seed.market_tier.as_str().into(),
                    i64::from(seed.priority_rank).into(),
                    now_ms.into(),
                ],
            ));
        }

        let seeded_count = stmts.len();
        CurrencyRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "currency.catalog_seeded",
                serde_json::json!({ "shop_id": ctx.shop_id, "count": seeded_count }),
            ),
            now_ms,
        )
        .await?;
        Ok(seeded_count)
    }

    pub async fn retrieve_currency(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_code: &str,
    ) -> Result<CurrencyDto, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "currency" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        let code = CurrencyCode::parse(raw_code)?;

        if let Some(found) = CurrencyRepository::find_one(store, &ctx.shop_id, code, storefront).await? {
            return Ok(found);
        }
        if !storefront && let Some(seed) = find_currency_seed(code.as_str()) {
            return Ok(CurrencyDto {
                shop_id: ctx.shop_id.clone(),
                code,
                numeric_code: seed.numeric_code.map(str::to_string),
                symbol: seed.symbol.to_string(),
                symbol_native: seed.symbol_native.to_string(),
                name: seed.name.to_string(),
                name_plural: seed.name_plural.to_string(),
                decimal_digits: seed.decimal_digits,
                rounding_minor_units: seed.rounding_minor_units,
                rounding: format_rounding_decimal(seed.rounding_minor_units, seed.decimal_digits),
                tax_inclusive_pricing: true,
                is_enabled: false,
                is_default: false,
                is_legacy: seed.is_legacy,
                market_tier: seed.market_tier,
                priority_rank: seed.priority_rank,
                version: 0,
                updated_at_ms: 0,
            });
        }
        Err(EngineError::NotFound {
            entity: "currency".to_string(),
            id: code.to_string(),
        })
    }

    pub async fn list_currencies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CurrencyFilter,
    ) -> Result<Vec<CurrencyDto>, EngineError> {
        Ok(Self::list_and_count_currencies(store, ctx, filter).await?.items)
    }

    pub async fn list_and_count_currencies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: CurrencyFilter,
    ) -> Result<PaginatedResponse<CurrencyDto>, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "currency" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        CurrencyRepository::list_and_count(store, &ctx.shop_id, &filter, storefront).await
    }

    pub async fn upsert_shop_currency(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertShopCurrencyInput,
        now_ms: i64,
    ) -> Result<CurrencyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "currency", "update")?;
        let code = CurrencyCode::parse(&req.code)?;
        let existing = CurrencyRepository::find_one(store, &ctx.shop_id, code, false).await?;
        let seed = find_currency_seed(code.as_str());

        let symbol = match req.symbol.as_deref() {
            Some(s) => require_non_empty(s, "INVALID_CURRENCY_SYMBOL", "Symbol", 16)?,
            None => existing
                .as_ref()
                .map(|c| c.symbol.clone())
                .or_else(|| seed.map(|s| s.symbol.to_string()))
                .unwrap_or_else(|| code.as_str().to_string()),
        };
        let symbol_native = match req.symbol_native.as_deref() {
            Some(s) => require_non_empty(s, "INVALID_CURRENCY_SYMBOL", "Native symbol", 16)?,
            None => existing
                .as_ref()
                .map(|c| c.symbol_native.clone())
                .or_else(|| seed.map(|s| s.symbol_native.to_string()))
                .unwrap_or_else(|| symbol.clone()),
        };
        let name = match req.name.as_deref() {
            Some(n) => require_non_empty(n, "INVALID_CURRENCY_NAME", "Currency name", 80)?,
            None => existing
                .as_ref()
                .map(|c| c.name.clone())
                .or_else(|| seed.map(|s| s.name.to_string()))
                .ok_or_else(|| EngineError::Validation {
                    code: "INVALID_CURRENCY_NAME",
                    message: format!("Currency name required for unknown code '{code}'"),
                })?,
        };
        let name_plural = match req.name_plural.as_deref() {
            Some(p) => require_non_empty(p, "INVALID_CURRENCY_NAME", "Currency plural name", 80)?,
            None => existing
                .as_ref()
                .map(|c| c.name_plural.clone())
                .or_else(|| seed.map(|s| s.name_plural.to_string()))
                .unwrap_or_else(|| name.clone()),
        };

        let decimal_digits = seed.map(|s| s.decimal_digits).unwrap_or_else(|| code.decimal_digits());
        let rounding_minor_units = req
            .rounding_minor_units
            .or_else(|| existing.as_ref().map(|c| c.rounding_minor_units))
            .or_else(|| seed.map(|s| s.rounding_minor_units))
            .unwrap_or(0);
        if rounding_minor_units > 10_000 {
            return Err(EngineError::Validation {
                code: "INVALID_ROUNDING_UNITS",
                message: "Currency rounding minor units cannot exceed 10000".to_string(),
            });
        }

        let is_default = req
            .is_default
            .unwrap_or_else(|| existing.as_ref().is_some_and(|c| c.is_default));
        let is_enabled = req
            .is_enabled
            .unwrap_or_else(|| existing.as_ref().map(|c| c.is_enabled).unwrap_or(true));
        if is_default && !is_enabled {
            return Err(EngineError::Validation {
                code: "CANNOT_DISABLE_DEFAULT_CURRENCY",
                message: "Default shop currency must remain enabled".to_string(),
            });
        }
        let tax_inclusive_pricing = req
            .tax_inclusive_pricing
            .unwrap_or_else(|| existing.as_ref().map(|c| c.tax_inclusive_pricing).unwrap_or(true));
        let numeric_code = existing
            .as_ref()
            .and_then(|c| c.numeric_code.clone())
            .or_else(|| code.iso_4217_numeric().map(str::to_string));
        let market_tier = existing
            .as_ref()
            .map(|c| c.market_tier)
            .or_else(|| seed.map(|s| s.market_tier))
            .unwrap_or(MarketPriorityTier::International);
        let priority_rank = existing
            .as_ref()
            .map(|c| c.priority_rank)
            .or_else(|| seed.map(|s| s.priority_rank))
            .unwrap_or(1000);
        let is_legacy = existing
            .as_ref()
            .map(|c| c.is_legacy)
            .or_else(|| seed.map(|s| s.is_legacy))
            .unwrap_or(false);
        let next_version = existing.as_ref().map_or(1, |c| c.version + 1);

        let mut stmts = Vec::new();
        if is_default {
            stmts.push(SqlStmt::new(
                "UPDATE shop_currencies SET is_default = 0 WHERE shop_id = ? AND code <> ? AND is_default = 1",
                vec![(&ctx.shop_id).into(), code.as_str().into()],
            ));
        }
        stmts.push(SqlStmt::new(
            "INSERT INTO shop_currencies (
                shop_id, code, numeric_code, symbol, symbol_native, name, name_plural,
                decimal_digits, rounding_minor_units, tax_inclusive_pricing,
                is_enabled, is_default, is_legacy, market_tier, priority_rank, version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)
             ON CONFLICT(shop_id, code) DO UPDATE SET
                symbol = excluded.symbol,
                symbol_native = excluded.symbol_native,
                name = excluded.name,
                name_plural = excluded.name_plural,
                rounding_minor_units = excluded.rounding_minor_units,
                tax_inclusive_pricing = excluded.tax_inclusive_pricing,
                is_enabled = excluded.is_enabled,
                is_default = excluded.is_default,
                version = shop_currencies.version + 1,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&ctx.shop_id).into(),
                code.as_str().into(),
                opt_text_sql(numeric_code.as_deref()),
                symbol.clone().into(),
                symbol_native.clone().into(),
                name.clone().into(),
                name_plural.clone().into(),
                i64::from(decimal_digits).into(),
                i64::from(rounding_minor_units).into(),
                tax_inclusive_pricing.into(),
                is_enabled.into(),
                is_default.into(),
                is_legacy.into(),
                market_tier.as_str().into(),
                i64::from(priority_rank).into(),
                now_ms.into(),
            ],
        ));

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "currency.upserted",
                serde_json::json!({ "shop_id": ctx.shop_id, "code": code, "is_default": is_default }),
            ),
            now_ms,
        )
        .await?;

        Ok(CurrencyDto {
            shop_id: ctx.shop_id.clone(),
            code,
            numeric_code,
            symbol,
            symbol_native,
            name,
            name_plural,
            decimal_digits,
            rounding_minor_units,
            rounding: format_rounding_decimal(rounding_minor_units, decimal_digits),
            tax_inclusive_pricing,
            is_enabled,
            is_default,
            is_legacy,
            market_tier,
            priority_rank,
            version: next_version,
            updated_at_ms: now_ms,
        })
    }

    pub async fn sync_fx_rates(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertFxRateInput>,
        now_ms: i64,
    ) -> Result<Vec<FxQuoteRecordDto>, EngineError> {
        upsert_fx_rates(store, sink, ctx, inputs, now_ms).await
    }

    pub async fn convert_amount(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        base_currency: CurrencyCode,
        from_currency: CurrencyCode,
        to_currency: CurrencyCode,
        amount_minor: i64,
        now_ms: i64,
    ) -> Result<FxConversionOutcome, EngineError> {
        Self::convert_amount_with_rounding(
            store,
            ctx,
            base_currency,
            from_currency,
            to_currency,
            amount_minor,
            now_ms,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn convert_amount_with_shop_rounding(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        base_currency: CurrencyCode,
        from_currency: CurrencyCode,
        to_currency: CurrencyCode,
        amount_minor: i64,
        now_ms: i64,
    ) -> Result<FxConversionOutcome, EngineError> {
        let perm_res = if is_storefront_actor(&ctx.actor) {
            "store_storefront"
        } else {
            "currency"
        };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        let shop_override = CurrencyRepository::find_one(store, &ctx.shop_id, to_currency, false)
            .await?
            .map(|c| c.rounding_minor_units);
        Self::convert_amount_with_rounding(
            store,
            ctx,
            base_currency,
            from_currency,
            to_currency,
            amount_minor,
            now_ms,
            shop_override,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn convert_amount_with_rounding(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        base_currency: CurrencyCode,
        from_currency: CurrencyCode,
        to_currency: CurrencyCode,
        amount_minor: i64,
        now_ms: i64,
        rounding_override_minor_units: Option<u32>,
    ) -> Result<FxConversionOutcome, EngineError> {
        let perm_res = if is_storefront_actor(&ctx.actor) {
            "store_storefront"
        } else {
            "currency"
        };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        if from_currency == to_currency {
            let table = FxExchangeTable {
                base_currency,
                rates: HashMap::new(),
                expires_at_ms: now_ms,
            };
            return table.convert_minor_with_rounding_override(
                from_currency,
                to_currency,
                amount_minor,
                now_ms,
                rounding_override_minor_units,
            );
        }

        let rows = CurrencyRepository::list_fx_rates(store, &ctx.shop_id, Some(base_currency)).await?;
        let mut rates = HashMap::with_capacity(rows.len());
        let mut used_expiry: Option<i64> = None;
        for row in rows {
            if row.target_currency == from_currency || row.target_currency == to_currency {
                used_expiry = Some(match used_expiry {
                    Some(cur) => cur.min(row.expires_at_ms),
                    None => row.expires_at_ms,
                });
            }
            rates.insert(
                row.target_currency,
                CurrencyRateFactorDto {
                    currency: row.target_currency,
                    to_factor: row.to_factor,
                    from_factor: row.from_factor,
                },
            );
        }
        if rates.is_empty() {
            return Err(EngineError::NotFound {
                entity: "fx_exchange_rates".to_string(),
                id: base_currency.to_string(),
            });
        }
        let table = FxExchangeTable {
            base_currency,
            rates,
            expires_at_ms: used_expiry.unwrap_or(now_ms),
        };
        table.convert_minor_with_rounding_override(
            from_currency,
            to_currency,
            amount_minor,
            now_ms,
            rounding_override_minor_units,
        )
    }

    pub fn round_cash_minor(amount_minor: i64, rounding_minor_units: u32) -> Result<i64, EngineError> {
        apply_cash_rounding(amount_minor, rounding_minor_units)
    }

    pub fn guard_merchant_only_mcp(
        actor: &Actor,
        has_mcp_payload: bool,
        operation: &str,
    ) -> Result<(), EngineError> {
        validate_merchant_only_mcp_update(actor, has_mcp_payload, operation)
    }

    pub fn verify_mcp_settlement(
        connector_supports_mcp: bool,
        authorized_mcp: Option<&McpAuthorizedSettlement>,
        requested_mcp: Option<&McpSettlementAmount>,
        previous_captures: &[McpCaptureHistoryItem],
    ) -> Result<Option<McpSettlementAmount>, EngineError> {
        validate_mcp_settlement_operation(
            connector_supports_mcp,
            authorized_mcp,
            requested_mcp,
            previous_captures,
        )
    }
}

fn opt_text_sql(val: Option<&str>) -> SqlValue {
    match val {
        Some(s) => SqlValue::Text(s.to_string()),
        None => SqlValue::Null,
    }
}
