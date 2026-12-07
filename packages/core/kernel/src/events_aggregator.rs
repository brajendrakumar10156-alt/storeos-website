//! Transaction-scoped outbox staging buffer (`MessageAggregator`) and test `MemoryEventSink`.

use crate::events::{DomainEventEnvelope, EventSink};
use crate::types::BoxLocal;
use std::cell::RefCell;

/// Outbox staging buffer holding grouped events until workflow commit succeeds.
#[derive(Debug, Default)]
pub struct MessageAggregator {
    pending: RefCell<Vec<DomainEventEnvelope>>,
}

impl MessageAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn save(&self, envelope: DomainEventEnvelope) {
        self.pending.borrow_mut().push(envelope);
    }

    pub fn take_group(&self, event_group_id: &str) -> Vec<DomainEventEnvelope> {
        let mut list = self.pending.borrow_mut();
        let mut released = Vec::new();
        let mut remaining = Vec::new();
        for env in list.drain(..) {
            if env.metadata.event_group_id.as_deref() == Some(event_group_id) {
                released.push(env);
            } else {
                remaining.push(env);
            }
        }
        *list = remaining;
        released
    }

    pub fn discard_group(&self, event_group_id: &str) {
        self.pending
            .borrow_mut()
            .retain(|env| env.metadata.event_group_id.as_deref() != Some(event_group_id));
    }

    pub fn len(&self) -> usize {
        self.pending.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.borrow().is_empty()
    }
}

/// In-memory recorder verifying emitted events in unit/integration tests.
#[derive(Debug, Default)]
pub struct MemoryEventSink {
    pub events: RefCell<Vec<DomainEventEnvelope>>,
}

impl EventSink for MemoryEventSink {
    fn publish<'a>(&'a self, envelope: DomainEventEnvelope) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            self.events.borrow_mut().push(envelope);
            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::events::DomainEvent;
    use crate::types::{CurrencyCode, OrderId, OutboxEventId, Paise, ShopId};
    use futures::executor::block_on;

    #[test]
    fn message_aggregator_releases_only_committed_event_group() {
        let shop = ShopId::new();
        let agg = MessageAggregator::new();
        agg.save(DomainEventEnvelope::new(
            DomainEvent::OrderPlaced {
                shop_id: shop.clone(),
                order_id: OrderId::new(),
                total_minor: Paise(12_900),
                currency: CurrencyCode::INR,
            },
            Some("tx_ok".to_string()),
            100,
        ));
        agg.save(DomainEventEnvelope::new(
            DomainEvent::SecurityAlert {
                shop_id: shop,
                summary: "rolled back".to_string(),
            },
            Some("tx_abort".to_string()),
            101,
        ));

        agg.discard_group("tx_abort");
        let released = agg.take_group("tx_ok");
        assert_eq!(released.len(), 1);
        assert!(agg.is_empty());

        let sink = MemoryEventSink::default();
        for env in released {
            let rec = env.to_outbox_record(OutboxEventId::new()).expect("valid outbox");
            assert_eq!(rec.event_name, "order.placed");
            block_on(sink.publish(env)).expect("publish ok");
        }
        assert_eq!(sink.events.borrow().len(), 1);
    }
}
