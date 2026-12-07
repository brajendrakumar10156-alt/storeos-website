//! D1 repository queries, batch hydrators, and row decoders for `store_domains` & `store_policies`.

use crate::domain_models::{
    CheckoutAccountMode, CommerceMode, CookieBannerMode, CustomerAccountScope, DomainKind,
    DomainSslStatus, DomainVerificationStatus, SignupMode, StoreDomainDto, StorePolicyDto,
    StorefrontAccessMode, TaxCalculationStrategy,
};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{CurrencyCode, EngineError, ShopId, StoreDomainId};
use storeos_mod_common::{
    row_bool, row_i64, row_opt_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id,
    table_exists,
};

pub struct StoreDomainRepository;

impl StoreDomainRepository {
    pub async fn find_domain_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        domain_id: &StoreDomainId,
    ) -> Result<Option<StoreDomainDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM store_domains WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), domain_id.into()],
            )
            .await?;
        row.as_ref().map(decode_store_domain_row).transpose()
    }

    pub async fn find_domain_by_host(
        store: &dyn SqlStore,
        normalized_host: &str,
    ) -> Result<Option<StoreDomainDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM store_domains WHERE (punycode_domain = ? OR domain = ?) AND deleted_at_ms IS NULL ORDER BY LENGTH(path_prefix) ASC LIMIT 1",
                vec![normalized_host.into(), normalized_host.into()],
            )
            .await?;
        row.as_ref().map(decode_store_domain_row).transpose()
    }

    /// Loads every active route mapping matching `normalized_host` sorted longest-`path_prefix`-first.
    pub async fn find_domains_by_host(
        store: &dyn SqlStore,
        normalized_host: &str,
    ) -> Result<Vec<StoreDomainDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM store_domains WHERE (punycode_domain = ? OR domain = ?) AND deleted_at_ms IS NULL ORDER BY LENGTH(path_prefix) DESC, is_primary DESC LIMIT 100",
                vec![normalized_host.into(), normalized_host.into()],
            )
            .await?;
        res.rows.iter().map(decode_store_domain_row).collect()
    }

    pub async fn find_quarantined_domain_for_other_shop(
        store: &dyn SqlStore,
        normalized_host: &str,
        requester_shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<Option<i64>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT quarantine_until_ms FROM store_domains
                 WHERE (punycode_domain = ? OR domain = ?) AND shop_id != ?
                   AND deleted_at_ms IS NOT NULL AND quarantine_until_ms IS NOT NULL AND quarantine_until_ms > ?
                 ORDER BY quarantine_until_ms DESC LIMIT 1",
                vec![normalized_host.into(), normalized_host.into(), requester_shop_id.into(), now_ms.into()],
            )
            .await?;
        row.map(|r| row_i64(&r, "quarantine_until_ms")).transpose()
    }

    pub async fn has_cross_table_domain_conflict(
        store: &dyn SqlStore,
        normalized_host: &str,
        requester_shop_id: &ShopId,
    ) -> Result<bool, EngineError> {
        let in_stores = store
            .query_one_opt(
                "SELECT id FROM stores WHERE id != ? AND LOWER(primary_domain) = LOWER(?) AND deleted_at_ms IS NULL LIMIT 1",
                vec![requester_shop_id.into(), normalized_host.into()],
            )
            .await?;
        if in_stores.is_some() {
            return Ok(true);
        }
        let in_domains = store
            .query_one_opt(
                "SELECT id FROM store_domains WHERE shop_id != ? AND (punycode_domain = ? OR domain = ?) AND deleted_at_ms IS NULL LIMIT 1",
                vec![requester_shop_id.into(), normalized_host.into(), normalized_host.into()],
            )
            .await?;
        if in_domains.is_some() {
            return Ok(true);
        }
        if table_exists(store, "mail_domain_configs").await? {
            let in_mail = store
                .query_one_opt(
                    "SELECT id FROM mail_domain_configs WHERE shop_id != ? AND LOWER(host) = LOWER(?) AND deleted_at_ms IS NULL LIMIT 1",
                    vec![requester_shop_id.into(), normalized_host.into()],
                )
                .await?;
            if in_mail.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub async fn find_primary_domain_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<StoreDomainDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM store_domains WHERE shop_id = ? AND is_primary = 1 AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        row.as_ref().map(decode_store_domain_row).transpose()
    }

    pub async fn list_domains_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<StoreDomainDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM store_domains WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY is_primary DESC, domain ASC, path_prefix ASC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_store_domain_row).collect()
    }

    pub async fn find_policy_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<StorePolicyDto>, EngineError> {
        let row = store
            .query_one_opt("SELECT * FROM store_policies WHERE shop_id = ? LIMIT 1", vec![shop_id.into()])
            .await?;
        row.as_ref().map(decode_store_policy_row).transpose()
    }

    pub async fn find_policy_with_gate_secrets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<(StorePolicyDto, Option<String>, Option<String>)>, EngineError> {
        let Some(row) = store
            .query_one_opt("SELECT * FROM store_policies WHERE shop_id = ? LIMIT 1", vec![shop_id.into()])
            .await?
        else {
            return Ok(None);
        };
        let dto = decode_store_policy_row(&row)?;
        let hash = row_opt_str(&row, "gate_password_sha256");
        let salt = row_opt_str(&row, "gate_password_salt");
        Ok(Some((dto, hash, salt)))
    }

    pub async fn batch_load_domains_for_shops(
        store: &dyn SqlStore,
        shop_ids: &[ShopId],
    ) -> Result<HashMap<String, Vec<StoreDomainDto>>, EngineError> {
        let mut out: HashMap<String, Vec<StoreDomainDto>> = HashMap::with_capacity(shop_ids.len());
        if shop_ids.is_empty() {
            return Ok(out);
        }
        for chunk in shop_ids.chunks(80) {
            let ph = vec!["?"; chunk.len()].join(", ");
            let params: Vec<SqlValue> = chunk.iter().map(Into::into).collect();
            let sql = format!(
                "SELECT * FROM store_domains WHERE shop_id IN ({ph}) AND deleted_at_ms IS NULL ORDER BY is_primary DESC, domain ASC LIMIT 500"
            );
            for r in &store.query_all(&sql, params).await?.rows {
                let dom = decode_store_domain_row(r)?;
                out.entry(dom.shop_id.as_str().to_string())
                    .or_default()
                    .push(dom);
            }
        }
        Ok(out)
    }

    pub async fn batch_load_policies_for_shops(
        store: &dyn SqlStore,
        shop_ids: &[ShopId],
    ) -> Result<HashMap<String, StorePolicyDto>, EngineError> {
        let mut out: HashMap<String, StorePolicyDto> = HashMap::with_capacity(shop_ids.len());
        if shop_ids.is_empty() {
            return Ok(out);
        }
        for chunk in shop_ids.chunks(80) {
            let ph = vec!["?"; chunk.len()].join(", ");
            let params: Vec<SqlValue> = chunk.iter().map(Into::into).collect();
            let sql = format!("SELECT * FROM store_policies WHERE shop_id IN ({ph}) LIMIT 100");
            for r in &store.query_all(&sql, params).await?.rows {
                let pol = decode_store_policy_row(r)?;
                out.insert(pol.shop_id.as_str().to_string(), pol);
            }
        }
        Ok(out)
    }
}

fn opt_bool(row: &Map<String, Value>, col: &str, default_val: bool) -> Result<bool, EngineError> {
    match row.get(col) {
        Some(Value::Null) | None => Ok(default_val),
        Some(_) => row_bool(row, col),
    }
}

fn opt_str_vec(row: &Map<String, Value>, col: &str, default_vec: Vec<String>) -> Result<Vec<String>, EngineError> {
    let Some(s) = row_opt_str(row, col) else {
        return Ok(default_vec);
    };
    serde_json::from_str(&s).map_err(|e| EngineError::Permanent(e.to_string()))
}

pub fn decode_store_domain_row(row: &Map<String, Value>) -> Result<StoreDomainDto, EngineError> {
    let cur = row_opt_str(row, "currency_code")
        .as_deref()
        .map(CurrencyCode::parse)
        .transpose()?;
    let domain = row_str(row, "domain")?;
    let punycode_domain = row_opt_str(row, "punycode_domain")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| domain.clone());
    let dns_txt_name = row_opt_str(row, "dns_txt_name")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("_storeos-verify.{punycode_domain}"));
    let kind = match row_opt_str(row, "domain_kind") {
        Some(ref k) => DomainKind::parse(k)?,
        None => DomainKind::default(),
    };
    Ok(StoreDomainDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        sales_channel_id: row_opt_typed_id::<_>(row, "sales_channel_id")?,
        domain,
        domain_kind: kind,
        punycode_domain,
        path_prefix: row_opt_str(row, "path_prefix").unwrap_or_else(|| "/".to_string()),
        locale_code: row_opt_str(row, "locale_code"),
        region_id: row_opt_typed_id::<_>(row, "region_id")?,
        currency_code: cur,
        is_primary: row_bool(row, "is_primary")?,
        is_redirect_to_primary: row_bool(row, "is_redirect_to_primary")?,
        verification_status: DomainVerificationStatus::parse(&row_str(row, "verification_status")?)?,
        verification_token: row_str(row, "verification_token")?,
        dns_cname_target: row_opt_str(row, "dns_cname_target")
            .unwrap_or_else(|| "cname.storeos.in".to_string()),
        dns_txt_name,
        ssl_status: DomainSslStatus::parse(&row_str(row, "ssl_status")?)?,
        cf_custom_hostname_id: row_opt_str(row, "cf_custom_hostname_id"),
        ssl_validation_errors: opt_str_vec(row, "ssl_validation_errors_json", Vec::new())?,
        verified_at_ms: row_opt_i64(row, "verified_at_ms"),
        verified_rechecked_at_ms: row_opt_i64(row, "verified_rechecked_at_ms"),
        quarantine_until_ms: row_opt_i64(row, "quarantine_until_ms"),
        extra_cors_origins: opt_str_vec(row, "extra_cors_origins_json", Vec::new())?,
        snippet_set_key: row_opt_str(row, "snippet_set_key"),
        theme_key: row_opt_str(row, "theme_key"),
        hreflang_use_only_locale: opt_bool(row, "hreflang_use_only_locale", false)?,
        is_external_storefront: opt_bool(row, "is_external_storefront", false)?,
        canonical_scheme: row_opt_str(row, "canonical_scheme").unwrap_or_else(|| "https".into()),
        last_checked_at_ms: row_opt_i64(row, "last_checked_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_store_policy_row(row: &Map<String, Value>) -> Result<StorePolicyDto, EngineError> {
    Ok(StorePolicyDto {
        shop_id: row_typed_id(row, "shop_id")?,
        is_maintenance_mode: row_bool(row, "is_maintenance_mode")?,
        maintenance_message: row_opt_str(row, "maintenance_message"),
        maintenance_ip_allowlist: opt_str_vec(row, "maintenance_ip_allowlist_json", Vec::new())?,
        allow_admin_preview_in_maintenance: opt_bool(row, "allow_admin_preview_in_maintenance", true)?,
        coming_soon_enabled: opt_bool(row, "coming_soon_enabled", false)?,
        password_gate_enabled: opt_bool(row, "password_gate_enabled", false)?,
        has_gate_password: row_opt_str(row, "gate_password_sha256").is_some(),
        waitlist_enabled: opt_bool(row, "waitlist_enabled", false)?,
        public_allowlist_paths: opt_str_vec(
            row,
            "public_allowlist_paths_json",
            vec!["/login".into(), "/privacy".into(), "/terms".into()],
        )?,
        storefront_access_mode: match row_opt_str(row, "storefront_access_mode") {
            Some(ref s) => StorefrontAccessMode::parse(s)?,
            None => StorefrontAccessMode::default(),
        },
        customer_account_scope: match row_opt_str(row, "customer_account_scope") {
            Some(ref s) => CustomerAccountScope::parse(s)?,
            None => CustomerAccountScope::default(),
        },
        signup_mode: match row_opt_str(row, "signup_mode") {
            Some(ref s) => SignupMode::parse(s)?,
            None => SignupMode::default(),
        },
        checkout_account_mode: match row_opt_str(row, "checkout_account_mode") {
            Some(ref s) => CheckoutAccountMode::parse(s)?,
            None => CheckoutAccountMode::default(),
        },
        commerce_mode: match row_opt_str(row, "commerce_mode") {
            Some(ref s) => CommerceMode::parse(s)?,
            None => CommerceMode::default(),
        },
        default_customer_group_id: row_opt_str(row, "default_customer_group_id"),
        allowed_registration_group_ids: opt_str_vec(row, "allowed_registration_group_ids_json", Vec::new())?,
        min_order_minor: row_opt_i64(row, "min_order_minor"),
        max_order_minor: row_opt_i64(row, "max_order_minor"),
        allow_guest_checkout: row_bool(row, "allow_guest_checkout")?,
        require_customer_email_verification: row_bool(row, "require_customer_email_verification")?,
        require_account_confirmation: row_bool(row, "require_account_confirmation")?,
        checkout_reservation_ttl_secs: row_i64(row, "checkout_reservation_ttl_secs")?,
        max_digital_downloads: row_i64(row, "max_digital_downloads")?,
        digital_link_ttl_secs: row_i64(row, "digital_link_ttl_secs")?,
        order_number_prefix: row_str(row, "order_number_prefix")?,
        min_password_length: row_i64(row, "min_password_length")?,
        default_tax_included: row_bool(row, "default_tax_included")?,
        capture_method: row_opt_str(row, "capture_method").unwrap_or_else(|| "AUTOMATIC".into()),
        allocation_strategy: row_opt_str(row, "allocation_strategy")
            .unwrap_or_else(|| "PRIORITIZE_SORTING_ORDER".into()),
        tax_calculation_strategy: match row_opt_str(row, "tax_calculation_strategy") {
            Some(ref s) => TaxCalculationStrategy::parse(s)?,
            None => TaxCalculationStrategy::default(),
        },
        auto_confirm_orders: opt_bool(row, "auto_confirm_orders", true)?,
        allow_unpaid_orders: opt_bool(row, "allow_unpaid_orders", false)?,
        abandoned_cart_ttl_secs: row_opt_i64(row, "abandoned_cart_ttl_secs").unwrap_or(86_400),
        track_price_history_days: row_opt_i64(row, "track_price_history_days").unwrap_or(30),
        address_requires_phone: opt_bool(row, "address_requires_phone", true)?,
        address_requires_company: opt_bool(row, "address_requires_company", false)?,
        cookie_banner_mode: match row_opt_str(row, "cookie_banner_mode") {
            Some(ref s) => CookieBannerMode::parse(s)?,
            None => CookieBannerMode::default(),
        },
        blocked_third_party_domains: opt_str_vec(row, "blocked_third_party_domains_json", Vec::new())?,
        required_consent_ids: opt_str_vec(row, "required_consent_ids_json", Vec::new())?,
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
