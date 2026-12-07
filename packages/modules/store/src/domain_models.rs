//! Multi-domain routing, DNS verification, TLS, store B2B/B2C policies, and route context DTOs.

use crate::access_gate_service::{validate_cidr_allowlist, EdgeAccessDecision};
use crate::brand_models::StoreBrandProfileDto;
use crate::company_models::StoreCompanyPublicSummary;
use crate::models::{canonicalize_bcp47, StoreDto};
use crate::redirect_service::ResolvedRewriteDto;
use serde::{Deserialize, Serialize};
use storeos_kernel::types::{
    CurrencyCode, EngineError, RegionId, SalesChannelId, ShopId, StoreDomainId, D1_MAX_SAFE_INT,
};
use storeos_mod_common::sanitize_route_path;

pub use crate::policy_enums::{
    CheckoutAccountMode, CommerceMode, CookieBannerMode, CustomerAccountScope, DomainKind,
    DomainSslStatus, DomainVerificationStatus, SignupMode, StorefrontAccessMode,
    TaxCalculationStrategy,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreDomainDto {
    pub id: StoreDomainId,
    pub shop_id: ShopId,
    pub sales_channel_id: Option<SalesChannelId>,
    pub domain: String,
    pub domain_kind: DomainKind,
    pub punycode_domain: String,
    pub path_prefix: String,
    pub locale_code: Option<String>,
    pub region_id: Option<RegionId>,
    pub currency_code: Option<CurrencyCode>,
    pub is_primary: bool,
    pub is_redirect_to_primary: bool,
    pub verification_status: DomainVerificationStatus,
    pub verification_token: String,
    pub dns_cname_target: String,
    pub dns_txt_name: String,
    pub ssl_status: DomainSslStatus,
    pub cf_custom_hostname_id: Option<String>,
    pub ssl_validation_errors: Vec<String>,
    pub verified_at_ms: Option<i64>,
    pub verified_rechecked_at_ms: Option<i64>,
    pub quarantine_until_ms: Option<i64>,
    pub extra_cors_origins: Vec<String>,
    pub snippet_set_key: Option<String>,
    pub theme_key: Option<String>,
    pub hreflang_use_only_locale: bool,
    pub is_external_storefront: bool,
    pub canonical_scheme: String,
    pub last_checked_at_ms: Option<i64>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

/// Public storefront projection omitting verification token and internal custom hostname metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorePublicRouteDomainDto {
    pub id: StoreDomainId,
    pub domain: String,
    pub path_prefix: String,
    pub domain_kind: DomainKind,
    pub sales_channel_id: Option<SalesChannelId>,
    pub locale_code: Option<String>,
    pub region_id: Option<RegionId>,
    pub currency_code: Option<CurrencyCode>,
    pub is_primary: bool,
    pub is_redirect_to_primary: bool,
    pub verification_status: DomainVerificationStatus,
    pub ssl_status: DomainSslStatus,
    pub snippet_set_key: Option<String>,
    pub theme_key: Option<String>,
}

impl From<StoreDomainDto> for StorePublicRouteDomainDto {
    fn from(d: StoreDomainDto) -> Self {
        Self {
            id: d.id,
            domain: d.domain,
            path_prefix: d.path_prefix,
            domain_kind: d.domain_kind,
            sales_channel_id: d.sales_channel_id,
            locale_code: d.locale_code,
            region_id: d.region_id,
            currency_code: d.currency_code,
            is_primary: d.is_primary,
            is_redirect_to_primary: d.is_redirect_to_primary,
            verification_status: d.verification_status,
            ssl_status: d.ssl_status,
            snippet_set_key: d.snippet_set_key,
            theme_key: d.theme_key,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorePolicyDto {
    pub shop_id: ShopId,
    pub is_maintenance_mode: bool,
    pub maintenance_message: Option<String>,
    pub maintenance_ip_allowlist: Vec<String>,
    pub allow_admin_preview_in_maintenance: bool,
    pub coming_soon_enabled: bool,
    pub password_gate_enabled: bool,
    pub has_gate_password: bool,
    pub waitlist_enabled: bool,
    pub public_allowlist_paths: Vec<String>,
    pub storefront_access_mode: StorefrontAccessMode,
    pub customer_account_scope: CustomerAccountScope,
    pub signup_mode: SignupMode,
    pub checkout_account_mode: CheckoutAccountMode,
    pub commerce_mode: CommerceMode,
    pub default_customer_group_id: Option<String>,
    pub allowed_registration_group_ids: Vec<String>,
    pub min_order_minor: Option<i64>,
    pub max_order_minor: Option<i64>,
    pub allow_guest_checkout: bool,
    pub require_customer_email_verification: bool,
    pub require_account_confirmation: bool,
    pub checkout_reservation_ttl_secs: i64,
    pub max_digital_downloads: i64,
    pub digital_link_ttl_secs: i64,
    pub order_number_prefix: String,
    pub min_password_length: i64,
    pub default_tax_included: bool,
    pub capture_method: String,
    pub allocation_strategy: String,
    pub tax_calculation_strategy: TaxCalculationStrategy,
    pub auto_confirm_orders: bool,
    pub allow_unpaid_orders: bool,
    pub abandoned_cart_ttl_secs: i64,
    pub track_price_history_days: i64,
    pub address_requires_phone: bool,
    pub address_requires_company: bool,
    pub cookie_banner_mode: CookieBannerMode,
    pub blocked_third_party_domains: Vec<String>,
    pub required_consent_ids: Vec<String>,
    pub version: i64,
    pub updated_at_ms: i64,
}

impl StorePolicyDto {
    pub fn default_for_shop(shop_id: ShopId, now_ms: i64) -> Self {
        Self {
            shop_id,
            is_maintenance_mode: false,
            maintenance_message: None,
            maintenance_ip_allowlist: Vec::new(),
            allow_admin_preview_in_maintenance: true,
            coming_soon_enabled: false,
            password_gate_enabled: false,
            has_gate_password: false,
            waitlist_enabled: false,
            public_allowlist_paths: vec!["/login".into(), "/privacy".into(), "/terms".into()],
            storefront_access_mode: StorefrontAccessMode::Public,
            customer_account_scope: CustomerAccountScope::CompanyShared,
            signup_mode: SignupMode::Open,
            checkout_account_mode: CheckoutAccountMode::Optional,
            commerce_mode: CommerceMode::Standard,
            default_customer_group_id: None,
            allowed_registration_group_ids: Vec::new(),
            min_order_minor: None,
            max_order_minor: None,
            allow_guest_checkout: true,
            require_customer_email_verification: false,
            require_account_confirmation: false,
            checkout_reservation_ttl_secs: 900,
            max_digital_downloads: 5,
            digital_link_ttl_secs: 86_400,
            order_number_prefix: "ORD-".to_string(),
            min_password_length: 8,
            default_tax_included: true,
            capture_method: "AUTOMATIC".to_string(),
            allocation_strategy: "PRIORITIZE_SORTING_ORDER".to_string(),
            tax_calculation_strategy: TaxCalculationStrategy::Vertical,
            auto_confirm_orders: true,
            allow_unpaid_orders: false,
            abandoned_cart_ttl_secs: 86_400,
            track_price_history_days: 30,
            address_requires_phone: true,
            address_requires_company: false,
            cookie_banner_mode: CookieBannerMode::Essential,
            blocked_third_party_domains: Vec::new(),
            required_consent_ids: Vec::new(),
            version: 0,
            updated_at_ms: now_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HreflangAlternateDto {
    pub hreflang: String,
    pub href: String,
    pub is_x_default: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreFullDto {
    pub store: StoreDto,
    pub domains: Vec<StoreDomainDto>,
    pub policy: StorePolicyDto,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreRouteContextDto {
    pub store: StoreDto,
    pub matched_domain: Option<StorePublicRouteDomainDto>,
    pub policy: StorePolicyDto,
    pub effective_sales_channel_id: Option<SalesChannelId>,
    pub effective_region_id: Option<RegionId>,
    pub effective_currency_code: Option<CurrencyCode>,
    pub effective_locale_code: Option<String>,
    pub canonical_redirect_domain: Option<String>,
    pub effective_path: String,
    pub access_decision: EdgeAccessDecision,
    pub used_geo_ip: bool,
    pub x_robots_tag: Option<String>,
    pub hreflang_alternates: Vec<HreflangAlternateDto>,
    pub cors_allowed_origins: Vec<String>,
    pub rewrite: Option<ResolvedRewriteDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StorefrontBootstrapDto {
    pub route: StoreRouteContextDto,
    pub company: Option<StoreCompanyPublicSummary>,
    pub brand: StoreBrandProfileDto,
    pub minute_cache_bucket_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AddStoreDomainInput {
    pub domain: String,
    pub sales_channel_id: Option<SalesChannelId>,
    pub locale_code: Option<String>,
    pub region_id: Option<RegionId>,
    pub currency_code: Option<String>,
    #[serde(default)]
    pub is_redirect_to_primary: bool,
    pub path_prefix: Option<String>,
    pub domain_kind: Option<DomainKind>,
    pub extra_cors_origins: Option<Vec<String>>,
    pub snippet_set_key: Option<String>,
    pub theme_key: Option<String>,
    pub hreflang_use_only_locale: Option<bool>,
    pub is_external_storefront: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStoreDomainRoutingInput {
    pub expected_version: i64,
    pub sales_channel_id: Option<Option<SalesChannelId>>,
    pub locale_code: Option<Option<String>>,
    pub region_id: Option<Option<RegionId>>,
    pub currency_code: Option<Option<String>>,
    pub is_redirect_to_primary: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertStorePolicyInput {
    pub expected_version: Option<i64>,
    pub is_maintenance_mode: Option<bool>,
    pub maintenance_message: Option<Option<String>>,
    pub maintenance_ip_allowlist: Option<Vec<String>>,
    pub allow_admin_preview_in_maintenance: Option<bool>,
    pub coming_soon_enabled: Option<bool>,
    pub password_gate_enabled: Option<bool>,
    pub new_gate_password: Option<String>,
    pub waitlist_enabled: Option<bool>,
    pub public_allowlist_paths: Option<Vec<String>>,
    pub storefront_access_mode: Option<StorefrontAccessMode>,
    pub customer_account_scope: Option<CustomerAccountScope>,
    pub signup_mode: Option<SignupMode>,
    pub checkout_account_mode: Option<CheckoutAccountMode>,
    pub commerce_mode: Option<CommerceMode>,
    pub default_customer_group_id: Option<Option<String>>,
    pub allowed_registration_group_ids: Option<Vec<String>>,
    pub min_order_minor: Option<Option<i64>>,
    pub max_order_minor: Option<Option<i64>>,
    pub allow_guest_checkout: Option<bool>,
    pub require_customer_email_verification: Option<bool>,
    pub require_account_confirmation: Option<bool>,
    pub checkout_reservation_ttl_secs: Option<i64>,
    pub max_digital_downloads: Option<i64>,
    pub digital_link_ttl_secs: Option<i64>,
    pub order_number_prefix: Option<String>,
    pub min_password_length: Option<i64>,
    pub default_tax_included: Option<bool>,
    pub tax_calculation_strategy: Option<TaxCalculationStrategy>,
    pub auto_confirm_orders: Option<bool>,
    pub allow_unpaid_orders: Option<bool>,
    pub cookie_banner_mode: Option<CookieBannerMode>,
    pub blocked_third_party_domains: Option<Vec<String>>,
    pub required_consent_ids: Option<Vec<String>>,
}

pub(crate) fn canonicalize_optional_locale(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(s) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let valid = (2..=16).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !valid {
        return Err(EngineError::Validation {
            code: "INVALID_BCP47_LOCALE",
            message: format!("Locale '{s}' must be valid BCP-47 tag (e.g. en-IN, hi-IN)"),
        });
    }
    Ok(Some(canonicalize_bcp47(s)))
}

pub(crate) fn parse_optional_currency(raw: Option<&str>) -> Result<Option<CurrencyCode>, EngineError> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(CurrencyCode::parse)
        .transpose()
}

pub(crate) fn validate_order_number_prefix(raw: &str) -> Result<String, EngineError> {
    let pfx = raw.trim().to_ascii_uppercase();
    let ok = (1..=16).contains(&pfx.len())
        && pfx.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !ok {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "order_number_prefix must be 1..=16 ASCII alphanumeric/'-'/'_' chars".to_string(),
        });
    }
    Ok(pfx)
}

pub(crate) fn validate_policy_bounds(policy: &mut StorePolicyDto) -> Result<(), EngineError> {
    if !(0..=604_800).contains(&policy.checkout_reservation_ttl_secs) {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "checkout_reservation_ttl_secs must be in 0..=604800".to_string(),
        });
    }
    if !(0..=1_000).contains(&policy.max_digital_downloads) {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "max_digital_downloads must be in 0..=1000".to_string(),
        });
    }
    if !(0..=31_536_000).contains(&policy.digital_link_ttl_secs) {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "digital_link_ttl_secs must be in 0..=31536000".to_string(),
        });
    }
    if !(8..=128).contains(&policy.min_password_length) {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "min_password_length must be in 8..=128".to_string(),
        });
    }
    if let Some(msg) = &policy.maintenance_message
        && msg.chars().count() > 500
    {
        return Err(EngineError::Validation {
            code: "INVALID_POLICY_VALUE",
            message: "maintenance_message must be <= 500 characters".to_string(),
        });
    }
    policy.maintenance_ip_allowlist = validate_cidr_allowlist(&policy.maintenance_ip_allowlist)?;
    let mut clean_paths = Vec::with_capacity(policy.public_allowlist_paths.len());
    for p in &policy.public_allowlist_paths {
        clean_paths.push(sanitize_route_path(p, "INVALID_ALLOWLIST_PATH")?);
    }
    policy.public_allowlist_paths = clean_paths;

    match (policy.min_order_minor, policy.max_order_minor) {
        (Some(min_v), _) if !(0..=D1_MAX_SAFE_INT).contains(&min_v) => {
            return Err(EngineError::Validation {
                code: "INVALID_ORDER_LIMIT",
                message: "min_order_minor out of bounds".to_string(),
            });
        }
        (_, Some(max_v)) if !(0..=D1_MAX_SAFE_INT).contains(&max_v) => {
            return Err(EngineError::Validation {
                code: "INVALID_ORDER_LIMIT",
                message: "max_order_minor out of bounds".to_string(),
            });
        }
        (Some(min_v), Some(max_v)) if max_v < min_v => {
            return Err(EngineError::Validation {
                code: "INVALID_ORDER_LIMIT",
                message: "max_order_minor cannot be below min_order_minor".to_string(),
            });
        }
        _ => {}
    }

    match policy.checkout_account_mode {
        CheckoutAccountMode::GuestOnly => policy.allow_guest_checkout = true,
        CheckoutAccountMode::AccountRequired => policy.allow_guest_checkout = false,
        CheckoutAccountMode::Optional => {}
    }
    Ok(())
}

pub(crate) fn generate_verification_token() -> Result<String, EngineError> {
    let mut buf = [0_u8; 16];
    getrandom::getrandom(&mut buf)
        .map_err(|e| EngineError::Permanent(format!("CSPRNG failed generating verification token: {e}")))?;
    Ok(format!("storeos-verify={}", hex::encode(buf)))
}
