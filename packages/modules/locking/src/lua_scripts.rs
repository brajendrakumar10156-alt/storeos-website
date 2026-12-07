//! Atomic Redis Lua scripts & fail-closed Upstash `/pipeline` JSON result parsers.

use serde_json::{json, Value};
use storeos_kernel::types::EngineError;

/// Owner-verified lease renewal (`GET == owner` before `EXPIRE`, preventing stale worker resurrection).
pub const LUA_EXTEND_OWNED_LOCK: &str = r#"
if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('EXPIRE', KEYS[1], tonumber(ARGV[2]))
end
return 0
"#;

/// Owner-verified lock release (`GET == owner` before `DEL`, preventing stale unlock of active worker).
pub const LUA_RELEASE_OWNED_LOCK: &str = r#"
if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

/// Atomic fixed-window rate limiter guaranteeing TTL attachment on first increment (`fail-closed`).
pub const LUA_CONSUME_FIXED_WINDOW_RATE: &str = r#"
local count = redis.call('INCR', KEYS[1])
if count == 1 then
    redis.call('EXPIRE', KEYS[1], tonumber(ARGV[1]))
else
    local ttl = redis.call('TTL', KEYS[1])
    if ttl == -1 then
        redis.call('EXPIRE', KEYS[1], tonumber(ARGV[1]))
    end
end
if count <= tonumber(ARGV[2]) then
    return 1
end
return 0
"#;

/// Indexes an entry key across tag sets while only EVER extending shared tag-set TTLs.
pub const LUA_INDEX_ENTRY_IN_TAG_SETS: &str = r#"
local ttl = tonumber(ARGV[2])
for i = 1, #KEYS do
    local existed = redis.call('EXISTS', KEYS[i]) == 1
    redis.call('SADD', KEYS[i], ARGV[1])
    if ttl <= 0 then
        redis.call('PERSIST', KEYS[i])
    else
        local current = redis.call('TTL', KEYS[i])
        if not existed or (current >= 0 and current < ttl) then
            redis.call('EXPIRE', KEYS[i], ttl)
        end
    end
end
return 1
"#;

/// Removes expired cache keys from forward tag sets and returns only still-live entry keys.
pub const LUA_PRUNE_EXPIRED_TAG_MEMBERS: &str = r#"
local live = {}
for i = 2, #KEYS do
    if redis.call('EXISTS', KEYS[i]) == 1 then
        live[#live + 1] = KEYS[i]
    else
        redis.call('SREM', KEYS[1], KEYS[i])
    end
end
return live
"#;

/// Atomic sliding-window counter using a ZSET of per-request unique tokens.
/// Returns `[allowed (1|0), remaining, retry_after_secs]`.
pub const LUA_CONSUME_SLIDING_RATE: &str = r#"
local key = KEYS[1]
local now_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local max_req = tonumber(ARGV[3])
local member = ARGV[4]
if not now_ms or not window_ms or not max_req or window_ms <= 0 or max_req <= 0 then
    return {0, 0, 1}
end
local cutoff = now_ms - window_ms
redis.call('ZREMRANGEBYSCORE', key, '-inf', cutoff)
local count = tonumber(redis.call('ZCARD', key) or 0)
if count >= max_req then
    local oldest = redis.call('ZRANGE', key, 0, 0, 'WITHSCORES')
    local retry_ms = window_ms
    if oldest and oldest[2] then
        retry_ms = math.max(1, (tonumber(oldest[2]) + window_ms) - now_ms)
    end
    local retry_secs = math.ceil(retry_ms / 1000)
    return {0, 0, retry_secs}
end
redis.call('ZADD', key, now_ms, member)
redis.call('PEXPIRE', key, window_ms + 1000)
local remaining = math.max(0, max_req - (count + 1))
return {1, remaining, math.ceil(window_ms / 1000)}
"#;

pub fn eval_single_key_cmd(script: &str, key: &str, args: &[Value]) -> Value {
    let mut cmd: Vec<Value> = Vec::with_capacity(4 + args.len());
    cmd.push(json!("EVAL"));
    cmd.push(json!(script));
    cmd.push(json!(1));
    cmd.push(json!(key));
    for arg in args {
        cmd.push(arg.clone());
    }
    Value::Array(cmd)
}

pub fn eval_multi_key_cmd(script: &str, keys: &[String], args: &[Value]) -> Value {
    let mut cmd: Vec<Value> = Vec::with_capacity(3 + keys.len() + args.len());
    cmd.push(json!("EVAL"));
    cmd.push(json!(script));
    cmd.push(json!(keys.len()));
    for k in keys {
        cmd.push(json!(k));
    }
    for arg in args {
        cmd.push(arg.clone());
    }
    Value::Array(cmd)
}

/// Validates and extracts a single pipeline slot, rejecting upstream Redis `{ "error": ... }` replies.
pub fn extract_pipeline_result(slots: &[Value], index: usize) -> Result<&Value, EngineError> {
    let slot = slots.get(index).ok_or_else(|| {
        EngineError::Transient(format!("Upstash pipeline missing response slot {index}"))
    })?;
    if let Some(err_msg) = slot.get("error").and_then(Value::as_str) {
        return Err(EngineError::Transient(format!(
            "Redis pipeline command {index} rejected: {err_msg}"
        )));
    }
    slot.get("result").ok_or_else(|| {
        EngineError::Transient(format!("Upstash pipeline slot {index} missing 'result'"))
    })
}

pub fn result_as_ok_bool(val: &Value) -> Result<bool, EngineError> {
    match val {
        Value::String(s) => Ok(s == "OK"),
        Value::Null => Ok(false),
        other => Err(EngineError::Transient(format!(
            "Unexpected Redis SET reply shape: {other}"
        ))),
    }
}

pub fn result_as_i64(val: &Value) -> Result<i64, EngineError> {
    val.as_i64().ok_or_else(|| {
        EngineError::Transient(format!("Expected integer Redis reply, got: {val}"))
    })
}

pub fn result_as_opt_string(val: &Value) -> Result<Option<String>, EngineError> {
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        Value::Number(n) => Ok(Some(n.to_string())),
        other => Err(EngineError::Transient(format!(
            "Unexpected Redis string reply shape: {other}"
        ))),
    }
}

pub fn result_as_string_list(val: &Value) -> Result<Vec<String>, EngineError> {
    match val {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(s) => out.push(s.clone()),
                    other => {
                        return Err(EngineError::Transient(format!(
                            "Expected string member in Redis array, got: {other}"
                        )));
                    }
                }
            }
            Ok(out)
        }
        other => Err(EngineError::Transient(format!(
            "Expected Redis array reply, got: {other}"
        ))),
    }
}
