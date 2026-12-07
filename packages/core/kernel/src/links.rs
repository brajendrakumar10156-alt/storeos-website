//! Decoupled `LinkRegistry`: zero cross-module SQL FKs, pivot link metadata,
//! boot-time validation, and cycle-safe BFS cascade soft-delete / restore plans.

use crate::types::EngineError;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// Declares a decoupled cross-module relationship between independent module tables.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkDefinition {
    pub primary_module: String,
    pub primary_key: String,
    pub foreign_module: String,
    pub foreign_key: String,
    pub pivot_table: Option<String>,
    pub is_list: bool,
    pub delete_cascade: bool,
    pub filterable: bool,
}

impl LinkDefinition {
    pub fn try_new(
        primary_module: impl Into<String>,
        primary_key: impl Into<String>,
        foreign_module: impl Into<String>,
        foreign_key: impl Into<String>,
        delete_cascade: bool,
    ) -> Result<Self, EngineError> {
        let pm = validate_link_ident("primary_module", &primary_module.into())?;
        let pk = validate_link_ident("primary_key", &primary_key.into())?;
        let fm = validate_link_ident("foreign_module", &foreign_module.into())?;
        let fk = validate_link_ident("foreign_key", &foreign_key.into())?;
        Ok(Self {
            primary_module: pm,
            primary_key: pk,
            foreign_module: fm,
            foreign_key: fk,
            pivot_table: None,
            is_list: false,
            delete_cascade,
            filterable: true,
        })
    }

    pub fn with_pivot(mut self, pivot_table: impl Into<String>, is_list: bool) -> Result<Self, EngineError> {
        self.pivot_table = Some(validate_link_ident("pivot_table", &pivot_table.into())?);
        self.is_list = is_list;
        Ok(self)
    }
}

/// Cascade work item scheduled for downstream module `soft_delete` or `restore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CascadeTarget {
    pub module: String,
    pub key: String,
    pub pivot_table: Option<String>,
    pub ids: Vec<String>,
}

/// Central registry maintaining module boundaries while supporting cascade & cross-module joins.
#[derive(Debug, Default)]
pub struct LinkRegistry {
    edges: HashMap<String, Vec<LinkDefinition>>,
}

impl LinkRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, def: LinkDefinition) -> Result<(), EngineError> {
        let list = self.edges.entry(def.primary_module.clone()).or_default();
        let duplicate = list.iter().any(|existing| {
            existing.primary_key == def.primary_key
                && existing.foreign_module == def.foreign_module
                && existing.foreign_key == def.foreign_key
        });
        if duplicate {
            return Err(EngineError::Conflict {
                message: format!(
                    "Duplicate link: {}:{} -> {}:{}",
                    def.primary_module, def.primary_key, def.foreign_module, def.foreign_key
                ),
            });
        }
        list.push(def);
        Ok(())
    }

    pub fn links_from(&self, primary_module: &str) -> &[LinkDefinition] {
        self.edges.get(primary_module).map_or(&[], Vec::as_slice)
    }

    /// Plans cycle-safe BFS downstream cascade work items for `soft_delete` and `restore`.
    pub fn plan_cascade(&self, root_module: &str, root_ids: Vec<String>) -> Vec<CascadeTarget> {
        let mut plan = Vec::new();
        let mut visited: HashSet<(String, String)> = HashSet::new();
        let mut queue: VecDeque<(String, Vec<String>)> = VecDeque::new();

        for id in &root_ids {
            visited.insert((root_module.to_string(), id.clone()));
        }
        queue.push_back((root_module.to_string(), root_ids));

        while let Some((module, ids)) = queue.pop_front() {
            let Some(links) = self.edges.get(&module) else {
                continue;
            };
            for link in links {
                if !link.delete_cascade {
                    continue;
                }
                let next_ids: Vec<String> = ids
                    .iter()
                    .filter(|id| visited.insert((link.foreign_module.clone(), (*id).clone())))
                    .cloned()
                    .collect();

                if !next_ids.is_empty() {
                    plan.push(CascadeTarget {
                        module: link.foreign_module.clone(),
                        key: link.foreign_key.clone(),
                        pivot_table: link.pivot_table.clone(),
                        ids: next_ids.clone(),
                    });
                    queue.push_back((link.foreign_module.clone(), next_ids));
                }
            }
        }
        plan
    }
}

pub(crate) fn validate_link_ident(field: &'static str, raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(EngineError::Validation {
            code: "INVALID_LINK_IDENTIFIER",
            message: format!("Link identifier '{field}' must be lowercase ASCII snake_case"),
        });
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn link_registry_blocks_duplicates_and_prevents_cascade_cycles() {
        let mut reg = LinkRegistry::new();
        let l1 = LinkDefinition::try_new("product", "id", "variant", "product_id", true)
            .expect("l1")
            .with_pivot("product_variant_link", true)
            .expect("pivot");
        let l2 = LinkDefinition::try_new("variant", "id", "product", "variant_id", true)
            .expect("cycle back-edge");

        reg.register(l1.clone()).expect("reg l1");
        reg.register(l2).expect("reg l2");
        assert!(matches!(reg.register(l1), Err(EngineError::Conflict { .. })));

        // Cycle product -> variant -> product must NOT revisit root ("product", "prod_01")!
        let plan = reg.plan_cascade("product", vec!["prod_01".to_string()]);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan.first().expect("step 1").module, "variant");
    }
}
