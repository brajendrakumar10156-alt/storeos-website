//! `DomainEvent::shop_id()` and `DomainEvent::event_name()` mappings, extracted from
//! `events.rs` to keep every source module strictly `<= 450` lines.

use crate::events::DomainEvent;
use crate::types::ShopId;

impl DomainEvent {
    pub fn shop_id(&self) -> &ShopId {
        match self {
            Self::OrderPlaced { shop_id, .. }
            | Self::PaymentCaptured { shop_id, .. }
            | Self::PaymentFailed { shop_id, .. }
            | Self::InventoryReserved { shop_id, .. }
            | Self::RefundApproved { shop_id, .. }
            | Self::MailReplyQueued { shop_id, .. }
            | Self::NotificationDispatched { shop_id, .. }
            | Self::MailDomainVerified { shop_id, .. }
            | Self::PriceUpdated { shop_id, .. }
            | Self::PriceListActivated { shop_id, .. }
            | Self::CustomerSignedUp { shop_id, .. }
            | Self::CustomerMerged { shop_id, .. }
            | Self::CustomerErased { shop_id, .. }
            | Self::CompanyCreditUpdated { shop_id, .. }
            | Self::ProductPublished { shop_id, .. }
            | Self::StockLow { shop_id, .. }
            | Self::SellerApproved { shop_id, .. }
            | Self::FulfillmentCreated { shop_id, .. }
            | Self::FulfillmentPacked { shop_id, .. }
            | Self::ShipmentManifested { shop_id, .. }
            | Self::ShipmentStatusUpdated { shop_id, .. }
            | Self::ShipmentDelivered { shop_id, .. }
            | Self::NdrRaised { shop_id, .. }
            | Self::CodRemittanceReconciled { shop_id, .. }
            | Self::CartCreated { shop_id, .. }
            | Self::CartUpdated { shop_id, .. }
            | Self::CartLineMutated { shop_id, .. }
            | Self::CartTransferred { shop_id, .. }
            | Self::CartMerged { shop_id, .. }
            | Self::CartCompleted { shop_id, .. }
            | Self::CartAbandonedWinbackAdvanced { shop_id, .. }
            | Self::CartRecoveryRestored { shop_id, .. }
            | Self::OrderGroupCreated { shop_id, .. }
            | Self::OrderUpdated { shop_id, .. }
            | Self::OrderCanceled { shop_id, .. }
            | Self::OrderCompleted { shop_id, .. }
            | Self::OrderArchived { shop_id, .. }
            | Self::OrderChangeConfirmed { shop_id, .. }
            | Self::ReturnRequested { shop_id, .. }
            | Self::ReturnReceived { shop_id, .. }
            | Self::OrderClaimCreated { shop_id, .. }
            | Self::OrderExchangeCreated { shop_id, .. }
            | Self::SecurityAlert { shop_id, .. }
            | Self::NotificationConsentChanged { shop_id, .. }
            | Self::NotificationAlertTriggered { shop_id, .. }
            | Self::GiftCardIssued { shop_id, .. }
            | Self::GiftCardRedeemed { shop_id, .. }
            | Self::GiftCardRefunded { shop_id, .. }
            | Self::GiftCardDeactivated { shop_id, .. }
            | Self::LoyaltyPointsAwarded { shop_id, .. }
            | Self::LoyaltyPointsRedeemed { shop_id, .. }
            | Self::LoyaltyTierChanged { shop_id, .. }
            | Self::RtoEscalated { shop_id, .. }
            | Self::ScanAnomalyDetected { shop_id, .. }
            | Self::RvpQcRecorded { shop_id, .. }
            | Self::RiderLocationUpdated { shop_id, .. }
            | Self::DeliveryTaskAssigned { shop_id, .. }
            | Self::DeliveryEtaUpdated { shop_id, .. }
            | Self::GeofenceTriggered { shop_id, .. }
            | Self::DeliveryPodCaptured { shop_id, .. }
            | Self::OrderCodSwappedToUpi { shop_id, .. }
            | Self::SubscriptionCreated { shop_id, .. }
            | Self::SubscriptionActivated { shop_id, .. }
            | Self::SubscriptionPreDebitDue { shop_id, .. }
            | Self::SubscriptionCyclePaid { shop_id, .. }
            | Self::SubscriptionPaymentFailed { shop_id, .. }
            | Self::SubscriptionPaused { shop_id, .. }
            | Self::SubscriptionResumed { shop_id, .. }
            | Self::SubscriptionPlanSwitched { shop_id, .. }
            | Self::SubscriptionCanceled { shop_id, .. }
            | Self::SubscriptionExpired { shop_id, .. }
            | Self::SubscriptionMandateRevoked { shop_id, .. }
            | Self::PlatformBilling { shop_id, .. } => shop_id,
        }
    }

    pub const fn event_name(&self) -> &'static str {
        match self {
            Self::OrderPlaced { .. } => "order.placed",
            Self::PaymentCaptured { .. } => "payment.captured",
            Self::PaymentFailed { .. } => "payment.failed",
            Self::InventoryReserved { .. } => "inventory.reserved",
            Self::RefundApproved { .. } => "refund.approved",
            Self::MailReplyQueued { .. } => "mailbox.reply_queued",
            Self::NotificationDispatched { .. } => "notification.dispatched",
            Self::MailDomainVerified { .. } => "mailbox.domain_verified",
            Self::PriceUpdated { .. } => "pricing.price_updated",
            Self::PriceListActivated { .. } => "pricing.price_list_activated",
            Self::CustomerSignedUp { .. } => "customer.created",
            Self::CustomerMerged { .. } => "customer.merged",
            Self::CustomerErased { .. } => "customer.erased",
            Self::CompanyCreditUpdated { .. } => "company.credit_updated",
            Self::ProductPublished { .. } => "product.published",
            Self::StockLow { .. } => "inventory.low_stock",
            Self::SellerApproved { .. } => "seller.approved",
            Self::FulfillmentCreated { .. } => "fulfillment.created",
            Self::FulfillmentPacked { .. } => "fulfillment.packed",
            Self::ShipmentManifested { .. } => "shipment.manifested",
            Self::ShipmentStatusUpdated { .. } => "shipment.tracking.updated",
            Self::ShipmentDelivered { .. } => "shipment.delivered",
            Self::NdrRaised { .. } => "shipment.ndr_raised",
            Self::CodRemittanceReconciled { .. } => "fulfillment.cod_remittance_reconciled",
            Self::CartCreated { .. } => "cart.created",
            Self::CartUpdated { .. } => "cart.updated",
            Self::CartLineMutated { .. } => "cart.line_mutated",
            Self::CartTransferred { .. } => "cart.customer_transferred",
            Self::CartMerged { .. } => "cart.merged",
            Self::CartCompleted { .. } => "cart.completed",
            Self::CartAbandonedWinbackAdvanced { .. } => "cart.abandoned_winback",
            Self::CartRecoveryRestored { .. } => "cart.recovery_restored",
            Self::OrderGroupCreated { .. } => "order_group.created",
            Self::OrderUpdated { .. } => "order.updated",
            Self::OrderCanceled { .. } => "order.canceled",
            Self::OrderCompleted { .. } => "order.completed",
            Self::OrderArchived { .. } => "order.archived",
            Self::OrderChangeConfirmed { .. } => "order_change.confirmed",
            Self::ReturnRequested { .. } => "return.requested",
            Self::ReturnReceived { .. } => "return.received",
            Self::OrderClaimCreated { .. } => "order_claim.created",
            Self::OrderExchangeCreated { .. } => "order_exchange.created",
            Self::SecurityAlert { .. } => "security.alert",
            Self::NotificationConsentChanged { .. } => "notification.consent_changed",
            Self::NotificationAlertTriggered { .. } => "notification.alert_triggered",
            Self::GiftCardIssued { .. } => "gift_card.issued",
            Self::GiftCardRedeemed { .. } => "gift_card.redeemed",
            Self::GiftCardRefunded { .. } => "gift_card.refunded",
            Self::GiftCardDeactivated { .. } => "gift_card.deactivated",
            Self::LoyaltyPointsAwarded { .. } => "loyalty.points_awarded",
            Self::LoyaltyPointsRedeemed { .. } => "loyalty.points_redeemed",
            Self::LoyaltyTierChanged { .. } => "loyalty.tier_changed",
            Self::RtoEscalated { .. } => "shipment.rto_escalated",
            Self::ScanAnomalyDetected { .. } => "shipment.scan_anomaly",
            Self::RvpQcRecorded { .. } => "shipment.rvp_qc_recorded",
            Self::RiderLocationUpdated { .. } => "tracking.rider_location_updated",
            Self::DeliveryTaskAssigned { .. } => "tracking.task_assigned",
            Self::DeliveryEtaUpdated { .. } => "tracking.eta_updated",
            Self::GeofenceTriggered { .. } => "tracking.geofence_triggered",
            Self::DeliveryPodCaptured { .. } => "tracking.pod_captured",
            Self::OrderCodSwappedToUpi { .. } => "order.cod_swapped_to_upi",
            Self::SubscriptionCreated { .. } => "subscription.created",
            Self::SubscriptionActivated { .. } => "subscription.activated",
            Self::SubscriptionPreDebitDue { .. } => "subscription.pre_debit_due",
            Self::SubscriptionCyclePaid { .. } => "subscription.cycle_paid",
            Self::SubscriptionPaymentFailed { .. } => "subscription.payment_failed",
            Self::SubscriptionPaused { .. } => "subscription.paused",
            Self::SubscriptionResumed { .. } => "subscription.resumed",
            Self::SubscriptionPlanSwitched { .. } => "subscription.plan_switched",
            Self::SubscriptionCanceled { .. } => "subscription.canceled",
            Self::SubscriptionExpired { .. } => "subscription.expired",
            Self::SubscriptionMandateRevoked { .. } => "subscription.mandate_revoked",
            Self::PlatformBilling { event, .. } => event.event_name(),
        }
    }
}
