//! Edge access gate: `ipnet` CIDR maintenance allowlist, salted password unlock & store modes.

use crate::domain_models::{StorePolicyDto, StorefrontAccessMode};
use crate::models::StoreOperationalStatus;
use constant_time_eq::constant_time_eq;
use hmac::{Hmac, Mac};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use storeos_kernel::security::sanitize::sanitize_route_path_prefix;
use storeos_kernel::types::{EngineError, SecretString, ShopId, SubscriptionState};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeAccessDecision {
    Allowed,
    Maintenance { message: Option<String> },
    ScheduledClosure { reopen_at_ms: Option<i64>, message: Option<String> },
    StorePaused,
    StoreSuspended,
    PasswordChallenge,
    LoginRequired,
    TrafficBlocked,
}

/// Validates and canonicalizes maintenance IP / CIDR strings via `ipnet`.
pub fn validate_cidr_allowlist(raw: &[String]) -> Result<Vec<String>, EngineError> {
    let mut clean = Vec::with_capacity(raw.len());
    for entry in raw {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let net = if let Ok(n) = trimmed.parse::<IpNet>() {
            n
        } else if let Ok(ip) = trimmed.parse::<IpAddr>() {
            IpNet::from(ip)
        } else {
            return Err(EngineError::Validation {
                code: "INVALID_MAINTENANCE_CIDR",
                message: format!("Invalid maintenance IP/CIDR '{trimmed}'"),
            });
        };
        clean.push(net.to_string());
    }
    Ok(clean)
}

pub fn is_client_ip_in_allowlist(client_ip: Option<&str>, cidrs: &[String]) -> bool {
    let Some(raw_ip) = client_ip.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(parsed_ip) = raw_ip.parse::<IpAddr>() else {
        return false;
    };
    cidrs.iter().any(|c| {
        c.parse::<IpNet>()
            .map(|net| net.contains(&parsed_ip))
            .unwrap_or(false)
    })
}

/// Hashes storefront preview password with random salt (`SHA-256(salt || ":" || pw)` + constant-time verify).
pub fn hash_gate_password(raw_password: &SecretString) -> Result<(String, String), EngineError> {
    let pw = raw_password.expose_secret();
    if pw.len() < 6 || pw.len() > 128 {
        return Err(EngineError::Validation {
            code: "INVALID_GATE_PASSWORD",
            message: "Storefront gate password must be 6..=128 bytes".to_string(),
        });
    }
    let mut salt_bytes = [0u8; 16];
    getrandom::getrandom(&mut salt_bytes)
        .map_err(|e| EngineError::Permanent(format!("RNG failed generating gate salt: {e}")))?;
    let salt_hex = hex::encode(salt_bytes);
    let digest_hex = compute_salted_pw_hex(&salt_hex, pw);
    Ok((salt_hex, digest_hex))
}

pub fn verify_gate_password(
    salt_hex: &str,
    expected_sha256_hex: &str,
    candidate: &SecretString,
) -> bool {
    let computed = Zeroizing::new(compute_salted_pw_hex(salt_hex, candidate.expose_secret()));
    constant_time_eq(computed.as_bytes(), expected_sha256_hex.trim().as_bytes())
}

pub fn issue_gate_unlock_token(
    secret: &SecretString,
    shop_id: &ShopId,
    salt_hex: &str,
    expires_at_secs: u64,
) -> Result<String, EngineError> {
    let payload = format!("gate_v1:{shop_id}:{salt_hex}:{expires_at_secs}");
    let mac = hmac_sha256_hex(secret.expose_secret().as_bytes(), payload.as_bytes())?;
    Ok(format!("{expires_at_secs}.{mac}"))
}

pub fn verify_gate_unlock_token(
    secret: &SecretString,
    shop_id: &ShopId,
    salt_hex: &str,
    token: Option<&str>,
    now_secs: u64,
) -> bool {
    let Some(raw) = token.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some((exp_str, mac_hex)) = raw.split_once('.') else {
        return false;
    };
    let Ok(exp) = exp_str.parse::<u64>() else {
        return false;
    };
    if now_secs > exp {
        return false;
    }
    let payload = format!("gate_v1:{shop_id}:{salt_hex}:{exp}");
    hmac_sha256_hex(secret.expose_secret().as_bytes(), payload.as_bytes())
        .is_ok_and(|expected| constant_time_eq(expected.as_bytes(), mac_hex.as_bytes()))
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_edge_access_gate(
    shop_id: &ShopId,
    operational_status: StoreOperationalStatus,
    subscription: SubscriptionState,
    closed_from_ms: Option<i64>,
    closed_to_ms: Option<i64>,
    closure_note: Option<&str>,
    policy: &StorePolicyDto,
    gate_salt: Option<&str>,
    effective_path: &str,
    client_ip: Option<&str>,
    is_admin_preview: bool,
    is_authenticated_customer: bool,
    unlock_token: Option<&str>,
    unlock_signing_secret: Option<&SecretString>,
    now_ms: i64,
) -> EdgeAccessDecision {
    if operational_status == StoreOperationalStatus::Suspended
        || subscription == SubscriptionState::Halted
    {
        return EdgeAccessDecision::StoreSuspended;
    }
    if operational_status == StoreOperationalStatus::Paused {
        return EdgeAccessDecision::StorePaused;
    }
    if is_in_closure_window(closed_from_ms, closed_to_ms, now_ms) && !is_admin_preview {
        return EdgeAccessDecision::ScheduledClosure {
            reopen_at_ms: closed_to_ms,
            message: closure_note.map(ToString::to_string),
        };
    }

    let path_clean = sanitize_route_path_prefix(effective_path).unwrap_or_else(|_| "/".to_string());
    let is_public_allowlisted = policy.public_allowlist_paths.iter().any(|p| {
        let norm = p.trim_end_matches('/');
        path_clean == norm || path_clean.starts_with(&format!("{norm}/"))
    });

    if policy.is_maintenance_mode {
        let bypassed = (policy.allow_admin_preview_in_maintenance && is_admin_preview)
            || is_client_ip_in_allowlist(client_ip, &policy.maintenance_ip_allowlist);
        if !bypassed {
            return EdgeAccessDecision::Maintenance {
                message: policy.maintenance_message.clone(),
            };
        }
    }

    if policy.storefront_access_mode == StorefrontAccessMode::TrafficBlocked && !is_admin_preview {
        return EdgeAccessDecision::TrafficBlocked;
    }

    if (policy.password_gate_enabled || policy.coming_soon_enabled)
        && !is_admin_preview
        && !is_public_allowlisted
    {
        let unlocked = match (gate_salt, unlock_signing_secret) {
            (Some(salt), Some(sec)) => {
                let now_secs = u64::try_from(now_ms.max(0) / 1_000).unwrap_or(0);
                verify_gate_unlock_token(sec, shop_id, salt, unlock_token, now_secs)
            }
            _ => false,
        };
        if !unlocked {
            return EdgeAccessDecision::PasswordChallenge;
        }
    }

    if policy.storefront_access_mode == StorefrontAccessMode::LoginRequired
        && !is_authenticated_customer
        && !is_admin_preview
        && !is_public_allowlisted
    {
        return EdgeAccessDecision::LoginRequired;
    }

    EdgeAccessDecision::Allowed
}

pub fn is_in_closure_window(
    closed_from_ms: Option<i64>,
    closed_to_ms: Option<i64>,
    now_ms: i64,
) -> bool {
    match (closed_from_ms, closed_to_ms) {
        (None, None) => false,
        (Some(from), None) => now_ms >= from,
        (None, Some(to)) => now_ms <= to,
        (Some(from), Some(to)) => now_ms >= from && now_ms <= to,
    }
}

fn compute_salted_pw_hex(salt_hex: &str, pw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt_hex.as_bytes());
    hasher.update(b":");
    hasher.update(pw.as_bytes());
    hex::encode(hasher.finalize())
}

fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> Result<String, EngineError> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .map_err(|e| EngineError::Permanent(format!("HMAC key init failed: {e}")))?;
    mac.update(data);
    Ok(hex::encode(mac.finalize().into_bytes()))
}
