//! Tenant-bound tamper-evident SHA-256 hash-chained Audit Log (`lz4_flex` 4 MiB guard).
//!
//! Combines structured resource `audit_log` tracking with cryptographic hash chaining
//! and zero-panic slice decoding (fixing V1 direct byte indexing & missing `ShopId` binding).

use crate::security::hmac::sha256_hex;
use crate::types::{EngineError, ShopId};
use lz4_flex::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize};

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Caps uncompressed audit batch buffers at 4 MiB (safe within Cloudflare Worker 128 MB RAM).
pub const MAX_AUDIT_BATCH_UNCOMPRESSED_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditAction {
    PriceChanged,
    PriceTamperingDetected,
    InvalidWebhookSignature,
    UnauthorizedAccessAttempt,
    PciOrBankPayloadRejected,
    OrderConfirmed,
    OrderCanceled,
    OrderEdited,
    RefundApproved,
    ReturnApproved,
    ClaimApproved,
    ExchangeApproved,
    SchemaColumnAdded,
    RoleChanged,
    SellerApproved,
    SubscriptionHalted,
    PlatformSupportAccess,
    HttpMutation,
    AuthActivity,
    HeadlessDeploy,
    BackupExported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub shop_id: ShopId,
    pub timestamp_ms: u64,
    pub actor_id: String,
    pub action: AuditAction,
    pub resource: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

#[derive(Debug)]
pub struct AuditChainWriter {
    shop_id: ShopId,
    entries: Vec<AuditEntry>,
    next_seq: u64,
    last_hash: Option<String>,
}

impl AuditChainWriter {
    pub fn new(shop_id: ShopId) -> Self {
        Self {
            shop_id,
            entries: Vec::new(),
            next_seq: 1,
            last_hash: None,
        }
    }

    /// Resumes an existing D1 hash chain without resetting `seq = 1` or changing `shop_id`.
    pub fn from_head(
        shop_id: ShopId,
        last_seq: u64,
        last_hash: impl Into<String>,
    ) -> Result<Self, EngineError> {
        let hash = last_hash.into();
        if last_seq == 0 || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineError::Validation {
                code: "INVALID_AUDIT_HEAD",
                message: "Audit resume requires positive sequence and 64-hex SHA-256 hash".to_string(),
            });
        }
        let next_seq = last_seq.checked_add(1).ok_or(EngineError::MathOverflow)?;
        Ok(Self {
            shop_id,
            entries: Vec::new(),
            next_seq,
            last_hash: Some(hash.to_ascii_lowercase()),
        })
    }

    pub fn append(
        &mut self,
        timestamp_ms: u64,
        actor_id: impl Into<String>,
        action: AuditAction,
        resource: impl Into<String>,
    ) -> Result<&AuditEntry, EngineError> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let actor_id = actor_id.into();
        let resource = resource.into();
        let prev_hash = self
            .last_hash
            .clone()
            .unwrap_or_else(|| GENESIS_HASH.to_string());

        let entry_hash = compute_entry_hash(
            seq,
            &self.shop_id,
            timestamp_ms,
            &actor_id,
            &action,
            &resource,
            &prev_hash,
        );
        self.last_hash = Some(entry_hash.clone());
        self.entries.push(AuditEntry {
            seq,
            shop_id: self.shop_id.clone(),
            timestamp_ms,
            actor_id,
            action,
            resource,
            prev_hash,
            entry_hash,
        });
        self.entries
            .last()
            .ok_or_else(|| EngineError::Permanent("Audit append invariant violated".to_string()))
    }

    /// Appends an entry authenticated with an HMAC-SHA256 key and length-prefixed framing.
    pub fn append_keyed(
        &mut self,
        hmac_key: &crate::types::SecretString,
        timestamp_ms: u64,
        actor_id: impl Into<String>,
        action: AuditAction,
        resource: impl Into<String>,
    ) -> Result<&AuditEntry, EngineError> {
        ensure_audit_hmac_key(hmac_key)?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.checked_add(1).ok_or(EngineError::MathOverflow)?;
        let actor_id = actor_id.into();
        let resource = resource.into();
        let prev_hash = self
            .last_hash
            .clone()
            .unwrap_or_else(|| GENESIS_HASH.to_string());

        let entry_hash = compute_keyed_entry_hash(
            hmac_key,
            seq,
            &self.shop_id,
            timestamp_ms,
            &actor_id,
            &action,
            &resource,
            &prev_hash,
        )?;
        self.last_hash = Some(entry_hash.clone());
        self.entries.push(AuditEntry {
            seq,
            shop_id: self.shop_id.clone(),
            timestamp_ms,
            actor_id,
            action,
            resource,
            prev_hash,
            entry_hash,
        });
        self.entries
            .last()
            .ok_or_else(|| EngineError::Permanent("Audit append invariant violated".to_string()))
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    pub fn seal_batch(&self) -> Result<Vec<u8>, EngineError> {
        let json = serde_json::to_vec(&self.entries)
            .map_err(|e| EngineError::Permanent(format!("Audit JSON encode failed: {e}")))?;
        Ok(compress_prepend_size(&json))
    }

    pub fn seal_batch_hex(&self) -> Result<String, EngineError> {
        Ok(hex::encode(self.seal_batch()?))
    }

    pub fn open_and_verify_batch(
        shop_id: &ShopId,
        compressed: &[u8],
    ) -> Result<Vec<AuditEntry>, EngineError> {
        Self::open_and_verify_batch_from(shop_id, compressed, 0, GENESIS_HASH)
    }

    pub fn open_and_verify_batch_hex(
        shop_id: &ShopId,
        hex_payload: &str,
    ) -> Result<Vec<AuditEntry>, EngineError> {
        let bytes = hex::decode(hex_payload.trim()).map_err(|e| EngineError::Conflict {
            message: format!("Corrupt audit hex payload: {e}"),
        })?;
        Self::open_and_verify_batch(shop_id, &bytes)
    }

    pub fn open_and_verify_batch_from(
        shop_id: &ShopId,
        compressed: &[u8],
        prev_seq: u64,
        prev_hash: &str,
    ) -> Result<Vec<AuditEntry>, EngineError> {
        let Some(size_prefix) = compressed.first_chunk::<4>() else {
            return Err(EngineError::Conflict {
                message: "Corrupt audit LZ4 block: missing size prefix".to_string(),
            });
        };
        let declared_size = u32::from_le_bytes(*size_prefix) as usize;
        if declared_size > MAX_AUDIT_BATCH_UNCOMPRESSED_BYTES {
            return Err(EngineError::Validation {
                code: "AUDIT_PAYLOAD_TOO_LARGE",
                message: format!(
                    "Declared LZ4 size {declared_size} exceeds 4 MiB decompression guard"
                ),
            });
        }
        let raw = decompress_size_prepended(compressed).map_err(|e| EngineError::Conflict {
            message: format!("Corrupt audit LZ4 block: {e}"),
        })?;
        let entries: Vec<AuditEntry> = serde_json::from_slice(&raw).map_err(|e| EngineError::Conflict {
            message: format!("Corrupt audit JSON payload: {e}"),
        })?;
        Self::verify_chain_from(shop_id, &entries, prev_seq, prev_hash)?;
        Ok(entries)
    }

    pub fn verify_chain(shop_id: &ShopId, entries: &[AuditEntry]) -> Result<(), EngineError> {
        Self::verify_chain_from(shop_id, entries, 0, GENESIS_HASH)
    }

    pub fn verify_chain_from(
        shop_id: &ShopId,
        entries: &[AuditEntry],
        prev_seq: u64,
        prev_hash: &str,
    ) -> Result<(), EngineError> {
        let mut expected_prev = prev_hash.to_ascii_lowercase();
        for (idx, entry) in entries.iter().enumerate() {
            if &entry.shop_id != shop_id {
                return Err(EngineError::Forbidden {
                    resource: "audit_log".to_string(),
                    operation: "cross_tenant_chain".to_string(),
                });
            }
            let expected_seq = prev_seq.saturating_add(idx as u64).saturating_add(1);
            if entry.seq != expected_seq || entry.prev_hash != expected_prev {
                return Err(EngineError::Conflict {
                    message: format!("Audit chain mismatch at seq {}", entry.seq),
                });
            }
            let recomputed = compute_entry_hash(
                entry.seq,
                &entry.shop_id,
                entry.timestamp_ms,
                &entry.actor_id,
                &entry.action,
                &entry.resource,
                &entry.prev_hash,
            );
            if recomputed != entry.entry_hash {
                return Err(EngineError::Conflict {
                    message: format!("Audit entry tampered at seq {}", entry.seq),
                });
            }
            expected_prev = entry.entry_hash.clone();
        }
        Ok(())
    }

    pub fn verify_chain_keyed(
        shop_id: &ShopId,
        hmac_key: &crate::types::SecretString,
        entries: &[AuditEntry],
    ) -> Result<(), EngineError> {
        Self::verify_chain_from_keyed(shop_id, hmac_key, entries, 0, GENESIS_HASH)
    }

    pub fn verify_chain_from_keyed(
        shop_id: &ShopId,
        hmac_key: &crate::types::SecretString,
        entries: &[AuditEntry],
        prev_seq: u64,
        prev_hash: &str,
    ) -> Result<(), EngineError> {
        ensure_audit_hmac_key(hmac_key)?;
        let mut expected_prev = prev_hash.to_ascii_lowercase();
        for (idx, entry) in entries.iter().enumerate() {
            if &entry.shop_id != shop_id {
                return Err(EngineError::Forbidden {
                    resource: "audit_log".to_string(),
                    operation: "cross_tenant_chain".to_string(),
                });
            }
            let expected_seq = prev_seq.saturating_add(idx as u64).saturating_add(1);
            if entry.seq != expected_seq || entry.prev_hash != expected_prev {
                return Err(EngineError::Conflict {
                    message: format!("Audit chain mismatch at seq {}", entry.seq),
                });
            }
            let recomputed = compute_keyed_entry_hash(
                hmac_key,
                entry.seq,
                &entry.shop_id,
                entry.timestamp_ms,
                &entry.actor_id,
                &entry.action,
                &entry.resource,
                &entry.prev_hash,
            )?;
            let normalized_hash = entry.entry_hash.to_ascii_lowercase();
            if !crate::security::hmac::constant_time_eq(
                recomputed.as_bytes(),
                normalized_hash.as_bytes(),
            ) {
                return Err(EngineError::Conflict {
                    message: format!("Keyed audit entry tampered at seq {}", entry.seq),
                });
            }
            expected_prev = entry.entry_hash.clone();
        }
        Ok(())
    }
}

fn ensure_audit_hmac_key(hmac_key: &crate::types::SecretString) -> Result<(), EngineError> {
    if hmac_key.expose_secret().trim().len() < 16 {
        return Err(EngineError::Validation {
            code: "INVALID_AUDIT_HMAC_KEY",
            message: "Audit HMAC key must be at least 16 non-whitespace bytes".to_string(),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compute_keyed_entry_hash(
    hmac_key: &crate::types::SecretString,
    seq: u64,
    shop_id: &ShopId,
    timestamp_ms: u64,
    actor_id: &str,
    action: &AuditAction,
    resource: &str,
    prev_hash: &str,
) -> Result<String, EngineError> {
    let shop = shop_id.as_str();
    let action_str = format!("{action:?}");
    let framed = format!(
        "v2:{seq}:{}:{shop}:{timestamp_ms}:{}:{actor_id}:{}:{action_str}:{}:{resource}:{}:{prev_hash}",
        shop.len(),
        actor_id.len(),
        action_str.len(),
        resource.len(),
        prev_hash.len(),
    );
    crate::security::hmac::compute_hmac_sha256_hex(
        hmac_key.expose_secret().as_bytes(),
        framed.as_bytes(),
    )
}

fn compute_entry_hash(
    seq: u64,
    shop_id: &ShopId,
    timestamp_ms: u64,
    actor_id: &str,
    action: &AuditAction,
    resource: &str,
    prev_hash: &str,
) -> String {
    let canonical = format!(
        "{seq}|{shop_id}|{timestamp_ms}|{actor_id}|{action:?}|{resource}|{prev_hash}"
    );
    sha256_hex(canonical.as_bytes())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn hash_chain_seals_resumes_and_blocks_tamper_or_tenant_splice() {
        let shop_a = ShopId::new();
        let shop_b = ShopId::new();

        let mut writer = AuditChainWriter::new(shop_a.clone());
        writer
            .append(1_000, "usr_1", AuditAction::OrderConfirmed, "order:01J1")
            .expect("append 1");
        let last = writer
            .append(1_005, "usr_1", AuditAction::RefundApproved, "refund:01J2")
            .expect("append 2")
            .clone();

        let sealed_hex = writer.seal_batch_hex().expect("seal hex");
        let opened =
            AuditChainWriter::open_and_verify_batch_hex(&shop_a, &sealed_hex).expect("verify ok");
        assert_eq!(opened.len(), 2);

        // Tenant B cannot verify or splice Shop A's chain.
        assert!(matches!(
            AuditChainWriter::open_and_verify_batch_hex(&shop_b, &sealed_hex),
            Err(EngineError::Forbidden { .. })
        ));

        // Resuming from persisted head preserves sequence continuity.
        let mut resumed =
            AuditChainWriter::from_head(shop_a.clone(), last.seq, &last.entry_hash).expect("resume");
        resumed
            .append(1_010, "usr_2", AuditAction::SellerApproved, "seller:01J3")
            .expect("append 3");
        let resumed_bin = resumed.seal_batch().expect("seal resumed");
        let verified_resumed = AuditChainWriter::open_and_verify_batch_from(
            &shop_a,
            &resumed_bin,
            last.seq,
            &last.entry_hash,
        )
        .expect("verify resumed");
        assert_eq!(verified_resumed.first().expect("seq 3").seq, 3);

        let key = crate::types::SecretString::new("audit_hmac_secret_key_0123456789");
        let wrong_key = crate::types::SecretString::new("wrong_hmac_secret_key_0123456789");
        let mut keyed = AuditChainWriter::new(shop_a.clone());
        keyed
            .append_keyed(&key, 2_000, "usr_a|spoof", AuditAction::OrderConfirmed, "order:9")
            .expect("append keyed");
        assert!(AuditChainWriter::verify_chain_keyed(&shop_a, &key, keyed.entries()).is_ok());
        assert!(AuditChainWriter::verify_chain_keyed(&shop_a, &wrong_key, keyed.entries()).is_err());
    }
}
