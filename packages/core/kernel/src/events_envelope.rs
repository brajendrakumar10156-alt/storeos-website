//! Domain event envelope metadata, outbox conversion, telemetry events, and async sink trait.

use crate::db::OutboxEventRecord;
use crate::events::DomainEvent;
use crate::types::{
    BoxLocal, CartId, CurrencyCode, EngineError, OrderId, OutboxEventId, Paise, ProductId,
    VariantId,
};
use serde::{Deserialize, Serialize};

/// Transaction metadata enabling grouped event release (`event_group_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventMetadata {
    pub event_group_id: Option<String>,
    pub created_at_ms: i64,
    pub published_at_ms: Option<i64>,
    pub internal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainEventEnvelope {
    pub event: DomainEvent,
    pub metadata: EventMetadata,
}

impl DomainEventEnvelope {
    pub fn new(event: DomainEvent, event_group_id: Option<String>, created_at_ms: i64) -> Self {
        Self {
            event,
            metadata: EventMetadata {
                event_group_id,
                created_at_ms,
                published_at_ms: None,
                internal: false,
            },
        }
    }

    pub fn to_outbox_record(&self, outbox_id: OutboxEventId) -> Result<OutboxEventRecord, EngineError> {
        let payload = serde_json::to_value(self)
            .map_err(|e| EngineError::Permanent(format!("Failed to encode event envelope: {e}")))?;
        OutboxEventRecord::try_new(
            outbox_id,
            self.event.shop_id().clone(),
            self.event.event_name(),
            &payload,
            self.metadata.event_group_id.clone(),
            self.metadata.created_at_ms,
        )
    }
}

/// Privacy-safe storefront telemetry stream (strict typed event schema; no arbitrary DOM JS).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelStandardEvent {
    PageViewed { path: String },
    ProductViewed { product_id: ProductId, price_minor: Paise },
    AddToCart { cart_id: CartId, variant_id: VariantId, qty: u32, unit_price_minor: Paise },
    InitiateCheckout { cart_id: CartId, total_minor: Paise },
    CheckoutCompleted { order_id: OrderId, total_minor: Paise, currency: CurrencyCode, is_cod: bool },
}

/// Async event dispatch boundary (Cloudflare Queues / webhook fanout / test recorder).
pub trait EventSink {
    fn publish<'a>(&'a self, envelope: DomainEventEnvelope) -> BoxLocal<'a, ()>;
}
