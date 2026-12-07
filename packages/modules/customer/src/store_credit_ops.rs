//! Double-entry Store Credit Wallet statement builders & atomic loyalty summary sync (`storeos-customer`).

use crate::inputs::AdjustStoreCreditInput;
use crate::models::{StoreCreditAccountDto, StoreCreditTxDto, StoreCreditTxKind};
use crate::repository::{opt_i64_sql, opt_text_sql, CustomerRepository};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerId, EngineError, Paise, RequestContext, ShopId, StoreCreditAccountId, StoreCreditTxId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, require_non_empty,
    OutboxMutation,
};

pub async fn build_store_credit_stmts(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    input: &AdjustStoreCreditInput,
    now_ms: i64,
) -> Result<(StoreCreditAccountId, Vec<SqlStmt>, OutboxMutation, i64), EngineError> {
    ctx.require_store_mutation()?;
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(&input.customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_credit".to_string(),
                operation: "write".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_gift_card", "claim")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "store_loyalty", "write"))?;
        if input.tx_kind != StoreCreditTxKind::Credit {
            return Err(EngineError::Forbidden {
                resource: "store_credit".to_string(),
                operation: "debit".to_string(),
            });
        }
    } else {
        guard_write(ctx, &ctx.shop_id, "store_credit", "update")
            .or_else(|_| guard_write(ctx, &ctx.shop_id, "order", "update"))?;
    }
    if input.amount_minor <= 0 {
        return Err(EngineError::Validation {
            code: "INVALID_STORE_CREDIT_AMOUNT",
            message: "Store credit adjustment amount_minor must be > 0".to_string(),
        });
    }
    Paise(input.amount_minor).validate_d1_safe()?;
    let reason = require_non_empty(&input.reason, "INVALID_CREDIT_REASON", "reason", 256)?;
    let _cust =
        CustomerRepository::find_customer_by_id(store, &ctx.shop_id, &input.customer_id, false, None)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: input.customer_id.to_string(),
            })?;

    let existing = CustomerRepository::find_store_credit_account(
        store,
        &ctx.shop_id,
        &input.customer_id,
        input.currency_code,
    )
    .await?;

    let mut stmts = Vec::new();
    let (account_id, new_bal, new_auth, new_credits, new_debits, ver_opt) = match existing {
        None => {
            if !matches!(
                input.tx_kind,
                StoreCreditTxKind::Allocate | StoreCreditTxKind::Credit
            ) {
                return Err(EngineError::Validation {
                    code: "NO_STORE_CREDIT_ACCOUNT",
                    message: "Cannot debit/authorize/capture missing store credit account"
                        .to_string(),
                });
            }
            (
                StoreCreditAccountId::new(),
                input.amount_minor,
                0_i64,
                input.amount_minor,
                0_i64,
                None,
            )
        }
        Some(prev) => {
            let (nb, na, nc, nd) = match input.tx_kind {
                StoreCreditTxKind::Allocate | StoreCreditTxKind::Credit => (
                    prev.balance_minor
                        .checked_add(input.amount_minor)
                        .ok_or(EngineError::MathOverflow)?,
                    prev.authorized_minor,
                    prev.credits_minor
                        .checked_add(input.amount_minor)
                        .ok_or(EngineError::MathOverflow)?,
                    prev.debits_minor,
                ),
                StoreCreditTxKind::Authorize => {
                    if prev.expires_at_ms.is_some_and(|exp| now_ms > exp) {
                        return Err(EngineError::Validation {
                            code: "STORE_CREDIT_EXPIRED",
                            message: "Customer store credit balance has expired".to_string(),
                        });
                    }
                    let available = prev.balance_minor.saturating_sub(prev.authorized_minor);
                    if input.amount_minor > available {
                        return Err(EngineError::Validation {
                            code: "INSUFFICIENT_AVAILABLE_STORE_CREDIT",
                            message: format!(
                                "Authorize {} exceeds available store credit {available}",
                                input.amount_minor
                            ),
                        });
                    }
                    (
                        prev.balance_minor,
                        prev.authorized_minor
                            .checked_add(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                        prev.credits_minor,
                        prev.debits_minor,
                    )
                }
                StoreCreditTxKind::Capture => {
                    if input.amount_minor > prev.authorized_minor
                        || input.amount_minor > prev.balance_minor
                    {
                        return Err(EngineError::Validation {
                            code: "STORE_CREDIT_CAPTURE_EXCEEDS_AUTHORIZED",
                            message: "Capture amount exceeds authorized hold".to_string(),
                        });
                    }
                    (
                        prev.balance_minor
                            .checked_sub(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                        prev.authorized_minor
                            .checked_sub(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                        prev.credits_minor,
                        prev.debits_minor
                            .checked_add(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                    )
                }
                StoreCreditTxKind::Release => {
                    if input.amount_minor > prev.authorized_minor {
                        return Err(EngineError::Validation {
                            code: "STORE_CREDIT_RELEASE_EXCEEDS_AUTHORIZED",
                            message: "Release amount exceeds authorized hold".to_string(),
                        });
                    }
                    (
                        prev.balance_minor,
                        prev.authorized_minor
                            .checked_sub(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                        prev.credits_minor,
                        prev.debits_minor,
                    )
                }
                StoreCreditTxKind::Debit | StoreCreditTxKind::Expire => {
                    if input.tx_kind == StoreCreditTxKind::Debit
                        && prev.expires_at_ms.is_some_and(|exp| now_ms > exp)
                    {
                        return Err(EngineError::Validation {
                            code: "STORE_CREDIT_EXPIRED",
                            message: "Customer store credit balance has expired".to_string(),
                        });
                    }
                    let available = prev.balance_minor.saturating_sub(prev.authorized_minor);
                    if input.amount_minor > available {
                        return Err(EngineError::Validation {
                            code: "INSUFFICIENT_STORE_CREDIT_BALANCE",
                            message: format!(
                                "Debit {} exceeds available balance {available}",
                                input.amount_minor
                            ),
                        });
                    }
                    (
                        prev.balance_minor
                            .checked_sub(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                        prev.authorized_minor,
                        prev.credits_minor,
                        prev.debits_minor
                            .checked_add(input.amount_minor)
                            .ok_or(EngineError::MathOverflow)?,
                    )
                }
            };
            (prev.id, nb, na, nc, nd, Some(prev.version))
        }
    };

    Paise(new_bal).validate_d1_safe()?;
    if let Some(expected_ver) = ver_opt {
        stmts.push(SqlStmt::new(
            "UPDATE store_credit_accounts SET
                balance_minor = ?, authorized_minor = ?, credits_minor = ?, debits_minor = ?,
                expires_at_ms = COALESCE(?, expires_at_ms), version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                new_bal.into(),
                new_auth.into(),
                new_credits.into(),
                new_debits.into(),
                opt_i64_sql(input.expires_at_ms),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&account_id).into(),
                expected_ver.into(),
            ],
        ));
    } else {
        stmts.push(SqlStmt::new(
            "INSERT INTO store_credit_accounts (
                id, shop_id, customer_id, currency_code, balance_minor, authorized_minor,
                credits_minor, debits_minor, expires_at_ms, version, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
            vec![
                (&account_id).into(),
                (&ctx.shop_id).into(),
                (&input.customer_id).into(),
                input.currency_code.as_str().into(),
                new_bal.into(),
                new_auth.into(),
                new_credits.into(),
                new_debits.into(),
                opt_i64_sql(input.expires_at_ms),
                now_ms.into(),
                now_ms.into(),
            ],
        ));
    }

    let tx_id = StoreCreditTxId::new();
    if ver_opt.is_some() {
        stmts.push(SqlStmt::new(
            "INSERT INTO store_credit_transactions (id, shop_id, account_id, tx_kind, amount_minor, balance_after_minor, reference_id, reason, created_at_ms)
             VALUES (
                 ?,
                 (SELECT CASE WHEN changes() = 1 THEN ? ELSE NULL END),
                 ?, ?, ?, ?, ?, ?, ?
             )",
            vec![
                tx_id.into(),
                (&ctx.shop_id).into(),
                (&account_id).into(),
                input.tx_kind.as_str().into(),
                input.amount_minor.into(),
                new_bal.into(),
                opt_text_sql(input.reference_id.as_deref()),
                reason.into(),
                now_ms.into(),
            ],
        ));
    } else {
        stmts.push(SqlStmt::new(
            "INSERT INTO store_credit_transactions (id, shop_id, account_id, tx_kind, amount_minor, balance_after_minor, reference_id, reason, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                tx_id.into(),
                (&ctx.shop_id).into(),
                (&account_id).into(),
                input.tx_kind.as_str().into(),
                input.amount_minor.into(),
                new_bal.into(),
                opt_text_sql(input.reference_id.as_deref()),
                reason.into(),
                now_ms.into(),
            ],
        ));
    }

    let mutation = OutboxMutation::named(
        "customer.store_credit_adjusted",
        serde_json::json!({ "account_id": account_id, "balance_minor": new_bal }),
    );
    Ok((account_id, stmts, mutation, new_bal))
}

pub async fn adjust_store_credit(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AdjustStoreCreditInput,
    now_ms: i64,
) -> Result<StoreCreditAccountDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "store_credit", "update")?;
    let (account_id, stmts, mutation, _) =
        build_store_credit_stmts(store, ctx, &input, now_ms).await?;

    let res = match commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await {
        Ok(r) => r,
        Err(err) => {
            if err.to_string().contains("NOT NULL constraint failed") {
                return Err(EngineError::Conflict {
                    message: format!(
                        "Concurrent store credit modification conflicted on account {account_id}"
                    ),
                });
            }
            return Err(err);
        }
    };
    if res.first().is_none_or(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: format!("Concurrent store credit modification conflicted on account {account_id}"),
        });
    }

    CustomerRepository::find_store_credit_account(
        store,
        &ctx.shop_id,
        &input.customer_id,
        input.currency_code,
    )
    .await?
    .ok_or_else(|| EngineError::Permanent("Store credit account missing after commit".to_string()))
}

pub async fn list_store_credit_transactions(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    account_id: &StoreCreditAccountId,
) -> Result<Vec<StoreCreditTxDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "store_credit", "read")?;
    CustomerRepository::fetch_store_credit_txs(store, &ctx.shop_id, account_id).await
}

/// Builds a composable SQL statement keeping `customers.{loyalty_tier, loyalty_points}` synchronized
/// and non-negative whenever points lots/tiers mutate.
pub fn build_sync_loyalty_summary_stmt(
    shop_id: &ShopId,
    customer_id: &CustomerId,
    loyalty_tier: Option<&str>,
    available_points: i64,
    now_ms: i64,
) -> SqlStmt {
    let clamped_points = available_points.max(0);
    SqlStmt::new(
        "UPDATE customers
         SET loyalty_tier = ?, loyalty_points = ?, updated_at_ms = ?, version = version + 1
         WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
        vec![
            opt_text_sql(loyalty_tier),
            clamped_points.into(),
            now_ms.into(),
            shop_id.into(),
            customer_id.into(),
        ],
    )
}
