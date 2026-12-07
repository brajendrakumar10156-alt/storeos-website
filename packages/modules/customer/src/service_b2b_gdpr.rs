//! `CustomerService` extensions for DPDP consents, notes, history, wishlist, B2B companies,
//! store credit double-entry wallet, GDPR export/erasure, and RBAC-redacted CSV/XLSX exports.

use crate::inputs::{
    AddCompanyMemberInput, AddCustomerNoteInput, AdjustStoreCreditInput, AuthorizeB2bCreditInput,
    CreateCompanyInput, RecordConsentInput, RepayB2bCreditInput, UpdateCompanyInput,
    WishlistItemInput,
};
use crate::models::{
    CompanyCreditLedgerDto, CompanyDto, CompanyMemberDto, ConsentRecordDto, CreditCheckOutcome,
    CustomerDto, CustomerHistoryEntryDto, CustomerNoteDto, CustomerWishlistItemDto,
    GdprExportBundleDto, StoreCreditAccountDto, StoreCreditTxDto,
};
use crate::pii_crypto::CustomerPiiKeys;
use crate::service::CustomerService;
use crate::{
    companies_service, company_credit_service, credit_gdpr_service, exports,
    notes_consents_service, repository::CustomerRepository,
};
use serde::Serialize;
use serde_json::Value;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerId, EngineError, RequestContext, StoreCreditAccountId,
};
use storeos_mod_common::{guard_read, to_filtered_json};

impl CustomerService {
    pub async fn record_dpdp_consent(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: RecordConsentInput,
        now_ms: i64,
    ) -> Result<ConsentRecordDto, EngineError> {
        notes_consents_service::record_dpdp_consent(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn list_consents(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        customer_id: &CustomerId,
    ) -> Result<Vec<ConsentRecordDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "customer_consent", "read")?;
        CustomerRepository::fetch_consents(store, &ctx.shop_id, customer_id).await
    }

    pub async fn add_customer_note(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddCustomerNoteInput,
        now_ms: i64,
    ) -> Result<CustomerNoteDto, EngineError> {
        notes_consents_service::add_customer_note(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_customer_notes(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerNoteDto>, EngineError> {
        notes_consents_service::list_customer_notes(store, ctx, customer_id).await
    }

    pub async fn list_customer_history(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerHistoryEntryDto>, EngineError> {
        notes_consents_service::list_customer_history(store, ctx, customer_id).await
    }

    pub async fn add_wishlist_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: WishlistItemInput,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        notes_consents_service::add_wishlist_item(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_wishlist(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerWishlistItemDto>, EngineError> {
        notes_consents_service::list_wishlist(store, ctx, customer_id).await
    }

    pub async fn create_company(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: CreateCompanyInput,
        now_ms: i64,
    ) -> Result<CompanyDto, EngineError> {
        companies_service::create_company(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn retrieve_company(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        company_id: &CompanyId,
    ) -> Result<CompanyDto, EngineError> {
        companies_service::retrieve_company(store, ctx, keys, company_id).await
    }

    pub async fn update_company_occ(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: UpdateCompanyInput,
        now_ms: i64,
    ) -> Result<CompanyDto, EngineError> {
        companies_service::update_company_occ(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn add_company_member(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AddCompanyMemberInput,
        now_ms: i64,
    ) -> Result<CompanyMemberDto, EngineError> {
        companies_service::add_company_member(store, sink, ctx, input, now_ms).await
    }

    pub async fn authorize_b2b_order_credit(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AuthorizeB2bCreditInput,
        now_ms: i64,
    ) -> Result<CreditCheckOutcome, EngineError> {
        company_credit_service::authorize_b2b_order_credit(store, sink, ctx, input, now_ms).await
    }

    pub async fn repay_company_credit(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        input: RepayB2bCreditInput,
        now_ms: i64,
    ) -> Result<CompanyDto, EngineError> {
        company_credit_service::repay_company_credit(store, sink, ctx, keys, input, now_ms).await
    }

    pub async fn list_company_credit_ledger(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        company_id: &CompanyId,
    ) -> Result<Vec<CompanyCreditLedgerDto>, EngineError> {
        company_credit_service::list_company_credit_ledger(store, ctx, company_id).await
    }

    pub async fn adjust_store_credit(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AdjustStoreCreditInput,
        now_ms: i64,
    ) -> Result<StoreCreditAccountDto, EngineError> {
        crate::store_credit_ops::adjust_store_credit(store, sink, ctx, input, now_ms).await
    }

    pub async fn build_store_credit_stmts(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: &AdjustStoreCreditInput,
        now_ms: i64,
    ) -> Result<
        (
            StoreCreditAccountId,
            Vec<storeos_kernel::db::SqlStmt>,
            storeos_mod_common::OutboxMutation,
            i64,
        ),
        EngineError,
    > {
        crate::store_credit_ops::build_store_credit_stmts(store, ctx, input, now_ms).await
    }

    pub fn build_sync_loyalty_summary_stmt(
        shop_id: &storeos_kernel::types::ShopId,
        customer_id: &CustomerId,
        loyalty_tier: Option<&str>,
        available_points: i64,
        now_ms: i64,
    ) -> storeos_kernel::db::SqlStmt {
        crate::store_credit_ops::build_sync_loyalty_summary_stmt(
            shop_id,
            customer_id,
            loyalty_tier,
            available_points,
            now_ms,
        )
    }

    pub async fn get_store_credit_account(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        customer_id: &CustomerId,
        currency: CurrencyCode,
    ) -> Result<Option<StoreCreditAccountDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_credit", "read")?;
        CustomerRepository::find_store_credit_account(store, &ctx.shop_id, customer_id, currency)
            .await
    }

    pub async fn list_store_credit_transactions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        account_id: &StoreCreditAccountId,
    ) -> Result<Vec<StoreCreditTxDto>, EngineError> {
        crate::store_credit_ops::list_store_credit_transactions(store, ctx, account_id).await
    }

    pub async fn export_customer_gdpr_bundle(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        keys: &CustomerPiiKeys,
        customer_id: &CustomerId,
        now_ms: i64,
    ) -> Result<GdprExportBundleDto, EngineError> {
        credit_gdpr_service::export_customer_gdpr_bundle(store, ctx, keys, customer_id, now_ms)
            .await
    }

    pub async fn anonymize_customer_erasure(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        customer_id: &CustomerId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        credit_gdpr_service::anonymize_customer_erasure(store, sink, ctx, customer_id, now_ms).await
    }

    pub fn export_customers_csv(
        ctx: &RequestContext,
        customers: &[CustomerDto],
    ) -> Result<String, EngineError> {
        exports::export_customers_csv(ctx, customers)
    }

    pub fn export_customers_xlsx(
        ctx: &RequestContext,
        customers: &[CustomerDto],
    ) -> Result<Vec<u8>, EngineError> {
        exports::export_customers_xlsx(ctx, customers)
    }

    pub fn to_filtered_json<T: Serialize>(
        ctx: &RequestContext,
        value: &T,
    ) -> Result<Value, EngineError> {
        to_filtered_json(ctx, value)
    }
}
