//! Legal entity service enforcing immutable code/currency post-transactions and delete guards.

use crate::company_models::{
    normalize_company_code, normalize_country_or_default, require_company_name,
    sanitize_company_address, validate_company_tax_id, validate_fiscal_start,
    CreateStoreCompanyInput, StoreCompanyDto, UpdateStoreCompanyInput,
};
use crate::company_repository::{opt_text, StoreCompanyRepository};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{CurrencyCode, EngineError, RequestContext, StoreCompanyId};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub struct StoreCompanyService;

impl StoreCompanyService {
    pub async fn create_company(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateStoreCompanyInput,
        now_ms: i64,
    ) -> Result<StoreCompanyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_company", "create")?;
        let name = require_company_name(&req.name, "INVALID_COMPANY_NAME", "Company name")?;
        let legal_name = require_company_name(
            &req.legal_name,
            "INVALID_COMPANY_LEGAL_NAME",
            "Legal name",
        )?;
        let code = normalize_company_code(&req.code)?;
        let tax_id = validate_company_tax_id(req.tax_id.as_deref())?;
        let country = normalize_country_or_default(req.country_code.as_deref())?;
        let reporting_currency = req.reporting_currency.unwrap_or(CurrencyCode::INR);
        let addr_json = sanitize_company_address(&req.address)?;
        let (fy_m, fy_d) = validate_fiscal_start(
            req.fiscal_year_start_month.unwrap_or(4),
            req.fiscal_year_start_day.unwrap_or(1),
        )?;

        let dup = store
            .query_one_opt(
                "SELECT id FROM store_companies WHERE shop_id = ? AND code = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), code.clone().into()],
            )
            .await?;
        if dup.is_some() {
            return Err(EngineError::Conflict {
                message: format!("Company code '{code}' already exists on this shop"),
            });
        }

        let id = StoreCompanyId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO store_companies
             (id, shop_id, name, code, legal_name, tax_id, country_code, reporting_currency,
              address_json, fiscal_year_start_month, fiscal_year_start_day, has_posted_transactions,
              accounts_frozen_before_ms, is_active, version, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, NULL, 1, 1, ?, ?, NULL)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                name.into(),
                code.clone().into(),
                legal_name.into(),
                opt_text(tax_id.as_deref()),
                country.into(),
                reporting_currency.as_str().into(),
                addr_json.into(),
                i64::from(fy_m).into(),
                i64::from(fy_d).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "store_company.created",
                serde_json::json!({ "id": id, "shop_id": ctx.shop_id, "code": code }),
            ),
            now_ms,
        )
        .await?;

        Self::retrieve_company(store, ctx, &id).await
    }

    pub async fn retrieve_company(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &StoreCompanyId,
    ) -> Result<StoreCompanyDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_company", "read")?;
        StoreCompanyRepository::find_by_id(store, &ctx.shop_id, id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store_company".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_companies(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<StoreCompanyDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_company", "read")?;
        StoreCompanyRepository::list_for_shop(store, &ctx.shop_id).await
    }

    pub async fn update_company(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &StoreCompanyId,
        req: UpdateStoreCompanyInput,
        now_ms: i64,
    ) -> Result<StoreCompanyDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_company", "update")?;
        let cur = Self::retrieve_company(store, ctx, id).await?;
        if cur.version != req.expected_version {
            return Err(EngineError::Conflict {
                message: format!("Stale company version: expected {}, found {}", req.expected_version, cur.version),
            });
        }

        let next_code = match req.code {
            Some(ref c) => normalize_company_code(c)?,
            None => cur.code.clone(),
        };
        let next_currency = req.reporting_currency.unwrap_or(cur.reporting_currency);
        if cur.has_posted_transactions && (next_code != cur.code || next_currency != cur.reporting_currency) {
            return Err(EngineError::Validation {
                code: "COMPANY_LOCKED_AFTER_TRANSACTIONS",
                message: "Company code and reporting currency cannot change after transactions are posted".to_string(),
            });
        }
        if next_code != cur.code {
            let dup = store
                .query_one_opt(
                    "SELECT id FROM store_companies WHERE shop_id = ? AND code = ? AND id != ? AND deleted_at_ms IS NULL LIMIT 1",
                    vec![(&ctx.shop_id).into(), next_code.clone().into(), id.into()],
                )
                .await?;
            if dup.is_some() {
                return Err(EngineError::Conflict {
                    message: format!("Company code '{next_code}' already exists"),
                });
            }
        }
        let next_active = req.is_active.unwrap_or(cur.is_active);
        if cur.is_active && !next_active && StoreCompanyRepository::count_active_stores_referencing(store, &ctx.shop_id, id).await? > 0 {
            return Err(EngineError::Validation {
                code: "COMPANY_IN_USE_BY_ACTIVE_STORE",
                message: "Cannot deactivate a legal company tied to an active store".to_string(),
            });
        }

        let next_name = match req.name {
            Some(ref n) => require_company_name(n, "INVALID_COMPANY_NAME", "Company name")?,
            None => cur.name,
        };
        let next_legal = match req.legal_name {
            Some(ref n) => require_company_name(n, "INVALID_COMPANY_LEGAL_NAME", "Legal name")?,
            None => cur.legal_name,
        };
        let next_tax = match req.tax_id {
            Some(ref t) => validate_company_tax_id(Some(t))?,
            None => cur.tax_id,
        };
        let next_country = match req.country_code {
            Some(ref c) => normalize_country_or_default(Some(c))?,
            None => cur.country_code,
        };
        let next_addr = match req.address {
            Some(ref a) => sanitize_company_address(a)?,
            None => serde_json::to_string(&cur.address).map_err(|e| EngineError::Permanent(e.to_string()))?,
        };
        let (fy_m, fy_d) = validate_fiscal_start(
            req.fiscal_year_start_month.unwrap_or(cur.fiscal_year_start_month),
            req.fiscal_year_start_day.unwrap_or(cur.fiscal_year_start_day),
        )?;
        let frozen_sql = req.accounts_frozen_before_ms.or(cur.accounts_frozen_before_ms)
            .map_or(SqlValue::Null, Into::into);

        let stmt = SqlStmt::new(
            "UPDATE store_companies
             SET name = ?, code = ?, legal_name = ?, tax_id = ?, country_code = ?, reporting_currency = ?,
                 address_json = ?, fiscal_year_start_month = ?, fiscal_year_start_day = ?,
                 accounts_frozen_before_ms = ?, is_active = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                next_name.into(),
                next_code.into(),
                next_legal.into(),
                opt_text(next_tax.as_deref()),
                next_country.into(),
                next_currency.as_str().into(),
                next_addr.into(),
                i64::from(fy_m).into(),
                i64::from(fy_d).into(),
                frozen_sql,
                next_active.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                id.into(),
                req.expected_version.into(),
            ],
        );

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("store_company.updated", serde_json::json!({ "id": id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: format!("Concurrent modification on company {id}"),
            });
        }
        Self::retrieve_company(store, ctx, id).await
    }

    pub async fn mark_transactions_posted(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &StoreCompanyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_company", "update")?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE store_companies SET has_posted_transactions = 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), id.into()],
            )])
            .await
            .map(|_| ())
    }

    pub async fn soft_delete_company(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &StoreCompanyId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_company", "delete")?;
        if StoreCompanyRepository::count_active_stores_referencing(store, &ctx.shop_id, id).await? > 0 {
            return Err(EngineError::Validation {
                code: "COMPANY_IN_USE_BY_ACTIVE_STORE",
                message: "Cannot delete legal company referenced by active store".to_string(),
            });
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE store_companies SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            )],
            OutboxMutation::named("store_company.deleted", serde_json::json!({ "id": id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "store_company".to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }
}
