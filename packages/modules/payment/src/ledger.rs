//! Balanced integer minor-unit (`i64` / `Paise`) double-entry settlement & refund ledger.
//!
//! Enforces strict per-journal zero-sum conservation (`SUM(debit) == SUM(credit)`), single-currency
//! isolation per entry, positive non-zero posting legs, D1 53-bit integer bounds, and trial-balance
//! invariants without floating-point rounding drift.

use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{CurrencyCode, EngineError, Paise, ShopId, UlidId};

pub const MAX_POSTING_LINES_PER_ENTRY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LedgerAccountKind {
    ClearingReceivable,
    GatewayHold,
    GatewaySettled,
    PlatformFee,
    MerchantPayable,
    RefundOutflow,
}

impl LedgerAccountKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClearingReceivable => "CLEARING_RECEIVABLE",
            Self::GatewayHold => "GATEWAY_HOLD",
            Self::GatewaySettled => "GATEWAY_SETTLED",
            Self::PlatformFee => "PLATFORM_FEE",
            Self::MerchantPayable => "MERCHANT_PAYABLE",
            Self::RefundOutflow => "REFUND_OUTFLOW",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostingDirection {
    Debit,
    Credit,
}

impl PostingDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debit => "DEBIT",
            Self::Credit => "CREDIT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerPostingLine {
    pub account_code: String,
    pub account_kind: LedgerAccountKind,
    pub direction: PostingDirection,
    pub amount_minor: Paise,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BalancedJournalEntry {
    pub id: String,
    pub shop_id: ShopId,
    pub reference_type: String,
    pub reference_id: String,
    pub currency: CurrencyCode,
    pub lines: Vec<LedgerPostingLine>,
    pub created_at_ms: i64,
}

impl BalancedJournalEntry {
    /// Builds an immutable double-entry journal, failing closed if debits != credits or amounts <= 0.
    pub fn try_new(
        shop_id: ShopId,
        reference_type: impl Into<String>,
        reference_id: impl Into<String>,
        currency: CurrencyCode,
        lines: Vec<LedgerPostingLine>,
        created_at_ms: i64,
    ) -> Result<Self, EngineError> {
        let ref_type = reference_type.into();
        let ref_id = reference_id.into();
        if ref_type.trim().is_empty() || ref_id.trim().is_empty() {
            return Err(EngineError::Validation {
                code: "INVALID_LEDGER_REFERENCE",
                message: "Ledger entry requires non-empty reference_type and reference_id"
                    .to_string(),
            });
        }
        if lines.len() < 2 || lines.len() > MAX_POSTING_LINES_PER_ENTRY {
            return Err(EngineError::Validation {
                code: "INVALID_LEDGER_LINE_COUNT",
                message: format!(
                    "Ledger entry must have between 2 and {MAX_POSTING_LINES_PER_ENTRY} posting lines"
                ),
            });
        }

        let mut total_debits: i64 = 0;
        let mut total_credits: i64 = 0;
        for line in &lines {
            let code = line.account_code.trim();
            if code.is_empty() || code.len() > 80 {
                return Err(EngineError::Validation {
                    code: "INVALID_LEDGER_ACCOUNT_CODE",
                    message: "Ledger account code must be 1..=80 characters".to_string(),
                });
            }
            if line.amount_minor.0 <= 0 {
                return Err(EngineError::Validation {
                    code: "NON_POSITIVE_LEDGER_POSTING",
                    message: "Each ledger posting leg must be strictly positive".to_string(),
                });
            }
            line.amount_minor.validate_d1_safe()?;
            match line.direction {
                PostingDirection::Debit => {
                    total_debits = total_debits
                        .checked_add(line.amount_minor.0)
                        .ok_or(EngineError::MathOverflow)?;
                }
                PostingDirection::Credit => {
                    total_credits = total_credits
                        .checked_add(line.amount_minor.0)
                        .ok_or(EngineError::MathOverflow)?;
                }
            }
        }
        Paise(total_debits).validate_d1_safe()?;
        if total_debits <= 0 || total_debits != total_credits {
            return Err(EngineError::Validation {
                code: "UNBALANCED_LEDGER_ENTRY",
                message: format!(
                    "Ledger debits ({total_debits}) must equal credits ({total_credits})"
                ),
            });
        }

        Ok(Self {
            id: format!("jrn_{}", UlidId::new()),
            shop_id,
            reference_type: ref_type.trim().to_string(),
            reference_id: ref_id.trim().to_string(),
            currency,
            lines,
            created_at_ms,
        })
    }

    /// Creates a settlement journal (`Debit gateway clearing` = `Credit merchant payable` + optional `fee`).
    pub fn payment_settlement(
        shop_id: ShopId,
        provider_id: &str,
        payment_id: &str,
        currency: CurrencyCode,
        gross_minor: Paise,
        fee_minor: Paise,
        created_at_ms: i64,
    ) -> Result<Self, EngineError> {
        if fee_minor.0 < 0 || fee_minor.0 >= gross_minor.0 {
            return Err(EngineError::Validation {
                code: "INVALID_SETTLEMENT_FEE",
                message: "Gateway fee must be non-negative and strictly less than gross capture"
                    .to_string(),
            });
        }
        let merchant_net = gross_minor.checked_sub(fee_minor)?;
        let mut lines = vec![
            LedgerPostingLine {
                account_code: format!("pg:{provider_id}:clearing"),
                account_kind: LedgerAccountKind::GatewaySettled,
                direction: PostingDirection::Debit,
                amount_minor: gross_minor,
            },
            LedgerPostingLine {
                account_code: "merchant:payable".to_string(),
                account_kind: LedgerAccountKind::MerchantPayable,
                direction: PostingDirection::Credit,
                amount_minor: merchant_net,
            },
        ];
        if fee_minor.0 > 0 {
            lines.push(LedgerPostingLine {
                account_code: format!("pg:{provider_id}:fee"),
                account_kind: LedgerAccountKind::PlatformFee,
                direction: PostingDirection::Credit,
                amount_minor: fee_minor,
            });
        }
        Self::try_new(
            shop_id,
            "payment_settlement",
            payment_id,
            currency,
            lines,
            created_at_ms,
        )
    }

    /// Creates a refund reversal journal (`Debit refund outflow` = `Credit gateway clearing`).
    pub fn refund_reversal(
        shop_id: ShopId,
        provider_id: &str,
        refund_id: &str,
        currency: CurrencyCode,
        refund_minor: Paise,
        created_at_ms: i64,
    ) -> Result<Self, EngineError> {
        Self::try_new(
            shop_id,
            "refund_reversal",
            refund_id,
            currency,
            vec![
                LedgerPostingLine {
                    account_code: "merchant:refund_outflow".to_string(),
                    account_kind: LedgerAccountKind::RefundOutflow,
                    direction: PostingDirection::Debit,
                    amount_minor: refund_minor,
                },
                LedgerPostingLine {
                    account_code: format!("pg:{provider_id}:clearing"),
                    account_kind: LedgerAccountKind::ClearingReceivable,
                    direction: PostingDirection::Credit,
                    amount_minor: refund_minor,
                },
            ],
            created_at_ms,
        )
    }

    /// Emits atomic D1 `INSERT` statements for `payment_ledger_entries` & `payment_ledger_postings`.
    pub fn to_sql_stmts(&self) -> Vec<SqlStmt> {
        let mut stmts = Vec::with_capacity(1 + self.lines.len());
        stmts.push(SqlStmt::new(
            "INSERT INTO payment_ledger_entries (id, shop_id, reference_type, reference_id, currency_code, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)",
            vec![
                self.id.clone().into(),
                (&self.shop_id).into(),
                self.reference_type.clone().into(),
                self.reference_id.clone().into(),
                self.currency.as_str().into(),
                self.created_at_ms.into(),
            ],
        ));
        for (seq, line) in self.lines.iter().enumerate() {
            stmts.push(SqlStmt::new(
                "INSERT INTO payment_ledger_postings (id, entry_id, shop_id, seq, account_code, account_kind, direction, amount_minor, currency_code, created_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                vec![
                    format!("{}:{seq}", self.id).into(),
                    self.id.clone().into(),
                    (&self.shop_id).into(),
                    i64::try_from(seq).unwrap_or(i64::MAX).into(),
                    line.account_code.clone().into(),
                    line.account_kind.as_str().into(),
                    line.direction.as_str().into(),
                    line.amount_minor.0.into(),
                    self.currency.as_str().into(),
                    self.created_at_ms.into(),
                ],
            ));
        }
        stmts
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn balanced_integer_double_entry_rejects_drift_and_builds_sql() {
        let shop = ShopId::new();
        let entry = BalancedJournalEntry::payment_settlement(
            shop.clone(),
            "razorpay",
            "pay_123",
            CurrencyCode::INR,
            Paise(50_000),
            Paise(1_000),
            10_000,
        )
        .expect("balanced settlement");
        assert_eq!(entry.lines.len(), 3);
        assert_eq!(entry.to_sql_stmts().len(), 4);

        let rev = BalancedJournalEntry::refund_reversal(
            shop.clone(),
            "razorpay",
            "rf_123",
            CurrencyCode::INR,
            Paise(10_000),
            11_000,
        )
        .expect("balanced refund");
        assert_eq!(rev.lines.len(), 2);

        let unbalanced = BalancedJournalEntry::try_new(
            shop,
            "manual",
            "ref_bad",
            CurrencyCode::INR,
            vec![
                LedgerPostingLine {
                    account_code: "a".to_string(),
                    account_kind: LedgerAccountKind::GatewaySettled,
                    direction: PostingDirection::Debit,
                    amount_minor: Paise(500),
                },
                LedgerPostingLine {
                    account_code: "b".to_string(),
                    account_kind: LedgerAccountKind::MerchantPayable,
                    direction: PostingDirection::Credit,
                    amount_minor: Paise(499),
                },
            ],
            12_000,
        );
        assert!(matches!(
            unbalanced,
            Err(EngineError::Validation {
                code: "UNBALANCED_LEDGER_ENTRY",
                ..
            })
        ));
    }
}
