//! Edge storefront domain + longest-path-prefix resolution, bot-safe Geo-IP, `hreflang`,
//! `X-Robots-Tag`, URL rewrites, derived CORS, and maintenance/password access gating.

use crate::access_gate_service::evaluate_edge_access_gate;
use crate::domain_models::{
    DomainKind, DomainSslStatus, DomainVerificationStatus, HreflangAlternateDto, StoreDomainDto,
    StorePolicyDto, StoreRouteContextDto,
};
use crate::domain_repository::StoreDomainRepository;
use crate::models::{StoreDto, StoreOperationalStatus};
use crate::redirect_service::StoreRedirectService;
use crate::repository::StoreRepository;
use storeos_kernel::db::SqlStore;
use storeos_kernel::gateway::CorsResponsePolicy;
use storeos_kernel::security::sanitize::{
    is_crawler_user_agent, normalize_host_with_port, validate_reserved_platform_host,
};
use storeos_kernel::types::{CurrencyCode, EngineError, SecretString, SubscriptionState};
use storeos_mod_common::sanitize_route_path;

#[derive(Clone, Debug, Default)]
pub struct EdgeRouteResolveInput<'a> {
    pub raw_host: &'a str,
    pub request_path: &'a str,
    pub client_ip: Option<&'a str>,
    pub cf_country_code: Option<&'a str>,
    pub accept_language: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub gate_unlock_token: Option<&'a str>,
    pub unlock_signing_secret: Option<&'a SecretString>,
    pub is_admin_preview: bool,
    pub is_authenticated_customer: bool,
    pub strict_verified: bool,
    pub require_active_ssl: bool,
    pub allow_dev_localhost: bool,
    pub now_ms: i64,
}

pub async fn resolve_route_inner(
    store: &dyn SqlStore,
    raw_domain: &str,
    strict_verified: bool,
) -> Result<StoreRouteContextDto, EngineError> {
    resolve_edge_route_v2(
        store,
        EdgeRouteResolveInput {
            raw_host: raw_domain,
            request_path: "/",
            strict_verified,
            require_active_ssl: false,
            ..Default::default()
        },
    )
    .await
}

pub async fn resolve_edge_route_v2(
    store: &dyn SqlStore,
    req: EdgeRouteResolveInput<'_>,
) -> Result<StoreRouteContextDto, EngineError> {
    let host_norm = normalize_host_with_port(req.raw_host)?;
    let _ = validate_reserved_platform_host(&host_norm.hostname, Some("*"))
        .or_else(|_| {
            if host_norm.hostname.ends_with(".storeos.in") {
                Ok(host_norm.hostname.clone())
            } else {
                Err(EngineError::Validation {
                    code: "INVALID_STORE_DOMAIN",
                    message: "Host failed validation".into(),
                })
            }
        })?;
    let host = host_norm.hostname;
    let clean_req_path = if req.request_path.trim().is_empty() {
        "/".to_string()
    } else {
        sanitize_route_path(req.request_path, "INVALID_ROUTE_PATH")?
    };

    let candidates = StoreDomainRepository::find_domains_by_host(store, &host).await?;
    if let Some(dom) = pick_longest_prefix_domain(candidates, &clean_req_path) {
        if req.strict_verified && dom.verification_status != DomainVerificationStatus::Verified {
            return Err(EngineError::Validation {
                code: "DOMAIN_NOT_VERIFIED",
                message: format!("Storefront domain '{host}' is not DNS-verified"),
            });
        }
        if req.strict_verified && req.require_active_ssl && dom.ssl_status != DomainSslStatus::Active {
            return Err(EngineError::Validation {
                code: "DOMAIN_SSL_INACTIVE",
                message: format!("Storefront domain '{host}' does not have active TLS"),
            });
        }

        let Some(store_dto) = StoreRepository::find_by_id(store, &dom.shop_id, false).await? else {
            return Err(EngineError::NotFound {
                entity: "store".to_string(),
                id: dom.shop_id.to_string(),
            });
        };
        let (policy, _, gate_salt) =
            match StoreDomainRepository::find_policy_with_gate_secrets(store, &store_dto.id).await? {
                Some((p, _, salt)) => (p, (), salt),
                None => (StorePolicyDto::default_for_shop(store_dto.id.clone(), store_dto.updated_at_ms), (), None),
            };

        let effective_path = strip_domain_prefix(&clean_req_path, &dom.path_prefix);
        let canonical_redirect_domain = if dom.is_redirect_to_primary && !dom.is_primary {
            StoreDomainRepository::find_primary_domain_for_shop(store, &store_dto.id)
                .await?
                .map(|p| p.domain)
                .or_else(|| {
                    if !req.strict_verified {
                        store_dto.primary_domain.clone()
                    } else {
                        None
                    }
                })
        } else {
            None
        };

        let all_domains = StoreDomainRepository::list_domains_for_shop(store, &store_dto.id).await?;
        let (eff_cur, eff_loc, used_geo_ip) = resolve_locale_and_currency(&store_dto, Some(&dom), &req);
        let access_decision = evaluate_edge_access_gate(
            &store_dto.id,
            store_dto.operational_status,
            store_dto.subscription,
            store_dto.closed_from_ms,
            store_dto.closed_to_ms,
            store_dto.closure_note.as_deref(),
            &policy,
            gate_salt.as_deref(),
            &effective_path,
            req.client_ip,
            req.is_admin_preview,
            req.is_authenticated_customer,
            req.gate_unlock_token,
            req.unlock_signing_secret,
            req.now_ms,
        );
        let redirects = StoreRedirectService::list_active_for_shop(store, &store_dto.id).await?;
        let rewrite = StoreRedirectService::match_path(&redirects, &effective_path);
        let x_robots_tag = if dom.domain_kind == DomainKind::PlatformSubdomain
            || canonical_redirect_domain.is_some()
        {
            Some("noindex, nofollow".to_string())
        } else {
            None
        };
        let hreflang_alternates = build_hreflang_alternates(&all_domains, &effective_path);
        let cors_allowed_origins = build_cors_origins(&all_domains, req.allow_dev_localhost);

        return Ok(StoreRouteContextDto {
            effective_sales_channel_id: dom.sales_channel_id.clone().or(store_dto.default_sales_channel_id.clone()),
            effective_region_id: dom.region_id.clone().or(store_dto.default_region_id.clone()),
            effective_currency_code: eff_cur,
            effective_locale_code: eff_loc,
            canonical_redirect_domain,
            matched_domain: Some(dom.into()),
            store: store_dto,
            policy,
            effective_path,
            access_decision,
            used_geo_ip,
            x_robots_tag,
            hreflang_alternates,
            cors_allowed_origins,
            rewrite,
        });
    }

    if req.strict_verified {
        return Err(EngineError::NotFound {
            entity: "store_domain".to_string(),
            id: host,
        });
    }
    let Some(store_dto) = StoreRepository::find_by_domain(store, &host).await? else {
        return Err(EngineError::NotFound {
            entity: "store".to_string(),
            id: host,
        });
    };
    let (policy, gate_salt) = match StoreDomainRepository::find_policy_with_gate_secrets(store, &store_dto.id).await? {
        Some((p, _, salt)) => (p, salt),
        None => (StorePolicyDto::default_for_shop(store_dto.id.clone(), store_dto.updated_at_ms), None),
    };
    let (eff_cur, eff_loc, used_geo_ip) = resolve_locale_and_currency(&store_dto, None, &req);
    let access_decision = evaluate_edge_access_gate(
        &store_dto.id,
        store_dto.operational_status,
        store_dto.subscription,
        store_dto.closed_from_ms,
        store_dto.closed_to_ms,
        store_dto.closure_note.as_deref(),
        &policy,
        gate_salt.as_deref(),
        &clean_req_path,
        req.client_ip,
        req.is_admin_preview,
        req.is_authenticated_customer,
        req.gate_unlock_token,
        req.unlock_signing_secret,
        req.now_ms,
    );
    Ok(StoreRouteContextDto {
        effective_sales_channel_id: store_dto.default_sales_channel_id.clone(),
        effective_region_id: store_dto.default_region_id.clone(),
        effective_currency_code: eff_cur,
        effective_locale_code: eff_loc,
        canonical_redirect_domain: None,
        matched_domain: None,
        store: store_dto,
        policy,
        effective_path: clean_req_path,
        access_decision,
        used_geo_ip,
        x_robots_tag: None,
        hreflang_alternates: Vec::new(),
        cors_allowed_origins: if req.allow_dev_localhost {
            vec!["http://localhost:3000".into(), "http://127.0.0.1:3000".into()]
        } else {
            Vec::new()
        },
        rewrite: None,
    })
}

fn pick_longest_prefix_domain(candidates: Vec<StoreDomainDto>, path: &str) -> Option<StoreDomainDto> {
    candidates.into_iter().find(|d| {
        d.path_prefix == "/"
            || path == d.path_prefix
            || path.starts_with(&format!("{}/", d.path_prefix))
    })
}

fn strip_domain_prefix(full_path: &str, prefix: &str) -> String {
    if prefix == "/" {
        return full_path.to_string();
    }
    let stripped = full_path.strip_prefix(prefix).unwrap_or(full_path);
    if stripped.is_empty() {
        "/".to_string()
    } else if stripped.starts_with('/') {
        stripped.to_string()
    } else {
        format!("/{stripped}")
    }
}

fn resolve_locale_and_currency(
    store_dto: &StoreDto,
    dom: Option<&StoreDomainDto>,
    req: &EdgeRouteResolveInput<'_>,
) -> (Option<CurrencyCode>, Option<String>, bool) {
    let dom_cur = dom.and_then(|d| d.currency_code);
    let dom_loc = dom.and_then(|d| d.locale_code.clone());
    let is_bot = is_crawler_user_agent(req.user_agent);
    let mut used_geo = false;

    let eff_cur = if let Some(dc) = dom_cur {
        Some(dc)
    } else if !is_bot && let Some(cc) = req.cf_country_code {
        let candidate = match cc.trim().to_ascii_uppercase().as_str() {
            "US" => Some(CurrencyCode::USD),
            "GB" => Some(CurrencyCode::GBP),
            "DE" | "FR" | "ES" | "IT" => Some(CurrencyCode::EUR),
            "IN" => Some(CurrencyCode::INR),
            _ => None,
        };
        if let Some(c) = candidate
            && store_dto.supported_currencies.iter().any(|sc| sc.currency_code == c)
        {
            used_geo = true;
            Some(c)
        } else {
            store_dto.default_currency_code()
        }
    } else {
        store_dto.default_currency_code()
    };

    let eff_loc = if let Some(dl) = dom_loc {
        Some(dl)
    } else if !is_bot && let Some(acc) = req.accept_language {
        let primary_lang = acc.split(',').next().unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let matched = store_dto.supported_locales.iter().find(|l| {
            l.is_published
                && (l.locale_code.to_ascii_lowercase() == primary_lang
                    || l.locale_code
                        .split('-')
                        .next()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&primary_lang)))
        });
        if let Some(loc) = matched {
            used_geo = true;
            Some(loc.locale_code.clone())
        } else {
            store_dto.default_locale_code()
        }
    } else {
        store_dto.default_locale_code()
    };

    let _ = (StoreOperationalStatus::Active, SubscriptionState::Active);
    (eff_cur, eff_loc, used_geo)
}

fn build_hreflang_alternates(domains: &[StoreDomainDto], eff_path: &str) -> Vec<HreflangAlternateDto> {
    let mut alts = Vec::new();
    let suffix = if eff_path == "/" { "" } else { eff_path };
    for d in domains {
        if d.verification_status != DomainVerificationStatus::Verified || d.is_redirect_to_primary {
            continue;
        }
        let Some(ref loc) = d.locale_code else {
            continue;
        };
        let tag = if d.hreflang_use_only_locale {
            loc.split('-').next().unwrap_or(loc).to_string()
        } else {
            loc.clone()
        };
        let base_pfx = if d.path_prefix == "/" { "" } else { d.path_prefix.as_str() };
        let href = format!("https://{}{}{}", d.punycode_domain, base_pfx, suffix);
        alts.push(HreflangAlternateDto {
            hreflang: tag,
            href: href.clone(),
            is_x_default: false,
        });
        if d.is_primary {
            alts.push(HreflangAlternateDto {
                hreflang: "x-default".to_string(),
                href,
                is_x_default: true,
            });
        }
    }
    alts
}

fn build_cors_origins(domains: &[StoreDomainDto], allow_dev_localhost: bool) -> Vec<String> {
    let verified: Vec<String> = domains
        .iter()
        .filter(|d| d.verification_status == DomainVerificationStatus::Verified)
        .map(|d| d.punycode_domain.clone())
        .collect();
    let extras: Vec<String> = domains
        .iter()
        .filter(|d| d.verification_status == DomainVerificationStatus::Verified)
        .flat_map(|d| d.extra_cors_origins.clone())
        .collect();
    CorsResponsePolicy::from_verified_domains(&verified, &extras, allow_dev_localhost, true, 3600)
        .map(|p| p.allow_origins)
        .unwrap_or_default()
}
