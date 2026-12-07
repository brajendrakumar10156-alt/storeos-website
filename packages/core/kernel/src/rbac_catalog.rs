//! Declarative permission catalog validation (`rbac_catalog`).

use crate::types::EngineError;
use std::collections::{HashMap, HashSet};

/// Declarative permission catalog node with boot-time dependency validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionDefinition {
    pub key: &'static str,
    pub group: &'static str,
    pub rights: &'static [&'static str],
    pub requires: &'static [(&'static str, &'static str)],
}

/// Rejects unknown permission dependencies, missing rights, or dependency cycles at boot.
pub fn validate_permission_catalog(catalog: &[PermissionDefinition]) -> Result<(), EngineError> {
    let mut by_key: HashMap<&'static str, &PermissionDefinition> = HashMap::new();
    for def in catalog {
        if def.key.trim().is_empty() || def.group.trim().is_empty() || def.rights.is_empty() {
            return Err(EngineError::Validation {
                code: "INVALID_PERMISSION_DEF",
                message: "Permission definition requires non-empty key, group, and rights"
                    .to_string(),
            });
        }
        by_key.insert(def.key, def);
    }

    for def in catalog {
        for &(req_key, req_right) in def.requires {
            let Some(target) = by_key.get(req_key) else {
                return Err(EngineError::Validation {
                    code: "UNKNOWN_PERMISSION_DEP",
                    message: format!("Permission '{}' requires unknown '{}'", def.key, req_key),
                });
            };
            if !target.rights.contains(&req_right) {
                return Err(EngineError::Validation {
                    code: "MISSING_PERMISSION_RIGHT",
                    message: format!(
                        "Permission '{}' requires '{}:{}'",
                        def.key, req_key, req_right
                    ),
                });
            }
        }
    }

    let mut visiting = HashSet::new();
    let mut done = HashSet::new();
    for def in catalog {
        visit_perm_dep(def.key, &by_key, &mut visiting, &mut done)?;
    }
    Ok(())
}

fn visit_perm_dep<'a>(
    key: &'a str,
    by_key: &HashMap<&'static str, &'a PermissionDefinition>,
    visiting: &mut HashSet<&'a str>,
    done: &mut HashSet<&'a str>,
) -> Result<(), EngineError> {
    if done.contains(key) {
        return Ok(());
    }
    if !visiting.insert(key) {
        return Err(EngineError::Validation {
            code: "PERMISSION_DEP_CYCLE",
            message: format!("Cyclic permission dependency detected at '{key}'"),
        });
    }
    if let Some(def) = by_key.get(key) {
        for &(req_key, _) in def.requires {
            visit_perm_dep(req_key, by_key, visiting, done)?;
        }
    }
    visiting.remove(key);
    done.insert(key);
    Ok(())
}
