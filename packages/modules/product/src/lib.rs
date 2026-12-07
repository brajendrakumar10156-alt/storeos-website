//! `storeos-product` (`packages/modules/product`):
//! Products, Variants, Option/Swatch Matrices & Exclusions, Materialized Category Trees,
//! Convertible Smart Collections, Combos, Digital Downloads, Cross-Sells, Custom Columns,
//! 301 Redirects, and Bulk CSV/XLSX Import-Export.

#![forbid(unsafe_code)]

pub mod bulk_csv_xlsx;
pub mod collections_service;
pub mod decoders;
pub mod inputs;
pub mod merchandising_service;
pub mod migrations;
pub mod models;
pub mod options_and_media;
pub mod pim_models;
pub mod pim_service;
pub mod product_lifecycle;
pub mod products_service;
pub mod queries;
pub mod repository;
pub mod service;
pub mod service_pim;
pub mod smart_grid;
pub mod taxonomy_decoders;
pub mod taxonomy_service;
pub mod validators;
pub mod variant_matrix;
pub mod variants_service;
pub mod xlsx_sheets;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_security_storefront;
#[cfg(test)]
mod tests_taxonomy_pim;

pub use inputs::{
    AddComboItemInput, AddOptionExclusionInput, AssignAttributeValueInput, CategoryFilter,
    CreateAttributeInput, CreateCategoryInput, CreateCollectionInput, CreateComboInput,
    CreateCrossSellInput, CreateDownloadInput, CreateImageInput, CreateOptionInput,
    CreateOptionValueInput, CreateProductInput, CreateProductTypeInput, CreateSwatchInput,
    CreateTagInput, CreateUrlRedirectInput, CreateVariantInput, GenerateMatrixInput,
    LinkVariantInventoryInput, ModerateProductInput, ProductFilter,
    RegisterCustomSchemaFieldInput, SmartCandidateSnapshot, StageCsvImportInput,
    UpdateCategoryInput, UpdateCollectionInput, UpdateProductInput, UpdateVariantInput,
    VariantFilter,
};
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CollectionMode, ColorSwatchDto, CrossSellKind, CustomFieldType, CustomSchemaFieldDto,
    FulfillmentMode, MatchMode, OptionDisplayType, ProductAttributeDto, ProductAttributeValueDto,
    ProductCategoryDto, ProductCollectionDto, ProductComboDto, ProductComboItemDto,
    ProductCrossSellDto, ProductDownloadDto, ProductDto, ProductImageDto, ProductImportPreviewDto,
    ProductKind, ProductOptionDto, ProductOptionValueDto, ProductStatus, ProductTagDto,
    ProductTypeDto, ProductVariantDto, PurchaseBoundsDto, SmartRule, UrlRedirectDto,
    VariantCreationMode, VariantInventoryLinkDto,
};
pub use queries::FacetBucketDto;
pub use service::ProductService;
pub use smart_grid::{
    LiveGridCellEditInput, PropertyLabelDto, SaveSmartViewInput, SmartGridService,
    SmartViewConfigDto, SmartViewMode, UpsertPropertyLabelInput,
};
