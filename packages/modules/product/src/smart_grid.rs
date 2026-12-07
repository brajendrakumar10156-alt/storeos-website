//! Smart Grid Views (`Grid | Kanban | Gallery | Calendar`), `property_labels`,
//! and Live Excel batch cell edits (`apply_live_grid_edits`) for `storeos-product`.

use crate::pim_service::load_custom_schema_fields;
use crate::products_service::{opt_i64_val, opt_own_val};
use crate::validators::{validate_custom_fields_against_schema, validate_mrp_opt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, Paise, ProductId, RequestContext, ShopId, SmartViewConfigId};
use storeos_mod_common::{
    clean_metadata_map, commit_with_outbox, guard_read, guard_write, require_non_empty, row_bool,
    row_i64, row_json_map, row_opt_i64, row_opt_str, row_str, row_typed_id, validate_country_iso2_opt,
    validate_hs_code_opt, OutboxMutation,
};

pub const SMART_GRID_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS smart_view_configs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        entity_scope TEXT NOT NULL DEFAULT 'PRODUCT',
        name TEXT NOT NULL,
        view_mode TEXT NOT NULL DEFAULT 'GRID',
        is_active INTEGER NOT NULL DEFAULT 0,
        configuration_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_smart_views_shop_scope ON smart_view_configs(shop_id, entity_scope, updated_at_ms DESC) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS property_labels (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        entity_scope TEXT NOT NULL DEFAULT 'PRODUCT',
        property_key TEXT NOT NULL,
        display_label TEXT NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_property_labels_unique ON property_labels(shop_id, entity_scope, LOWER(property_key)) WHERE deleted_at_ms IS NULL",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SmartViewMode {
    Grid,
    Kanban,
    Gallery,
    Calendar,
}

impl SmartViewMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "GRID",
            Self::Kanban => "KANBAN",
            Self::Gallery => "GALLERY",
            Self::Calendar => "CALENDAR",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "GRID" => Ok(Self::Grid),
            "KANBAN" => Ok(Self::Kanban),
            "GALLERY" => Ok(Self::Gallery),
            "CALENDAR" => Ok(Self::Calendar),
            other => Err(EngineError::Validation {
                code: "INVALID_VIEW_MODE",
                message: format!("View mode must be GRID, KANBAN, GALLERY, or CALENDAR, got '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SmartViewConfigDto {
    pub id: SmartViewConfigId,
    pub shop_id: ShopId,
    pub entity_scope: String,
    pub name: String,
    pub view_mode: SmartViewMode,
    pub is_active: bool,
    pub configuration: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyLabelDto {
    pub property_key: String,
    pub display_label: String,
    pub entity_scope: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveSmartViewInput {
    pub entity_scope: String,
    pub name: String,
    pub view_mode: SmartViewMode,
    #[serde(default)]
    pub set_active: bool,
    #[serde(default)]
    pub configuration: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertPropertyLabelInput {
    pub entity_scope: String,
    pub property_key: String,
    pub display_label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveGridCellEditInput {
    pub product_id: ProductId,
    pub expected_version: i64,
    pub title: Option<String>,
    pub mrp_minor: Option<Option<Paise>>,
    pub hs_code: Option<Option<String>>,
    pub origin_country: Option<Option<String>>,
    pub custom_fields_patch: Option<Map<String, Value>>,
}

fn normalize_scope(raw: &str) -> Result<String, EngineError> {
    let up = raw.trim().to_ascii_uppercase();
    match up.as_str() {
        "PRODUCT" | "VARIANT" | "ORDER" | "CUSTOMER" | "INVENTORY" => Ok(up),
        _ => Err(EngineError::Validation {
            code: "INVALID_VIEW_ENTITY_SCOPE",
            message: "Smart grid scope must be PRODUCT, VARIANT, ORDER, CUSTOMER, or INVENTORY".to_string(),
        }),
    }
}

fn validate_label_key(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty()
        || clean.len() > 48
        || !clean.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(EngineError::Validation {
            code: "INVALID_PROPERTY_KEY",
            message: "Property key must be 1..=48 snake_case characters".to_string(),
        });
    }
    Ok(clean)
}

fn decode_view_row(row: &Map<String, Value>) -> Result<SmartViewConfigDto, EngineError> {
    Ok(SmartViewConfigDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        entity_scope: row_str(row, "entity_scope")?,
        name: row_str(row, "name")?,
        view_mode: SmartViewMode::parse(&row_str(row, "view_mode")?)?,
        is_active: row_bool(row, "is_active")?,
        configuration: row_json_map(row, "configuration_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub struct SmartGridService;

impl SmartGridService {
    pub async fn save_view_config(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: SaveSmartViewInput,
        now_ms: i64,
    ) -> Result<SmartViewConfigDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "smart_view", "write")?;
        let scope = normalize_scope(&req.entity_scope)?;
        let name = require_non_empty(&req.name, "INVALID_VIEW_NAME", "View name", 80)?;
        let (_, cfg_json) = clean_metadata_map(Some(req.configuration))?;
        let id = SmartViewConfigId::new();
        let mut stmts = Vec::new();
        if req.set_active {
            stmts.push(SqlStmt::new(
                "UPDATE smart_view_configs SET is_active = 0, updated_at_ms = ? WHERE shop_id = ? AND entity_scope = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), scope.clone().into()],
            ));
        }
        stmts.push(SqlStmt::new(
            "INSERT INTO smart_view_configs (id, shop_id, entity_scope, name, view_mode, is_active, configuration_json, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                scope.into(),
                name.into(),
                req.view_mode.as_str().into(),
                if req.set_active { 1_i64 } else { 0_i64 }.into(),
                cfg_json.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("smart_view.saved", json!({ "view_id": id.as_str() })),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, entity_scope, name, view_mode, is_active, configuration_json, created_at_ms, updated_at_ms FROM smart_view_configs WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Saved smart view missing".to_string()))?;
        decode_view_row(&row)
    }

    pub async fn list_view_configs(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        entity_scope: &str,
    ) -> Result<Vec<SmartViewConfigDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "smart_view", "read")?;
        let scope = normalize_scope(entity_scope)?;
        let res = store
            .query_all(
                "SELECT id, shop_id, entity_scope, name, view_mode, is_active, configuration_json, created_at_ms, updated_at_ms FROM smart_view_configs WHERE shop_id = ? AND entity_scope = ? AND deleted_at_ms IS NULL ORDER BY is_active DESC, updated_at_ms DESC LIMIT 50",
                vec![(&ctx.shop_id).into(), scope.into()],
            )
            .await?;
        res.rows.iter().map(decode_view_row).collect()
    }

    pub async fn upsert_property_label(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        req: UpsertPropertyLabelInput,
        now_ms: i64,
    ) -> Result<PropertyLabelDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "smart_view", "write")?;
        let scope = normalize_scope(&req.entity_scope)?;
        let key = validate_label_key(&req.property_key)?;
        let label = require_non_empty(&req.display_label, "INVALID_LABEL", "Display label", 64)?;
        let id = SmartViewConfigId::new();
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO property_labels (id, shop_id, entity_scope, property_key, display_label, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL) ON CONFLICT(shop_id, entity_scope, LOWER(property_key)) WHERE deleted_at_ms IS NULL DO UPDATE SET display_label = excluded.display_label, updated_at_ms = excluded.updated_at_ms",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    scope.clone().into(),
                    key.clone().into(),
                    label.clone().into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(PropertyLabelDto {
            property_key: key,
            display_label: label,
            entity_scope: scope,
            updated_at_ms: now_ms,
        })
    }

    pub async fn list_property_labels(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        entity_scope: &str,
    ) -> Result<Vec<PropertyLabelDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "smart_view", "read")?;
        let scope = normalize_scope(entity_scope)?;
        let res = store
            .query_all(
                "SELECT property_key, display_label, entity_scope, updated_at_ms FROM property_labels WHERE shop_id = ? AND entity_scope = ? AND deleted_at_ms IS NULL ORDER BY property_key ASC LIMIT 100",
                vec![(&ctx.shop_id).into(), scope.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(|r| {
                Ok(PropertyLabelDto {
                    property_key: row_str(r, "property_key")?,
                    display_label: row_str(r, "display_label")?,
                    entity_scope: row_str(r, "entity_scope")?,
                    updated_at_ms: row_i64(r, "updated_at_ms")?,
                })
            })
            .collect()
    }

    /// Applies Live Excel inline cell edits (`title`, `mrp_minor`, `hs_code`, `origin_country`, `custom_fields`)
    /// with OCC version enforcement & Schema Compiler validation in one atomic outbox batch.
    pub async fn apply_live_grid_edits(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        edits: Vec<LiveGridCellEditInput>,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        if edits.is_empty() || edits.len() > 40 || edits.len() + 2 > MAX_D1_BATCH_STATEMENTS {
            return Err(EngineError::Validation {
                code: "INVALID_LIVE_GRID_BATCH",
                message: "Live Excel edit batch requires 1..=40 product rows".to_string(),
            });
        }
        let schema = load_custom_schema_fields(store, &ctx.shop_id, "PRODUCT").await?;
        let mut stmts = Vec::with_capacity(edits.len());

        let mut unique_ids = Vec::with_capacity(edits.len());
        let mut seen = HashMap::<String, ()>::with_capacity(edits.len());
        for edit in &edits {
            if seen.insert(edit.product_id.to_string(), ()).is_none() {
                unique_ids.push(&edit.product_id);
            }
        }
        let ph = vec!["?"; unique_ids.len()].join(", ");
        let mut fetch_params: Vec<SqlValue> = Vec::with_capacity(1 + unique_ids.len());
        fetch_params.push((&ctx.shop_id).into());
        for pid in &unique_ids {
            fetch_params.push((*pid).into());
        }
        let batch_sql = format!(
            "SELECT id, title, mrp_minor, hs_code, origin_country, custom_fields_json, version FROM products WHERE shop_id = ? AND deleted_at_ms IS NULL AND id IN ({ph})"
        );
        let batch_rows = store.query_all(&batch_sql, fetch_params).await?;
        let mut row_map = HashMap::with_capacity(batch_rows.rows.len());
        for row in batch_rows.rows {
            let pid = row_str(&row, "id")?;
            row_map.insert(pid, row);
        }

        for edit in &edits {
            let row = row_map
                .get(edit.product_id.as_str())
                .ok_or_else(|| EngineError::NotFound {
                    entity: "product".to_string(),
                    id: edit.product_id.to_string(),
                })?;
            let ver = row_i64(row, "version")?;
            if ver != edit.expected_version {
                return Err(EngineError::Conflict {
                    message: format!("Product {} version conflict ({ver} != {})", edit.product_id, edit.expected_version),
                });
            }
            let title = match &edit.title {
                Some(t) => require_non_empty(t, "INVALID_TITLE", "Product title", 200)?,
                None => row_str(row, "title")?,
            };
            let mrp_minor = match edit.mrp_minor {
                Some(m) => validate_mrp_opt(m)?,
                None => row_opt_i64(row, "mrp_minor"),
            };
            let hs_code = match &edit.hs_code {
                Some(h) => validate_hs_code_opt(h.clone())?,
                None => row_opt_str(row, "hs_code"),
            };
            let country = match &edit.origin_country {
                Some(c) => validate_country_iso2_opt(c.clone())?,
                None => row_opt_str(row, "origin_country"),
            };
            let mut merged_custom = row_json_map(row, "custom_fields_json")?;
            if let Some(patch) = &edit.custom_fields_patch {
                for (k, v) in patch {
                    merged_custom.insert(k.clone(), v.clone());
                }
            }
            let (_, custom_json) = if merged_custom.is_empty() {
                (Map::new(), "{}".to_string())
            } else {
                validate_custom_fields_against_schema(Some(merged_custom), &schema)?
            };

            stmts.push(SqlStmt::new(
                "UPDATE products SET title = ?, mrp_minor = ?, hs_code = ?, origin_country = ?, custom_fields_json = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    title.into(),
                    opt_i64_val(mrp_minor),
                    opt_own_val(hs_code),
                    opt_own_val(country),
                    custom_json.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&edit.product_id).into(),
                    edit.expected_version.into(),
                ],
            ));
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("product.live_grid_updated", json!({ "rows": edits.len() })),
            now_ms,
        )
        .await?;
        for r in res.iter().take(edits.len()) {
            if r.rows_affected == 0 {
                return Err(EngineError::Conflict {
                    message: "Concurrent modification detected during live grid batch".to_string(),
                });
            }
        }
        Ok(edits.len())
    }
}
