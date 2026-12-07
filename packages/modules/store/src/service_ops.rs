//! `StoreService` read queries, lifecycle operations, and multi-store onboarding helpers.

use crate::lifecycle_service::{
    restore_store_impl, soft_delete_store_impl, sync_platform_subscription_state_impl,
    update_operational_status_impl, update_subscription_impl,
};
use crate::models::{
    normalize_limit, validate_store_domain, ListStoresFilter, SlugAvailabilityDto, StoreDto,
    StoreVersionInput, UpdateStoreClosureInput, UpdateStoreOperationalStatusInput,
    UpdateStoreSubscriptionInput,
};
use crate::provisioning_service::{
    AccessibleStoreSwitchDto, ProvisionedStoreBundle, StoreOnboardingService,
};
use crate::repository::StoreRepository;
use crate::service::StoreService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    Actor, CurrencyCode, EngineError, PageSize, PaginatedResponse, RequestContext, ShopId, UserId,
    MAX_OFFSET,
};
use storeos_mod_common::{guard_platform, guard_read, sanitize_slug};

fn resolve_list_scope<'a>(
    ctx: &'a RequestContext,
    filter: &ListStoresFilter,
) -> Result<(PageSize, Option<&'a ShopId>), EngineError> {
    if filter.skip > MAX_OFFSET {
        return Err(EngineError::Validation {
            code: "OFFSET_TOO_LARGE",
            message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
        });
    }
    let limit = normalize_limit(filter.take)?;
    let scope_shop = if matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
        guard_platform(ctx, "store", "read")?;
        None
    } else {
        guard_read(ctx, &ctx.shop_id, "store", "read")?;
        Some(&ctx.shop_id)
    };
    Ok((limit, scope_shop))
}

impl StoreService {
    pub async fn retrieve_store(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        target_shop_id: &ShopId,
    ) -> Result<StoreDto, EngineError> {
        guard_read(ctx, target_shop_id, "store", "read")?;
        StoreRepository::find_by_id(store, target_shop_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: target_shop_id.to_string(),
            })
    }

    pub async fn retrieve_store_by_slug(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_slug: &str,
    ) -> Result<StoreDto, EngineError> {
        let slug = sanitize_slug(raw_slug, "INVALID_STORE_SLUG", 64)?;
        let dto = StoreRepository::find_by_slug(store, &slug)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: slug,
            })?;
        guard_read(ctx, &dto.id, "store", "read")?;
        Ok(dto)
    }

    pub async fn retrieve_store_by_domain(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_domain: &str,
    ) -> Result<StoreDto, EngineError> {
        if !matches!(ctx.actor, Actor::PlatformAdmin { .. }) {
            guard_read(ctx, &ctx.shop_id, "store", "read")?;
        }
        let domain = validate_store_domain(raw_domain)?;
        let dto = StoreRepository::find_by_domain(store, &domain)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: domain,
            })?;
        guard_read(ctx, &dto.id, "store", "read")?;
        Ok(dto)
    }

    pub async fn list_stores(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListStoresFilter,
    ) -> Result<Vec<StoreDto>, EngineError> {
        let (limit, scope_shop) = resolve_list_scope(ctx, &filter)?;
        StoreRepository::list_stores(store, scope_shop, limit, filter.skip, filter.with_deleted)
            .await
    }

    pub async fn list_and_count_stores(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListStoresFilter,
    ) -> Result<PaginatedResponse<StoreDto>, EngineError> {
        let (limit, scope_shop) = resolve_list_scope(ctx, &filter)?;
        let items =
            StoreRepository::list_stores(store, scope_shop, limit, filter.skip, filter.with_deleted)
                .await?;
        let total =
            StoreRepository::count_stores(store, scope_shop, filter.with_deleted).await?;
        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: limit.get(),
            next_cursor: None,
        })
    }

    pub async fn soft_delete_store(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: StoreVersionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        soft_delete_store_impl(store, sink, ctx, req, now_ms).await
    }

    pub async fn restore_store(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: StoreVersionInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        restore_store_impl(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_subscription(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateStoreSubscriptionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        update_subscription_impl(store, sink, ctx, req, now_ms).await
    }

    pub async fn sync_platform_subscription_state(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        target_shop_id: &ShopId,
        subscription: storeos_kernel::types::SubscriptionState,
        now_ms: i64,
    ) -> Result<bool, EngineError> {
        sync_platform_subscription_state_impl(
            store,
            sink,
            ctx,
            target_shop_id,
            subscription,
            now_ms,
        )
        .await
    }

    pub async fn update_operational_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateStoreOperationalStatusInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        update_operational_status_impl(store, sink, ctx, req, now_ms).await
    }

    pub async fn check_slug_availability(
        store: &dyn SqlStore,
        raw_slug: &str,
    ) -> Result<SlugAvailabilityDto, EngineError> {
        StoreOnboardingService::check_slug_availability(store, raw_slug).await
    }

    pub async fn update_store_closure(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpdateStoreClosureInput,
        now_ms: i64,
    ) -> Result<StoreDto, EngineError> {
        StoreOnboardingService::update_store_closure(store, sink, ctx, req, now_ms).await
    }

    pub async fn verify_member_store_switch(
        store: &dyn SqlStore,
        user_id: &UserId,
        target_shop_id: &ShopId,
    ) -> Result<AccessibleStoreSwitchDto, EngineError> {
        StoreOnboardingService::verify_member_store_switch(store, user_id, target_shop_id).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn provision_store_defaults(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        store_name: &str,
        raw_slug: &str,
        legal_name: &str,
        company_code: &str,
        country_code: Option<&str>,
        default_currency: Option<CurrencyCode>,
        now_ms: i64,
    ) -> Result<ProvisionedStoreBundle, EngineError> {
        StoreOnboardingService::provision_store_defaults(
            store,
            sink,
            ctx,
            store_name,
            raw_slug,
            legal_name,
            company_code,
            country_code,
            default_currency,
            now_ms,
        )
        .await
    }
}
