//! Soft-delete (releasing assigned countries per workflow semantics), restore with active-name
//! conflict guard, and idempotent payment-provider diff synchronization for `storeos-region`.

use crate::crud_service::RegionCrudService;
use crate::models::{
    RegionDto, RegionFilter, RegionPaymentProviderLinkDto, SyncRegionPaymentProvidersInput,
    SyncRegionPaymentProvidersOutcome,
};
use crate::repository::RegionRepository;
use crate::validators::sanitize_provider_ids;
use std::collections::HashSet;
use storeos_kernel::db::SqlStmt;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, RegionId, RegionPaymentProviderId, RequestContext, ShopId,
};
use storeos_mod_common::{dedup_typed_ids, guard_write, OutboxMutation};

pub struct RegionLifecycleAndLinksService;

impl RegionLifecycleAndLinksService {
    /// Soft-deletes regions, blocks deleting the store's active `default_region_id`,
    /// atomically releases assigned `region_countries.region_id = NULL`, and soft-deletes provider links.
    pub async fn soft_delete_regions(
        store: &dyn storeos_kernel::db::SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: Vec<RegionId>,
        protected_default_region_id: Option<&RegionId>,
        now_ms: i64,
    ) -> Result<Vec<RegionId>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "delete")?;
        let unique_ids = dedup_typed_ids(&ids);
        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(default_id) = protected_default_region_id
            && unique_ids.iter().any(|id| id == default_id)
        {
            return Err(EngineError::Conflict {
                message: format!("Cannot delete store default region '{}'", default_id),
            });
        }

        let mut stmts = Vec::with_capacity(unique_ids.len() * 3);
        for id in &unique_ids {
            let _ = RegionCrudService::retrieve_region(store, ctx, id, false).await?;
            stmts.push(SqlStmt::new(
                "UPDATE regions SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE region_countries SET region_id = NULL, updated_at_ms = ? WHERE shop_id = ? AND region_id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
            stmts.push(SqlStmt::new(
                "UPDATE region_payment_providers SET deleted_at_ms = ? WHERE shop_id = ? AND region_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
        }

        RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.deleted",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": unique_ids }),
            ),
            now_ms,
        )
        .await?;

        Ok(unique_ids)
    }

    pub async fn restore_regions(
        store: &dyn storeos_kernel::db::SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ids: Vec<RegionId>,
        now_ms: i64,
    ) -> Result<Vec<RegionDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "update")?;
        let unique_ids = dedup_typed_ids(&ids);
        if unique_ids.is_empty() {
            return Ok(Vec::new());
        }

        let all = RegionRepository::list_and_count_regions(
            store,
            &ctx.shop_id,
            &RegionFilter {
                ids: unique_ids.clone(),
                with_deleted: true,
                priority_sort: false,
                take: Some(50),
                skip: 0,
                ..Default::default()
            },
            false,
        )
        .await?
        .items;

        if all.len() != unique_ids.len() {
            return Err(EngineError::NotFound {
                entity: "region".to_string(),
                id: "restore_batch".to_string(),
            });
        }

        let lower_names: Vec<String> = all.iter().map(|r| r.name.to_ascii_lowercase()).collect();
        let exclude_ids: HashSet<String> = all.iter().map(|r| r.id.to_string()).collect();
        let conflicts = RegionRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &lower_names,
            &exclude_ids,
        )
        .await?;
        if let Some(conflict) = conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Cannot restore region: active name '{conflict}' already exists"),
            });
        }

        let mut stmts = Vec::with_capacity(all.len() * 2);
        let mut out = Vec::with_capacity(all.len());
        for mut reg in all {
            let prev_del = reg.deleted_at_ms;
            stmts.push(SqlStmt::new(
                "UPDATE regions SET deleted_at_ms = NULL, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NOT NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&reg.id).into()],
            ));
            if let Some(del_ts) = prev_del {
                stmts.push(SqlStmt::new(
                    "UPDATE region_payment_providers SET deleted_at_ms = NULL WHERE shop_id = ? AND region_id = ? AND deleted_at_ms = ?",
                    vec![(&ctx.shop_id).into(), (&reg.id).into(), del_ts.into()],
                ));
            }
            reg.deleted_at_ms = None;
            reg.updated_at_ms = now_ms;
            reg.version += 1;
            out.push(reg);
        }

        RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.restored",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": unique_ids }),
            ),
            now_ms,
        )
        .await?;

        Ok(out)
    }

    pub async fn sync_payment_providers(
        store: &dyn storeos_kernel::db::SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: SyncRegionPaymentProvidersInput,
        now_ms: i64,
    ) -> Result<SyncRegionPaymentProvidersOutcome, EngineError> {
        guard_write(ctx, &ctx.shop_id, "region", "update")?;
        let current = RegionCrudService::retrieve_region(store, ctx, &req.region_id, false).await?;
        let desired =
            sanitize_provider_ids(&req.payment_providers, "INVALID_PAYMENT_PROVIDER_ID")?;
        let default_pid = match req.default_provider_id.as_deref() {
            Some(raw) => {
                let clean = sanitize_provider_ids(&[raw.to_string()], "INVALID_PAYMENT_PROVIDER_ID")?
                    .into_iter()
                    .next();
                if let Some(ref pid) = clean
                    && !desired.iter().any(|d| d == pid)
                {
                    return Err(EngineError::Validation {
                        code: "DEFAULT_PROVIDER_NOT_LINKED",
                        message: format!(
                            "Default payment provider '{pid}' must be included in region payment_providers"
                        ),
                    });
                }
                clean
            }
            None => desired.first().cloned(),
        };

        let current_set: HashSet<&str> = current
            .payment_provider_links
            .iter()
            .map(|l| l.payment_provider_id.as_str())
            .collect();
        let desired_set: HashSet<&str> = desired.iter().map(String::as_str).collect();

        let removed: Vec<String> = current
            .payment_provider_links
            .iter()
            .filter(|l| !desired_set.contains(l.payment_provider_id.as_str()))
            .map(|l| l.payment_provider_id.clone())
            .collect();
        let added: Vec<String> = desired
            .iter()
            .filter(|pid| !current_set.contains(pid.as_str()))
            .cloned()
            .collect();

        let (stmts, _) = build_sync_payment_providers_stmts(
            &ctx.shop_id,
            &current.id,
            &current.payment_provider_links,
            &desired,
            default_pid.as_deref(),
            now_ms,
        );

        RegionRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "region.payment_providers_synced",
                serde_json::json!({
                    "shop_id": ctx.shop_id,
                    "region_id": current.id,
                    "added": added,
                    "removed": removed,
                }),
            ),
            now_ms,
        )
        .await?;

        Ok(SyncRegionPaymentProvidersOutcome {
            region_id: current.id,
            added,
            removed,
            active_providers: desired,
        })
    }
}

pub fn build_sync_payment_providers_stmts(
    shop_id: &ShopId,
    region_id: &RegionId,
    existing: &[RegionPaymentProviderLinkDto],
    desired: &[String],
    default_pid: Option<&str>,
    now_ms: i64,
) -> (Vec<SqlStmt>, Vec<RegionPaymentProviderLinkDto>) {
    let desired_set: HashSet<&str> = desired.iter().map(String::as_str).collect();
    let existing_set: HashSet<&str> = existing
        .iter()
        .map(|l| l.payment_provider_id.as_str())
        .collect();

    let effective_default = default_pid.or_else(|| desired.first().map(String::as_str));
    let mut stmts = Vec::new();

    for link in existing {
        if !desired_set.contains(link.payment_provider_id.as_str()) {
            stmts.push(SqlStmt::new(
                "UPDATE region_payment_providers SET deleted_at_ms = ? WHERE shop_id = ? AND region_id = ? AND payment_provider_id = ? AND deleted_at_ms IS NULL",
                vec![
                    now_ms.into(),
                    shop_id.into(),
                    region_id.into(),
                    link.payment_provider_id.as_str().into(),
                ],
            ));
        }
    }

    let mut out_links = Vec::with_capacity(desired.len());
    for (idx, pid) in desired.iter().enumerate() {
        let is_default = effective_default == Some(pid.as_str());
        let order = u32::try_from(idx).unwrap_or(u32::MAX);
        if existing_set.contains(pid.as_str()) {
            stmts.push(SqlStmt::new(
                "UPDATE region_payment_providers SET is_default = ?, display_order = ? WHERE shop_id = ? AND region_id = ? AND payment_provider_id = ? AND deleted_at_ms IS NULL",
                vec![
                    is_default.into(),
                    i64::from(order).into(),
                    shop_id.into(),
                    region_id.into(),
                    pid.as_str().into(),
                ],
            ));
        } else {
            let link_id = RegionPaymentProviderId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO region_payment_providers (id, shop_id, region_id, payment_provider_id, is_default, display_order, created_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&link_id).into(),
                    shop_id.into(),
                    region_id.into(),
                    pid.as_str().into(),
                    is_default.into(),
                    i64::from(order).into(),
                    now_ms.into(),
                ],
            ));
        }
        out_links.push(RegionPaymentProviderLinkDto {
            payment_provider_id: pid.clone(),
            is_default,
            display_order: order,
        });
    }

    (stmts, out_links)
}
