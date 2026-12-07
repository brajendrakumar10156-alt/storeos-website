//! Facade `ApiKeyService` composing CRUD, lifecycle (revoke/delete/link), and auth helpers.

use crate::auth_service::ApiKeyAuthService;
use crate::crud_service::ApiKeyCrudService;
use crate::lifecycle_service::ApiKeyLifecycleService;
use crate::models::{
    ApiKeyDto, AuthenticatedSecretKey, CreateApiKeyInput, CreatedApiKey, ListApiKeysFilter,
    ResolvedPublishableKey, RevokeApiKeyInput, UpdateApiKeyInput,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, PaginatedResponse, RequestContext, SalesChannelId, SecretString, ShopId,
    StoreDomainId,
};

pub struct ApiKeyService;

impl ApiKeyService {
    pub async fn create_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateApiKeyInput,
        now_ms: i64,
    ) -> Result<CreatedApiKey, EngineError> {
        ApiKeyCrudService::create_api_key(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_api_key(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
    ) -> Result<ApiKeyDto, EngineError> {
        ApiKeyCrudService::retrieve_api_key(store, ctx, key_id).await
    }

    pub async fn list_api_keys(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListApiKeysFilter,
        now_ms: i64,
    ) -> Result<Vec<ApiKeyDto>, EngineError> {
        ApiKeyCrudService::list_api_keys(store, ctx, filter, now_ms).await
    }

    pub async fn list_and_count_api_keys(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListApiKeysFilter,
        now_ms: i64,
    ) -> Result<PaginatedResponse<ApiKeyDto>, EngineError> {
        ApiKeyCrudService::list_and_count_api_keys(store, ctx, filter, now_ms).await
    }

    pub async fn update_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        req: UpdateApiKeyInput,
        now_ms: i64,
    ) -> Result<ApiKeyDto, EngineError> {
        ApiKeyCrudService::update_api_key(store, sink, ctx, key_id, req, now_ms).await
    }

    pub async fn link_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        sales_channel_ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ApiKeyLifecycleService::link_sales_channels(store, sink, ctx, key_id, sales_channel_ids, now_ms)
            .await
    }

    pub async fn unlink_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        sales_channel_ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ApiKeyLifecycleService::unlink_sales_channels(
            store,
            sink,
            ctx,
            key_id,
            sales_channel_ids,
            now_ms,
        )
        .await
    }

    pub async fn revoke_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        req: RevokeApiKeyInput,
        now_ms: i64,
    ) -> Result<ApiKeyDto, EngineError> {
        ApiKeyLifecycleService::revoke_api_key(store, sink, ctx, key_id, req, now_ms).await
    }

    pub async fn delete_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ApiKeyLifecycleService::delete_api_key(store, sink, ctx, key_id, now_ms).await
    }

    pub async fn authenticate_secret_key(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        raw_token: &SecretString,
        now_ms: i64,
    ) -> Result<Option<AuthenticatedSecretKey>, EngineError> {
        ApiKeyAuthService::authenticate_secret_key(store, scope_shop_id, raw_token, now_ms).await
    }

    pub async fn touch_last_used(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        key_id: &ApiKeyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ApiKeyAuthService::touch_last_used(store, shop_id, key_id, now_ms).await
    }

    pub async fn resolve_publishable_key(
        store: &dyn SqlStore,
        raw_token: &str,
        raw_origin: Option<&str>,
        now_ms: i64,
    ) -> Result<ResolvedPublishableKey, EngineError> {
        ApiKeyAuthService::resolve_publishable_key(store, raw_token, raw_origin, now_ms).await
    }

    pub fn assert_publishable_key_matches_edge_host(
        resolved: &ResolvedPublishableKey,
        edge_domain_id: Option<&StoreDomainId>,
        raw_origin: Option<&str>,
    ) -> Result<(), EngineError> {
        ApiKeyAuthService::assert_publishable_key_matches_edge_host(
            resolved,
            edge_domain_id,
            raw_origin,
        )
    }
}
