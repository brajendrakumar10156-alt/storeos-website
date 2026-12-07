//! Shipping method selection (incl. Click & Collect) and credit-line application (`storeos-cart`).

use crate::decoders::opt_str_sql;
use crate::engine_context_hash::compute_cart_context_hash;
use crate::errors::CartModuleError;
use crate::inputs::{AddShippingMethodInput, ApplyCreditLineInput, UpsertCartAddressInput};
use crate::models::{AddressKind, CreditLineKind, HydratedCartDto};
use crate::repository::CartRepository;
use crate::validators::{
    authorize_cart_access, ensure_completion_not_fenced, sanitize_address_input,
    validate_non_negative_minor, DEFAULT_COMPLETION_FENCE_MS,
};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{
    CartAddressId, CartCreditLineId, CartId, CartShippingMethodId, CurrencyCode, EngineError,
    LocationId, RequestContext, ShopId,
};
use storeos_mod_common::{
    clean_metadata_map, guard_write, is_storefront_actor, normalize_optional_clean,
    require_non_empty, OutboxMutation,
};

pub fn build_address_upsert_stmt(
    shop_id: &ShopId,
    cart_id: &CartId,
    kind: AddressKind,
    currency: CurrencyCode,
    input: &UpsertCartAddressInput,
    cod_blocked_pins: &HashSet<String>,
    now_ms: i64,
) -> Result<(CartAddressId, SqlStmt), EngineError> {
    let clean = sanitize_address_input(kind, currency, input, cod_blocked_pins)?;
    let addr_id = CartAddressId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO cart_addresses (
            id, shop_id, cart_id, address_kind, customer_address_id, company,
            first_name, last_name, address_1, address_2, city, country_code,
            province, postal_code, phone, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
         ON CONFLICT(shop_id, cart_id, address_kind) WHERE deleted_at_ms IS NULL DO UPDATE SET
            customer_address_id = excluded.customer_address_id,
            company = excluded.company,
            first_name = excluded.first_name,
            last_name = excluded.last_name,
            address_1 = excluded.address_1,
            address_2 = excluded.address_2,
            city = excluded.city,
            country_code = excluded.country_code,
            province = excluded.province,
            postal_code = excluded.postal_code,
            phone = excluded.phone,
            metadata_json = excluded.metadata_json,
            updated_at_ms = excluded.updated_at_ms",
        vec![
            (&addr_id).into(),
            shop_id.into(),
            cart_id.into(),
            clean.kind.to_string().into(),
            opt_str_sql(input.customer_address_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(clean.company.as_deref()),
            opt_str_sql(clean.first_name.as_deref()),
            opt_str_sql(clean.last_name.as_deref()),
            opt_str_sql(clean.address_1.as_deref()),
            opt_str_sql(clean.address_2.as_deref()),
            opt_str_sql(clean.city.as_deref()),
            clean.country_code.into(),
            opt_str_sql(clean.province.as_deref()),
            opt_str_sql(clean.postal_code.as_deref()),
            opt_str_sql(clean.phone.as_deref()),
            clean.meta_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    Ok((addr_id, stmt))
}

pub struct CartShippingCreditService;

impl CartShippingCreditService {
    pub async fn add_shipping_method(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: AddShippingMethodInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_cart", "write")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "cart_shipping_method", "write")?;
        }
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "add_shipping_method")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        let name = require_non_empty(&input.name, "INVALID_SHIPPING_NAME", "Shipping method", 128)?;
        let amt = validate_non_negative_minor(input.amount_minor, "INVALID_SHIPPING_AMOUNT")?;
        let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
        let (_, data_json) = clean_metadata_map(Some(input.data))?;
        let sm_id = CartShippingMethodId::new();

        let op_id = CartRepository::new_op_id();
        let [touch, guard] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            cart_id,
            input.expected_cart_version,
            &op_id,
            now_ms,
        );
        let ins = SqlStmt::new(
            "INSERT INTO cart_shipping_methods (
                id, shop_id, cart_id, seller_id, shipping_option_id, shipping_profile_id,
                collection_point_id, external_shipping_method_id, name, description,
                amount_minor, is_tax_inclusive, data_json, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&sm_id).into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                opt_str_sql(input.seller_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.shipping_option_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.shipping_profile_id.as_ref().map(|v| v.as_str())),
                opt_str_sql(input.collection_point_id.as_ref().map(|v: &LocationId| v.as_str())),
                opt_str_sql(input.external_shipping_method_id.as_deref()),
                name.into(),
                opt_str_sql(input.description.as_deref()),
                amt.into(),
                SqlValue::Bool(input.is_tax_inclusive),
                data_json.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        let mutation = OutboxMutation::from_event(DomainEvent::CartUpdated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            customer_id: existing.cart.customer_id.clone(),
            version: existing.cart.version + 1,
        })?;
        CartRepository::commit_occ_batch(
            store,
            sink,
            ctx,
            vec![touch, ins, guard],
            mutation,
            cart_id,
            now_ms,
        )
        .await?;

        let hydrated = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        CartRepository::sync_context_hash(store, &ctx.shop_id, cart_id, &compute_cart_context_hash(&hydrated)).await?;
        Ok(hydrated)
    }

    pub async fn apply_credit_line(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: ApplyCreditLineInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_cart", "write")?;
        } else {
            guard_write(ctx, &ctx.shop_id, "cart", "write")?;
        }
        let existing = CartRepository::hydrate_cart(store, &ctx.shop_id, cart_id)
            .await?
            .ok_or_else(|| CartModuleError::NotFound {
                entity: "cart",
                id: cart_id.to_string(),
            })?;
        authorize_cart_access(ctx, &existing.cart, guest_session_token, "apply_credit_line")?;
        existing.cart.status.ensure_mutable()?;
        ensure_completion_not_fenced(&existing.cart, now_ms, DEFAULT_COMPLETION_FENCE_MS)?;

        if matches!(
            input.kind,
            CreditLineKind::StoreCredit | CreditLineKind::CompanyCredit
        ) && is_storefront_actor(&ctx.actor)
        {
            let auth_cust = ctx.actor.customer_id().ok_or_else(|| EngineError::Forbidden {
                resource: "store_cart".to_string(),
                operation: "customer_auth_required_for_credit".to_string(),
            })?;
            if existing.cart.customer_id.as_ref() != Some(auth_cust) {
                return Err(EngineError::Forbidden {
                    resource: "store_cart".to_string(),
                    operation: "cart_ownership_required_for_credit".to_string(),
                });
            }
        }
        if input.amount_minor <= 0 {
            return Err(CartModuleError::Validation {
                code: "INVALID_CREDIT_AMOUNT",
                message: "Credit line amount_minor must be > 0".to_string(),
            }
            .into());
        }
        let max_payable = existing
            .totals
            .item_total_minor
            .checked_add(existing.totals.shipping_total_minor)
            .ok_or(EngineError::MathOverflow)?;
        if max_payable <= 0 {
            return Err(CartModuleError::Validation {
                code: "ZERO_PAYABLE_CART",
                message: "Cannot apply credit line to zero-payable cart".to_string(),
            }
            .into());
        }
        let applied = input.amount_minor.min(max_payable);
        let label = require_non_empty(&input.code_or_label, "INVALID_CREDIT_LABEL", "Credit label", 80)?;
        let (_, meta_json) = clean_metadata_map(Some(input.metadata))?;
        let cid = CartCreditLineId::new();
        let ref_id_clean = normalize_optional_clean(input.reference_id, "INVALID_CREDIT_REF", "Reference", 96)?
            .unwrap_or_else(|| cid.as_str().to_string());

        let op_id = CartRepository::new_op_id();
        let [touch, guard] = CartRepository::build_occ_touch_stmts(
            &ctx.shop_id,
            cart_id,
            input.expected_cart_version,
            &op_id,
            now_ms,
        );
        let ins = SqlStmt::new(
            "INSERT INTO cart_credit_lines (
                id, shop_id, cart_id, kind, reference, reference_id, code_or_label,
                amount_minor, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
             ON CONFLICT(shop_id, cart_id, kind, reference_id) WHERE reference_id IS NOT NULL AND deleted_at_ms IS NULL
             DO UPDATE SET amount_minor = excluded.amount_minor, code_or_label = excluded.code_or_label, updated_at_ms = excluded.updated_at_ms",
            vec![
                (&cid).into(),
                (&ctx.shop_id).into(),
                cart_id.into(),
                input.kind.to_string().into(),
                opt_str_sql(input.reference.as_deref()),
                ref_id_clean.into(),
                label.into(),
                applied.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        let mutation = OutboxMutation::from_event(DomainEvent::CartUpdated {
            shop_id: ctx.shop_id.clone(),
            cart_id: cart_id.clone(),
            customer_id: existing.cart.customer_id.clone(),
            version: existing.cart.version + 1,
        })?;
        CartRepository::commit_occ_batch(store, sink, ctx, vec![touch, ins, guard], mutation, cart_id, now_ms).await?;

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
