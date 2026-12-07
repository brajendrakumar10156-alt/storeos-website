//! Admin Commerce Geography, Regions, Currencies, FX, Sales Channels, Pixels, Affiliates & SEO routes.

use crate::gateway::auth_extractors::MerchantAdminCtx;
use crate::gateway::envelope::to_filtered_api_value;
use crate::routes::route_helpers::{exec_json, filtered_page_json};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use storeos_currency::{CurrencyFilter, CurrencyService, UpsertFxRateInput, UpsertShopCurrencyInput};
use storeos_kernel::types::{
    CreatorAffiliateId, CurrencyCode, LocationId, ProductId, RegionId, SalesChannelId, SecretString,
};
use storeos_region::{
    CountryFilter, CreateRegionInput, RegionFilter, RegionService, SyncRegionPaymentProvidersInput,
    UpdateRegionInput,
};
use storeos_sales_channel::{
    ChannelAffiliateSeoService, ChannelFeedService, ChannelPixelService, ConfigurePixelInput,
    CreateSalesChannelInput, DataSharingLevel, RegisterAffiliateInput, SalesChannelFilter,
    SalesChannelService, SyncChannelLinksInput, UpdateSalesChannelInput, UpsertSeoConfigInput,
};
use storeos_store::StoreService;

pub fn admin_channel_geo_router() -> Router<AppState> {
    Router::new()
        .route("/admin/regions", get(list_regions_handler).post(create_region_handler))
        .route("/admin/regions/seed-priority", post(seed_priority_regions_handler))
        .route("/admin/regions/{id}", get(get_region_handler).patch(update_region_handler).delete(delete_region_handler))
        .route("/admin/regions/{id}/payment-providers", post(sync_region_providers_handler))
        .route("/admin/countries", get(list_countries_handler))
        .route("/admin/countries/{iso}/subdivisions", get(list_subdivisions_handler))
        .route("/admin/currencies", get(list_currencies_handler).post(upsert_currency_handler))
        .route("/admin/currencies/seed", post(seed_currencies_handler))
        .route("/admin/currencies/{code}", get(get_currency_handler))
        .route("/admin/currencies/fx-rates", post(sync_fx_rates_handler))
        .route("/admin/currencies/convert", post(convert_currency_handler))
        .route("/admin/sales-channels", get(list_channels_handler).post(create_channel_handler))
        .route("/admin/sales-channels/{id}", get(get_channel_handler).patch(update_channel_handler).delete(delete_channel_handler))
        .route("/admin/sales-channels/{id}/products", post(sync_channel_products_handler))
        .route("/admin/sales-channels/{id}/locations", post(sync_channel_locations_handler))
        .route("/admin/sales-channels/{id}/pixel", get(get_channel_pixel_handler).put(configure_channel_pixel_handler))
        .route("/admin/affiliates", get(list_affiliates_handler).post(register_affiliate_handler))
        .route("/admin/affiliates/{id}", delete(delete_affiliate_handler))
        .route("/admin/seo/config", get(get_seo_config_handler).put(upsert_seo_config_handler))
        .route("/admin/seo/llms-txt", get(preview_llms_txt_handler))
}

async fn list_regions_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(filter): Query<RegionFilter>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("region", "read")?;
        let pg = RegionService::list_and_count_regions(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_region_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateRegionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("region", "create")?;
        let dto = RegionService::create_region(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SeedRegionsBody { pub default_payment_providers: Vec<String> }

async fn seed_priority_regions_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<SeedRegionsBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("region", "create")?;
        let out = RegionService::seed_priority_regions(env.store(), &env.event_sink, &admin.ctx, &body.default_payment_providers, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn get_region_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("region", "read")?;
        let rid = RegionId::parse(&id)?;
        let dto = RegionService::retrieve_region(env.store(), &admin.ctx, &rid, false).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_region_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateRegionInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("region", "update")?;
        let rid = RegionId::parse(&id)?;
        let dto = RegionService::update_region(env.store(), &env.event_sink, &admin.ctx, &rid, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_region_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("region", "delete")?;
        let rid = RegionId::parse(&id)?;
        let deleted = RegionService::soft_delete_regions(env.store(), &env.event_sink, &admin.ctx, vec![rid], None, env.now_ms()).await?;
        Ok(json!({ "deleted": deleted }))
    })).await
}

async fn sync_region_providers_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(mut input): Json<SyncRegionPaymentProvidersInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("region", "update")?;
        input.region_id = RegionId::parse(&id)?;
        let out = RegionService::sync_payment_providers(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn list_countries_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(filter): Query<CountryFilter>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("region", "read")?;
        let pg = RegionService::list_and_count_countries(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn list_subdivisions_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(iso): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |_env| Box::pin(async move {
        admin.guard_read("region", "read")?;
        if iso.trim().eq_ignore_ascii_case("IN") {
            return to_filtered_api_value(&admin.ctx, &storeos_region::INDIA_STATES, &[]);
        }
        let list = RegionService::list_country_subdivisions(&iso);
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn list_currencies_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(filter): Query<CurrencyFilter>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("currency", "read")?;
        let pg = CurrencyService::list_and_count_currencies(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn upsert_currency_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertShopCurrencyInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("currency", "update")?;
        let dto = CurrencyService::upsert_shop_currency(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SeedCurrenciesBody { pub default_currency: Option<String>, pub initial_enabled: Vec<String>, pub include_legacy: bool }

async fn seed_currencies_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<SeedCurrenciesBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("currency", "create")?;
        let def = body.default_currency.as_deref().map(CurrencyCode::parse).transpose()?.unwrap_or(CurrencyCode::INR);
        let init: Vec<CurrencyCode> = body.initial_enabled.iter().map(|s| CurrencyCode::parse(s)).collect::<Result<Vec<_>, _>>()?;
        let count = CurrencyService::seed_default_currencies(env.store(), &env.event_sink, &admin.ctx, def, &init, body.include_legacy, env.now_ms()).await?;
        Ok(json!({ "seeded_count": count }))
    })).await
}

async fn get_currency_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(code): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("currency", "read")?;
        let dto = CurrencyService::retrieve_currency(env.store(), &admin.ctx, &code).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct SyncFxBody { pub rates: Vec<UpsertFxRateInput> }

async fn sync_fx_rates_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<SyncFxBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("currency", "update")?;
        let out = CurrencyService::sync_fx_rates(env.store(), &env.event_sink, &admin.ctx, body.rates, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Deserialize)]
struct ConvertCurrencyBody {
    pub base_currency: String, pub from_currency: String, pub to_currency: String, pub amount_minor: i64,
}

async fn convert_currency_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(body): Json<ConvertCurrencyBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("currency", "read")?;
        let out = CurrencyService::convert_amount_with_shop_rounding(
            env.store(), &admin.ctx, CurrencyCode::parse(&body.base_currency)?,
            CurrencyCode::parse(&body.from_currency)?, CurrencyCode::parse(&body.to_currency)?,
            body.amount_minor, env.now_ms(),
        ).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn list_channels_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Query(filter): Query<SalesChannelFilter>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("sales_channel", "read")?;
        let pg = SalesChannelService::list_and_count_sales_channels(env.store(), &admin.ctx, filter).await?;
        filtered_page_json(&admin.ctx, &pg, &[])
    })).await
}

async fn create_channel_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<CreateSalesChannelInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("sales_channel", "create")?;
        let dto = SalesChannelService::create_sales_channel(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn get_channel_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("sales_channel", "read")?;
        let sc = SalesChannelId::parse(&id)?;
        let dto = SalesChannelService::retrieve_sales_channel(env.store(), &admin.ctx, &sc, false, true).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn update_channel_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<UpdateSalesChannelInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("sales_channel", "update")?;
        let sc = SalesChannelId::parse(&id)?;
        let dto = SalesChannelService::update_sales_channel(env.store(), &env.event_sink, &admin.ctx, &sc, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_channel_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("sales_channel", "delete")?;
        let sc = SalesChannelId::parse(&id)?;
        let deleted = SalesChannelService::soft_delete_sales_channels(env.store(), &env.event_sink, &admin.ctx, &[sc], env.now_ms()).await?;
        Ok(json!({ "deleted": deleted }))
    })).await
}

async fn sync_channel_products_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<SyncChannelLinksInput<ProductId>>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("sales_channel", "update")?;
        let sc = SalesChannelId::parse(&id)?;
        let out = SalesChannelService::sync_products(env.store(), &env.event_sink, &admin.ctx, &sc, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

async fn sync_channel_locations_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(input): Json<SyncChannelLinksInput<LocationId>>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("sales_channel", "update")?;
        let sc = SalesChannelId::parse(&id)?;
        let out = SalesChannelService::sync_locations(env.store(), &env.event_sink, &admin.ctx, &sc, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &out, &[])
    })).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ConfigurePixelBody {
    pub meta_pixel_id: Option<String>,
    pub meta_capi_token: Option<String>,
    pub tiktok_pixel_id: Option<String>,
    pub tiktok_token: Option<String>,
    pub ga4_measurement_id: Option<String>,
    pub data_sharing_level: DataSharingLevel,
}

async fn get_channel_pixel_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("marketing", "read")?;
        let sc = SalesChannelId::parse(&id)?;
        let opt = ChannelPixelService::get_pixel_config(env.store(), &admin.ctx, &sc).await?;
        match opt {
            Some(dto) => ChannelPixelService::serialize_pixel_for_actor(&admin.ctx, &dto),
            None => Ok(json!(null)),
        }
    })).await
}

async fn configure_channel_pixel_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>, Json(body): Json<ConfigurePixelBody>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("marketing", "write")?;
        let sc = SalesChannelId::parse(&id)?;
        let dto = ChannelPixelService::configure_pixels(
            env.store(), &env.event_sink, &admin.ctx, &env.jwt_secret,
            ConfigurePixelInput {
                sales_channel_id: sc, meta_pixel_id: body.meta_pixel_id,
                meta_capi_token: body.meta_capi_token.map(SecretString::new),
                tiktok_pixel_id: body.tiktok_pixel_id,
                tiktok_token: body.tiktok_token.map(SecretString::new),
                ga4_measurement_id: body.ga4_measurement_id,
                data_sharing_level: body.data_sharing_level,
            },
            env.now_ms(),
        ).await?;
        ChannelPixelService::serialize_pixel_for_actor(&admin.ctx, &dto)
    })).await
}

async fn list_affiliates_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("marketing", "read")?;
        let list = ChannelAffiliateSeoService::list_creator_affiliates(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &list, &[])
    })).await
}

async fn register_affiliate_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<RegisterAffiliateInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::CREATED, move |env| Box::pin(async move {
        admin.guard_write("marketing", "write")?;
        let dto = ChannelAffiliateSeoService::register_creator_affiliate(env.store(), &env.event_sink, &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn delete_affiliate_handler(State(state): State<AppState>, admin: MerchantAdminCtx, Path(id): Path<String>) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("marketing", "write")?;
        let aid = CreatorAffiliateId::parse(&id)?;
        ChannelAffiliateSeoService::soft_delete_creator_affiliate(env.store(), &env.event_sink, &admin.ctx, &aid, env.now_ms()).await?;
        Ok(json!({ "deleted": true }))
    })).await
}

async fn get_seo_config_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("marketing", "read")?;
        let opt = ChannelAffiliateSeoService::get_seo_config(env.store(), &admin.ctx).await?;
        to_filtered_api_value(&admin.ctx, &opt, &[])
    })).await
}

async fn upsert_seo_config_handler(
    State(state): State<AppState>, admin: MerchantAdminCtx, Json(input): Json<UpsertSeoConfigInput>,
) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_write("marketing", "write")?;
        let dto = ChannelAffiliateSeoService::upsert_seo_config(env.store(), &admin.ctx, input, env.now_ms()).await?;
        to_filtered_api_value(&admin.ctx, &dto, &[])
    })).await
}

async fn preview_llms_txt_handler(State(state): State<AppState>, admin: MerchantAdminCtx) -> Response {
    exec_json(&state, admin.edge.request_id.clone(), StatusCode::OK, move |env| Box::pin(async move {
        admin.guard_read("marketing", "read")?;
        let st = StoreService::retrieve_store(env.store(), &admin.ctx, &admin.ctx.shop_id).await?;
        let host = st.primary_domain.unwrap_or_else(|| format!("{}.storeos.in", st.slug));
        let txt = ChannelFeedService::build_llms_txt(&st.name, &host, &[])?;
        Ok(json!({ "llms_txt": txt }))
    })).await
}
