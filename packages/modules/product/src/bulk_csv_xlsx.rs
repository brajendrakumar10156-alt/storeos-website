//! Staged bulk CSV import, formula-safe CSV export, and pure-Rust `.xlsx` workbook export.

use crate::decoders::decode_import_preview_row;
use crate::inputs::StageCsvImportInput;
use crate::models::{ProductDto, ProductImportPreviewDto};
use crate::products_service::{opt_i64_val, opt_own_val};
use crate::repository::ProductRepository;
#[cfg(feature = "exports")]
use rust_xlsxwriter::Workbook;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use storeos_kernel::db::{SqlStmt, SqlStore, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, ProductId, ProductImportId, RequestContext, VariantId};
#[cfg(feature = "exports")]
use storeos_mod_common::sanitize_csv_cell;
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, format_csv_row, guard_write, normalize_sku,
    require_non_empty, sanitize_slug, validate_country_iso2_opt, validate_hs_code_opt,
    OutboxMutation,
};

const MAX_CSV_BYTES: usize = 512 * 1024;
const MAX_CSV_ROWS: usize = 250;

pub struct BulkCsvXlsxService;

impl BulkCsvXlsxService {
    pub async fn stage_csv_import(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: StageCsvImportInput,
        now_ms: i64,
    ) -> Result<ProductImportPreviewDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let (headers, data_rows) = parse_csv_rows(&req.csv_text)?;
        let header_idx: HashMap<&str, usize> = headers
            .iter()
            .enumerate()
            .map(|(i, h)| (h.as_str(), i))
            .collect();
        let mut preview = Vec::new();
        let mut errors = Vec::new();

        for (r_idx, cells) in data_rows.iter().enumerate() {
            let line_no = r_idx + 2;
            let get = |k: &str| -> String {
                header_idx
                    .get(k)
                    .and_then(|&i| cells.get(i))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            let title_raw = get("title");
            let title = match require_non_empty(&title_raw, "INVALID_TITLE", "Title", 200) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("Row {line_no}: {e}"));
                    continue;
                }
            };
            let handle_raw = get("handle");
            let handle_cand = if handle_raw.is_empty() { title.as_str() } else { handle_raw.as_str() };
            let handle = match sanitize_slug(handle_cand, "INVALID_HANDLE", 120) {
                Ok(h) => h,
                Err(e) => {
                    errors.push(format!("Row {line_no}: {e}"));
                    continue;
                }
            };
            let sku_raw = get("sku");
            let sku = if sku_raw.is_empty() {
                None
            } else {
                match normalize_sku(&sku_raw) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        errors.push(format!("Row {line_no}: {e}"));
                        continue;
                    }
                }
            };
            let mrp_raw = get("mrp_minor");
            let mrp_minor: Option<i64> = if mrp_raw.is_empty() {
                None
            } else {
                match mrp_raw.parse::<i64>() {
                    Ok(n) if n >= 0 => Some(n),
                    _ => {
                        errors.push(format!("Row {line_no}: mrp_minor must be non-negative integer"));
                        continue;
                    }
                }
            };
            let hsn_raw = get("hs_code");
            let hs_code = match validate_hs_code_opt(if hsn_raw.is_empty() { None } else { Some(hsn_raw) }) {
                Ok(h) => h,
                Err(e) => {
                    errors.push(format!("Row {line_no}: {e}"));
                    continue;
                }
            };
            let country_raw = get("origin_country");
            let country = match validate_country_iso2_opt(if country_raw.is_empty() { None } else { Some(country_raw) }) {
                Ok(c) => c,
                Err(e) => {
                    errors.push(format!("Row {line_no}: {e}"));
                    continue;
                }
            };
            preview.push(json!({
                "title": title,
                "handle": handle,
                "sku": sku,
                "mrp_minor": mrp_minor,
                "hs_code": hs_code,
                "origin_country": country,
            }));
        }

        let imp_id = ProductImportId::new();
        let prev_json =
            serde_json::to_string(&preview).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let errs_json =
            serde_json::to_string(&errors).map_err(|e| EngineError::Permanent(e.to_string()))?;
        let who = actor_label_for_audit(&ctx.actor);

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_imports (id, shop_id, status, total_rows, valid_rows, error_count, preview_json, errors_json, created_by, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, 'STAGED', ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&imp_id).into(),
                    (&ctx.shop_id).into(),
                    (data_rows.len() as i64).into(),
                    (preview.len() as i64).into(),
                    (errors.len() as i64).into(),
                    prev_json.into(),
                    errs_json.into(),
                    who.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_import.staged",
                json!({ "import_id": imp_id.as_str(), "valid": preview.len(), "errors": errors.len() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, status, total_rows, valid_rows, error_count, preview_json, errors_json, created_by, created_at_ms FROM product_imports WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&imp_id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Staged import missing".to_string()))?;
        decode_import_preview_row(&row)
    }

    pub async fn commit_staged_import(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        import_id: &ProductImportId,
        now_ms: i64,
    ) -> Result<Vec<ProductId>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, status, total_rows, valid_rows, error_count, preview_json, errors_json, created_by, created_at_ms FROM product_imports WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![(&ctx.shop_id).into(), import_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_import".to_string(),
                id: import_id.to_string(),
            })?;
        let preview = decode_import_preview_row(&row)?;
        if preview.status != "STAGED" {
            return Err(EngineError::Conflict {
                message: format!("Import {import_id} already in status {}", preview.status),
            });
        }
        let mut stmts = Vec::new();
        let mut ids = Vec::with_capacity(preview.preview_rows.len());
        for entry in &preview.preview_rows {
            let obj = entry.as_object().cloned().unwrap_or_else(Map::new);
            let title = obj.get("title").and_then(Value::as_str).unwrap_or("Product");
            let handle = obj.get("handle").and_then(Value::as_str).unwrap_or("product");
            let sku = obj.get("sku").and_then(Value::as_str).map(ToString::to_string);
            let mrp = obj.get("mrp_minor").and_then(Value::as_i64);
            let hs = obj.get("hs_code").and_then(Value::as_str).map(ToString::to_string);
            let country = obj.get("origin_country").and_then(Value::as_str).map(ToString::to_string);

            let pid = ProductId::new();
            let vid = VariantId::new();
            stmts.push(SqlStmt::new(
                "INSERT INTO products (id, shop_id, title, handle, product_kind, fulfillment_mode, status, mrp_minor, hs_code, origin_country, custom_fields_json, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, 'GOODS', 'PHYSICAL', 'DRAFT', ?, ?, ?, '{}', '{}', 1, ?, ?, NULL)",
                vec![(&pid).into(), (&ctx.shop_id).into(), title.into(), handle.into(), opt_i64_val(mrp), opt_own_val(hs), opt_own_val(country), now_ms.into(), now_ms.into()],
            ));
            stmts.push(SqlStmt::new(
                "INSERT INTO product_variants (id, shop_id, product_id, title, sku, allow_backorder, manage_inventory, requires_lot_tracking, variant_rank, mrp_minor, min_purchase, purchase_steps, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, 'Default', ?, 0, 1, 0, 0, ?, 1, 1, '{}', 1, ?, ?, NULL)",
                vec![(&vid).into(), (&ctx.shop_id).into(), (&pid).into(), opt_own_val(sku), opt_i64_val(mrp), now_ms.into(), now_ms.into()],
            ));
            ids.push(pid);
        }
        stmts.push(SqlStmt::new(
            "UPDATE product_imports SET status = 'COMMITTED', updated_at_ms = ? WHERE shop_id = ? AND id = ? AND status = 'STAGED'",
            vec![now_ms.into(), (&ctx.shop_id).into(), import_id.into()],
        ));
        if stmts.len() <= MAX_D1_BATCH_STATEMENTS - 2 {
            commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named("product_import.committed", json!({ "import_id": import_id.as_str(), "created": ids.len() })),
                now_ms,
            )
            .await?;
        } else {
            ProductRepository::exec_statements_chunked(store, stmts).await?;
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![],
                OutboxMutation::named("product_import.committed", json!({ "import_id": import_id.as_str(), "created": ids.len() })),
                now_ms,
            )
            .await?;
        }
        Ok(ids)
    }

    pub fn export_products_csv(products: &[ProductDto]) -> String {
        let mut out = format_csv_row(&["id", "title", "handle", "status", "sku", "mrp_minor", "hs_code", "origin_country"]);
        for p in products {
            let sku = p.variants.first().and_then(|v| v.sku.as_deref()).unwrap_or("");
            let mrp = p.mrp_minor.map(|m| m.0.to_string()).unwrap_or_default();
            let hs = p.hs_code.as_deref().unwrap_or("");
            let orig = p.origin_country.as_deref().unwrap_or("");
            out.push_str(&format_csv_row(&[p.id.as_str(), &p.title, &p.handle, p.status.as_str(), sku, &mrp, hs, orig]));
        }
        out
    }

    #[cfg(feature = "exports")]
    pub fn export_products_xlsx(products: &[ProductDto]) -> Result<Vec<u8>, EngineError> {
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        let headers = ["id", "title", "handle", "status", "sku", "mrp_minor", "hs_code", "origin_country"];
        for (col, h) in headers.iter().enumerate() {
            let col_u16 = u16::try_from(col).map_err(|_| EngineError::MathOverflow)?;
            ws.write_string(0, col_u16, *h)
                .map_err(|e| EngineError::Permanent(e.to_string()))?;
        }
        for (idx, p) in products.iter().enumerate() {
            let r = u32::try_from(idx + 1).map_err(|_| EngineError::MathOverflow)?;
            let sku = p.variants.first().and_then(|v| v.sku.as_deref()).unwrap_or("");
            let mrp = p.mrp_minor.map(|m| m.0.to_string()).unwrap_or_default();
            let cells = [
                p.id.as_str().to_string(),
                sanitize_csv_cell(&p.title),
                sanitize_csv_cell(&p.handle),
                p.status.as_str().to_string(),
                sanitize_csv_cell(sku),
                mrp,
                sanitize_csv_cell(p.hs_code.as_deref().unwrap_or("")),
                sanitize_csv_cell(p.origin_country.as_deref().unwrap_or("")),
            ];
            for (c, val) in cells.iter().enumerate() {
                let col_u16 = u16::try_from(c).map_err(|_| EngineError::MathOverflow)?;
                ws.write_string(r, col_u16, val)
                    .map_err(|e| EngineError::Permanent(e.to_string()))?;
            }
        }
        wb.save_to_buffer()
            .map_err(|e| EngineError::Permanent(e.to_string()))
    }

    #[cfg(not(feature = "exports"))]
    pub fn export_products_xlsx(_products: &[ProductDto]) -> Result<Vec<u8>, EngineError> {
        Err(EngineError::Validation {
            code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
            message: "Product XLSX export requires crate feature 'exports' or HeavyJobRunner".to_string(),
        })
    }
}

fn parse_csv_rows(csv_text: &str) -> Result<(Vec<String>, Vec<Vec<String>>), EngineError> {
    if csv_text.len() > MAX_CSV_BYTES {
        return Err(EngineError::Validation {
            code: "CSV_TOO_LARGE",
            message: "CSV payload exceeds 512 KiB D1 limit".to_string(),
        });
    }
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = csv_text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                ',' => {
                    row.push(field.trim().to_string());
                    field.clear();
                }
                '\r' | '\n' => {
                    if ch == '\r' && chars.peek() == Some(&'\n') {
                        let _ = chars.next();
                    }
                    row.push(field.trim().to_string());
                    field.clear();
                    if row.iter().any(|c| !c.is_empty()) {
                        records.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(ch),
            }
        }
        if records.len() > MAX_CSV_ROWS + 1 {
            return Err(EngineError::Validation {
                code: "CSV_ROW_LIMIT",
                message: format!("CSV import supports up to {MAX_CSV_ROWS} rows per batch"),
            });
        }
    }
    if in_quotes {
        return Err(EngineError::Validation {
            code: "MALFORMED_CSV_QUOTES",
            message: "Unterminated quoted string in CSV".to_string(),
        });
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field.trim().to_string());
        if row.iter().any(|c| !c.is_empty()) {
            records.push(row);
        }
    }
    let Some((first_row, tail)) = records.split_first() else {
        return Err(EngineError::Validation {
            code: "MISSING_CSV_ROWS",
            message: "CSV requires a header row and at least one product row".to_string(),
        });
    };
    if tail.is_empty() {
        return Err(EngineError::Validation {
            code: "MISSING_CSV_ROWS",
            message: "CSV requires at least one product data row".to_string(),
        });
    }
    let headers = first_row
        .iter()
        .map(|h| h.trim().to_ascii_lowercase().replace(' ', "_"))
        .collect();
    Ok((headers, tail.to_vec()))
}
