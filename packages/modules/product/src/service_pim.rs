//! `ProductService` PIM, Merchandising, Redirects, CSV Import & XLSX Export extensions.

use crate::bulk_csv_xlsx::BulkCsvXlsxService;
use crate::inputs::{
    AddComboItemInput, AssignAttributeValueInput, CreateAttributeInput, CreateComboInput,
    CreateCrossSellInput, CreateDownloadInput, CreateUrlRedirectInput,
    RegisterCustomSchemaFieldInput, StageCsvImportInput,
};
use crate::merchandising_service::MerchandisingService;
use crate::models::{
    CustomSchemaFieldDto, ProductAttributeDto, ProductAttributeValueDto, ProductComboDto,
    ProductCrossSellDto, ProductDownloadDto, ProductDto, ProductImportPreviewDto, UrlRedirectDto,
};
use crate::pim_service::PimService;
use crate::queries::{FacetBucketDto, ProductQueries};
use crate::service::ProductService;
use crate::smart_grid::{
    LiveGridCellEditInput, PropertyLabelDto, SaveSmartViewInput, SmartGridService,
    SmartViewConfigDto, UpsertPropertyLabelInput,
};
use crate::xlsx_sheets::{export_import_template_xlsx, export_products_xlsx_with_schema};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, ProductId, ProductImportId, RequestContext};
use storeos_mod_common::{guard_read, is_storefront_actor};

impl ProductService {
    pub async fn create_attribute(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateAttributeInput,
        now_ms: i64,
    ) -> Result<ProductAttributeDto, EngineError> {
        PimService::create_attribute(store, sink, ctx, req, now_ms).await
    }

    pub async fn assign_attribute_value(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AssignAttributeValueInput,
        now_ms: i64,
    ) -> Result<ProductAttributeValueDto, EngineError> {
        PimService::assign_attribute_value(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_attributes(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ProductAttributeDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        ProductQueries::list_attributes(store, ctx).await
    }

    pub async fn compute_facet_buckets(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<FacetBucketDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        ProductQueries::compute_facet_buckets(store, ctx).await
    }

    pub async fn register_custom_schema_field(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterCustomSchemaFieldInput,
        now_ms: i64,
    ) -> Result<CustomSchemaFieldDto, EngineError> {
        PimService::register_custom_schema_field(store, sink, ctx, req, now_ms).await
    }

    pub async fn register_download(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateDownloadInput,
        now_ms: i64,
    ) -> Result<ProductDownloadDto, EngineError> {
        MerchandisingService::register_download(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_downloads(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        product_id: &ProductId,
    ) -> Result<Vec<ProductDownloadDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        MerchandisingService::list_downloads(store, ctx, product_id).await
    }

    pub async fn link_cross_sell(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCrossSellInput,
        now_ms: i64,
    ) -> Result<ProductCrossSellDto, EngineError> {
        MerchandisingService::link_cross_sell(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_cross_sells(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        product_id: &ProductId,
    ) -> Result<Vec<ProductCrossSellDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_product" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        MerchandisingService::list_cross_sells(store, &ctx.shop_id, product_id).await
    }

    pub async fn create_combo_group(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateComboInput,
        now_ms: i64,
    ) -> Result<ProductComboDto, EngineError> {
        MerchandisingService::create_combo_group(store, sink, ctx, req, now_ms).await
    }

    pub async fn add_combo_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddComboItemInput,
        now_ms: i64,
    ) -> Result<ProductComboDto, EngineError> {
        MerchandisingService::add_combo_item(store, sink, ctx, req, now_ms).await
    }

    pub async fn upsert_redirect(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateUrlRedirectInput,
        now_ms: i64,
    ) -> Result<UrlRedirectDto, EngineError> {
        PimService::upsert_redirect(store, sink, ctx, req, now_ms).await
    }

    pub async fn resolve_redirect(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_path: &str,
    ) -> Result<Option<UrlRedirectDto>, EngineError> {
        let res_name = if is_storefront_actor(&ctx.actor) { "store_storefront" } else { "product" };
        guard_read(ctx, &ctx.shop_id, res_name, "read")?;
        PimService::resolve_redirect(store, &ctx.shop_id, raw_path).await
    }

    pub async fn stage_csv_import(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: StageCsvImportInput,
        now_ms: i64,
    ) -> Result<ProductImportPreviewDto, EngineError> {
        BulkCsvXlsxService::stage_csv_import(store, sink, ctx, req, now_ms).await
    }

    pub async fn commit_staged_import(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        import_id: &ProductImportId,
        now_ms: i64,
    ) -> Result<Vec<ProductId>, EngineError> {
        BulkCsvXlsxService::commit_staged_import(store, sink, ctx, import_id, now_ms).await
    }

    pub fn export_products_csv(products: &[ProductDto]) -> String {
        BulkCsvXlsxService::export_products_csv(products)
    }

    pub fn export_products_xlsx(products: &[ProductDto]) -> Result<Vec<u8>, EngineError> {
        BulkCsvXlsxService::export_products_xlsx(products)
    }

    pub fn export_products_xlsx_with_schema(
        products: &[ProductDto],
        schema_columns: &[CustomSchemaFieldDto],
        labels: &[PropertyLabelDto],
    ) -> Result<Vec<u8>, EngineError> {
        export_products_xlsx_with_schema(products, schema_columns, labels)
    }

    pub fn export_import_template_xlsx(
        schema_columns: &[CustomSchemaFieldDto],
    ) -> Result<Vec<u8>, EngineError> {
        export_import_template_xlsx(schema_columns)
    }

    pub async fn save_smart_view(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: SaveSmartViewInput,
        now_ms: i64,
    ) -> Result<SmartViewConfigDto, EngineError> {
        SmartGridService::save_view_config(store, sink, ctx, req, now_ms).await
    }

    pub async fn list_smart_views(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        entity_scope: &str,
    ) -> Result<Vec<SmartViewConfigDto>, EngineError> {
        SmartGridService::list_view_configs(store, ctx, entity_scope).await
    }

    pub async fn upsert_property_label(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        req: UpsertPropertyLabelInput,
        now_ms: i64,
    ) -> Result<PropertyLabelDto, EngineError> {
        SmartGridService::upsert_property_label(store, ctx, req, now_ms).await
    }

    pub async fn list_property_labels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        entity_scope: &str,
    ) -> Result<Vec<PropertyLabelDto>, EngineError> {
        SmartGridService::list_property_labels(store, ctx, entity_scope).await
    }

    pub async fn apply_live_grid_edits(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        edits: Vec<LiveGridCellEditInput>,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        SmartGridService::apply_live_grid_edits(store, sink, ctx, edits, now_ms).await
    }
}
