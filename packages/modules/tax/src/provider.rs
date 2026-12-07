//! Sans-I/O `TaxProvider` trait, SSRF-safe external HTTP request builder,
//! and built-in `SystemTaxProvider` (`tp_system`) backed by local D1 rules (`storeos-tax`).

use crate::engine_calc::calculate_tax_summary;
use crate::migrations::SYSTEM_TAX_PROVIDER_ID;
use crate::models::TaxProviderCapabilities;
use crate::models_inputs::{
    CalculatedTaxSummary, ShippingTaxableInput, TaxCalculationContext, TaxableLineInput,
};
use crate::repository::TaxRepository;
use std::fmt;
use storeos_kernel::db::SqlStore;
use storeos_kernel::security::sanitize::validate_public_https_url;
use storeos_kernel::types::{BoxLocal, EngineError, ShopId, TaxRegionId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaxProviderError {
    ProviderUnavailable {
        provider_id: String,
        reason: String,
    },
    CalculationRefused {
        provider_id: String,
        code: &'static str,
        message: String,
    },
}

impl fmt::Display for TaxProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderUnavailable { provider_id, reason } => {
                write!(f, "Tax provider '{provider_id}' unavailable: {reason}")
            }
            Self::CalculationRefused {
                provider_id,
                code,
                message,
            } => write!(f, "Tax provider '{provider_id}' refused ({code}): {message}"),
        }
    }
}

impl From<TaxProviderError> for EngineError {
    fn from(err: TaxProviderError) -> Self {
        match err {
            TaxProviderError::ProviderUnavailable {
                provider_id,
                reason,
            } => Self::Transient(format!("Tax provider '{provider_id}' unavailable: {reason}")),
            TaxProviderError::CalculationRefused {
                provider_id,
                code,
                message,
            } => Self::Validation {
                code,
                message: format!("[{provider_id}] {message}"),
            },
        }
    }
}

/// Sans-I/O outbound HTTP descriptor built inside domain workers and executed by runtime gateways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SansIoTaxHttpRequest {
    pub url: String,
    pub method: String,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

impl SansIoTaxHttpRequest {
    /// Validates destination against public HTTPS + SSRF/private-CIDR/userinfo guards
    /// and rejects CR/LF header injection before handing off to runtime fetchers.
    pub fn try_new(
        raw_url: &str,
        method: &str,
        body: String,
        headers: Vec<(String, String)>,
    ) -> Result<Self, EngineError> {
        let safe_url = validate_public_https_url(raw_url)?;
        let clean_method = method.trim().to_ascii_uppercase();
        if !matches!(
            clean_method.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
        ) {
            return Err(EngineError::Validation {
                code: "INVALID_TAX_HTTP_METHOD",
                message: format!("Unsupported HTTP method '{clean_method}'"),
            });
        }
        let mut safe_headers = Vec::with_capacity(headers.len());
        for (k, v) in headers {
            if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) || k.trim().is_empty() {
                return Err(EngineError::Validation {
                    code: "INVALID_TAX_HTTP_HEADER",
                    message: "Header names/values must be non-empty and free of CRLF".to_string(),
                });
            }
            safe_headers.push((k.trim().to_string(), v));
        }
        Ok(Self {
            url: safe_url,
            method: clean_method,
            body,
            headers: safe_headers,
        })
    }
}

/// Dyn-safe portable async tax provider contract across local D1 rules and external adapters.
pub trait TaxProvider {
    fn provider_id(&self) -> &str;
    fn capabilities(&self) -> TaxProviderCapabilities;

    fn validate_setup<'a>(&'a self, store: &'a dyn SqlStore, shop_id: &'a ShopId) -> BoxLocal<'a, ()>;

    fn estimate_tax_lines<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary>;

    fn commit_tax<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        shop_id: &'a ShopId,
        order_or_cart_id: &'a str,
    ) -> BoxLocal<'a, String>;

    fn void_tax<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        shop_id: &'a ShopId,
        order_or_cart_id: &'a str,
    ) -> BoxLocal<'a, ()>;

    fn estimate_refund<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary>;

    fn commit_refund<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        shop_id: &'a ShopId,
        refund_id: &'a str,
    ) -> BoxLocal<'a, String>;

    fn estimate_replacement<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary>;

    fn commit_replacement<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        shop_id: &'a ShopId,
        replacement_id: &'a str,
    ) -> BoxLocal<'a, String>;

    fn calculate_service_tax<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        service_lines: &'a [TaxableLineInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary>;
}

/// Built-in zero-latency local tax engine (`tp_system`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemTaxProvider;

impl TaxProvider for SystemTaxProvider {
    fn provider_id(&self) -> &str {
        SYSTEM_TAX_PROVIDER_ID
    }

    fn capabilities(&self) -> TaxProviderCapabilities {
        TaxProviderCapabilities {
            supports_local_tax: true,
            supports_reverse_charge: true,
            supports_proportional_shipping: true,
            supports_einvoice: true,
            supports_external_sync: false,
        }
    }

    fn validate_setup<'a>(&'a self, store: &'a dyn SqlStore, shop_id: &'a ShopId) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let providers = TaxRepository::list_providers(store, shop_id).await?;
            if let Some(sys) = providers
                .into_iter()
                .find(|p| p.provider_id == SYSTEM_TAX_PROVIDER_ID)
                && !sys.is_enabled
            {
                return Err(TaxProviderError::ProviderUnavailable {
                    provider_id: SYSTEM_TAX_PROVIDER_ID.to_string(),
                    reason: "System tax provider is disabled for this shop".to_string(),
                }
                .into());
            }
            Ok(())
        })
    }

    fn estimate_tax_lines<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary> {
        Box::pin(async move {
            let regions = TaxRepository::list_active_regions_for_country(
                store,
                &ctx.shop_id,
                &ctx.country_code.trim().to_ascii_uppercase(),
            )
            .await?;
            let region_ids: Vec<TaxRegionId> = regions.iter().map(|r| r.id.clone()).collect();
            let rates = TaxRepository::find_rates_by_region_ids(store, &ctx.shop_id, &region_ids).await?;
            let rate_ids: Vec<_> = rates.iter().map(|r| r.id.clone()).collect();
            let rules = TaxRepository::find_rules_by_rate_ids(store, &ctx.shop_id, &rate_ids).await?;
            calculate_tax_summary(ctx, items, shipping, &regions, &rates, &rules)
        })
    }

    fn commit_tax<'a>(
        &'a self,
        _store: &'a dyn SqlStore,
        _shop_id: &'a ShopId,
        order_or_cart_id: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move { Ok(format!("sys_tax_commit:{order_or_cart_id}")) })
    }

    fn void_tax<'a>(
        &'a self,
        _store: &'a dyn SqlStore,
        _shop_id: &'a ShopId,
        _order_or_cart_id: &'a str,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move { Ok(()) })
    }

    fn estimate_refund<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary> {
        self.estimate_tax_lines(store, ctx, items, shipping)
    }

    fn commit_refund<'a>(
        &'a self,
        _store: &'a dyn SqlStore,
        _shop_id: &'a ShopId,
        refund_id: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move { Ok(format!("sys_tax_refund:{refund_id}")) })
    }

    fn estimate_replacement<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        items: &'a [TaxableLineInput],
        shipping: &'a [ShippingTaxableInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary> {
        self.estimate_tax_lines(store, ctx, items, shipping)
    }

    fn commit_replacement<'a>(
        &'a self,
        _store: &'a dyn SqlStore,
        _shop_id: &'a ShopId,
        replacement_id: &'a str,
    ) -> BoxLocal<'a, String> {
        Box::pin(async move { Ok(format!("sys_tax_replacement:{replacement_id}")) })
    }

    fn calculate_service_tax<'a>(
        &'a self,
        store: &'a dyn SqlStore,
        ctx: &'a TaxCalculationContext,
        service_lines: &'a [TaxableLineInput],
    ) -> BoxLocal<'a, CalculatedTaxSummary> {
        self.estimate_tax_lines(store, ctx, service_lines, &[])
    }
}
