//! Core `ProductService` facade: Products, Variants, Options, Images, Taxonomy & Collections.

use crate::collections_service::CollectionsService;
use crate::inputs::{
    AddOptionExclusionInput, CategoryFilter, CreateCategoryInput, CreateCollectionInput,
    CreateImageInput, CreateOptionInput, CreateProductInput, CreateProductTypeInput,
    CreateSwatchInput, CreateTagInput, CreateVariantInput, GenerateMatrixInput,
    LinkVariantInventoryInput, ModerateProductInput, ProductFilter, SmartCandidateSnapshot,
    UpdateCategoryInput, UpdateCollectionInput, UpdateProductInput, UpdateVariantInput,
    VariantFilter,
};
use crate::models::{
    ColorSwatchDto, ProductCategoryDto, ProductCollectionDto, ProductDto, ProductImageDto,
    ProductOptionDto, ProductStatus, ProductTagDto, ProductTypeDto, ProductVariantDto,
    PurchaseBoundsDto, VariantInventoryLinkDto,
};
use crate::options_and_media::OptionsAndMediaService;
use crate::product_lifecycle::ProductLifecycleService;
use crate::products_service::ProductsService;
use crate::queries::ProductQueries;
use crate::repository::ProductRepository;
use crate::taxonomy_service::TaxonomyService;
use crate::variant_matrix::VariantMatrixService;
use crate::variants_service::VariantsService;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, ProductCategoryId, ProductCollectionId, ProductId,
    ProductImageId, ProductOptionId, RequestContext, VariantId,
};
use storeos_mod_common::{guard_read, is_storefront_actor};

pub struct ProductService;

impl ProductService {
    pub async fn create_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        ProductsService::create_product(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_product(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &ProductId,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let res_name = if storefront { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        let dto = ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })?;
        if storefront {
            let released = dto.release_at_ms.is_none_or(|t| t <= now_ms);
            let active_window = dto.discontinue_at_ms.is_none_or(|t| t > now_ms);
            if dto.status != ProductStatus::Active || !released || !active_window {
                return Err(EngineError::NotFound {
                    entity: "product".to_string(),
                    id: id.to_string(),
                });
            }
        }
        Ok(dto)
    }

    pub async fn list_and_count_products(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &ProductFilter,
        now_ms: i64,
    ) -> Result<PaginatedResponse<ProductDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        let (items, count) = ProductQueries::list_and_count_products(store, ctx, filter, now_ms).await?;
        Ok(PaginatedResponse::from_offset(items, count, &filter.page))
    }

    pub async fn update_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        req: UpdateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        ProductsService::update_product(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn moderate_or_transition_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        req: ModerateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        ProductLifecycleService::moderate_or_transition_status(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn soft_delete_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ProductLifecycleService::soft_delete_product(store, sink, ctx, id, now_ms).await
    }

    pub async fn create_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateVariantInput,
        now_ms: i64,
    ) -> Result<ProductVariantDto, EngineError> {
        VariantsService::create_variant(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &VariantId,
        req: UpdateVariantInput,
        now_ms: i64,
    ) -> Result<ProductVariantDto, EngineError> {
        VariantsService::update_variant(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn list_and_count_variants(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &VariantFilter,
    ) -> Result<PaginatedResponse<ProductVariantDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        let (items, count) = ProductQueries::list_and_count_variants(store, ctx, filter).await?;
        Ok(PaginatedResponse::from_offset(items, count, &filter.page))
    }

    pub async fn soft_delete_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &VariantId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        VariantsService::soft_delete_variant(store, sink, ctx, id, now_ms).await
    }

    pub async fn link_variant_inventory_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: LinkVariantInventoryInput,
        now_ms: i64,
    ) -> Result<VariantInventoryLinkDto, EngineError> {
        VariantsService::link_inventory_item(store, sink, ctx, req, now_ms).await
    }

    pub async fn generate_variants_matrix(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: GenerateMatrixInput,
        now_ms: i64,
    ) -> Result<Vec<ProductVariantDto>, EngineError> {
        VariantMatrixService::generate_variants_matrix(store, sink, ctx, req, now_ms).await
    }

    pub async fn compute_purchase_bounds(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        variant_id: &VariantId,
        available_stock: Option<i64>,
    ) -> Result<PurchaseBoundsDto, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        VariantMatrixService::compute_purchase_bounds(store, ctx, variant_id, available_stock).await
    }

    pub async fn create_option(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateOptionInput,
        now_ms: i64,
    ) -> Result<ProductOptionDto, EngineError> {
        OptionsAndMediaService::create_option(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_option_exclusivity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        option_id: &ProductOptionId,
        is_exclusive: bool,
        now_ms: i64,
    ) -> Result<ProductOptionDto, EngineError> {
        OptionsAndMediaService::update_option_exclusivity(store, sink, ctx, option_id, is_exclusive, now_ms).await
    }

    pub async fn add_option_exclusion(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddOptionExclusionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        OptionsAndMediaService::add_option_exclusion(store, sink, ctx, req, now_ms).await
    }

    pub async fn add_product_image(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateImageInput,
        now_ms: i64,
    ) -> Result<ProductImageDto, EngineError> {
        OptionsAndMediaService::add_product_image(store, sink, ctx, req, now_ms).await
    }

    pub async fn link_variant_image(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        variant_id: &VariantId,
        image_id: &ProductImageId,
        rank: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        OptionsAndMediaService::link_variant_image(store, sink, ctx, variant_id, image_id, rank, now_ms).await
    }

    pub async fn upsert_swatch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateSwatchInput,
        now_ms: i64,
    ) -> Result<ColorSwatchDto, EngineError> {
        OptionsAndMediaService::upsert_swatch(store, sink, ctx, req, now_ms).await
    }

    pub async fn create_category(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCategoryInput,
        now_ms: i64,
    ) -> Result<ProductCategoryDto, EngineError> {
        TaxonomyService::create_category(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_category(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductCategoryId,
        req: UpdateCategoryInput,
        now_ms: i64,
    ) -> Result<ProductCategoryDto, EngineError> {
        TaxonomyService::update_category(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn get_category(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &ProductCategoryId,
    ) -> Result<ProductCategoryDto, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product_category" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        TaxonomyService::get_category_for_actor(store, ctx, id).await
    }

    pub async fn list_and_count_categories(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &CategoryFilter,
    ) -> Result<PaginatedResponse<ProductCategoryDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product_category" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        let (items, count) = ProductQueries::list_and_count_categories(store, ctx, filter).await?;
        Ok(PaginatedResponse::from_offset(items, count, &filter.page))
    }

    pub async fn list_category_descendants(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        root_id: &ProductCategoryId,
    ) -> Result<Vec<ProductCategoryDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product_category" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        TaxonomyService::list_descendants(store, ctx, root_id).await
    }

    pub async fn create_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCollectionInput,
        now_ms: i64,
    ) -> Result<ProductCollectionDto, EngineError> {
        CollectionsService::create_collection(store, sink, ctx, req, now_ms).await
    }

    pub async fn update_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductCollectionId,
        req: UpdateCollectionInput,
        now_ms: i64,
    ) -> Result<ProductCollectionDto, EngineError> {
        CollectionsService::update_collection(store, sink, ctx, id, req, now_ms).await
    }

    pub async fn sync_smart_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        collection_id: &ProductCollectionId,
        candidates: &[SmartCandidateSnapshot],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        CollectionsService::sync_smart_collection(store, sink, ctx, collection_id, candidates, now_ms).await
    }

    pub async fn list_collections(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ProductCollectionDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_collection" } else { "product_collection" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        ProductQueries::list_collections(store, &ctx.shop_id).await
    }

    pub async fn create_tag(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateTagInput,
        now_ms: i64,
    ) -> Result<ProductTagDto, EngineError> {
        TaxonomyService::create_tag(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_tags(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ProductTagDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        ProductQueries::list_tags(store, ctx).await
    }

    pub async fn create_product_type(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateProductTypeInput,
        now_ms: i64,
    ) -> Result<ProductTypeDto, EngineError> {
        TaxonomyService::create_product_type(store, sink, ctx, req, now_ms).await
    }
}
