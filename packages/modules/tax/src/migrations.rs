//! D1/SQLite DDL migrations (`MODULE_KEY = "tax"`, `SCHEMA_VERSION = 1`),
//! CHECK constraints, SQLite NULL-safe partial unique indexes, and system provider bootstrap.

use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::types::{EngineError, ShopId, TaxProviderConfigId};
use storeos_mod_common::{apply_versioned_migrations, row_str, MigrationStep};

pub const MODULE_KEY: &str = "tax";
pub const SCHEMA_VERSION: u32 = 2;
pub const SYSTEM_TAX_PROVIDER_ID: &str = "tp_system";

pub const DDL_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS tax_providers (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        name TEXT NOT NULL,
        is_enabled INTEGER NOT NULL DEFAULT 1,
        is_system INTEGER NOT NULL DEFAULT 0,
        capabilities_json TEXT NOT NULL,
        config_masked_json TEXT NOT NULL DEFAULT '{}',
        sealed_credentials TEXT,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_provider_unique
     ON tax_providers(shop_id, provider_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS tax_regions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        country_code TEXT NOT NULL,
        province_code TEXT,
        postal_pattern TEXT,
        postal_range_start INTEGER,
        postal_range_end INTEGER,
        parent_id TEXT,
        provider_id TEXT,
        default_combinable INTEGER NOT NULL DEFAULT 0,
        default_tax_rate_ppm INTEGER NOT NULL DEFAULT 0,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_by TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (parent_id IS NULL OR provider_id IS NULL),
        CHECK (parent_id IS NULL OR province_code IS NOT NULL OR postal_pattern IS NOT NULL OR postal_range_start IS NOT NULL),
        CHECK (postal_range_start IS NULL OR postal_range_end IS NULL OR postal_range_start <= postal_range_end)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_region_country_root
     ON tax_regions(shop_id, country_code)
     WHERE province_code IS NULL AND postal_pattern IS NULL AND postal_range_start IS NULL AND deleted_at_ms IS NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_region_subdivision
     ON tax_regions(
         shop_id,
         country_code,
         COALESCE(province_code, ''),
         COALESCE(postal_pattern, ''),
         COALESCE(postal_range_start, -1),
         COALESCE(postal_range_end, -1)
     )
     WHERE deleted_at_ms IS NULL AND (province_code IS NOT NULL OR postal_pattern IS NOT NULL OR postal_range_start IS NOT NULL)",
    "CREATE INDEX IF NOT EXISTS idx_tax_region_parent ON tax_regions(shop_id, parent_id)",
    "CREATE TABLE IF NOT EXISTS tax_rates (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        tax_region_id TEXT NOT NULL,
        name TEXT NOT NULL,
        code TEXT NOT NULL,
        rate_ppm INTEGER NOT NULL,
        cess_ppm INTEGER NOT NULL DEFAULT 0,
        fixed_per_qty_minor INTEGER NOT NULL DEFAULT 0,
        tax_scope TEXT NOT NULL DEFAULT 'ALL',
        is_default INTEGER NOT NULL DEFAULT 0,
        is_combinable INTEGER NOT NULL DEFAULT 0,
        is_compound INTEGER NOT NULL DEFAULT 0,
        price_include_override INTEGER,
        customer_group_id TEXT,
        effective_from_ms INTEGER,
        expires_at_ms INTEGER,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_by TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (rate_ppm >= 0 AND rate_ppm <= 1000000),
        CHECK (cess_ppm >= 0 AND cess_ppm <= 1000000)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_rate_single_default
     ON tax_rates(shop_id, tax_region_id) WHERE is_default = 1 AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_tax_rate_region ON tax_rates(shop_id, tax_region_id)",
    "CREATE TABLE IF NOT EXISTS tax_rate_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        tax_rate_id TEXT NOT NULL,
        reference TEXT NOT NULL,
        reference_id TEXT NOT NULL,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_by TEXT,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_rate_rule_unique
     ON tax_rate_rules(shop_id, tax_rate_id, reference, reference_id) WHERE deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_tax_rate_rule_ref ON tax_rate_rules(shop_id, reference, reference_id)",
    "CREATE TABLE IF NOT EXISTS tax_lines (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        target_kind TEXT NOT NULL,
        target_id TEXT NOT NULL,
        order_or_cart_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        tax_rate_id TEXT,
        code TEXT NOT NULL,
        description TEXT,
        rate_ppm INTEGER NOT NULL,
        amount_minor INTEGER NOT NULL,
        is_inclusive INTEGER NOT NULL DEFAULT 0,
        is_manual INTEGER NOT NULL DEFAULT 0,
        is_frozen INTEGER NOT NULL DEFAULT 0,
        taxability_reason TEXT NOT NULL DEFAULT 'STANDARD_RATED',
        country_code TEXT NOT NULL,
        state_code TEXT,
        original_tax_line_id TEXT,
        data_json TEXT NOT NULL DEFAULT '{}',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_tax_lines_doc ON tax_lines(shop_id, order_or_cart_id, target_kind, target_id, provider_id)",
    "CREATE INDEX IF NOT EXISTS idx_tax_lines_orig ON tax_lines(shop_id, original_tax_line_id)",
    "CREATE TABLE IF NOT EXISTS tax_identifiers (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        owner_kind TEXT NOT NULL,
        owner_id TEXT NOT NULL,
        identifier_kind TEXT NOT NULL,
        value_sealed TEXT NOT NULL,
        value_hmac TEXT NOT NULL,
        value_masked TEXT NOT NULL,
        country_code TEXT NOT NULL,
        state_code TEXT,
        gst_category TEXT NOT NULL,
        verification_status TEXT NOT NULL DEFAULT 'UNVERIFIED',
        is_frozen INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_identifier_owner
     ON tax_identifiers(shop_id, owner_kind, owner_id, identifier_kind)",
    "CREATE TABLE IF NOT EXISTS tax_exemption_certificates (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        customer_id TEXT,
        company_id TEXT,
        country_code TEXT NOT NULL,
        state_code TEXT,
        reason_code TEXT NOT NULL,
        certificate_number TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'PENDING',
        valid_from_ms INTEGER NOT NULL,
        expires_at_ms INTEGER,
        item_overrides_json TEXT NOT NULL DEFAULT '[]',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_tax_exemption_party ON tax_exemption_certificates(shop_id, customer_id, company_id, country_code)",
    "CREATE TABLE IF NOT EXISTS tax_configs (
        shop_id TEXT PRIMARY KEY,
        gst_mode TEXT NOT NULL,
        composition_rate_ppm INTEGER NOT NULL DEFAULT 0,
        default_gstin_profile_id TEXT,
        seller_state_code TEXT,
        annual_turnover_minor INTEGER NOT NULL DEFAULT 0,
        eway_threshold_minor INTEGER NOT NULL DEFAULT 5000000,
        einvoice_turnover_threshold_minor INTEGER NOT NULL DEFAULT 5000000000,
        require_verified_gstin INTEGER NOT NULL DEFAULT 0,
        enable_tcs_tds INTEGER NOT NULL DEFAULT 0,
        b2cl_threshold_minor INTEGER NOT NULL DEFAULT 10000000,
        rounding_mode TEXT NOT NULL DEFAULT 'PER_LINE',
        cash_rounding_interval_minor INTEGER NOT NULL DEFAULT 0,
        shipping_tax_strategy TEXT NOT NULL DEFAULT 'HIGHEST_ITEM_RATE',
        fixed_shipping_tax_bps INTEGER NOT NULL DEFAULT 0,
        shipping_sac_code TEXT NOT NULL DEFAULT '996812',
        seller_upi_vpa TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS tax_gstin_profiles (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        location_id TEXT,
        gstin TEXT NOT NULL,
        pan_number TEXT NOT NULL,
        legal_name TEXT NOT NULL,
        trade_name TEXT,
        address_line_1 TEXT NOT NULL,
        address_line_2 TEXT,
        city TEXT NOT NULL,
        pincode TEXT NOT NULL,
        state_code TEXT NOT NULL,
        lut_number TEXT,
        lut_valid_from_ms INTEGER,
        lut_valid_to_ms INTEGER,
        fiscal_year TEXT NOT NULL,
        invoice_prefix TEXT NOT NULL DEFAULT 'INV',
        credit_note_prefix TEXT NOT NULL DEFAULT 'CN',
        next_invoice_seq INTEGER NOT NULL DEFAULT 1,
        next_cn_seq INTEGER NOT NULL DEFAULT 1,
        is_active INTEGER NOT NULL DEFAULT 1,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_gstin_profile_scope
     ON tax_gstin_profiles(shop_id, COALESCE(seller_id, ''), gstin, fiscal_year)",
    "CREATE TABLE IF NOT EXISTS gst_invoices (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        order_id TEXT NOT NULL,
        gstin_profile_id TEXT NOT NULL,
        seller_id TEXT,
        fiscal_year TEXT NOT NULL,
        invoice_number TEXT NOT NULL,
        document_kind TEXT NOT NULL,
        supply_type TEXT NOT NULL,
        gst_mode TEXT NOT NULL,
        gstr_section TEXT NOT NULL,
        is_reverse_charge INTEGER NOT NULL DEFAULT 0,
        is_lut_wop INTEGER NOT NULL DEFAULT 0,
        seller_gstin TEXT,
        seller_state_code TEXT NOT NULL,
        buyer_gstin TEXT,
        buyer_pan_number_masked TEXT,
        buyer_state_code TEXT NOT NULL,
        buyer_gst_category TEXT NOT NULL,
        seller_snapshot_json TEXT NOT NULL,
        buyer_snapshot_json TEXT NOT NULL,
        dispatch_snapshot_json TEXT,
        ship_snapshot_json TEXT,
        export_snapshot_json TEXT,
        taxable_minor INTEGER NOT NULL,
        cgst_minor INTEGER NOT NULL,
        sgst_minor INTEGER NOT NULL,
        igst_minor INTEGER NOT NULL,
        cess_minor INTEGER NOT NULL DEFAULT 0,
        tcs_minor INTEGER NOT NULL DEFAULT 0,
        tds_minor INTEGER NOT NULL DEFAULT 0,
        round_off_minor INTEGER NOT NULL DEFAULT 0,
        total_minor INTEGER NOT NULL,
        requires_eway_bill INTEGER NOT NULL DEFAULT 0,
        requires_einvoice INTEGER NOT NULL DEFAULT 0,
        irn_status TEXT NOT NULL DEFAULT 'NOT_APPLICABLE',
        irn TEXT,
        ack_no TEXT,
        ack_dt TEXT,
        signed_qr_code TEXT,
        signed_invoice_jwt TEXT,
        einvoice_payload_json TEXT,
        hsn_summary_json TEXT NOT NULL,
        upi_qr_payload TEXT,
        is_frozen INTEGER NOT NULL DEFAULT 1,
        status TEXT NOT NULL DEFAULT 'ISSUED',
        issued_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, invoice_number)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_gst_invoice_active_order
     ON gst_invoices(shop_id, order_id, COALESCE(seller_id, ''), seller_state_code, COALESCE(seller_gstin, ''))
     WHERE status = 'ISSUED'",
    "CREATE INDEX IF NOT EXISTS idx_gst_invoices_period ON gst_invoices(shop_id, issued_at_ms)",
    "CREATE TABLE IF NOT EXISTS gst_invoice_lines (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        gst_invoice_id TEXT NOT NULL,
        source_line_id TEXT NOT NULL,
        sku TEXT NOT NULL,
        title TEXT NOT NULL,
        hsn_code TEXT NOT NULL,
        is_service INTEGER NOT NULL DEFAULT 0,
        is_eco_9_5 INTEGER NOT NULL DEFAULT 0,
        uqc TEXT NOT NULL DEFAULT 'NOS',
        qty INTEGER NOT NULL,
        unit_price_minor INTEGER NOT NULL,
        discount_minor INTEGER NOT NULL,
        taxable_minor INTEGER NOT NULL,
        gst_rate_ppm INTEGER NOT NULL,
        cess_ppm INTEGER NOT NULL DEFAULT 0,
        cgst_minor INTEGER NOT NULL,
        sgst_minor INTEGER NOT NULL,
        igst_minor INTEGER NOT NULL,
        cess_minor INTEGER NOT NULL DEFAULT 0,
        line_total_minor INTEGER NOT NULL,
        gstr_section TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_gst_inv_lines ON gst_invoice_lines(shop_id, gst_invoice_id)",
    "CREATE TABLE IF NOT EXISTS gst_credit_notes (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        refund_id TEXT NOT NULL,
        original_invoice_id TEXT NOT NULL,
        note_kind TEXT NOT NULL DEFAULT 'CREDIT_NOTE',
        adjustment_kind TEXT NOT NULL DEFAULT 'STANDARD',
        note_number TEXT NOT NULL,
        gstr_section TEXT NOT NULL,
        reason TEXT NOT NULL,
        buyer_gstin TEXT,
        buyer_state_code TEXT NOT NULL,
        taxable_minor INTEGER NOT NULL,
        cgst_minor INTEGER NOT NULL,
        sgst_minor INTEGER NOT NULL,
        igst_minor INTEGER NOT NULL,
        cess_minor INTEGER NOT NULL DEFAULT 0,
        round_off_minor INTEGER NOT NULL DEFAULT 0,
        total_minor INTEGER NOT NULL,
        hsn_summary_json TEXT NOT NULL,
        recorded_share_lines_json TEXT NOT NULL DEFAULT '[]',
        irn TEXT,
        issued_at_ms INTEGER NOT NULL,
        UNIQUE(shop_id, note_number)
    )",
    "CREATE INDEX IF NOT EXISTS idx_gst_cn_orig ON gst_credit_notes(shop_id, original_invoice_id)",
    "CREATE TABLE IF NOT EXISTS eway_bills (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        gst_invoice_id TEXT NOT NULL,
        transaction_type TEXT NOT NULL,
        dispatch_pincode TEXT NOT NULL,
        delivery_pincode TEXT NOT NULL,
        distance_km INTEGER NOT NULL,
        transporter_id TEXT,
        vehicle_no TEXT,
        ewb_number TEXT,
        ewb_valid_until_ms INTEGER,
        status TEXT NOT NULL DEFAULT 'DRAFT',
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_eway_invoice ON eway_bills(shop_id, gst_invoice_id)",
    "CREATE TABLE IF NOT EXISTS lower_deduction_certs (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        pan_number_sealed TEXT NOT NULL,
        pan_number_hmac TEXT NOT NULL,
        pan_number_masked TEXT NOT NULL,
        section_code TEXT NOT NULL,
        certificate_no TEXT NOT NULL,
        reduced_rate_ppm INTEGER NOT NULL,
        limit_minor INTEGER NOT NULL,
        utilized_minor INTEGER NOT NULL DEFAULT 0,
        valid_from_ms INTEGER NOT NULL,
        valid_to_ms INTEGER NOT NULL,
        UNIQUE(shop_id, certificate_no)
    )",
    "CREATE TABLE IF NOT EXISTS tax_withholding_entries (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        financial_year TEXT NOT NULL,
        gst_invoice_id TEXT,
        credit_note_id TEXT,
        pan_number_hmac TEXT NOT NULL,
        pan_number_masked TEXT NOT NULL,
        section_code TEXT NOT NULL,
        base_kind TEXT NOT NULL,
        taxable_base_minor INTEGER NOT NULL,
        withheld_minor INTEGER NOT NULL,
        status TEXT NOT NULL,
        ldc_id TEXT,
        created_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_whld_fy_pan ON tax_withholding_entries(shop_id, financial_year, pan_number_hmac, section_code)",
    "CREATE TABLE IF NOT EXISTS ca_export_batches (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        period_yyyymm TEXT NOT NULL,
        b2b_count INTEGER NOT NULL,
        b2cl_count INTEGER NOT NULL,
        b2cs_count INTEGER NOT NULL,
        exp_count INTEGER NOT NULL,
        sez_count INTEGER NOT NULL,
        cdnr_count INTEGER NOT NULL,
        cdnur_count INTEGER NOT NULL,
        outward_taxable_minor INTEGER NOT NULL,
        net_tax_minor INTEGER NOT NULL,
        payload_sha256 TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL
    )",
];

const STEP_2_DDL_STATEMENTS: &[&str] = &[
    "ALTER TABLE gst_invoice_lines ADD COLUMN spv_pretaxed_offset_minor INTEGER NOT NULL DEFAULT 0",
];

const MIGRATION_STEPS: &[MigrationStep] = &[
    MigrationStep {
        version: 1,
        statements: DDL_STATEMENTS,
    },
    MigrationStep {
        version: SCHEMA_VERSION,
        statements: STEP_2_DDL_STATEMENTS,
    },
];

/// Applies idempotent chunked D1 migrations for `storeos-tax`.
pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let _ = apply_versioned_migrations(store, MODULE_KEY, MIGRATION_STEPS, now_ms).await?;
    Ok(())
}

/// Idempotently registers the built-in system tax provider (`tp_system`) for a shop.
pub async fn ensure_system_tax_provider(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    now_ms: i64,
) -> Result<TaxProviderConfigId, EngineError> {
    let caps = r#"{"supports_local_tax":true,"supports_reverse_charge":true,"supports_proportional_shipping":true,"supports_einvoice":true,"supports_external_sync":false}"#;
    let candidate = TaxProviderConfigId::new();
    store
        .exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO tax_providers (id, shop_id, provider_id, name, is_enabled, is_system, capabilities_json, config_masked_json, sealed_credentials, created_at_ms, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, 'System Tax Engine', 1, 1, ?, '{}', NULL, ?, ?, NULL)
             ON CONFLICT(shop_id, provider_id) WHERE deleted_at_ms IS NULL DO NOTHING",
            vec![
                (&candidate).into(),
                shop_id.into(),
                SYSTEM_TAX_PROVIDER_ID.into(),
                caps.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )])
        .await?;

    let row = store
        .query_one_opt(
            "SELECT id FROM tax_providers WHERE shop_id = ? AND provider_id = ? AND deleted_at_ms IS NULL LIMIT 1",
            vec![shop_id.into(), SYSTEM_TAX_PROVIDER_ID.into()],
        )
        .await?
        .ok_or_else(|| EngineError::Permanent("Failed to seed system tax provider".to_string()))?;

    let raw_id = row_str(&row, "id")?;
    TaxProviderConfigId::parse(&raw_id)
}
