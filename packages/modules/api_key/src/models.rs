//! DTOs and typed request inputs for `storeos-api-key` (`publishable` & `secret`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    ApiKeyId, EngineError, SalesChannelId, SecretString, ShopId, StoreDomainId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyType {
    Publishable,
    Secret,
}

impl ApiKeyType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Publishable => "publishable",
            Self::Secret => "secret",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "publishable" => Ok(Self::Publishable),
            "secret" => Ok(Self::Secret),
            _ => Err(EngineError::Validation {
                code: "INVALID_API_KEY_TYPE",
                message: format!("API key type '{raw}' must be 'publishable' or 'secret'"),
            }),
        }
    }
}

/// Public API Key projection (`omitToken` parity: `token` is `None` for `Secret` keys;
/// `salt` & `token_hash` are NEVER exposed).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyDto {
    pub id: ApiKeyId,
    pub shop_id: ShopId,
    pub token: Option<String>,
    pub redacted: String,
    pub title: String,
    #[serde(rename = "type")]
    pub key_type: ApiKeyType,
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub allowed_domain_ids: Vec<StoreDomainId>,
    pub sales_channel_ids: Vec<SalesChannelId>,
    pub last_used_at_ms: Option<i64>,
    pub created_by: String,
    pub revoked_by: Option<String>,
    pub revoked_at_ms: Option<i64>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct CreatedApiKey {
    pub api_key: ApiKeyDto,
    /// Single-reveal raw token wrapped in `SecretString` (only returned once upon creation).
    pub raw_token: SecretString,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateApiKeyInput {
    pub title: String,
    #[serde(rename = "type")]
    pub key_type: ApiKeyType,
    pub created_by: String,
    #[serde(default)]
    pub is_live: Option<bool>,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub allowed_domain_ids: Vec<StoreDomainId>,
    #[serde(default)]
    pub sales_channel_ids: Vec<SalesChannelId>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateApiKeyInput {
    pub expected_version: i64,
    pub title: Option<String>,
    pub allowed_origins: Option<Vec<String>>,
    pub allowed_domain_ids: Option<Vec<StoreDomainId>>,
    pub sales_channel_ids: Option<Vec<SalesChannelId>>,
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevokeApiKeyInput {
    pub revoked_by: String,
    pub revoke_in_secs: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListApiKeysFilter {
    #[serde(rename = "type")]
    pub key_type: Option<ApiKeyType>,
    pub include_revoked: bool,
    pub take: Option<u32>,
    pub skip: u64,
}

impl Default for ListApiKeysFilter {
    fn default() -> Self {
        Self {
            key_type: None,
            include_revoked: true,
            take: None,
            skip: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedSecretKey {
    pub id: ApiKeyId,
    pub shop_id: ShopId,
    pub title: String,
    pub created_by: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPublishableKey {
    pub id: ApiKeyId,
    pub shop_id: ShopId,
    pub allowed_origins: Vec<String>,
    pub allowed_domain_ids: Vec<StoreDomainId>,
    pub sales_channel_ids: Vec<SalesChannelId>,
}
