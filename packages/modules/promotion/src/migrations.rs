//! Primary D1/SQLite DDL migrations (tables 1..=8) for `storeos-promotion`.

use crate::migrations_secondary::SECONDARY_DDL;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::EngineError;
use storeos_mod_common::apply_module_migrations;

pub const MODULE_KEY: &str = "promotion";
pub const SCHEMA_VERSION: u32 = 1;

pub const PRIMARY_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS campaigns (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        name TEXT NOT NULL,
        description TEXT,
        campaign_identifier TEXT NOT NULL,
        restore_budget_on_return INTEGER NOT NULL DEFAULT 0,
        starts_at_ms INTEGER,
        ends_at_ms INTEGER,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_by TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (restore_budget_on_return IN (0, 1))
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_campaigns_shop_identifier
     ON campaigns(shop_id, campaign_identifier) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS campaign_budgets (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        campaign_id TEXT NOT NULL,
        budget_type TEXT NOT NULL,
        currency_code TEXT,
        allow_fx_conversion INTEGER NOT NULL DEFAULT 0,
        attribute_key TEXT,
        limit_minor INTEGER,
        used_minor INTEGER NOT NULL DEFAULT 0,
        limit_per_attr_minor INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (used_minor >= 0),
        CHECK (limit_minor IS NULL OR limit_minor >= 0),
        CHECK (limit_per_attr_minor IS NULL OR limit_per_attr_minor >= 0),
        CHECK (allow_fx_conversion IN (0, 1))
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_campaign_budgets_campaign
     ON campaign_budgets(shop_id, campaign_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS campaign_budget_usages (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        budget_id TEXT NOT NULL,
        attribute_value_hmac TEXT NOT NULL,
        attribute_value_masked TEXT NOT NULL,
        used_minor INTEGER NOT NULL DEFAULT 0,
        version INTEGER NOT NULL DEFAULT 1,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (used_minor >= 0)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_campaign_budget_usages_attr
     ON campaign_budget_usages(shop_id, budget_id, attribute_value_hmac) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS promotions (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        seller_id TEXT,
        campaign_id TEXT,
        code TEXT,
        code_hmac TEXT,
        promo_type TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'DRAFT',
        is_automatic INTEGER NOT NULL DEFAULT 0,
        is_tax_inclusive INTEGER NOT NULL DEFAULT 0,
        gst_discount_mode TEXT NOT NULL DEFAULT 'PRE_SUPPLY_SEC_15_3_A',
        lane TEXT NOT NULL DEFAULT 'ORDER_BASKET',
        stacking_mode TEXT NOT NULL DEFAULT 'STACKABLE',
        exclusive_scope TEXT NOT NULL DEFAULT 'MERCHANDISE_LANES_1_TO_3',
        selection_strategy TEXT NOT NULL DEFAULT 'BEST_CUSTOMER_VALUE',
        priority INTEGER NOT NULL DEFAULT 0,
        prevent_combination INTEGER NOT NULL DEFAULT 0,
        exclusion_ids_json TEXT NOT NULL DEFAULT '[]',
        bitmask_flags INTEGER NOT NULL DEFAULT 0,
        allow_fx_conversion INTEGER NOT NULL DEFAULT 0,
        allow_buy_item_as_target INTEGER NOT NULL DEFAULT 0,
        usage_limit INTEGER,
        usage_claims_count INTEGER NOT NULL DEFAULT 0,
        used_count INTEGER NOT NULL DEFAULT 0,
        per_customer_limit INTEGER,
        per_card_alias_limit INTEGER,
        only_for_staff INTEGER NOT NULL DEFAULT 0,
        skip_on_sale_items INTEGER NOT NULL DEFAULT 0,
        stack_with_catalog_promos INTEGER NOT NULL DEFAULT 1,
        skip_on_b2b_negotiated INTEGER NOT NULL DEFAULT 0,
        block_quotes_and_rfp INTEGER NOT NULL DEFAULT 1,
        payment_offer_mismatch_policy TEXT NOT NULL DEFAULT 'REJECT_PAYMENT',
        cost_bearer TEXT NOT NULL DEFAULT 'SELLER',
        shared_platform_bps INTEGER NOT NULL DEFAULT 0,
        shareable_path TEXT,
        channel_ids_json TEXT NOT NULL DEFAULT '[]',
        country_codes_json TEXT NOT NULL DEFAULT '[]',
        currency_codes_json TEXT NOT NULL DEFAULT '[]',
        customer_group_ids_json TEXT NOT NULL DEFAULT '[]',
        customer_ids_json TEXT NOT NULL DEFAULT '[]',
        localized_labels_json TEXT NOT NULL DEFAULT '{}',
        schedules_json TEXT NOT NULL DEFAULT '[]',
        starts_at_ms INTEGER,
        ends_at_ms INTEGER,
        rule_ast_json TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_by TEXT,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (shared_platform_bps >= 0 AND shared_platform_bps <= 10000),
        CHECK (usage_claims_count >= 0),
        CHECK (used_count >= 0),
        CHECK (usage_limit IS NULL OR usage_limit >= 0),
        CHECK (per_customer_limit IS NULL OR per_customer_limit >= 1),
        CHECK (per_card_alias_limit IS NULL OR per_card_alias_limit >= 1)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_promotions_shop_code_hmac
     ON promotions(shop_id, code_hmac) WHERE code_hmac IS NOT NULL AND deleted_at_ms IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_promotions_eval_active
     ON promotions(shop_id, status, is_automatic, starts_at_ms, ends_at_ms) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS promotion_application_methods (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        promotion_id TEXT NOT NULL,
        calc_kind TEXT NOT NULL,
        target_type TEXT NOT NULL,
        allocation TEXT,
        target_selection TEXT NOT NULL DEFAULT 'MOST_EXPENSIVE_FIRST',
        value_minor INTEGER NOT NULL DEFAULT 0,
        rate_bps INTEGER NOT NULL DEFAULT 0,
        max_discount_minor INTEGER,
        currency_code TEXT,
        apply_every_nth INTEGER,
        apply_to_quantity INTEGER,
        max_quantity INTEGER,
        buy_rules_min_quantity INTEGER,
        first_item_value INTEGER NOT NULL DEFAULT 0,
        additional_item_value INTEGER NOT NULL DEFAULT 0,
        threshold_minor INTEGER NOT NULL DEFAULT 0,
        gift_variant_id TEXT,
        gift_qty INTEGER NOT NULL DEFAULT 0,
        free_shipping_override INTEGER NOT NULL DEFAULT 0,
        picker_mode TEXT NOT NULL DEFAULT 'HORIZONTAL',
        margin_kind TEXT,
        margin_value INTEGER NOT NULL DEFAULT 0,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (rate_bps >= 0 AND rate_bps <= 10000),
        CHECK (value_minor >= 0),
        CHECK (gift_qty >= 0)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_promo_app_methods_promo
     ON promotion_application_methods(shop_id, promotion_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS promotion_rules (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        promotion_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        match_policy TEXT NOT NULL DEFAULT 'ALL',
        attribute TEXT NOT NULL,
        operator TEXT NOT NULL,
        description TEXT,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_promo_rules_lookup
     ON promotion_rules(shop_id, promotion_id, scope) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS promotion_rule_values (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        promotion_rule_id TEXT NOT NULL,
        value TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER
    )",
    "CREATE INDEX IF NOT EXISTS idx_promo_rule_values_rule
     ON promotion_rule_values(shop_id, promotion_rule_id) WHERE deleted_at_ms IS NULL",
    "CREATE TABLE IF NOT EXISTS promotion_set_groups (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        promotion_id TEXT NOT NULL,
        group_key TEXT NOT NULL,
        packager_key TEXT NOT NULL,
        sorter_key TEXT NOT NULL DEFAULT 'PRICE_ASC',
        min_value INTEGER NOT NULL,
        discount_scope TEXT NOT NULL DEFAULT 'WHOLE_SET',
        filter_rules_json TEXT NOT NULL,
        sort_order INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        deleted_at_ms INTEGER,
        CHECK (min_value >= 1)
    )",
    "CREATE INDEX IF NOT EXISTS idx_promo_set_groups_promo
     ON promotion_set_groups(shop_id, promotion_id, sort_order) WHERE deleted_at_ms IS NULL",
];

/// Applies idempotent D1 migrations across all 16 promotion schema tables.
pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
    let mut all = Vec::with_capacity(PRIMARY_DDL.len() + SECONDARY_DDL.len());
    all.extend_from_slice(PRIMARY_DDL);
    all.extend_from_slice(SECONDARY_DDL);
    apply_module_migrations(store, MODULE_KEY, SCHEMA_VERSION, &all, now_ms).await
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::test_sqlite::{owner_ctx, storefront_ctx, SqliteTestStore};
    use futures::executor::block_on;
    use serde_json::json;
    use storeos_kernel::db::SqlStmt;
    use storeos_kernel::links::LinkRegistry;
    use storeos_kernel::rbac::{enforce_permission, strip_restricted_fields, FieldFilterPolicy};
    use storeos_kernel::types::{CustomerId, ShopId};
    use storeos_mod_common::register_core_module_links;

    #[test]
    fn schema_links_and_migrations_enforce_constraints_and_idempotency() {
        let mut reg = LinkRegistry::new();
        register_core_module_links(&mut reg).expect("module links register cleanly");

        let store = SqliteTestStore::new();
        block_on(apply_migrations(&store, 1_000)).expect("first migration");
        block_on(apply_migrations(&store, 2_000)).expect("idempotent second migration");

        for table in [
            "campaigns",
            "campaign_budgets",
            "campaign_budget_usages",
            "promotions",
            "promotion_application_methods",
            "promotion_rules",
            "promotion_rule_values",
            "promotion_set_groups",
            "promotion_tier_slabs",
            "promotion_code_batches",
            "promotion_codes",
            "promotion_redemptions",
            "promotion_redemption_reversals",
            "payment_offer_quotes",
            "catalog_materialized_discounts",
            "store_strategy_rules",
        ] {
            assert!(store.table_exists(table), "missing table {table}");
        }

        let shop = ShopId::new();
        let bad_promo = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO promotions (id, shop_id, promo_type, shared_platform_bps, created_at_ms, updated_at_ms) VALUES ('p1', ?, 'STANDARD', 12000, 1, 1)",
            vec![shop.as_str().into()],
        )]));
        assert!(bad_promo.is_err(), "CHECK on shared_platform_bps must fail");

        let bad_budget = block_on(store.exec_batch_atomic(vec![SqlStmt::new(
            "INSERT INTO campaign_budgets (id, shop_id, campaign_id, budget_type, used_minor, created_at_ms, updated_at_ms) VALUES ('b1', ?, 'c1', 'SPEND', -5, 1, 1)",
            vec![shop.as_str().into()],
        )]));
        assert!(bad_budget.is_err(), "CHECK on used_minor >= 0 must fail");
    }

    #[test]
    fn rbac_redacts_promo_secrets_and_permits_storefront_read() {
        let shop = ShopId::new();
        let guest = storefront_ctx(shop.clone(), None);
        let cust = storefront_ctx(shop.clone(), Some(CustomerId::new()));
        let owner = owner_ctx(shop);

        assert!(enforce_permission(&guest, "store_promotion", "read").is_ok());
        assert!(enforce_permission(&cust, "store_promotion", "read").is_ok());
        assert!(enforce_permission(&owner, "promotion_code", "read").is_ok());
        assert!(enforce_permission(&owner, "payment_offer_quote", "create").is_ok());

        let mut payload = json!({
            "code": "DIWALI20",
            "code_hmac": "deadbeef",
            "code_sealed": "v2:secret",
            "customer_identity_hmac": "cafebabe",
            "card_alias_hmac": "1234",
            "instrument_fingerprint_hmac": "abcd",
            "quote_hmac": "sig",
            "discount_minor": 10000
        });
        strip_restricted_fields(&guest.actor, &FieldFilterPolicy::default(), &[], &mut payload);
        assert!(payload.get("code").is_some());
        assert!(payload.get("discount_minor").is_some());
        for hidden in [
            "code_hmac",
            "code_sealed",
            "customer_identity_hmac",
            "card_alias_hmac",
            "instrument_fingerprint_hmac",
            "quote_hmac",
        ] {
            assert!(payload.get(hidden).is_none(), "expected {hidden} stripped");
        }
    }
}
