//! Zero-SDK pure-Rust Backblaze B2 / S3 / Cloudflare R2 AWS SigV4 Presigner (`< 0.05ms` CPU),
//! strict tenant key jails (`tenants/{shop_id}/...`), dual-vault backups, and GCS/S3 compatibility.

use crate::models::{FileAccess, FilePurpose};
use crate::sniff_and_validate::{
    build_google_seo_media_path, canonical_cdn_media_path, normalize_leaf_path,
    validate_presign_descriptor,
};
use std::collections::BTreeMap;
use storeos_kernel::security::hmac::{compute_hmac_sha256_bytes, sha256_hex};
use storeos_kernel::security::sanitize::{normalize_and_verify_host, validate_public_https_url};
use storeos_kernel::types::{EngineError, ShopId, UlidId};
use storeos_mod_common::sanitize_b2_object_key;

const MIN_EXPIRES_SECS: u64 = 60;
const MAX_EXPIRES_SECS: u64 = 3_600;
const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

#[derive(Clone, Debug)]
pub struct B2S3Config {
    pub key_id: String,
    pub app_key: String,
    pub bucket: String,
    pub region: String,
    pub endpoint_host: String,
    pub public_cdn_host: Option<String>,
    pub backup_bucket: Option<String>,
    pub library_bucket: Option<String>,
    pub mirror_config: Option<Box<B2S3Config>>,
    /// Avoid sending flexible checksum headers when targeting S3-compatible GCS/B2 XML endpoints.
    pub omit_flexible_checksums: bool,
}

fn validate_bucket_name(raw: &str) -> Result<String, EngineError> {
    let bucket = raw.trim().to_string();
    if bucket.len() < 3
        || bucket.len() > 63
        || !bucket
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
    {
        return Err(EngineError::Validation {
            code: "INVALID_STORAGE_BUCKET",
            message: "Storage bucket name must be 3..=63 lowercase DNS characters".to_string(),
        });
    }
    Ok(bucket)
}

fn verify_public_endpoint_host(raw: &str) -> Result<String, EngineError> {
    let host = normalize_and_verify_host(raw)?;
    let _ = validate_public_https_url(&format!("https://{host}"))?;
    Ok(host)
}

impl B2S3Config {
    pub fn new(
        key_id: impl Into<String>,
        app_key: impl Into<String>,
        bucket: impl Into<String>,
        region: impl Into<String>,
        endpoint_host: impl Into<String>,
    ) -> Result<Self, EngineError> {
        let key_id = key_id.into().trim().to_string();
        let app_key = app_key.into().trim().to_string();
        let bucket = validate_bucket_name(&bucket.into())?;
        let region = region.into().trim().to_string();
        let endpoint_host = verify_public_endpoint_host(&endpoint_host.into())?;

        if key_id.len() < 8
            || app_key.len() < 16
            || region.is_empty()
            || !region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(EngineError::Validation {
                code: "INVALID_STORAGE_CONFIG",
                message: "Storage credentials or region format is invalid".to_string(),
            });
        }
        Ok(Self {
            key_id,
            app_key,
            bucket,
            region,
            endpoint_host,
            public_cdn_host: None,
            backup_bucket: None,
            library_bucket: None,
            mirror_config: None,
            omit_flexible_checksums: true,
        })
    }

    pub fn with_public_cdn_host(mut self, raw: Option<&str>) -> Result<Self, EngineError> {
        self.public_cdn_host = match raw.map(str::trim).filter(|s| !s.is_empty()) {
            Some(host) => Some(verify_public_endpoint_host(host)?),
            None => None,
        };
        Ok(self)
    }

    pub fn with_backup_bucket(mut self, raw: Option<&str>) -> Result<Self, EngineError> {
        self.backup_bucket = match raw.map(str::trim).filter(|s| !s.is_empty()) {
            Some(b) => Some(validate_bucket_name(b)?),
            None => None,
        };
        Ok(self)
    }

    pub fn with_library_bucket(mut self, raw: Option<&str>) -> Result<Self, EngineError> {
        self.library_bucket = match raw.map(str::trim).filter(|s| !s.is_empty()) {
            Some(b) => Some(validate_bucket_name(b)?),
            None => None,
        };
        Ok(self)
    }

    pub fn with_mirror(mut self, mirror: Option<B2S3Config>) -> Self {
        self.mirror_config = mirror.map(Box::new);
        self
    }

    pub fn effective_backup_bucket(&self) -> &str {
        self.backup_bucket.as_deref().unwrap_or(&self.bucket)
    }

    pub fn effective_library_bucket(&self) -> &str {
        self.library_bucket.as_deref().unwrap_or(&self.bucket)
    }
}

pub fn build_tenant_object_key(
    shop_id: &ShopId,
    purpose: FilePurpose,
    access: FileAccess,
    file_name: &str,
    seo_title: Option<&str>,
    bundle_id: Option<&UlidId>,
    now_ms: i64,
) -> Result<(String, Option<String>), EngineError> {
    let norm = normalize_leaf_path(file_name)?;
    let (final_rel, seo_slug) = match seo_title.map(str::trim).filter(|s| !s.is_empty()) {
        Some(title) if purpose == FilePurpose::ProductMedia => {
            let rewritten = build_google_seo_media_path(&norm, title)?;
            let stem = rewritten
                .rsplit('/')
                .next()
                .and_then(|leaf| leaf.rsplit_once('.'))
                .map(|(s, _)| s.to_string());
            (rewritten, stem)
        }
        _ => (norm, None),
    };

    let full_key = match purpose {
        FilePurpose::ProductMedia => {
            let folder = if access == FileAccess::Private { "private" } else { "media" };
            sanitize_b2_object_key(&format!("tenants/{}/{folder}/{final_rel}", shop_id.as_str()))?
        }
        FilePurpose::StorefrontBundle => {
            let bid = bundle_id.map(UlidId::as_str).unwrap_or("default");
            sanitize_b2_object_key(&format!(
                "tenants/{}/bundles/{bid}/{final_rel}",
                shop_id.as_str()
            ))?
        }
        FilePurpose::DisputeEvidence => sanitize_b2_object_key(&format!(
            "tenants/{}/disputes/{final_rel}",
            shop_id.as_str()
        ))?,
        FilePurpose::MerchantKyc => sanitize_b2_object_key(&format!(
            "tenants/{}/kyc/{final_rel}",
            shop_id.as_str()
        ))?,
        FilePurpose::InvoiceDocument => sanitize_b2_object_key(&format!(
            "tenants/{}/invoices/{final_rel}",
            shop_id.as_str()
        ))?,
        FilePurpose::MailboxAttachment => sanitize_b2_object_key(&format!(
            "tenants/{}/mailbox/{final_rel}",
            shop_id.as_str()
        ))?,
        FilePurpose::BackupArchive => {
            let (yyyymmdd, _) = epoch_secs_to_aws_date_and_amz(now_ms / 1_000)?;
            sanitize_b2_object_key(&format!("platform/backups/{yyyymmdd}/{final_rel}"))?
        }
    };
    Ok((full_key, seo_slug))
}

pub type PresignedMediaPut = (String, String, String, &'static str, u64, String, Option<String>);

#[allow(clippy::too_many_arguments)]
pub fn presign_validated_media_put(
    cfg: &B2S3Config,
    shop_id: &ShopId,
    purpose: FilePurpose,
    access: FileAccess,
    file_name: &str,
    declared_mime: &str,
    size_bytes: u64,
    seo_title: Option<&str>,
    bundle_id: Option<&UlidId>,
    expires_secs: Option<u64>,
    max_video_cap: Option<u64>,
    allow_3d_spline_hls: bool,
    now_ms: i64,
) -> Result<PresignedMediaPut, EngineError> {
    let (norm_name, canonical_mime) = validate_presign_descriptor(
        file_name,
        declared_mime,
        size_bytes,
        purpose,
        max_video_cap,
        allow_3d_spline_hls,
    )?;
    let (object_key, seo_slug) = build_tenant_object_key(
        shop_id,
        purpose,
        access,
        &norm_name,
        seo_title,
        bundle_id,
        now_ms,
    )?;
    let target_bucket = if purpose == FilePurpose::BackupArchive {
        cfg.effective_backup_bucket()
    } else {
        &cfg.bucket
    };
    let expires = expires_secs
        .unwrap_or(900)
        .clamp(MIN_EXPIRES_SECS, MAX_EXPIRES_SECS);
    let url = sign_aws_sigv4_presigned_url(
        cfg,
        target_bucket,
        "PUT",
        &object_key,
        Some(canonical_mime),
        Some(size_bytes),
        expires,
        now_ms / 1_000,
    )?;
    let public_url = canonical_cdn_media_path(shop_id, &object_key);
    Ok((
        url,
        target_bucket.to_string(),
        object_key,
        canonical_mime,
        expires,
        public_url,
        seo_slug,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4_presigned_url(
    cfg: &B2S3Config,
    bucket_name: &str,
    method: &str,
    object_key: &str,
    content_type: Option<&str>,
    content_length: Option<u64>,
    expires_secs: u64,
    now_secs: i64,
) -> Result<String, EngineError> {
    let (date_stamp, amz_date) = epoch_secs_to_aws_date_and_amz(now_secs)?;
    let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", cfg.region);
    let credential = format!("{}/{credential_scope}", cfg.key_id);

    let mut header_pairs: Vec<(&'static str, String)> = Vec::with_capacity(3);
    if let Some(len) = content_length {
        header_pairs.push(("content-length", len.to_string()));
    }
    if let Some(ct) = content_type {
        header_pairs.push(("content-type", ct.to_string()));
    }
    header_pairs.push(("host", cfg.endpoint_host.clone()));
    header_pairs.sort_by_key(|(k, _)| *k);

    let signed_headers = header_pairs
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(";");

    let mut query = BTreeMap::new();
    query.insert("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string());
    query.insert("X-Amz-Credential", credential);
    query.insert("X-Amz-Date", amz_date.clone());
    query.insert("X-Amz-Expires", expires_secs.to_string());
    query.insert("X-Amz-SignedHeaders", signed_headers.clone());

    let canonical_query = query
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");

    let encoded_key = object_key
        .split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/");
    let canonical_uri = format!("/{}/{encoded_key}", percent_encode(bucket_name));

    let canonical_headers = header_pairs
        .iter()
        .map(|(k, v)| format!("{k}:{v}\n"))
        .collect::<Vec<_>>()
        .join("");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\nUNSIGNED-PAYLOAD"
    );
    let canonical_hash = sha256_hex(canonical_request.as_bytes());
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_hash}");

    let sig_bytes = derive_sigv4_signature(&cfg.app_key, &date_stamp, &cfg.region, &string_to_sign)?;
    let sig_hex = hex::encode(sig_bytes);

    Ok(format!(
        "https://{}{canonical_uri}?{canonical_query}&X-Amz-Signature={sig_hex}",
        cfg.endpoint_host
    ))
}

fn derive_sigv4_signature(
    secret: &str,
    date_stamp: &str,
    region: &str,
    string_to_sign: &str,
) -> Result<[u8; 32], EngineError> {
    let k_secret = format!("AWS4{secret}");
    let k_date = compute_hmac_sha256_bytes(k_secret.as_bytes(), date_stamp.as_bytes())?;
    let k_region = compute_hmac_sha256_bytes(&k_date, region.as_bytes())?;
    let k_service = compute_hmac_sha256_bytes(&k_region, b"s3")?;
    let k_signing = compute_hmac_sha256_bytes(&k_service, b"aws4_request")?;
    compute_hmac_sha256_bytes(&k_signing, string_to_sign.as_bytes())
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            let hi = HEX_UPPER.get(usize::from(b >> 4)).copied().unwrap_or(b'0');
            let lo = HEX_UPPER.get(usize::from(b & 0x0F)).copied().unwrap_or(b'0');
            out.push(char::from(hi));
            out.push(char::from(lo));
        }
    }
    out
}

pub fn epoch_secs_to_aws_date_and_amz(epoch_secs: i64) -> Result<(String, String), EngineError> {
    if epoch_secs < 0 {
        return Err(EngineError::Validation {
            code: "INVALID_TIMESTAMP",
            message: "Timestamp must be non-negative".to_string(),
        });
    }
    let days = epoch_secs.div_euclid(86_400);
    let rem = epoch_secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    let date_stamp = format!("{year:04}{m:02}{d:02}");
    let amz_date = format!("{date_stamp}T{hour:02}{minute:02}{second:02}Z");
    Ok((date_stamp, amz_date))
}

/// Resolves a domain-free stored CDN path (`/cdn/{shop_id}/...`) to an absolute edge URL when
/// `public_cdn_host` is configured; private or non-CDN paths remain relative.
pub fn resolve_public_cdn_url(cfg: Option<&B2S3Config>, stored_url: &str) -> String {
    let trimmed = stored_url.trim();
    if let Some(config) = cfg
        && let Some(host) = config.public_cdn_host.as_deref()
        && trimmed.starts_with("/cdn/")
    {
        return format!("https://{host}{trimmed}");
    }
    trimmed.to_string()
}
