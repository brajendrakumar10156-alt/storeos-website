//! Top-level `SubscriptionService` facade (`service.rs`).

use crate::inputs::{
    AttachOrderAndGstInput, CancelSubscriptionInput, ConfirmInitialCheckoutInput, CreatePlanInput,
    EstimatePlanSwitchInput, PauseSubscriptionInput, RecordRenewalOutcomeInput,
    RegisterMandateInput, SubscribeCustomerInput, SubscriptionFilter, SubscriptionPlanFilter,
    SubscriptionWebhookInput, SwitchPlanInput, UpdatePlanInput, UpdateSubscriptionItemsInput,
};
use crate::models::{
    CustomerSubscriptionDto, SubscriptionCryptoKeys, SubscriptionMandateDto, SubscriptionPlanDto,
};
use crate::models_ops::{
    BillingHeatmapCellDto, SubscribeOutcome, SubscriptionCycleDto, SubscriptionEstimateDto,
    SubscriptionEventDto, SubscriptionInvoiceDto, SweepReportDto, WebhookProcessOutcome,
};
use crate::{
    service_billing_outcomes, service_billing_sweep, service_lifecycle, service_lifecycle_actions,
    service_lifecycle_confirm, service_lifecycle_switches, service_mandates, service_plans,
    webhooks,
};
use std::rc::Rc;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{
    CustomerId, EngineError, PaginatedResponse, RequestContext, SecretString, ShopId,
    SubscriptionId, SubscriptionMandateId, SubscriptionPlanId,
};

pub(crate) use crate::service_helpers::*;

pub struct SubscriptionService;

impl SubscriptionService {
    pub async fn create_plan(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        input: CreatePlanInput, now_ms: i64,
    ) -> Result<SubscriptionPlanDto, EngineError> {
        service_plans::create_plan(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_plan(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        plan_id: &SubscriptionPlanId, input: UpdatePlanInput, now_ms: i64,
    ) -> Result<SubscriptionPlanDto, EngineError> {
        service_plans::update_plan(store, sink, ctx, plan_id, input, now_ms).await
    }

    pub async fn retrieve_plan(
        store: &dyn SqlStore, ctx: &RequestContext, plan_id: &SubscriptionPlanId,
    ) -> Result<SubscriptionPlanDto, EngineError> {
        service_plans::retrieve_plan(store, ctx, plan_id).await
    }

    pub async fn list_plans(
        store: &dyn SqlStore, ctx: &RequestContext, filter: &SubscriptionPlanFilter,
    ) -> Result<PaginatedResponse<SubscriptionPlanDto>, EngineError> {
        service_plans::list_plans(store, ctx, filter).await
    }

    pub async fn register_mandate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        keys: &SubscriptionCryptoKeys, input: RegisterMandateInput, now_ms: i64,
    ) -> Result<SubscriptionMandateDto, EngineError> {
        service_mandates::register_mandate(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn activate_mandate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        mandate_id: &SubscriptionMandateId, expected_version: i64, now_ms: i64,
    ) -> Result<SubscriptionMandateDto, EngineError> {
        service_mandates::activate_mandate(store, sink, ctx, mandate_id, expected_version, now_ms).await
    }

    pub async fn revoke_mandate(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        mandate_id: &SubscriptionMandateId, expected_version: i64, reason: Option<String>, now_ms: i64,
    ) -> Result<SubscriptionMandateDto, EngineError> {
        service_mandates::revoke_mandate(store, sink, ctx, mandate_id, expected_version, reason, now_ms).await
    }

    pub async fn list_customer_mandates(
        store: &dyn SqlStore, ctx: &RequestContext, customer_id: &CustomerId,
    ) -> Result<Vec<SubscriptionMandateDto>, EngineError> {
        service_mandates::list_customer_mandates(store, ctx, customer_id).await
    }

    pub async fn unseal_mandate_token(
        store: &dyn SqlStore, shop_id: &ShopId, mandate_id: &SubscriptionMandateId,
        keys: &SubscriptionCryptoKeys,
    ) -> Result<SecretString, EngineError> {
        service_mandates::unseal_mandate_token(store, shop_id, mandate_id, keys).await
    }

    pub async fn subscribe_customer(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        keys: &SubscriptionCryptoKeys, input: SubscribeCustomerInput,
        invoice_prefix: &str, now_ms: i64,
    ) -> Result<SubscribeOutcome, EngineError> {
        service_lifecycle::subscribe_customer(store, sink, ctx, keys, input, invoice_prefix, now_ms).await
    }

    pub async fn confirm_initial_checkout(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        keys: &SubscriptionCryptoKeys, sub_id: &SubscriptionId,
        input: ConfirmInitialCheckoutInput, now_ms: i64,
    ) -> Result<(CustomerSubscriptionDto, SubscriptionCycleDto), EngineError> {
        service_lifecycle_confirm::confirm_initial_checkout(store, sink, ctx, keys, sub_id, input, now_ms).await
    }

    pub async fn restart_subscription(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_confirm::restart_subscription(store, sink, ctx, sub_id, expected_version, now_ms).await
    }

    pub async fn estimate_plan_switch(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
        input: EstimatePlanSwitchInput, now_ms: i64,
    ) -> Result<SubscriptionEstimateDto, EngineError> {
        service_lifecycle_switches::estimate_plan_switch(store, ctx, sub_id, input, now_ms).await
    }

    pub async fn switch_subscription_plan(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, input: SwitchPlanInput, invoice_prefix: &str, now_ms: i64,
    ) -> Result<(CustomerSubscriptionDto, Option<SubscriptionCycleDto>, Option<SubscriptionInvoiceDto>), EngineError> {
        service_lifecycle_switches::switch_subscription_plan(store, sink, ctx, sub_id, input, invoice_prefix, now_ms).await
    }

    pub async fn update_subscription_items(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, input: UpdateSubscriptionItemsInput, invoice_prefix: &str, now_ms: i64,
    ) -> Result<(CustomerSubscriptionDto, Option<SubscriptionCycleDto>, Option<SubscriptionInvoiceDto>), EngineError> {
        service_lifecycle_switches::update_subscription_items(store, sink, ctx, sub_id, input, invoice_prefix, now_ms).await
    }

    pub async fn retrieve_subscription(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_actions::retrieve_subscription(store, ctx, sub_id).await
    }

    pub async fn list_subscriptions(
        store: &dyn SqlStore, ctx: &RequestContext, filter: &SubscriptionFilter,
    ) -> Result<PaginatedResponse<CustomerSubscriptionDto>, EngineError> {
        service_lifecycle_actions::list_subscriptions(store, ctx, filter).await
    }

    pub async fn pause_subscription(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, input: PauseSubscriptionInput, now_ms: i64,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_actions::pause_subscription(store, sink, ctx, sub_id, input, now_ms).await
    }

    pub async fn resume_subscription(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_actions::resume_subscription(store, sink, ctx, sub_id, expected_version, now_ms).await
    }

    pub async fn skip_next_cycle(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, expected_version: i64, now_ms: i64,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_actions::skip_next_cycle(store, sink, ctx, sub_id, expected_version, now_ms).await
    }

    pub async fn cancel_subscription(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, input: CancelSubscriptionInput, now_ms: i64,
    ) -> Result<CustomerSubscriptionDto, EngineError> {
        service_lifecycle_actions::cancel_subscription(store, sink, ctx, sub_id, input, now_ms).await
    }

    pub async fn get_subscription_heatmap(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId, now_ms: i64,
    ) -> Result<Vec<BillingHeatmapCellDto>, EngineError> {
        service_lifecycle_actions::get_subscription_heatmap(store, ctx, sub_id, now_ms).await
    }

    pub async fn list_subscription_cycles(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionCycleDto>, EngineError> {
        service_lifecycle_actions::list_subscription_cycles(store, ctx, sub_id).await
    }

    pub async fn list_subscription_invoices(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionInvoiceDto>, EngineError> {
        service_lifecycle_actions::list_subscription_invoices(store, ctx, sub_id).await
    }

    pub async fn list_subscription_events(
        store: &dyn SqlStore, ctx: &RequestContext, sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionEventDto>, EngineError> {
        service_lifecycle_actions::list_subscription_events(store, ctx, sub_id).await
    }

    pub async fn run_billing_sweep(
        store: &dyn SqlStore, locks: Rc<dyn LinearizableLock>, sink: &dyn EventSink,
        ctx: &RequestContext, invoice_prefix: &str, now_ms: i64,
    ) -> Result<SweepReportDto, EngineError> {
        service_billing_sweep::run_billing_sweep(store, locks, sink, ctx, invoice_prefix, now_ms).await
    }

    pub async fn record_renewal_outcome(
        store: &dyn SqlStore, locks: Rc<dyn LinearizableLock>, sink: &dyn EventSink,
        ctx: &RequestContext, sub_id: &SubscriptionId, input: RecordRenewalOutcomeInput, now_ms: i64,
    ) -> Result<(CustomerSubscriptionDto, SubscriptionCycleDto), EngineError> {
        service_billing_outcomes::record_renewal_outcome(store, locks, sink, ctx, sub_id, input, now_ms).await
    }

    pub async fn attach_order_and_gst_invoice(
        store: &dyn SqlStore, sink: &dyn EventSink, ctx: &RequestContext,
        sub_id: &SubscriptionId, input: AttachOrderAndGstInput, now_ms: i64,
    ) -> Result<SubscriptionCycleDto, EngineError> {
        service_billing_outcomes::attach_order_and_gst_invoice(store, sink, ctx, sub_id, input, now_ms).await
    }

    pub async fn process_subscription_webhook(
        store: &dyn SqlStore, locks: &dyn LinearizableLock, sink: &dyn EventSink,
        ctx: &RequestContext, input: SubscriptionWebhookInput<'_>,
    ) -> Result<WebhookProcessOutcome, EngineError> {
        webhooks::process_subscription_webhook(store, locks, sink, ctx, input).await
    }
}
