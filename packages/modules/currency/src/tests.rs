//! Unit & integration tests for `storeos-currency`.

#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::catalog::{find_currency_seed, CURRENCY_CATALOG};
use crate::fx_service::{
    apply_cash_rounding, build_fx_inputs_from_provider_map, FxExchangeTable,
};
use crate::migrations::apply_migrations;
use crate::models::{
    CurrencyFilter, CurrencyRateFactorDto, MarketPriorityTier, McpAuthorizedSettlement,
    McpCaptureHistoryItem, McpCaptureStatus, McpSettlementAmount, UpsertShopCurrencyInput,
};
use crate::service::CurrencyService;
use futures::executor::block_on;
use rust_decimal::Decimal;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::str::FromStr;
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::types::{CurrencyCode, CustomerId, EngineError, Paise, ShopId};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx, StubSqlStore};

fn obj_row(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[test]
fn catalog_enforces_india_bangladesh_priority_and_four_tier_precision() {
    assert_eq!(CURRENCY_CATALOG.len(), 166);
    assert_eq!(CURRENCY_CATALOG[0].code, "INR");
    assert_eq!(CURRENCY_CATALOG[0].market_tier, MarketPriorityTier::IndiaPrimary);
    assert_eq!(CURRENCY_CATALOG[1].code, "BDT");
    assert_eq!(
        CURRENCY_CATALOG[1].market_tier,
        MarketPriorityTier::BangladeshPriority
    );
    assert_eq!(CURRENCY_CATALOG[2].code, "NPR");
    assert_eq!(CURRENCY_CATALOG[3].code, "PKR");
    assert_eq!(CURRENCY_CATALOG[3].decimal_digits, 2);
    assert_eq!(find_currency_seed("idr").expect("idr").decimal_digits, 2);
    assert_eq!(find_currency_seed("iqd").expect("iqd").decimal_digits, 3);
    assert_eq!(find_currency_seed("clf").expect("clf").decimal_digits, 4);
    assert_eq!(find_currency_seed("vuv").expect("vuv").decimal_digits, 0);
    assert_eq!(
        find_currency_seed("CHF").expect("chf").rounding_minor_units,
        5
    );
}

#[test]
fn migrations_seeding_list_default_protection_and_like_escape_work() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let shop = ShopId::new();
    let ctx = test_owner_ctx(shop.clone());

    block_on(apply_migrations(&store, 1_000)).expect("migrate");
    let seeded = block_on(CurrencyService::seed_default_currencies(
        &store,
        &sink,
        &ctx,
        CurrencyCode::INR,
        &[CurrencyCode::USD],
        false,
        1_001,
    ))
    .expect("seed active 160");
    assert_eq!(seeded, 160);
    // 160 rows in chunk size 30 -> 6 atomic batches
    assert!(store.executed_batches.borrow().len() >= 6);
    assert_eq!(sink.events.borrow().len(), 0);

    // Block disabling default currency.
    store.push_query_one(Some(obj_row(json!({
        "shop_id": shop.as_str(),
        "code": "INR",
        "numeric_code": "356",
        "symbol": "Rs",
        "symbol_native": "₹",
        "name": "Indian Rupee",
        "name_plural": "Indian rupees",
        "decimal_digits": 2,
        "rounding_minor_units": 0,
        "tax_inclusive_pricing": 1,
        "is_enabled": 1,
        "is_default": 1,
        "is_legacy": 0,
        "market_tier": "INDIA_PRIMARY",
        "priority_rank": 0,
        "version": 1,
        "updated_at_ms": 1_001
    }))));
    let disable_err = block_on(CurrencyService::upsert_shop_currency(
        &store,
        &sink,
        &ctx,
        UpsertShopCurrencyInput {
            code: "inr".to_string(),
            symbol: None,
            symbol_native: None,
            name: None,
            name_plural: None,
            rounding_minor_units: None,
            tax_inclusive_pricing: None,
            is_enabled: Some(false),
            is_default: Some(true),
        },
        1_002,
    ));
    assert!(matches!(
        disable_err,
        Err(EngineError::Validation {
            code: "CANNOT_DISABLE_DEFAULT_CURRENCY",
            ..
        })
    ));

    // Storefront list enforces is_enabled = 1 and escapes LIKE wildcards.
    let customer_ctx = test_customer_ctx(shop.clone(), CustomerId::new());
    store.push_query_one(Some(obj_row(json!({ "total_count": 1 }))));
    store.push_query_all(SqlQueryResult {
        rows: vec![obj_row(json!({
            "shop_id": shop.as_str(),
            "code": "BDT",
            "numeric_code": "050",
            "symbol": "Tk",
            "symbol_native": "৳",
            "name": "Bangladeshi Taka",
            "name_plural": "Bangladeshi takas",
            "decimal_digits": 2,
            "rounding_minor_units": 0,
            "tax_inclusive_pricing": 1,
            "is_enabled": 1,
            "is_default": 0,
            "is_legacy": 0,
            "market_tier": "BANGLADESH_PRIORITY",
            "priority_rank": 1,
            "version": 1,
            "updated_at_ms": 1_001
        }))],
        rows_affected: 0,
    });
    let page = block_on(CurrencyService::list_and_count_currencies(
        &store,
        &customer_ctx,
        CurrencyFilter {
            q: Some("100%_taka".to_string()),
            ..Default::default()
        },
    ))
    .expect("storefront list");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].code, CurrencyCode::parse("BDT").expect("bdt"));
    let queries = store.recorded_queries.borrow();
    let last_list_sql = &queries[queries.len() - 1].sql;
    assert!(last_list_sql.contains("is_enabled = 1"));
    assert!(last_list_sql.contains("ORDER BY priority_rank ASC, code ASC"));
}

#[test]
fn pivot_fx_cross_decimal_rounding_provider_parse_and_expiry_work() {
    let mut rates = HashMap::new();
    rates.insert(
        CurrencyCode::INR,
        CurrencyRateFactorDto {
            currency: CurrencyCode::INR,
            to_factor: Decimal::from_str("85.00").expect("to"),
            from_factor: Decimal::ONE
                .checked_div(Decimal::from_str("85.00").expect("d"))
                .expect("inv"),
        },
    );
    rates.insert(
        CurrencyCode::JPY,
        CurrencyRateFactorDto {
            currency: CurrencyCode::JPY,
            to_factor: Decimal::from_str("150.0").expect("to"),
            from_factor: Decimal::ONE
                .checked_div(Decimal::from_str("150.0").expect("d"))
                .expect("inv"),
        },
    );
    rates.insert(
        CurrencyCode::KWD,
        CurrencyRateFactorDto {
            currency: CurrencyCode::KWD,
            to_factor: Decimal::from_str("0.307").expect("to"),
            from_factor: Decimal::ONE
                .checked_div(Decimal::from_str("0.307").expect("d"))
                .expect("inv"),
        },
    );
    let table = FxExchangeTable {
        base_currency: CurrencyCode::USD,
        rates,
        expires_at_ms: 10_000,
    };

    // 8500 INR minor (₹85.00 = $1 USD) -> 150 JPY minor (0 decimal)
    let inr_to_jpy = table
        .convert_minor(CurrencyCode::INR, CurrencyCode::JPY, 8_500, 5_000)
        .expect("inr->jpy");
    assert_eq!(inr_to_jpy.converted_minor, 150);
    assert_eq!(inr_to_jpy.formatted_output, "150");

    // $10.00 USD (1000 minor) -> 3.070 KWD (3070 fils, 3 decimals)
    let usd_to_kwd = table
        .convert_minor(CurrencyCode::USD, CurrencyCode::KWD, 1_000, 5_000)
        .expect("usd->kwd");
    assert_eq!(usd_to_kwd.converted_minor, 3_070);
    assert_eq!(usd_to_kwd.formatted_output, "3.070");

    // Swiss Franc 5-Rappen rounding: 103 -> 105, 102 -> 100
    assert_eq!(apply_cash_rounding(103, 5).expect("up"), 105);
    assert_eq!(apply_cash_rounding(102, 5).expect("down"), 100);

    // Expired rate must fail closed
    assert!(matches!(
        table.convert_minor(CurrencyCode::USD, CurrencyCode::INR, 100, 10_001),
        Err(EngineError::Validation {
            code: "FX_RATES_EXPIRED",
            ..
        })
    ));

    // Provider quote parsing ignores 0-rate entries cleanly without dividing by zero
    let mut feed = HashMap::new();
    feed.insert("USDINR".to_string(), "84.25".to_string());
    feed.insert("USDBDT".to_string(), "119.50".to_string());
    feed.insert("USDBAD".to_string(), "0".to_string());
    let parsed = build_fx_inputs_from_provider_map(
        CurrencyCode::USD,
        &feed,
        Some("USD"),
        "fallback_quotes",
        20_000,
    )
    .expect("feed parse");
    assert_eq!(parsed.len(), 3); // USD + INR + BDT (BAD=0 skipped!)
}

#[test]
fn multi_currency_processing_enforces_merchant_auth_and_capture_ceiling() {
    let shop = ShopId::new();
    let customer_ctx = test_customer_ctx(shop.clone(), CustomerId::new());
    let owner_ctx = test_owner_ctx(shop);

    // Client storefront actor cannot inject MCP data
    assert!(matches!(
        CurrencyService::guard_merchant_only_mcp(&customer_ctx.actor, true, "payment_create"),
        Err(EngineError::Forbidden { .. })
    ));
    assert!(
        CurrencyService::guard_merchant_only_mcp(&owner_ctx.actor, true, "payment_create").is_ok()
    );

    let auth_mcp = McpAuthorizedSettlement {
        amount_minor: Paise(10_000),
        currency: CurrencyCode::USD,
    };
    let history = vec![
        McpCaptureHistoryItem {
            status: McpCaptureStatus::Failed,
            settlement: Some(McpSettlementAmount {
                amount_minor: Paise(9_000),
                currency: CurrencyCode::USD,
            }),
        },
        McpCaptureHistoryItem {
            status: McpCaptureStatus::Charged,
            settlement: Some(McpSettlementAmount {
                amount_minor: Paise(6_000),
                currency: CurrencyCode::USD,
            }),
        },
    ];

    // Remaining balance is 10_000 - 6_000 = 4_000 (Failed 9_000 does not consume quota)
    assert!(CurrencyService::verify_mcp_settlement(
        true,
        Some(&auth_mcp),
        Some(&McpSettlementAmount {
            amount_minor: Paise(4_000),
            currency: CurrencyCode::USD,
        }),
        &history,
    )
    .is_ok());

    assert!(matches!(
        CurrencyService::verify_mcp_settlement(
            true,
            Some(&auth_mcp),
            Some(&McpSettlementAmount {
                amount_minor: Paise(4_001),
                currency: CurrencyCode::USD,
            }),
            &history,
        ),
        Err(EngineError::Validation {
            code: "MCP_SETTLEMENT_CEILING_EXCEEDED",
            ..
        })
    ));

    assert!(matches!(
        CurrencyService::verify_mcp_settlement(
            true,
            Some(&auth_mcp),
            Some(&McpSettlementAmount {
                amount_minor: Paise(1_000),
                currency: CurrencyCode::INR,
            }),
            &history,
        ),
        Err(EngineError::Validation {
            code: "MCP_SETTLEMENT_CURRENCY_MISMATCH",
            ..
        })
    ));

    // Unrelated stale FX row (EUR expired) must not block USD -> INR conversion using fresh INR rate.
    let store = StubSqlStore::new();
    let now = 50_000_i64;
    store.push_query_all(SqlQueryResult {
        rows: vec![
            obj_row(json!({
                "shop_id": customer_ctx.shop_id.as_str(),
                "base_currency": "USD",
                "target_currency": "EUR",
                "to_factor_str": "0.90",
                "from_factor_str": "1.111111",
                "source": "feed",
                "expires_at_ms": 10_000,
                "updated_at_ms": 5_000
            })),
            obj_row(json!({
                "shop_id": customer_ctx.shop_id.as_str(),
                "base_currency": "USD",
                "target_currency": "INR",
                "to_factor_str": "85.00",
                "from_factor_str": "0.0117647",
                "source": "feed",
                "expires_at_ms": 100_000,
                "updated_at_ms": 40_000
            })),
        ],
        rows_affected: 0,
    });
    let conv = block_on(CurrencyService::convert_amount(
        &store,
        &customer_ctx,
        CurrencyCode::USD,
        CurrencyCode::USD,
        CurrencyCode::INR,
        1_000,
        now,
    ))
    .expect("fresh INR pair works despite stale unrelated EUR row");
    assert_eq!(conv.converted_minor, 85_000);

    // Tenant shop_currencies.rounding_minor_units override applies during convert_amount_with_shop_rounding
    store.push_query_one(Some(obj_row(json!({
        "shop_id": customer_ctx.shop_id.as_str(),
        "code": "INR",
        "numeric_code": "356",
        "symbol": "INR",
        "symbol_native": "₹",
        "name": "Indian Rupee",
        "name_plural": "Indian rupees",
        "decimal_digits": 2,
        "rounding_minor_units": 100,
        "tax_inclusive_pricing": true,
        "is_enabled": true,
        "is_default": true,
        "is_legacy": false,
        "market_tier": "CORE_INDIA",
        "priority_rank": 1,
        "version": 1,
        "updated_at_ms": 1_000
    }))));
    let rounded = block_on(CurrencyService::convert_amount_with_shop_rounding(
        &store,
        &customer_ctx,
        CurrencyCode::INR,
        CurrencyCode::INR,
        CurrencyCode::INR,
        12_349,
        now,
    ))
    .expect("tenant rounding override works");
    assert_eq!(rounded.rounded_minor, 12_300);
}
