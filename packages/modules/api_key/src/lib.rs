//! `storeos-api-key`: Publishable & Salted Secret API keys for Cloudflare Workers.

pub mod auth_service;
pub mod crud_service;
pub mod lifecycle_service;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod service;
pub mod token;

#[cfg(test)]
mod tests;

pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    ApiKeyDto, ApiKeyType, AuthenticatedSecretKey, CreateApiKeyInput, CreatedApiKey,
    ListApiKeysFilter, ResolvedPublishableKey, RevokeApiKeyInput, UpdateApiKeyInput,
};
pub use service::ApiKeyService;
pub use token::{redact_key, validate_allowed_origins, validate_allowed_origins_for_env};
