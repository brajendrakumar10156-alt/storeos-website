//! `storeos-auth`: Identities, Email/Password, MFA TOTP & recovery codes,
//! Verification tokens, Password Resets, BYO OTP, OAuth/OIDC PKCE, and Trusted Devices.

pub mod identity_service;
pub mod jwt;
pub mod mfa_challenge_service;
pub mod mfa_service;
pub mod migrations;
pub mod models;
pub mod oauth_config_service;
pub mod oauth_service;
pub mod otp_service;
pub mod password_reset_service;
pub mod password_service;
pub mod repository;
pub mod service;
pub mod trusted_device_service;
pub mod verification_service;

#[cfg(test)]
mod tests;

pub use identity_service::{
    has_actor_association, is_actor_association_required, is_auth_provider_allowed_for_actor,
    AuthIdentityService, CreateAuthIdentityInput, CreateProviderIdentityInput,
    UpdateAuthIdentityInput, UpdateProviderIdentityInput,
};
pub use jwt::{
    format_clear_http_only_cookie, format_http_only_cookie, format_iso8601_utc_ms, sign_hs256_jwt,
    validate_token_issued_after_credentials_update, verify_hs256_jwt, AuthJwtClaims,
};
pub use mfa_challenge_service::{MfaChallengeService, VerifyMfaChallengeInput};
pub use mfa_service::{DisableMfaInput, MfaService, StartMfaInput};
pub use migrations::{apply_migrations, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    AuthIdentityDto, AuthMfaChallengeDto, AuthMfaFactorDto, AuthModulePolicyConfig,
    AuthProviderFlow, AuthProviderInfoDto, AuthSubjectKind, AuthVerificationDto,
    CreatedOtpChallengeResult, IssuedTokenResponse, IssuedTrustedDeviceResult, ListAuthFilter,
    LiveSessionClaimsView, MfaDisablePolicy, MfaFactorStatus, OAuthProviderConfigDto,
    OAuthProviderKind, OtpChannel, OtpProviderConfigDto, OtpTargetKind, ProviderIdentityDto,
    RequestVerificationResult, StartMfaEnrollmentResult, TenantScope, TrustedDeviceVerifyOutcome,
    VerificationRequirementConfig,
};
pub use oauth_config_service::{
    assert_secure_oauth_url, validate_callback_url, ConfigureOAuthProviderInput,
    OAuthConfigService, ResolvedOAuthClientSecret,
};
pub use oauth_service::{
    BeginOAuthInput, ConsumedOAuthState, OAuthRedirectResult, OAuthService, VerifiedOAuthClaimsInput,
};
pub use otp_service::{
    ConfigureOtpProviderInput, CreateOtpChallengeInput, OtpService, ResolvedOtpProviderSecret,
    VerifiedOtpResult, VerifyOtpChallengeInput,
};
pub use password_reset_service::PasswordResetService;
pub use password_service::{GeneratedResetToken, PasswordAuthService};
pub use service::{is_within_ist_shift, AuthService};
pub use trusted_device_service::{
    IssueTrustedDeviceInput, TrustedDeviceService, VerifyTrustedDeviceInput,
};
pub use verification_service::{RequestVerificationInput, VerificationService};
