//! Convertible collections (`MANUAL <-> SMART`), rule evaluation & membership sync.

use crate::decoders::{decode_collection_row, COLLECTION_SELECT_COLS};
use crate::inputs::{CreateCollectionInput, SmartCandidateSnapshot, UpdateCollectionInput};
use crate::models::{CollectionMode, MatchMode, ProductCollectionDto};
use crate::products_service::opt_own_val;
use crate::repository::ProductRepository;
use crate::validators::{evaluate_smart_rules, normalize_opt_image_url};
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, ProductCollectionId, RequestContext, ShopId, UlidId};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, guard_write, normalize_optional_clean,
    require_non_empty, sanitize_slug, OutboxMutation,
};

pub struct CollectionsService;

impl CollectionsService {
    pub async fn create_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCollectionInput,
        now_ms: i64,
    ) -> Result<ProductCollectionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_collection", "write")?;
        let title = require_non_empty(&req.title, "INVALID_COLL_TITLE", "Collection title", 160)?;
        let handle = sanitize_slug(
            req.handle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&title),
            "INVALID_COLL_HANDLE",
            120,
        )?;
        let mode = req.collection_mode.unwrap_or(CollectionMode::Manual);
        let match_mode = req.match_mode.unwrap_or(MatchMode::All);
        if mode == CollectionMode::Smart && req.rules.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_SMART_COLLECTION_RULES",
                message: "SMART collection requires at least one SmartRule".to_string(),
            });
        }
        let rules_json = serde_json::to_string(&req.rules)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let thumb = normalize_opt_image_url(req.thumbnail, "INVALID_THUMBNAIL_URL")?;
        let sort_order = normalize_optional_clean(req.sort_order, "INVALID_SORT", "Sort order", 48)?
            .unwrap_or_else(|| "MANUAL".to_string());
        let seo_t = normalize_optional_clean(req.seo_title, "INVALID_SEO", "SEO title", 160)?;
        let seo_d = normalize_optional_clean(req.seo_description, "INVALID_SEO", "SEO desc", 320)?;
        let (_, meta_json) = clean_metadata_map(req.metadata)?;

        let id = ProductCollectionId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_collections (id, shop_id, title, handle, collection_mode, match_mode, rules_json, sort_order, thumbnail, seo_title, seo_description, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    title.into(),
                    handle.into(),
                    mode.as_str().into(),
                    match_mode.as_str().into(),
                    rules_json.into(),
                    sort_order.into(),
                    opt_own_val(thumb),
                    opt_own_val(seo_t),
                    opt_own_val(seo_d),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_collection.created",
                json!({ "collection_id": id.as_str(), "mode": mode.as_str() }),
            ),
            now_ms,
        )
        .await?;
        Self::get_collection(store, &ctx.shop_id, &id).await
    }

    pub async fn update_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductCollectionId,
        req: UpdateCollectionInput,
        now_ms: i64,
    ) -> Result<ProductCollectionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_collection", "write")?;
        let existing = Self::get_collection(store, &ctx.shop_id, id).await?;
        let expected = req.expected_version.unwrap_or(existing.version);
        if expected != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Collection version conflict: expected {expected}, actual {}",
                    existing.version
                ),
            });
        }
        let next_mode = req.collection_mode.unwrap_or(existing.collection_mode);
        let next_rules = req.rules.unwrap_or(existing.rules.clone());
        if next_mode == CollectionMode::Smart && next_rules.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_SMART_COLLECTION_RULES",
                message: "Cannot switch collection to SMART with zero rules".to_string(),
            });
        }
        let next_title = match req.title {
            Some(t) => require_non_empty(&t, "INVALID_COLL_TITLE", "Collection title", 160)?,
            None => existing.title.clone(),
        };
        let next_handle = match req.handle {
            Some(h) => sanitize_slug(&h, "INVALID_COLL_HANDLE", 120)?,
            None => existing.handle.clone(),
        };
        let next_match = req.match_mode.unwrap_or(existing.match_mode);
        let rules_json = serde_json::to_string(&next_rules)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let (_, meta_json) = match req.metadata {
            Some(m) => clean_metadata_map(Some(m))?,
            None => clean_metadata_map(Some(existing.metadata.clone()))?,
        };
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE product_collections SET title = ?, handle = ?, collection_mode = ?, match_mode = ?, rules_json = ?, sort_order = ?, metadata_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    next_title.into(),
                    next_handle.into(),
                    next_mode.as_str().into(),
                    next_match.as_str().into(),
                    rules_json.into(),
                    req.sort_order.unwrap_or(existing.sort_order).into(),
                    meta_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    id.into(),
                    expected.into(),
                ],
            )],
            OutboxMutation::named(
                "product_collection.updated",
                json!({ "collection_id": id.as_str(), "mode": next_mode.as_str() }),
            ),
            now_ms,
        )
        .await?;
        if res.first().map(|r| r.rows_affected).unwrap_or(0) == 0 {
            return Err(EngineError::Conflict {
                message: format!("Concurrent update conflicted on collection {id}"),
            });
        }
        Self::get_collection(store, &ctx.shop_id, id).await
    }

    pub async fn sync_smart_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        collection_id: &ProductCollectionId,
        candidates: &[SmartCandidateSnapshot],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_collection", "write")?;
        let coll = Self::get_collection(store, &ctx.shop_id, collection_id).await?;
        if coll.collection_mode != CollectionMode::Smart {
            return Err(EngineError::Validation {
                code: "COLLECTION_NOT_SMART",
                message: "Only SMART collections can run smart rule sync".to_string(),
            });
        }
        let matched: Vec<&SmartCandidateSnapshot> = candidates
            .iter()
            .filter(|c| evaluate_smart_rules(&coll.rules, coll.match_mode, c))
            .collect();
        let mut stmts = vec![SqlStmt::new(
            "UPDATE product_collection_products SET deleted_at_ms = ? WHERE shop_id = ? AND collection_id = ? AND deleted_at_ms IS NULL",
            vec![now_ms.into(), (&ctx.shop_id).into(), collection_id.into()],
        )];
        for (idx, c) in matched.iter().enumerate() {
            stmts.push(SqlStmt::new(
                "INSERT INTO product_collection_products (id, shop_id, collection_id, product_id, position, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    UlidId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    collection_id.into(),
                    (&c.product_id).into(),
                    (idx as i64).into(),
                    now_ms.into(),
                ],
            ));
        }
        let count = matched.len();
        if stmts.len() <= MAX_D1_BATCH_STATEMENTS - 2 {
            commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "product_collection.smart_synced",
                    json!({ "collection_id": collection_id.as_str(), "matched_count": count }),
                ),
                now_ms,
            )
            .await?;
        } else {
            ProductRepository::exec_statements_chunked(store, stmts).await?;
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![],
                OutboxMutation::named(
                    "product_collection.smart_synced",
                    json!({ "collection_id": collection_id.as_str(), "matched_count": count }),
                ),
                now_ms,
            )
            .await?;
        }
        Ok(count)
    }

    async fn get_collection(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ProductCollectionId,
    ) -> Result<ProductCollectionDto, EngineError> {
        let row = store
            .query_one_opt(
                &format!("SELECT {COLLECTION_SELECT_COLS} FROM product_collections WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL"),
                vec![shop_id.into(), id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_collection".to_string(),
                id: id.to_string(),
            })?;
        decode_collection_row(&row)
    }
}
