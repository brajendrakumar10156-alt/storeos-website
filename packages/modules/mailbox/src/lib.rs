#![forbid(unsafe_code)]

//! Crate 16 (`storeos-mailbox`): Isolated Mail Pool (`mail_db: &dyn SqlStore`),
//! Strict Dual-Lane Separation (`PlatformTransactional` OTP/GST Invoices ALWAYS enabled vs
//! `MerchantBranded` / `MerchantInbox` custom domain + BYO + Platform-gated Inbox Vault),
//! Multi-Provider (`Resend`, `ZeptoMail`, `AmazonSes` SigV4, `ElasticEmail`, `Brevo`, `SendGrid`,
//! `KumoMta`, `CloudflareEmailRouting`, `MetaWhatsapp`, `Msg91Sms`), Private Mail B2 Vault (`lz4_flex`),
//! Signed Outbound Webhooks, and `.xlsx` audit exports.

pub mod aliases_service;
pub mod blob_vault;
pub mod decoders;
pub mod dispatch_helpers;
pub mod dispatch_service;
pub mod domains_service;
pub mod exports;
pub mod inbox_bridge;
pub mod inbox_reply;
pub mod inbox_service;
pub mod inputs;
pub mod migrations;
pub mod mime_codecs;
pub mod mime_parser;
pub mod mime_sanitize;
pub mod models;
pub mod models_inbox;
pub mod policy_service;
pub mod providers;
pub mod providers_config_service;
pub mod service;
pub mod templates;
pub mod webhooks_service;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod test_sqlite;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_dispatch_domain;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_inbox_security;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_providers_dispatch;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_vault_mime_archive;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_webhooks_suppressions;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests_orchestrator_bridges;

pub use blob_vault::{
    assert_private_mail_b2_config, build_private_mail_b2_key, build_worker_stream_path,
    fetch_and_unseal_mail_bundle, prepare_mail_bundle_for_vault, seal_and_put_mail_bundle,
    MailBlobStore, MailBodyBundle, MemoryMailBlobStore, PreparedMailBlob,
};
pub use domains_service::{DEFAULT_PLATFORM_MAIL_HOST, DEFAULT_PLATFORM_SENDER, DEFAULT_WEBSITE_CNAME_TARGET};
pub use inputs::*;
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use mime_parser::{
    compute_thread_key, detect_auto_submitted, extract_order_ref, format_reply_subject,
    make_snippet_160, normalize_subject_for_thread, parse_rfc5322_mime, sanitize_email_html_strict,
    ParsedMimeEmail,
};
pub use models::*;
pub use policy_service::DEFAULT_MAIL_POOL_SLOT;
pub use providers::{
    parse_provider_webhook_feedback, prepare_provider_dispatch, CustomBridgeDispatchSpec,
    DispatchEnvelope, DltDispatchMeta, MemoryNotificationTransport, NotificationHttpTransport,
    PlatformSecretsMap, PreparedHttpDispatch, ResolvedInlineAttachment, WebhookBounceFeedback,
    WebhookDisposition, WhatsappTemplatePayload,
};
pub use service::MailboxService;
pub use webhooks_service::{is_credential_event, matches_any_glob_safe};
