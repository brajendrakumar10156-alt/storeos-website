//! Materialized category tree (`mpath`) with cycle prevention, tags & product types.

use crate::decoders::{
    decode_category_row, decode_tag_row, decode_type_row, CATEGORY_SELECT_COLS,
};
use crate::inputs::{
    CreateCategoryInput, CreateProductTypeInput, CreateTagInput, UpdateCategoryInput,
};
use crate::models::{ProductCategoryDto, ProductTagDto, ProductTypeDto};
use crate::products_service::opt_own_val;
use crate::validators::{normalize_opt_image_url, MAX_CATEGORY_DEPTH};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, ProductCategoryId, ProductTagId, ProductTypeId, RequestContext, ShopId,
};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, escape_like_query, guard_write, is_storefront_actor,
    normalize_optional_clean, require_non_empty, sanitize_slug, validate_hex_color_opt,
    OutboxMutation,
};

pub struct TaxonomyService;

impl TaxonomyService {
    pub async fn create_category(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCategoryInput,
        now_ms: i64,
    ) -> Result<ProductCategoryDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_category", "write")?;
        let name = require_non_empty(&req.name, "INVALID_CATEGORY_NAME", "Category name", 120)?;
        let handle = sanitize_slug(
            req.handle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&name),
            "INVALID_CATEGORY_HANDLE",
            120,
        )?;
        let desc = normalize_optional_clean(req.description, "INVALID_DESC", "Description", 2048)?;
        let img = normalize_opt_image_url(req.main_image, "INVALID_CATEGORY_IMAGE")?;
        let seo_t = normalize_optional_clean(req.seo_title, "INVALID_SEO", "SEO title", 160)?;
        let seo_d = normalize_optional_clean(req.seo_description, "INVALID_SEO", "SEO desc", 320)?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;

        let id = ProductCategoryId::new();
        let mpath = if let Some(ref pid) = req.parent_category_id {
            let parent = Self::get_category_internal(store, &ctx.shop_id, pid).await?;
            let depth = parent.mpath.split('.').filter(|s| !s.is_empty()).count();
            if depth >= MAX_CATEGORY_DEPTH {
                return Err(EngineError::Validation {
                    code: "MAX_CATEGORY_DEPTH_EXCEEDED",
                    message: format!("Category nesting depth cannot exceed {MAX_CATEGORY_DEPTH}"),
                });
            }
            format!("{}{}.", parent.mpath, id.as_str())
        } else {
            format!("{}.", id.as_str())
        };

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_categories (id, shop_id, name, handle, description, mpath, parent_category_id, main_image, is_active, is_internal, rank, seo_title, seo_description, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    name.into(),
                    handle.clone().into(),
                    opt_own_val(desc),
                    mpath.into(),
                    opt_own_val(req.parent_category_id.map(|p| p.to_string())),
                    opt_own_val(img),
                    i64::from(req.is_active).into(),
                    i64::from(req.is_internal).into(),
                    req.rank.into(),
                    opt_own_val(seo_t),
                    opt_own_val(seo_d),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_category.created",
                json!({ "category_id": id.as_str(), "handle": handle }),
            ),
            now_ms,
        )
        .await?;
        Self::get_category_internal(store, &ctx.shop_id, &id).await
    }

    pub async fn update_category(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductCategoryId,
        req: UpdateCategoryInput,
        now_ms: i64,
    ) -> Result<ProductCategoryDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_category", "write")?;
        let existing = Self::get_category_internal(store, &ctx.shop_id, id).await?;
        let expected = req.expected_version.unwrap_or(existing.version);
        if expected != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Category version conflict: expected {expected}, actual {}",
                    existing.version
                ),
            });
        }
        let next_name = match req.name {
            Some(n) => require_non_empty(&n, "INVALID_CATEGORY_NAME", "Category name", 120)?,
            None => existing.name.clone(),
        };
        let next_handle = match req.handle {
            Some(h) => sanitize_slug(&h, "INVALID_CATEGORY_HANDLE", 120)?,
            None => existing.handle.clone(),
        };
        let next_parent = match req.parent_category_id {
            Some(p) => p,
            None => existing.parent_category_id.clone(),
        };

        let mut stmts = Vec::new();
        let new_mpath = if next_parent != existing.parent_category_id {
            let computed = match &next_parent {
                None => format!("{}.", existing.id.as_str()),
                Some(pid) => {
                    if pid == id {
                        return Err(EngineError::Validation {
                            code: "INVALID_CATEGORY_CYCLE",
                            message: "Category cannot be its own parent".to_string(),
                        });
                    }
                    let target_parent = Self::get_category_internal(store, &ctx.shop_id, pid).await?;
                    if target_parent.mpath.starts_with(&existing.mpath) {
                        return Err(EngineError::Validation {
                            code: "INVALID_CATEGORY_CYCLE",
                            message: "Cannot move category underneath one of its own descendants".to_string(),
                        });
                    }
                    let p_depth = target_parent.mpath.split('.').filter(|s| !s.is_empty()).count();
                    if p_depth >= MAX_CATEGORY_DEPTH {
                        return Err(EngineError::Validation {
                            code: "MAX_CATEGORY_DEPTH_EXCEEDED",
                            message: format!("Category depth cannot exceed {MAX_CATEGORY_DEPTH}"),
                        });
                    }
                    format!("{}{}.", target_parent.mpath, existing.id.as_str())
                }
            };
            let pat = format!("{}%", escape_like_query(&existing.mpath));
            let desc_res = store
                .query_all(
                    &format!("SELECT {CATEGORY_SELECT_COLS} FROM product_categories WHERE shop_id = ? AND mpath LIKE ? ESCAPE '\\' AND deleted_at_ms IS NULL LIMIT 100"),
                    vec![(&ctx.shop_id).into(), pat.into()],
                )
                .await?;
            for row in &desc_res.rows {
                let d = decode_category_row(row)?;
                if d.id == existing.id {
                    continue;
                }
                let suffix = d.mpath.strip_prefix(&existing.mpath).unwrap_or("");
                let updated_child_mpath = format!("{computed}{suffix}");
                let c_depth = updated_child_mpath.split('.').filter(|s| !s.is_empty()).count();
                if c_depth > MAX_CATEGORY_DEPTH {
                    return Err(EngineError::Validation {
                        code: "MAX_CATEGORY_DEPTH_EXCEEDED",
                        message: format!("Moving category pushes subtree past depth {MAX_CATEGORY_DEPTH}"),
                    });
                }
                stmts.push(SqlStmt::new(
                    "UPDATE product_categories SET mpath = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                    vec![updated_child_mpath.into(), now_ms.into(), (&ctx.shop_id).into(), (&d.id).into()],
                ));
            }
            computed
        } else {
            existing.mpath.clone()
        };

        let (_, meta_json) = match req.metadata {
            Some(m) => clean_metadata_map(Some(m))?,
            None => clean_metadata_map(Some(existing.metadata.clone()))?,
        };
        stmts.insert(
            0,
            SqlStmt::new(
                "UPDATE product_categories SET name = ?, handle = ?, parent_category_id = ?, mpath = ?, is_active = ?, is_internal = ?, rank = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    next_name.into(),
                    next_handle.into(),
                    opt_own_val(next_parent.map(|p| p.to_string())),
                    new_mpath.into(),
                    i64::from(req.is_active.unwrap_or(existing.is_active)).into(),
                    i64::from(req.is_internal.unwrap_or(existing.is_internal)).into(),
                    req.rank.unwrap_or(existing.rank).into(),
                    meta_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    id.into(),
                    expected.into(),
                ],
            ),
        );

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product_category.updated",
                json!({ "category_id": id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res.first().map(|r| r.rows_affected).unwrap_or(0) == 0 {
            return Err(EngineError::Conflict {
                message: format!("Concurrent update conflicted on category {id}"),
            });
        }
        Self::get_category_internal(store, &ctx.shop_id, id).await
    }

    pub async fn get_category_for_actor(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &ProductCategoryId,
    ) -> Result<ProductCategoryDto, EngineError> {
        let cat = Self::get_category_internal(store, &ctx.shop_id, id).await?;
        if is_storefront_actor(&ctx.actor) && (cat.is_internal || !cat.is_active) {
            return Err(EngineError::NotFound {
                entity: "product_category".to_string(),
                id: id.to_string(),
            });
        }
        Ok(cat)
    }

    pub async fn list_descendants(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        root_id: &ProductCategoryId,
    ) -> Result<Vec<ProductCategoryDto>, EngineError> {
        let root = Self::get_category_for_actor(store, ctx, root_id).await?;
        let storefront = is_storefront_actor(&ctx.actor);
        let vis = if storefront {
            " AND is_active = 1 AND is_internal = 0"
        } else {
            ""
        };
        let pat = format!("{}%", escape_like_query(&root.mpath));
        let res = store
            .query_all(
                &format!("SELECT {CATEGORY_SELECT_COLS} FROM product_categories WHERE shop_id = ? AND mpath LIKE ? ESCAPE '\\' AND deleted_at_ms IS NULL{vis} ORDER BY mpath ASC LIMIT 100"),
                vec![(&ctx.shop_id).into(), pat.into()],
            )
            .await?;
        res.rows.iter().map(decode_category_row).collect()
    }

    pub async fn create_tag(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateTagInput,
        now_ms: i64,
    ) -> Result<ProductTagDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let val = require_non_empty(&req.value, "INVALID_TAG", "Tag value", 64)?;
        let slug = sanitize_slug(
            req.slug.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(&val),
            "INVALID_TAG_SLUG",
            64,
        )?;
        let hex = validate_hex_color_opt(req.color_hex)?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let id = ProductTagId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_tags (id, shop_id, value, slug, color_hex, visible_to_customers, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    val.into(),
                    slug.into(),
                    opt_own_val(hex),
                    i64::from(req.visible_to_customers).into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named("product_tag.created", json!({ "tag_id": id.as_str() })),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, value, slug, color_hex, visible_to_customers, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM product_tags WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created tag not found".to_string()))?;
        decode_tag_row(&row)
    }

    pub async fn create_product_type(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateProductTypeInput,
        now_ms: i64,
    ) -> Result<ProductTypeDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let val = require_non_empty(&req.value, "INVALID_PRODUCT_TYPE", "Product type", 80)?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;
        let id = ProductTypeId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_types (id, shop_id, value, is_shipping_required, is_digital, has_variants, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    val.into(),
                    i64::from(req.is_shipping_required).into(),
                    i64::from(req.is_digital).into(),
                    i64::from(req.has_variants).into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named("product_type.created", json!({ "type_id": id.as_str() })),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, value, is_shipping_required, is_digital, has_variants, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM product_types WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created product type not found".to_string()))?;
        decode_type_row(&row)
    }

    async fn get_category_internal(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ProductCategoryId,
    ) -> Result<ProductCategoryDto, EngineError> {
        let row = store
            .query_one_opt(
                &format!("SELECT {CATEGORY_SELECT_COLS} FROM product_categories WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"),
                vec![shop_id.into(), id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_category".to_string(),
                id: id.to_string(),
            })?;
        decode_category_row(&row)
    }
}
