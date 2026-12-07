//! StoreOS V2 Multi-Jurisdiction Tax, India Multi-Branch GST, NIC e-Invoice JSON v1.1,
//! e-Waybill, TDS/TCS Withholding, Pure-Rust PDF & CA Compliance Engine (`packages/modules/tax`).

#![forbid(unsafe_code)]

pub mod ca_export;
pub mod ca_workbook;
pub mod calculation_service;
pub mod compliance;
pub mod decoders;
pub mod decoders_gst;
pub mod einvoice;
pub mod engine_calc;
pub mod engine_calc_alloc;
pub mod engine_gst;
pub mod engine_gst_shipping;
pub mod engine_rules;
pub mod gst_config_ops;
pub mod gst_credit_note_ops;
pub mod gst_service;
pub mod migrations;
pub mod models;
pub mod models_gst;
pub mod models_gst_inputs;
pub mod models_gst_invoice;
pub mod models_inputs;
pub mod pdf_invoice;
pub mod provider;
pub mod region_rate_ops;
pub mod region_rate_service;
pub mod repository;
pub mod repository_gst;
pub mod service;
pub mod tax_identity_service;
pub mod validators;
pub mod withholding_ops;

pub use calculation_service::TaxCalculationService;
pub use compliance::ComplianceService;
pub use einvoice::{
    build_nic_einvoice_json_v1_1, mark_irn_pending, record_irn_generated, recover_duplicate_irn_2150,
};
pub use gst_service::GstService;
pub use migrations::{
    apply_migrations, ensure_system_tax_provider, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION,
    SYSTEM_TAX_PROVIDER_ID,
};
pub use models::*;
pub use models_gst::*;
pub use models_gst_inputs::*;
pub use models_inputs::*;
pub use pdf_invoice::{render_a4_gst_invoice_pdf, render_thermal_80mm_pos_pdf};
pub use provider::{SansIoTaxHttpRequest, SystemTaxProvider, TaxProvider, TaxProviderError};
pub use region_rate_service::TaxRegionRateService;
pub use repository::TaxRepository;
pub use repository_gst::GstRepository;
pub use service::TaxService;
pub use tax_identity_service::ResolvedTaxIdentifier;

#[cfg(test)]
mod test_sqlite;
#[cfg(test)]
mod tests_cross_module_e2e;
#[cfg(test)]
mod tests_einvoice_compliance;
#[cfg(test)]
mod tests_gst_compliance;
#[cfg(test)]
mod tests_pdf_ca_exports;
#[cfg(test)]
mod tests_provider_crud;
#[cfg(test)]
mod tests_review_calc_security;
#[cfg(test)]
mod tests_review_gst_occ;
#[cfg(test)]
mod tests_review_occ_xlsx;
#[cfg(test)]
mod tests_rules_precision;
#[cfg(test)]
mod tests_security_sqlite;
