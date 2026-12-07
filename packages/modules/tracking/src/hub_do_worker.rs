//! Cloudflare Durable Objects WebSocket Hibernation & SSE edge adapter (`storeos-tracking`).
//! Enabled exclusively under `#[cfg(all(target_arch = "wasm32", feature = "cf-worker"))]`.
//! Strictly ZERO Workers KV writes — pure in-memory DO WebSocket hibernation & SSE streaming.

use crate::hub_controller::{
    format_resync_sse_frame, format_sse_frame, LiveHubController, ReplayResult,
};
use crate::models_telemetry::CoalescedHubPing;
use serde::Deserialize;
use std::cell::RefCell;
use storeos_kernel::types::{DeliveryTaskId, FulfillmentId, RiderId, ShopId};
use worker::*;

#[derive(Deserialize)]
struct HubPublishEnvelope {
    shop_id: ShopId,
    rider_id: RiderId,
    task_id: DeliveryTaskId,
    fulfillment_id: FulfillmentId,
    ping: CoalescedHubPing,
}

#[durable_object]
pub struct CfTrackingHub {
    state: State,
    _env: Env,
    controller: RefCell<Option<LiveHubController>>,
}

impl DurableObject for CfTrackingHub {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            _env: env,
            controller: RefCell::new(None),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let url = req.url()?;
        let path = url.path();

        if path.ends_with("/ws") {
            let pair = WebSocketPair::new()?;
            let role = url
                .query_pairs()
                .find_map(|(k, v)| if k == "role" { Some(v.into_owned()) } else { None })
                .unwrap_or_else(|| "BUYER".to_string());
            let role_tag = format!("role:{}", role.trim().to_ascii_lowercase());
            self.state
                .accept_websocket_with_tags(&pair.server, &[role_tag.as_str()]);
            return Response::from_websocket(pair.client);
        }

        if path.ends_with("/sse") {
            let last_id = req
                .headers()
                .get("Last-Event-ID")?
                .and_then(|v| v.trim().parse::<u64>().ok());
            let body = {
                let guard = self.controller.borrow();
                match guard.as_ref() {
                    None => ": heartbeat\n\n".to_string(),
                    Some(ctrl) => match ctrl.replay_since(last_id) {
                        ReplayResult::Ok(frames) => {
                            let mut out = String::new();
                            for f in &frames {
                                out.push_str(&format_sse_frame(f));
                            }
                            out
                        }
                        ReplayResult::ResyncRequired {
                            earliest_seq,
                            latest_frames,
                        } => {
                            let mut out = format_resync_sse_frame(earliest_seq);
                            for f in &latest_frames {
                                out.push_str(&format_sse_frame(f));
                            }
                            out
                        }
                    },
                }
            };
            let headers = Headers::new();
            headers.set("Content-Type", "text/event-stream; charset=utf-8")?;
            headers.set("Cache-Control", "no-store")?;
            return Ok(Response::ok(body)?.with_headers(headers));
        }

        if path.ends_with("/publish") && req.method() == Method::Post {
            let env_msg: HubPublishEnvelope = req.json().await?;
            let frame = {
                let mut guard = self.controller.borrow_mut();
                let ctrl = guard.get_or_insert_with(|| {
                    LiveHubController::new(env_msg.task_id.clone(), env_msg.shop_id.clone())
                });
                ctrl.publish_ping(
                    &env_msg.ping,
                    &env_msg.rider_id,
                    &env_msg.task_id,
                    &env_msg.fulfillment_id,
                )
                .map_err(|e| Error::RustError(e.to_string()))?
            };
            let sse_text = format_sse_frame(&frame);
            for ws in self.state.get_websockets() {
                let _ = ws.send_with_str(&frame.payload_json);
            }
            return Response::ok(sse_text);
        }

        Response::error("Not found", 404)
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        message: WebSocketIncomingMessage,
    ) -> Result<()> {
        if let WebSocketIncomingMessage::String(txt) = message
            && txt.trim().eq_ignore_ascii_case("ping")
        {
            let _ = ws.send_with_str("{\"type\":\"pong\"}");
        }
        Ok(())
    }

    async fn websocket_close(
        &self,
        _ws: WebSocket,
        _code: usize,
        _reason: String,
        _was_clean: bool,
    ) -> Result<()> {
        Ok(())
    }
}
