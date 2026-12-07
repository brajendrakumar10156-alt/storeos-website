//! StoreOS V2 Omnichannel Notification Orchestrator (`storeos-notification`).

#![forbid(unsafe_code)]

pub mod decoders;
pub mod decoders_ops;
pub mod engine_quiet_hours;
pub mod engine_rules_glob;
pub mod engine_sms_dlt;
pub mod errors;
pub mod inputs;
pub mod migrations;
pub mod migrations_ops;
pub mod models;
pub mod models_ops;
pub mod repository;
pub mod repository_ops;
pub mod service;
pub mod service_bell;
pub mod service_bridges_templates;
pub mod service_digests;
pub mod service_dispatch;
pub mod service_dispatch_ops;
pub mod service_ops;
pub mod service_policies;
pub mod service_preferences;
pub mod service_push;
pub mod service_queue_dlr;
pub mod service_queue_drain;
pub mod service_relay;
pub mod service_rules;
pub mod service_shared;
pub mod service_shared_dlt;
pub mod validators;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_policy_migrations;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_byo_dlt_wa_custom_bridge;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_authority_otp_bot_shield;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_cp2_security_regressions;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_rules_quiet_unsubscribe;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_queue_failover_dlr;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_bell_digests_relay_push;

pub use errors::FailureCode;
pub use inputs::*;
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::*;
pub use models_ops::*;
pub use service::NotificationModuleService;
pub use service_policies::{
    ensure_notification_policy, get_policy, set_platform_notification_policy,
    update_merchant_policy,
};
pub use service_preferences::RecordPhoneSuppressionInput;
pub use service_push::PushDeliveryOutcome;
