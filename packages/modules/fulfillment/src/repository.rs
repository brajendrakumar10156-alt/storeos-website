//! Repository queries for FulfillmentSets, ServiceZones, GeoZones, Profiles, Options,
//! Rules, PriceSlabs, PackageTypes & CarrierConfigs (`storeos-fulfillment`).

use crate::decoders::{
    decode_fulfillment_set_row, decode_geo_zone_row, decode_provider_row,
    decode_service_zone_row, decode_shipping_option_row, decode_shipping_option_rule_row,
    decode_shipping_option_type_row, decode_shipping_price_slab_row, decode_shipping_profile_row,
};
use crate::decoders_ops::{decode_carrier_config_summary, decode_package_type_row};
use crate::models::{
    FulfillmentProviderDto, FulfillmentSetDto, GeoZoneDto, ServiceZoneDto, ShippingOptionDto,
    ShippingOptionRuleDto, ShippingOptionTypeDto, ShippingPriceSlabDto, ShippingProfileDto,
};
use crate::models_logistics::{CarrierConfigSummaryDto, PackageTypeDto};
use std::collections::BTreeMap;
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{
    EngineError, FulfillmentSetId, PackageTypeId, ServiceZoneId, ShippingOptionId,
    ShippingOptionTypeId, ShippingProfileId, ShopId,
};
use storeos_mod_common::row_opt_str;

pub struct FulfillmentCatalogRepository;

impl FulfillmentCatalogRepository {
    pub async fn list_providers(store: &dyn SqlStore) -> Result<Vec<FulfillmentProviderDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, is_enabled, capabilities_json FROM fulfillment_providers ORDER BY id ASC LIMIT 100",
                vec![],
            )
            .await?;
        res.rows.iter().map(decode_provider_row).collect()
    }

    pub async fn find_fulfillment_set(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &FulfillmentSetId,
    ) -> Result<Option<FulfillmentSetDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, seller_id, name, set_type, metadata_json, version, created_at_ms, updated_at_ms
                 FROM fulfillment_sets WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let szs = Self::list_service_zones_by_set(store, shop_id, id).await?;
        Ok(Some(decode_fulfillment_set_row(&r, szs)?))
    }

    pub async fn list_service_zones_by_set(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        set_id: &FulfillmentSetId,
    ) -> Result<Vec<ServiceZoneDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, seller_id, fulfillment_set_id, name, metadata_json, version, created_at_ms, updated_at_ms
                 FROM service_zones WHERE shop_id = ? AND fulfillment_set_id = ? AND deleted_at_ms IS NULL ORDER BY name ASC LIMIT 200",
                vec![shop_id.into(), set_id.into()],
            )
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            let sid: ServiceZoneId = storeos_mod_common::row_typed_id(r, "id")?;
            let gzs = Self::list_geo_zones(store, shop_id, &sid).await?;
            out.push(decode_service_zone_row(r, gzs)?);
        }
        Ok(out)
    }

    pub async fn find_service_zone(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ServiceZoneId,
    ) -> Result<Option<ServiceZoneDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, seller_id, fulfillment_set_id, name, metadata_json, version, created_at_ms, updated_at_ms
                 FROM service_zones WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let gzs = Self::list_geo_zones(store, shop_id, id).await?;
        Ok(Some(decode_service_zone_row(&r, gzs)?))
    }

    pub async fn list_geo_zones(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        service_zone_id: &ServiceZoneId,
    ) -> Result<Vec<GeoZoneDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, service_zone_id, zone_type, is_excluded, country_code, province_code, city, postal_expression, postal_range_start, postal_range_end, metadata_json
                 FROM geo_zones WHERE shop_id = ? AND service_zone_id = ? AND deleted_at_ms IS NULL ORDER BY is_excluded DESC, id ASC LIMIT 500",
                vec![shop_id.into(), service_zone_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_geo_zone_row).collect()
    }

    pub async fn find_shipping_profile(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ShippingProfileId,
    ) -> Result<Option<ShippingProfileDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, seller_id, name, profile_type, metadata_json, version, created_at_ms, updated_at_ms
                 FROM shipping_profiles WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(decode_shipping_profile_row).transpose()
    }

    pub async fn count_options_by_profile(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        profile_id: &ShippingProfileId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM shipping_options WHERE shop_id = ? AND shipping_profile_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), profile_id.into()],
            )
            .await?;
        Ok(row
            .and_then(|m| storeos_mod_common::row_i64(&m, "cnt").ok())
            .unwrap_or(0))
    }

    pub async fn find_shipping_option_type(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ShippingOptionTypeId,
    ) -> Result<Option<ShippingOptionTypeDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, label, description, code FROM shipping_option_types
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(decode_shipping_option_type_row).transpose()
    }

    pub async fn list_rules_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<BTreeMap<String, Vec<ShippingOptionRuleDto>>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, shipping_option_id, attribute, operator, value_json
                 FROM shipping_option_rules WHERE shop_id = ? AND deleted_at_ms IS NULL LIMIT 1000",
                vec![shop_id.into()],
            )
            .await?;
        let mut by_opt: BTreeMap<String, Vec<ShippingOptionRuleDto>> = BTreeMap::new();
        for r in &res.rows {
            let rule = decode_shipping_option_rule_row(r)?;
            by_opt
                .entry(rule.shipping_option_id.as_str().to_string())
                .or_default()
                .push(rule);
        }
        Ok(by_opt)
    }

    pub async fn list_slabs_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<BTreeMap<String, Vec<ShippingPriceSlabDto>>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, shipping_option_id, calc_basis, from_value_minor, to_value_minor, base_price_minor, per_unit_price_minor, unit_step_minor, margin_bps, fixed_margin_minor, sort_order
                 FROM shipping_price_slabs WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY sort_order ASC, from_value_minor ASC LIMIT 1000",
                vec![shop_id.into()],
            )
            .await?;
        let mut by_opt: BTreeMap<String, Vec<ShippingPriceSlabDto>> = BTreeMap::new();
        for r in &res.rows {
            let slab = decode_shipping_price_slab_row(r)?;
            by_opt
                .entry(slab.shipping_option_id.as_str().to_string())
                .or_default()
                .push(slab);
        }
        Ok(by_opt)
    }

    pub async fn find_shipping_option(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ShippingOptionId,
    ) -> Result<Option<ShippingOptionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, seller_id, service_zone_id, shipping_profile_id, shipping_option_type_id, provider_id, name, price_type, flat_amount_minor, currency_code, is_return, is_admin_only, is_tax_inclusive, is_locked_contract, override_cost_minor, volumetric_divisor, free_over_minor, min_weight_grams, max_weight_grams, min_order_total_minor, max_order_total_minor, estimated_min_days, estimated_max_days, data_json, metadata_json, version, created_at_ms, updated_at_ms
                 FROM shipping_options WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let rules_res = store
            .query_all(
                "SELECT id, shop_id, shipping_option_id, attribute, operator, value_json FROM shipping_option_rules WHERE shop_id = ? AND shipping_option_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let slabs_res = store
            .query_all(
                "SELECT id, shop_id, shipping_option_id, calc_basis, from_value_minor, to_value_minor, base_price_minor, per_unit_price_minor, unit_step_minor, margin_bps, fixed_margin_minor, sort_order FROM shipping_price_slabs WHERE shop_id = ? AND shipping_option_id = ? AND deleted_at_ms IS NULL ORDER BY sort_order ASC",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        let mut rules = Vec::with_capacity(rules_res.rows.len());
        for rr in &rules_res.rows {
            rules.push(decode_shipping_option_rule_row(rr)?);
        }
        let mut slabs = Vec::with_capacity(slabs_res.rows.len());
        for sr in &slabs_res.rows {
            slabs.push(decode_shipping_price_slab_row(sr)?);
        }
        Ok(Some(decode_shipping_option_row(&r, rules, slabs)?))
    }

    pub async fn list_shipping_options(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        include_admin_only: bool,
    ) -> Result<Vec<ShippingOptionDto>, EngineError> {
        let mut sql = "SELECT id, shop_id, seller_id, service_zone_id, shipping_profile_id, shipping_option_type_id, provider_id, name, price_type, flat_amount_minor, currency_code, is_return, is_admin_only, is_tax_inclusive, is_locked_contract, override_cost_minor, volumetric_divisor, free_over_minor, min_weight_grams, max_weight_grams, min_order_total_minor, max_order_total_minor, estimated_min_days, estimated_max_days, data_json, metadata_json, version, created_at_ms, updated_at_ms FROM shipping_options WHERE shop_id = ? AND deleted_at_ms IS NULL".to_string();
        if !include_admin_only {
            sql.push_str(" AND is_admin_only = 0");
        }
        sql.push_str(" ORDER BY estimated_min_days ASC, flat_amount_minor ASC LIMIT 200");
        let res = store.query_all(&sql, vec![shop_id.into()]).await?;
        let mut rules_map = Self::list_rules_for_shop(store, shop_id).await?;
        let mut slabs_map = Self::list_slabs_for_shop(store, shop_id).await?;

        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            let oid = storeos_mod_common::row_str(r, "id")?;
            let rules = rules_map.remove(&oid).unwrap_or_default();
            let slabs = slabs_map.remove(&oid).unwrap_or_default();
            out.push(decode_shipping_option_row(r, rules, slabs)?);
        }
        Ok(out)
    }

    pub async fn list_package_types(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PackageTypeDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, name, code, length_mm, width_mm, height_mm, tare_weight_grams, max_weight_grams, max_l_plus_girth_mm, is_reusable, shipper_package_code, is_default, version
                 FROM package_types WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY is_default DESC, code ASC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_package_type_row).collect()
    }

    pub async fn find_package_type(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PackageTypeId,
    ) -> Result<Option<PackageTypeDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, name, code, length_mm, width_mm, height_mm, tare_weight_grams, max_weight_grams, max_l_plus_girth_mm, is_reusable, shipper_package_code, is_default, version
                 FROM package_types WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(decode_package_type_row).transpose()
    }

    pub async fn list_carrier_config_summaries(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<CarrierConfigSummaryDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, seller_id, mode, provider_id, partner_sub_account_id,
                 (sealed_credentials IS NOT NULL AND sealed_credentials != '') AS has_credentials,
                 (sealed_webhook_secret IS NOT NULL AND sealed_webhook_secret != '') AS has_webhook_secret,
                 endpoint_url, is_active, priority_rank, default_volumetric_divisor, version
                 FROM carrier_configs WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY priority_rank ASC, id ASC LIMIT 50",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_carrier_config_summary).collect()
    }

    pub(crate) async fn find_sealed_carrier_secrets(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider_id: &str,
    ) -> Result<Option<(String, Option<String>, Option<String>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, sealed_credentials, sealed_webhook_secret FROM carrier_configs
                 WHERE shop_id = ? AND provider_id = ? AND is_active = 1 AND deleted_at_ms IS NULL
                 ORDER BY priority_rank ASC LIMIT 1",
                vec![shop_id.into(), SqlValue::Text(provider_id.to_string())],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let id = storeos_mod_common::row_str(&r, "id")?;
        Ok(Some((
            id,
            row_opt_str(&r, "sealed_credentials"),
            row_opt_str(&r, "sealed_webhook_secret"),
        )))
    }
}
