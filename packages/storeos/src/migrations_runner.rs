//! Idempotent multi-pool schema migrator across `STORE_DB`, `BILLING_DB`, and `MAIL_DB`.

use crate::migrations_orchestrator;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use storeos_kernel::db::SqlStore;
use storeos_kernel::links::LinkRegistry;
use storeos_kernel::types::EngineError;
use storeos_mod_common::register_core_module_links;

static CORE_LINKS_REGISTRY: OnceLock<LinkRegistry> = OnceLock::new();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MigrationSummary {
    pub modules_applied: usize,
    pub skipped_up_to_date: usize,
}

pub struct UnifiedMigrationRunner;

async fn load_applied_versions(store: &dyn SqlStore) -> Result<HashMap<String, u32>, EngineError> {
    let exists = store
        .query_one_opt(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = '_schema_migrations'",
            vec![],
        )
        .await?;
    if exists.is_none() {
        return Ok(HashMap::new());
    }
    let rows = store
        .query_all(
            "SELECT module_key, MAX(version) AS ver FROM _schema_migrations GROUP BY module_key",
            vec![],
        )
        .await?;
    let mut map = HashMap::with_capacity(rows.rows.len());
    for row in rows.rows {
        let key = row.get("module_key").and_then(Value::as_str).unwrap_or("");
        let ver = row
            .get("ver")
            .and_then(Value::as_i64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        if !key.is_empty() {
            map.insert(key.to_string(), ver);
        }
    }
    Ok(map)
}

macro_rules! migrate_if_needed {
    ($store:expr, $applied:expr, $summary:expr, $now_ms:expr, $module:path) => {{
        use $module as target_mod;
        let current = $applied
            .get(target_mod::MODULE_KEY)
            .copied()
            .unwrap_or(0);
        if current < target_mod::SCHEMA_VERSION {
            target_mod::apply_migrations($store, $now_ms).await?;
            $applied.insert(target_mod::MODULE_KEY.to_string(), target_mod::SCHEMA_VERSION);
            $summary.modules_applied += 1;
        } else {
            $summary.skipped_up_to_date += 1;
        }
    }};
}

impl UnifiedMigrationRunner {
    pub fn core_link_registry() -> &'static LinkRegistry {
        CORE_LINKS_REGISTRY.get_or_init(|| {
            let mut registry = LinkRegistry::new();
            let _ = register_core_module_links(&mut registry);
            registry
        })
    }

    pub fn ensure_links_registered() {
        let _ = Self::core_link_registry();
    }

    pub async fn ensure_store_migrated(
        store_db: &dyn SqlStore,
        now_ms: i64,
    ) -> Result<MigrationSummary, EngineError> {
        Self::ensure_links_registered();
        let mut applied = load_applied_versions(store_db).await?;
        let mut summary = MigrationSummary::default();

        migrate_if_needed!(store_db, applied, summary, now_ms, migrations_orchestrator);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_store::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_rbac::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_user::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_api_key::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_auth::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_currency::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_region::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_payment::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_tax::migrations);
        migrate_if_needed!(store_db, applied, summary, now_ms, storeos_file::migrations);

        #[cfg(feature = "surface-commerce")]
        {
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_sales_channel::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_stock_location::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_inventory::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_product::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_pricing::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_customer::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_promotion::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_fulfillment::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_tracking::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_cart::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_order::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_gift_card::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_loyalty::migrations);
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_subscription::migrations);
        }

        #[cfg(feature = "surface-billing-ops")]
        {
            migrate_if_needed!(store_db, applied, summary, now_ms, storeos_notification::migrations);
        }

        Ok(summary)
    }

    pub async fn ensure_billing_migrated(
        billing_db: &dyn SqlStore,
        now_ms: i64,
    ) -> Result<MigrationSummary, EngineError> {
        Self::ensure_links_registered();
        let mut applied = load_applied_versions(billing_db).await?;
        let mut summary = MigrationSummary::default();

        migrate_if_needed!(billing_db, applied, summary, now_ms, migrations_orchestrator);
        migrate_if_needed!(billing_db, applied, summary, now_ms, storeos_store::migrations);
        #[cfg(feature = "surface-billing-ops")]
        {
            migrate_if_needed!(billing_db, applied, summary, now_ms, storeos_subscription::migrations);
            migrate_if_needed!(billing_db, applied, summary, now_ms, storeos_notification::migrations);
            migrate_if_needed!(billing_db, applied, summary, now_ms, storeos_platform_billing::migrations);
        }
        Ok(summary)
    }

    #[cfg(feature = "surface-billing-ops")]
    pub async fn ensure_mail_migrated(
        mail_db: &dyn SqlStore,
        now_ms: i64,
    ) -> Result<MigrationSummary, EngineError> {
        let mut applied = load_applied_versions(mail_db).await?;
        let mut summary = MigrationSummary::default();
        migrate_if_needed!(mail_db, applied, summary, now_ms, storeos_mailbox::migrations);
        Ok(summary)
    }
}
