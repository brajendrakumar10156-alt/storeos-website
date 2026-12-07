//! B2B Company net-terms credit authorization, overdue/single-order/approval-threshold guards,
//! OCC credit utilization ledger, and non-clamping repayment reconciliation.

use crate::companies_service::retrieve_company;
use crate::inputs::{AuthorizeB2bCreditInput, RepayB2bCreditInput};
use crate::models::{
    CompanyCreditLedgerDto, CompanyDto, CompanyRole, CreditCheckOutcome, CreditTxKind,
    CustomerStatus,
};
use crate::pii_crypto::CustomerPiiKeys;
use crate::repository::{opt_text_sql, CustomerRepository};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{CompanyId, EngineError, Paise, RequestContext, UlidId};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, guard_write, is_storefront_actor,
    OutboxMutation,
};

pub async fn authorize_b2b_order_credit(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AuthorizeB2bCreditInput,
    now_ms: i64,
) -> Result<CreditCheckOutcome, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if input.controller_override {
            return Err(EngineError::Forbidden {
                resource: "company_credit".to_string(),
                operation: "controller_override_requires_merchant".to_string(),
            });
        }
        if ctx.actor.customer_id() != Some(&input.customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_credit_auth_blocked".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "company", "update")?;
    }

    if input.amount_minor <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_CREDIT_AMOUNT",
            message: "Credit reservation amount must be > 0".to_string(),
        });
    }
    Paise(input.amount_minor).validate_d1_safe()?;

    let comp = CustomerRepository::find_company_by_id(store, &ctx.shop_id, &input.company_id, None)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "company".to_string(),
            id: input.company_id.to_string(),
        })?;
    if !matches!(comp.status, CustomerStatus::Active) {
        return Err(EngineError::Validation {
            code: "COMPANY_ACCOUNT_BLOCKED",
            message: format!(
                "Company status is '{}'; credit transactions blocked",
                comp.status.as_str()
            ),
        });
    }

    let member = CustomerRepository::find_company_member(
        store,
        &ctx.shop_id,
        &input.company_id,
        &input.customer_id,
    )
    .await?
    .ok_or_else(|| EngineError::Forbidden {
        resource: "company".to_string(),
        operation: "not_company_member".to_string(),
    })?;
    if !member.is_active {
        return Err(EngineError::Forbidden {
            resource: "company".to_string(),
            operation: "inactive_company_member".to_string(),
        });
    }
    if matches!(member.role, CompanyRole::Viewer) {
        return Err(EngineError::Forbidden {
            resource: "company".to_string(),
            operation: "viewer_cannot_reserve_credit".to_string(),
        });
    }
    if let Some(single_max) = member.single_order_limit_minor
        && input.amount_minor > single_max
        && !input.controller_override
    {
        return Err(EngineError::Validation {
            code: "SINGLE_ORDER_LIMIT_EXCEEDED",
            message: format!(
                "Order amount {} exceeds member single_order_limit_minor ({single_max})",
                input.amount_minor
            ),
        });
    }

    if comp.overdue_threshold_minor > 0
        && comp.overdue_balance_minor > comp.overdue_threshold_minor
        && !input.controller_override
    {
        return Err(EngineError::Validation {
            code: "OVERDUE_BILLING_THRESHOLD_EXCEEDED",
            message: format!(
                "Overdue balance {} exceeds threshold {}",
                comp.overdue_balance_minor, comp.overdue_threshold_minor
            ),
        });
    }

    let needs_approval = comp
        .approval_threshold_minor
        .is_some_and(|t| input.amount_minor > t)
        && !member.role.can_approve_orders();
    if needs_approval {
        return Ok(CreditCheckOutcome {
            approved: false,
            requires_approver_escalation: true,
            remaining_credit_minor: comp.available_credit_minor,
        });
    }

    let new_used = comp
        .used_credit_minor
        .checked_add(input.amount_minor)
        .ok_or(EngineError::MathOverflow)?;
    if new_used > comp.credit_limit_minor && !comp.bypass_credit_check && !input.controller_override
    {
        return Err(EngineError::Validation {
            code: "CREDIT_LIMIT_EXCEEDED",
            message: format!(
                "Utilized credit {new_used} exceeds company credit_limit_minor {}",
                comp.credit_limit_minor
            ),
        });
    }

    let next_version = comp
        .version
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let stmts = vec![
        SqlStmt::new(
            "UPDATE companies SET used_credit_minor = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                new_used.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&comp.id).into(),
                comp.version.into(),
            ],
        ),
        build_credit_ledger_stmt(
            ctx,
            &comp.id,
            CreditTxKind::Reserve,
            input.amount_minor,
            new_used,
            input.reference_id.as_deref(),
            Some("Authorized net-terms order credit"),
            next_version,
            now_ms,
        ),
    ];
    let outbox = OutboxMutation::from_event(DomainEvent::CompanyCreditUpdated {
        shop_id: ctx.shop_id.clone(),
        company_id: comp.id.clone(),
        credit_limit_minor: comp.credit_limit_minor,
        used_credit_minor: new_used,
    })?;
    let res = commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict authorizing B2B credit on company {}", comp.id),
        });
    }

    Ok(CreditCheckOutcome {
        approved: true,
        requires_approver_escalation: false,
        remaining_credit_minor: comp.credit_limit_minor.saturating_sub(new_used),
    })
}

pub async fn repay_company_credit(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: RepayB2bCreditInput,
    now_ms: i64,
) -> Result<CompanyDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "company", "update")?;
    if input.amount_minor <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_REPAYMENT_AMOUNT",
            message: "Repayment amount must be > 0".to_string(),
        });
    }
    let comp = CustomerRepository::find_company_by_id(store, &ctx.shop_id, &input.company_id, None)
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "company".to_string(),
            id: input.company_id.to_string(),
        })?;
    if comp.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: format!(
                "OCC conflict on company {}: expected v{}, current v{}",
                comp.id, input.expected_version, comp.version
            ),
        });
    }
    if input.amount_minor > comp.used_credit_minor {
        return Err(EngineError::Validation {
            code: "OVERPAYMENT_EXCEEDS_USED_CREDIT",
            message: format!(
                "Repayment {} exceeds utilized company credit {}",
                input.amount_minor, comp.used_credit_minor
            ),
        });
    }

    let new_used = comp.used_credit_minor - input.amount_minor;
    let new_overdue = comp.overdue_balance_minor.saturating_sub(input.amount_minor);
    let next_version = input
        .expected_version
        .checked_add(1)
        .ok_or(EngineError::MathOverflow)?;
    let stmts = vec![
        SqlStmt::new(
            "UPDATE companies SET used_credit_minor = ?, overdue_balance_minor = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
            vec![
                new_used.into(),
                new_overdue.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&comp.id).into(),
                input.expected_version.into(),
            ],
        ),
        build_credit_ledger_stmt(
            ctx,
            &comp.id,
            CreditTxKind::Repayment,
            input.amount_minor,
            new_used,
            input.reference_id.as_deref(),
            input.note.as_deref(),
            next_version,
            now_ms,
        ),
    ];
    let outbox = OutboxMutation::from_event(DomainEvent::CompanyCreditUpdated {
        shop_id: ctx.shop_id.clone(),
        company_id: comp.id.clone(),
        credit_limit_minor: comp.credit_limit_minor,
        used_credit_minor: new_used,
    })?;
    let res = commit_with_outbox(store, sink, ctx, stmts, outbox, now_ms).await?;
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("OCC conflict repaying B2B credit on company {}", comp.id),
        });
    }
    retrieve_company(store, ctx, keys, &comp.id).await
}

pub async fn list_company_credit_ledger(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    company_id: &CompanyId,
) -> Result<Vec<CompanyCreditLedgerDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "company", "read")?;
    CustomerRepository::fetch_company_credit_ledger(store, &ctx.shop_id, company_id).await
}

#[allow(clippy::too_many_arguments)]
fn build_credit_ledger_stmt(
    ctx: &RequestContext,
    company_id: &CompanyId,
    tx_kind: CreditTxKind,
    amount_minor: i64,
    balance_after_minor: i64,
    reference_id: Option<&str>,
    note: Option<&str>,
    expected_post_version: i64,
    now_ms: i64,
) -> SqlStmt {
    let id = UlidId::new();
    let actor = actor_label_for_audit(&ctx.actor);
    SqlStmt::new(
        "INSERT INTO company_credit_ledger (id, shop_id, company_id, tx_kind, amount_minor, balance_after_minor, reference_id, note, created_by, created_at_ms)
         SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
         WHERE EXISTS (SELECT 1 FROM companies WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL)",
        vec![
            id.into(),
            (&ctx.shop_id).into(),
            company_id.into(),
            tx_kind.as_str().into(),
            amount_minor.into(),
            balance_after_minor.into(),
            opt_text_sql(reference_id),
            opt_text_sql(note),
            actor.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            company_id.into(),
            expected_post_version.into(),
        ],
    )
}
