//! StoreOS V2 Sales Channel module: multi-channel commerce boundaries, product/location/API-key links,
//! sealed server-side pixels, creator affiliates, anti-spoof funnel counters, and XML/GEO catalog feeds.

pub mod affiliate_seo_service;
pub mod crud_service;
pub mod feed_service;
pub mod lifecycle_service;
pub mod links_service;
pub mod migrations;
pub mod models;
pub mod pixel_service;
pub mod repository;
pub mod repository_links;
pub mod service;
pub mod validators;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_feeds_guards;

pub use affiliate_seo_service::ChannelAffiliateSeoService;
pub use crud_service::SalesChannelCrudService;
pub use feed_service::ChannelFeedService;
pub use lifecycle_service::SalesChannelLifecycleService;
pub use links_service::SalesChannelLinksService;
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CatalogFeedItem, ConfigurePixelInput, CreateSalesChannelInput, CreatorAffiliateDto,
    DataSharingLevel, LiveFunnelCountersDto, PixelConfigDto, RegisterAffiliateInput,
    SalesChannelDto, SalesChannelFilter, SalesChannelKind, SalesChannelSelector, SeoConfigDto,
    SyncChannelLinksInput, SyncChannelLinksOutcome, UnsealedPixelSecrets, UpdateSalesChannelInput,
    UpsertSalesChannelInput, UpsertSeoConfigInput, VideoSitemapEntry,
};
pub use pixel_service::ChannelPixelService;
pub use service::SalesChannelService;
