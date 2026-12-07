//! Strict D1 repository & batch sales-channel hydration (`<= 85` param chunking) for `storeos-api-key`.

use crate::models::{ApiKeyDto, ApiKeyType, ListApiKeysFilter};
use serde_json::{Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::query::GraphQueryPlanner;
use storeos_kernel::types::{ApiKeyId, EngineError, SalesChannelId, ShopId, StoreDomainId};
use storeos_mod_common::{
    row_i64, row_json_map, row_opt_i64, row_opt_str, row_str, row_typed_id,
};

pub const API_KEY_COLS: &str = "id, shop_id, token_hash, redacted, title, type, allowed_origins_json, allowed_domain_ids_json, last_used_at_ms, created_by, revoked_by, revoked_at_ms, metadata_json, version, created_at_ms, updated_at_ms";

pub(crate) struct SecretCandidateRow {
    pub id: ApiKeyId,
    pub shop_id: ShopId,
    pub title: String,
    pub created_by: String,
    pub salt: String,
    pub token_hash: String,
}

pub(crate) struct PublishableLookupRow {
    pub id: ApiKeyId,
    pub shop_id: ShopId,
    pub allowed_origins: Vec<String>,
    pub allowed_domain_ids: Vec<StoreDomainId>,
    pub revoked_at_ms: Option<i64>,
}

pub struct ApiKeyRepository;

impl ApiKeyRepository {
    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        key_id: &ApiKeyId,
    ) -> Result<Option<ApiKeyDto>, EngineError> {
        let sql = format!(
            "SELECT {API_KEY_COLS} FROM api_keys WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let Some(row) = store
            .query_one_opt(&sql, vec![shop_id.into(), key_id.into()])
            .await?
        else {
            return Ok(None);
        };
        let mut dto = decode_api_key_row(&row)?;
        let mut sc_map =
            Self::load_sales_channels_for_keys(store, shop_id, std::slice::from_ref(&dto.id))
                .await?;
        dto.sales_channel_ids = sc_map.remove(&dto.id).unwrap_or_default();
        Ok(Some(dto))
    }

    pub async fn list_keys(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &ListApiKeysFilter,
        limit: i64,
        offset: i64,
        now_ms: i64,
    ) -> Result<Vec<ApiKeyDto>, EngineError> {
        let (where_sql, mut params) = build_list_where(shop_id, filter, now_ms);
        params.push(limit.into());
        params.push(offset.into());
        let sql = format!(
            "SELECT {API_KEY_COLS} FROM api_keys WHERE {where_sql} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&sql, params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        let mut key_ids = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            let dto = decode_api_key_row(row)?;
            key_ids.push(dto.id.clone());
            items.push(dto);
        }
        let mut sc_map = Self::load_sales_channels_for_keys(store, shop_id, &key_ids).await?;
        for item in &mut items {
            item.sales_channel_ids = sc_map.remove(&item.id).unwrap_or_default();
        }
        Ok(items)
    }

    pub async fn count_keys(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &ListApiKeysFilter,
        now_ms: i64,
    ) -> Result<u64, EngineError> {
        let (where_sql, params) = build_list_where(shop_id, filter, now_ms);
        let sql = format!("SELECT COUNT(*) AS cnt FROM api_keys WHERE {where_sql}");
        let row = store.query_one_opt(&sql, params).await?;
        match row {
            Some(r) => u64::try_from(row_i64(&r, "cnt")?).map_err(|_| EngineError::MathOverflow),
            None => Ok(0),
        }
    }

    pub async fn load_sales_channels_for_keys(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        key_ids: &[ApiKeyId],
    ) -> Result<HashMap<ApiKeyId, Vec<SalesChannelId>>, EngineError> {
        if key_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut map: HashMap<ApiKeyId, Vec<SalesChannelId>> = HashMap::with_capacity(key_ids.len());
        let raw_ids: Vec<String> = key_ids.iter().map(|id| id.as_str().to_string()).collect();

        for chunk in raw_ids.chunks(85) {
            for batch in GraphQueryPlanner::chunk_ids_for_in_query(chunk) {
                if batch.is_empty() {
                    continue;
                }
                let has_channels_table = store
                    .query_one_opt(
                        "SELECT 1 AS ok FROM sqlite_master WHERE type = 'table' AND name = 'sales_channels' LIMIT 1",
                        Vec::new(),
                    )
                    .await?
                    .is_some();
                let placeholders = vec!["?"; batch.len()].join(",");
                let sql = if has_channels_table {
                    format!(
                        "SELECT aksc.api_key_id, aksc.sales_channel_id
                         FROM api_key_sales_channels aksc
                         INNER JOIN sales_channels sc
                           ON sc.shop_id = aksc.shop_id
                          AND sc.id = aksc.sales_channel_id
                          AND sc.deleted_at_ms IS NULL
                          AND sc.is_disabled = 0
                         WHERE aksc.shop_id = ? AND aksc.api_key_id IN ({placeholders}) AND aksc.deleted_at_ms IS NULL
                         ORDER BY aksc.sales_channel_id ASC LIMIT 500"
                    )
                } else {
                    format!(
                        "SELECT api_key_id, sales_channel_id FROM api_key_sales_channels
                         WHERE shop_id = ? AND api_key_id IN ({placeholders}) AND deleted_at_ms IS NULL
                         ORDER BY sales_channel_id ASC LIMIT 500"
                    )
                };
                let mut params: Vec<SqlValue> = Vec::with_capacity(1 + batch.len());
                params.push(shop_id.into());
                for id in batch {
                    params.push(id.into());
                }
                let res = store.query_all(&sql, params).await?;
                for row in &res.rows {
                    let kid: ApiKeyId = row_typed_id(row, "api_key_id")?;
                    let scid: SalesChannelId = row_typed_id(row, "sales_channel_id")?;
                    map.entry(kid).or_default().push(scid);
                }
            }
        }
        Ok(map)
    }

    pub(crate) async fn find_active_secret_candidates_by_lookup(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        lookup_sha256: &str,
        redacted: &str,
        now_ms: i64,
    ) -> Result<Vec<SecretCandidateRow>, EngineError> {
        let (sql, params) = match scope_shop_id {
            Some(sid) => (
                "SELECT id, shop_id, title, created_by, salt, token_hash FROM api_keys
                 WHERE shop_id = ? AND type = 'secret'
                   AND ((lookup_sha256 = ? AND lookup_sha256 != '') OR (lookup_sha256 = '' AND redacted = ?))
                   AND deleted_at_ms IS NULL AND (revoked_at_ms IS NULL OR revoked_at_ms > ?)
                 LIMIT 100",
                vec![sid.into(), lookup_sha256.into(), redacted.into(), now_ms.into()],
            ),
            None => (
                "SELECT id, shop_id, title, created_by, salt, token_hash FROM api_keys
                 WHERE type = 'secret'
                   AND ((lookup_sha256 = ? AND lookup_sha256 != '') OR (lookup_sha256 = '' AND redacted = ?))
                   AND deleted_at_ms IS NULL AND (revoked_at_ms IS NULL OR revoked_at_ms > ?)
                 LIMIT 100",
                vec![lookup_sha256.into(), redacted.into(), now_ms.into()],
            ),
        };
        let res = store.query_all(sql, params).await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(SecretCandidateRow {
                id: row_typed_id(row, "id")?,
                shop_id: row_typed_id(row, "shop_id")?,
                title: row_str(row, "title")?,
                created_by: row_str(row, "created_by")?,
                salt: row_str(row, "salt")?,
                token_hash: row_str(row, "token_hash")?,
            });
        }
        Ok(out)
    }

    pub(crate) async fn find_active_publishable_by_token(
        store: &dyn SqlStore,
        raw_token: &str,
        now_ms: i64,
    ) -> Result<Option<PublishableLookupRow>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, allowed_origins_json, allowed_domain_ids_json, revoked_at_ms FROM api_keys
                 WHERE type = 'publishable' AND token_hash = ? AND deleted_at_ms IS NULL
                   AND (revoked_at_ms IS NULL OR revoked_at_ms > ?) LIMIT 1",
                vec![raw_token.into(), now_ms.into()],
            )
            .await?;
        match row {
            Some(ref r) => Ok(Some(PublishableLookupRow {
                id: row_typed_id(r, "id")?,
                shop_id: row_typed_id(r, "shop_id")?,
                allowed_origins: decode_string_array(
                    &row_str(r, "allowed_origins_json")?,
                    "allowed_origins_json",
                )?,
                allowed_domain_ids: decode_domain_id_array(
                    row_opt_str(r, "allowed_domain_ids_json").as_deref().unwrap_or("[]"),
                )?,
                revoked_at_ms: row_opt_i64(r, "revoked_at_ms"),
            })),
            None => Ok(None),
        }
    }
}

fn build_list_where(
    shop_id: &ShopId,
    filter: &ListApiKeysFilter,
    now_ms: i64,
) -> (String, Vec<SqlValue>) {
    let mut clauses = vec!["shop_id = ?", "deleted_at_ms IS NULL"];
    let mut params: Vec<SqlValue> = vec![shop_id.into()];
    if let Some(kt) = filter.key_type {
        clauses.push("type = ?");
        params.push(kt.as_str().into());
    }
    if !filter.include_revoked {
        clauses.push("(revoked_at_ms IS NULL OR revoked_at_ms > ?)");
        params.push(now_ms.into());
    }
    (clauses.join(" AND "), params)
}

pub(crate) fn decode_api_key_row(row: &Map<String, Value>) -> Result<ApiKeyDto, EngineError> {
    let key_type = ApiKeyType::parse(&row_str(row, "type")?)?;
    // Raw token exposed ONLY for Publishable keys; NEVER for Secret keys (`omitToken`).
    let token = match key_type {
        ApiKeyType::Publishable => Some(row_str(row, "token_hash")?),
        ApiKeyType::Secret => None,
    };
    let allowed_origins =
        decode_string_array(&row_str(row, "allowed_origins_json")?, "allowed_origins_json")?;
    let allowed_domain_ids = decode_domain_id_array(
        row_opt_str(row, "allowed_domain_ids_json")
            .as_deref()
            .unwrap_or("[]"),
    )?;
    Ok(ApiKeyDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        token,
        redacted: row_str(row, "redacted")?,
        title: row_str(row, "title")?,
        key_type,
        allowed_origins,
        allowed_domain_ids,
        sales_channel_ids: Vec::new(),
        last_used_at_ms: row_opt_i64(row, "last_used_at_ms"),
        created_by: row_str(row, "created_by")?,
        revoked_by: row_opt_str(row, "revoked_by"),
        revoked_at_ms: row_opt_i64(row, "revoked_at_ms"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn decode_string_array(raw: &str, col: &str) -> Result<Vec<String>, EngineError> {
    serde_json::from_str::<Vec<String>>(raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupted JSON array in '{col}': {e}")))
}

fn decode_domain_id_array(raw: &str) -> Result<Vec<StoreDomainId>, EngineError> {
    let strs = decode_string_array(raw, "allowed_domain_ids_json")?;
    strs.into_iter().map(|s| StoreDomainId::parse(&s)).collect()
}
