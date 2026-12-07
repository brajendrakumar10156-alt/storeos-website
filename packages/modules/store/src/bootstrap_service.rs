//! 1-call cached storefront bootstrap payload (`StorefrontBootstrapDto`) aggregating
//! route resolution, public company legal info, and brand/SEO/policy configuration.

use crate::brand_service::StoreBrandService;
use crate::company_models::StoreCompanyPublicSummary;
use crate::company_repository::StoreCompanyRepository;
use crate::domain_models::StorefrontBootstrapDto;
use crate::route_resolver::{resolve_edge_route_v2, EdgeRouteResolveInput};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;

pub struct StorefrontBootstrapService;

impl StorefrontBootstrapService {
    /// Resolves host + prefix + access gate + legal company + brand/SEO in a single edge bootstrap call.
    pub async fn bootstrap_storefront(
        store: &dyn SqlStore,
        req: EdgeRouteResolveInput<'_>,
    ) -> Result<StorefrontBootstrapDto, EngineError> {
        let now_ms = req.now_ms;
        let route = resolve_edge_route_v2(store, req).await?;
        let brand = StoreBrandService::load_or_default(store, &route.store.id, now_ms).await?;
        let company = match route.store.company_id {
            Some(ref cid) => StoreCompanyRepository::find_by_id(store, &route.store.id, cid)
                .await?
                .map(|c| StoreCompanyPublicSummary {
                    id: c.id,
                    legal_name: c.legal_name,
                    tax_id: c.tax_id,
                    country_code: c.country_code,
                    reporting_currency: c.reporting_currency,
                }),
            None => None,
        };
        let minute_cache_bucket_ms = (now_ms / 60_000) * 60_000;
        Ok(StorefrontBootstrapDto {
            route,
            company,
            brand,
            minute_cache_bucket_ms,
        })
    }
}
