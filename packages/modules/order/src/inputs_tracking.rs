//! Input payloads for `storeos-order` cross-crate tracking/fulfillment outbox sync
//! & pre-delivery 3-crate COD->UPI swap (`storeos-order`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use storeos_kernel::types::{DeliveryTaskId, FulfillmentId, OrderId};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncLineQtyInput {
    pub line_item_id: Option<String>,
    pub order_item_id: Option<String>,
    pub variant_id: Option<String>,
    pub sku: Option<String>,
    pub quantity: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackingSyncEventKind {
    DeliveryPodCaptured {
        fulfillment_id: FulfillmentId,
        delivery_task_id: DeliveryTaskId,
        delivered_qty_by_key: BTreeMap<String, i64>,
        otp_verified: bool,
        delivered_at_ms: Option<i64>,
    },
    RtoEscalated {
        fulfillment_id: FulfillmentId,
        attempt_no: i64,
        reason_code: String,
    },
    RvpQcRecorded {
        fulfillment_id: FulfillmentId,
        qc_passed: bool,
        qc_failure_reason: Option<String>,
        affected_items: Vec<SyncLineQtyInput>,
    },
    WeightDiscrepancyDetected {
        fulfillment_id: FulfillmentId,
        billed_weight_grams: i64,
        chargeable_weight_grams: i64,
        affected_items: Vec<SyncLineQtyInput>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumeSyncEventInput {
    pub event_key: String,
    pub order_id: OrderId,
    pub kind: TrackingSyncEventKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapCodToUpiInput {
    pub order_id: OrderId,
    pub fulfillment_id: Option<FulfillmentId>,
    pub expected_version: i64,
    pub raw_swap_token: String,
    pub payment_reference: Option<String>,
}
