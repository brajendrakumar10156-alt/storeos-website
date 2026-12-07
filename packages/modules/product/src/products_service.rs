//! Core product creation, OCC update, and auto-redirect on slug change.

use crate::inputs::{CreateProductInput, UpdateProductInput};
use crate::models::{FulfillmentMode, ProductDto, ProductKind, ProductStatus};
use crate::pim_service::load_custom_schema_fields;
use crate::repository::ProductRepository;
use crate::validators::{
    normalize_opt_image_url, normalize_product_handle, normalize_release_window,
    validate_custom_fields_against_schema, validate_mrp_opt, validate_origin_and_importer,
    validate_positive_dim_opt,
};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, ProductId, RequestContext, UlidId, UrlRedirectId};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, dedup_typed_ids, guard_write,
    normalize_optional_clean, require_non_empty, sanitize_html_fragment, validate_hs_code_opt,
    OutboxMutation,
};

pub struct ProductsService;

impl ProductsService {
    pub async fn create_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let title = require_non_empty(&req.title, "INVALID_PRODUCT_TITLE", "Product title", 200)?;
        let handle = normalize_product_handle(req.handle, &title)?;
        let subtitle =
            normalize_optional_clean(req.subtitle, "INVALID_SUBTITLE", "Subtitle", 240)?;
        let (description_html, description_teaser) = match req.description_html {
            Some(raw) if !raw.trim().is_empty() => {
                let (clean, teaser) = sanitize_html_fragment(&raw, 65_536)?;
                (Some(clean), if teaser.is_empty() { None } else { Some(teaser) })
            }
            _ => (None, None),
        };
        let thumbnail = normalize_opt_image_url(req.thumbnail, "INVALID_THUMBNAIL_URL")?;
        let status = req.status.unwrap_or(ProductStatus::Draft);
        let kind = req.product_kind.unwrap_or(ProductKind::Goods);
        let fulfillment = req.fulfillment_mode.unwrap_or(FulfillmentMode::Physical);
        let mrp = validate_mrp_opt(req.mrp_minor)?;
        let hs_code = validate_hs_code_opt(req.hs_code)?;
        let (origin_country, manufacturer_info, packer_info, importer_info) =
            validate_origin_and_importer(
                req.origin_country,
                req.manufacturer_info,
                req.packer_info,
                req.importer_info,
                false,
            )?;
        let (release_at_ms, discontinue_at_ms) =
            normalize_release_window(req.release_at_ms, req.discontinue_at_ms)?;
        let net_qty = normalize_optional_clean(
            req.net_quantity_label,
            "INVALID_NET_QUANTITY",
            "Net quantity label",
            64,
        )?;
        let seo_title =
            normalize_optional_clean(req.seo_title, "INVALID_SEO_TITLE", "SEO title", 160)?;
        let seo_description = normalize_optional_clean(
            req.seo_description,
            "INVALID_SEO_DESC",
            "SEO description",
            320,
        )?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let schema = load_custom_schema_fields(store, &ctx.shop_id, "PRODUCT").await?;
        let (_, custom_json) = validate_custom_fields_against_schema(req.custom_fields, &schema)?;

        let id = ProductId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO products (id, shop_id, seller_id, title, subtitle, handle, description_html, description_teaser, is_giftcard, discountable, product_kind, fulfillment_mode, status, moderation_reason, thumbnail, type_id, main_category_id, canonical_product_id, mrp_minor, weight_grams, length_mm, height_mm, width_mm, hs_code, origin_country, manufacturer_info, packer_info, importer_info, net_quantity_label, shelf_life_days, guarantee_months, is_closeout, mark_as_topseller, restock_time_days, release_at_ms, discontinue_at_ms, seo_title, seo_description, custom_fields_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                opt_str_val(req.seller_id.as_ref().map(|s| s.as_str())),
                title.clone().into(),
                opt_own_val(subtitle),
                handle.clone().into(),
                opt_own_val(description_html),
                opt_own_val(description_teaser),
                i64::from(req.is_giftcard).into(),
                i64::from(req.discountable).into(),
                kind.as_str().into(),
                fulfillment.as_str().into(),
                status.as_str().into(),
                opt_own_val(thumbnail),
                opt_str_val(req.type_id.as_ref().map(|t| t.as_str())),
                opt_str_val(req.main_category_id.as_ref().map(|c| c.as_str())),
                opt_str_val(req.canonical_product_id.as_ref().map(|p| p.as_str())),
                opt_i64_val(mrp),
                opt_i64_val(validate_positive_dim_opt(req.weight_grams, "INVALID_WEIGHT", "Weight")?),
                opt_i64_val(validate_positive_dim_opt(req.length_mm, "INVALID_LENGTH", "Length")?),
                opt_i64_val(validate_positive_dim_opt(req.height_mm, "INVALID_HEIGHT", "Height")?),
                opt_i64_val(validate_positive_dim_opt(req.width_mm, "INVALID_WIDTH", "Width")?),
                opt_own_val(hs_code),
                opt_own_val(origin_country),
                opt_own_val(manufacturer_info),
                opt_own_val(packer_info),
                opt_own_val(importer_info),
                opt_own_val(net_qty),
                opt_i64_val(validate_positive_dim_opt(req.shelf_life_days, "INVALID_SHELF_LIFE", "Shelf life")?),
                opt_i64_val(validate_positive_dim_opt(req.guarantee_months, "INVALID_GUARANTEE", "Guarantee")?),
                i64::from(req.is_closeout).into(),
                i64::from(req.mark_as_topseller).into(),
                opt_i64_val(validate_positive_dim_opt(req.restock_time_days, "INVALID_RESTOCK_DAYS", "Restock days")?),
                opt_i64_val(release_at_ms),
                opt_i64_val(discontinue_at_ms),
                opt_own_val(seo_title),
                opt_own_val(seo_description),
                custom_json.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for (idx, cid) in dedup_typed_ids(&req.category_ids).into_iter().enumerate() {
            stmts.push(SqlStmt::new(
                "INSERT INTO product_category_products (id, shop_id, category_id, product_id, position, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![UlidId::new().as_str().into(), (&ctx.shop_id).into(), cid.as_str().into(), (&id).into(), (idx as i64).into(), now_ms.into()],
            ));
        }
        for (idx, cid) in dedup_typed_ids(&req.collection_ids).into_iter().enumerate() {
            stmts.push(SqlStmt::new(
                "INSERT INTO product_collection_products (id, shop_id, collection_id, product_id, position, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![UlidId::new().as_str().into(), (&ctx.shop_id).into(), cid.as_str().into(), (&id).into(), (idx as i64).into(), now_ms.into()],
            ));
        }
        for tid in dedup_typed_ids(&req.tag_ids) {
            stmts.push(SqlStmt::new(
                "INSERT INTO product_tag_products (id, shop_id, tag_id, product_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)",
                vec![UlidId::new().as_str().into(), (&ctx.shop_id).into(), tid.as_str().into(), (&id).into(), now_ms.into()],
            ));
        }

        let outbox = if status == ProductStatus::Active {
            OutboxMutation::named(
                "product.published",
                json!({ "product_id": id.as_str(), "handle": handle, "title": title, "status": status.as_str() }),
            )
            .with_event(DomainEvent::ProductPublished {
                shop_id: ctx.shop_id.clone(),
                product_id: id.clone(),
                title,
            })
        } else {
            OutboxMutation::named(
                "product.created",
                json!({ "product_id": id.as_str(), "handle": handle, "status": status.as_str() }),
            )
        };
        commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
        ProductRepository::find_product_by_id(store, ctx, &id, false)
            .await?
            .ok_or_else(|| EngineError::Permanent("Created product not found".to_string()))
    }

    pub async fn update_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        req: UpdateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let existing = ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })?;
        let expected_version = req.expected_version.unwrap_or(existing.version);
        if expected_version != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Product version conflict: expected {expected_version}, actual {}",
                    existing.version
                ),
            });
        }
        let next_title = match req.title {
            Some(t) => require_non_empty(&t, "INVALID_PRODUCT_TITLE", "Product title", 200)?,
            None => existing.title.clone(),
        };
        let next_handle = match req.handle {
            Some(h) => normalize_product_handle(Some(h), &next_title)?,
            None => existing.handle.clone(),
        };
        let next_subtitle = match req.subtitle {
            Some(opt) => normalize_optional_clean(opt, "INVALID_SUBTITLE", "Subtitle", 240)?,
            None => existing.subtitle.clone(),
        };
        let next_type_id = req.type_id.unwrap_or_else(|| existing.type_id.clone());
        let next_main_category_id = req
            .main_category_id
            .unwrap_or_else(|| existing.main_category_id.clone());
        let (next_html, next_teaser) = match req.description_html {
            Some(Some(raw)) if !raw.trim().is_empty() => {
                let (c, t) = sanitize_html_fragment(&raw, 65_536)?;
                (Some(c), if t.is_empty() { None } else { Some(t) })
            }
            Some(_) => (None, None),
            None => (existing.description_html.clone(), existing.description_teaser.clone()),
        };
        let next_thumb = match req.thumbnail {
            Some(opt) => normalize_opt_image_url(opt, "INVALID_THUMBNAIL_URL")?,
            None => existing.thumbnail.clone(),
        };
        let next_mrp = match req.mrp_minor {
            Some(opt) => validate_mrp_opt(opt)?,
            None => existing.mrp_minor.map(|p| p.0),
        };
        let next_hs_code = match req.hs_code {
            Some(opt) => validate_hs_code_opt(opt)?,
            None => existing.hs_code.clone(),
        };
        let (country, mfg, packer, importer) = validate_origin_and_importer(
            req.origin_country.unwrap_or_else(|| existing.origin_country.clone()),
            req.manufacturer_info.unwrap_or_else(|| existing.manufacturer_info.clone()),
            req.packer_info.unwrap_or_else(|| existing.packer_info.clone()),
            req.importer_info.unwrap_or_else(|| existing.importer_info.clone()),
            false,
        )?;
        let next_net_qty = match req.net_quantity_label {
            Some(opt) => normalize_optional_clean(
                opt,
                "INVALID_NET_QUANTITY",
                "Net quantity label",
                64,
            )?,
            None => existing.net_quantity_label.clone(),
        };
        let next_restock_days = match req.restock_time_days {
            Some(opt) => {
                validate_positive_dim_opt(opt, "INVALID_RESTOCK_DAYS", "Restock days")?
            }
            None => existing.restock_time_days,
        };
        let (release_at_ms, discontinue_at_ms) = normalize_release_window(
            req.release_at_ms.unwrap_or(existing.release_at_ms),
            req.discontinue_at_ms.unwrap_or(existing.discontinue_at_ms),
        )?;
        let next_seo_title = match req.seo_title {
            Some(opt) => {
                normalize_optional_clean(opt, "INVALID_SEO_TITLE", "SEO title", 160)?
            }
            None => existing.seo_title.clone(),
        };
        let next_seo_description = match req.seo_description {
            Some(opt) => {
                normalize_optional_clean(opt, "INVALID_SEO_DESC", "SEO description", 320)?
            }
            None => existing.seo_description.clone(),
        };
        let (_, meta_json) = match req.metadata {
            Some(m) => clean_metadata_map(Some(m))?,
            None => clean_metadata_map(Some(existing.metadata.clone()))?,
        };
        let custom_json = match req.custom_fields {
            Some(cf) => {
                let schema = load_custom_schema_fields(store, &ctx.shop_id, "PRODUCT").await?;
                validate_custom_fields_against_schema(Some(cf), &schema)?.1
            }
            None => serde_json::to_string(&existing.custom_fields)
                .map_err(|e| EngineError::Permanent(e.to_string()))?,
        };

        let mut stmts = vec![SqlStmt::new(
            "UPDATE products SET title = ?, subtitle = ?, handle = ?, description_html = ?, description_teaser = ?, discountable = ?, thumbnail = ?, type_id = ?, main_category_id = ?, mrp_minor = ?, hs_code = ?, origin_country = ?, manufacturer_info = ?, packer_info = ?, importer_info = ?, net_quantity_label = ?, is_closeout = ?, mark_as_topseller = ?, restock_time_days = ?, release_at_ms = ?, discontinue_at_ms = ?, seo_title = ?, seo_description = ?, custom_fields_json = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_title.into(),
                opt_own_val(next_subtitle),
                next_handle.clone().into(),
                opt_own_val(next_html),
                opt_own_val(next_teaser),
                i64::from(req.discountable.unwrap_or(existing.discountable)).into(),
                opt_own_val(next_thumb),
                opt_str_val(next_type_id.as_ref().map(|t| t.as_str())),
                opt_str_val(next_main_category_id.as_ref().map(|c| c.as_str())),
                opt_i64_val(next_mrp),
                opt_own_val(next_hs_code),
                opt_own_val(country),
                opt_own_val(mfg),
                opt_own_val(packer),
                opt_own_val(importer),
                opt_own_val(next_net_qty),
                i64::from(req.is_closeout.unwrap_or(existing.is_closeout)).into(),
                i64::from(req.mark_as_topseller.unwrap_or(existing.mark_as_topseller)).into(),
                opt_i64_val(next_restock_days),
                opt_i64_val(release_at_ms),
                opt_i64_val(discontinue_at_ms),
                opt_own_val(next_seo_title),
                opt_own_val(next_seo_description),
                custom_json.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                id.into(),
                expected_version.into(),
            ],
        )];
        if next_handle != existing.handle {
            stmts.push(SqlStmt::new(
                "INSERT INTO url_redirects (id, shop_id, from_path, to_path, status_code, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, 301, ?, NULL) ON CONFLICT(shop_id, LOWER(from_path)) WHERE deleted_at_ms IS NULL DO UPDATE SET to_path = excluded.to_path, status_code = 301",
                vec![
                    UrlRedirectId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    format!("/products/{}", existing.handle).into(),
                    format!("/products/{next_handle}").into(),
                    now_ms.into(),
                ],
            ));
        }

        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product.updated",
                json!({ "product_id": id.as_str(), "handle": next_handle }),
            ),
            now_ms,
        )
        .await?;
        if results.first().map(|r| r.rows_affected).unwrap_or(0) == 0 {
            return Err(EngineError::Conflict {
                message: format!("Concurrent update conflicted on product {id}"),
            });
        }
        ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })
    }
}

pub fn opt_str_val(s: Option<&str>) -> SqlValue {
    match s {
        Some(v) => SqlValue::Text(v.to_string()),
        None => SqlValue::Null,
    }
}

pub fn opt_own_val(s: Option<String>) -> SqlValue {
    match s {
        Some(v) => SqlValue::Text(v),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_val(n: Option<i64>) -> SqlValue {
    match n {
        Some(v) => SqlValue::Int(v),
        None => SqlValue::Null,
    }
}
