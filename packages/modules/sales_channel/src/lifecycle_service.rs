//! Lifecycle operations (`soft_delete`, `restore`, `delete_permanent`) with
//! store-default deletion protection and cascading pivot cleanup for `storeos-sales-channel`.

use crate::models::SalesChannelDto;
use crate::repository::{decode_sales_channel_row, SalesChannelRepository, SC_SELECT_COLS};
use crate::validators::dedup_typed_ids;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, RequestContext, SalesChannelId, ShopId};
use storeos_mod_common::{guard_write, OutboxMutation};

const CASCADE_CHUNK_SIZE: usize = 30;
const QUERY_IN_CHUNK: usize = 70;

pub struct SalesChannelLifecycleService;

impl SalesChannelLifecycleService {
    /// Soft-deletes sales channels after ensuring none are bound as `stores.default_sales_channel_id`.
    pub async fn soft_delete_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<Vec<SalesChannelId>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "delete")?;
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }

        assert_no_default_channels(store, &ctx.shop_id, &unique).await?;

        let mut stmts = Vec::new();
        for chunk in unique.chunks(QUERY_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            for table in [
                "product_sales_channels",
                "sales_channel_stock_locations",
                "api_key_sales_channels",
                "channel_pixels",
            ] {
                let mut params: Vec<SqlValue> = Vec::with_capacity(2 + chunk.len());
                params.push(now_ms.into());
                params.push((&ctx.shop_id).into());
                for id in chunk {
                    params.push(id.into());
                }
                stmts.push(SqlStmt::new(
                    format!(
                        "UPDATE {table} SET deleted_at_ms = ?
                         WHERE shop_id = ? AND sales_channel_id IN ({placeholders}) AND deleted_at_ms IS NULL"
                    ),
                    params,
                ));
            }

            let mut sc_params: Vec<SqlValue> = Vec::with_capacity(3 + chunk.len());
            sc_params.push(now_ms.into());
            sc_params.push(now_ms.into());
            sc_params.push((&ctx.shop_id).into());
            for id in chunk {
                sc_params.push(id.into());
            }
            stmts.push(SqlStmt::new(
                format!(
                    "UPDATE sales_channels SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1
                     WHERE shop_id = ? AND id IN ({placeholders}) AND deleted_at_ms IS NULL"
                ),
                sc_params,
            ));
        }

        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            CASCADE_CHUNK_SIZE,
            OutboxMutation::named(
                "sales_channel.deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": unique }),
            ),
            now_ms,
        )
        .await?;

        Ok(unique)
    }

    /// Restores soft-deleted sales channels if their names do not collide with active channels.
    pub async fn restore_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(Vec::new());
        }

        let mut to_restore = Vec::new();
        let mut names_lower = Vec::new();
        let mut exclude_ids = HashSet::new();
        let mut prev_deleted_pairs = Vec::new();
        for chunk in unique.chunks(QUERY_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push((&ctx.shop_id).into());
            for id in chunk {
                params.push(id.into());
            }
            let sql = format!(
                "SELECT {SC_SELECT_COLS} FROM sales_channels sc
                 WHERE sc.shop_id = ? AND sc.id IN ({placeholders}) AND sc.deleted_at_ms IS NOT NULL"
            );
            for row in &store.query_all(&sql, params).await?.rows {
                let mut dto = decode_sales_channel_row(row)?;
                let prev_del = dto.deleted_at_ms.unwrap_or(now_ms);
                names_lower.push(dto.name.to_ascii_lowercase());
                exclude_ids.insert(dto.id.to_string());
                prev_deleted_pairs.push((dto.id.clone(), prev_del));
                dto.deleted_at_ms = None;
                dto.updated_at_ms = now_ms;
                dto.version = dto.version.saturating_add(1);
                to_restore.push(dto);
            }
        }
        if to_restore.is_empty() {
            return Ok(Vec::new());
        }

        let conflicts = SalesChannelRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &names_lower,
            &exclude_ids,
        )
        .await?;
        if let Some(first) = conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!(
                    "Cannot restore sales channel '{first}': active channel already uses that name"
                ),
            });
        }

        let restore_ids: Vec<SalesChannelId> = to_restore.iter().map(|c| c.id.clone()).collect();
        let mut stmts = Vec::new();
        for chunk in restore_ids.chunks(QUERY_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut params: Vec<SqlValue> = Vec::with_capacity(2 + chunk.len());
            params.push(now_ms.into());
            params.push((&ctx.shop_id).into());
            for id in chunk {
                params.push(id.into());
            }
            stmts.push(SqlStmt::new(
                format!(
                    "UPDATE sales_channels SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1
                     WHERE shop_id = ? AND id IN ({placeholders}) AND deleted_at_ms IS NOT NULL"
                ),
                params,
            ));
        }
        for (sc_id, prev_del) in prev_deleted_pairs {
            for table in [
                "product_sales_channels",
                "sales_channel_stock_locations",
                "api_key_sales_channels",
                "channel_pixels",
            ] {
                stmts.push(SqlStmt::new(
                    format!(
                        "UPDATE {table} SET deleted_at_ms = NULL WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms = ?"
                    ),
                    vec![(&ctx.shop_id).into(), (&sc_id).into(), prev_del.into()],
                ));
            }
        }

        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            CASCADE_CHUNK_SIZE,
            OutboxMutation::named(
                "sales_channel.restored",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": restore_ids }),
            ),
            now_ms,
        )
        .await?;

        Ok(to_restore)
    }

    pub async fn delete_sales_channels_permanent(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: &[SalesChannelId],
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "delete")?;
        let unique = dedup_typed_ids(ids);
        if unique.is_empty() {
            return Ok(());
        }

        assert_no_default_channels(store, &ctx.shop_id, &unique).await?;

        let mut stmts = Vec::new();
        for chunk in unique.chunks(QUERY_IN_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push((&ctx.shop_id).into());
            for id in chunk {
                params.push(id.into());
            }
            for table in [
                "product_sales_channels",
                "sales_channel_stock_locations",
                "api_key_sales_channels",
                "channel_pixels",
                "live_funnel_counters",
            ] {
                stmts.push(SqlStmt::new(
                    format!("DELETE FROM {table} WHERE shop_id = ? AND sales_channel_id IN ({placeholders})"),
                    params.clone(),
                ));
            }
            stmts.push(SqlStmt::new(
                format!("DELETE FROM sales_channels WHERE shop_id = ? AND id IN ({placeholders})"),
                params,
            ));
        }

        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            CASCADE_CHUNK_SIZE,
            OutboxMutation::named(
                "sales_channel.deleted_permanent",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": unique }),
            ),
            now_ms,
        )
        .await
    }
}

async fn assert_no_default_channels(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    candidate_ids: &[SalesChannelId],
) -> Result<(), EngineError> {
    let in_use =
        SalesChannelRepository::find_default_channels_in_use(store, shop_id, candidate_ids).await?;
    if !in_use.is_empty() {
        let joined: Vec<String> = in_use.iter().map(ToString::to_string).collect();
        return Err(EngineError::Validation {
            code: "CANNOT_DELETE_DEFAULT_SALES_CHANNEL",
            message: format!("Cannot delete default sales channel(s): {}", joined.join(", ")),
        });
    }
    let dom_bound =
        SalesChannelRepository::find_domain_channels_in_use(store, shop_id, candidate_ids).await?;
    if !dom_bound.is_empty() {
        let joined: Vec<String> = dom_bound.iter().map(ToString::to_string).collect();
        return Err(EngineError::Validation {
            code: "CANNOT_DELETE_DOMAIN_SALES_CHANNEL",
            message: format!(
                "Cannot delete sales channel(s) bound to active store domains: {}",
                joined.join(", ")
            ),
        });
    }
    Ok(())
}
