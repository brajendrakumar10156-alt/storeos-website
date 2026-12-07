//! Core `CustomerService` facade covering migrations, customer lifecycle,
//! self-profile, guest merge, address book, customer groups, and seller links.

use crate::inputs::{
    CreateCustomerGroupInput, CreateCustomerInput, CustomerFilter, UpdateCustomerGroupInput,
    UpdateCustomerInput, UpdateSelfProfileInput, UpsertAddressInput, UpsertCustomerInput,
};
use crate::models::{CustomerAddressDto, CustomerDto, CustomerGroupDto};
use crate::pii_crypto::CustomerPiiKeys;
use crate::{
    addresses_service, customer_merge, customer_mutations, customers_service, groups_service,
    migrations, repository::CustomerRepository,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerAddressId, CustomerGroupId, CustomerId, EngineError, PaginatedResponse, RequestContext,
    SellerId,
};
use storeos_mod_common::guard_read;

pub struct CustomerService;

impl CustomerService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn create_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: CreateCustomerInput,
        now_ms: i64,
    ) -> Result<CustomerDto, EngineError> {
        customers_service::admin_create_customer(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn upsert_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: UpsertCustomerInput,
        now_ms: i64,
    ) -> Result<CustomerDto, EngineError> {
        customers_service::upsert_customer_preserving_fields(store, sink, ctx, keys, input, now_ms)
            .await
    }

    pub async fn retrieve_customer(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
    ) -> Result<CustomerDto, EngineError> {
        customers_service::retrieve_customer(store, ctx, keys, customer_id).await
    }

    pub async fn list_customers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        filter: &CustomerFilter,
    ) -> Result<PaginatedResponse<CustomerDto>, EngineError> {
        customers_service::list_customers(store, ctx, keys, filter).await
    }

    pub async fn update_customer_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: UpdateCustomerInput,
        now_ms: i64,
    ) -> Result<CustomerDto, EngineError> {
        customer_mutations::update_customer_occ(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn update_self_profile(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
        input: UpdateSelfProfileInput,
        now_ms: i64,
    ) -> Result<CustomerDto, EngineError> {
        customer_mutations::update_self_profile(
            store,
            sink,
            ctx,
            keys,
            customer_id,
            input,
            now_ms,
        )
        .await
    }

    pub async fn soft_delete_customer_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        customer_id: &CustomerId,
        expected_version: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        customer_mutations::soft_delete_customer_occ(
            store,
            sink,
            ctx,
            customer_id,
            expected_version,
            now_ms,
        )
        .await
    }

    pub async fn restore_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
        now_ms: i64,
    ) -> Result<CustomerDto, EngineError> {
        customer_mutations::restore_customer(store, sink, ctx, keys, customer_id, now_ms).await
    }

    pub async fn merge_guest_into_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        guest_customer_id: &CustomerId,
        target_account_id: &CustomerId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        customer_merge::merge_guest_into_customer(
            store,
            sink,
            ctx,
            keys,
            guest_customer_id,
            target_account_id,
            now_ms,
        )
        .await
    }

    pub async fn list_customer_addresses(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerAddressDto>, EngineError> {
        addresses_service::list_customer_addresses(store, ctx, keys, customer_id).await
    }

    pub async fn upsert_customer_address(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
        input: UpsertAddressInput,
        now_ms: i64,
    ) -> Result<CustomerAddressDto, EngineError> {
        addresses_service::upsert_customer_address(
            store,
            sink,
            ctx,
            keys,
            customer_id,
            input,
            now_ms,
        )
        .await
    }

    pub async fn delete_customer_address(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        customer_id: &CustomerId,
        address_id: &CustomerAddressId,
        expected_version: Option<i64>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        addresses_service::delete_customer_address(
            store,
            sink,
            ctx,
            customer_id,
            address_id,
            expected_version,
            now_ms,
        )
        .await
    }

    pub async fn create_customer_group(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreateCustomerGroupInput,
        now_ms: i64,
    ) -> Result<CustomerGroupDto, EngineError> {
        groups_service::create_customer_group(store, sink, ctx, input, now_ms).await
    }

    pub async fn update_customer_group_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateCustomerGroupInput,
        now_ms: i64,
    ) -> Result<CustomerGroupDto, EngineError> {
        groups_service::update_customer_group_occ(store, sink, ctx, input, now_ms).await
    }

    pub async fn soft_delete_customer_group(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        group_id: &CustomerGroupId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        groups_service::soft_delete_customer_group(store, sink, ctx, group_id, now_ms).await
    }

    pub async fn list_customer_groups(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        seller_id: Option<&SellerId>,
    ) -> Result<Vec<CustomerGroupDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "customer_group", "read")?;
        CustomerRepository::fetch_groups(store, &ctx.shop_id, seller_id).await
    }

    pub async fn add_customers_to_group(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        group_id: &CustomerGroupId,
        customer_ids: Vec<CustomerId>,
        seller_scope: Option<&SellerId>,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        groups_service::add_customers_to_group(
            store,
            sink,
            ctx,
            group_id,
            customer_ids,
            seller_scope,
            now_ms,
        )
        .await
    }

    pub async fn link_seller_customer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        seller_id: &SellerId,
        customer_id: &CustomerId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        groups_service::link_seller_customer(store, sink, ctx, seller_id, customer_id, now_ms)
            .await
    }
}
