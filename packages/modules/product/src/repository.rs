//! D1-chunked persistence helpers and relation hydrators for `storeos-product`.

use crate::decoders::{
    decode_attribute_value_row, decode_image_row, decode_option_row, decode_option_value_row,
    decode_product_row, decode_variant_inventory_link_row, decode_variant_row,
    PRODUCT_SELECT_COLS, VARIANT_SELECT_COLS,
};
use crate::models::{
    ProductAttributeValueDto, ProductDto, ProductImageDto, ProductOptionDto, ProductVariantDto,
};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::types::{
    EngineError, ProductCategoryId, ProductCollectionId, ProductId, ProductOptionId,
    ProductOptionValueId, ProductTagId, RequestContext, ShopId, TypedId, VariantId,
};
use storeos_mod_common::{is_storefront_actor, row_str, row_typed_id};

pub const FILTER_CHUNK_LIMIT: usize = 70;

pub struct ProductRepository;

impl ProductRepository {
    pub async fn find_product_by_id(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &ProductId,
        with_deleted: bool,
    ) -> Result<Option<ProductDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT {PRODUCT_SELECT_COLS} FROM products WHERE shop_id = ? AND id = ?{deleted_clause}"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![(&ctx.shop_id).into(), id.into()])
            .await?
        else {
            return Ok(None);
        };
        let mut dto = decode_product_row(&row, ctx)?;
        let mut list = vec![dto];
        Self::attach_product_relations(store, ctx, &mut list, with_deleted).await?;
        dto = list
            .into_iter()
            .next()
            .ok_or_else(|| EngineError::Permanent("Missing hydrated product".to_string()))?;
        Ok(Some(dto))
    }

    pub async fn find_variant_by_id(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &VariantId,
        with_deleted: bool,
    ) -> Result<Option<ProductVariantDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT {VARIANT_SELECT_COLS} FROM product_variants WHERE shop_id = ? AND id = ?{deleted_clause}"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![(&ctx.shop_id).into(), id.into()])
            .await?
        else {
            return Ok(None);
        };
        let mut v = decode_variant_row(&row, ctx)?;
        let mut list = vec![v];
        Self::attach_variant_details(store, &ctx.shop_id, &mut list).await?;
        v = list
            .into_iter()
            .next()
            .ok_or_else(|| EngineError::Permanent("Missing hydrated variant".to_string()))?;
        Ok(Some(v))
    }

    pub async fn attach_product_relations(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        products: &mut [ProductDto],
        with_deleted: bool,
    ) -> Result<(), EngineError> {
        if products.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = products.iter().map(|p| p.id.to_string()).collect();
        let del = if with_deleted { "" } else { " AND deleted_at_ms IS NULL" };
        let storefront = is_storefront_actor(&ctx.actor);

        let variants_map = Self::load_variants_map(store, ctx, &ids, del).await?;
        let options_map = Self::load_options_map(store, &ctx.shop_id, &ids).await?;
        let images_map = Self::load_images_map(store, &ctx.shop_id, &ids).await?;
        let cat_map: HashMap<String, Vec<ProductCategoryId>> = Self::load_typed_pivot(
            store,
            &ctx.shop_id,
            &ids,
            "product_category_products",
            "category_id",
        )
        .await?;
        let coll_map: HashMap<String, Vec<ProductCollectionId>> = Self::load_typed_pivot(
            store,
            &ctx.shop_id,
            &ids,
            "product_collection_products",
            "collection_id",
        )
        .await?;
        let tag_map: HashMap<String, Vec<ProductTagId>> = Self::load_typed_pivot(
            store,
            &ctx.shop_id,
            &ids,
            "product_tag_products",
            "tag_id",
        )
        .await?;
        let attr_map = Self::load_attributes_map(store, &ctx.shop_id, &ids, storefront).await?;

        for p in products {
            let pid = p.id.to_string();
            if let Some(vars) = variants_map.get(&pid) {
                p.variants = vars.clone();
            }
            if let Some(opts) = options_map.get(&pid) {
                p.options = opts.clone();
            }
            if let Some(imgs) = images_map.get(&pid) {
                p.images = imgs.clone();
            }
            if let Some(cats) = cat_map.get(&pid) {
                p.category_ids = cats.clone();
            }
            if let Some(colls) = coll_map.get(&pid) {
                p.collection_ids = colls.clone();
            }
            if let Some(tags) = tag_map.get(&pid) {
                p.tag_ids = tags.clone();
            }
            if let Some(attrs) = attr_map.get(&pid) {
                p.attribute_values = attrs.clone();
            }
        }
        Ok(())
    }

    async fn load_variants_map(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        product_ids: &[String],
        del_clause: &str,
    ) -> Result<HashMap<String, Vec<ProductVariantDto>>, EngineError> {
        let mut all_vars = Vec::new();
        for chunk in product_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![(&ctx.shop_id).into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let sql = format!(
                "SELECT {VARIANT_SELECT_COLS} FROM product_variants WHERE shop_id = ? AND product_id IN ({ph}){del_clause} ORDER BY variant_rank ASC, created_at_ms ASC"
            );
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                all_vars.push(decode_variant_row(row, ctx)?);
            }
        }
        if !all_vars.is_empty() {
            Self::attach_variant_details(store, &ctx.shop_id, &mut all_vars).await?;
        }
        let mut by_product: HashMap<String, Vec<ProductVariantDto>> = HashMap::new();
        for v in all_vars {
            by_product.entry(v.product_id.to_string()).or_default().push(v);
        }
        Ok(by_product)
    }

    pub async fn attach_variant_details(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        variants: &mut [ProductVariantDto],
    ) -> Result<(), EngineError> {
        let vids: Vec<String> = variants.iter().map(|v| v.id.to_string()).collect();
        let mut opt_map: HashMap<String, Vec<ProductOptionValueId>> = HashMap::new();
        let mut inv_map: HashMap<String, Vec<_>> = HashMap::new();

        for chunk in vids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut p1: Vec<SqlValue> = vec![shop_id.into()];
            p1.extend(chunk.iter().cloned().map(SqlValue::from));
            let res_o = store
                .query_all(
                    &format!("SELECT variant_id, option_value_id FROM product_variant_option_values WHERE shop_id = ? AND variant_id IN ({ph}) AND deleted_at_ms IS NULL"),
                    p1,
                )
                .await?;
            for row in &res_o.rows {
                let vid = row_str(row, "variant_id")?;
                let ovid: ProductOptionValueId = row_typed_id(row, "option_value_id")?;
                opt_map.entry(vid).or_default().push(ovid);
            }

            let mut p2: Vec<SqlValue> = vec![shop_id.into()];
            p2.extend(chunk.iter().cloned().map(SqlValue::from));
            let res_i = store
                .query_all(
                    &format!("SELECT id, variant_id, inventory_item_id, required_quantity FROM variant_inventory_items WHERE shop_id = ? AND variant_id IN ({ph}) AND deleted_at_ms IS NULL"),
                    p2,
                )
                .await?;
            for row in &res_i.rows {
                let link = decode_variant_inventory_link_row(row)?;
                inv_map
                    .entry(link.variant_id.to_string())
                    .or_default()
                    .push(link);
            }
        }

        for v in variants {
            let key = v.id.to_string();
            if let Some(ov) = opt_map.get(&key) {
                v.option_value_ids = ov.clone();
            }
            if let Some(inv) = inv_map.get(&key) {
                v.inventory_links = inv.clone();
            }
        }
        Ok(())
    }

    async fn load_options_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        product_ids: &[String],
    ) -> Result<HashMap<String, Vec<ProductOptionDto>>, EngineError> {
        let mut opts = Vec::new();
        for chunk in product_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let res = store
                .query_all(
                    &format!("SELECT id, shop_id, product_id, title, display_type, create_variants_mode, is_exclusive, position, metadata_json, version FROM product_options WHERE shop_id = ? AND product_id IN ({ph}) AND deleted_at_ms IS NULL ORDER BY position ASC, created_at_ms ASC"),
                    params,
                )
                .await?;
            for row in &res.rows {
                opts.push(decode_option_row(row)?);
            }
        }
        if opts.is_empty() {
            return Ok(HashMap::new());
        }
        let opt_ids: Vec<String> = opts.iter().map(|o| o.id.to_string()).collect();
        let mut vals_by_opt: HashMap<ProductOptionId, Vec<_>> = HashMap::new();
        for chunk in opt_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let res = store
                .query_all(
                    &format!("SELECT id, shop_id, option_id, value, swatch_id, color_hex, ink_hex, texture_url, price_extra_minor, is_custom, position, metadata_json, version FROM product_option_values WHERE shop_id = ? AND option_id IN ({ph}) AND deleted_at_ms IS NULL ORDER BY position ASC, created_at_ms ASC"),
                    params,
                )
                .await?;
            for row in &res.rows {
                let ov = decode_option_value_row(row)?;
                vals_by_opt.entry(ov.option_id.clone()).or_default().push(ov);
            }
        }
        let mut by_prod: HashMap<String, Vec<ProductOptionDto>> = HashMap::new();
        for mut opt in opts {
            if let Some(vals) = vals_by_opt.remove(&opt.id) {
                opt.values = vals;
            }
            by_prod.entry(opt.product_id.to_string()).or_default().push(opt);
        }
        Ok(by_prod)
    }

    async fn load_images_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        product_ids: &[String],
    ) -> Result<HashMap<String, Vec<ProductImageDto>>, EngineError> {
        let mut map: HashMap<String, Vec<ProductImageDto>> = HashMap::new();
        for chunk in product_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let res = store
                .query_all(
                    &format!("SELECT id, shop_id, product_id, url, alt_text, rank, is_cover, metadata_json, version FROM product_images WHERE shop_id = ? AND product_id IN ({ph}) AND deleted_at_ms IS NULL ORDER BY is_cover DESC, rank ASC"),
                    params,
                )
                .await?;
            for row in &res.rows {
                let img = decode_image_row(row)?;
                map.entry(img.product_id.to_string()).or_default().push(img);
            }
        }
        Ok(map)
    }

    async fn load_typed_pivot<Tag>(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        product_ids: &[String],
        table: &str,
        fk_col: &str,
    ) -> Result<HashMap<String, Vec<TypedId<Tag>>>, EngineError> {
        let mut map: HashMap<String, Vec<TypedId<Tag>>> = HashMap::new();
        for chunk in product_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let res = store
                .query_all(
                    &format!("SELECT product_id, {fk_col} FROM {table} WHERE shop_id = ? AND product_id IN ({ph}) AND deleted_at_ms IS NULL"),
                    params,
                )
                .await?;
            for row in &res.rows {
                let pid = row_str(row, "product_id")?;
                let fk: TypedId<Tag> = row_typed_id(row, fk_col)?;
                map.entry(pid).or_default().push(fk);
            }
        }
        Ok(map)
    }

    async fn load_attributes_map(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        product_ids: &[String],
        storefront_only: bool,
    ) -> Result<HashMap<String, Vec<ProductAttributeValueDto>>, EngineError> {
        let mut map: HashMap<String, Vec<ProductAttributeValueDto>> = HashMap::new();
        let vis = if storefront_only {
            " AND v.is_filterable_visible = 1 AND a.is_internal = 0"
        } else {
            ""
        };
        for chunk in product_ids.chunks(FILTER_CHUNK_LIMIT) {
            let ph = placeholders(chunk.len());
            let mut params: Vec<SqlValue> = vec![shop_id.into()];
            params.extend(chunk.iter().cloned().map(SqlValue::from));
            let sql = format!(
                "SELECT v.id, v.product_id, v.attribute_id, v.value_text, v.is_filterable_visible FROM product_attribute_values v INNER JOIN product_attributes a ON a.id = v.attribute_id AND a.shop_id = v.shop_id AND a.deleted_at_ms IS NULL WHERE v.shop_id = ? AND v.product_id IN ({ph}) AND v.deleted_at_ms IS NULL{vis}"
            );
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                let dto = decode_attribute_value_row(row)?;
                map.entry(dto.product_id.to_string()).or_default().push(dto);
            }
        }
        Ok(map)
    }

    pub async fn exec_statements_chunked(
        store: &dyn SqlStore,
        stmts: Vec<SqlStmt>,
    ) -> Result<(), EngineError> {
        if stmts.is_empty() {
            return Ok(());
        }
        for chunk in stmts.chunks(MAX_D1_BATCH_STATEMENTS) {
            store.exec_batch_atomic(chunk.to_vec()).await?;
        }
        Ok(())
    }
}

pub fn placeholders(len: usize) -> String {
    vec!["?"; len].join(", ")
}
