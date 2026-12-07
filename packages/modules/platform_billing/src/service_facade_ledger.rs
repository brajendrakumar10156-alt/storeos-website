//! Secondary `impl PlatformBillingService` facade for Webhooks, GMV Fees, `194-O` Payouts & Analytics
//! so `service.rs` stays well within `<= 450` lines while exposing one unified `PlatformBillingService`.

use crate::inputs::{
    CreatePayoutBatchInput, RecordOrderFeeInput, RecordPayoutOutcomeInput, RegisterLdcInput,
    RegisterPlatformPartnerInput, ReverseOrderFeeInput, UpsertPlatformFeeRuleInput,
};
use crate::models::PlatformCryptoKeys;
use crate::models_ledger::{
    PlatformFeeLedgerEntryDto, PlatformFeeRuleDto, PlatformLowerDeductionCertDto,
    PlatformPartnerDto, PlatformPayoutBatchDto,
};
use crate::models_ops::{PlatformRevenueSnapshotDto, PlatformWebhookOutcome};
use crate::service::PlatformBillingService;
use crate::{service_analytics, service_fees, service_payouts, webhooks};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{CurrencyCode, EngineError, RequestContext, SecretString};

impl PlatformBillingService {
    #[allow(clippy::too_many_arguments)]
    pub async fn handle_webhook(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        locks: Option<&dyn LinearizableLock>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        provider_id: &str,
        raw_body: &[u8],
        signature_header: &str,
        timestamp_secs: Option<i64>,
        webhook_secrets: &[SecretString],
        now_ms: i64,
    ) -> Result<PlatformWebhookOutcome, EngineError> {
        webhooks::handle_webhook(
            store,
            store_db,
            locks,
            sink,
            ctx,
            provider_id,
            raw_body,
            signature_header,
            timestamp_secs,
            webhook_secrets,
            now_ms,
        )
        .await
    }

    pub async fn register_platform_partner(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &PlatformCryptoKeys,
        input: RegisterPlatformPartnerInput,
        now_ms: i64,
    ) -> Result<PlatformPartnerDto, EngineError> {
        service_fees::register_platform_partner(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn upsert_fee_rule(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertPlatformFeeRuleInput,
        now_ms: i64,
    ) -> Result<PlatformFeeRuleDto, EngineError> {
        service_fees::upsert_fee_rule(store, sink, ctx, input, now_ms).await
    }

    pub async fn record_order_platform_fee(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordOrderFeeInput,
        now_ms: i64,
    ) -> Result<PlatformFeeLedgerEntryDto, EngineError> {
        service_fees::record_order_platform_fee(store, sink, ctx, input, now_ms).await
    }

    pub async fn reverse_order_fee_on_refund(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ReverseOrderFeeInput,
        now_ms: i64,
    ) -> Result<PlatformFeeLedgerEntryDto, EngineError> {
        service_fees::reverse_order_fee_on_refund(store, sink, ctx, input, now_ms).await
    }

    pub async fn register_ldc(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RegisterLdcInput,
        now_ms: i64,
    ) -> Result<PlatformLowerDeductionCertDto, EngineError> {
        service_payouts::register_ldc(store, sink, ctx, input, now_ms).await
    }

    pub async fn create_payout_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePayoutBatchInput,
        now_ms: i64,
    ) -> Result<PlatformPayoutBatchDto, EngineError> {
        service_payouts::create_payout_batch(store, sink, ctx, input, now_ms).await
    }

    pub async fn record_payout_outcome(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordPayoutOutcomeInput,
        now_ms: i64,
    ) -> Result<PlatformPayoutBatchDto, EngineError> {
        service_payouts::record_payout_outcome(store, sink, ctx, input, now_ms).await
    }

    pub async fn capture_daily_revenue_snapshot(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        currency_code: CurrencyCode,
        now_ms: i64,
    ) -> Result<PlatformRevenueSnapshotDto, EngineError> {
        service_analytics::capture_daily_revenue_snapshot(store, sink, ctx, currency_code, now_ms)
            .await
    }
}
