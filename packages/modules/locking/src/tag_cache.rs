//! Bidirectional tag-indexed Redis cache with pure-Rust `lz4_flex` compression,
//! 4 MiB decompression bomb protection, and tenant-scoped tag invalidation.

use crate::config::{
    DEFAULT_COMPRESSION_THRESHOLD_BYTES, MAX_DECOMPRESSED_CACHE_BYTES, MAX_PIPELINE_COMMANDS,
};
use crate::lua_scripts::{
    eval_multi_key_cmd, result_as_opt_string, result_as_string_list, LUA_INDEX_ENTRY_IN_TAG_SETS,
    LUA_PRUNE_EXPIRED_TAG_MEMBERS,
};
use crate::upstash::UpstashRedisClient;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use lz4_flex::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::rc::Rc;
use storeos_kernel::locking::ensure_valid_ttl;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{EdgeCacheKey, EngineError, ShopId};

const CLEAR_SCAN_BATCH_SIZE: usize = 250;
const MAX_TAG_SCAN_ITERATIONS: usize = 20;
const TAG_INDEX_TTL_BUFFER_SECS: u64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCacheOptions {
    pub auto_invalidate: bool,
}

impl Default for TagCacheOptions {
    fn default() -> Self {
        Self {
            auto_invalidate: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredCacheRecord {
    compressed: bool,
    payload: String,
    auto_invalidate: bool,
}

/// Tag-indexed cache layered atop `UpstashRedisClient`, partitioning tags strictly by `ShopId`.
pub struct RedisTagCache {
    redis: Rc<UpstashRedisClient>,
    compression_threshold_bytes: usize,
}

impl RedisTagCache {
    pub fn new(redis: Rc<UpstashRedisClient>) -> Self {
        Self {
            redis,
            compression_threshold_bytes: DEFAULT_COMPRESSION_THRESHOLD_BYTES,
        }
    }

    pub fn with_compression_threshold(mut self, threshold_bytes: usize) -> Self {
        self.compression_threshold_bytes = threshold_bytes.max(64);
        self
    }

    fn entry_key(&self, shop_id: &ShopId, cache_key: &EdgeCacheKey) -> String {
        let digest = sha256_hex(cache_key.as_url_str().as_bytes());
        self.redis
            .prefixed_key(&format!("tcache:{shop_id}:entry:{digest}"))
    }

    fn reverse_tags_key(&self, entry_redis_key: &str) -> String {
        let digest = sha256_hex(entry_redis_key.as_bytes());
        self.redis.prefixed_key(&format!("tcache:rtags:{digest}"))
    }

    fn forward_tag_key(&self, shop_id: &ShopId, raw_tag: &str) -> Result<(String, String), EngineError> {
        let clean = raw_tag.trim();
        if clean.is_empty() || clean == "*" || clean.len() > 256 {
            return Err(EngineError::Validation {
                code: "INVALID_CACHE_TAG",
                message: "Cache tag must be 1..=256 chars and cannot be global wildcard '*'"
                    .to_string(),
            });
        }
        let hashed_tag = sha256_hex(format!("{shop_id}:{clean}").as_bytes());
        let key = self
            .redis
            .prefixed_key(&format!("tcache:{shop_id}:tag:{hashed_tag}"));
        Ok((hashed_tag, key))
    }

    pub async fn get_json(
        &self,
        shop_id: &ShopId,
        cache_key: &EdgeCacheKey,
    ) -> Result<Option<Value>, EngineError> {
        let rkey = self.entry_key(shop_id, cache_key);
        let fail_open = self.redis.config().cache_fail_open_on_transient;
        let res = match self.redis.exec_pipeline(&[json!(["GET", rkey])]).await {
            Ok(r) => r,
            Err(err) if fail_open && err.is_transient() => return Ok(None),
            Err(err) => return Err(err),
        };
        let slot0 = res
            .first()
            .ok_or_else(|| EngineError::Transient("Missing Redis tag-cache GET slot".to_string()))?;
        let Some(raw_json) = result_as_opt_string(slot0)? else {
            return Ok(None);
        };
        decode_stored_record(&raw_json)
    }

    pub async fn set_json(
        &self,
        shop_id: &ShopId,
        cache_key: &EdgeCacheKey,
        data: &Value,
        ttl_secs: Option<u64>,
        tags: &[&str],
        options: TagCacheOptions,
    ) -> Result<(), EngineError> {
        let effective_ttl = match ttl_secs {
            Some(t) => ensure_valid_ttl(t)?,
            None => self.redis.config().default_cache_ttl_secs,
        };
        let encoded_record = encode_stored_record(
            data,
            self.compression_threshold_bytes,
            options.auto_invalidate,
        )?;
        let rkey = self.entry_key(shop_id, cache_key);

        let mut cmds: Vec<Value> = Vec::with_capacity(6);
        cmds.push(json!(["SET", rkey, encoded_record, "EX", effective_ttl]));

        if !tags.is_empty() {
            let tag_ttl = effective_ttl.saturating_add(TAG_INDEX_TTL_BUFFER_SECS);
            let rtags_key = self.reverse_tags_key(&rkey);
            let mut forward_keys = Vec::with_capacity(tags.len());
            let mut seen_hashes = HashSet::with_capacity(tags.len());

            for raw_tag in tags {
                let (hashed, fkey) = self.forward_tag_key(shop_id, raw_tag)?;
                if seen_hashes.insert(hashed) {
                    forward_keys.push(fkey);
                }
            }

            if !forward_keys.is_empty() {
                let mut sadd_cmd = Vec::with_capacity(2 + forward_keys.len());
                sadd_cmd.push(json!("SADD"));
                sadd_cmd.push(json!(rtags_key));
                for fk in &forward_keys {
                    sadd_cmd.push(json!(fk));
                }
                cmds.push(Value::Array(sadd_cmd));
                cmds.push(json!(["EXPIRE", rtags_key, tag_ttl]));
                cmds.push(eval_multi_key_cmd(
                    LUA_INDEX_ENTRY_IN_TAG_SETS,
                    &forward_keys,
                    &[json!(rkey), json!(tag_ttl)],
                ));
            }
        }

        let fail_open = self.redis.config().cache_fail_open_on_transient;
        if let Err(err) = self.redis.exec_pipeline(&cmds).await {
            if fail_open && err.is_transient() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub async fn clear_key(
        &self,
        shop_id: &ShopId,
        cache_key: &EdgeCacheKey,
    ) -> Result<(), EngineError> {
        let rkey = self.entry_key(shop_id, cache_key);
        self.delete_entries(&[rkey]).await
    }

    pub async fn clear_tags(
        &self,
        shop_id: &ShopId,
        tags: &[&str],
        auto_only: bool,
    ) -> Result<usize, EngineError> {
        if tags.is_empty() {
            return Ok(0);
        }
        let mut candidate_keys = Vec::new();
        let mut seen = HashSet::new();

        for raw_tag in tags {
            let (_, fkey) = self.forward_tag_key(shop_id, raw_tag)?;
            let mut cursor = "0".to_string();
            for _ in 0..MAX_TAG_SCAN_ITERATIONS {
                let scan_res = self
                    .redis
                    .exec_pipeline(&[json!([
                        "SSCAN",
                        fkey,
                        cursor,
                        "COUNT",
                        CLEAR_SCAN_BATCH_SIZE
                    ])])
                    .await?;
                let slot0 = scan_res.first().ok_or_else(|| {
                    EngineError::Transient("Missing SSCAN response slot".to_string())
                })?;
                let (next_cursor, members) = parse_scan_tuple(slot0)?;
                cursor = next_cursor;

                if !members.is_empty() {
                    let mut prune_keys = Vec::with_capacity(1 + members.len());
                    prune_keys.push(fkey.clone());
                    prune_keys.extend(members);

                    let prune_res = self
                        .redis
                        .exec_pipeline(&[eval_multi_key_cmd(
                            LUA_PRUNE_EXPIRED_TAG_MEMBERS,
                            &prune_keys,
                            &[],
                        )])
                        .await?;
                    let live_slot = prune_res.first().ok_or_else(|| {
                        EngineError::Transient("Missing prune response slot".to_string())
                    })?;
                    for live in result_as_string_list(live_slot)? {
                        if seen.insert(live.clone()) {
                            candidate_keys.push(live);
                        }
                    }
                }
                if cursor == "0" {
                    break;
                }
            }
        }

        if candidate_keys.is_empty() {
            return Ok(0);
        }

        let keys_to_delete = if auto_only {
            self.filter_auto_invalidate_keys(&candidate_keys).await?
        } else {
            candidate_keys
        };
        let count = keys_to_delete.len();
        self.delete_entries(&keys_to_delete).await?;
        Ok(count)
    }

    async fn filter_auto_invalidate_keys(
        &self,
        keys: &[String],
    ) -> Result<Vec<String>, EngineError> {
        let mut selected = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(MAX_PIPELINE_COMMANDS) {
            let cmds: Vec<Value> = chunk.iter().map(|k| json!(["GET", k])).collect();
            let vals = self.redis.exec_pipeline(&cmds).await?;
            for (k, val) in chunk.iter().zip(vals.iter()) {
                match result_as_opt_string(val)? {
                    Some(raw) => match serde_json::from_str::<StoredCacheRecord>(&raw) {
                        Ok(rec) if !rec.auto_invalidate => continue,
                        _ => selected.push(k.clone()),
                    },
                    None => selected.push(k.clone()),
                }
            }
        }
        Ok(selected)
    }

    async fn delete_entries(&self, entry_keys: &[String]) -> Result<(), EngineError> {
        if entry_keys.is_empty() {
            return Ok(());
        }
        for chunk in entry_keys.chunks(MAX_PIPELINE_COMMANDS / 2) {
            let rtag_keys: Vec<String> = chunk.iter().map(|k| self.reverse_tags_key(k)).collect();
            let smembers_cmds: Vec<Value> =
                rtag_keys.iter().map(|rk| json!(["SMEMBERS", rk])).collect();
            let tag_sets_res = self.redis.exec_pipeline(&smembers_cmds).await?;

            let mut cleanup_cmds = Vec::with_capacity(MAX_PIPELINE_COMMANDS);
            for ((ek, rk), tag_slot) in chunk
                .iter()
                .zip(rtag_keys.iter())
                .zip(tag_sets_res.iter())
            {
                let fkeys = result_as_string_list(tag_slot)?;
                for fk in fkeys {
                    cleanup_cmds.push(json!(["SREM", fk, ek]));
                }
                cleanup_cmds.push(json!(["UNLINK", rk]));
                cleanup_cmds.push(json!(["UNLINK", ek]));
                if cleanup_cmds.len() >= MAX_PIPELINE_COMMANDS - 4 {
                    self.redis.exec_pipeline(&cleanup_cmds).await?;
                    cleanup_cmds.clear();
                }
            }
            if !cleanup_cmds.is_empty() {
                self.redis.exec_pipeline(&cleanup_cmds).await?;
            }
        }
        Ok(())
    }
}

fn encode_stored_record(
    data: &Value,
    threshold_bytes: usize,
    auto_invalidate: bool,
) -> Result<String, EngineError> {
    let serialized = serde_json::to_string(data)
        .map_err(|e| EngineError::Permanent(format!("Cache JSON serialize failed: {e}")))?;
    if serialized.len() > MAX_DECOMPRESSED_CACHE_BYTES {
        return Err(EngineError::Validation {
            code: "CACHE_PAYLOAD_TOO_LARGE",
            message: format!(
                "Cache entry size {} exceeds max {MAX_DECOMPRESSED_CACHE_BYTES} bytes",
                serialized.len()
            ),
        });
    }
    let rec = if serialized.len() >= threshold_bytes {
        let compressed = compress_prepend_size(serialized.as_bytes());
        StoredCacheRecord {
            compressed: true,
            payload: STANDARD.encode(compressed),
            auto_invalidate,
        }
    } else {
        StoredCacheRecord {
            compressed: false,
            payload: serialized,
            auto_invalidate,
        }
    };
    serde_json::to_string(&rec)
        .map_err(|e| EngineError::Permanent(format!("Cache envelope serialize failed: {e}")))
}

fn decode_stored_record(raw: &str) -> Result<Option<Value>, EngineError> {
    let rec: StoredCacheRecord = match serde_json::from_str(raw) {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    let json_text = if rec.compressed {
        let compressed = STANDARD
            .decode(rec.payload.as_bytes())
            .map_err(|_| EngineError::Transient("Corrupt compressed cache base64".to_string()))?;
        if compressed.len() < 4 {
            return Err(EngineError::Transient(
                "Corrupt compressed cache length header".to_string(),
            ));
        }
        let header_slice = compressed
            .get(..4)
            .ok_or_else(|| EngineError::Transient("Missing LZ4 header".to_string()))?;
        let mut hdr = [0_u8; 4];
        hdr.copy_from_slice(header_slice);
        let declared_len = usize::try_from(u32::from_le_bytes(hdr)).unwrap_or(usize::MAX);
        if declared_len > MAX_DECOMPRESSED_CACHE_BYTES {
            return Err(EngineError::Validation {
                code: "CACHE_DECOMPRESSED_TOO_LARGE",
                message: "Compressed cache payload exceeds 4 MiB decompression guard".to_string(),
            });
        }
        let plain_bytes = decompress_size_prepended(&compressed).map_err(|e| {
            EngineError::Transient(format!("LZ4 cache decompression failed: {e}"))
        })?;
        String::from_utf8(plain_bytes).map_err(|e| {
            EngineError::Transient(format!("Non-UTF8 decompressed cache value: {e}"))
        })?
    } else {
        rec.payload
    };
    let parsed: Value = serde_json::from_str(&json_text)
        .map_err(|e| EngineError::Transient(format!("Corrupt cached JSON value: {e}")))?;
    Ok(Some(parsed))
}

fn parse_scan_tuple(slot: &Value) -> Result<(String, Vec<String>), EngineError> {
    let arr = slot.as_array().ok_or_else(|| {
        EngineError::Transient(format!("Expected SSCAN tuple array, got: {slot}"))
    })?;
    let next_cursor = arr
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| EngineError::Transient("SSCAN response missing cursor".to_string()))?
        .to_string();
    let members_val = arr
        .get(1)
        .ok_or_else(|| EngineError::Transient("SSCAN response missing member array".to_string()))?;
    let members = result_as_string_list(members_val)?;
    Ok((next_cursor, members))
}
