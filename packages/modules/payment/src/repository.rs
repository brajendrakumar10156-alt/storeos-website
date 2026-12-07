//! D1/SQLite repository layer for `storeos-payment`:
//! typed row extractors, bounded multi-filter pagination, OCC capture/refund builders,
//! and tenant-AAD sealed credential storage.

use crate::models::{
    AccountHolderDto, CaptureDto, CollectionStatus, GatewayEnvironment, GatewayProviderConfigDto,
    PaymentCollectionDto, PaymentCollectionFilter, PaymentRecordDto, PaymentSessionDto,
    RefundDto, RefundMethod, RefundReasonDto, RefundStatus, SessionStatus,
    UniversalGatewayBlueprintDto,
};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CaptureId, CurrencyCode, EngineError, PaginatedResponse, Paise, PaymentCollectionId, PaymentId,
    PaymentSessionId, RefundId, ShopId,
};
use storeos_mod_common::{
    dedup_typed_ids, normalize_limit_offset, row_bool, row_i64, row_json_map, row_opt_i64,
    row_opt_str, row_opt_typed_id, row_paise, row_str, row_typed_id,
};

const FILTER_ID_CHUNK: usize = 40;

pub struct PaymentRepository;

impl PaymentRepository {
    pub async fn find_collection_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PaymentCollectionId,
    ) -> Result<Option<PaymentCollectionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, region_id, currency_code, amount_minor, authorized_minor, captured_minor, refunded_minor, status, metadata_json, version, created_at_ms, updated_at_ms, completed_at_ms, deleted_at_ms
                 FROM payment_collections WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(parse_collection_row).transpose()
    }

    pub async fn list_collections(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &PaymentCollectionFilter,
    ) -> Result<PaginatedResponse<PaymentCollectionDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let unique_ids = dedup_typed_ids(&filter.ids);
        if unique_ids.len() > FILTER_ID_CHUNK {
            return Err(EngineError::Validation {
                code: "TOO_MANY_PAYMENT_COLLECTION_IDS",
                message: format!("Collection ID filter supports at most {FILTER_ID_CHUNK} IDs"),
            });
        }

        let mut where_sql = String::from("WHERE shop_id = ? AND deleted_at_ms IS NULL");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if !unique_ids.is_empty() {
            let ph = vec!["?"; unique_ids.len()].join(", ");
            where_sql.push_str(&format!(" AND id IN ({ph})"));
            for id in &unique_ids {
                params.push(id.into());
            }
        }
        if let Some(oid) = &filter.order_id {
            where_sql.push_str(" AND order_id = ?");
            params.push(oid.into());
        }
        if let Some(st) = filter.status {
            where_sql.push_str(" AND status = ?");
            params.push(st.as_str().into());
        }

        let count_sql = format!("SELECT COUNT(1) AS total_count FROM payment_collections {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let total = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "total_count").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT id, shop_id, order_id, region_id, currency_code, amount_minor, authorized_minor, captured_minor, refunded_minor, status, metadata_json, version, created_at_ms, updated_at_ms, completed_at_ms, deleted_at_ms FROM payment_collections {where_sql} ORDER BY created_at_ms DESC, id DESC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?;
        let items = rows
            .rows
            .iter()
            .map(parse_collection_row)
            .collect::<Result<Vec<_>, _>>()?;

        Ok(PaginatedResponse {
            items,
            count: total,
            offset: filter.skip,
            limit: page.into(),
            next_cursor: None,
        })
    }

    pub async fn find_session_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PaymentSessionId,
    ) -> Result<Option<PaymentSessionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_collection_id, provider_id, currency_code, amount_minor, gateway_fee_minor, status, provider_order_id, idempotency_key, workflow_response_key, data_json, expires_at_ms, version, authorized_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
                 FROM payment_sessions WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(parse_session_row).transpose()
    }

    pub async fn find_session_by_idempotency(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<PaymentSessionDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_collection_id, provider_id, currency_code, amount_minor, gateway_fee_minor, status, provider_order_id, idempotency_key, workflow_response_key, data_json, expires_at_ms, version, authorized_at_ms, created_at_ms, updated_at_ms, deleted_at_ms
                 FROM payment_sessions WHERE shop_id = ? AND idempotency_key = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(parse_session_row).transpose()
    }

    pub async fn find_payment_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PaymentId,
    ) -> Result<Option<PaymentRecordDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_collection_id, payment_session_id, provider_id, provider_payment_id, utr_12digit, currency_code, amount_minor, captured_minor, refunded_minor, webhook_verified, data_json, metadata_json, version, captured_at_ms, canceled_at_ms, created_at_ms, updated_at_ms
                 FROM payments WHERE shop_id = ? AND id = ?",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(parse_payment_row).transpose()
    }

    pub async fn find_active_payment_by_session(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        session_id: &PaymentSessionId,
    ) -> Result<Option<PaymentRecordDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_collection_id, payment_session_id, provider_id, provider_payment_id, utr_12digit, currency_code, amount_minor, captured_minor, refunded_minor, webhook_verified, data_json, metadata_json, version, captured_at_ms, canceled_at_ms, created_at_ms, updated_at_ms
                 FROM payments WHERE shop_id = ? AND payment_session_id = ? AND canceled_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), session_id.into()],
            )
            .await?;
        row.as_ref().map(parse_payment_row).transpose()
    }

    pub async fn find_refund_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &RefundId,
    ) -> Result<Option<RefundDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_id, payment_collection_id, refund_reason_id, amount_minor, currency_code, method, status, idempotency_key, connector_refund_id, note, requires_owner_approval, version, created_at_ms, updated_at_ms
                 FROM refunds WHERE shop_id = ? AND id = ?",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(parse_refund_row).transpose()
    }

    pub async fn find_refund_by_idempotency(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idempotency_key: &str,
    ) -> Result<Option<RefundDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, payment_id, payment_collection_id, refund_reason_id, amount_minor, currency_code, method, status, idempotency_key, connector_refund_id, note, requires_owner_approval, version, created_at_ms, updated_at_ms
                 FROM refunds WHERE shop_id = ? AND idempotency_key = ?",
                vec![shop_id.into(), idempotency_key.into()],
            )
            .await?;
        row.as_ref().map(parse_refund_row).transpose()
    }

    pub async fn list_enabled_provider_configs(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<GatewayProviderConfigDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, provider_id, display_name, environment, is_enabled, fee_bps, priority_rank, public_key_id, sealed_credentials, sealed_webhook_secret, extra_config_json, updated_at_ms
                 FROM payment_provider_configs WHERE shop_id = ? AND is_enabled = 1 ORDER BY priority_rank ASC, fee_bps ASC",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(parse_provider_config_row).collect()
    }

    pub async fn find_sealed_provider_strings(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider_id: &str,
    ) -> Result<Option<(GatewayEnvironment, String, Option<String>, Option<String>, Map<String, Value>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT environment, public_key_id, sealed_credentials, sealed_webhook_secret, extra_config_json
                 FROM payment_provider_configs WHERE shop_id = ? AND provider_id = ?",
                vec![shop_id.into(), provider_id.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let env = GatewayEnvironment::parse(&row_str(&r, "environment")?)?;
        let key_id = row_opt_str(&r, "public_key_id").unwrap_or_default();
        let sealed_cred = row_opt_str(&r, "sealed_credentials");
        let sealed_wh = row_opt_str(&r, "sealed_webhook_secret");
        let extra = row_json_map(&r, "extra_config_json")?;
        Ok(Some((env, key_id, sealed_cred, sealed_wh, extra)))
    }

    pub async fn find_universal_blueprint(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider_slug: &str,
    ) -> Result<Option<UniversalGatewayBlueprintDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT provider_slug, display_name, create_url, capture_url, refund_url, status_url, auth_scheme, auth_header_name, payload_template_json, order_id_json_path, client_token_json_path, webhook_sig_header, webhook_algorithm, priority, is_enabled, updated_at_ms
                 FROM universal_gateway_blueprints WHERE shop_id = ? AND provider_slug = ?",
                vec![shop_id.into(), provider_slug.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let tmpl_raw = row_str(&r, "payload_template_json")?;
        let tmpl: Value = serde_json::from_str(&tmpl_raw)
            .map_err(|e| EngineError::Permanent(format!("Corrupt blueprint JSON: {e}")))?;
        Ok(Some(UniversalGatewayBlueprintDto {
            provider_slug: row_str(&r, "provider_slug")?,
            display_name: row_str(&r, "display_name")?,
            create_url: row_str(&r, "create_url")?,
            capture_url: row_opt_str(&r, "capture_url"),
            refund_url: row_opt_str(&r, "refund_url"),
            status_url: row_opt_str(&r, "status_url"),
            auth_scheme: row_str(&r, "auth_scheme")?,
            auth_header_name: row_opt_str(&r, "auth_header_name"),
            payload_template: tmpl,
            order_id_json_path: row_str(&r, "order_id_json_path")?,
            client_token_json_path: row_opt_str(&r, "client_token_json_path"),
            webhook_sig_header: row_str(&r, "webhook_sig_header")?,
            webhook_algorithm: row_str(&r, "webhook_algorithm")?,
            priority: i32::try_from(row_i64(&r, "priority")?).unwrap_or(200),
            is_enabled: row_bool(&r, "is_enabled")?,
            updated_at_ms: row_i64(&r, "updated_at_ms")?,
        }))
    }

    pub fn insert_collection_stmt(col: &PaymentCollectionDto) -> Result<SqlStmt, EngineError> {
        let meta = serde_json::to_string(&col.metadata)
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO payment_collections (
                id, shop_id, order_id, region_id, currency_code, amount_minor,
                authorized_minor, captured_minor, refunded_minor, status, metadata_json,
                version, created_at_ms, updated_at_ms, completed_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&col.id).into(),
                (&col.shop_id).into(),
                col.order_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                col.region_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                col.currency_code.as_str().into(),
                col.amount_minor.0.into(),
                col.authorized_minor.0.into(),
                col.captured_minor.0.into(),
                col.refunded_minor.0.into(),
                col.status.as_str().into(),
                meta.into(),
                col.version.into(),
                col.created_at_ms.into(),
                col.updated_at_ms.into(),
                opt_i64_sql(col.completed_at_ms),
                opt_i64_sql(col.deleted_at_ms),
            ],
        ))
    }

    pub fn insert_session_stmt(s: &PaymentSessionDto) -> Result<SqlStmt, EngineError> {
        let data = serde_json::to_string(&s.data).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO payment_sessions (
                id, shop_id, payment_collection_id, provider_id, currency_code, amount_minor,
                gateway_fee_minor, status, provider_order_id, idempotency_key,
                workflow_response_key, data_json, expires_at_ms, version, authorized_at_ms,
                created_at_ms, updated_at_ms, deleted_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&s.id).into(),
                (&s.shop_id).into(),
                (&s.payment_collection_id).into(),
                s.provider_id.clone().into(),
                s.currency_code.as_str().into(),
                s.amount_minor.0.into(),
                s.gateway_fee_minor.0.into(),
                s.status.as_str().into(),
                opt_text_sql(s.provider_order_id.as_deref()),
                s.idempotency_key.clone().into(),
                opt_text_sql(s.workflow_response_key.as_deref()),
                data.into(),
                s.expires_at_ms.into(),
                s.version.into(),
                opt_i64_sql(s.authorized_at_ms),
                s.created_at_ms.into(),
                s.updated_at_ms.into(),
                opt_i64_sql(s.deleted_at_ms),
            ],
        ))
    }

    pub fn insert_payment_stmt(p: &PaymentRecordDto) -> Result<SqlStmt, EngineError> {
        let data = serde_json::to_string(&p.data).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let meta =
            serde_json::to_string(&p.metadata).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO payments (
                id, shop_id, payment_collection_id, payment_session_id, provider_id,
                provider_payment_id, utr_12digit, currency_code, amount_minor, captured_minor,
                refunded_minor, webhook_verified, data_json, metadata_json, version,
                captured_at_ms, canceled_at_ms, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&p.id).into(),
                (&p.shop_id).into(),
                (&p.payment_collection_id).into(),
                (&p.payment_session_id).into(),
                p.provider_id.clone().into(),
                p.provider_payment_id.clone().into(),
                opt_text_sql(p.utr_12digit.as_deref()),
                p.currency_code.as_str().into(),
                p.amount_minor.0.into(),
                p.captured_minor.0.into(),
                p.refunded_minor.0.into(),
                p.webhook_verified.into(),
                data.into(),
                meta.into(),
                p.version.into(),
                opt_i64_sql(p.captured_at_ms),
                opt_i64_sql(p.canceled_at_ms),
                p.created_at_ms.into(),
                p.updated_at_ms.into(),
            ],
        ))
    }

    pub fn insert_capture_stmt(c: &CaptureDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO captures (id, shop_id, payment_id, amount_minor, currency_code, connector_capture_id, captured_by, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&c.id).into(),
                (&c.shop_id).into(),
                (&c.payment_id).into(),
                c.amount_minor.0.into(),
                c.currency_code.as_str().into(),
                opt_text_sql(c.connector_capture_id.as_deref()),
                opt_text_sql(c.captured_by.as_deref()),
                c.created_at_ms.into(),
            ],
        )
    }

    pub fn insert_refund_stmt(r: &RefundDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO refunds (
                id, shop_id, payment_id, payment_collection_id, refund_reason_id, amount_minor,
                currency_code, method, status, idempotency_key, connector_refund_id, note,
                requires_owner_approval, version, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&r.id).into(),
                (&r.shop_id).into(),
                (&r.payment_id).into(),
                (&r.payment_collection_id).into(),
                r.refund_reason_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                r.amount_minor.0.into(),
                r.currency_code.as_str().into(),
                r.method.as_str().into(),
                r.status.as_str().into(),
                opt_text_sql(r.idempotency_key.as_deref()),
                opt_text_sql(r.connector_refund_id.as_deref()),
                opt_text_sql(r.note.as_deref()),
                r.requires_owner_approval.into(),
                r.version.into(),
                r.created_at_ms.into(),
                r.updated_at_ms.into(),
            ],
        )
    }

    pub fn insert_account_holder_stmt(ah: &AccountHolderDto) -> Result<SqlStmt, EngineError> {
        let meta =
            serde_json::to_string(&ah.metadata).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(SqlStmt::new(
            "INSERT INTO account_holders (id, shop_id, customer_id, provider_id, external_id, metadata_json, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id, customer_id, provider_id) DO UPDATE SET external_id = excluded.external_id, metadata_json = excluded.metadata_json",
            vec![
                (&ah.id).into(),
                (&ah.shop_id).into(),
                (&ah.customer_id).into(),
                ah.provider_id.clone().into(),
                ah.external_id.clone().into(),
                meta.into(),
                ah.created_at_ms.into(),
            ],
        ))
    }

    pub fn insert_refund_reason_stmt(rr: &RefundReasonDto) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO refund_reasons (id, shop_id, label, code, description, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                (&rr.id).into(),
                (&rr.shop_id).into(),
                rr.label.clone().into(),
                rr.code.clone().into(),
                opt_text_sql(rr.description.as_deref()),
                rr.created_at_ms.into(),
            ],
        )
    }
}

fn parse_collection_row(row: &Map<String, Value>) -> Result<PaymentCollectionDto, EngineError> {
    Ok(PaymentCollectionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        order_id: row_opt_typed_id(row, "order_id")?,
        region_id: row_opt_typed_id(row, "region_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        amount_minor: row_paise(row, "amount_minor")?,
        authorized_minor: row_paise(row, "authorized_minor")?,
        captured_minor: row_paise(row, "captured_minor")?,
        refunded_minor: row_paise(row, "refunded_minor")?,
        status: CollectionStatus::parse(&row_str(row, "status")?)?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        completed_at_ms: row_opt_i64(row, "completed_at_ms"),
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

fn parse_session_row(row: &Map<String, Value>) -> Result<PaymentSessionDto, EngineError> {
    Ok(PaymentSessionDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        payment_collection_id: row_typed_id(row, "payment_collection_id")?,
        provider_id: row_str(row, "provider_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        amount_minor: row_paise(row, "amount_minor")?,
        gateway_fee_minor: row_paise(row, "gateway_fee_minor")?,
        status: SessionStatus::parse(&row_str(row, "status")?)?,
        provider_order_id: row_opt_str(row, "provider_order_id"),
        idempotency_key: row_str(row, "idempotency_key")?,
        workflow_response_key: row_opt_str(row, "workflow_response_key"),
        data: row_json_map(row, "data_json")?,
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        version: row_i64(row, "version")?,
        authorized_at_ms: row_opt_i64(row, "authorized_at_ms"),
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

fn parse_payment_row(row: &Map<String, Value>) -> Result<PaymentRecordDto, EngineError> {
    Ok(PaymentRecordDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        payment_collection_id: row_typed_id(row, "payment_collection_id")?,
        payment_session_id: row_typed_id(row, "payment_session_id")?,
        provider_id: row_str(row, "provider_id")?,
        provider_payment_id: row_str(row, "provider_payment_id")?,
        utr_12digit: row_opt_str(row, "utr_12digit"),
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        amount_minor: row_paise(row, "amount_minor")?,
        captured_minor: row_paise(row, "captured_minor")?,
        refunded_minor: row_paise(row, "refunded_minor")?,
        webhook_verified: row_bool(row, "webhook_verified")?,
        data: row_json_map(row, "data_json")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        captured_at_ms: row_opt_i64(row, "captured_at_ms"),
        canceled_at_ms: row_opt_i64(row, "canceled_at_ms"),
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn parse_refund_row(row: &Map<String, Value>) -> Result<RefundDto, EngineError> {
    Ok(RefundDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        payment_id: row_typed_id(row, "payment_id")?,
        payment_collection_id: row_typed_id(row, "payment_collection_id")?,
        refund_reason_id: row_opt_typed_id(row, "refund_reason_id")?,
        amount_minor: row_paise(row, "amount_minor")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        method: RefundMethod::parse(&row_str(row, "method")?)?,
        status: RefundStatus::parse(&row_str(row, "status")?)?,
        idempotency_key: row_opt_str(row, "idempotency_key"),
        connector_refund_id: row_opt_str(row, "connector_refund_id"),
        note: row_opt_str(row, "note"),
        requires_owner_approval: row_bool(row, "requires_owner_approval")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

fn parse_provider_config_row(row: &Map<String, Value>) -> Result<GatewayProviderConfigDto, EngineError> {
    let fee_i64 = row_i64(row, "fee_bps")?;
    let prio_i64 = row_i64(row, "priority_rank")?;
    let has_sealed_credentials = row_opt_str(row, "sealed_credentials")
        .is_some_and(|s| !s.trim().is_empty());
    let has_webhook_secret = row_opt_str(row, "sealed_webhook_secret")
        .is_some_and(|s| !s.trim().is_empty());

    Ok(GatewayProviderConfigDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        provider_id: row_str(row, "provider_id")?,
        display_name: row_str(row, "display_name")?,
        environment: GatewayEnvironment::parse(&row_str(row, "environment")?)?,
        is_enabled: row_bool(row, "is_enabled")?,
        fee_bps: u32::try_from(fee_i64).unwrap_or(200),
        priority_rank: i32::try_from(prio_i64).unwrap_or(100),
        public_key_id: row_opt_str(row, "public_key_id"),
        has_sealed_credentials,
        has_webhook_secret,
        extra_config: row_json_map(row, "extra_config_json")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn opt_text_sql(val: Option<&str>) -> SqlValue {
    match val {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(val: Option<i64>) -> SqlValue {
    match val {
        Some(n) => n.into(),
        None => SqlValue::Null,
    }
}

pub fn new_capture_dto(
    shop_id: &ShopId,
    payment_id: &PaymentId,
    amount_minor: Paise,
    currency: CurrencyCode,
    connector_capture_id: Option<String>,
    captured_by: Option<String>,
    now_ms: i64,
) -> CaptureDto {
    CaptureDto {
        id: CaptureId::new(),
        shop_id: shop_id.clone(),
        payment_id: payment_id.clone(),
        amount_minor,
        currency_code: currency,
        connector_capture_id,
        captured_by,
        created_at_ms: now_ms,
    }
}
