//! Storefront/checkout operational policies (`StorePolicyDto`), maintenance CIDR, password gate & full hydration.

use crate::access_gate_service::{
    hash_gate_password, issue_gate_unlock_token, verify_gate_password,
};
use crate::domain_models::{
    validate_order_number_prefix, validate_policy_bounds, StoreFullDto, StorePolicyDto,
    UpsertStorePolicyInput,
};
use crate::domain_repository::StoreDomainRepository;
use crate::repository::{opt_text, StoreRepository, STORE_SELECT_COLS};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PageSize, PaginatedResponse, RequestContext, SecretString, ShopId, MAX_OFFSET,
};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, guard_platform, guard_read, OutboxMutation,
};

pub struct StorePolicyService;

impl StorePolicyService {
    pub async fn upsert_store_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertStorePolicyInput,
        now_ms: i64,
    ) -> Result<StorePolicyDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "store", "update")?;
        if StoreRepository::find_by_id(store, &ctx.shop_id, false)
            .await?
            .is_none()
        {
            return Err(EngineError::NotFound {
                entity: "store".to_string(),
                id: ctx.shop_id.to_string(),
            });
        }

        let existing = StoreDomainRepository::find_policy_with_gate_secrets(store, &ctx.shop_id).await?;
        let new_pw_opt = req.new_gate_password.clone();
        match (existing, req.expected_version) {
            (Some((cur, cur_hash, cur_salt)), Some(exp)) => {
                if cur.version != exp {
                    return Err(EngineError::Conflict {
                        message: "Concurrent store policy update detected".to_string(),
                    });
                }
                let mut next = apply_policy_patch(cur, req, now_ms)?;
                let (next_salt, next_hash) = resolve_next_gate_secret(
                    new_pw_opt.as_deref(),
                    cur_salt,
                    cur_hash,
                    next.password_gate_enabled,
                )?;
                next.has_gate_password = next_hash.is_some();

                let st = build_policy_update_stmt(&next, next_hash.as_deref(), next_salt.as_deref(), exp);
                let res = commit_with_outbox(
                    store,
                    sink,
                    ctx,
                    vec![st],
                    OutboxMutation::named(
                        "store.policy.updated",
                        serde_json::json!({ "shop_id": ctx.shop_id, "version": next.version }),
                    ),
                    now_ms,
                )
                .await?;
                if res.first().is_none_or(|r| r.rows_affected == 0) {
                    return Err(EngineError::Conflict {
                        message: "Concurrent store policy update detected".to_string(),
                    });
                }
                Ok(next)
            }
            (None, Some(_)) => Err(EngineError::Conflict {
                message: "Store policy does not exist yet for supplied expected_version".to_string(),
            }),
            (Some(_), None) => Err(EngineError::Validation {
                code: "EXPECTED_VERSION_REQUIRED",
                message: "expected_version is required to update existing store policy".to_string(),
            }),
            (None, None) => {
                let mut created = apply_policy_patch(
                    StorePolicyDto::default_for_shop(ctx.shop_id.clone(), now_ms),
                    req,
                    now_ms,
                )?;
                let (next_salt, next_hash) = resolve_next_gate_secret(
                    new_pw_opt.as_deref(),
                    None,
                    None,
                    created.password_gate_enabled,
                )?;
                created.version = 1;
                created.has_gate_password = next_hash.is_some();
                let st = build_policy_insert_stmt(&created, next_hash.as_deref(), next_salt.as_deref());
                commit_with_outbox(
                    store,
                    sink,
                    ctx,
                    vec![st],
                    OutboxMutation::named(
                        "store.policy.updated",
                        serde_json::json!({ "shop_id": ctx.shop_id, "version": 1 }),
                    ),
                    now_ms,
                )
                .await?;
                Ok(created)
            }
        }
    }

    pub async fn unlock_storefront_password_gate(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        candidate_password: &SecretString,
        signing_secret: &SecretString,
        ttl_secs: u64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let Some((pol, Some(hash_hex), Some(salt_hex))) =
            StoreDomainRepository::find_policy_with_gate_secrets(store, shop_id).await?
        else {
            return Err(EngineError::Unauthorized("Storefront password gate is not configured".into()));
        };
        if !pol.password_gate_enabled && !pol.coming_soon_enabled {
            return Err(EngineError::Validation {
                code: "GATE_NOT_ENABLED",
                message: "Storefront password gate is not active".to_string(),
            });
        }
        if !verify_gate_password(&salt_hex, &hash_hex, candidate_password) {
            return Err(EngineError::Unauthorized("Invalid storefront access password".into()));
        }
        let now_secs = u64::try_from(now_ms.max(0) / 1_000).unwrap_or(0);
        let exp = now_secs.saturating_add(ttl_secs.clamp(300, 604_800));
        issue_gate_unlock_token(signing_secret, shop_id, &salt_hex, exp)
    }

    pub async fn retrieve_store_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        target_shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<StorePolicyDto, EngineError> {
        guard_read(ctx, target_shop_id, "store", "read")?;
        Ok(StoreDomainRepository::find_policy_for_shop(store, target_shop_id)
            .await?
            .unwrap_or_else(|| StorePolicyDto::default_for_shop(target_shop_id.clone(), now_ms)))
    }

    pub async fn retrieve_store_full(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        target_shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<StoreFullDto, EngineError> {
        guard_read(ctx, target_shop_id, "store", "read")?;
        let store_dto = StoreRepository::find_by_id(store, target_shop_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: target_shop_id.to_string(),
            })?;
        let domains = StoreDomainRepository::list_domains_for_shop(store, target_shop_id).await?;
        let policy = StoreDomainRepository::find_policy_for_shop(store, target_shop_id)
            .await?
            .unwrap_or_else(|| StorePolicyDto::default_for_shop(target_shop_id.clone(), now_ms));
        Ok(StoreFullDto { store: store_dto, domains, policy })
    }

    pub async fn list_stores_full(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        scope_shop_id: Option<&ShopId>,
        limit: PageSize,
        offset: u64,
        with_deleted: bool,
    ) -> Result<PaginatedResponse<StoreFullDto>, EngineError> {
        match scope_shop_id {
            Some(sid) => guard_read(ctx, sid, "store", "read")?,
            None => guard_platform(ctx, "store", "list")?,
        }
        if offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "INVALID_OFFSET",
                message: format!("Pagination offset exceeds max {MAX_OFFSET}"),
            });
        }
        let mut clauses = Vec::new();
        let mut params: Vec<SqlValue> = Vec::with_capacity(3);
        if let Some(sid) = scope_shop_id {
            clauses.push("id = ?");
            params.push(sid.into());
        }
        if !with_deleted {
            clauses.push("deleted_at_ms IS NULL");
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let total = StoreRepository::count_stores(store, scope_shop_id, with_deleted).await?;
        params.push(i64::from(limit.get()).into());
        params.push(i64::try_from(offset).map_err(|_| EngineError::MathOverflow)?.into());
        let sql = format!("SELECT {STORE_SELECT_COLS} FROM stores {where_sql} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?");
        let res = store.query_all(&sql, params).await?;
        let stores = StoreRepository::hydrate_store_rows_batch(store, &res.rows).await?;
        let shop_ids: Vec<ShopId> = stores.iter().map(|s| s.id.clone()).collect();
        let mut doms = StoreDomainRepository::batch_load_domains_for_shops(store, &shop_ids).await?;
        let mut pols = StoreDomainRepository::batch_load_policies_for_shops(store, &shop_ids).await?;
        let items = stores
            .into_iter()
            .map(|s| {
                let k = s.id.as_str().to_string();
                let domains = doms.remove(&k).unwrap_or_default();
                let policy = pols
                    .remove(&k)
                    .unwrap_or_else(|| StorePolicyDto::default_for_shop(s.id.clone(), s.updated_at_ms));
                StoreFullDto { store: s, domains, policy }
            })
            .collect();
        Ok(PaginatedResponse { items, count: total, offset, limit: limit.get(), next_cursor: None })
    }
}

fn resolve_next_gate_secret(
    new_raw: Option<&str>,
    cur_salt: Option<String>,
    cur_hash: Option<String>,
    gate_enabled: bool,
) -> Result<(Option<String>, Option<String>), EngineError> {
    if let Some(raw) = new_raw.map(str::trim).filter(|s| !s.is_empty()) {
        let sec = SecretString::new(raw.to_string());
        let (salt, hash) = hash_gate_password(&sec)?;
        return Ok((Some(salt), Some(hash)));
    }
    if gate_enabled && cur_hash.is_none() {
        return Err(EngineError::Validation {
            code: "GATE_PASSWORD_REQUIRED",
            message: "Setting password_gate_enabled=true requires setting new_gate_password".to_string(),
        });
    }
    Ok((cur_salt, cur_hash))
}

fn encode_json_vec(items: &[String]) -> Result<String, EngineError> {
    serde_json::to_string(items).map_err(|e| EngineError::Permanent(e.to_string()))
}

fn build_policy_update_stmt(
    p: &StorePolicyDto,
    hash_hex: Option<&str>,
    salt_hex: Option<&str>,
    expected_version: i64,
) -> SqlStmt {
    let ip_json = encode_json_vec(&p.maintenance_ip_allowlist).unwrap_or_else(|_| "[]".into());
    let paths_json = encode_json_vec(&p.public_allowlist_paths).unwrap_or_else(|_| "[]".into());
    let reg_grps_json = encode_json_vec(&p.allowed_registration_group_ids).unwrap_or_else(|_| "[]".into());
    let blocked_doms = encode_json_vec(&p.blocked_third_party_domains).unwrap_or_else(|_| "[]".into());
    let consents_json = encode_json_vec(&p.required_consent_ids).unwrap_or_else(|_| "[]".into());

    SqlStmt::new(
        "UPDATE store_policies SET
            is_maintenance_mode = ?, maintenance_message = ?, maintenance_ip_allowlist_json = ?,
            allow_admin_preview_in_maintenance = ?, coming_soon_enabled = ?, password_gate_enabled = ?,
            gate_password_sha256 = ?, gate_password_salt = ?, waitlist_enabled = ?,
            public_allowlist_paths_json = ?, storefront_access_mode = ?, customer_account_scope = ?,
            signup_mode = ?, checkout_account_mode = ?, commerce_mode = ?, default_customer_group_id = ?,
            allowed_registration_group_ids_json = ?, min_order_minor = ?, max_order_minor = ?,
            allow_guest_checkout = ?, require_customer_email_verification = ?, require_account_confirmation = ?,
            checkout_reservation_ttl_secs = ?, max_digital_downloads = ?, digital_link_ttl_secs = ?,
            order_number_prefix = ?, min_password_length = ?, default_tax_included = ?,
            tax_calculation_strategy = ?, auto_confirm_orders = ?, allow_unpaid_orders = ?,
            cookie_banner_mode = ?, blocked_third_party_domains_json = ?, required_consent_ids_json = ?,
            version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND version = ?",
        vec![
            p.is_maintenance_mode.into(),
            opt_text(&p.maintenance_message),
            ip_json.into(),
            p.allow_admin_preview_in_maintenance.into(),
            p.coming_soon_enabled.into(),
            p.password_gate_enabled.into(),
            hash_hex.map_or(SqlValue::Null, Into::into),
            salt_hex.map_or(SqlValue::Null, Into::into),
            p.waitlist_enabled.into(),
            paths_json.into(),
            p.storefront_access_mode.as_str().into(),
            p.customer_account_scope.as_str().into(),
            p.signup_mode.as_str().into(),
            p.checkout_account_mode.as_str().into(),
            p.commerce_mode.as_str().into(),
            opt_text(&p.default_customer_group_id),
            reg_grps_json.into(),
            p.min_order_minor.map_or(SqlValue::Null, Into::into),
            p.max_order_minor.map_or(SqlValue::Null, Into::into),
            p.allow_guest_checkout.into(),
            p.require_customer_email_verification.into(),
            p.require_account_confirmation.into(),
            p.checkout_reservation_ttl_secs.into(),
            p.max_digital_downloads.into(),
            p.digital_link_ttl_secs.into(),
            p.order_number_prefix.clone().into(),
            p.min_password_length.into(),
            p.default_tax_included.into(),
            p.tax_calculation_strategy.as_str().into(),
            p.auto_confirm_orders.into(),
            p.allow_unpaid_orders.into(),
            p.cookie_banner_mode.as_str().into(),
            blocked_doms.into(),
            consents_json.into(),
            p.updated_at_ms.into(),
            (&p.shop_id).into(),
            expected_version.into(),
        ],
    )
}

fn build_policy_insert_stmt(p: &StorePolicyDto, hash_hex: Option<&str>, salt_hex: Option<&str>) -> SqlStmt {
    let ip_json = encode_json_vec(&p.maintenance_ip_allowlist).unwrap_or_else(|_| "[]".into());
    let paths_json = encode_json_vec(&p.public_allowlist_paths).unwrap_or_else(|_| "[]".into());
    let reg_grps_json = encode_json_vec(&p.allowed_registration_group_ids).unwrap_or_else(|_| "[]".into());
    let blocked_doms = encode_json_vec(&p.blocked_third_party_domains).unwrap_or_else(|_| "[]".into());
    let consents_json = encode_json_vec(&p.required_consent_ids).unwrap_or_else(|_| "[]".into());

    SqlStmt::new(
        "INSERT INTO store_policies (
            shop_id, is_maintenance_mode, maintenance_message, maintenance_ip_allowlist_json,
            allow_admin_preview_in_maintenance, coming_soon_enabled, password_gate_enabled,
            gate_password_sha256, gate_password_salt, waitlist_enabled, public_allowlist_paths_json,
            storefront_access_mode, customer_account_scope, signup_mode, checkout_account_mode,
            commerce_mode, default_customer_group_id, allowed_registration_group_ids_json,
            min_order_minor, max_order_minor, allow_guest_checkout, require_customer_email_verification,
            require_account_confirmation, checkout_reservation_ttl_secs, max_digital_downloads,
            digital_link_ttl_secs, order_number_prefix, min_password_length, default_tax_included,
            tax_calculation_strategy, auto_confirm_orders, allow_unpaid_orders, cookie_banner_mode,
            blocked_third_party_domains_json, required_consent_ids_json, version, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
        vec![
            (&p.shop_id).into(),
            p.is_maintenance_mode.into(),
            opt_text(&p.maintenance_message),
            ip_json.into(),
            p.allow_admin_preview_in_maintenance.into(),
            p.coming_soon_enabled.into(),
            p.password_gate_enabled.into(),
            hash_hex.map_or(SqlValue::Null, Into::into),
            salt_hex.map_or(SqlValue::Null, Into::into),
            p.waitlist_enabled.into(),
            paths_json.into(),
            p.storefront_access_mode.as_str().into(),
            p.customer_account_scope.as_str().into(),
            p.signup_mode.as_str().into(),
            p.checkout_account_mode.as_str().into(),
            p.commerce_mode.as_str().into(),
            opt_text(&p.default_customer_group_id),
            reg_grps_json.into(),
            p.min_order_minor.map_or(SqlValue::Null, Into::into),
            p.max_order_minor.map_or(SqlValue::Null, Into::into),
            p.allow_guest_checkout.into(),
            p.require_customer_email_verification.into(),
            p.require_account_confirmation.into(),
            p.checkout_reservation_ttl_secs.into(),
            p.max_digital_downloads.into(),
            p.digital_link_ttl_secs.into(),
            p.order_number_prefix.clone().into(),
            p.min_password_length.into(),
            p.default_tax_included.into(),
            p.tax_calculation_strategy.as_str().into(),
            p.auto_confirm_orders.into(),
            p.allow_unpaid_orders.into(),
            p.cookie_banner_mode.as_str().into(),
            blocked_doms.into(),
            consents_json.into(),
            p.updated_at_ms.into(),
        ],
    )
}

fn apply_policy_patch(
    mut base: StorePolicyDto,
    req: UpsertStorePolicyInput,
    now_ms: i64,
) -> Result<StorePolicyDto, EngineError> {
    if let Some(v) = req.is_maintenance_mode { base.is_maintenance_mode = v; }
    if let Some(m) = req.maintenance_message {
        base.maintenance_message = m.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Some(ips) = req.maintenance_ip_allowlist { base.maintenance_ip_allowlist = ips; }
    if let Some(v) = req.allow_admin_preview_in_maintenance { base.allow_admin_preview_in_maintenance = v; }
    if let Some(v) = req.coming_soon_enabled { base.coming_soon_enabled = v; }
    if let Some(v) = req.password_gate_enabled { base.password_gate_enabled = v; }
    if let Some(v) = req.waitlist_enabled { base.waitlist_enabled = v; }
    if let Some(p) = req.public_allowlist_paths { base.public_allowlist_paths = p; }
    if let Some(v) = req.storefront_access_mode { base.storefront_access_mode = v; }
    if let Some(v) = req.customer_account_scope { base.customer_account_scope = v; }
    if let Some(v) = req.signup_mode { base.signup_mode = v; }
    if let Some(v) = req.checkout_account_mode { base.checkout_account_mode = v; }
    if let Some(v) = req.commerce_mode { base.commerce_mode = v; }
    if let Some(v) = req.default_customer_group_id { base.default_customer_group_id = v; }
    if let Some(v) = req.allowed_registration_group_ids { base.allowed_registration_group_ids = v; }
    if let Some(v) = req.min_order_minor { base.min_order_minor = v; }
    if let Some(v) = req.max_order_minor { base.max_order_minor = v; }
    if let Some(v) = req.allow_guest_checkout { base.allow_guest_checkout = v; }
    if let Some(v) = req.require_customer_email_verification { base.require_customer_email_verification = v; }
    if let Some(v) = req.require_account_confirmation { base.require_account_confirmation = v; }
    if let Some(v) = req.checkout_reservation_ttl_secs { base.checkout_reservation_ttl_secs = v; }
    if let Some(v) = req.max_digital_downloads { base.max_digital_downloads = v; }
    if let Some(v) = req.digital_link_ttl_secs { base.digital_link_ttl_secs = v; }
    if let Some(p) = req.order_number_prefix { base.order_number_prefix = validate_order_number_prefix(&p)?; }
    if let Some(v) = req.min_password_length { base.min_password_length = v; }
    if let Some(v) = req.default_tax_included { base.default_tax_included = v; }
    if let Some(v) = req.tax_calculation_strategy { base.tax_calculation_strategy = v; }
    if let Some(v) = req.auto_confirm_orders { base.auto_confirm_orders = v; }
    if let Some(v) = req.allow_unpaid_orders { base.allow_unpaid_orders = v; }
    if let Some(v) = req.cookie_banner_mode { base.cookie_banner_mode = v; }
    if let Some(v) = req.blocked_third_party_domains { base.blocked_third_party_domains = v; }
    if let Some(v) = req.required_consent_ids { base.required_consent_ids = v; }
    base.version = base.version.saturating_add(1);
    base.updated_at_ms = now_ms;
    validate_policy_bounds(&mut base)?;
    Ok(base)
}
