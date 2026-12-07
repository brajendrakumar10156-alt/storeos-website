//! Pure-Rust RFC 7519 HS256 JWT signing/verification, credential-update checks,
//! and strict `HttpOnly` cookie attributes for Cloudflare Workers & native builds.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::Sha256;
use storeos_kernel::types::{AuthIdentityId, EngineError, SecretString, ShopId};
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct JwtHeader {
    alg: String,
    typ: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthJwtClaims {
    pub actor_id: String,
    pub actor_type: String,
    pub auth_identity_id: AuthIdentityId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shop_id: Option<ShopId>,
    #[serde(default = "default_token_version")]
    pub token_version: i64,
    #[serde(default)]
    pub mfa_enabled: bool,
    pub mfa_challenge_completed_at: Option<String>,
    #[serde(default)]
    pub app_metadata: Map<String, Value>,
    #[serde(default)]
    pub user_metadata: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub iat: i64,
    pub exp: i64,
}

const fn default_token_version() -> i64 {
    1
}

/// Signs an RFC 7519 HS256 JWT strictly enforcing non-empty secret and positive TTL.
pub fn sign_hs256_jwt(
    claims: &AuthJwtClaims,
    jwt_secret: &SecretString,
) -> Result<SecretString, EngineError> {
    let secret_bytes = jwt_secret.expose_secret().as_bytes();
    if secret_bytes.len() < 16 {
        return Err(EngineError::Permanent(
            "JWT secret must be at least 16 bytes".to_string(),
        ));
    }
    if claims.exp <= claims.iat {
        return Err(EngineError::Validation {
            code: "INVALID_JWT_EXPIRY",
            message: "JWT exp must exceed iat".to_string(),
        });
    }

    let header = JwtHeader {
        alg: "HS256".to_string(),
        typ: "JWT".to_string(),
    };
    let header_json = serde_json::to_vec(&header)
        .map_err(|e| EngineError::Permanent(format!("JWT header serialize failed: {e}")))?;
    let payload_json = serde_json::to_vec(claims)
        .map_err(|e| EngineError::Permanent(format!("JWT payload serialize failed: {e}")))?;

    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(&header_json),
        URL_SAFE_NO_PAD.encode(&payload_json)
    );
    let mut mac = HmacSha256::new_from_slice(secret_bytes)
        .map_err(|_| EngineError::Permanent("HS256 MAC init failed".to_string()))?;
    mac.update(signing_input.as_bytes());
    let sig_arr: [u8; 32] = mac.finalize().into_bytes().into();
    let sig = Zeroizing::new(sig_arr);
    let encoded_sig = URL_SAFE_NO_PAD.encode(*sig);

    Ok(SecretString::new(format!("{signing_input}.{encoded_sig}")))
}

/// Verifies an HS256 JWT in constant time and enforces `alg == "HS256"` and `exp > now_secs`.
pub fn verify_hs256_jwt(
    raw_token: &SecretString,
    jwt_secret: &SecretString,
    now_ms: i64,
) -> Result<AuthJwtClaims, EngineError> {
    let secret_bytes = jwt_secret.expose_secret().as_bytes();
    if secret_bytes.len() < 16 {
        return Err(EngineError::Permanent(
            "JWT secret must be at least 16 bytes".to_string(),
        ));
    }
    let token_str = raw_token.expose_secret().trim();
    let mut parts = token_str.split('.');
    let (Some(h_b64), Some(p_b64), Some(s_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(EngineError::Unauthorized("Malformed JWT structure".to_string()));
    };

    let header_bytes = URL_SAFE_NO_PAD
        .decode(h_b64)
        .map_err(|_| EngineError::Unauthorized("Malformed JWT header encoding".to_string()))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|_| EngineError::Unauthorized("Malformed JWT header JSON".to_string()))?;
    if header.alg != "HS256" || !header.typ.eq_ignore_ascii_case("JWT") {
        return Err(EngineError::Unauthorized("Unsupported JWT algorithm".to_string()));
    }

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(s_b64)
        .map_err(|_| EngineError::Unauthorized("Malformed JWT signature encoding".to_string()))?;
    let signing_input = format!("{h_b64}.{p_b64}");
    let mut mac = HmacSha256::new_from_slice(secret_bytes)
        .map_err(|_| EngineError::Permanent("HS256 verify init failed".to_string()))?;
    mac.update(signing_input.as_bytes());
    mac.verify_slice(&sig_bytes)
        .map_err(|_| EngineError::Unauthorized("Invalid JWT signature".to_string()))?;

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(p_b64)
        .map_err(|_| EngineError::Unauthorized("Malformed JWT payload encoding".to_string()))?;
    let claims: AuthJwtClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| EngineError::Unauthorized("Malformed JWT claims JSON".to_string()))?;

    let now_secs = now_ms.div_euclid(1_000);
    if claims.exp <= now_secs {
        return Err(EngineError::Unauthorized("JWT token has expired".to_string()));
    }

    Ok(claims)
}

/// Ensures bearer/session tokens issued before the latest credential update cannot continue working.
pub fn validate_token_issued_after_credentials_update(
    token_iat_secs: i64,
    credentials_updated_at_ms: Option<i64>,
) -> Result<(), EngineError> {
    let Some(updated_ms) = credentials_updated_at_ms else {
        return Ok(());
    };
    let updated_secs = updated_ms.div_euclid(1_000);
    if token_iat_secs < updated_secs {
        return Err(EngineError::Unauthorized(
            "The token was issued before credentials were updated".to_string(),
        ));
    }
    Ok(())
}

/// Formats an RFC 6265 `Set-Cookie` value for `HttpOnly` auth/trusted-device cookies.
pub fn format_http_only_cookie(name: &str, value: &str, max_age_secs: u64, secure: bool) -> Result<String, EngineError> {
    let clean_name = name.trim();
    if clean_name.is_empty()
        || !clean_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_COOKIE_NAME",
            message: "Cookie name contains illegal characters".to_string(),
        });
    }
    if value.bytes().any(|b| b.is_ascii_control() || matches!(b, b';' | b',' | b' ')) {
        return Err(EngineError::Validation {
            code: "INVALID_COOKIE_VALUE",
            message: "Cookie value contains illegal characters".to_string(),
        });
    }
    let secure_attr = if secure { "; Secure" } else { "" };
    Ok(format!(
        "{clean_name}={value}; Path=/; Max-Age={max_age_secs}; HttpOnly{secure_attr}; SameSite=Lax"
    ))
}

pub fn format_clear_http_only_cookie(name: &str, secure: bool) -> Result<String, EngineError> {
    format_http_only_cookie(name, "", 0, secure)
}

/// Formats UTC epoch milliseconds into ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`) without external crates.
pub fn format_iso8601_utc_ms(epoch_ms: i64) -> String {
    let total_secs = epoch_ms.div_euclid(1_000);
    let millis = epoch_ms.rem_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}
