//! Immediate terminal GPS redaction, active phone session revocation, hub close &
//! terminal JSON field scrubber delegating to `storeos_kernel::rbac_filter` (`storeos-tracking`).

use crate::hub_controller::LiveHubController;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::rbac_filter::redact_terminal_tracking_json;
use storeos_kernel::types::{DeliveryTaskId, EngineError, RequestContext};
use storeos_mod_common::guard_write;

pub fn redact_tracking_payload_for_status(payload: &mut Value, status: &str) {
    redact_terminal_tracking_json(payload, status);
}

/// Immediately scrubs live GPS coordinates (`last_lat_e7 = NULL, last_lng_e7 = NULL`),
/// revokes open masked phone sessions, and closes the live SSE/WS hub on terminal task state.
pub async fn redact_terminal_task_privacy(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    hub: Option<&mut LiveHubController>,
    task_id: &DeliveryTaskId,
    reason: &str,
    now_ms: i64,
) -> Result<(), EngineError> {
    guard_write(ctx, &ctx.shop_id, "delivery_task", "update")?;
    store
        .exec_batch_atomic(vec![
            SqlStmt::new(
                "UPDATE delivery_tasks
                 SET last_lat_e7 = NULL, last_lng_e7 = NULL, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), task_id.into()],
            ),
            SqlStmt::new(
                "UPDATE masked_phone_sessions
                 SET revoked_at_ms = ?, expires_at_ms = MIN(expires_at_ms, ?)
                 WHERE shop_id = ? AND delivery_task_id = ? AND revoked_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), task_id.into()],
            ),
        ])
        .await?;
    if let Some(controller) = hub {
        let _ = controller.close_terminal(reason, now_ms);
    }
    Ok(())
}
