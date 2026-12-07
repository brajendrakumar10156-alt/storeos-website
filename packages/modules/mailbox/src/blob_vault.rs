//! Private Mail Backblaze B2 Vault (`lz4_flex` compression, SHA-256 verification,
//! decompression-bomb guard, tenant key jail `tenants/{shop_id}/mailbox/...`, and zero-egress
//! Cloudflare Worker stream paths — NEVER unproxied public CDN URLs!).

use lz4_flex::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use storeos_file::B2S3Config;
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{BoxLocal, EngineError, ShopId};
use storeos_mod_common::sanitize_b2_object_key;

pub const MAX_UNCOMPRESSED_BUNDLE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DECOMPRESSED_BOMB_RATIO: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailBodyBundle {
    pub body_text: String,
    pub body_html_sanitized: Option<String>,
    pub raw_headers_json: String,
}

#[derive(Clone, Debug)]
pub struct SealedMailBlobResult {
    pub object_key: String,
    pub sha256_hex: String,
    pub compressed_bytes: usize,
    pub raw_bytes: usize,
}

/// Abstract Private Mail B2 Blob Vault (`Cloudflare Worker` B2 SigV4 client in prod, memory double in tests).
pub trait MailBlobStore {
    fn put_compressed<'a>(
        &'a self,
        object_key: &'a str,
        compressed_bytes: &'a [u8],
    ) -> BoxLocal<'a, ()>;

    fn get_compressed<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, Vec<u8>>;

    fn delete_object<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, ()>;
}

#[derive(Default)]
pub struct MemoryMailBlobStore {
    pub objects: RefCell<BTreeMap<String, Vec<u8>>>,
}

impl MailBlobStore for MemoryMailBlobStore {
    fn put_compressed<'a>(
        &'a self,
        object_key: &'a str,
        compressed_bytes: &'a [u8],
    ) -> BoxLocal<'a, ()> {
        let key = object_key.to_string();
        let data = compressed_bytes.to_vec();
        Box::pin(async move {
            self.objects.borrow_mut().insert(key, data);
            Ok(())
        })
    }

    fn get_compressed<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, Vec<u8>> {
        let key = object_key.to_string();
        Box::pin(async move {
            self.objects
                .borrow()
                .get(&key)
                .cloned()
                .ok_or_else(|| EngineError::NotFound {
                    entity: "mail_blob".to_string(),
                    id: key,
                })
        })
    }

    fn delete_object<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, ()> {
        let key = object_key.to_string();
        Box::pin(async move {
            self.objects.borrow_mut().remove(&key);
            Ok(())
        })
    }
}

pub fn build_private_mail_b2_key(
    shop_id: &ShopId,
    folder: &str,
    leaf_id: &str,
) -> Result<String, EngineError> {
    let clean_folder = match folder {
        "messages" | "archives" | "attachments" => folder,
        _ => {
            return Err(EngineError::Validation {
                code: "INVALID_MAIL_VAULT_FOLDER",
                message: "Mail vault folder must be messages, archives, or attachments".to_string(),
            });
        }
    };
    sanitize_b2_object_key(&format!(
        "tenants/{}/mailbox/{clean_folder}/{leaf_id}.lz4",
        shop_id.as_str()
    ))
}

/// Ensures private Mail attachments NEVER emit direct public `backblazeb2.com` or public `/cdn/` links.
/// Worker proxy streaming preserves Cloudflare Bandwidth Alliance `$0` egress AND enforces RBAC!
pub fn build_worker_stream_path(shop_id: &ShopId, attachment_key: &str) -> Result<String, EngineError> {
    let clean = sanitize_b2_object_key(attachment_key)?;
    let expected_prefix = format!("tenants/{}/mailbox/", shop_id.as_str());
    let invoice_prefix = format!("tenants/{}/invoices/", shop_id.as_str());
    if !clean.starts_with(&expected_prefix) && !clean.starts_with(&invoice_prefix) {
        return Err(EngineError::Forbidden {
            resource: "mail_attachment".to_string(),
            operation: "cross_tenant_or_unjailed_key".to_string(),
        });
    }
    Ok(format!("/admin/v1/mailbox/attachments/{clean}"))
}

/// Rejects public CDN host configs on Private Mail Vaults (`B2S3Config.public_cdn_host` MUST stay None).
pub fn assert_private_mail_b2_config(cfg: &B2S3Config) -> Result<(), EngineError> {
    if cfg.public_cdn_host.is_some() {
        return Err(EngineError::Validation {
            code: "MAIL_VAULT_CANNOT_BE_PUBLIC_CDN",
            message: "Private Mail B2 Vault must NOT expose a public CDN host; serve only through authenticated Worker proxy".to_string(),
        });
    }
    Ok(())
}

pub struct PreparedMailBlob {
    pub object_key: String,
    pub sha256_hex: String,
    pub compressed_bytes: Vec<u8>,
    pub raw_bytes: usize,
}

pub fn prepare_mail_bundle_for_vault(
    shop_id: &ShopId,
    folder: &str,
    leaf_id: &str,
    bundle: &MailBodyBundle,
) -> Result<PreparedMailBlob, EngineError> {
    let json_bytes =
        serde_json::to_vec(bundle).map_err(|e| EngineError::Permanent(e.to_string()))?;
    if json_bytes.len() > MAX_UNCOMPRESSED_BUNDLE_BYTES {
        return Err(EngineError::Validation {
            code: "MAIL_BODY_TOO_LARGE",
            message: "Mail bundle exceeds 4 MiB uncompressed vault cap".to_string(),
        });
    }
    let compressed = compress_prepend_size(&json_bytes);
    let sha = sha256_hex(&compressed);
    let key = build_private_mail_b2_key(shop_id, folder, leaf_id)?;
    Ok(PreparedMailBlob {
        object_key: key,
        sha256_hex: sha,
        compressed_bytes: compressed,
        raw_bytes: json_bytes.len(),
    })
}

pub async fn seal_and_put_mail_bundle(
    vault: &dyn MailBlobStore,
    shop_id: &ShopId,
    message_id: &str,
    bundle: &MailBodyBundle,
) -> Result<SealedMailBlobResult, EngineError> {
    let prep = prepare_mail_bundle_for_vault(shop_id, "messages", message_id, bundle)?;
    vault
        .put_compressed(&prep.object_key, &prep.compressed_bytes)
        .await?;
    Ok(SealedMailBlobResult {
        object_key: prep.object_key,
        sha256_hex: prep.sha256_hex,
        compressed_bytes: prep.compressed_bytes.len(),
        raw_bytes: prep.raw_bytes,
    })
}

pub async fn fetch_and_unseal_mail_bundle(
    vault: &dyn MailBlobStore,
    shop_id: &ShopId,
    object_key: &str,
    expected_sha256: &str,
) -> Result<MailBodyBundle, EngineError> {
    let expected_prefix = format!("tenants/{}/mailbox/", shop_id.as_str());
    let clean_key = sanitize_b2_object_key(object_key)?;
    if !clean_key.starts_with(&expected_prefix) {
        return Err(EngineError::Forbidden {
            resource: "mail_blob".to_string(),
            operation: "cross_tenant_blob_read".to_string(),
        });
    }
    let compressed = vault.get_compressed(&clean_key).await?;
    if sha256_hex(&compressed) != expected_sha256 {
        return Err(EngineError::Permanent(
            "Mail blob SHA-256 integrity verification failed".to_string(),
        ));
    }
    if compressed.len() < 4 {
        return Err(EngineError::Permanent("Corrupt LZ4 mail header".to_string()));
    }
    let declared_len_bytes = [
        compressed.first().copied().unwrap_or(0),
        compressed.get(1).copied().unwrap_or(0),
        compressed.get(2).copied().unwrap_or(0),
        compressed.get(3).copied().unwrap_or(0),
    ];
    let declared_len = u32::from_le_bytes(declared_len_bytes) as usize;
    if declared_len > MAX_UNCOMPRESSED_BUNDLE_BYTES
        || declared_len > compressed.len().saturating_mul(MAX_DECOMPRESSED_BOMB_RATIO).max(1024)
    {
        return Err(EngineError::Validation {
            code: "MAIL_DECOMPRESSION_BOMB_BLOCKED",
            message: "Blocked oversized LZ4 mail decompression payload".to_string(),
        });
    }
    let plain = decompress_size_prepended(&compressed)
        .map_err(|e| EngineError::Permanent(format!("LZ4 decompress error: {e}")))?;
    serde_json::from_slice(&plain)
        .map_err(|e| EngineError::Permanent(format!("Corrupt mail bundle JSON: {e}")))
}
