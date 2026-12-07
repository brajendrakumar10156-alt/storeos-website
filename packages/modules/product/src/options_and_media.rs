//! Product options (exclusivity + creation modes), option values, mutual exclusions,
//! gallery images, variant-image links, and WCAG-accessible color swatches.

use crate::decoders::{
    decode_image_row, decode_option_row, decode_option_value_row, decode_swatch_row,
};
use crate::inputs::{
    AddOptionExclusionInput, CreateImageInput, CreateOptionInput, CreateSwatchInput,
};
use crate::models::{
    ColorSwatchDto, OptionDisplayType, ProductImageDto, ProductOptionDto, VariantCreationMode,
};
use crate::products_service::opt_own_val;
use crate::repository::ProductRepository;
use crate::validators::{canonical_pair_order, normalize_opt_image_url};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    ColorSwatchId, EngineError, ProductImageId, ProductOptionId, ProductOptionValueId,
    RequestContext, ShopId, UlidId, VariantId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, guard_write, normalize_optional_clean,
    recommend_wcag_ink_for_hex, require_non_empty, sanitize_safe_image_url, sanitize_slug,
    validate_hex_color_opt, validate_non_negative_paise, OutboxMutation,
};

pub struct OptionsAndMediaService;

impl OptionsAndMediaService {
    pub async fn create_option(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateOptionInput,
        now_ms: i64,
    ) -> Result<ProductOptionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let _ = ProductRepository::find_product_by_id(store, ctx, &req.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: req.product_id.to_string(),
            })?;
        let title = require_non_empty(&req.title, "INVALID_OPTION_TITLE", "Option title", 80)?;
        let display_type = req.display_type.unwrap_or(OptionDisplayType::Pills);
        let create_mode = req.create_variants_mode.unwrap_or(VariantCreationMode::Always);
        let (_, meta_json) = clean_metadata_map(req.metadata)?;

        let oid = ProductOptionId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO product_options (id, shop_id, product_id, title, display_type, create_variants_mode, is_exclusive, position, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&oid).into(),
                (&ctx.shop_id).into(),
                (&req.product_id).into(),
                title.into(),
                display_type.as_str().into(),
                create_mode.as_str().into(),
                i64::from(req.is_exclusive).into(),
                req.position.into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for v in req.values {
            let val_txt = require_non_empty(&v.value, "INVALID_OPTION_VALUE", "Option value", 80)?;
            let hex = validate_hex_color_opt(v.color_hex)?;
            let ink = hex.as_deref().map(|h| recommend_wcag_ink_for_hex(h).to_string());
            let texture = normalize_opt_image_url(v.texture_url, "INVALID_TEXTURE_URL")?;
            let extra = match v.price_extra_minor {
                Some(p) => validate_non_negative_paise(p, "INVALID_PRICE_EXTRA")?,
                None => 0,
            };
            let (_, vmeta) = clean_metadata_map(v.metadata)?;
            stmts.push(SqlStmt::new(
                "INSERT INTO product_option_values (id, shop_id, option_id, value, swatch_id, color_hex, ink_hex, texture_url, price_extra_minor, is_custom, position, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    ProductOptionValueId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    (&oid).into(),
                    val_txt.into(),
                    opt_own_val(v.swatch_id.map(|s| s.to_string())),
                    opt_own_val(hex),
                    opt_own_val(ink),
                    opt_own_val(texture),
                    extra.into(),
                    i64::from(v.is_custom).into(),
                    v.position.into(),
                    vmeta.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
        }

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product_option.created",
                json!({ "option_id": oid.as_str(), "product_id": req.product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Self::get_option(store, &ctx.shop_id, &oid).await
    }

    pub async fn update_option_exclusivity(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        option_id: &ProductOptionId,
        is_exclusive: bool,
        now_ms: i64,
    ) -> Result<ProductOptionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let existing = Self::get_option(store, &ctx.shop_id, option_id).await?;
        if !existing.is_exclusive && is_exclusive {
            return Err(EngineError::Validation {
                code: "CANNOT_LOCK_GLOBAL_OPTION",
                message: format!(
                    "Cannot change product option {} from global to exclusive",
                    existing.id
                ),
            });
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE product_options SET is_exclusive = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![i64::from(is_exclusive).into(), now_ms.into(), (&ctx.shop_id).into(), option_id.into()],
            )],
            OutboxMutation::named(
                "product_option.updated",
                json!({ "option_id": option_id.as_str(), "is_exclusive": is_exclusive }),
            ),
            now_ms,
        )
        .await?;
        Self::get_option(store, &ctx.shop_id, option_id).await
    }

    pub async fn add_option_exclusion(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddOptionExclusionInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let (a, b) = canonical_pair_order(
            req.option_value_a_id.as_str(),
            req.option_value_b_id.as_str(),
        )?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_option_exclusions (id, shop_id, product_id, option_value_a_id, option_value_b_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    UlidId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    (&req.product_id).into(),
                    a.into(),
                    b.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_option.exclusion_added",
                json!({ "product_id": req.product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn add_product_image(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateImageInput,
        now_ms: i64,
    ) -> Result<ProductImageDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let _ = ProductRepository::find_product_by_id(store, ctx, &req.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: req.product_id.to_string(),
            })?;
        let clean_url = sanitize_safe_image_url(&req.url, "INVALID_IMAGE_URL")?;
        let alt = normalize_optional_clean(req.alt_text, "INVALID_ALT_TEXT", "Alt text", 240)?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let img_id = ProductImageId::new();

        let mut stmts = Vec::new();
        if req.is_cover {
            stmts.push(SqlStmt::new(
                "UPDATE product_images SET is_cover = 0, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND is_cover = 1 AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&req.product_id).into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE products SET thumbnail = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![clean_url.clone().into(), now_ms.into(), (&ctx.shop_id).into(), (&req.product_id).into()],
            ));
        }
        stmts.push(SqlStmt::new(
            "INSERT INTO product_images (id, shop_id, product_id, url, alt_text, rank, is_cover, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&img_id).into(),
                (&ctx.shop_id).into(),
                (&req.product_id).into(),
                clean_url.into(),
                opt_own_val(alt),
                req.rank.into(),
                i64::from(req.is_cover).into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product_image.added",
                json!({ "image_id": img_id.as_str(), "product_id": req.product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, product_id, url, alt_text, rank, is_cover, metadata_json, version FROM product_images WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&img_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created image not found".to_string()))?;
        decode_image_row(&row)
    }

    pub async fn link_variant_image(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        variant_id: &VariantId,
        image_id: &ProductImageId,
        rank: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "write")?;
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_variant_images (id, shop_id, variant_id, image_id, rank, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    UlidId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    variant_id.into(),
                    image_id.into(),
                    rank.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_variant_image.linked",
                json!({ "variant_id": variant_id.as_str(), "image_id": image_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Ok(())
    }

    pub async fn upsert_swatch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateSwatchInput,
        now_ms: i64,
    ) -> Result<ColorSwatchDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let name = require_non_empty(&req.name, "INVALID_SWATCH_NAME", "Swatch name", 64)?;
        let key = sanitize_slug(&name, "INVALID_SWATCH_KEY", 64)?;
        let hex = validate_hex_color_opt(req.hex_color)?;
        let ink = hex.as_deref().map(|h| recommend_wcag_ink_for_hex(h).to_string());
        let texture = normalize_opt_image_url(req.texture_url, "INVALID_TEXTURE_URL")?;
        if hex.is_none() && texture.is_none() {
            return Err(EngineError::Validation {
                code: "EMPTY_SWATCH",
                message: "Color swatch requires either hex_color or texture_url".to_string(),
            });
        }
        let id = ColorSwatchId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO color_swatches (id, shop_id, name, normalized_key, hex_color, ink_hex, texture_url, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)
                 ON CONFLICT(shop_id, LOWER(normalized_key)) WHERE deleted_at_ms IS NULL
                 DO UPDATE SET name = excluded.name, hex_color = excluded.hex_color, ink_hex = excluded.ink_hex, texture_url = excluded.texture_url, version = color_swatches.version + 1, updated_at_ms = excluded.updated_at_ms",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    name.into(),
                    key.clone().into(),
                    opt_own_val(hex),
                    opt_own_val(ink),
                    opt_own_val(texture),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named("color_swatch.upserted", json!({ "key": key })),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, name, normalized_key, hex_color, ink_hex, texture_url, version FROM color_swatches WHERE shop_id = ? AND LOWER(normalized_key) = LOWER(?) AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), key.into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Upserted swatch not found".to_string()))?;
        decode_swatch_row(&row)
    }

    async fn get_option(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ProductOptionId,
    ) -> Result<ProductOptionDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, product_id, title, display_type, create_variants_mode, is_exclusive, position, metadata_json, version FROM product_options WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_option".to_string(),
                id: id.to_string(),
            })?;
        let mut opt = decode_option_row(&row)?;
        let vals_res = store
            .query_all(
                "SELECT id, shop_id, option_id, value, swatch_id, color_hex, ink_hex, texture_url, price_extra_minor, is_custom, position, metadata_json, version FROM product_option_values WHERE shop_id = ? AND option_id = ? AND deleted_at_ms IS NULL ORDER BY position ASC LIMIT 100",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        for r in &vals_res.rows {
            opt.values.push(decode_option_value_row(r)?);
        }
        Ok(opt)
    }
}
