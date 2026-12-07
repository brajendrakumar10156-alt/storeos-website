//! Unified async `FileStorageProvider` abstraction + in-memory test double
//! + path-jailed `LocalFsFileStorage` (enabled only for native CLI/server targets).

use crate::b2_sigv4::{sign_aws_sigv4_presigned_url, B2S3Config};
use std::cell::RefCell;
use std::collections::HashMap;
use storeos_kernel::types::{BoxLocal, EngineError};
use storeos_mod_common::sanitize_b2_object_key;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredObject {
    pub object_key: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

pub trait FileStorageProvider {
    fn provider_id(&self) -> &'static str;

    fn upload_bytes<'a>(
        &'a self,
        object_key: &'a str,
        mime_type: &'a str,
        bytes: Vec<u8>,
    ) -> BoxLocal<'a, ()>;

    fn retrieve_bytes<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, Vec<u8>>;

    fn delete_object<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, ()>;

    fn presign_download_url(
        &self,
        object_key: &str,
        expires_secs: u64,
        now_ms: i64,
    ) -> Result<String, EngineError>;
}

/// Portable in-memory storage double for deterministic offline unit/integration tests.
#[derive(Debug, Default)]
pub struct MemoryFileStorage {
    pub objects: RefCell<HashMap<String, StoredObject>>,
    pub fail_next_delete: RefCell<bool>,
    pub b2_cfg: Option<B2S3Config>,
}

impl MemoryFileStorage {
    pub fn new(b2_cfg: Option<B2S3Config>) -> Self {
        Self {
            objects: RefCell::new(HashMap::new()),
            fail_next_delete: RefCell::new(false),
            b2_cfg,
        }
    }
}

impl FileStorageProvider for MemoryFileStorage {
    fn provider_id(&self) -> &'static str {
        if self.b2_cfg.is_some() {
            "b2_s3"
        } else {
            "memory"
        }
    }

    fn upload_bytes<'a>(
        &'a self,
        object_key: &'a str,
        mime_type: &'a str,
        bytes: Vec<u8>,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let clean = sanitize_b2_object_key(object_key)?;
            self.objects.borrow_mut().insert(
                clean.clone(),
                StoredObject {
                    object_key: clean,
                    mime_type: mime_type.to_string(),
                    bytes,
                },
            );
            Ok(())
        })
    }

    fn retrieve_bytes<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, Vec<u8>> {
        Box::pin(async move {
            let clean = sanitize_b2_object_key(object_key)?;
            self.objects
                .borrow()
                .get(&clean)
                .map(|o| o.bytes.clone())
                .ok_or_else(|| EngineError::NotFound {
                    entity: "stored_object".to_string(),
                    id: clean,
                })
        })
    }

    fn delete_object<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let clean = sanitize_b2_object_key(object_key)?;
            let mut fail = self.fail_next_delete.borrow_mut();
            if *fail {
                *fail = false;
                return Err(EngineError::Transient(
                    "Simulated upstream storage delete failure".to_string(),
                ));
            }
            self.objects.borrow_mut().remove(&clean);
            Ok(())
        })
    }

    fn presign_download_url(
        &self,
        object_key: &str,
        expires_secs: u64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let clean = sanitize_b2_object_key(object_key)?;
        match &self.b2_cfg {
            Some(cfg) => sign_aws_sigv4_presigned_url(
                cfg,
                &cfg.bucket,
                "GET",
                &clean,
                None,
                None,
                expires_secs.clamp(60, 3_600),
                now_ms / 1_000,
            ),
            None => Ok(format!("/internal/storage/download/{clean}")),
        }
    }
}

/// Traversal-hardened local filesystem storage provider (`native-media` targets only; excluded from WASM).
#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
#[derive(Debug, Clone)]
pub struct LocalFsFileStorage {
    root_dir: std::path::PathBuf,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
impl LocalFsFileStorage {
    pub fn new(root_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    fn jailed_path(&self, raw_key: &str) -> Result<std::path::PathBuf, EngineError> {
        let clean = sanitize_b2_object_key(raw_key)?;
        let mut out = self.root_dir.clone();
        for seg in clean.split('/') {
            if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
                return Err(EngineError::Validation {
                    code: "INVALID_LOCAL_FILE_KEY",
                    message: "Local file key contains unsafe segment".to_string(),
                });
            }
            out.push(seg);
        }
        Ok(out)
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
impl FileStorageProvider for LocalFsFileStorage {
    fn provider_id(&self) -> &'static str {
        "local_fs"
    }

    fn upload_bytes<'a>(
        &'a self,
        object_key: &'a str,
        _mime_type: &'a str,
        bytes: Vec<u8>,
    ) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let target = self.jailed_path(object_key)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| EngineError::Permanent(e.to_string()))?;
            }
            std::fs::write(&target, bytes).map_err(|e| EngineError::Permanent(e.to_string()))
        })
    }

    fn retrieve_bytes<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, Vec<u8>> {
        Box::pin(async move {
            let target = self.jailed_path(object_key)?;
            std::fs::read(&target).map_err(|_| EngineError::NotFound {
                entity: "local_file".to_string(),
                id: object_key.to_string(),
            })
        })
    }

    fn delete_object<'a>(&'a self, object_key: &'a str) -> BoxLocal<'a, ()> {
        Box::pin(async move {
            let target = self.jailed_path(object_key)?;
            if target.exists() {
                std::fs::remove_file(&target)
                    .map_err(|e| EngineError::Transient(e.to_string()))?;
            }
            Ok(())
        })
    }

    fn presign_download_url(
        &self,
        object_key: &str,
        _expires_secs: u64,
        _now_ms: i64,
    ) -> Result<String, EngineError> {
        let clean = sanitize_b2_object_key(object_key)?;
        Ok(format!("/static/{clean}"))
    }
}
