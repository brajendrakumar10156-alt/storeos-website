//! D1/SQLite repositories for GST configs, multi-branch GSTIN profiles,
//! encrypted `tax_identifiers`, exemption certificates, invoices, credit notes, & e-Waybills.

use crate::decoders::opt_text_sql;
use crate::decoders_gst::{
    decode_credit_note_row, decode_exemption_cert_row, decode_gst_invoice_line_row,
    decode_gst_invoice_row, decode_gstin_profile_row, decode_tax_config_row,
    decode_tax_identifier_row,
};
use crate::models_gst::{
    GstCreditNoteDto, GstInvoiceDto, GstInvoiceLineDto, IdentifierOwnerKind, TaxConfigDto,
    TaxExemptionCertDto, TaxGstinProfileDto, TaxIdentifierDto, TaxIdentifierKind,
};
use crate::models_gst_inputs::{
    EwayBillDto, EwayTransactionType, LowerDeductionCertDto, TaxWithholdingEntryDto,
    WithholdingBaseKind, WithholdingStatus,
};
use serde_json::Value;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    EngineError, GstInvoiceId, SellerId, ShopId, TaxGstinProfileId,
};
use storeos_mod_common::rows::{row_i64, row_opt_str, row_opt_typed_id, row_str, row_typed_id};

pub struct GstRepository;

impl GstRepository {
    pub async fn find_tax_config(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<TaxConfigDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tax_configs WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        row.as_ref().map(decode_tax_config_row).transpose()
    }

    pub async fn find_gstin_profile_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        profile_id: &TaxGstinProfileId,
    ) -> Result<Option<TaxGstinProfileDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM tax_gstin_profiles WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), profile_id.into()],
            )
            .await?;
        row.as_ref().map(decode_gstin_profile_row).transpose()
    }

    pub async fn find_gstin_profile_by_scope(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        seller_id: Option<&SellerId>,
        gstin: &str,
        fiscal_year: &str,
    ) -> Result<Option<TaxGstinProfileDto>, EngineError> {
        let seller_key = seller_id.map(SellerId::as_str).unwrap_or("");
        let row = store
            .query_one_opt(
                "SELECT * FROM tax_gstin_profiles
                 WHERE shop_id = ? AND COALESCE(seller_id, '') = ? AND gstin = ? AND fiscal_year = ?
                 LIMIT 1",
                vec![
                    shop_id.into(),
                    seller_key.into(),
                    gstin.into(),
                    fiscal_year.into(),
                ],
            )
            .await?;
        row.as_ref().map(decode_gstin_profile_row).transpose()
    }

    pub async fn find_tax_identifier(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        owner_kind: IdentifierOwnerKind,
        owner_id: &str,
        kind: TaxIdentifierKind,
    ) -> Result<Option<(TaxIdentifierDto, String)>, EngineError> {
        let okind = match owner_kind {
            IdentifierOwnerKind::Customer => "CUSTOMER",
            IdentifierOwnerKind::Company => "COMPANY",
            IdentifierOwnerKind::Seller => "SELLER",
            IdentifierOwnerKind::CartOverride => "CART_OVERRIDE",
            IdentifierOwnerKind::OrderSnapshot => "ORDER_SNAPSHOT",
        };
        let ikind = match kind {
            TaxIdentifierKind::Gstin => "GSTIN",
            TaxIdentifierKind::PanNumber => "PAN_NUMBER",
            TaxIdentifierKind::TanNumber => "TAN_NUMBER",
            TaxIdentifierKind::VatId => "VAT_ID",
            TaxIdentifierKind::Uin => "UIN",
        };
        let row = store
            .query_one_opt(
                "SELECT * FROM tax_identifiers
                 WHERE shop_id = ? AND owner_kind = ? AND owner_id = ? AND identifier_kind = ? LIMIT 1",
                vec![shop_id.into(), okind.into(), owner_id.into(), ikind.into()],
            )
            .await?;
        match row {
            Some(ref map) => {
                let sealed = row_str(map, "value_sealed")?;
                Ok(Some((decode_tax_identifier_row(map)?, sealed)))
            }
            None => Ok(None),
        }
    }

    pub async fn list_exemption_certs_for_party(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: Option<&str>,
        company_id: Option<&str>,
        country_code: &str,
    ) -> Result<Vec<TaxExemptionCertDto>, EngineError> {
        if customer_id.is_none() && company_id.is_none() {
            return Ok(Vec::new());
        }
        let res = store
            .query_all(
                "SELECT * FROM tax_exemption_certificates
                 WHERE shop_id = ? AND country_code = ? AND status = 'VERIFIED'
                   AND ((? IS NOT NULL AND customer_id = ?) OR (? IS NOT NULL AND company_id = ?))",
                vec![
                    shop_id.into(),
                    country_code.into(),
                    opt_text_sql(customer_id),
                    opt_text_sql(customer_id),
                    opt_text_sql(company_id),
                    opt_text_sql(company_id),
                ],
            )
            .await?;
        res.rows.iter().map(decode_exemption_cert_row).collect()
    }

    pub async fn find_invoice_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        invoice_id: &GstInvoiceId,
    ) -> Result<Option<GstInvoiceDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM gst_invoices WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), invoice_id.into()],
            )
            .await?;
        row.as_ref().map(decode_gst_invoice_row).transpose()
    }

    pub async fn list_invoice_lines(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        invoice_id: &GstInvoiceId,
    ) -> Result<Vec<GstInvoiceLineDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM gst_invoice_lines WHERE shop_id = ? AND gst_invoice_id = ? ORDER BY id ASC",
                vec![shop_id.into(), invoice_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_gst_invoice_line_row).collect()
    }

    pub async fn list_invoices_in_range(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        from_ms: i64,
        to_ms_excl: i64,
    ) -> Result<Vec<GstInvoiceDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM gst_invoices
                 WHERE shop_id = ? AND status = 'ISSUED' AND issued_at_ms >= ? AND issued_at_ms < ?
                 ORDER BY issued_at_ms ASC",
                vec![shop_id.into(), from_ms.into(), to_ms_excl.into()],
            )
            .await?;
        res.rows.iter().map(decode_gst_invoice_row).collect()
    }

    pub async fn list_credit_notes_in_range(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        from_ms: i64,
        to_ms_excl: i64,
    ) -> Result<Vec<GstCreditNoteDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM gst_credit_notes
                 WHERE shop_id = ? AND issued_at_ms >= ? AND issued_at_ms < ?
                 ORDER BY issued_at_ms ASC",
                vec![shop_id.into(), from_ms.into(), to_ms_excl.into()],
            )
            .await?;
        res.rows.iter().map(decode_credit_note_row).collect()
    }

    pub async fn find_ldc_by_pan_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        pan_hmac: &str,
        section_code: &str,
        now_ms: i64,
    ) -> Result<Option<LowerDeductionCertDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM lower_deduction_certs
                 WHERE shop_id = ? AND pan_number_hmac = ? AND section_code = ?
                   AND valid_from_ms <= ? AND valid_to_ms >= ?
                 LIMIT 1",
                vec![
                    shop_id.into(),
                    pan_hmac.into(),
                    section_code.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )
            .await?;
        row.as_ref().map(decode_ldc_row).transpose()
    }

    pub async fn sum_fy_withholding_base(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fy: &str,
        pan_hmac: &str,
        section_code: &str,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COALESCE(SUM(taxable_base_minor), 0) AS total_base
                 FROM tax_withholding_entries
                 WHERE shop_id = ? AND financial_year = ? AND pan_number_hmac = ?
                   AND section_code = ?",
                vec![shop_id.into(), fy.into(), pan_hmac.into(), section_code.into()],
            )
            .await?;
        Ok(row
            .and_then(|r| r.get("total_base").and_then(Value::as_i64))
            .unwrap_or(0)
            .max(0))
    }

    pub async fn list_withholding_in_range(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        from_ms: i64,
        to_ms_excl: i64,
    ) -> Result<Vec<TaxWithholdingEntryDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM tax_withholding_entries
                 WHERE shop_id = ? AND created_at_ms >= ? AND created_at_ms < ?
                 ORDER BY created_at_ms ASC",
                vec![shop_id.into(), from_ms.into(), to_ms_excl.into()],
            )
            .await?;
        res.rows.iter().map(decode_withholding_row).collect()
    }
}

pub fn decode_eway_row(r: &serde_json::Map<String, Value>) -> Result<EwayBillDto, EngineError> {
    let tx_type = match row_str(r, "transaction_type")?.as_str() {
        "REGULAR" => EwayTransactionType::Regular,
        "BILL_TO_SHIP_TO" => EwayTransactionType::BillToShipTo,
        "BILL_FROM_DISPATCH_FROM" => EwayTransactionType::BillFromDispatchFrom,
        "COMBINATION" => EwayTransactionType::Combination,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_EWAY_TX_TYPE",
                message: format!("Unknown eway transaction_type '{other}'"),
            });
        }
    };
    Ok(EwayBillDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        gst_invoice_id: row_typed_id(r, "gst_invoice_id")?,
        transaction_type: tx_type,
        dispatch_pincode: row_str(r, "dispatch_pincode")?,
        delivery_pincode: row_str(r, "delivery_pincode")?,
        distance_km: row_i64(r, "distance_km")?,
        transporter_id: row_opt_str(r, "transporter_id"),
        vehicle_no: row_opt_str(r, "vehicle_no"),
        ewb_number: row_opt_str(r, "ewb_number"),
        ewb_valid_until_ms: storeos_mod_common::rows::row_opt_i64(r, "ewb_valid_until_ms"),
        status: row_str(r, "status")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}

fn decode_ldc_row(r: &serde_json::Map<String, Value>) -> Result<LowerDeductionCertDto, EngineError> {
    Ok(LowerDeductionCertDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        pan_number_masked: row_str(r, "pan_number_masked")?,
        section_code: row_str(r, "section_code")?,
        certificate_no: row_str(r, "certificate_no")?,
        reduced_rate_ppm: row_i64(r, "reduced_rate_ppm")?,
        limit_minor: row_i64(r, "limit_minor")?,
        utilized_minor: row_i64(r, "utilized_minor")?,
        valid_from_ms: row_i64(r, "valid_from_ms")?,
        valid_to_ms: row_i64(r, "valid_to_ms")?,
    })
}

fn decode_withholding_row(
    r: &serde_json::Map<String, Value>,
) -> Result<TaxWithholdingEntryDto, EngineError> {
    let base_kind = match row_str(r, "base_kind")?.as_str() {
        "GROSS_TOTAL" => WithholdingBaseKind::GrossTotal,
        "NET_TOTAL" => WithholdingBaseKind::NetTotal,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_WHLD_BASE",
                message: format!("Unknown withholding base_kind '{other}'"),
            });
        }
    };
    let status = match row_str(r, "status")?.as_str() {
        "UNDER_WITHHELD" => WithholdingStatus::UnderWithheld,
        "SETTLED" => WithholdingStatus::Settled,
        "OVER_WITHHELD" => WithholdingStatus::OverWithheld,
        "REVERSED" => WithholdingStatus::Reversed,
        other => {
            return Err(EngineError::Validation {
                code: "CORRUPT_WHLD_STATUS",
                message: format!("Unknown withholding status '{other}'"),
            });
        }
    };
    Ok(TaxWithholdingEntryDto {
        id: row_typed_id(r, "id")?,
        shop_id: row_typed_id(r, "shop_id")?,
        financial_year: row_str(r, "financial_year")?,
        gst_invoice_id: row_opt_typed_id(r, "gst_invoice_id")?,
        credit_note_id: row_opt_typed_id(r, "credit_note_id")?,
        pan_number_masked: row_str(r, "pan_number_masked")?,
        section_code: row_str(r, "section_code")?,
        base_kind,
        taxable_base_minor: row_i64(r, "taxable_base_minor")?,
        withheld_minor: row_i64(r, "withheld_minor")?,
        status,
        ldc_id: row_opt_typed_id(r, "ldc_id")?,
        created_at_ms: row_i64(r, "created_at_ms")?,
    })
}
