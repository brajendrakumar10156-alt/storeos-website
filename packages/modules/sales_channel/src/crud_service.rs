//! Multi-tenant CRUD, selector updates, idempotent default creation, and upsert batch for `storeos-sales-channel`.

use crate::models::{
    CreateSalesChannelInput, SalesChannelDto, SalesChannelFilter, SalesChannelKind,
    SalesChannelSelector, UpdateSalesChannelInput, UpsertSalesChannelInput,
};
use crate::repository::{opt_sql, SalesChannelRepository};
use crate::validators::{
    normalize_channel_description, normalize_channel_name, normalize_limit_offset,
    validate_channel_metadata,
};
use serde_json::Map;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, PaginatedResponse, RequestContext, SalesChannelId,
};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

const WRITE_CHUNK_SIZE: usize = 30;

pub struct SalesChannelCrudService;

impl SalesChannelCrudService {
    pub async fn create_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateSalesChannelInput,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        let mut created = Self::create_sales_channels(store, sink, ctx, vec![req], now_ms).await?;
        created.pop().ok_or_else(|| {
            EngineError::Permanent("Single sales channel creation returned empty list".to_string())
        })
    }

    pub async fn create_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<CreateSalesChannelInput>,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "create")?;
        if inputs.is_empty() {
            return Ok(Vec::new());
        }

        let mut prepared = Vec::with_capacity(inputs.len());
        let mut seen_lower = HashSet::with_capacity(inputs.len());
        let mut lower_names = Vec::with_capacity(inputs.len());

        for req in inputs {
            let name = normalize_channel_name(&req.name)?;
            let lower = name.to_ascii_lowercase();
            if !seen_lower.insert(lower.clone()) {
                return Err(EngineError::Conflict {
                    message: format!("Duplicate sales channel name '{name}' in request batch"),
                });
            }
            lower_names.push(lower);
            let description = normalize_channel_description(req.description.as_deref())?;
            let meta_val = validate_channel_metadata(&req.metadata)?;
            let meta_json = serde_json::to_string(&meta_val)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;

            let id = SalesChannelId::new();
            let dto = SalesChannelDto {
                id: id.clone(),
                shop_id: ctx.shop_id.clone(),
                name,
                description,
                channel_kind: req.channel_kind,
                is_disabled: req.is_disabled,
                metadata: req.metadata,
                location_ids: Vec::new(),
                product_ids: Vec::new(),
                api_key_ids: Vec::new(),
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: None,
            };
            prepared.push((dto, meta_json));
        }

        let conflicts = SalesChannelRepository::find_active_name_conflicts(
            store,
            &ctx.shop_id,
            &lower_names,
            &HashSet::new(),
        )
        .await?;
        if let Some(first_conflict) = conflicts.first() {
            return Err(EngineError::Conflict {
                message: format!("Sales channel with name '{first_conflict}' already exists"),
            });
        }

        let mut stmts = Vec::with_capacity(prepared.len());
        let mut out_dtos = Vec::with_capacity(prepared.len());
        for (dto, meta_json) in prepared {
            stmts.push(SqlStmt::new(
                "INSERT INTO sales_channels (id, shop_id, name, description, channel_kind, is_disabled, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&dto.id).into(),
                    (&dto.shop_id).into(),
                    dto.name.clone().into(),
                    opt_sql(dto.description.as_deref()),
                    dto.channel_kind.as_str().into(),
                    dto.is_disabled.into(),
                    meta_json.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            out_dtos.push(dto);
        }

        let created_ids: Vec<SalesChannelId> = out_dtos.iter().map(|c| c.id.clone()).collect();
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "sales_channel.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": created_ids }),
            ),
            now_ms,
        )
        .await?;

        Ok(out_dtos)
    }

    pub async fn create_default_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        default_input: Option<CreateSalesChannelInput>,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "create")?;
        let existing = Self::list_sales_channels(
            store,
            ctx,
            SalesChannelFilter {
                take: Some(1),
                ..Default::default()
            },
        )
        .await?;
        if let Some(first) = existing.into_iter().next() {
            return Ok(first);
        }
        let req = default_input.unwrap_or_else(|| CreateSalesChannelInput {
            name: "Default Sales Channel".to_string(),
            description: Some("Created by StoreOS".to_string()),
            channel_kind: SalesChannelKind::Webshop,
            is_disabled: false,
            metadata: Map::new(),
        });
        Self::create_sales_channel(store, sink, ctx, req, now_ms).await
    }

    pub async fn retrieve_sales_channel(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &SalesChannelId,
        with_deleted: bool,
        include_links: bool,
    ) -> Result<SalesChannelDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let mut dto = SalesChannelRepository::find_by_id(store, &ctx.shop_id, id, with_deleted)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "sales_channel".to_string(),
                id: id.to_string(),
            })?;
        if include_links {
            SalesChannelRepository::attach_links(
                store,
                &ctx.shop_id,
                std::slice::from_mut(&mut dto),
            )
            .await?;
        }
        Ok(dto)
    }

    pub async fn list_sales_channels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: SalesChannelFilter,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let (_, limit, offset) = normalize_limit_offset(filter.take, filter.skip)?;
        let (items, _) =
            SalesChannelRepository::list_and_count(store, &ctx.shop_id, &filter, limit, offset)
                .await?;
        Ok(items)
    }

    pub async fn list_and_count_sales_channels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: SalesChannelFilter,
    ) -> Result<PaginatedResponse<SalesChannelDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "sales_channel", "read")?;
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip)?;
        let (items, count) =
            SalesChannelRepository::list_and_count(store, &ctx.shop_id, &filter, limit, offset)
                .await?;
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn update_sales_channel(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &SalesChannelId,
        req: UpdateSalesChannelInput,
        now_ms: i64,
    ) -> Result<SalesChannelDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        let current = Self::retrieve_sales_channel(store, ctx, id, false, false).await?;
        if let Some(expected_ver) = req.expected_version
            && current.version != expected_ver
        {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale sales_channel version: expected {expected_ver}, found {}",
                    current.version
                ),
            });
        }

        let (updated_dto, stmt) =
            build_single_update(store, ctx, &current, &req, now_ms).await?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "sales_channel.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": [&updated_dto.id] }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent sales_channel update detected".to_string(),
            });
        }
        Ok(updated_dto)
    }

    pub async fn update_by_selector(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        selector: SalesChannelSelector,
        req: UpdateSalesChannelInput,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        let targets =
            SalesChannelRepository::find_by_selector(store, &ctx.shop_id, &selector).await?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        if targets.len() > 1 && req.name.is_some() {
            return Err(EngineError::Conflict {
                message: "Cannot assign identical unique name across multiple sales channels"
                    .to_string(),
            });
        }

        let mut updated_dtos = Vec::with_capacity(targets.len());
        let mut stmts = Vec::with_capacity(targets.len());
        for cur in &targets {
            let (dto, stmt) = build_single_update(store, ctx, cur, &req, now_ms).await?;
            updated_dtos.push(dto);
            stmts.push(stmt);
        }
        let ids: Vec<SalesChannelId> = updated_dtos.iter().map(|d| d.id.clone()).collect();
        SalesChannelRepository::commit_chunked_batches(
            store,
            sink,
            ctx,
            stmts,
            WRITE_CHUNK_SIZE,
            OutboxMutation::named(
                "sales_channel.updated",
                serde_json::json!({ "shop_id": ctx.shop_id, "ids": ids }),
            ),
            now_ms,
        )
        .await?;
        Ok(updated_dtos)
    }

    pub async fn upsert_sales_channels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        inputs: Vec<UpsertSalesChannelInput>,
        now_ms: i64,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "sales_channel", "update")?;
        let mut to_create = Vec::new();
        let mut to_update = Vec::new();

        for item in inputs {
            if let Some(id) = item.id {
                to_update.push((
                    id,
                    UpdateSalesChannelInput {
                        expected_version: item.expected_version,
                        name: item.name,
                        description: item.description,
                        channel_kind: item.channel_kind,
                        is_disabled: item.is_disabled,
                        metadata: item.metadata,
                    },
                ));
            } else {
                let name = item.name.ok_or_else(|| EngineError::Validation {
                    code: "MISSING_CHANNEL_NAME",
                    message: "Sales channel name is required when upserting a new record"
                        .to_string(),
                })?;
                to_create.push(CreateSalesChannelInput {
                    name,
                    description: item.description.flatten(),
                    channel_kind: item.channel_kind.unwrap_or_default(),
                    is_disabled: item.is_disabled.unwrap_or(false),
                    metadata: item.metadata.unwrap_or_default(),
                });
            }
        }

        let mut results = Vec::with_capacity(to_create.len() + to_update.len());
        if !to_create.is_empty() {
            results.extend(Self::create_sales_channels(store, sink, ctx, to_create, now_ms).await?);
        }
        for (id, upd) in to_update {
            results.push(Self::update_sales_channel(store, sink, ctx, &id, upd, now_ms).await?);
        }
        Ok(results)
    }
}

async fn build_single_update(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    current: &SalesChannelDto,
    req: &UpdateSalesChannelInput,
    now_ms: i64,
) -> Result<(SalesChannelDto, SqlStmt), EngineError> {
    let next_name = match req.name.as_deref() {
        Some(n) => {
            let cleaned = normalize_channel_name(n)?;
            if !cleaned.eq_ignore_ascii_case(&current.name) {
                let mut excl = HashSet::new();
                excl.insert(current.id.to_string());
                let conflicts = SalesChannelRepository::find_active_name_conflicts(
                    store,
                    &ctx.shop_id,
                    &[cleaned.to_ascii_lowercase()],
                    &excl,
                )
                .await?;
                if !conflicts.is_empty() {
                    return Err(EngineError::Conflict {
                        message: format!("Sales channel with name '{cleaned}' already exists"),
                    });
                }
            }
            cleaned
        }
        None => current.name.clone(),
    };
    let next_desc = match &req.description {
        Some(opt) => normalize_channel_description(opt.as_deref())?,
        None => current.description.clone(),
    };
    let next_kind = req.channel_kind.unwrap_or(current.channel_kind);
    let next_disabled = req.is_disabled.unwrap_or(current.is_disabled);
    let next_meta = req.metadata.clone().unwrap_or_else(|| current.metadata.clone());
    let meta_val = validate_channel_metadata(&next_meta)?;
    let meta_json = serde_json::to_string(&meta_val)
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

    let stmt = SqlStmt::new(
        "UPDATE sales_channels
         SET name = ?, description = ?, channel_kind = ?, is_disabled = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
        vec![
            next_name.clone().into(),
            opt_sql(next_desc.as_deref()),
            next_kind.as_str().into(),
            next_disabled.into(),
            meta_json.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&current.id).into(),
            current.version.into(),
        ],
    );

    Ok((
        SalesChannelDto {
            id: current.id.clone(),
            shop_id: current.shop_id.clone(),
            name: next_name,
            description: next_desc,
            channel_kind: next_kind,
            is_disabled: next_disabled,
            metadata: next_meta,
            location_ids: current.location_ids.clone(),
            product_ids: current.product_ids.clone(),
            api_key_ids: current.api_key_ids.clone(),
            version: current.version.saturating_add(1),
            created_at_ms: current.created_at_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        },
        stmt,
    ))
}
