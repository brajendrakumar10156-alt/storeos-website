//! Graph query planner + `CrossModuleJoinSpec` compiled into SQL-injection-proof,
//! D1-safe (`<= 90` params, `EXISTS` subqueries) SQL & projections.

use crate::db::{SqlStmt, SqlValue, MAX_D1_SQL_PARAMS};
use crate::links::validate_link_ident;
use crate::rbac::{strip_restricted_fields, FieldFilterPolicy};
use crate::types::{Actor, EngineError, ShopId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

pub const MAX_CROSS_MODULE_JOIN_DEPTH: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryStrategy {
    Joined,
    SelectIn,
    #[default]
    Balanced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRelationEdge {
    pub field_name: String,
    pub target_module: String,
    pub foreign_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphQuerySpec {
    pub root_module: String,
    pub select_fields: Vec<String>,
    pub relations: Vec<GraphRelationEdge>,
    pub strategy: QueryStrategy,
    pub with_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationQueryPlan {
    pub relation_field: String,
    pub target_module: String,
    pub foreign_key: String,
    pub id_batches: Vec<Vec<String>>,
}

/// Safe equality filter value inside cross-module correlated `EXISTS` subqueries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetFilterOp {
    Eq(String),
    Bool(bool),
    IntEq(i64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetFilterClause {
    pub column: String,
    pub op: TargetFilterOp,
}

/// Cross-module join descriptor translating cross-module filters into correlated `EXISTS`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossModuleJoinSpec {
    pub parent_target_table: Option<String>,
    pub link_table: String,
    pub link_source_key: String,
    pub link_target_key: String,
    pub target_table: String,
    pub target_primary_key: String,
    pub target_filters: Vec<TargetFilterClause>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldProjectionSpec {
    pub include_fields: Vec<String>,
    pub exclude_fields: HashSet<String>,
    pub relations: Vec<String>,
}

/// Parses `?fields=id,title,-metadata,+variants.*` projection syntax safely.
pub fn parse_fields_spec(raw: &str) -> Result<FieldProjectionSpec, EngineError> {
    let mut spec = FieldProjectionSpec::default();
    let mut seen_rel = HashSet::new();
    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ex) = part.strip_prefix('-') {
            let clean = ex.strip_suffix(".*").unwrap_or(ex);
            validate_query_token(clean)?;
            spec.exclude_fields.insert(clean.to_string());
        } else if let Some(rel) = part.strip_prefix('+') {
            let root = rel.split('.').next().unwrap_or("").trim();
            validate_query_token(root)?;
            if seen_rel.insert(root.to_string()) {
                spec.relations.push(root.to_string());
            }
        } else if let Some((root, sub)) = part.split_once('.') {
            validate_query_token(root)?;
            if sub != "*" {
                validate_query_token(sub)?;
            }
            if seen_rel.insert(root.to_string()) {
                spec.relations.push(root.to_string());
            }
        } else {
            validate_query_token(part)?;
            spec.include_fields.push(part.to_string());
        }
    }
    Ok(spec)
}

pub struct GraphQueryPlanner;

impl GraphQueryPlanner {
    pub fn apply_projection_spec(
        actor: &Actor,
        policy: &FieldFilterPolicy,
        spec: &FieldProjectionSpec,
        row: &Value,
    ) -> Result<Value, EngineError> {
        let mut out = match row {
            Value::Object(map) => {
                let rel_set: HashSet<&str> = spec.relations.iter().map(String::as_str).collect();
                let inc_set: HashSet<&str> = spec.include_fields.iter().map(String::as_str).collect();
                let mut filtered = Map::new();
                for (k, v) in map {
                    if spec.exclude_fields.contains(k.as_str()) {
                        continue;
                    }
                    let allowed = if inc_set.is_empty() {
                        true
                    } else {
                        inc_set.contains(k.as_str()) || rel_set.contains(k.as_str())
                    };
                    if allowed {
                        filtered.insert(k.clone(), v.clone());
                    }
                }
                Value::Object(filtered)
            }
            other => other.clone(),
        };
        strip_restricted_fields(actor, policy, &[], &mut out);
        Ok(out)
    }

    pub fn chunk_ids_for_in_query(ids: &[String]) -> Vec<Vec<String>> {
        if ids.is_empty() {
            return Vec::new();
        }
        ids.chunks(MAX_D1_SQL_PARAMS).map(<[String]>::to_vec).collect()
    }

    pub fn plan_relations(spec: &GraphQuerySpec, parent_ids: &[String]) -> Vec<RelationQueryPlan> {
        let mut seen = HashSet::with_capacity(parent_ids.len());
        let unique_ids: Vec<String> = parent_ids
            .iter()
            .filter(|id| !id.trim().is_empty() && seen.insert((*id).clone()))
            .cloned()
            .collect();
        let batches = Self::chunk_ids_for_in_query(&unique_ids);
        spec.relations
            .iter()
            .map(|edge| RelationQueryPlan {
                relation_field: edge.field_name.clone(),
                target_module: edge.target_module.clone(),
                foreign_key: edge.foreign_key.clone(),
                id_batches: batches.clone(),
            })
            .collect()
    }

    /// Compiles `CrossModuleJoinSpec[]` into tenant+soft-delete safe recursive SQL `EXISTS`.
    pub fn compile_cross_module_exists(
        shop_id: &ShopId,
        root_table: &str,
        root_pk: &str,
        with_deleted: bool,
        joins: &[CrossModuleJoinSpec],
    ) -> Result<Option<SqlStmt>, EngineError> {
        if joins.is_empty() {
            return Ok(None);
        }
        if joins.len() > MAX_CROSS_MODULE_JOIN_DEPTH {
            return Err(EngineError::Validation {
                code: "JOIN_DEPTH_EXCEEDED",
                message: format!("At most {MAX_CROSS_MODULE_JOIN_DEPTH} cross-module joins allowed"),
            });
        }
        let r_table = validate_link_ident("root_table", root_table)?;
        let r_pk = validate_link_ident("root_pk", root_pk)?;

        let mut seen_targets = HashSet::new();
        for join in joins {
            let t_table = validate_link_ident("target_table", &join.target_table)?;
            if !seen_targets.insert(t_table.clone()) {
                return Err(EngineError::Validation {
                    code: "DUPLICATE_JOIN_TARGET",
                    message: format!("Target table '{t_table}' must be unique per query"),
                });
            }
        }
        for join in joins {
            if let Some(parent) = &join.parent_target_table {
                let p = validate_link_ident("parent_target_table", parent)?;
                if !seen_targets.contains(&p) {
                    return Err(EngineError::Validation {
                        code: "MISSING_JOIN_PARENT",
                        message: format!("Parent target '{p}' not declared in joins"),
                    });
                }
            }
        }

        let mut params = Vec::new();
        let mut clauses = Vec::new();
        for join in joins.iter().filter(|j| j.parent_target_table.is_none()) {
            clauses.push(build_exists_subtree(
                shop_id,
                &r_table,
                &r_pk,
                with_deleted,
                join,
                joins,
                0,
                &mut params,
            )?);
        }

        let stmt = SqlStmt::new(clauses.join(" AND "), params);
        stmt.validate()?;
        Ok(Some(stmt))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_exists_subtree(
    shop_id: &ShopId,
    parent_table: &str,
    parent_pk: &str,
    with_deleted: bool,
    join: &CrossModuleJoinSpec,
    all_joins: &[CrossModuleJoinSpec],
    depth: usize,
    params: &mut Vec<SqlValue>,
) -> Result<String, EngineError> {
    if depth >= MAX_CROSS_MODULE_JOIN_DEPTH {
        return Err(EngineError::Validation {
            code: "JOIN_DEPTH_EXCEEDED",
            message: "Cyclic or overly deep cross-module join parent chain".to_string(),
        });
    }
    let l_table = validate_link_ident("link_table", &join.link_table)?;
    let l_src = validate_link_ident("link_source_key", &join.link_source_key)?;
    let l_tgt = validate_link_ident("link_target_key", &join.link_target_key)?;
    let t_table = validate_link_ident("target_table", &join.target_table)?;
    let t_pk = validate_link_ident("target_primary_key", &join.target_primary_key)?;

    let mut predicates = vec![
        format!("{t_table}.{t_pk} = {l_table}.{l_tgt}"),
        format!("{t_table}.shop_id = ?"),
    ];
    params.push(shop_id.into());

    if !with_deleted {
        if table_supports_soft_delete(&l_table) {
            predicates.push(format!("{l_table}.deleted_at_ms IS NULL"));
        }
        if table_supports_soft_delete(&t_table) {
            predicates.push(format!("{t_table}.deleted_at_ms IS NULL"));
        }
    }
    for f in &join.target_filters {
        let col = validate_link_ident("filter_column", &f.column)?;
        predicates.push(format!("{t_table}.{col} = ?"));
        params.push(match &f.op {
            TargetFilterOp::Eq(s) => SqlValue::Text(s.clone()),
            TargetFilterOp::Bool(b) => SqlValue::Bool(*b),
            TargetFilterOp::IntEq(n) => SqlValue::Int(*n),
        });
    }
    for child in all_joins
        .iter()
        .filter(|c| c.parent_target_table.as_deref() == Some(join.target_table.as_str()))
    {
        predicates.push(build_exists_subtree(
            shop_id,
            &t_table,
            &t_pk,
            with_deleted,
            child,
            all_joins,
            depth + 1,
            params,
        )?);
    }

    Ok(format!(
        "EXISTS (SELECT 1 FROM {l_table} INNER JOIN {t_table} ON {t_table}.{t_pk} = {l_table}.{l_tgt} WHERE {l_table}.{l_src} = {parent_table}.{parent_pk} AND {})",
        predicates.join(" AND ")
    ))
}

fn table_supports_soft_delete(table: &str) -> bool {
    !matches!(
        table,
        "region_countries"
            | "store_currencies"
            | "store_locales"
            | "shop_currencies"
            | "oauth_provider_configs"
            | "otp_provider_configs"
            | "payment_provider_configs"
            | "seo_search_console_configs"
            | "live_funnel_counters"
            | "webhook_dedup_events"
    )
}

fn validate_query_token(token: &str) -> Result<(), EngineError> {
    if token.is_empty()
        || token.len() > 64
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
    {
        return Err(EngineError::Validation {
            code: "INVALID_QUERY_FIELD",
            message: format!("Unsafe field projection '{token}'"),
        });
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::types::PublishableKeyId;
    use serde_json::json;

    #[test]
    fn compiles_safe_cross_module_exists_and_redacts_projections() {
        let shop = ShopId::new();
        let join = CrossModuleJoinSpec {
            parent_target_table: None,
            link_table: "product_sales_channel".to_string(),
            link_source_key: "product_id".to_string(),
            link_target_key: "sales_channel_id".to_string(),
            target_table: "sales_channel".to_string(),
            target_primary_key: "id".to_string(),
            target_filters: vec![TargetFilterClause {
                column: "name".to_string(),
                op: TargetFilterOp::Eq("WhatsApp".to_string()),
            }],
        };

        let compiled = GraphQueryPlanner::compile_cross_module_exists(
            &shop,
            "product",
            "id",
            false,
            &[join],
        )
        .expect("compile ok")
        .expect("exists clause");
        assert!(compiled.sql.contains("EXISTS (SELECT 1 FROM product_sales_channel"));
        assert!(compiled.sql.contains("deleted_at_ms IS NULL"));
        assert_eq!(compiled.params.len(), 2);

        let spec = parse_fields_spec("id,title,-cogs_paise,+variants.*").expect("fields");
        let guest = Actor::PublishableStorefront {
            key_id: PublishableKeyId::new(),
            shop_id: shop,
            customer_id: None,
            sales_channel_id: None,
            origin: "https://shop.in".to_string(),
        };
        let row = json!({
            "id": "prod_1",
            "title": "Silk Kurta",
            "cogs_paise": 50_000,
            "gateway_secret": "leak",
            "variants": [{ "id": "var_1" }]
        });
        let filtered =
            GraphQueryPlanner::apply_projection_spec(&guest, &FieldFilterPolicy::default(), &spec, &row)
                .expect("projection");
        assert!(filtered.get("title").is_some());
        assert!(filtered.get("variants").is_some());
        assert!(filtered.get("cogs_paise").is_none());
        assert!(filtered.get("gateway_secret").is_none());
    }
}
