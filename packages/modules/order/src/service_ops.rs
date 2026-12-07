//! `OrderModuleService` facade (Part 2: Returns/QC, Claims, Exchanges, Policies,
//! Transactions/Disputes, RTO hashes, Transfers, and Queries) (`storeos-order`).

use crate::inputs::{
    AcceptOrderTransferInput, AddOrderCreditLineInput, CreateOrderClaimInput,
    CreateOrderExchangeInput, GuestOrderLookupInput, OrderListFilter, ProcessReturnRefundInput,
    ReceiveReturnQcInput, RecordOrderTransactionInput, RequestOrderTransferInput,
    RequestReturnInput, UpdateStoreOrderPolicyInput, UpsertReturnReasonInput,
};
use crate::models::{HydratedOrderDto, HydratedOrderGroupDto, OrderRecordDto};
use crate::models_ops::{
    OrderClaimDto, OrderExchangeDto, OrderTransferRequestDto, ReturnDto, ReturnReasonDto,
    RtoAnalyticsSummaryDto, StoreOrderPolicyDto,
};
use crate::service::OrderModuleService;
use crate::service_claims::OrderClaimsService;
use crate::service_exchanges::OrderExchangesService;
use crate::service_policies_ops::OrderOpsService;
use crate::service_returns::OrderReturnsService;
use serde_json::Value;
use storeos_cart::models_ops::ReorderCartLinkDto;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, OrderClaimId, OrderGroupId, OrderId, OrderTransactionId, PaginatedResponse,
    RequestContext, ReturnId,
};

impl OrderModuleService {
    pub async fn upsert_return_reason(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertReturnReasonInput,
        now_ms: i64,
    ) -> Result<ReturnReasonDto, EngineError> {
        OrderReturnsService::upsert_return_reason(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_return_reasons(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<ReturnReasonDto>, EngineError> {
        OrderReturnsService::list_return_reasons(store, ctx).await
    }

    pub async fn request_return(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RequestReturnInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        OrderReturnsService::request_return(store, sink, ctx, input, now_ms).await
    }

    pub async fn approve_return(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        return_id: &ReturnId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        OrderReturnsService::approve_return(store, sink, ctx, return_id, expected_version, now_ms)
            .await
    }

    pub async fn receive_return_with_qc(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ReceiveReturnQcInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        OrderReturnsService::receive_return_with_qc(store, sink, ctx, input, now_ms).await
    }

    pub async fn process_return_refund(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ProcessReturnRefundInput,
        now_ms: i64,
    ) -> Result<ReturnDto, EngineError> {
        OrderReturnsService::process_return_refund(store, sink, ctx, input, now_ms).await
    }

    pub async fn create_claim(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateOrderClaimInput,
        now_ms: i64,
    ) -> Result<OrderClaimDto, EngineError> {
        OrderClaimsService::create_claim(store, sink, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn review_claim_outcome(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        claim_id: &OrderClaimId,
        expected_version: i64,
        approve: bool,
        override_refund_minor: Option<i64>,
        now_ms: i64,
    ) -> Result<OrderClaimDto, EngineError> {
        OrderClaimsService::review_claim_outcome(
            store, sink, ctx, claim_id, expected_version, approve, override_refund_minor, now_ms,
        )
        .await
    }

    pub async fn create_and_confirm_exchange(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateOrderExchangeInput,
        now_ms: i64,
    ) -> Result<OrderExchangeDto, EngineError> {
        OrderExchangesService::create_and_confirm_exchange(store, sink, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn issue_reorder_link(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        plain_token: String,
        max_uses: i64,
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<ReorderCartLinkDto, EngineError> {
        OrderExchangesService::issue_reorder_link(
            store, sink, ctx, order_id, plain_token, max_uses, ttl_ms, now_ms,
        )
        .await
    }

    pub async fn get_store_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<StoreOrderPolicyDto, EngineError> {
        OrderOpsService::get_store_policy(store, ctx, now_ms).await
    }

    pub async fn update_store_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateStoreOrderPolicyInput,
        now_ms: i64,
    ) -> Result<StoreOrderPolicyDto, EngineError> {
        OrderOpsService::update_store_policy(store, sink, ctx, input, now_ms).await
    }

    pub async fn record_order_transaction(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RecordOrderTransactionInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderOpsService::record_order_transaction(store, sink, ctx, input, now_ms).await
    }

    pub async fn resolve_dispute_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        transaction_id: &OrderTransactionId,
        merchant_won: bool,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderOpsService::resolve_dispute_hold(
            store, sink, ctx, order_id, transaction_id, merchant_won, now_ms,
        )
        .await
    }

    pub async fn add_order_credit_line(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddOrderCreditLineInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderOpsService::add_order_credit_line(store, sink, ctx, input, now_ms).await
    }

    pub async fn lookup_rto_hash_count(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        raw_phone: &str,
    ) -> Result<i64, EngineError> {
        OrderOpsService::lookup_rto_hash_count(store, ctx, raw_phone).await
    }

    pub async fn analytics_rto_summary(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
        now_ms: i64,
    ) -> Result<RtoAnalyticsSummaryDto, EngineError> {
        OrderOpsService::analytics_rto_summary(store, ctx, from_ms, to_ms, now_ms).await
    }

    pub async fn request_order_transfer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RequestOrderTransferInput,
        now_ms: i64,
    ) -> Result<OrderTransferRequestDto, EngineError> {
        OrderOpsService::request_order_transfer(store, sink, ctx, input, now_ms).await
    }

    pub async fn accept_order_transfer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AcceptOrderTransferInput,
        now_ms: i64,
    ) -> Result<OrderTransferRequestDto, EngineError> {
        OrderOpsService::accept_order_transfer(store, sink, ctx, input, now_ms).await
    }

    pub async fn get_order(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_id: &OrderId,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderOpsService::get_order(store, ctx, order_id).await
    }

    pub async fn get_order_group(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        group_id: &OrderGroupId,
    ) -> Result<HydratedOrderGroupDto, EngineError> {
        OrderOpsService::get_order_group(store, ctx, group_id).await
    }

    pub async fn get_order_by_guest_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: GuestOrderLookupInput,
        now_ms: i64,
    ) -> Result<HydratedOrderDto, EngineError> {
        OrderOpsService::get_order_by_guest_token(store, ctx, input, now_ms).await
    }

    pub async fn list_orders(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: OrderListFilter,
    ) -> Result<PaginatedResponse<OrderRecordDto>, EngineError> {
        OrderOpsService::list_orders(store, ctx, filter).await
    }

    pub async fn get_order_redacted_json(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        order_id: &OrderId,
    ) -> Result<Value, EngineError> {
        OrderOpsService::get_order_redacted_json(store, ctx, order_id).await
    }
}
