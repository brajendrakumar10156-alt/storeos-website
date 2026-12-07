//! D1/SQLite repository extensions for B2B `companies`, `company_members`, `company_credit_ledger`,
//! double-entry `store_credit_accounts`, and `seller_customer_links`.

use crate::decoders::{
    decode_company_ledger_row, decode_company_member_row, decode_company_row,
    decode_store_credit_account_row, decode_store_credit_tx_row,
};
use crate::models::{
    CompanyCreditLedgerDto, CompanyDto, CompanyMemberDto, StoreCreditAccountDto, StoreCreditTxDto,
};
use crate::pii_crypto::CustomerPiiKeys;
use crate::repository::CustomerRepository;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerId, EngineError, SellerId, ShopId, StoreCreditAccountId,
};

impl CustomerRepository {
    pub async fn find_company_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &CompanyId,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Option<CompanyDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM companies WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref()
            .map(|r| decode_company_row(r, keys_opt))
            .transpose()
    }

    pub async fn fetch_companies(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Vec<CompanyDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM companies WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_company_row(r, keys_opt)?);
        }
        Ok(out)
    }

    pub async fn find_company_member(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        company_id: &CompanyId,
        customer_id: &CustomerId,
    ) -> Result<Option<CompanyMemberDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM company_members WHERE shop_id = ? AND company_id = ? AND customer_id = ? LIMIT 1",
                vec![shop_id.into(), company_id.into(), customer_id.into()],
            )
            .await?;
        row.as_ref().map(decode_company_member_row).transpose()
    }

    pub async fn fetch_company_members(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        company_id: &CompanyId,
    ) -> Result<Vec<CompanyMemberDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM company_members WHERE shop_id = ? AND company_id = ? ORDER BY created_at_ms ASC LIMIT 100",
                vec![shop_id.into(), company_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_company_member_row(r)?);
        }
        Ok(out)
    }

    pub async fn check_company_parent_cycle(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        child_id: &CompanyId,
        candidate_parent_id: &CompanyId,
    ) -> Result<(), EngineError> {
        if child_id == candidate_parent_id {
            return Err(EngineError::Validation {
                code: "COMPANY_PARENT_CYCLE",
                message: "A company cannot be its own parent".to_string(),
            });
        }
        let mut cursor = Some(candidate_parent_id.clone());
        let mut depth = 0_u8;
        while let Some(curr) = cursor {
            if depth >= 16 {
                return Err(EngineError::Validation {
                    code: "COMPANY_HIERARCHY_TOO_DEEP",
                    message: "B2B company hierarchy cannot exceed 16 levels".to_string(),
                });
            }
            let parent = Self::find_company_by_id(store, shop_id, &curr, None)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "parent_company".to_string(),
                    id: curr.to_string(),
                })?;
            if let Some(ref next_parent) = parent.parent_company_id {
                if next_parent == child_id {
                    return Err(EngineError::Validation {
                        code: "COMPANY_PARENT_CYCLE",
                        message: "Cyclic parent_company_id detected".to_string(),
                    });
                }
                cursor = Some(next_parent.clone());
            } else {
                cursor = None;
            }
            depth += 1;
        }
        Ok(())
    }

    pub async fn fetch_company_credit_ledger(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        company_id: &CompanyId,
    ) -> Result<Vec<CompanyCreditLedgerDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM company_credit_ledger WHERE shop_id = ? AND company_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), company_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_company_ledger_row(r)?);
        }
        Ok(out)
    }

    pub async fn find_store_credit_account(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        currency: CurrencyCode,
    ) -> Result<Option<StoreCreditAccountDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM store_credit_accounts WHERE shop_id = ? AND customer_id = ? AND currency_code = ? LIMIT 1",
                vec![shop_id.into(), customer_id.into(), currency.as_str().into()],
            )
            .await?;
        row.as_ref().map(decode_store_credit_account_row).transpose()
    }

    pub async fn fetch_store_credit_accounts(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<StoreCreditAccountDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM store_credit_accounts WHERE shop_id = ? AND customer_id = ? ORDER BY currency_code ASC",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_store_credit_account_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_store_credit_txs(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        account_id: &StoreCreditAccountId,
    ) -> Result<Vec<StoreCreditTxDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM store_credit_transactions WHERE shop_id = ? AND account_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), account_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_store_credit_tx_row(r)?);
        }
        Ok(out)
    }

    pub async fn is_seller_linked_to_customer(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        seller_id: &SellerId,
        customer_id: &CustomerId,
    ) -> Result<bool, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id FROM seller_customer_links WHERE shop_id = ? AND seller_id = ? AND customer_id = ? LIMIT 1",
                vec![shop_id.into(), seller_id.into(), customer_id.into()],
            )
            .await?;
        Ok(row.is_some())
    }
}
