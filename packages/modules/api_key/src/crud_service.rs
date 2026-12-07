//! CRUD & Sales-Channel scoping queries/mutations for `storeos-api-key`.

use crate::models::{
    ApiKeyDto, ApiKeyType, CreateApiKeyInput, CreatedApiKey, ListApiKeysFilter, UpdateApiKeyInput,
};
use crate::repository::ApiKeyRepository;
use crate::token::{generate_token_material_for_env, validate_allowed_origins_for_env};
use serde_json::{Map, Value};
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    reject_pci_or_bank_json, Actor, ApiKeyId, EngineError, PageSize, PaginatedResponse,
    RequestContext, UlidId, MAX_OFFSET,
};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, require_non_empty, OutboxMutation};

pub struct ApiKeyCrudService;

impl ApiKeyCrudService {
    pub async fn create_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateApiKeyInput,
        now_ms: i64,
    ) -> Result<CreatedApiKey, EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "create")?;
        let title = require_non_empty(&req.title, "INVALID_API_KEY_TITLE", "API key title", 120)?;
        let created_by = match &ctx.actor {
            Actor::MerchantMember { user_id, .. } | Actor::PlatformAdmin { user_id } => {
                user_id.to_string()
            }
            Actor::SecretApiKey { key_id, .. } => format!("api_key:{key_id}"),
            _ => {
                return Err(EngineError::Forbidden {
                    resource: "api_key".to_string(),
                    operation: "actor_cannot_create_api_key".to_string(),
                });
            }
        };
        let is_live = req.is_live.unwrap_or(true);
        let origins = if req.key_type == ApiKeyType::Publishable {
            validate_allowed_origins_for_env(&req.allowed_origins, is_live)?
        } else {
            Vec::new()
        };
        let domain_ids = if req.key_type == ApiKeyType::Publishable {
            dedup_ids(&req.allowed_domain_ids)
        } else {
            Vec::new()
        };
        let meta_json = encode_meta(&req.metadata)?;
        let origins_json =
            serde_json::to_string(&origins).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let domain_ids_json = serde_json::to_string(
            &domain_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
        )
        .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let channels = dedup_ids(&req.sales_channel_ids);

        let mat = generate_token_material_for_env(req.key_type, is_live)?;
        let id = ApiKeyId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO api_keys (id, shop_id, token_hash, salt, lookup_sha256, redacted, title, type, allowed_origins_json, allowed_domain_ids_json, last_used_at_ms, created_by, revoked_by, revoked_at_ms, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, NULL, NULL, ?, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                mat.stored_token_or_hash.into(),
                mat.salt.into(),
                mat.lookup_sha256.into(),
                mat.redacted.clone().into(),
                title.clone().into(),
                req.key_type.as_str().into(),
                origins_json.into(),
                domain_ids_json.into(),
                created_by.clone().into(),
                meta_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];

        for sc in &channels {
            stmts.push(SqlStmt::new(
                "INSERT INTO api_key_sales_channels (id, shop_id, api_key_id, sales_channel_id, created_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, NULL)
                 ON CONFLICT(shop_id, api_key_id, sales_channel_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                vec![
                    UlidId::new().into(),
                    (&ctx.shop_id).into(),
                    (&id).into(),
                    sc.into(),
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
                "api_key.created",
                serde_json::json!({ "id": id, "type": req.key_type.as_str() }),
            ),
            now_ms,
        )
        .await?;

        let dto_token = match req.key_type {
            ApiKeyType::Publishable => Some(mat.raw_token.expose_secret().to_string()),
            ApiKeyType::Secret => None,
        };

        Ok(CreatedApiKey {
            api_key: ApiKeyDto {
                id,
                shop_id: ctx.shop_id.clone(),
                token: dto_token,
                redacted: mat.redacted,
                title,
                key_type: req.key_type,
                allowed_origins: origins,
                allowed_domain_ids: domain_ids,
                sales_channel_ids: channels,
                last_used_at_ms: None,
                created_by,
                revoked_by: None,
                revoked_at_ms: None,
                metadata: req.metadata,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
            },
            raw_token: mat.raw_token,
        })
    }

    pub async fn retrieve_api_key(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
    ) -> Result<ApiKeyDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "api_key", "read")?;
        ApiKeyRepository::find_by_id(store, &ctx.shop_id, key_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "api_key".to_string(),
                id: key_id.to_string(),
            })
    }

    pub async fn list_api_keys(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListApiKeysFilter,
        now_ms: i64,
    ) -> Result<Vec<ApiKeyDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "api_key", "read")?;
        let (_, limit, offset) = normalize_page(&filter)?;
        ApiKeyRepository::list_keys(store, &ctx.shop_id, &filter, limit, offset, now_ms).await
    }

    pub async fn list_and_count_api_keys(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: ListApiKeysFilter,
        now_ms: i64,
    ) -> Result<PaginatedResponse<ApiKeyDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "api_key", "read")?;
        let (page, limit, offset) = normalize_page(&filter)?;
        let items =
            ApiKeyRepository::list_keys(store, &ctx.shop_id, &filter, limit, offset, now_ms).await?;
        let count = ApiKeyRepository::count_keys(store, &ctx.shop_id, &filter, now_ms).await?;
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn update_api_key(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        key_id: &ApiKeyId,
        req: UpdateApiKeyInput,
        now_ms: i64,
    ) -> Result<ApiKeyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "api_key", "update")?;
        let cur = Self::retrieve_api_key(store, ctx, key_id).await?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Stale api_key version: expected {}, found {}",
                    req.expected_version, cur.version
                ),
            });
        }
        let next_title = match req.title {
            Some(ref t) => require_non_empty(t, "INVALID_API_KEY_TITLE", "API key title", 120)?,
            None => cur.title,
        };
        let is_live = cur.redacted.starts_with("pk_liv") || cur.redacted.starts_with("sk_liv");
        let next_origins = match req.allowed_origins {
            Some(ref raw_origins) if cur.key_type == ApiKeyType::Publishable => {
                validate_allowed_origins_for_env(raw_origins, is_live)?
            }
            Some(_) => Vec::new(),
            None => cur.allowed_origins,
        };
        let next_domain_ids = match req.allowed_domain_ids {
            Some(ref ids) if cur.key_type == ApiKeyType::Publishable => dedup_ids(ids),
            Some(_) => Vec::new(),
            None => cur.allowed_domain_ids,
        };
        let next_meta = req.metadata.unwrap_or(cur.metadata);
        let meta_json = encode_meta(&next_meta)?;
        let origins_json = serde_json::to_string(&next_origins)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let domain_ids_json = serde_json::to_string(
            &next_domain_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        )
        .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![SqlStmt::new(
            "UPDATE api_keys SET title = ?, allowed_origins_json = ?, allowed_domain_ids_json = ?, metadata_json = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_title.clone().into(),
                origins_json.into(),
                domain_ids_json.into(),
                meta_json.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                key_id.into(),
                req.expected_version.into(),
            ],
        )];

        let next_channels = if let Some(ref sc_list) = req.sales_channel_ids {
            let dedup = dedup_ids(sc_list);
            stmts.push(SqlStmt::new(
                "UPDATE api_key_sales_channels SET deleted_at_ms = ? WHERE shop_id = ? AND api_key_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), key_id.into()],
            ));
            for sc in &dedup {
                stmts.push(SqlStmt::new(
                    "INSERT INTO api_key_sales_channels (id, shop_id, api_key_id, sales_channel_id, created_at_ms, deleted_at_ms)
                     VALUES (?, ?, ?, ?, ?, NULL)
                     ON CONFLICT(shop_id, api_key_id, sales_channel_id) WHERE deleted_at_ms IS NULL DO NOTHING",
                    vec![
                        UlidId::new().into(),
                        (&ctx.shop_id).into(),
                        key_id.into(),
                        sc.into(),
                        now_ms.into(),
                    ],
                ));
            }
            dedup
        } else {
            cur.sales_channel_ids
        };

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("api_key.updated", serde_json::json!({ "id": key_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent api_key update detected".to_string(),
            });
        }

        Ok(ApiKeyDto {
            id: cur.id,
            shop_id: cur.shop_id,
            token: cur.token,
            redacted: cur.redacted,
            title: next_title,
            key_type: cur.key_type,
            allowed_origins: next_origins,
            allowed_domain_ids: next_domain_ids,
            sales_channel_ids: next_channels,
            last_used_at_ms: cur.last_used_at_ms,
            created_by: cur.created_by,
            revoked_by: cur.revoked_by,
            revoked_at_ms: cur.revoked_at_ms,
            metadata: next_meta,
            version: req.expected_version + 1,
            created_at_ms: cur.created_at_ms,
            updated_at_ms: now_ms,
        })
    }
}

fn encode_meta(meta: &Map<String, Value>) -> Result<String, EngineError> {
    let val = Value::Object(meta.clone());
    reject_pci_or_bank_json(&val)?;
    serde_json::to_string(&val).map_err(|e| EngineError::Permanent(e.to_string()))
}

pub(crate) fn dedup_ids<T: Eq + std::hash::Hash + Clone>(raw: &[T]) -> Vec<T> {
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for id in raw {
        if seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    out
}

fn normalize_page(filter: &ListApiKeysFilter) -> Result<(PageSize, i64, i64), EngineError> {
    if filter.skip > MAX_OFFSET {
        return Err(EngineError::Validation {
            code: "OFFSET_TOO_LARGE",
            message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
        });
    }
    let page = match filter.take {
        Some(v) => PageSize::try_new(v)?,
        None => PageSize::DEFAULT,
    };
    let off = i64::try_from(filter.skip).map_err(|_| EngineError::MathOverflow)?;
    Ok((page, i64::from(page.get()), off))
}
