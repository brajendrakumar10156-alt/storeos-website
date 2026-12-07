//! Context shipping eligibility, multi-seller coverage, warehouse splitting, boxing & rate quoting.

use crate::engine_cod_rto::{rank_carrier_quotes, RankCarrierQuotesInput};
use crate::engine_packaging::{
    calculate_shipping_option_rate, compute_volumetric_grams, plan_parcels,
};
use crate::engine_rules::{is_context_valid, matches_geo_zones};
use crate::engine_splitter::{plan_fulfillment_groups, validate_seller_shipping_coverage};
use crate::models::ShippingPriceType;
use crate::models_logistics::{
    PackableLineInput, ShippingOptionQuoteDto, ShippingQuoteRequest, ShippingQuoteResponse,
};
use crate::provider_traits::ProviderCalculationInput;
use crate::providers_builtin::resolve_fulfillment_provider;
use crate::repository::FulfillmentCatalogRepository;
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::extensions::hooks::ExtensionRegistry;
use storeos_kernel::types::{EngineError, Paise, RequestContext};
use storeos_mod_common::guard_read;
use storeos_stock_location::pincode::lookup_india_pincode;

pub struct FulfillmentQuotingService;

impl FulfillmentQuotingService {
    pub async fn quote_shipping_for_cart(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        req: &ShippingQuoteRequest,
        extensions: Option<&ExtensionRegistry>,
    ) -> Result<ShippingQuoteResponse, EngineError> {
        if storeos_mod_common::is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_shipping", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "shipping_option", "read")?;
        }

        let pin_info = if req.delivery_address.country_code.eq_ignore_ascii_case("IN")
            && let Some(ref pin) = req.delivery_address.postal_code
            && !pin.trim().is_empty()
        {
            let info = lookup_india_pincode(pin, &req.cod_blocked_pins)?;
            if req.is_cod_order && !info.cod_allowed {
                return Err(EngineError::Validation {
                    code: "COD_NOT_ALLOWED_AT_PINCODE",
                    message: format!("Cash on Delivery blocked at pincode {}", info.pincode),
                });
            }
            Some(info)
        } else {
            None
        };

        let all_options =
            FulfillmentCatalogRepository::list_shipping_options(store, &ctx.shop_id, req.include_admin_only)
                .await?;
        let mut eligible = Vec::new();
        let mut zone_cache = BTreeMap::new();
        for opt in &all_options {
            let sid_str = opt.service_zone_id.as_str().to_string();
            let geo_zones = if let Some(cached) = zone_cache.get(&sid_str) {
                cached
            } else {
                let loaded = FulfillmentCatalogRepository::list_geo_zones(
                    store,
                    &ctx.shop_id,
                    &opt.service_zone_id,
                )
                .await?;
                zone_cache.insert(sid_str.clone(), loaded);
                zone_cache
                    .get(&sid_str)
                    .ok_or_else(|| EngineError::Permanent("zone cache miss".into()))?
            };
            if !matches_geo_zones(geo_zones, &req.delivery_address) {
                continue;
            }
            if !opt.rules.is_empty() && !is_context_valid(&req.eval_context, &opt.rules) {
                continue;
            }
            eligible.push(opt);
        }

        validate_seller_shipping_coverage(&req.lines, &eligible)?;

        let pkg_types = FulfillmentCatalogRepository::list_package_types(store, &ctx.shop_id).await?;
        let default_pkg = pkg_types.first();
        let default_div = eligible.first().map_or(5_000, |o| o.volumetric_divisor);

        let pack_lines: Vec<PackableLineInput> = req
            .lines
            .iter()
            .filter(|l| l.requires_shipping)
            .map(|l| PackableLineInput {
                line_id: l.line_id.clone(),
                sku: l.sku.clone(),
                quantity: l.quantity.max(1),
                unit_weight_grams: l.unit_weight_grams,
                length_mm: l.length_mm,
                width_mm: l.width_mm,
                height_mm: l.height_mm,
            })
            .collect();

        let parcels = if pack_lines.is_empty() {
            Vec::new()
        } else {
            plan_parcels(&pack_lines, default_pkg, default_div, 500_000, None)?
        };
        let total_net_grams: i64 = parcels.iter().map(|p| p.net_weight_grams).sum();
        let total_vol_grams: i64 = parcels.iter().map(|p| p.volumetric_grams).sum();
        let _total_chargeable: i64 = parcels.iter().map(|p| p.chargeable_grams).sum();
        let total_vol_cm3: i64 = parcels
            .iter()
            .map(|p| (p.length_mm / 10) * (p.width_mm / 10) * (p.height_mm / 10))
            .sum();
        let total_items: i64 = req
            .lines
            .iter()
            .filter(|l| l.requires_shipping)
            .map(|l| l.quantity)
            .sum();
        let order_subtotal = Paise(
            req.lines
                .iter()
                .map(|l| l.line_total_minor.0)
                .fold(0i64, i64::saturating_add),
        );

        let groups =
            plan_fulfillment_groups(&req.lines, &req.location_inventories, default_div)?;

        let mut quoted_options = Vec::new();
        for opt in eligible {
            let opt_vol = if opt.volumetric_divisor == default_div {
                total_vol_grams
            } else {
                let mut sum_v = 0i64;
                for l in req.lines.iter().filter(|l| l.requires_shipping) {
                    let v = compute_volumetric_grams(
                        l.length_mm,
                        l.width_mm,
                        l.height_mm,
                        opt.volumetric_divisor,
                    )?;
                    sum_v = sum_v.saturating_add(v.saturating_mul(l.quantity));
                }
                sum_v
            };
            let opt_chargeable = total_net_grams.max(opt_vol);

            let rate_res = match opt.price_type {
                ShippingPriceType::Calculated => {
                    let prov = resolve_fulfillment_provider(&opt.provider_id)?;
                    let price = prov
                        .calculate_price(&ProviderCalculationInput {
                            option_data: opt.data.clone(),
                            context: req.eval_context.clone(),
                            chargeable_grams: opt_chargeable,
                            value_of_goods_minor: order_subtotal,
                            destination_pincode: req.delivery_address.postal_code.clone(),
                        })
                        .await?;
                    Ok((price, price))
                }
                ShippingPriceType::Flat | ShippingPriceType::MatrixSlab => {
                    calculate_shipping_option_rate(
                        opt,
                        order_subtotal,
                        total_net_grams,
                        opt_vol,
                        opt_chargeable,
                        total_vol_cm3,
                        total_items,
                    )
                }
            };

            if let Ok((buyer_price, raw_cost)) = rate_res {
                quoted_options.push(ShippingOptionQuoteDto {
                    shipping_option_id: opt.id.clone(),
                    name: opt.name.clone(),
                    provider_id: opt.provider_id.clone(),
                    calculated_price: buyer_price,
                    raw_carrier_cost: raw_cost,
                    chargeable_grams: opt_chargeable,
                    estimated_min_days: opt.estimated_min_days,
                    estimated_max_days: opt.estimated_max_days,
                    recommended: false,
                });
            }
        }
        quoted_options.sort_by_key(|o| (o.calculated_price.0, o.estimated_min_days));
        if let Some(first) = quoted_options.first_mut() {
            first.recommended = true;
        }

        let courier_quotes = if req.carrier_candidates.is_empty() {
            Vec::new()
        } else {
            rank_carrier_quotes(
                ctx,
                RankCarrierQuotesInput {
                    destination_pincode: req.delivery_address.postal_code.as_deref(),
                    cod_blocked_pins: &req.cod_blocked_pins,
                    is_cod_order: req.is_cod_order,
                    strategy: req.ranking_strategy,
                    candidates: &req.carrier_candidates,
                    cart_snapshot: None,
                    extensions,
                },
            )?
        };

        Ok(ShippingQuoteResponse {
            destination_pincode_info: pin_info,
            groups,
            options: quoted_options,
            courier_quotes,
        })
    }
}
