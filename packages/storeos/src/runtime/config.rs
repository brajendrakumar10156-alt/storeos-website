//! 4-Pillar Runtime Presets, Switch-Flip mode enums, and budget configuration.

use crate::features::{
    CF_FREE_D1_DAILY_READS_CAP, CF_FREE_D1_DAILY_WRITES_CAP, CF_FREE_DAILY_REQUESTS_CAP,
};
use serde::{Deserialize, Serialize};
use storeos_kernel::security::auth_tokens::PasswordKdfProfile;
use storeos_kernel::types::EngineError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TierPreset {
    #[default]
    CfFree,
    CfPaid5,
    SelfHostedVps,
    AutoHybrid,
}

impl TierPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CfFree => "cf_free",
            Self::CfPaid5 => "cf_paid_5",
            Self::SelfHostedVps => "self_hosted_vps",
            Self::AutoHybrid => "auto_hybrid",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cf_free" => Ok(Self::CfFree),
            "cf_paid_5" => Ok(Self::CfPaid5),
            "self_hosted_vps" => Ok(Self::SelfHostedVps),
            "auto_hybrid" => Ok(Self::AutoHybrid),
            other => Err(EngineError::Validation {
                code: "INVALID_TIER_PRESET",
                message: format!("Unsupported tier preset: {other}"),
            }),
        }
    }

    pub const fn default_modes(self) -> (OutboxMode, HeavyJobMode, PasswordKdfProfile) {
        match self {
            Self::CfFree => (
                OutboxMode::FreeD1Outbox,
                HeavyJobMode::GitHubActions,
                PasswordKdfProfile::Pbkdf2Sha256,
            ),
            Self::CfPaid5 => (
                OutboxMode::CfQueue,
                HeavyJobMode::CloudRunHttp,
                PasswordKdfProfile::Argon2idEdge,
            ),
            Self::SelfHostedVps => (
                OutboxMode::NativeTokio,
                HeavyJobMode::NativeVps,
                PasswordKdfProfile::Argon2idStandard,
            ),
            Self::AutoHybrid => (
                OutboxMode::FreeD1Outbox,
                HeavyJobMode::GitHubActions,
                PasswordKdfProfile::Pbkdf2Sha256,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxMode {
    #[default]
    FreeD1Outbox,
    CfQueue,
    NativeTokio,
}

impl OutboxMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FreeD1Outbox => "free_d1_outbox",
            Self::CfQueue => "cf_queue",
            Self::NativeTokio => "native_tokio",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "free_d1_outbox" => Ok(Self::FreeD1Outbox),
            "cf_queue" => Ok(Self::CfQueue),
            "native_tokio" => Ok(Self::NativeTokio),
            other => Err(EngineError::Validation {
                code: "INVALID_OUTBOX_MODE",
                message: format!("Unsupported outbox mode: {other}"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeavyJobMode {
    #[default]
    GitHubActions,
    CloudRunHttp,
    NativeVps,
    Mock,
}

impl HeavyJobMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHubActions => "github_actions",
            Self::CloudRunHttp => "cloud_run_http",
            Self::NativeVps => "native_vps",
            Self::Mock => "mock",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "github_actions" => Ok(Self::GitHubActions),
            "cloud_run_http" => Ok(Self::CloudRunHttp),
            "native_vps" => Ok(Self::NativeVps),
            "mock" => Ok(Self::Mock),
            other => Err(EngineError::Validation {
                code: "INVALID_HEAVY_JOB_MODE",
                message: format!("Unsupported heavy job mode: {other}"),
            }),
        }
    }
}

pub const fn kdf_profile_as_str(profile: PasswordKdfProfile) -> &'static str {
    match profile {
        PasswordKdfProfile::Pbkdf2Sha256 => "pbkdf2_sha256",
        PasswordKdfProfile::Argon2idEdge => "argon2id_edge",
        PasswordKdfProfile::Argon2idStandard => "argon2id_standard",
    }
}

pub fn parse_kdf_profile(raw: &str) -> Result<PasswordKdfProfile, EngineError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pbkdf2_sha256" => Ok(PasswordKdfProfile::Pbkdf2Sha256),
        "argon2id_edge" => Ok(PasswordKdfProfile::Argon2idEdge),
        "argon2id_standard" => Ok(PasswordKdfProfile::Argon2idStandard),
        other => Err(EngineError::Validation {
            code: "INVALID_KDF_PROFILE",
            message: format!("Unsupported password KDF profile: {other}"),
        }),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorConfig {
    pub environment_name: String,
    pub default_tier: TierPreset,
    pub daily_req_cap: u64,
    pub daily_d1_writes_cap: u64,
    pub daily_d1_reads_cap: u64,
    pub warning_quota_pct: u32,
    pub fallback_on_quota_pct: u32,
    pub quota_flush_batch_ops: u64,
    pub quota_flush_min_interval_ms: i64,
    pub base_storefront_cache_ttl_secs: u64,
    pub outbox_max_attempts: u32,
    pub outbox_batch_limit: u32,
    pub cloud_run_failover_available: bool,
}

impl OrchestratorConfig {
    pub fn for_cf_free() -> Self {
        Self {
            environment_name: "cloudflare-free".to_string(),
            default_tier: TierPreset::CfFree,
            daily_req_cap: CF_FREE_DAILY_REQUESTS_CAP,
            daily_d1_writes_cap: CF_FREE_D1_DAILY_WRITES_CAP,
            daily_d1_reads_cap: CF_FREE_D1_DAILY_READS_CAP,
            warning_quota_pct: 75,
            fallback_on_quota_pct: 85,
            quota_flush_batch_ops: 50,
            quota_flush_min_interval_ms: 120_000,
            base_storefront_cache_ttl_secs: 60,
            outbox_max_attempts: 5,
            outbox_batch_limit: 50,
            cloud_run_failover_available: true,
        }
    }

    /// Cloudflare Paid (`$5/mo`): `64 MiB` uncompressed upload, up to `5 min` CPU (`30s` default),
    /// `10,000` subrequests/req, and pay-as-you-go above `10M` req/mo, `50M` D1 writes/mo,
    /// `25B` D1 reads/mo (`10 GB` max per D1 DB). Daily caps below serve as soft usage guardrails.
    pub fn for_cf_paid_5() -> Self {
        let mut cfg = Self::for_cf_free();
        cfg.environment_name = "cloudflare-paid-5".to_string();
        cfg.default_tier = TierPreset::CfPaid5;
        cfg.daily_req_cap = 10_000_000;
        cfg.daily_d1_writes_cap = 50_000_000;
        cfg.daily_d1_reads_cap = 250_000_000;
        cfg
    }

    pub fn for_vps() -> Self {
        let mut cfg = Self::for_cf_free();
        cfg.environment_name = "self-hosted-vps".to_string();
        cfg.default_tier = TierPreset::SelfHostedVps;
        cfg.daily_req_cap = 100_000_000;
        cfg.daily_d1_writes_cap = 100_000_000;
        cfg.daily_d1_reads_cap = 1_000_000_000;
        cfg.cloud_run_failover_available = false;
        cfg
    }
}
