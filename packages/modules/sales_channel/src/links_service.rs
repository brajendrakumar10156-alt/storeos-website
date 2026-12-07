//! Decoupled cross-module links for `sales_channels` (`product_sales_channels`,
//! `sales_channel_stock_locations`, `api_key_sales_channels`), D1-chunked and tenant-scoped.

use crate::models::{SyncChannelLinksInput, SyncChannelLinksOutcome};
use crate::repository::SalesChannelRepository;
use crate::validators::dedup_typed_ids;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    ApiKeyId, EngineError, LocationId, ProductId, RequestContext, SalesChannelId, UlidId,
};
use storeos_mod_common::{guard_read, guard_write, row_typed_id, OutboxMutation};

const LINK_BATCH_CHUNK: usize = 35;

pub struct SalesChannelLinksService;

impl SalesChannelLinksService {
    pub async fn link_products(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        product_ids: &[ProductId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        ensure_active_channel(store, ctx, sales_channel_id).await?;
        let unique = dedup_typed_ids(product_ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let mut inserted_batches = Vec::with_capacity(unique.len());
        for pid in &unique {
            inserted_batches.push(SqlStmt::new(
                "INSERT INTO product_sales_channels (id, shop_id, sales_channel_id, product_id, created_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(shop_id, sales_channel_id, product_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                vec![
                    UlidId::new().into(),
                    (&ctx.shop_id).into(),
                    sales_channel_id.into(),
                    pid.into(),
                    now_ms.into(),
                ],
            ));
        }
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            inserted_batches,
            LINK_BATCH_CHUNK,
            OutboxMutation::named(
                "sales_channel.products_linked",
                serde_json::json!({ "sales_channel_id": sales_channel_id, "count": unique.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(unique.len())
    }

    pub async fn unlink_products(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        product_ids: &[ProductId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        ensure_active_channel(store, ctx, sales_channel_id).await?;
        let unique = dedup_typed_ids(product_ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let stmts: Vec<SqlStmt> = unique
            .iter()
            .map(|pid| {
                SqlStmt::new(
                    "UPDATE product_sales_channels SET deleted_at_ms = ?
                     WHERE shop_id = ? AND sales_channel_id = ? AND product_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), sales_channel_id.into(), pid.into()],
                )
            })
            .collect();
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            LINK_BATCH_CHUNK,
            OutboxMutation::named(
                "sales_channel.products_unlinked",
                serde_json::json!({ "sales_channel_id": sales_channel_id, "count": unique.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(unique.len())
    }

    pub async fn sync_products(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        input: SyncChannelLinksInput<ProductId>,
        now_ms: i64,
    ) -> Result<SyncChannelLinksOutcome, EngineError> {
        let added_count = if input.add.is_empty() {
            if input.remove.is_empty() {
                guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
                ensure_active_channel(store, ctx, sales_channel_id).await?;
            }
            0
        } else {
            Self::link_products(store, sink, ctx, sales_channel_id, &input.add, now_ms).await?
        };
        let removed_count = if input.remove.is_empty() {
            0
        } else {
            Self::unlink_products(store, sink, ctx, sales_channel_id, &input.remove, now_ms).await?
        };
        Ok(SyncChannelLinksOutcome {
            sales_channel_id: sales_channel_id.clone(),
            added_count,
            removed_count,
        })
    }

    pub async fn link_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        location_ids: &[LocationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        ensure_active_channel(store, ctx, sales_channel_id).await?;
        let unique = dedup_typed_ids(location_ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let stmts: Vec<SqlStmt> = unique
            .iter()
            .map(|lid| {
                SqlStmt::new(
                    "INSERT INTO sales_channel_stock_locations (id, shop_id, sales_channel_id, stock_location_id, created_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, ?, ?, NULL)
                     ON CONFLICT(shop_id, sales_channel_id, stock_location_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![
                        UlidId::new().into(),
                        (&ctx.shop_id).into(),
                        sales_channel_id.into(),
                        lid.into(),
                        now_ms.into(),
                    ],
                )
            })
            .collect();
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            LINK_BATCH_CHUNK,
            OutboxMutation::named(
                "sales_channel.locations_linked",
                serde_json::json!({ "sales_channel_id": sales_channel_id, "count": unique.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(unique.len())
    }

    pub async fn unlink_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        location_ids: &[LocationId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        ensure_active_channel(store, ctx, sales_channel_id).await?;
        let unique = dedup_typed_ids(location_ids);
        if unique.is_empty() {
            return Ok(0);
        }
        let stmts: Vec<SqlStmt> = unique
            .iter()
            .map(|lid| {
                SqlStmt::new(
                    "UPDATE sales_channel_stock_locations SET deleted_at_ms = ?
                     WHERE shop_id = ? AND sales_channel_id = ? AND stock_location_id = ? AND deleted_at_ms IS NULL",
                    vec![now_ms.into(), (&ctx.shop_id).into(), sales_channel_id.into(), lid.into()],
                )
            })
            .collect();
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            LINK_BATCH_CHUNK,
            OutboxMutation::named(
                "sales_channel.locations_unlinked",
                serde_json::json!({ "sales_channel_id": sales_channel_id, "count": unique.len() }),
            ),
            now_ms,
        )
        .await?;
        Ok(unique.len())
    }

    pub async fn sync_locations(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        input: SyncChannelLinksInput<LocationId>,
        now_ms: i64,
    ) -> Result<SyncChannelLinksOutcome, EngineError> {
        let added_count = if input.add.is_empty() {
            if input.remove.is_empty() {
                guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
                ensure_active_channel(store, ctx, sales_channel_id).await?;
            }
            0
        } else {
            Self::link_locations(store, sink, ctx, sales_channel_id, &input.add, now_ms).await?
        };
        let removed_count = if input.remove.is_empty() {
            0
        } else {
            Self::unlink_locations(store, sink, ctx, sales_channel_id, &input.remove, now_ms)
                .await?
        };
        Ok(SyncChannelLinksOutcome {
            sales_channel_id: sales_channel_id.clone(),
            added_count,
            removed_count,
        })
    }

    pub async fn list_product_ids(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
    ) -> Result<Vec<ProductId>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let res = store
            .query_all(
                "SELECT product_id FROM product_sales_channels
                 WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL
                 ORDER BY created_at_ms ASC LIMIT 1000",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| row_typed_id(r, "product_id"))
            .collect()
    }

    pub async fn list_location_ids(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
    ) -> Result<Vec<LocationId>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let res = store
            .query_all(
                "SELECT stock_location_id FROM sales_channel_stock_locations
                 WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL
                 ORDER BY created_at_ms ASC LIMIT 1000",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| row_typed_id(r, "stock_location_id"))
            .collect()
    }

    pub async fn list_api_key_ids(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
    ) -> Result<Vec<ApiKeyId>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let res = store
            .query_all(
                "SELECT api_key_id FROM api_key_sales_channels
                 WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL
                 ORDER BY created_at_ms ASC LIMIT 1000",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| row_typed_id(r, "api_key_id"))
            .collect()
    }

    /// Fails closed if `sales_channel_id` is soft-deleted, disabled, or unlinked from `api_key_id`.
    pub async fn assert_channel_enabled_for_publishable_key(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        api_key_id: &ApiKeyId,
        sales_channel_id: &SalesChannelId,
    ) -> Result<(), EngineError> {
        let ch = SalesChannelRepository::find_by_id(store, &ctx.shop_id, sales_channel_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "sales_channel".to_string(),
                id: sales_channel_id.to_string(),
            })?;
        if ch.is_disabled {
            return Err(EngineError::Forbidden {
                resource: "sales_channel".to_string(),
                operation: "channel_disabled".to_string(),
            });
        }
        let link = store
            .query_one_opt(
                "SELECT id FROM api_key_sales_channels
                 WHERE shop_id = ? AND api_key_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL
                 LIMIT 1",
                vec![(&ctx.shop_id).into(), api_key_id.into(), sales_channel_id.into()],
            )
            .await?;
        if link.is_none() {
            return Err(EngineError::Forbidden {
                resource: "sales_channel".to_string(),
                operation: "publishable_key_unlinked_channel".to_string(),
            });
        }
        Ok(())
    }
}

async fn ensure_active_channel(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    sales_channel_id: &SalesChannelId,
) -> Result<(), EngineError> {
    if SalesChannelRepository::find_by_id(store, &ctx.shop_id, sales_channel_id, false)
        .await?
        .is_none()
    {
        return Err(EngineError::NotFound {
            entity: "sales_channel".to_string(),
            id: sales_channel_id.to_string(),
        });
    }
    Ok(())
}
