//! StoreOS V2 Multi-Gateway Payment Orchestration Module (`packages/modules/payment`).
//!
//! Modular architecture featuring per-gateway connectors (`Razorpay`, `PhonePe`, `Paytm`,
//! `Cashfree`, `Easebuzz`, `bKash`, `SSLCommerz`, `Stripe`, `Adyen`, `PayPal`, `COD`, plus
//! declarative `custom:*` Universal REST gateways), strict integrity & state-machine validation,
//! circuit-breaker failover routing, sealed credentials, OCC capture/refunds, 12-digit UTR
//! replay prevention, and Ghost Webhook workflow recovery.

pub mod connectors;
pub mod integrity;
pub mod ledger;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod routing;
pub mod service;
pub mod service_capture;
pub mod service_providers;
pub mod service_refunds;
pub mod service_sessions;
pub mod state_machine;
pub mod webhooks;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_hooks;

pub use connectors::{
    list_builtin_gateway_ids, resolve_builtin_connector, resolve_connector_boxed,
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};
pub use integrity::{
    compute_gateway_fee_minor, parse_major_decimal_to_minor, verify_gateway_integrity,
    AmountMismatchTolerance, GatewayReportedAmounts, IntegritySpec,
};
pub use ledger::{
    BalancedJournalEntry, LedgerAccountKind, LedgerPostingLine, PostingDirection,
    MAX_POSTING_LINES_PER_ENTRY,
};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    AccountHolderDto, AttemptStatus, AuthorizeSessionInput, CaptureDto, CapturePaymentInput,
    CollectionStatus, CreatePaymentCollectionInput, CreatePaymentSessionInput, GatewayCode,
    GatewayEnvironment, GatewayProviderConfigDto, PaymentAttemptDto, PaymentCollectionDto,
    PaymentCollectionFilter, PaymentMethodKind, PaymentRecordDto, PaymentSessionDto, RefundDto,
    RefundMethod, RefundReasonDto, RefundStatus, RequestRefundInput, SessionStatus,
    UniversalGatewayBlueprintDto, UpsertProviderConfigInput, DEFAULT_SESSION_TTL_MS,
    MAX_SESSION_TTL_MS, PENDING_REFUND_RECOVERY_MS,
};
pub use repository::PaymentRepository;
pub use routing::{plan_failover_chain, GatewayRouteCandidate, RoutingAlgorithm};
pub use service::PaymentModuleService;
pub use state_machine::{
    derive_collection_status, ensure_capture_within_authorized, ensure_refund_within_captured,
    validate_attempt_transition, validate_refund_transition, validate_same_currency,
    validate_session_transition,
};
pub use webhooks::{ReconcileWebhookInput, WebhookProcessor, WebhookReconcileOutcome};
