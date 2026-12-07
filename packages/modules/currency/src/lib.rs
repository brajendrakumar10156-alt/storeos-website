//! StoreOS V2 Currency module (`storeos-currency`):
//! 160+ ISO-4217 currencies prioritized `INR -> BDT -> South Asia/GCC -> International`,
//! exact 4-tier payment decimals (`0/2/3/4`), cash rounding, `rust_decimal` pivot FX conversion,
//! and fail-closed Multi-Currency Processing (`MCP`) settlement guards.

pub mod catalog;
pub mod fx_service;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod service;

#[cfg(test)]
mod tests;

pub use catalog::{find_currency_seed, CurrencySeed, CURRENCY_CATALOG};
pub use fx_service::{
    apply_cash_rounding, build_fx_inputs_from_provider_map, validate_mcp_settlement_operation,
    validate_merchant_only_mcp_update, FxExchangeTable,
};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    CurrencyDto, CurrencyFilter, CurrencyRateFactorDto, FxConversionOutcome, FxQuoteRecordDto,
    MarketPriorityTier, McpAuthorizedSettlement, McpCaptureHistoryItem, McpCaptureStatus,
    McpSettlementAmount, UpsertFxRateInput, UpsertShopCurrencyInput,
};
pub use service::CurrencyService;
