//! Cart core CRUD (`create_cart`, `retrieve_cart`, `list_and_count_carts`, `update_cart`).

use crate::decoders::{opt_i64_sql, opt_str_sql};
use crate::engine_context_hash::compute_cart_context_hash;
use crate::errors::CartModuleError;
use crate::inputs::{CartFilter, CreateCartInput, UpdateCartInput};
use crate::models::{AddressKind, CartRecordDto, HydratedCartDto};
use crate::repository::CartRepository;
use crate::repository_ops::CartOpsRepository;
use crate::service_lines::build_line_item_insert_stmt;
use crate::service_shipping_credits::build_address_upsert_stmt;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, normalize_postal_for_currency_and_country,
    resolve_cart_customer_id, shop_salted_sha256, validate_email_opt, validate_non_negative_minor,
    validate_paired_tax_identifier, validate_raw_token, DEFAULT_CART_TTL_MS,
    DEFAULT_COMPLETION_FENCE_MS, MAX_CART_TTL_MS,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CartId, EngineError, PaginatedResponse, Paise, RequestContext};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, guard_read, guard_write, is_storefront_actor,
    normalize_optional_clean, OutboxMutation,
};

pub struct CartCrudService;

fn guard_cart_read(ctx: &RequestContext) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_read(ctx, &ctx.shop_id, "store_cart", "read")
    } else {
        guard_read(ctx, &ctx.shop_id, "cart", "read")
    }
}

pub(crate) fn guard_cart_write(ctx: &RequestContext) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_cart", "write")
    } else {
        guard_write(ctx, &ctx.shop_id, "cart", "write")
    }
}

impl CartCrudService {
    pub async fn create_cart(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateCartInput,
        cod_blocked_pins: &HashSet<String>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_write(ctx)?;

        if let Some(ref idem) = input.idempotency_key {
            let req_hash = shop_salted_sha256(
                &ctx.shop_id,
                "idem-create",
                &format!("{}:{}", input.currency_code, input.items.len()),
            );
            if let Some(prev_json) = CartOpsRepository::check_idempotency(
                store,
                &ctx.shop_id,
                idem,
                "cart.create",
                &req_hash,
                now_ms,
            )
            .await?
                && let Ok(existing_id) = serde_json::from_str::<CartId>(&prev_json)
                && let Some(cart) = CartRepository::hydrate_cart(store, &ctx.shop_id, &existing_id).await?
            {
                return Ok(cart);
            }
        }

        let customer_id = resolve_cart_customer_id(&ctx.actor, input.customer_id.as_ref())?;
        let token = validate_raw_token(&input.session_token, "INVALID_CART_TOKEN", "Session token")?;
        let token_sha256 = shop_salted_sha256(&ctx.shop_id, "cart-session", &token);
        let email = validate_email_opt(input.email)?;
        let locale = normalize_optional_clean(input.locale, "INVALID_LOCALE", "Locale", 32)?;

        let clean_pincode = match input.shipping_pincode.as_deref() {
            Some(pin) if !pin.trim().is_empty() => Some(normalize_postal_for_currency_and_country(
                input.currency_code,
                None,
                pin,
                false,
                cod_blocked_pins,
            )?),
            _ => None,
        };
        let free_thresh = input
            .free_shipping_threshold_minor
            .map(|v| validate_non_negative_minor(v, "INVALID_FREE_SHIPPING_THRESHOLD"))
            .transpose()?;

        let ttl = if input.ttl_ms > 0 { input.ttl_ms } else { DEFAULT_CART_TTL_MS };
        if ttl > MAX_CART_TTL_MS {
            return Err(CartModuleError::Validation {
                code: "INVALID_CART_TTL",
                message: "Cart expiry TTL cannot exceed 90 days".to_string(),
            }
            .into());
        }
        let expires_at_ms = now_ms.checked_add(ttl).ok_or(EngineError::MathOverflow)?;
        Paise(expires_at_ms).validate_d1_safe()?;
        let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;

        let cart_id = CartId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO carts (
                id, shop_id, store_id, sales_channel_id, region_id, customer_id, company_id,
                preferred_stock_location_id, session_token_sha256, email, currency_code, locale,
                shipping_pincode, applied_promo_codes_json, free_shipping_threshold_minor, status,
                abandoned_winback_stage, version, expires_at_ms, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', ?, 'ACTIVE', 0, 1, ?, ?, ?, ?, NULL)",
            vec![
                (&cart_id).into(),
                (&ctx.shop_id).into(),
                opt_str_sql(input.store_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.sales_channel_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.region_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(customer_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.company_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.preferred_stock_location_id.as_ref().map(|v| v.as_str())),
                token_sha256.into(),
                opt_str_sql(email.as_deref()),
                input.currency_code.as_str().into(),
                opt_str_sql(locale.as_deref()),
                opt_str_sql(clean_pincode.as_deref()),
                opt_i64_sql(free_thresh),
                expires_at_ms.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        if let Some(ref ship_addr) = input.shipping_address {
            let (_, s_stmt) = build_address_upsert_stmt(
                &ctx.shop_id,
                &cart_id,
                AddressKind::Shipping,
                input.currency_code,
                ship_addr,
                cod_blocked_pins,
                now_ms,
            )?;
            stmts.push(s_stmt);
            if input.use_shipping_as_billing && input.billing_address.is_none() {
                let (_, b_stmt) = build_address_upsert_stmt(
                    &ctx.shop_id,
                    &cart_id,
                    AddressKind::Billing,
                    input.currency_code,
                    ship_addr,
                    cod_blocked_pins,
                    now_ms,
                )?;
                stmts.push(b_stmt);
            }
        }
        if let Some(ref bill_addr) = input.billing_address {
            let (_, b_stmt) = build_address_upsert_stmt(
                &ctx.shop_id,
                &cart_id,
                AddressKind::Billing,
                input.currency_code,
                bill_addr,
                cod_blocked_pins,
                now_ms,
            )?;
            stmts.push(b_stmt);
        }

        for (idx, item) in input.items.iter().enumerate() {
            let (_, _, stmt) = build_line_item_insert_stmt(ctx, &cart_id, item, idx as i64, now_ms)?;
            stmts.push(stmt);
        }

        if let Some(ref idem) = input.idempotency_key {
            let req_hash = shop_salted_sha256(
                &ctx.shop_id,
                "idem-create",
                &format!("{}:{}", input.currency_code, input.items.len()),
            );
            let resp_json = serde_json::to_string(&cart_id)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
            stmts.push(CartOpsRepository::build_store_idempotency_stmt(
                &ctx.shop_id,
                idem,
                "cart.create",
                &req_hash,
                &resp_json,
                now_ms,
                DEFAULT_CART_TTL_MS,
            )?);
        }

        let mutation = OutboxMutation::from_event(DomainEvent::CartCreated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            currency: input.currency_code,
            customer_id,
        })?;
        let _ = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;

        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, &cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, &cart_id, &compute_cart_context_hash(&hydrated)).await?;
        Ok(hydrated)
    }

    pub async fn retrieve_cart(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        guest_session_token: Option<&str>,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_read(ctx)?;
        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &hydrated.cart, guest_session_token, "retrieve_cart")?;
        Ok(hydrated)
    }

    pub async fn list_and_count_carts(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &CartFilter,
    ) -> Result<PaginatedResponse<CartRecordDto>, EngineError> {
        guard_cart_read(ctx)?;
        if is_storefront_actor(&ctx.actor) {
            let auth_cust = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "list_carts_requires_customer".to_string(),
            })?;
            if filter.customer_id.as_ref() != Some(auth_cust) {
                return Err(EngineError::Forbidden {
                    resource: "store_cart".to_string(),
                    operation: "cross_customer_list_carts".to_string(),
                });
            }
        }
        CartRepository::list_carts(store, &ctx.shop_id, filter).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_cart(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: UpdateCartInput,
        cod_blocked_pins: &HashSet<String>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        guard_cart_write(ctx)?;
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "update_cart")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let eff_currency = input.currency_code.unwrap_or(existing.cart.currency_code);
        let eff_region = if input.clear_region { None } else { input.region_id.or(existing.cart.region_id) };
        let eff_sales_channel = input.sales_channel_id.or(existing.cart.sales_channel_id);
        let eff_email = match input.email {
            Some(e) => validate_email_opt(Some(e))?,
            None => existing.cart.email,
        };
        let eff_locale = match input.locale {
            Some(l) => normalize_optional_clean(Some(l), "INVALID_LOCALE", "Locale", 32)?,
            None => existing.cart.locale,
        };
        let eff_company = input.company_id.unwrap_or(existing.cart.company_id);
        let eff_loc = input.preferred_stock_location_id.unwrap_or(existing.cart.preferred_stock_location_id);
        let eff_pincode = match input.shipping_pincode {
            Some(Some(p)) => Some(normalize_postal_for_currency_and_country(
                eff_currency,
                None,
                &p,
                false,
                cod_blocked_pins,
            )?),
            Some(None) => None,
            None => existing.cart.shipping_pincode,
        };
        let (eff_tax_kind, eff_tax_val) = if input.clear_tax_identifier {
            (None, None)
        } else if input.tax_identifier_kind.is_some() || input.tax_identifier_value.is_some() {
            match validate_paired_tax_identifier(
                input.tax_identifier_kind.as_deref(),
                input.tax_identifier_value.as_deref(),
            )? {
                Some((k, v)) => (Some(k), Some(v)),
                None => (None, None),
            }
        } else {
            (existing.cart.tax_identifier_kind, existing.cart.tax_identifier_value)
        };
        let eff_po_number = input.po_number.unwrap_or(existing.cart.po_number);
        let eff_po_doc = input.po_document_ref.unwrap_or(existing.cart.po_document_ref);
        let eff_note = input.customer_note.unwrap_or(existing.cart.customer_note);
        let eff_thresh = match input.free_shipping_threshold_minor {
            Some(Some(v)) => Some(validate_non_negative_minor(v, "INVALID_FREE_SHIPPING_THRESHOLD")?),
            Some(None) => None,
            None => existing.cart.free_shipping_threshold_minor,
        };
        let eff_promos = input
            .promo_codes
            .map(|list| list.into_iter().map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()).collect())
            .unwrap_or(existing.cart.applied_promo_codes);
        let promos_json = serde_json::to_string(&eff_promos)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let meta_json = match input.metadata {
            Some(m) => clean_metadata_map(Some(m))?.1,
            None => serde_json::to_string(&existing.cart.metadata)
                .map_err(|e| EngineError::Permanent(e.to_string()))?,
        };

        let op_id = CartRepository::new_op_id();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE carts SET
                sales_channel_id = ?, region_id = ?, company_id = ?, preferred_stock_location_id = ?,
                email = ?, currency_code = ?, locale = ?, shipping_pincode = ?,
                tax_identifier_kind = ?, tax_identifier_value = ?, tax_exemption_reason = ?,
                po_number = ?, po_document_ref = ?, customer_note = ?, free_shipping_threshold_minor = ?,
                applied_promo_codes_json = ?, metadata_json = ?, last_op_id = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND status = 'ACTIVE' AND deleted_at_ms IS NULL",
            vec![
                opt_str_sql(eff_sales_channel.as_ref().map(|v| v.as_str())),
                opt_str_sql(eff_region.as_ref().map(|v| v.as_str())),
                opt_str_sql(eff_company.as_ref().map(|v| v.as_str())),
                opt_str_sql(eff_loc.as_ref().map(|v| v.as_str())),
                opt_str_sql(eff_email.as_deref()),
                eff_currency.as_str().into(),
                opt_str_sql(eff_locale.as_deref()),
                opt_str_sql(eff_pincode.as_deref()),
                opt_str_sql(eff_tax_kind.as_deref()),
                opt_str_sql(eff_tax_val.as_deref()),
                opt_str_sql(input.tax_exemption_reason.as_deref().or(existing.cart.tax_exemption_reason.as_deref())),
                opt_str_sql(eff_po_number.as_deref()),
                opt_str_sql(eff_po_doc.as_deref()),
                opt_str_sql(eff_note.as_deref()),
                opt_i64_sql(eff_thresh),
                promos_json.into(),
                meta_json.into(),
                op_id.clone().into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                input.expected_version.into(),
            ],
        )];

        if let Some(ref sa) = input.shipping_address {
            let (_, s_stmt) = build_address_upsert_stmt(
                &ctx.shop_id,
                cart_id,
                AddressKind::Shipping,
                eff_currency,
                sa,
                cod_blocked_pins,
                now_ms,
            )?;
            stmts.push(s_stmt);
            if input.use_shipping_as_billing && input.billing_address.is_none() {
                let (_, b_stmt) = build_address_upsert_stmt(
                    &ctx.shop_id,
                    cart_id,
                    AddressKind::Billing,
                    eff_currency,
                    sa,
                    cod_blocked_pins,
                    now_ms,
                )?;
                stmts.push(b_stmt);
            }
        }
        if let Some(ref ba) = input.billing_address {
            let (_, b_stmt) = build_address_upsert_stmt(
                &ctx.shop_id,
                cart_id,
                AddressKind::Billing,
                eff_currency,
                ba,
                cod_blocked_pins,
                now_ms,
            )?;
            stmts.push(b_stmt);
        }
        stmts.push(CartRepository::build_occ_abort_guard(&ctx.shop_id, cart_id, &op_id));

        let mutation = OutboxMutation::from_event(DomainEvent::CartUpdated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            customer_id: existing.cart.customer_id.clone(),
            version: existing.cart.version + 1,
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, stmts, mutation, cart_id, now_ms).await?;

        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, cart_id, &compute_cart_context_hash(&hydrated)).await?;
        Ok(hydrated)
    }
}
