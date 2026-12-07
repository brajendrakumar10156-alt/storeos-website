//! Concurrent, fiscal-resetting document sequences (`{ABBR}-{FY}-{YYYY}-{MM}-{DD}-{SEQ}`).

use crate::company_repository::{opt_text, StoreCompanyRepository};
use chrono::{DateTime, Datelike};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, RequestContext, ShopId, StoreCompanyId, StoreSequenceId, StoreSequenceRangeId,
    D1_MAX_SAFE_INT,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, row_opt_i64,
    row_opt_typed_id, row_str, row_typed_id, OutboxMutation,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequenceDocType {
    Order,
    Invoice,
    CreditNote,
    Payment,
    Quote,
    Shipment,
    Rma,
}

impl SequenceDocType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Order => "ORDER",
            Self::Invoice => "INVOICE",
            Self::CreditNote => "CREDIT_NOTE",
            Self::Payment => "PAYMENT",
            Self::Quote => "QUOTE",
            Self::Shipment => "SHIPMENT",
            Self::Rma => "RMA",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "ORDER" => Ok(Self::Order),
            "INVOICE" => Ok(Self::Invoice),
            "CREDIT_NOTE" => Ok(Self::CreditNote),
            "PAYMENT" => Ok(Self::Payment),
            "QUOTE" => Ok(Self::Quote),
            "SHIPMENT" => Ok(Self::Shipment),
            "RMA" => Ok(Self::Rma),
            _ => Err(EngineError::Validation {
                code: "INVALID_SEQUENCE_DOC_TYPE",
                message: format!("Unknown sequence doc_type '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SequenceMode {
    GapAllowed,
    #[default]
    GaplessLocked,
}

impl SequenceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GapAllowed => "GAP_ALLOWED",
            Self::GaplessLocked => "GAPLESS_LOCKED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "GAP_ALLOWED" => Ok(Self::GapAllowed),
            "GAPLESS_LOCKED" => Ok(Self::GaplessLocked),
            _ => Err(EngineError::Validation {
                code: "INVALID_SEQUENCE_MODE",
                message: format!("Unknown sequence mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FiscalResetPolicy {
    None,
    Yearly,
    #[default]
    FiscalYear,
    Monthly,
}

impl FiscalResetPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Yearly => "YEARLY",
            Self::FiscalYear => "FISCAL_YEAR",
            Self::Monthly => "MONTHLY",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "NONE" => Ok(Self::None),
            "YEARLY" => Ok(Self::Yearly),
            "FISCAL_YEAR" => Ok(Self::FiscalYear),
            "MONTHLY" => Ok(Self::Monthly),
            _ => Err(EngineError::Validation {
                code: "INVALID_FISCAL_RESET",
                message: format!("Unknown fiscal reset policy '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSequenceDto {
    pub id: StoreSequenceId,
    pub shop_id: ShopId,
    pub company_id: Option<StoreCompanyId>,
    pub doc_type: SequenceDocType,
    pub sequence_code: String,
    pub template: String,
    pub mode: SequenceMode,
    pub fiscal_reset: FiscalResetPolicy,
    pub padding: u8,
    pub next_value: i64,
    pub last_issued_at_ms: Option<i64>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpsertStoreSequenceInput {
    pub company_id: Option<StoreCompanyId>,
    pub doc_type: SequenceDocType,
    pub sequence_code: String,
    pub template: String,
    pub mode: Option<SequenceMode>,
    pub fiscal_reset: Option<FiscalResetPolicy>,
    pub padding: Option<u8>,
    pub start_value: Option<i64>,
}

pub struct StoreSequenceService;

impl StoreSequenceService {
    pub async fn upsert_sequence(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertStoreSequenceInput,
        now_ms: i64,
    ) -> Result<StoreSequenceDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_sequence", "update")?;
        let code = require_non_empty(&req.sequence_code, "INVALID_SEQUENCE_CODE", "Sequence code", 24)?
            .to_ascii_uppercase();
        let template = require_non_empty(&req.template, "INVALID_SEQUENCE_TEMPLATE", "Template", 64)?;
        if !template.contains("{SEQ}") {
            return Err(EngineError::Validation {
                code: "INVALID_SEQUENCE_TEMPLATE",
                message: "Sequence template must contain {SEQ}".to_string(),
            });
        }
        let padding = req.padding.unwrap_or(6).clamp(1, 12);
        let start_val = req.start_value.unwrap_or(1).clamp(1, D1_MAX_SAFE_INT);
        let mode = req.mode.unwrap_or_default();
        let reset = req.fiscal_reset.unwrap_or_default();

        if let Some(ref cid) = req.company_id
            && StoreCompanyRepository::find_by_id(store, &ctx.shop_id, cid).await?.is_none()
        {
            return Err(EngineError::NotFound {
                entity: "store_company".to_string(),
                id: cid.to_string(),
            });
        }

        let existing = store
            .query_one_opt(
                "SELECT id FROM store_sequences WHERE shop_id = ? AND doc_type = ? AND sequence_code = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), req.doc_type.as_str().into(), code.clone().into()],
            )
            .await?;

        let id = match existing {
            Some(ref r) => row_typed_id(r, "id")?,
            None => StoreSequenceId::new(),
        };
        let company_sql = req.company_id.as_ref().map(|c| c.as_str());
        let stmt = SqlStmt::new(
            "INSERT INTO store_sequences
             (id, shop_id, company_id, doc_type, sequence_code, template, mode, fiscal_reset, padding, next_value, last_issued_at_ms, version, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, 1, ?, NULL)
             ON CONFLICT(shop_id, doc_type, sequence_code) DO UPDATE SET
                company_id = excluded.company_id,
                template = excluded.template,
                mode = excluded.mode,
                fiscal_reset = excluded.fiscal_reset,
                padding = excluded.padding,
                version = store_sequences.version + 1,
                updated_at_ms = excluded.updated_at_ms,
                deleted_at_ms = NULL",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                opt_text(company_sql),
                req.doc_type.as_str().into(),
                code.clone().into(),
                template.into(),
                mode.as_str().into(),
                reset.as_str().into(),
                i64::from(padding).into(),
                start_val.into(),
                now_ms.into(),
            ],
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("store_sequence.upserted", serde_json::json!({ "id": id, "code": code })),
            now_ms,
        )
        .await?;

        Self::list_sequences(store, ctx)
            .await?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "store_sequence".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_sequences(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<StoreSequenceDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_sequence", "read")?;
        let res = store
            .query_all(
                "SELECT * FROM store_sequences WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY doc_type ASC, sequence_code ASC LIMIT 100",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        res.rows.iter().map(decode_sequence_row).collect()
    }

    pub async fn allocate_next_number(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        doc_type: SequenceDocType,
        sequence_code: &str,
        issued_at_ms: i64,
    ) -> Result<String, EngineError> {
        let seq_guard = guard_write(ctx, &ctx.shop_id, "store_sequence", "update");
        if let Err(err) = seq_guard {
            match doc_type {
                SequenceDocType::Order => {
                    guard_write(ctx, &ctx.shop_id, "store_order", "create")?;
                }
                SequenceDocType::Rma => {
                    guard_write(ctx, &ctx.shop_id, "store_return", "create")
                        .or_else(|_| guard_write(ctx, &ctx.shop_id, "store_order_claim", "create"))
                        .or_else(|_| {
                            guard_write(ctx, &ctx.shop_id, "store_order_exchange", "create")
                        })?;
                }
                _ => return Err(err),
            }
        }
        let seq_row = store
            .query_one_opt(
                "SELECT * FROM store_sequences WHERE shop_id = ? AND doc_type = ? AND sequence_code = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), doc_type.as_str().into(), sequence_code.trim().to_ascii_uppercase().into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store_sequence".to_string(),
                id: sequence_code.to_string(),
            })?;
        let seq = decode_sequence_row(&seq_row)?;
        let (abbr, fy_m, fy_d) = match seq.company_id {
            Some(ref cid) => match StoreCompanyRepository::find_by_id(store, &ctx.shop_id, cid).await? {
                Some(c) => (c.code, c.fiscal_year_start_month, c.fiscal_year_start_day),
                None => ("MAIN".to_string(), 4, 1),
            },
            None => ("MAIN".to_string(), 4, 1),
        };
        let dt = DateTime::from_timestamp_millis(issued_at_ms).ok_or_else(|| {
            EngineError::Validation {
                code: "INVALID_TIMESTAMP",
                message: "Sequence issued_at_ms out of range".to_string(),
            }
        })?;
        let fy = compute_fiscal_year_label(dt.year(), dt.month() as u8, dt.day() as u8, fy_m, fy_d);
        let period_key = match seq.fiscal_reset {
            FiscalResetPolicy::None => "ALL".to_string(),
            FiscalResetPolicy::Yearly => format!("{:04}", dt.year()),
            FiscalResetPolicy::FiscalYear => fy.clone(),
            FiscalResetPolicy::Monthly => format!("{:04}-{:02}", dt.year(), dt.month()),
        };

        let range_opt = store
            .query_one_opt(
                "SELECT id, next_value, version FROM store_sequence_ranges WHERE shop_id = ? AND sequence_id = ? AND period_key = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), (&seq.id).into(), period_key.clone().into()],
            )
            .await?;

        let issued_seq = match range_opt {
            None => {
                let rid = StoreSequenceRangeId::new();
                let start = if seq.fiscal_reset == FiscalResetPolicy::None {
                    seq.next_value
                } else {
                    1
                };
                store
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "INSERT INTO store_sequence_ranges (id, shop_id, sequence_id, period_key, next_value, version, updated_at_ms)
                         VALUES (?, ?, ?, ?, ?, 1, ?)",
                        vec![(&rid).into(), (&ctx.shop_id).into(), (&seq.id).into(), period_key.into(), (start + 1).into(), issued_at_ms.into()],
                    )])
                    .await?;
                start
            }
            Some(ref r) => {
                let rid: StoreSequenceRangeId = row_typed_id(r, "id")?;
                let cur_val = row_i64(r, "next_value")?;
                let ver = row_i64(r, "version")?;
                let res = store
                    .exec_batch_atomic(vec![SqlStmt::new(
                        "UPDATE store_sequence_ranges SET next_value = next_value + 1, version = version + 1, updated_at_ms = ?
                         WHERE id = ? AND shop_id = ? AND version = ?",
                        vec![issued_at_ms.into(), (&rid).into(), (&ctx.shop_id).into(), ver.into()],
                    )])
                    .await?;
                if res.first().is_none_or(|x| x.rows_affected == 0) {
                    return Err(EngineError::Conflict {
                        message: "Concurrent sequence allocation conflict".to_string(),
                    });
                }
                cur_val
            }
        };

        let padded = format!("{issued_seq:0width$}", width = usize::from(seq.padding));
        let formatted = seq
            .template
            .replace("{ABBR}", &abbr)
            .replace("{FY}", &fy)
            .replace("{YYYY}", &format!("{:04}", dt.year()))
            .replace("{YY}", &format!("{:02}", dt.year().rem_euclid(100)))
            .replace("{MM}", &format!("{:02}", dt.month()))
            .replace("{DD}", &format!("{:02}", dt.day()))
            .replace("{SEQ}", &padded);
        Ok(formatted)
    }
}

pub fn compute_fiscal_year_label(year: i32, month: u8, day: u8, fy_m: u8, fy_d: u8) -> String {
    let start_year = if month > fy_m || (month == fy_m && day >= fy_d) {
        year
    } else {
        year - 1
    };
    if fy_m == 1 && fy_d == 1 {
        format!("{start_year:04}")
    } else {
        format!("{:02}-{:02}", start_year.rem_euclid(100), (start_year + 1).rem_euclid(100))
    }
}

fn decode_sequence_row(row: &Map<String, Value>) -> Result<StoreSequenceDto, EngineError> {
    let pad = u8::try_from(row_i64(row, "padding")?)
        .map_err(|_| EngineError::Permanent("Invalid sequence padding".into()))?;
    Ok(StoreSequenceDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        company_id: row_opt_typed_id(row, "company_id")?,
        doc_type: SequenceDocType::parse(&row_str(row, "doc_type")?)?,
        sequence_code: row_str(row, "sequence_code")?,
        template: row_str(row, "template")?,
        mode: SequenceMode::parse(&row_str(row, "mode")?)?,
        fiscal_reset: FiscalResetPolicy::parse(&row_str(row, "fiscal_reset")?)?,
        padding: pad,
        next_value: row_i64(row, "next_value")?,
        last_issued_at_ms: row_opt_i64(row, "last_issued_at_ms"),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
