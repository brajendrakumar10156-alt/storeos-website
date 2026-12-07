//! Filtered, paginated D1 query builders and faceted PIM aggregations for `storeos-product`.

use crate::decoders::{
    decode_attribute_row, decode_category_row, decode_collection_row, decode_product_row,
    decode_tag_row, decode_variant_row, CATEGORY_SELECT_COLS, COLLECTION_SELECT_COLS,
    PRODUCT_SELECT_COLS, VARIANT_SELECT_COLS,
};
use crate::inputs::{CategoryFilter, ProductFilter, VariantFilter};
use crate::models::{
    ProductAttributeDto, ProductCategoryDto, ProductCollectionDto, ProductDto, ProductTagDto,
    ProductVariantDto,
};
use crate::repository::{placeholders, ProductRepository, FILTER_CHUNK_LIMIT};
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStore, SqlValue, MAX_D1_SQL_PARAMS};
use storeos_kernel::types::{EngineError, ProductCategoryId, RequestContext, ShopId};
use storeos_mod_common::{
    escape_like_query, is_storefront_actor, row_i64, row_str, table_exists,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetBucketDto {
    pub group_handle: String,
    pub value: String,
    pub count: i64,
}

pub struct ProductQueries;

impl ProductQueries {
    pub async fn list_and_count_products(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &ProductFilter,
        now_ms: i64,
    ) -> Result<(Vec<ProductDto>, u64), EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let (where_sql, params) = build_product_where(store, ctx, filter, now_ms).await?;

        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(*) AS total FROM products p WHERE {where_sql}"),
                params.clone(),
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {PRODUCT_SELECT_COLS} FROM products p WHERE {where_sql} ORDER BY p.mark_as_topseller DESC, p.created_at_ms DESC, p.id ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_product_row(row, ctx)?);
        }
        if filter.include_relations && !items.is_empty() {
            ProductRepository::attach_product_relations(store, ctx, &mut items, filter.with_deleted)
                .await?;
        }
        Ok((items, total))
    }

    pub async fn list_and_count_variants(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &VariantFilter,
    ) -> Result<(Vec<ProductVariantDto>, u64), EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let (where_sql, params) = build_variant_where(ctx, filter)?;

        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(*) AS total FROM product_variants v WHERE {where_sql}"),
                params.clone(),
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {VARIANT_SELECT_COLS} FROM product_variants v WHERE {where_sql} ORDER BY v.variant_rank ASC, v.created_at_ms ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(decode_variant_row(row, ctx)?);
        }
        if !out.is_empty() {
            ProductRepository::attach_variant_details(store, &ctx.shop_id, &mut out).await?;
        }
        Ok((out, total))
    }

    pub async fn list_and_count_categories(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &CategoryFilter,
    ) -> Result<(Vec<ProductCategoryDto>, u64), EngineError> {
        let limit = i64::from(filter.page.limit.get());
        let offset = i64::try_from(filter.page.offset).map_err(|_| EngineError::MathOverflow)?;
        let storefront = is_storefront_actor(&ctx.actor);

        let mut conds = vec!["shop_id = ?".to_string(), "deleted_at_ms IS NULL".to_string()];
        let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];

        if storefront || filter.active_only {
            conds.push("is_active = 1".to_string());
        }
        if storefront || !filter.include_internal {
            conds.push("is_internal = 0".to_string());
        }
        if let Some(pid) = &filter.parent_category_id {
            conds.push("parent_category_id = ?".to_string());
            params.push(pid.into());
        }
        if let Some(q) = &filter.q {
            let trimmed = q.trim();
            if !trimmed.is_empty() {
                let pat = format!("%{}%", escape_like_query(trimmed));
                conds.push("(name LIKE ? ESCAPE '\\' OR handle LIKE ? ESCAPE '\\')".to_string());
                params.push(pat.clone().into());
                params.push(pat.into());
            }
        }
        let where_sql = conds.join(" AND ");
        let count_row = store
            .query_one_opt(
                &format!("SELECT COUNT(*) AS total FROM product_categories WHERE {where_sql}"),
                params.clone(),
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) returned zero rows".to_string()))?;
        let total =
            u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let res = store
            .query_all(
                &format!("SELECT {CATEGORY_SELECT_COLS} FROM product_categories WHERE {where_sql} ORDER BY rank ASC, name ASC LIMIT ? OFFSET ?"),
                list_params,
            )
            .await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_category_row(row)?);
        }
        Ok((items, total))
    }

    pub async fn list_collections(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<ProductCollectionDto>, EngineError> {
        let res = store
            .query_all(
                &format!("SELECT {COLLECTION_SELECT_COLS} FROM product_collections WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 100"),
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_collection_row).collect()
    }

    pub async fn list_tags(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ProductTagDto>, EngineError> {
        let vis = if is_storefront_actor(&ctx.actor) {
            " AND visible_to_customers = 1"
        } else {
            ""
        };
        let res = store
            .query_all(
                &format!("SELECT id, shop_id, value, slug, color_hex, visible_to_customers, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms FROM product_tags WHERE shop_id = ? AND deleted_at_ms IS NULL{vis} ORDER BY value ASC LIMIT 200"),
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        res.rows.iter().map(decode_tag_row).collect()
    }

    pub async fn list_attributes(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ProductAttributeDto>, EngineError> {
        let vis = if is_storefront_actor(&ctx.actor) {
            " AND is_internal = 0 AND is_filterable = 1"
        } else {
            ""
        };
        let res = store
            .query_all(
                &format!("SELECT id, shop_id, handle, name, ui_component, is_filterable, is_required, is_internal, values_json, metadata_json, version FROM product_attributes WHERE shop_id = ? AND deleted_at_ms IS NULL{vis} ORDER BY name ASC LIMIT 100"),
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        res.rows.iter().map(decode_attribute_row).collect()
    }

    pub async fn compute_facet_buckets(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<FacetBucketDto>, EngineError> {
        let vis = if is_storefront_actor(&ctx.actor) {
            " AND a.is_internal = 0 AND a.is_filterable = 1 AND av.is_filterable_visible = 1 AND p.status = 'ACTIVE'"
        } else {
            " AND a.is_filterable = 1"
        };
        let sql = format!(
            "SELECT a.handle AS group_handle, av.value_text AS val, COUNT(DISTINCT av.product_id) AS cnt \
             FROM product_attribute_values av \
             INNER JOIN product_attributes a ON a.id = av.attribute_id AND a.shop_id = av.shop_id AND a.deleted_at_ms IS NULL \
             INNER JOIN products p ON p.id = av.product_id AND p.shop_id = av.shop_id AND p.deleted_at_ms IS NULL \
             WHERE av.shop_id = ? AND av.deleted_at_ms IS NULL{vis} \
             GROUP BY a.handle, av.value_text ORDER BY cnt DESC, a.handle ASC LIMIT 100"
        );
        let res = store.query_all(&sql, vec![(&ctx.shop_id).into()]).await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(FacetBucketDto {
                group_handle: row_str(row, "group_handle")?,
                value: row_str(row, "val")?,
                count: row_i64(row, "cnt")?,
            });
        }
        Ok(out)
    }
}

async fn resolve_category_tree_ids(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    cat_id: &ProductCategoryId,
    storefront: bool,
) -> Result<Vec<String>, EngineError> {
    let extra = if storefront {
        " AND is_active = 1 AND is_internal = 0"
    } else {
        ""
    };
    let row = store
        .query_one_opt(
            &format!("SELECT id, mpath FROM product_categories WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL{extra}"),
            vec![shop_id.into(), cat_id.into()],
        )
        .await?;
    let Some(cat) = row else {
        return Ok(Vec::new());
    };
    let mpath = row_str(&cat, "mpath")?;
    let pat = format!("{}%", escape_like_query(&mpath));
    let res = store
        .query_all(
            &format!("SELECT id FROM product_categories WHERE shop_id = ? AND mpath LIKE ? ESCAPE '\\' AND deleted_at_ms IS NULL{extra} LIMIT 70"),
            vec![shop_id.into(), pat.into()],
        )
        .await?;
    let mut ids = Vec::with_capacity(res.rows.len());
    for r in &res.rows {
        ids.push(row_str(r, "id")?);
    }
    Ok(ids)
}

async fn build_product_where(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    filter: &ProductFilter,
    now_ms: i64,
) -> Result<(String, Vec<SqlValue>), EngineError> {
    let storefront = is_storefront_actor(&ctx.actor);
    let mut conds = vec!["p.shop_id = ?".to_string()];
    let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];

    if storefront || !filter.with_deleted {
        conds.push("p.deleted_at_ms IS NULL".to_string());
    }
    if storefront {
        conds.push("p.status = 'ACTIVE'".to_string());
        conds.push("(p.release_at_ms IS NULL OR p.release_at_ms <= ?)".to_string());
        params.push(now_ms.into());
        conds.push("(p.discontinue_at_ms IS NULL OR p.discontinue_at_ms > ?)".to_string());
        params.push(now_ms.into());
    } else if let Some(st) = filter.status {
        conds.push("p.status = ?".to_string());
        params.push(st.as_str().into());
    }
    if let Some(sid) = &filter.seller_id {
        conds.push("p.seller_id = ?".to_string());
        params.push(sid.into());
    }
    if let Some(tid) = &filter.type_id {
        conds.push("p.type_id = ?".to_string());
        params.push(tid.into());
    }
    if let Some(kind) = filter.product_kind {
        conds.push("p.product_kind = ?".to_string());
        params.push(kind.as_str().into());
    }
    if let Some(mode) = filter.fulfillment_mode {
        conds.push("p.fulfillment_mode = ?".to_string());
        params.push(mode.as_str().into());
    }
    if let Some(gc) = filter.is_giftcard {
        conds.push("p.is_giftcard = ?".to_string());
        params.push(i64::from(gc).into());
    }
    if filter.topseller_only {
        conds.push("p.mark_as_topseller = 1".to_string());
    }
    if let Some(cid) = &filter.category_id {
        if filter.include_descendant_categories {
            let tree = resolve_category_tree_ids(store, &ctx.shop_id, cid, storefront).await?;
            if tree.is_empty() {
                conds.push("1 = 0".to_string());
            } else {
                let capped: Vec<String> = tree.into_iter().take(FILTER_CHUNK_LIMIT).collect();
                let ph = placeholders(capped.len());
                conds.push(format!(
                    "EXISTS (SELECT 1 FROM product_category_products cp WHERE cp.shop_id = p.shop_id AND cp.product_id = p.id AND cp.category_id IN ({ph}) AND cp.deleted_at_ms IS NULL)"
                ));
                params.extend(capped.into_iter().map(SqlValue::from));
            }
        } else {
            let vis_cat = if storefront {
                " AND c.is_active = 1 AND c.is_internal = 0"
            } else {
                ""
            };
            conds.push(format!(
                "EXISTS (SELECT 1 FROM product_category_products cp INNER JOIN product_categories c ON c.id = cp.category_id AND c.shop_id = cp.shop_id AND c.deleted_at_ms IS NULL WHERE cp.shop_id = p.shop_id AND cp.product_id = p.id AND cp.category_id = ? AND cp.deleted_at_ms IS NULL{vis_cat})"
            ));
            params.push(cid.into());
        }
    }
    if let Some(col_id) = &filter.collection_id {
        conds.push(
            "EXISTS (SELECT 1 FROM product_collection_products col WHERE col.shop_id = p.shop_id AND col.product_id = p.id AND col.collection_id = ? AND col.deleted_at_ms IS NULL)".to_string(),
        );
        params.push(col_id.into());
    }
    if let Some(tag_id) = &filter.tag_id {
        conds.push(
            "EXISTS (SELECT 1 FROM product_tag_products pt WHERE pt.shop_id = p.shop_id AND pt.product_id = p.id AND pt.tag_id = ? AND pt.deleted_at_ms IS NULL)".to_string(),
        );
        params.push(tag_id.into());
    }
    if let Some(sc_id) = &filter.sales_channel_id {
        if table_exists(store, "product_sales_channels").await? {
            conds.push(
                "EXISTS (SELECT 1 FROM product_sales_channels sc WHERE sc.shop_id = p.shop_id AND sc.product_id = p.id AND sc.sales_channel_id = ? AND sc.deleted_at_ms IS NULL)".to_string(),
            );
            params.push(sc_id.into());
        } else {
            conds.push("1 = 0".to_string());
        }
    }
    if let Some((attr_id, attr_val)) = &filter.attribute_filter {
        let vis_a = if storefront {
            " AND av.is_filterable_visible = 1"
        } else {
            ""
        };
        conds.push(format!(
            "EXISTS (SELECT 1 FROM product_attribute_values av WHERE av.shop_id = p.shop_id AND av.product_id = p.id AND av.attribute_id = ? AND LOWER(av.value_text) = LOWER(?) AND av.deleted_at_ms IS NULL{vis_a})"
        ));
        params.push(attr_id.into());
        params.push(attr_val.trim().into());
    }
    if let Some(q) = &filter.q {
        let trimmed = q.trim();
        if !trimmed.is_empty() {
            let pat = format!("%{}%", escape_like_query(trimmed));
            conds.push(
                "(p.title LIKE ? ESCAPE '\\' OR p.handle LIKE ? ESCAPE '\\' OR p.description_teaser LIKE ? ESCAPE '\\' OR EXISTS (SELECT 1 FROM product_variants pv WHERE pv.shop_id = p.shop_id AND pv.product_id = p.id AND pv.deleted_at_ms IS NULL AND (pv.sku LIKE ? ESCAPE '\\' OR pv.barcode LIKE ? ESCAPE '\\')))".to_string(),
            );
            for _ in 0..5 {
                params.push(pat.clone().into());
            }
        }
    }

    if params.len() + 2 > MAX_D1_SQL_PARAMS {
        return Err(EngineError::Validation {
            code: "TOO_MANY_FILTER_PARAMS",
            message: "Filter exceeds Cloudflare D1 SQL parameter budget".to_string(),
        });
    }
    Ok((conds.join(" AND "), params))
}

fn build_variant_where(
    ctx: &RequestContext,
    filter: &VariantFilter,
) -> Result<(String, Vec<SqlValue>), EngineError> {
    let storefront = is_storefront_actor(&ctx.actor);
    let mut conds = vec!["v.shop_id = ?".to_string()];
    let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];

    if storefront || !filter.with_deleted {
        conds.push("v.deleted_at_ms IS NULL".to_string());
    }
    if storefront {
        conds.push(
            "EXISTS (SELECT 1 FROM products p WHERE p.shop_id = v.shop_id AND p.id = v.product_id AND p.status = 'ACTIVE' AND p.deleted_at_ms IS NULL)".to_string(),
        );
    }
    if let Some(pid) = &filter.product_id {
        conds.push("v.product_id = ?".to_string());
        params.push(pid.into());
    }
    if let Some(sku) = &filter.sku {
        conds.push("UPPER(v.sku) = ?".to_string());
        params.push(sku.trim().to_ascii_uppercase().into());
    }
    if let Some(q) = &filter.q {
        let trimmed = q.trim();
        if !trimmed.is_empty() {
            let pat = format!("%{}%", escape_like_query(trimmed));
            conds.push("(v.title LIKE ? ESCAPE '\\' OR v.sku LIKE ? ESCAPE '\\' OR v.barcode LIKE ? ESCAPE '\\')".to_string());
            params.push(pat.clone().into());
            params.push(pat.clone().into());
            params.push(pat.into());
        }
    }
    Ok((conds.join(" AND "), params))
}
