//! `storeos-kernel`: Pure portable commerce kernel for StoreOS V2.
//!
//! Designed strictly without runtime coupling (`worker`, `axum`, `tokio::net`) so identical
//! domain logic compiles to `wasm32-unknown-unknown` Cloudflare Workers and native Rust tests.
#![forbid(unsafe_code)]

pub mod audit;
pub mod db;
pub mod events;
pub mod events_aggregator;
pub mod events_envelope;
pub mod events_platform;
pub mod events_tracking;
pub mod extensions;
pub mod links;
pub mod locking;
pub mod query;
pub mod gateway;
pub mod rbac;
pub mod rbac_catalog;
pub mod rbac_filter;
pub mod rbac_platform;
pub mod rbac_subscription;
pub mod rbac_tracking;
#[cfg(test)]
mod rbac_tests;
#[cfg(test)]
mod tests_platform_billing_kernel;
#[cfg(test)]
mod tests_subscription_kernel;
#[cfg(test)]
mod tests_tracking_kernel;
pub mod security;
pub mod service;
pub mod types;
pub mod workflow;

pub mod prelude {
    pub use crate::audit::{AuditAction, AuditChainWriter, AuditEntry};
    pub use crate::db::{
        MemorySqlStore, OutboxEventRecord, PreflightSchemaGuard, SqlQueryResult, SqlStmt,
        SqlStore, SqlStoreStats, SqlValue,
    };
    pub use crate::events::{
        DomainEvent, DomainEventEnvelope, EventMetadata, EventSink, MemoryEventSink,
        MessageAggregator, PixelStandardEvent, PlatformBillingEvent,
    };
    pub use crate::extensions::{
        CartLineSnapshot, CartSnapshot, CartValidationHook, CourierRateView,
        DeclarativeStrategyRule, DeliveryCustomizationHook, DomainEventSubscriber,
        ExtensionRegistry, PaymentCustomizationHook, PaymentOptionView, StrategyAction,
        StrategyCondition, StrategyMatchMode, StrategyRuleKind, StrategyRuleSet, ValidationIssue,
        WorkflowHookEvent, WorkflowHookHandler, WorkflowHookPhase,
    };
    pub use crate::links::{CascadeTarget, LinkDefinition, LinkRegistry};
    pub use crate::locking::{
        EdgeCache, IdempotencyOutcome, IdempotencyStore, LinearizableLock, MemoryLockStore,
        RateLimiter,
    };
    pub use crate::query::{
        parse_fields_spec, CrossModuleJoinSpec, FieldProjectionSpec, GraphQueryPlanner,
        GraphQuerySpec, QueryStrategy, RelationQueryPlan, TargetFilterClause, TargetFilterOp,
    };
    pub use crate::rbac::{
        enforce_permission, enforce_platform_admin, enforce_publishable_origin,
        enforce_subset_privilege, enforce_tenant_access, strip_restricted_fields,
        validate_permission_catalog, validate_policy_permission_key, FieldFilterPolicy,
        PermissionDefinition, PermissionSet, CORE_POLICY_RESOURCES,
    };
    pub use crate::rbac_filter::redact_terminal_tracking_json;
    pub use crate::security::auth_tokens::{
        base32_decode, base32_encode, compute_otp_digest_hex, extract_basic_secret_api_key,
        generate_6digit_otp, hash_password, hash_password_with_profile, random_bytes, random_hex,
        seal_secret_v2, sha1_digest, totp_code_for_step, unseal_secret_v2,
        unseal_secret_with_fallback, validate_strong_password, verify_otp_digest_hex,
        verify_password_stretched, verify_totp_with_window, PasswordKdfProfile,
        MAX_STRONG_PASSWORD_LEN, MIN_STRONG_PASSWORD_LEN,
    };
    pub use crate::security::breaker::InMemorySemianBreaker;
    pub use crate::security::hmac::{
        compute_hmac_sha256_hex, compute_hmac_sha512_hex, constant_time_eq,
        decode_base64_standard, encode_base64_standard, sha256_hex, verify_adyen_hmac_signature,
        verify_hmac_sha256_base64, verify_hmac_sha256_hex, verify_hmac_sha512_hex,
        verify_phonepe_webhook_x_verify, verify_sha256_token_hex, verify_stripe_webhook_signature,
        verify_webhook_with_replay_window,
    };
    pub use crate::security::pricing::{assert_authoritative_cart_totals, AuthoritativeLineCheck};
    pub use crate::security::sanitize::{
        is_crawler_user_agent, mask_email_preview, mask_india_phone_display, mask_phone_last4,
        normalize_and_verify_host,
        normalize_csv_value, normalize_dns_hostname, normalize_host_with_port, sanitize_csv_cell,
        sanitize_route_path_prefix, validate_e164_phone_basic, validate_public_https_url,
        validate_public_https_url_with_ports, validate_reserved_platform_host,
        validate_resolved_public_ip, validate_safe_outbound_header_name, validate_utr_12_digits,
        NormalizedHost,
    };
    pub use crate::security::tenant_dek::{
        generate_sealed_tenant_dek, seal_with_tenant_dek, unseal_with_tenant_dek,
    };
    pub use crate::service::{EntityMeta, FindConfig, ModuleDescriptor, SoftDeleteOutcome};
    pub use crate::types::*;
    pub use crate::workflow::{
        transition_state, transition_status, FlowState, MemoryWorkflowStorage, OrchestratorOutcome,
        StepCheckpoint, StepPolicy, StepResponse, StepState, StepStatus, StoreWorkflow,
        StoreWorkflowDescriptor, StoreWorkflowRegistry, TransactionCheckpoint,
        TransactionOrchestrator, TransactionStorage, WorkflowContext, WorkflowStep,
    };
}
