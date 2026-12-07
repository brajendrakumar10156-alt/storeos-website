//! Variant CRUD, option exclusion guards, and inventory item linking for `storeos-product`.

use crate::inputs::{CreateVariantInput, LinkVariantInventoryInput, UpdateVariantInput};
use crate::models::{ProductVariantDto, VariantInventoryLinkDto};
use crate::products_service::{opt_i64_val, opt_own_val, opt_str_val};
use crate::repository::{placeholders, ProductRepository, FILTER_CHUNK_LIMIT};
use crate::validators::{
    canonical_pair_order, normalize_opt_image_url, validate_mrp_opt, validate_positive_dim_opt,
    validate_purchase_step_bounds,
};
use crate::variant_matrix::load_exclusion_pairs;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, ProductId, ProductOptionValueId, RequestContext, ShopId, UlidId, VariantId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, dedup_typed_ids, guard_write,
    normalize_optional_clean, normalize_sku, require_non_empty, validate_country_iso2_opt,
    validate_hs_code_opt, OutboxMutation,
};

pub struct VariantsService;

impl VariantsService {
    pub async fn create_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateVariantInput,
        now_ms: i64,
    ) -> Result<ProductVariantDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "write")?;
        let parent = ProductRepository::find_product_by_id(store, ctx, &req.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: req.product_id.to_string(),
            })?;
        let title = require_non_empty(&req.title, "INVALID_VARIANT_TITLE", "Variant title", 200)?;
        let sku = req
            .sku
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(normalize_sku)
            .transpose()?;
        let barcode = normalize_optional_clean(req.barcode, "INVALID_BARCODE", "Barcode", 64)?;
        let ean = normalize_optional_clean(req.ean, "INVALID_EAN", "EAN", 32)?;
        let upc = normalize_optional_clean(req.upc, "INVALID_UPC", "UPC", 32)?;
        let (min_p, max_p, steps) =
            validate_purchase_step_bounds(req.min_purchase, req.max_purchase, req.purchase_steps)?;
        let mrp = validate_mrp_opt(req.mrp_minor)?;
        let hs_code = validate_hs_code_opt(req.hs_code)?;
        let country = validate_country_iso2_opt(req.origin_country)?;
        let thumb = normalize_opt_image_url(req.thumbnail, "INVALID_THUMBNAIL_URL")?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let seller_id = req.seller_id.or(parent.seller_id);

        let ov_ids = dedup_typed_ids(&req.option_value_ids);
        ensure_option_combo_not_excluded(store, &ctx.shop_id, &req.product_id, &ov_ids).await?;

        let vid = VariantId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO product_variants (id, shop_id, product_id, seller_id, title, sku, barcode, ean, upc, allow_backorder, manage_inventory, requires_lot_tracking, variant_rank, mrp_minor, min_purchase, max_purchase, purchase_steps, purchase_unit, reference_unit, weight_grams, length_mm, height_mm, width_mm, hs_code, origin_country, thumbnail, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&vid).into(),
                (&ctx.shop_id).into(),
                (&req.product_id).into(),
                opt_str_val(seller_id.as_ref().map(|s| s.as_str())),
                title.clone().into(),
                opt_own_val(sku),
                opt_own_val(barcode),
                opt_own_val(ean),
                opt_own_val(upc),
                i64::from(req.allow_backorder).into(),
                i64::from(req.manage_inventory).into(),
                i64::from(req.requires_lot_tracking).into(),
                req.variant_rank.into(),
                opt_i64_val(mrp),
                min_p.into(),
                opt_i64_val(max_p),
                steps.into(),
                opt_own_val(normalize_optional_clean(req.purchase_unit, "INVALID_UNIT", "Purchase unit", 32)?),
                opt_own_val(normalize_optional_clean(req.reference_unit, "INVALID_UNIT", "Reference unit", 32)?),
                opt_i64_val(validate_positive_dim_opt(req.weight_grams, "INVALID_WEIGHT", "Weight")?),
                opt_i64_val(validate_positive_dim_opt(req.length_mm, "INVALID_LENGTH", "Length")?),
                opt_i64_val(validate_positive_dim_opt(req.height_mm, "INVALID_HEIGHT", "Height")?),
                opt_i64_val(validate_positive_dim_opt(req.width_mm, "INVALID_WIDTH", "Width")?),
                opt_own_val(hs_code),
                opt_own_val(country),
                opt_own_val(thumb),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];
        for ov_id in &ov_ids {
            stmts.push(SqlStmt::new(
                "INSERT INTO product_variant_option_values (id, shop_id, variant_id, option_value_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)",
                vec![UlidId::new().as_str().into(), (&ctx.shop_id).into(), (&vid).into(), ov_id.into(), now_ms.into()],
            ));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product_variant.created",
                json!({ "variant_id": vid.as_str(), "product_id": req.product_id.as_str(), "title": title }),
            ),
            now_ms,
        )
        .await?;

        ProductRepository::find_variant_by_id(store, ctx, &vid, false)
            .await?
            .ok_or_else(|| EngineError::Permanent("Created variant not found".to_string()))
    }

    pub async fn update_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &VariantId,
        req: UpdateVariantInput,
        now_ms: i64,
    ) -> Result<ProductVariantDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "write")?;
        let existing = ProductRepository::find_variant_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_variant".to_string(),
                id: id.to_string(),
            })?;
        let expected = req.expected_version.unwrap_or(existing.version);
        if expected != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Variant version conflict: expected {expected}, actual {}",
                    existing.version
                ),
            });
        }
        let next_title = match req.title {
            Some(t) => require_non_empty(&t, "INVALID_VARIANT_TITLE", "Variant title", 200)?,
            None => existing.title.clone(),
        };
        let next_sku = match req.sku {
            Some(Some(s)) if !s.trim().is_empty() => Some(normalize_sku(&s)?),
            Some(_) => None,
            None => existing.sku.clone(),
        };
        let next_barcode = match req.barcode {
            Some(b) => normalize_optional_clean(b, "INVALID_BARCODE", "Barcode", 64)?,
            None => existing.barcode.clone(),
        };
        let next_mrp = match req.mrp_minor {
            Some(opt) => validate_mrp_opt(opt)?,
            None => existing.mrp_minor.map(|m| m.0),
        };
        let (min_p, max_p, steps) = validate_purchase_step_bounds(
            Some(req.min_purchase.unwrap_or(existing.min_purchase)),
            req.max_purchase.unwrap_or(existing.max_purchase),
            Some(req.purchase_steps.unwrap_or(existing.purchase_steps)),
        )?;
        let next_thumb = match req.thumbnail {
            Some(opt) => normalize_opt_image_url(opt, "INVALID_THUMBNAIL_URL")?,
            None => existing.thumbnail.clone(),
        };
        let (_, meta_json) = match req.metadata {
            Some(m) => clean_metadata_map(Some(m))?,
            None => clean_metadata_map(Some(existing.metadata.clone()))?,
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE product_variants SET title = ?, sku = ?, barcode = ?, allow_backorder = ?, manage_inventory = ?, requires_lot_tracking = ?, mrp_minor = ?, min_purchase = ?, max_purchase = ?, purchase_steps = ?, thumbnail = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    next_title.into(),
                    opt_own_val(next_sku),
                    opt_own_val(next_barcode),
                    i64::from(req.allow_backorder.unwrap_or(existing.allow_backorder)).into(),
                    i64::from(req.manage_inventory.unwrap_or(existing.manage_inventory)).into(),
                    i64::from(req.requires_lot_tracking.unwrap_or(existing.requires_lot_tracking)).into(),
                    opt_i64_val(next_mrp),
                    min_p.into(),
                    opt_i64_val(max_p),
                    steps.into(),
                    opt_own_val(next_thumb),
                    meta_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    id.into(),
                    expected.into(),
                ],
            )],
            OutboxMutation::named(
                "product_variant.updated",
                json!({ "variant_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res.first().map(|r| r.rows_affected).unwrap_or(0) == 0 {
            return Err(EngineError::Conflict {
                message: format!("Concurrent update conflicted on variant {id}"),
            });
        }
        ProductRepository::find_variant_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_variant".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn soft_delete_variant(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &VariantId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "delete")?;
        let existing = ProductRepository::find_variant_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_variant".to_string(),
                id: id.to_string(),
            })?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![
                SqlStmt::new("UPDATE product_variants SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
                SqlStmt::new("UPDATE product_variant_option_values SET deleted_at_ms = ? WHERE shop_id = ? AND variant_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
                SqlStmt::new("UPDATE variant_inventory_items SET deleted_at_ms = ? WHERE shop_id = ? AND variant_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            ],
            OutboxMutation::named(
                "product_variant.deleted",
                json!({ "variant_id": id.as_str(), "product_id": existing.product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn link_inventory_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: LinkVariantInventoryInput,
        now_ms: i64,
    ) -> Result<VariantInventoryLinkDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "write")?;
        let _ = ProductRepository::find_variant_by_id(store, ctx, &req.variant_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_variant".to_string(),
                id: req.variant_id.to_string(),
            })?;
        if req.required_quantity < 1 || req.required_quantity > 10_000 {
            return Err(EngineError::Validation {
                code: "INVALID_REQUIRED_QTY",
                message: "required_quantity must be 1..=10000".to_string(),
            });
        }
        let id = UlidId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO variant_inventory_items (id, shop_id, variant_id, inventory_item_id, required_quantity, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(shop_id, variant_id, inventory_item_id) WHERE deleted_at_ms IS NULL DO UPDATE SET required_quantity = excluded.required_quantity",
                vec![
                    id.as_str().into(),
                    (&ctx.shop_id).into(),
                    (&req.variant_id).into(),
                    (&req.inventory_item_id).into(),
                    req.required_quantity.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "variant_inventory.linked",
                json!({ "variant_id": req.variant_id.as_str(), "inventory_item_id": req.inventory_item_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(VariantInventoryLinkDto {
            id,
            variant_id: req.variant_id,
            inventory_item_id: req.inventory_item_id,
            required_quantity: req.required_quantity,
        })
    }
}

async fn ensure_option_combo_not_excluded(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    product_id: &ProductId,
    option_value_ids: &[ProductOptionValueId],
) -> Result<(), EngineError> {
    if option_value_ids.len() < 2 {
        return Ok(());
    }
    let excluded = load_exclusion_pairs(store, shop_id, product_id).await?;
    for (i, a) in option_value_ids.iter().enumerate() {
        for b in option_value_ids.iter().skip(i + 1) {
            let pair = canonical_pair_order(a.as_str(), b.as_str())?;
            if excluded.contains(&pair) {
                return Err(EngineError::Validation {
                    code: "EXCLUDED_OPTION_COMBINATION",
                    message: format!(
                        "Option values {} and {} are mutually excluded on product {product_id}",
                        pair.0, pair.1
                    ),
                });
            }
        }
    }
    for chunk in option_value_ids.chunks(FILTER_CHUNK_LIMIT) {
        let ph = placeholders(chunk.len());
        let mut params: Vec<SqlValue> = vec![shop_id.into(), product_id.into()];
        params.extend(chunk.iter().map(SqlValue::from));
        let res = store
            .query_all(
                &format!("SELECT ov.id FROM product_option_values ov INNER JOIN product_options po ON po.id = ov.option_id AND po.shop_id = ov.shop_id AND po.deleted_at_ms IS NULL WHERE ov.shop_id = ? AND po.product_id = ? AND ov.id IN ({ph}) AND ov.deleted_at_ms IS NULL"),
                params,
            )
            .await?;
        if res.rows.len() != chunk.len() {
            return Err(EngineError::Validation {
                code: "INVALID_OPTION_VALUE_FOR_PRODUCT",
                message: "One or more option_value_ids do not belong to the target product"
                    .to_string(),
            });
        }
    }
    Ok(())
}
