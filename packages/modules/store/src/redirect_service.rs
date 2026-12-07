//! Per-store URL redirects & slug rewrite resolver blocking open redirects and loops.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::sanitize::normalize_host_with_port;
use storeos_kernel::types::{EngineError, RequestContext, ShopId, StoreRedirectId};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, row_bool, row_i64, row_str, row_typed_id,
    sanitize_route_path, OutboxMutation,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedirectMatchMode {
    #[default]
    Exact,
    Prefix,
}

impl RedirectMatchMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "EXACT",
            Self::Prefix => "PREFIX",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "EXACT" => Ok(Self::Exact),
            "PREFIX" => Ok(Self::Prefix),
            _ => Err(EngineError::Validation {
                code: "INVALID_REDIRECT_MATCH_MODE",
                message: format!("Unknown redirect match_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreRedirectDto {
    pub id: StoreRedirectId,
    pub shop_id: ShopId,
    pub source_path: String,
    pub target_path: String,
    pub redirect_code: u16,
    pub match_mode: RedirectMatchMode,
    pub auto_generated: bool,
    pub is_active: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateStoreRedirectInput {
    pub source_path: String,
    pub target_path: String,
    pub redirect_code: u16,
    pub match_mode: Option<RedirectMatchMode>,
    #[serde(default)]
    pub auto_generated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRewriteDto {
    pub redirect_id: StoreRedirectId,
    pub target_path: String,
    pub redirect_code: u16,
    pub requires_auth_recheck: bool,
}

pub struct StoreRedirectService;

impl StoreRedirectService {
    pub async fn create_redirect(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateStoreRedirectInput,
        verified_hosts: &[String],
        now_ms: i64,
    ) -> Result<StoreRedirectDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_redirect", "create")?;
        if !matches!(req.redirect_code, 301 | 302 | 308 | 404 | 410) {
            return Err(EngineError::Validation {
                code: "INVALID_REDIRECT_CODE",
                message: "Redirect code must be 301, 302, 308, 404, or 410".to_string(),
            });
        }
        let source = sanitize_route_path(&req.source_path, "INVALID_REDIRECT_SOURCE")?;
        let target = validate_safe_target(&req.target_path, verified_hosts)?;
        if source == target {
            return Err(EngineError::Validation {
                code: "REDIRECT_LOOP",
                message: "Redirect source_path and target_path cannot be identical".to_string(),
            });
        }
        let mode = req.match_mode.unwrap_or_default();
        let dup = store
            .query_one_opt(
                "SELECT id FROM store_redirects WHERE shop_id = ? AND source_path = ? AND deleted_at_ms IS NULL AND is_active = 1 LIMIT 1",
                vec![(&ctx.shop_id).into(), source.clone().into()],
            )
            .await?;
        if dup.is_some() {
            return Err(EngineError::Conflict {
                message: format!("Active redirect already exists for '{source}'"),
            });
        }

        let id = StoreRedirectId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO store_redirects
             (id, shop_id, source_path, target_path, redirect_code, match_mode, auto_generated, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, 1, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                source.clone().into(),
                target.clone().into(),
                i64::from(req.redirect_code).into(),
                mode.as_str().into(),
                req.auto_generated.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "store_redirect.created",
                serde_json::json!({ "id": id, "source": source, "target": target }),
            ),
            now_ms,
        )
        .await?;

        Self::list_redirects(store, ctx)
            .await?
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "store_redirect".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_redirects(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<StoreRedirectDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_redirect", "read")?;
        Self::list_active_for_shop(store, &ctx.shop_id).await
    }

    pub(crate) async fn list_active_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<StoreRedirectDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM store_redirects WHERE shop_id = ? AND deleted_at_ms IS NULL AND is_active = 1 ORDER BY LENGTH(source_path) DESC LIMIT 200",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_redirect_row).collect()
    }

    pub fn match_path(redirects: &[StoreRedirectDto], req_path: &str) -> Option<ResolvedRewriteDto> {
        let norm_req = sanitize_route_path(req_path, "INVALID_PATH").ok()?;
        for rule in redirects {
            if !rule.is_active {
                continue;
            }
            match rule.match_mode {
                RedirectMatchMode::Exact if rule.source_path == norm_req => {
                    return Some(ResolvedRewriteDto {
                        redirect_id: rule.id.clone(),
                        target_path: rule.target_path.clone(),
                        redirect_code: rule.redirect_code,
                        requires_auth_recheck: true,
                    });
                }
                RedirectMatchMode::Prefix
                    if norm_req == rule.source_path
                        || (rule.source_path != "/"
                            && norm_req.starts_with(&format!("{}/", rule.source_path))) =>
                {
                    let suffix = &norm_req[rule.source_path.len()..];
                    let target = format!("{}{suffix}", rule.target_path.trim_end_matches('/'));
                    return Some(ResolvedRewriteDto {
                        redirect_id: rule.id.clone(),
                        target_path: if target.is_empty() { "/".to_string() } else { target },
                        redirect_code: rule.redirect_code,
                        requires_auth_recheck: true,
                    });
                }
                _ => {}
            }
        }
        None
    }

    pub async fn soft_delete_redirect(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &StoreRedirectId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_redirect", "delete")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE store_redirects SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            )],
            OutboxMutation::named("store_redirect.deleted", serde_json::json!({ "id": id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "store_redirect".to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }
}

fn validate_safe_target(raw: &str, verified_hosts: &[String]) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.contains(['\\', '\r', '\n']) {
        return Err(EngineError::Validation {
            code: "INVALID_REDIRECT_TARGET",
            message: "Redirect target empty, oversized, or contains unsafe characters".to_string(),
        });
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return Ok(trimmed.to_string());
    }
    let Some(after_https) = trimmed.strip_prefix("https://") else {
        return Err(EngineError::Validation {
            code: "UNSAFE_OPEN_REDIRECT",
            message: "Redirect target must be a store relative path '/' or https:// verified store domain".to_string(),
        });
    };
    let host_part = after_https.split('/').next().unwrap_or("");
    let parsed_host = normalize_host_with_port(host_part)?;
    if !verified_hosts
        .iter()
        .any(|v| v.eq_ignore_ascii_case(&parsed_host.hostname))
    {
        return Err(EngineError::Validation {
            code: "UNSAFE_OPEN_REDIRECT",
            message: format!("External redirect host '{}' is not a verified domain of this store", parsed_host.hostname),
        });
    }
    Ok(trimmed.to_string())
}

fn decode_redirect_row(row: &Map<String, Value>) -> Result<StoreRedirectDto, EngineError> {
    let code = u16::try_from(row_i64(row, "redirect_code")?)
        .map_err(|_| EngineError::Permanent("Invalid redirect_code".into()))?;
    Ok(StoreRedirectDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        source_path: row_str(row, "source_path")?,
        target_path: row_str(row, "target_path")?,
        redirect_code: code,
        match_mode: RedirectMatchMode::parse(&row_str(row, "match_mode")?)?,
        auto_generated: row_bool(row, "auto_generated")?,
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
