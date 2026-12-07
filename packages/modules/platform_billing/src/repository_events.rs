//! D1/SQLite repository for immutable `platform_events` & `platform_webhook_events` dedup.

use crate::decoders_ledger::decode_event_row;
use crate::models_ops::PlatformEventDto;
use crate::repository::ser_json;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, PlatformCycleId, ShopId, UlidId};

pub struct PlatformEventRepository;

impl PlatformEventRepository {
    pub fn insert_event_stmt(ev: &PlatformEventDto) -> Result<SqlStmt, EngineError> {
        Ok(SqlStmt::new(
            "INSERT INTO platform_events (
                id, shop_id, actor_label, event_kind, summary, payload_json, created_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&ev.id).into(),
                (&ev.shop_id).into(),
                ev.actor_label.as_str().into(),
                ev.event_kind.as_str().into(),
                ev.summary.as_str().into(),
                ser_json(&ev.payload)?.into(),
                ev.created_at_ms.into(),
            ],
        ))
    }

    pub async fn list_events_for_shop(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<PlatformEventDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM platform_events WHERE shop_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_event_row).collect()
    }

    pub async fn has_webhook_event(
        store: &dyn SqlStore,
        provider_id: &str,
        external_event_id_hash: &str,
    ) -> Result<bool, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id FROM platform_webhook_events WHERE provider_id = ? AND external_event_id_hash = ? LIMIT 1",
                vec![provider_id.into(), external_event_id_hash.into()],
            )
            .await?;
        Ok(row.is_some())
    }

    pub fn insert_webhook_dedup_stmt(
        provider_id: &str,
        external_event_id_hash: &str,
        event_kind: &str,
        shop_id: Option<&ShopId>,
        cycle_id: Option<&PlatformCycleId>,
        now_ms: i64,
    ) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO platform_webhook_events (
                id, provider_id, external_event_id_hash, event_kind, shop_id, cycle_id, processed_at_ms
            ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                UlidId::new().as_str().into(),
                provider_id.into(),
                external_event_id_hash.into(),
                event_kind.into(),
                shop_id.map(Into::into).unwrap_or(SqlValue::Null),
                cycle_id.map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
            ],
        )
    }
}
