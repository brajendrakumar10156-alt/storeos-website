//! Unified `CartModuleService` facade delegating CRUD, merge, lines/shipping/credits,
//! adjustments/tax, preview & completion claims, sweep/quotes, recovery, reorder & RBAC redaction.

use crate::inputs::{
    AddCartLineInput, AddShippingMethodInput, ApplyCreditLineInput, CartFilter,
    CompleteCartValidationInput, CreateCartInput, EvaluatePreviewInput, IssueRecoveryTokenInput,
    IssueReorderLinkInput, MergeCartsInput, ReplaceAdjustmentInput, ReplaceTaxLineInput,
    SweepHealthCatalogState, UpdateCartInput, UpdateCartLineInput,
};
use crate::migrations;
use crate::models::{CartRecordDto, HydratedCartDto};
use crate::models_ops::{
    B2bQuoteExportDto, CartCheckoutPreviewDto, CartCompletionClaimOutcome, CartRecoveryTokenDto,
    CartSweepReport, RecoveryChannel, RecoveryDecision, ReorderCartLinkDto,
};
use crate::service_adjustments::CartAdjustmentSyncService;
use crate::service_crud::CartCrudService;
use crate::service_lines::CartLineService;
use crate::service_merge::CartMergeService;
use crate::service_orchestration::CartOrchestrationService;
use crate::service_recovery::CartRecoveryService;
use crate::service_reorder::CartReorderService;
use crate::service_shipping_credits::CartShippingCreditService;
use crate::service_sweep_quote::CartSweepQuoteService;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::extensions::ExtensionRegistry;
use storeos_kernel::types::{
    CartId, CartLineItemId, CurrencyCode, CustomerId, EngineError, OrderGroupId, OrderId,
    PaginatedResponse, RequestContext, SellerId, ShippingOptionId,
};
use storeos_mod_common::to_filtered_json;

pub struct CartModuleService;

impl CartModuleService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn create_cart(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateCartInput,
        cod_blocked_pins: &HashSet<String>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartCrudService::create_cart(store, sink, ctx, input, cod_blocked_pins, now_ms).await
    }

    pub async fn retrieve_cart(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        guest_session_token: Option<&str>,
    ) -> Result<HydratedCartDto, EngineError> {
        CartCrudService::retrieve_cart(store, ctx, cart_id, guest_session_token).await
    }

    pub async fn list_and_count_carts(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: &CartFilter,
    ) -> Result<PaginatedResponse<CartRecordDto>, EngineError> {
        CartCrudService::list_and_count_carts(store, ctx, filter).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_cart(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: UpdateCartInput,
        cod_blocked_pins: &HashSet<String>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartCrudService::update_cart(
            store, sink, ctx, cart_id, input, cod_blocked_pins, guest_session_token, now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn transfer_cart_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        target_customer_id: &CustomerId,
        customer_email: Option<&str>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartMergeService::transfer_cart_customer(
            store, sink, ctx, cart_id, target_customer_id, customer_email, guest_session_token, now_ms,
        )
        .await
    }

    pub async fn release_cart_session(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        CartMergeService::release_cart_session(store, ctx, cart_id, expected_version, guest_session_token, now_ms).await
    }

    pub async fn merge_guest_cart_into_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        target_customer_id: &CustomerId,
        input: MergeCartsInput,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartMergeService::merge_guest_cart_into_customer(store, sink, ctx, target_customer_id, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_line_items(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        guest_session_token: Option<&str>,
        inputs: Vec<AddCartLineInput>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartLineService::add_line_items(store, sink, ctx, cart_id, expected_version, guest_session_token, inputs, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_or_remove_line_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        line_id: &CartLineItemId,
        input: UpdateCartLineInput,
        option_seller_map: &HashMap<ShippingOptionId, Option<SellerId>>,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartLineService::update_or_remove_line_item(
            store, sink, ctx, cart_id, line_id, input, option_seller_map, guest_session_token, now_ms,
        )
        .await
    }

    pub async fn add_shipping_method(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: AddShippingMethodInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartShippingCreditService::add_shipping_method(store, sink, ctx, cart_id, input, guest_session_token, now_ms).await
    }

    pub async fn apply_credit_line(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        input: ApplyCreditLineInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartShippingCreditService::apply_credit_line(store, sink, ctx, cart_id, input, guest_session_token, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn sync_adjustments_and_tax_lines(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        line_adjustments: Vec<ReplaceAdjustmentInput>,
        shipping_adjustments: Vec<ReplaceAdjustmentInput>,
        line_tax_lines: Vec<ReplaceTaxLineInput>,
        shipping_tax_lines: Vec<ReplaceTaxLineInput>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartAdjustmentSyncService::sync_adjustments_and_tax_lines(
            store, sink, ctx, cart_id, expected_version, line_adjustments, shipping_adjustments, line_tax_lines, shipping_tax_lines, now_ms,
        )
        .await
    }

    pub async fn evaluate_checkout_preview(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: EvaluatePreviewInput,
        extensions: Option<&ExtensionRegistry>,
        guest_session_token: Option<&str>,
    ) -> Result<CartCheckoutPreviewDto, EngineError> {
        CartOrchestrationService::evaluate_checkout_preview(store, ctx, input, extensions, guest_session_token).await
    }

    pub async fn validate_and_claim_completion(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: CompleteCartValidationInput,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<CartCompletionClaimOutcome, EngineError> {
        CartOrchestrationService::validate_and_claim_completion(store, ctx, input, guest_session_token, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn finalize_cart_completed_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        expected_version: i64,
        completed_order_id: Option<OrderId>,
        completed_order_group_id: Option<OrderGroupId>,
        lock_owner_token: Option<&str>,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartOrchestrationService::finalize_cart_completed_occ(
            store, sink, ctx, cart_id, expected_version, completed_order_id, completed_order_group_id, lock_owner_token, now_ms,
        )
        .await
    }

    pub async fn release_completion_claim(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        lock_owner_token: Option<&str>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        CartOrchestrationService::release_completion_claim(store, ctx, cart_id, lock_owner_token, now_ms).await
    }

    pub async fn sweep_cart_health(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        catalog: &SweepHealthCatalogState,
        guest_session_token: Option<&str>,
        now_ms: i64,
    ) -> Result<CartSweepReport, EngineError> {
        CartSweepQuoteService::sweep_cart_health(store, sink, ctx, cart_id, catalog, guest_session_token, now_ms).await
    }

    pub async fn export_b2b_quote_snapshot(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_id: &CartId,
        quote_reference: &str,
        valid_until_ms: i64,
        guest_session_token: Option<&str>,
    ) -> Result<B2bQuoteExportDto, EngineError> {
        CartSweepQuoteService::export_b2b_quote_snapshot(store, ctx, cart_id, quote_reference, valid_until_ms, guest_session_token).await
    }

    pub async fn list_abandoned_candidates(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        idle_before_ms: i64,
        max_stage: u8,
        limit: i64,
    ) -> Result<Vec<CartRecordDto>, EngineError> {
        CartRecoveryService::list_abandoned_candidates(store, ctx, idle_before_ms, max_stage, limit).await
    }

    pub async fn advance_winback_stage(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cart_id: &CartId,
        next_stage: u8,
        channel: RecoveryChannel,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        CartRecoveryService::advance_winback_stage(store, sink, ctx, cart_id, next_stage, channel, now_ms).await
    }

    pub async fn issue_recovery_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: IssueRecoveryTokenInput,
        now_ms: i64,
    ) -> Result<CartRecoveryTokenDto, EngineError> {
        CartRecoveryService::issue_recovery_token(store, ctx, input, now_ms).await
    }

    pub async fn inspect_recovery_link(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        plain_token: &str,
        now_ms: i64,
    ) -> Result<RecoveryDecision, EngineError> {
        CartRecoveryService::inspect_recovery_link(store, ctx, plain_token, now_ms).await
    }

    pub async fn confirm_restore_recovery_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        plain_token: &str,
        new_visitor_session_token: &str,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartRecoveryService::confirm_restore_recovery_link(store, sink, ctx, plain_token, new_visitor_session_token, now_ms).await
    }

    pub async fn issue_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: IssueReorderLinkInput,
        now_ms: i64,
    ) -> Result<ReorderCartLinkDto, EngineError> {
        CartReorderService::issue_reorder_link(store, sink, ctx, input, now_ms).await
    }

    pub async fn redeem_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        plain_token: &str,
        new_session_token: &str,
        currency_code: CurrencyCode,
        now_ms: i64,
    ) -> Result<HydratedCartDto, EngineError> {
        CartReorderService::redeem_reorder_link(store, sink, ctx, plain_token, new_session_token, currency_code, now_ms).await
    }

    pub fn redact_for_actor<T: Serialize>(ctx: &RequestContext, payload: &T) -> Result<Value, EngineError> {
        to_filtered_json(ctx, payload)
    }
}
