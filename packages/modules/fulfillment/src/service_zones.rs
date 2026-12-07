//! Zone, Profile, ShippingOption, Rule, Slab & PackageType CRUD service (`storeos-fulfillment`).

use crate::models::{
    FulfillmentSetDto, ServiceZoneDto, ShippingOptionTypeDto, ShippingProfileDto,
};
use crate::models_inputs::{
    CreateFulfillmentSetInput, CreateServiceZoneInput, CreateShippingOptionTypeInput,
    CreateShippingProfileInput, UpsertGeoZoneInput,
};
use crate::providers_builtin::resolve_fulfillment_provider;
use crate::repository::FulfillmentCatalogRepository;
use crate::validators::{
    normalize_opt_province, validate_country_iso2, validate_json_metadata, validate_provider_id,
};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, FulfillmentSetId, GeoZoneId, RequestContext, ServiceZoneId,
    ShippingOptionTypeId, ShippingProfileId,
};
use storeos_mod_common::{guard_write, normalize_optional_clean, require_non_empty};

pub struct FulfillmentZoneService;

impl FulfillmentZoneService {
    pub async fn register_provider(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        provider_id: &str,
        is_enabled: bool,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment_set", "create")?;
        let clean = validate_provider_id(provider_id)?;
        let _ = resolve_fulfillment_provider(&clean)?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO fulfillment_providers (id, is_enabled, capabilities_json, created_at_ms, updated_at_ms)
                 VALUES (?, ?, '{}', ?, ?)
                 ON CONFLICT(id) DO UPDATE SET is_enabled = excluded.is_enabled, updated_at_ms = excluded.updated_at_ms",
                vec![
                    clean.as_str().into(),
                    SqlValue::Bool(is_enabled),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(clean)
    }

    pub async fn create_fulfillment_set(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateFulfillmentSetInput,
        now_ms: i64,
    ) -> Result<FulfillmentSetDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "fulfillment_set", "create")?;
        let name = require_non_empty(&input.name, "INVALID_SET_NAME", "FulfillmentSet name", 96)?;
        validate_json_metadata(&input.metadata)?;
        let meta_s = serde_json::to_string(&input.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let id = FulfillmentSetId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO fulfillment_sets (id, shop_id, seller_id, name, set_type, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    input.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    name.into(),
                    input.set_type.to_string().into(),
                    meta_s.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        FulfillmentCatalogRepository::find_fulfillment_set(store, &ctx.shop_id, &id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "fulfillment_set".into(),
                id: id.to_string(),
            })
    }

    pub async fn create_service_zone(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateServiceZoneInput,
        now_ms: i64,
    ) -> Result<ServiceZoneDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "service_zone", "create")?;
        let set = FulfillmentCatalogRepository::find_fulfillment_set(
            store,
            &ctx.shop_id,
            &input.fulfillment_set_id,
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "fulfillment_set".into(),
            id: input.fulfillment_set_id.to_string(),
        })?;
        if let (Some(set_seller), Some(req_seller)) = (&set.seller_id, &input.seller_id)
            && set_seller != req_seller
        {
            return Err(EngineError::Forbidden {
                resource: "service_zone".into(),
                operation: "seller_scope_mismatch".into(),
            });
        }
        let name = require_non_empty(&input.name, "INVALID_ZONE_NAME", "ServiceZone name", 96)?;
        validate_json_metadata(&input.metadata)?;
        let meta_s = serde_json::to_string(&input.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let zone_id = ServiceZoneId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO service_zones (id, shop_id, seller_id, fulfillment_set_id, name, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&zone_id).into(),
                (&ctx.shop_id).into(),
                input.seller_id.or(set.seller_id).as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                (&input.fulfillment_set_id).into(),
                name.into(),
                meta_s.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];
        for gz in input.geo_zones {
            stmts.push(build_geo_zone_insert(ctx, &zone_id, gz, now_ms)?);
        }
        store.exec_batch_atomic(stmts).await?;
        FulfillmentCatalogRepository::find_service_zone(store, &ctx.shop_id, &zone_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "service_zone".into(),
                id: zone_id.to_string(),
            })
    }

    pub async fn create_shipping_profile(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateShippingProfileInput,
        now_ms: i64,
    ) -> Result<ShippingProfileDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "shipping_profile", "create")?;
        let name = require_non_empty(&input.name, "INVALID_PROFILE_NAME", "ShippingProfile", 96)?;
        validate_json_metadata(&input.metadata)?;
        let meta_s = serde_json::to_string(&input.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let id = ShippingProfileId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO shipping_profiles (id, shop_id, seller_id, name, profile_type, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    input.seller_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    name.into(),
                    input.profile_type.to_string().into(),
                    meta_s.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        FulfillmentCatalogRepository::find_shipping_profile(store, &ctx.shop_id, &id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "shipping_profile".into(),
                id: id.to_string(),
            })
    }

    /// Safe delete guard: blocks deleting any ShippingProfile still attached to options.
    pub async fn delete_shipping_profile(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        profile_id: &ShippingProfileId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "shipping_profile", "delete")?;
        let cnt = FulfillmentCatalogRepository::count_options_by_profile(store, &ctx.shop_id, profile_id).await?;
        if cnt > 0 {
            return Err(EngineError::Validation {
                code: "SHIPPING_PROFILE_IN_USE",
                message: "Cannot delete ShippingProfile with active associated ShippingOptions".to_string(),
            });
        }
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE shipping_profiles SET deleted_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), profile_id.into()],
            )])
            .await?;
        Ok(())
    }

    pub async fn create_shipping_option_type(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CreateShippingOptionTypeInput,
        now_ms: i64,
    ) -> Result<ShippingOptionTypeDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "shipping_option_type", "create")?;
        let label = require_non_empty(&input.label, "INVALID_TYPE_LABEL", "Type label", 64)?;
        let code = require_non_empty(&input.code, "INVALID_TYPE_CODE", "Type code", 32)?;
        let desc = normalize_optional_clean(input.description, "INVALID_DESC", "Description", 256)?;
        let id = ShippingOptionTypeId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO shipping_option_types (id, shop_id, label, description, code, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    label.into(),
                    desc.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    code.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        FulfillmentCatalogRepository::find_shipping_option_type(store, &ctx.shop_id, &id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "shipping_option_type".into(),
                id: id.to_string(),
            })
    }
}

fn build_geo_zone_insert(
    ctx: &RequestContext,
    service_zone_id: &ServiceZoneId,
    gz: UpsertGeoZoneInput,
    now_ms: i64,
) -> Result<SqlStmt, EngineError> {
    let country = validate_country_iso2(&gz.country_code)?;
    let prov = normalize_opt_province(&country, gz.province_code.as_deref())?;
    let city = normalize_optional_clean(gz.city, "INVALID_CITY", "City", 64)?;
    validate_json_metadata(&gz.metadata)?;
    let meta_s = serde_json::to_string(&gz.metadata).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let gid = GeoZoneId::new();
    Ok(SqlStmt::new(
        "INSERT INTO geo_zones (id, shop_id, service_zone_id, zone_type, is_excluded, country_code, province_code, city, postal_expression, postal_range_start, postal_range_end, metadata_json, created_at_ms, updated_at_ms, deleted_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            (&gid).into(),
            (&ctx.shop_id).into(),
            service_zone_id.into(),
            gz.zone_type.to_string().into(),
            SqlValue::Bool(gz.is_excluded),
            country.into(),
            prov.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            city.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            gz.postal_expression.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            gz.postal_range_start.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            gz.postal_range_end.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
            meta_s.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    ))
}
