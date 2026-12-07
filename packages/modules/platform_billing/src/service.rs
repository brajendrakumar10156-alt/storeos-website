//! Public SaaS Platform Billing Service facade (`storeos-platform-billing`).

use crate::inputs::{
    ConsumeQuotaInput, CreatePlatformCouponInput, CreatePlatformPlanInput, IssueCreditNoteInput,
    RecordRenewalOutcomeInput, RegisterPlatformMandateInput, StartTenantSubscriptionInput,
    SwitchTenantPlanInput, TopupUsageWalletInput, UpdateEntitlementOverridesInput,
    UpdatePlatformPlanInput, UpsertGlobalControlsInput,
};
use crate::models::{
    PlatformCryptoKeys, PlatformGlobalControlsDto, PlatformMandateDto, PlatformPlanCouponDto,
    PlatformPlanDto, TenantEntitlementOverridesDto, TenantPlatformSubscriptionDto,
};
use crate::models_ops::{
    PlanSwitchEstimateDto, PlatformCreditNoteDto, PlatformCycleDto, PlatformInvoiceDto,
    PlatformSweepSummary, PlatformUsageSummaryDto, PlatformUsageWalletDto, QuotaDecision,
    StartTenantSubscriptionOutcome,
};
use crate::{
    service_controls, service_credit_notes, service_lifecycle, service_lifecycle_confirm,
    service_lifecycle_ops, service_lifecycle_switches, service_mandates, service_outcomes,
    service_plans, service_quotas, service_sweep, service_wallet,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, EngineError, PaginatedResponse, PlatformMandateId, RequestContext, SecretString,
    ShopId,
};
use storeos_locking::LockCoordinator;

pub struct PlatformBillingService;

impl PlatformBillingService {
    pub async fn get_global_controls(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<PlatformGlobalControlsDto, EngineError> {
        service_controls::get_global_controls(store, ctx, now_ms).await
    }

    pub async fn update_global_controls(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertGlobalControlsInput,
        now_ms: i64,
    ) -> Result<PlatformGlobalControlsDto, EngineError> {
        service_controls::update_global_controls(store, sink, ctx, input, now_ms).await
    }

    pub async fn create_plan(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePlatformPlanInput,
        now_ms: i64,
    ) -> Result<PlatformPlanDto, EngineError> {
        service_plans::create_plan(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_plan(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdatePlatformPlanInput,
        now_ms: i64,
    ) -> Result<PlatformPlanDto, EngineError> {
        service_plans::update_plan(store, sink, ctx, input, now_ms).await
    }

    pub async fn get_plan_version(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        plan_key: &str,
        plan_version: i64,
    ) -> Result<Option<PlatformPlanDto>, EngineError> {
        service_plans::get_plan_version(store, ctx, plan_key, plan_version).await
    }

    pub async fn list_plans(
        store: &dyn SqlStore,
        public_only: bool,
        active_only: bool,
        currency_filter: Option<CurrencyCode>,
        take: Option<u32>,
        skip: Option<u64>,
    ) -> Result<PaginatedResponse<PlatformPlanDto>, EngineError> {
        service_plans::list_plans(store, public_only, active_only, currency_filter, take, skip)
            .await
    }

    pub async fn seed_optional_presets_if_empty(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<Vec<PlatformPlanDto>, EngineError> {
        service_plans::seed_optional_presets_if_empty(store, sink, ctx, now_ms).await
    }

    pub async fn create_coupon(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePlatformCouponInput,
        now_ms: i64,
    ) -> Result<PlatformPlanCouponDto, EngineError> {
        service_plans::create_coupon(store, sink, ctx, input, now_ms).await
    }

    pub async fn register_mandate(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &PlatformCryptoKeys,
        input: RegisterPlatformMandateInput,
        now_ms: i64,
    ) -> Result<PlatformMandateDto, EngineError> {
        service_mandates::register_mandate(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn activate_mandate(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        shop_id: &ShopId,
        mandate_id: &PlatformMandateId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<PlatformMandateDto, EngineError> {
        service_mandates::activate_mandate(store, sink, ctx, shop_id, mandate_id, expected_version, now_ms)
            .await
    }

    pub async fn revoke_mandate(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        mandate_id: &PlatformMandateId,
        expected_version: i64,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<PlatformMandateDto, EngineError> {
        service_mandates::revoke_mandate(store, sink, ctx, mandate_id, expected_version, reason, now_ms)
            .await
    }

    pub async fn list_mandates(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        shop_id: &ShopId,
    ) -> Result<Vec<PlatformMandateDto>, EngineError> {
        service_mandates::list_mandates(store, ctx, shop_id).await
    }

    pub async fn unseal_mandate_token(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mandate_id: &PlatformMandateId,
        keys: &PlatformCryptoKeys,
    ) -> Result<SecretString, EngineError> {
        service_mandates::unseal_mandate_token(store, shop_id, mandate_id, keys).await
    }

    pub async fn start_tenant_subscription(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &PlatformCryptoKeys,
        input: StartTenantSubscriptionInput,
        now_ms: i64,
    ) -> Result<StartTenantSubscriptionOutcome, EngineError> {
        service_lifecycle::start_tenant_subscription(
            store, store_db, sink, ctx, keys, input, now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn confirm_initial_checkout(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &PlatformCryptoKeys,
        shop_id: &ShopId,
        portal_client_secret: Option<&str>,
        payment_ref: &str,
        now_ms: i64,
    ) -> Result<TenantPlatformSubscriptionDto, EngineError> {
        service_lifecycle_confirm::confirm_initial_checkout(
            store, store_db, sink, ctx, keys, shop_id, portal_client_secret, payment_ref, now_ms,
        )
        .await
    }

    pub async fn preview_plan_switch_estimate(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        shop_id: &ShopId,
        target_plan_key: &str,
        target_plan_version: Option<i64>,
        switch_at_ms: i64,
    ) -> Result<PlanSwitchEstimateDto, EngineError> {
        service_lifecycle_switches::preview_plan_switch_estimate(
            store, ctx, shop_id, target_plan_key, target_plan_version, switch_at_ms,
        )
        .await
    }

    pub async fn switch_tenant_plan(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SwitchTenantPlanInput,
        now_ms: i64,
    ) -> Result<(TenantPlatformSubscriptionDto, Option<PlatformCycleDto>), EngineError> {
        service_lifecycle_switches::switch_tenant_plan(
            store, store_db, sink, ctx, input, now_ms,
        )
        .await
    }

    pub async fn update_entitlement_overrides(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateEntitlementOverridesInput,
        now_ms: i64,
    ) -> Result<TenantEntitlementOverridesDto, EngineError> {
        service_lifecycle_ops::update_entitlement_overrides(store, sink, ctx, input, now_ms)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn cancel_tenant_subscription(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        shop_id: &ShopId,
        expected_version: i64,
        at_period_end: bool,
        reason: Option<String>,
        now_ms: i64,
    ) -> Result<TenantPlatformSubscriptionDto, EngineError> {
        service_lifecycle_ops::cancel_tenant_subscription(
            store, store_db, sink, ctx, shop_id, expected_version, at_period_end, reason, now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn unhalt_tenant(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        shop_id: &ShopId,
        expected_version: i64,
        reason: &str,
        extend_grace_days: Option<u32>,
        now_ms: i64,
    ) -> Result<TenantPlatformSubscriptionDto, EngineError> {
        service_lifecycle_ops::unhalt_tenant(
            store, store_db, sink, ctx, shop_id, expected_version, reason, extend_grace_days, now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn on_store_domain_changed(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &PlatformCryptoKeys,
        shop_id: &ShopId,
        new_host: &str,
        now_ms: i64,
    ) -> Result<TenantPlatformSubscriptionDto, EngineError> {
        service_lifecycle_ops::on_store_domain_changed(
            store, store_db, sink, ctx, keys, shop_id, new_host, now_ms,
        )
        .await
    }

    pub async fn get_wallet(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        shop_id: &ShopId,
    ) -> Result<Option<PlatformUsageWalletDto>, EngineError> {
        service_wallet::get_wallet(store, ctx, shop_id).await
    }

    pub async fn topup_usage_wallet(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: TopupUsageWalletInput,
        now_ms: i64,
    ) -> Result<(PlatformUsageWalletDto, PlatformInvoiceDto), EngineError> {
        service_wallet::topup_usage_wallet(store, sink, ctx, input, now_ms).await
    }

    pub async fn check_and_consume_quota(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        lock_coord: Option<&LockCoordinator>,
        input: ConsumeQuotaInput,
        now_ms: i64,
    ) -> Result<QuotaDecision, EngineError> {
        service_quotas::check_and_consume_quota(store, sink, ctx, lock_coord, input, now_ms).await
    }

    pub async fn get_usage_summary(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<PlatformUsageSummaryDto, EngineError> {
        service_quotas::get_usage_summary(store, ctx, shop_id, now_ms).await
    }

    pub async fn run_billing_sweep(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        lock_coord: Option<&LockCoordinator>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<PlatformSweepSummary, EngineError> {
        service_sweep::run_billing_sweep(store, store_db, lock_coord, sink, ctx, now_ms).await
    }

    pub async fn record_renewal_outcome(
        store: &dyn SqlStore,
        store_db: Option<&dyn SqlStore>,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        shop_id: &ShopId,
        input: RecordRenewalOutcomeInput,
        now_ms: i64,
    ) -> Result<(TenantPlatformSubscriptionDto, PlatformCycleDto), EngineError> {
        service_outcomes::record_renewal_outcome(store, store_db, sink, ctx, shop_id, input, now_ms)
            .await
    }

    pub async fn issue_credit_note(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: IssueCreditNoteInput,
        now_ms: i64,
    ) -> Result<PlatformCreditNoteDto, EngineError> {
        service_credit_notes::issue_credit_note(store, sink, ctx, input, now_ms).await
    }
}
