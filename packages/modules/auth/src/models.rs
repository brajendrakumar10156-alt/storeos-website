//! Core authentication DTOs, provider models, MFA, verification, OTP, OAuth, and policy configs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use storeos_kernel::security::auth_tokens::{
    PasswordKdfProfile, MAX_STRONG_PASSWORD_LEN, MIN_STRONG_PASSWORD_LEN,
};
use storeos_kernel::types::{
    AuthIdentityId, AuthMfaFactorId, AuthVerificationId, EngineError, OtpChallengeId, PageSize,
    ProviderIdentityId, SecretString, ShopId, TrustedDeviceId, UlidId, MAX_OFFSET,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TenantScope {
    Global,
    Shop(ShopId),
}

impl TenantScope {
    pub fn as_db_str(&self) -> String {
        match self {
            Self::Global => "global".to_string(),
            Self::Shop(id) => id.to_string(),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("global") {
            Ok(Self::Global)
        } else {
            Ok(Self::Shop(ShopId::parse(trimmed)?))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthProviderFlow {
    Credentials,
    Redirect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthProviderInfoDto {
    pub id: String,
    pub identifier: String,
    pub display_name: String,
    pub flow: AuthProviderFlow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfaFactorStatus {
    Pending,
    Enabled,
    Disabled,
}

impl MfaFactorStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            _ => Err(EngineError::Validation {
                code: "INVALID_MFA_STATUS",
                message: format!("Unknown MFA factor status '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfaDisablePolicy {
    #[default]
    RequireCode,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthSubjectKind {
    Owner,
    Staff,
    Packer,
    Customer,
}

impl AuthSubjectKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Staff => "staff",
            Self::Packer => "packer",
            Self::Customer => "customer",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner" => Ok(Self::Owner),
            "staff" => Ok(Self::Staff),
            "packer" => Ok(Self::Packer),
            "customer" => Ok(Self::Customer),
            _ => Err(EngineError::Validation {
                code: "INVALID_SUBJECT_KIND",
                message: format!("Unknown auth subject kind '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtpChannel {
    Email,
    Whatsapp,
    Sms,
    Msg91,
    Fast2Sms,
    CustomWebhook,
}

impl OtpChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Whatsapp => "whatsapp",
            Self::Sms => "sms",
            Self::Msg91 => "msg91",
            Self::Fast2Sms => "fast2sms",
            Self::CustomWebhook => "custom_webhook",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "email" => Ok(Self::Email),
            "whatsapp" => Ok(Self::Whatsapp),
            "sms" => Ok(Self::Sms),
            "msg91" => Ok(Self::Msg91),
            "fast2sms" => Ok(Self::Fast2Sms),
            "custom_webhook" => Ok(Self::CustomWebhook),
            _ => Err(EngineError::Validation {
                code: "INVALID_OTP_CHANNEL",
                message: format!("Unknown OTP delivery channel '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtpTargetKind {
    Email,
    Phone,
}

impl OtpTargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Phone => "phone",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "email" => Ok(Self::Email),
            "phone" => Ok(Self::Phone),
            _ => Err(EngineError::Validation {
                code: "INVALID_OTP_TARGET",
                message: format!("Unknown OTP target kind '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProviderKind {
    Google,
    Github,
    Oidc,
    Cloud,
}

impl OAuthProviderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Github => "github",
            Self::Oidc => "oidc",
            Self::Cloud => "cloud",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            "github" => Ok(Self::Github),
            "oidc" => Ok(Self::Oidc),
            "cloud" => Ok(Self::Cloud),
            _ => Err(EngineError::Validation {
                code: "INVALID_OAUTH_PROVIDER",
                message: format!("Unknown OAuth provider '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderIdentityDto {
    pub id: ProviderIdentityId,
    pub auth_identity_id: AuthIdentityId,
    pub tenant_scope: TenantScope,
    pub provider: String,
    pub entity_id: String,
    pub user_metadata: Map<String, Value>,
    #[serde(skip_serializing)]
    pub provider_metadata: Map<String, Value>,
    pub password_updated_at_ms: Option<i64>,
    pub is_email_verified: bool,
    pub is_phone_verified: bool,
    pub failed_attempts: i64,
    pub locked_until_ms: Option<i64>,
    pub last_login_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthIdentityDto {
    pub id: AuthIdentityId,
    pub app_metadata: Map<String, Value>,
    pub provider_identities: Vec<ProviderIdentityDto>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthMfaFactorDto {
    pub id: AuthMfaFactorId,
    pub auth_identity_id: AuthIdentityId,
    pub provider: String,
    pub status: MfaFactorStatus,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartMfaEnrollmentResult {
    pub mfa_factor: AuthMfaFactorDto,
    pub secret: SecretString,
    pub otpauth_url: SecretString,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMfaChallengeDto {
    pub id: String,
    pub auth_identity_id: AuthIdentityId,
    pub auth_provider: Option<String>,
    pub available_methods: Vec<String>,
    pub attempts: u32,
    pub max_attempts: u32,
    pub expires_at_ms: i64,
    pub completed_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthVerificationDto {
    pub id: AuthVerificationId,
    pub auth_identity_id: AuthIdentityId,
    pub entity_id: String,
    pub entity_type: String,
    pub code_provider: String,
    pub verified_at_ms: Option<i64>,
    pub requested_at_ms: i64,
    pub expires_at_ms: i64,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestVerificationResult {
    pub verification: AuthVerificationDto,
    pub code: SecretString,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerificationRequirementConfig {
    pub auth_provider: String,
    pub entity_type: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthModulePolicyConfig {
    pub auth_methods_per_actor: HashMap<String, Vec<String>>,
    pub require_actor_association: HashSet<String>,
    pub auth_verifications_per_actor: HashMap<String, Vec<VerificationRequirementConfig>>,
    pub mfa_enabled: bool,
    pub mfa_disable_policy: MfaDisablePolicy,
    pub totp_issuer: String,
    pub totp_digits: u32,
    pub totp_period_secs: u64,
    pub totp_window_steps: u8,
    pub mfa_challenge_ttl_secs: u64,
    pub mfa_max_attempts: u32,
    pub verification_ttl_secs: u64,
    pub reset_token_ttl_secs: u64,
    pub jwt_expires_in_secs: u64,
    pub password_kdf: PasswordKdfProfile,
    pub min_password_length: usize,
    pub max_password_length: usize,
    pub require_strong_password: bool,
}

impl Default for AuthModulePolicyConfig {
    fn default() -> Self {
        Self {
            auth_methods_per_actor: HashMap::new(),
            require_actor_association: HashSet::new(),
            auth_verifications_per_actor: HashMap::new(),
            mfa_enabled: true,
            mfa_disable_policy: MfaDisablePolicy::RequireCode,
            totp_issuer: "StoreOS".to_string(),
            totp_digits: 6,
            totp_period_secs: 30,
            totp_window_steps: 1,
            mfa_challenge_ttl_secs: 300,
            mfa_max_attempts: 5,
            verification_ttl_secs: 900,
            reset_token_ttl_secs: 900,
            jwt_expires_in_secs: 3600,
            password_kdf: PasswordKdfProfile::Argon2idEdge,
            min_password_length: MIN_STRONG_PASSWORD_LEN,
            max_password_length: MAX_STRONG_PASSWORD_LEN,
            require_strong_password: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ListAuthFilter {
    pub provider: Option<String>,
    pub entity_id: Option<String>,
    pub take: Option<u32>,
    pub skip: Option<u64>,
    pub with_deleted: bool,
}

impl ListAuthFilter {
    pub fn bounds(&self) -> Result<(u16, u64), EngineError> {
        let limit = match self.take {
            Some(v) => PageSize::try_new(v)?.get(),
            None => PageSize::DEFAULT.get(),
        };
        let offset = self.skip.unwrap_or(0);
        if offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
            });
        }
        Ok((limit, offset))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthenticationOutcome {
    pub success: bool,
    pub auth_identity: Option<AuthIdentityDto>,
    pub mfa_challenge: Option<AuthMfaChallengeDto>,
    pub location: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssuedTokenResponse {
    pub token: Option<SecretString>,
    pub location: Option<String>,
    pub mfa_required: bool,
    pub mfa_challenge: Option<AuthMfaChallengeDto>,
    pub verification_required: bool,
    pub verification: Option<AuthVerificationDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OtpProviderConfigDto {
    pub id: UlidId,
    pub shop_id: ShopId,
    pub channel: OtpChannel,
    pub is_enabled: bool,
    pub sender_label: String,
    pub endpoint_url: Option<String>,
    pub config: Value,
    pub has_secret: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatedOtpChallengeResult {
    pub challenge_id: OtpChallengeId,
    pub target_kind: OtpTargetKind,
    pub target_value: String,
    pub channel: OtpChannel,
    pub expires_at_ms: i64,
    pub otp_code: SecretString,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssuedTrustedDeviceResult {
    pub device_id: TrustedDeviceId,
    pub raw_cookie_token: SecretString,
    pub expires_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TrustedDeviceVerifyOutcome {
    Trusted {
        device_id: TrustedDeviceId,
        auth_identity: AuthIdentityDto,
    },
    OtpRequired {
        reason: &'static str,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthProviderConfigDto {
    pub id: UlidId,
    pub shop_id: ShopId,
    pub provider: OAuthProviderKind,
    pub is_enabled: bool,
    pub client_id: String,
    pub has_client_secret: bool,
    pub redirect_uri_override: Option<String>,
    pub allowed_callback_urls: Vec<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveSessionClaimsView {
    pub auth_identity_id: AuthIdentityId,
    pub actor_type: String,
    pub actor_id: Option<String>,
    pub shop_id: Option<ShopId>,
    pub auth_provider: String,
    pub permissions: Vec<String>,
    pub token_version: i64,
}
