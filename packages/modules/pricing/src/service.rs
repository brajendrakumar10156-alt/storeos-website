//! Thin `PricingService` facade composing `price_sets_service`, `price_lists_service`,
//! `preferences_service`, `precision`, and `exports`.

use crate::exports;
use crate::inputs::{
    CreatePriceListInput, CreatePriceSetInput, PriceSetFilter, PricingEvaluationContext,
    UpdatePriceListInput, UpsertCurrencyPricingRuleInput, UpsertPriceInput,
    UpsertPricePreferenceInput,
};
use crate::migrations;
use crate::models::{
    CalculatedPriceDto, CurrencyPricingRuleDto, HydratedPriceSetDto, PriceHistoryEntryDto,
    PriceListDto, PricePreferenceDto,
};
use crate::precision;
use crate::{preferences_service, price_lists_service, price_sets_service};
use serde::Serialize;
use serde_json::Value;
use storeos_currency::FxExchangeTable;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, PriceId, PriceListId, PricePreferenceId, PriceSetId,
    RequestContext, VariantId,
};
use storeos_mod_common::to_filtered_json;

pub struct PricingService;

impl PricingService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn create_price_set(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePriceSetInput,
        now_ms: i64,
    ) -> Result<HydratedPriceSetDto, EngineError> {
        price_sets_service::create_price_set(store, sink, ctx, input, now_ms).await
    }

    pub async fn retrieve_price_set(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &PriceSetId,
    ) -> Result<HydratedPriceSetDto, EngineError> {
        price_sets_service::retrieve_price_set(store, ctx, id).await
    }

    pub async fn list_price_sets(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &PriceSetFilter,
    ) -> Result<PaginatedResponse<HydratedPriceSetDto>, EngineError> {
        price_sets_service::list_price_sets(store, ctx, filter).await
    }

    pub async fn upsert_prices(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        price_set_id: &PriceSetId,
        inputs: Vec<UpsertPriceInput>,
        now_ms: i64,
    ) -> Result<HydratedPriceSetDto, EngineError> {
        price_sets_service::upsert_prices(store, sink, ctx, price_set_id, inputs, now_ms).await
    }

    pub async fn soft_delete_prices(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        price_ids: Vec<PriceId>,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        price_sets_service::soft_delete_prices(store, sink, ctx, price_ids, now_ms).await
    }

    pub async fn list_price_histories(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        price_set_id: &PriceSetId,
        limit: i64,
    ) -> Result<Vec<PriceHistoryEntryDto>, EngineError> {
        price_sets_service::list_price_histories(store, ctx, price_set_id, limit).await
    }

    pub async fn create_price_list(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePriceListInput,
        now_ms: i64,
    ) -> Result<PriceListDto, EngineError> {
        price_lists_service::create_price_list(store, sink, ctx, input, now_ms).await
    }

    pub async fn retrieve_price_list(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &PriceListId,
    ) -> Result<PriceListDto, EngineError> {
        price_lists_service::retrieve_price_list(store, ctx, id).await
    }

    pub async fn list_price_lists(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        active_only: bool,
    ) -> Result<Vec<PriceListDto>, EngineError> {
        price_lists_service::list_price_lists(store, ctx, active_only).await
    }

    pub async fn update_price_list(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdatePriceListInput,
        now_ms: i64,
    ) -> Result<PriceListDto, EngineError> {
        price_lists_service::update_price_list(store, sink, ctx, input, now_ms).await
    }

    pub async fn soft_delete_price_list(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        price_list_id: &PriceListId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        price_lists_service::soft_delete_price_list(store, sink, ctx, price_list_id, now_ms).await
    }

    pub async fn batch_upsert_price_list_prices(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        price_list_id: &PriceListId,
        items: Vec<(PriceSetId, UpsertPriceInput)>,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        price_lists_service::batch_upsert_price_list_prices(
            store,
            sink,
            ctx,
            price_list_id,
            items,
            now_ms,
        )
        .await
    }

    pub async fn upsert_price_preference(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertPricePreferenceInput,
        now_ms: i64,
    ) -> Result<PricePreferenceDto, EngineError> {
        preferences_service::upsert_price_preference(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_price_preferences(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<PricePreferenceDto>, EngineError> {
        preferences_service::list_price_preferences(store, ctx).await
    }

    pub async fn soft_delete_price_preference(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &PricePreferenceId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        preferences_service::soft_delete_price_preference(store, sink, ctx, id, now_ms).await
    }

    pub async fn upsert_currency_pricing_rule(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertCurrencyPricingRuleInput,
        now_ms: i64,
    ) -> Result<CurrencyPricingRuleDto, EngineError> {
        preferences_service::upsert_currency_pricing_rule(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_currency_pricing_rules(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<CurrencyPricingRuleDto>, EngineError> {
        preferences_service::list_currency_pricing_rules(store, ctx).await
    }

    pub async fn calculate_prices(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        price_set_ids: Vec<PriceSetId>,
        eval_ctx: &PricingEvaluationContext,
        fx_table: Option<&FxExchangeTable>,
        quote_secret: Option<&[u8]>,
        now_ms: i64,
    ) -> Result<Vec<CalculatedPriceDto>, EngineError> {
        preferences_service::calculate_prices(
            store,
            ctx,
            price_set_ids,
            eval_ctx,
            fx_table,
            quote_secret,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_authoritative_variant_price(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        variant_id: &VariantId,
        eval_ctx: &PricingEvaluationContext,
        fx_table: Option<&FxExchangeTable>,
        quote_secret: Option<&[u8]>,
        client_claimed_unit_minor: Option<i64>,
        now_ms: i64,
    ) -> Result<CalculatedPriceDto, EngineError> {
        preferences_service::resolve_authoritative_variant_price(
            store,
            ctx,
            variant_id,
            eval_ctx,
            fx_table,
            quote_secret,
            client_claimed_unit_minor,
            now_ms,
        )
        .await
    }

    pub fn verify_quote_hmac(
        secret: &[u8],
        ctx: &RequestContext,
        dto: &CalculatedPriceDto,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        precision::verify_price_quote_hmac(secret, &ctx.shop_id, dto, now_ms)
    }

    pub fn export_price_sheet_xlsx(
        ctx: &RequestContext,
        sets: &[HydratedPriceSetDto],
    ) -> Result<Vec<u8>, EngineError> {
        exports::export_price_sheet_xlsx(ctx, sets)
    }

    pub fn to_filtered_json<T: Serialize>(
        ctx: &RequestContext,
        value: &T,
    ) -> Result<Value, EngineError> {
        to_filtered_json(ctx, value)
    }
}
