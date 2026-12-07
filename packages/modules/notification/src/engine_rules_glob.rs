//! Zero-ReDoS Segment Glob Matcher, Credential Event Wildcard Firewall,
//! and Pre/Post Snapshot Condition Evaluator (`engine_rules_glob.rs`).

use serde_json::Value;
use storeos_kernel::types::EngineError;
use storeos_mailbox::is_credential_event;

pub const MAX_CONDITION_DEPTH: usize = 16;

pub fn matches_event_glob_safe(
    glob: &str,
    event_name: &str,
    force_credential_guard: bool,
) -> bool {
    let pat = glob.trim().to_ascii_lowercase();
    let target = event_name.trim().to_ascii_lowercase();
    if pat.is_empty() || target.is_empty() {
        return false;
    }
    let is_cred = force_credential_guard || is_credential_event(&target);
    if is_cred {
        return pat == target;
    }
    if pat == "*" || pat == "**" {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix(".*") {
        return target
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.'));
    }
    if let Some(prefix) = pat.strip_suffix('*') {
        return target.starts_with(prefix);
    }
    pat == target
}

fn resolve_dot_path<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = doc;
    for seg in path.trim().split('.') {
        if seg.is_empty() {
            continue;
        }
        cur = match cur {
            Value::Object(map) => map.get(seg)?,
            Value::Array(arr) => arr.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn eval_single_node(node: &Value, snapshot: &Value, depth: usize) -> Result<bool, EngineError> {
    if depth > MAX_CONDITION_DEPTH {
        return Err(EngineError::Validation {
            code: "RULE_CONDITION_TOO_DEEP",
            message: format!("Rule condition nesting exceeds max depth {MAX_CONDITION_DEPTH}"),
        });
    }
    if let Some(arr) = node.get("all").and_then(Value::as_array) {
        for sub in arr {
            if !eval_single_node(sub, snapshot, depth + 1)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if let Some(arr) = node.get("any").and_then(Value::as_array) {
        for sub in arr {
            if eval_single_node(sub, snapshot, depth + 1)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }

    let path = node.get("path").and_then(Value::as_str).ok_or(EngineError::Validation {
        code: "INVALID_RULE_CONDITION",
        message: "Condition node missing string 'path'".into(),
    })?;
    let op = node.get("op").and_then(Value::as_str).unwrap_or("eq");
    let expected = node.get("value").unwrap_or(&Value::Null);
    let actual = resolve_dot_path(snapshot, path);

    let res = match op {
        "exists" => actual.is_some() && !matches!(actual, Some(Value::Null)),
        "not_exists" => actual.is_none() || matches!(actual, Some(Value::Null)),
        "eq" => actual == Some(expected),
        "neq" => actual.is_some_and(|v| v != expected),
        "contains" => match (actual, expected) {
            (Some(Value::String(hay)), Value::String(needle)) => hay.contains(needle.as_str()),
            (Some(Value::Array(arr)), val) => arr.contains(val),
            _ => false,
        },
        "gt" | "gte" | "lt" | "lte" => {
            let (Some(a), Some(b)) = (
                actual.and_then(Value::as_i64),
                expected.as_i64(),
            ) else {
                return Ok(false);
            };
            match op {
                "gt" => a > b,
                "gte" => a >= b,
                "lt" => a < b,
                "lte" => a <= b,
                _ => false,
            }
        }
        other => {
            return Err(EngineError::Validation {
                code: "INVALID_CONDITION_OP",
                message: format!("Unsupported rule condition operator '{other}'"),
            });
        }
    };
    Ok(res)
}

pub fn eval_transition_conditions(
    pre_cond_json: Option<&str>,
    post_cond_json: Option<&str>,
    pre_snapshot: &Value,
    post_snapshot: &Value,
) -> Result<bool, EngineError> {
    if let Some(raw_pre) = pre_cond_json.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed: Value = serde_json::from_str(raw_pre).map_err(|e| EngineError::Validation {
            code: "INVALID_PRE_CONDITION_JSON",
            message: format!("Malformed pre_condition JSON: {e}"),
        })?;
        if !eval_single_node(&parsed, pre_snapshot, 0)? {
            return Ok(false);
        }
    }
    if let Some(raw_post) = post_cond_json.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed: Value = serde_json::from_str(raw_post).map_err(|e| EngineError::Validation {
            code: "INVALID_POST_CONDITION_JSON",
            message: format!("Malformed post_condition JSON: {e}"),
        })?;
        if !eval_single_node(&parsed, post_snapshot, 0)? {
            return Ok(false);
        }
    }
    Ok(true)
}
