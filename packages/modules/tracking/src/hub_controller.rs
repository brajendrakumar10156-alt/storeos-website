//! Zero-KV-write in-memory Live Tracking Hub ring buffer (64 frames), `Last-Event-ID` catch-up &
//! `resync_required` sentinel, role-tagged subscriber registry & W3C SSE framing/chunk decoder
//! (`storeos-tracking`). Zero floats, zero KV writes, bounded `64 KiB` SSE remainder buffer.

use crate::models_telemetry::CoalescedHubPing;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use storeos_kernel::types::{DeliveryTaskId, EngineError, FulfillmentId, RiderId, ShopId};

pub const HUB_RING_CAPACITY: usize = 64;
pub const MAX_SSE_REMAINDER_BYTES: usize = 65_536;
pub const DEFAULT_SSE_HEARTBEAT_SECS: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HubSubscriberRole {
    Buyer,
    Merchant,
    Rider,
    Platform,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsAttachmentTag {
    pub subscriber_id: String,
    pub role: HubSubscriberRole,
    pub shop_id: ShopId,
    pub connected_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubFrame {
    pub seq_no: u64,
    pub event_name: String,
    pub payload_json: String,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayResult {
    Ok(Vec<HubFrame>),
    ResyncRequired {
        earliest_seq: u64,
        latest_frames: Vec<HubFrame>,
    },
}

#[derive(Clone, Debug)]
pub struct LiveHubController {
    pub task_id: DeliveryTaskId,
    pub shop_id: ShopId,
    ring_buf: VecDeque<HubFrame>,
    next_seq: u64,
    closed: bool,
    subscribers: Vec<WsAttachmentTag>,
}

impl LiveHubController {
    pub fn new(task_id: DeliveryTaskId, shop_id: ShopId) -> Self {
        Self {
            task_id,
            shop_id,
            ring_buf: VecDeque::with_capacity(HUB_RING_CAPACITY),
            next_seq: 1,
            closed: false,
            subscribers: Vec::new(),
        }
    }

    pub fn register_subscriber(
        &mut self,
        subscriber_id: String,
        role: HubSubscriberRole,
        connected_at_ms: i64,
    ) {
        if let Some(existing) = self
            .subscribers
            .iter_mut()
            .find(|s| s.subscriber_id == subscriber_id)
        {
            existing.role = role;
            existing.connected_at_ms = connected_at_ms;
            return;
        }
        self.subscribers.push(WsAttachmentTag {
            subscriber_id,
            role,
            shop_id: self.shop_id.clone(),
            connected_at_ms,
        });
    }

    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    pub fn buffered_len(&self) -> usize {
        self.ring_buf.len()
    }

    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn publish_ping(
        &mut self,
        ping: &CoalescedHubPing,
        rider_id: &RiderId,
        task_id: &DeliveryTaskId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<HubFrame, EngineError> {
        if self.closed {
            return Err(EngineError::Conflict {
                message: format!("Tracking hub '{}' is closed", self.task_id),
            });
        }
        let seq_no = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let payload = serde_json::json!({
            "seq_no": seq_no,
            "rider_id": rider_id,
            "delivery_task_id": task_id,
            "fulfillment_id": fulfillment_id,
            "lat_e7": ping.coord.lat_e7,
            "lng_e7": ping.coord.lng_e7,
            "speed_cms": ping.speed_cms,
            "heading_deg": ping.heading_deg,
            "eta_secs": ping.eta_secs,
            "recorded_at_ms": ping.recorded_at_ms,
        });
        let frame = HubFrame {
            seq_no,
            event_name: "location_update".to_string(),
            payload_json: payload.to_string(),
            timestamp_ms: ping.recorded_at_ms,
        };
        if self.ring_buf.len() >= HUB_RING_CAPACITY {
            self.ring_buf.pop_front();
        }
        self.ring_buf.push_back(frame.clone());
        Ok(frame)
    }

    pub fn close_terminal(&mut self, reason: &str, now_ms: i64) -> HubFrame {
        self.ring_buf.clear();
        self.closed = true;
        let seq_no = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let payload = serde_json::json!({
            "delivery_task_id": self.task_id,
            "closed": true,
            "reason": reason,
            "closed_at_ms": now_ms,
        });
        let frame = HubFrame {
            seq_no,
            event_name: "tracking_closed".to_string(),
            payload_json: payload.to_string(),
            timestamp_ms: now_ms,
        };
        self.ring_buf.push_back(frame.clone());
        frame
    }

    pub fn replay_since(&self, last_event_id: Option<u64>) -> ReplayResult {
        let Some(first) = self.ring_buf.front() else {
            return ReplayResult::Ok(Vec::new());
        };
        let earliest_seq = first.seq_no;
        match last_event_id {
            None => ReplayResult::Ok(self.ring_buf.back().cloned().into_iter().collect()),
            Some(last) if last.saturating_add(1) < earliest_seq => ReplayResult::ResyncRequired {
                earliest_seq,
                latest_frames: self.ring_buf.iter().cloned().collect(),
            },
            Some(last) => ReplayResult::Ok(
                self.ring_buf
                    .iter()
                    .filter(|f| f.seq_no > last)
                    .cloned()
                    .collect(),
            ),
        }
    }
}

pub fn format_sse_frame(frame: &HubFrame) -> String {
    format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        frame.seq_no, frame.event_name, frame.payload_json
    )
}

pub fn format_resync_sse_frame(earliest_seq: u64) -> String {
    format!("event: resync_required\ndata: {{\"earliest_seq\":{earliest_seq}}}\n\n")
}

pub const fn format_sse_heartbeat() -> &'static str {
    ": heartbeat\n\n"
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedSseEvent {
    pub id: Option<String>,
    pub event: Option<String>,
    pub data: String,
}

#[derive(Clone, Debug, Default)]
pub struct SseChunkDecoder {
    buf: String,
}

impl SseChunkDecoder {
    /// Parses newline-safe W3C SSE frames across partial TCP chunks with `<= 64 KiB` cap.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Vec<DecodedSseEvent>, EngineError> {
        let text = std::str::from_utf8(chunk).map_err(|_| EngineError::Validation {
            code: "INVALID_SSE_UTF8",
            message: "SSE stream chunk contained invalid UTF-8".to_string(),
        })?;
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.buf.len().saturating_add(normalized.len()) > MAX_SSE_REMAINDER_BYTES {
            self.buf.clear();
            return Err(EngineError::Validation {
                code: "SSE_BUFFER_OVERFLOW",
                message: "SSE unparsed remainder buffer exceeded 64 KiB cap".to_string(),
            });
        }
        self.buf.push_str(&normalized);

        let mut events = Vec::new();
        while let Some(pos) = self.buf.find("\n\n") {
            let block = self.buf.get(..pos).unwrap_or("").to_string();
            let rest = self.buf.get(pos + 2..).unwrap_or("").to_string();
            self.buf = rest;
            if let Some(ev) = parse_sse_block(&block) {
                events.push(ev);
            }
        }
        Ok(events)
    }
}

fn parse_sse_block(block: &str) -> Option<DecodedSseEvent> {
    let mut id = None;
    let mut event = None;
    let mut data_lines: Vec<&str> = Vec::new();
    for line in block.split('\n') {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("id:") {
            id = Some(rest.trim_start().to_string());
        } else if let Some(rest) = line.strip_prefix("event:") {
            event = Some(rest.trim_start().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        }
    }
    if data_lines.is_empty() && event.is_none() {
        return None;
    }
    Some(DecodedSseEvent {
        id,
        event,
        data: data_lines.join("\n"),
    })
}
