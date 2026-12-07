//! Application facade for `storeos-file` combining batch upload/presign/delete workflows,
//! binary magic-byte inspection & `available` publication guards, pure-Rust Google Photo conversion,
//! tenant quota locks, and domain-free `/cdn/{shop_id}/...` zero-egress B2 URLs.

use crate::b2_sigv4::{build_tenant_object_key, presign_validated_media_put, B2S3Config};
use crate::migrations;
use crate::models::{
    ConfirmUploadInput, DirectFileUploadInput, FileAccess, FileFilter, FilePurpose, FileRecordDto,
    FileStatus, FileStorageQuotaPolicy, PresignUploadInput, PresignedUploadDto,
    UploadContentEncoding, MAX_INLINE_BATCH_BYTES, MAX_INLINE_UPLOAD_BYTES,
};
use crate::photo_converter::convert_photo_for_google;
use crate::provider::FileStorageProvider;
use crate::repository::FileRepository;
use crate::sniff_and_validate::{canonical_url_for_record, verify_and_sanitize_upload_bytes};
use serde::{Deserialize, Serialize};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::{decode_base64_standard, sha256_hex};
use storeos_kernel::types::{
    EngineError, FileId, PaginatedResponse, RequestContext, ShopId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_platform, guard_read, guard_write, is_storefront_actor,
    validate_clean_metadata, OutboxMutation,
};

const MAX_BULK_FILES: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageUsageDto {
    pub shop_id: ShopId,
    pub used_bytes: i64,
    pub cap_bytes: i64,
    pub remaining_bytes: i64,
}

pub struct FileService;

impl FileService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn get_storage_usage(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        policy: &FileStorageQuotaPolicy,
    ) -> Result<StorageUsageDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "file", "read")?;
        let used = FileRepository::sum_active_storage_bytes(store, &ctx.shop_id).await?;
        let remaining = policy.total_storage_cap_bytes.saturating_sub(used).max(0);
        Ok(StorageUsageDto {
            shop_id: ctx.shop_id.clone(),
            used_bytes: used,
            cap_bytes: policy.total_storage_cap_bytes,
            remaining_bytes: remaining,
        })
    }

    /// Uploads a single validated (and optionally Google WebP/AVIF auto-converted) file to storage,
    /// persisting a `READY` (`available = true`) record with domain-free CDN path.
    pub async fn upload_file(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        provider: &dyn FileStorageProvider,
        ctx: &RequestContext,
        input: DirectFileUploadInput,
        policy: &FileStorageQuotaPolicy,
        now_ms: i64,
    ) -> Result<FileRecordDto, EngineError> {
        let mut list =
            Self::create_files(store, sink, provider, ctx, vec![input], policy, now_ms).await?;
        list.pop().ok_or_else(|| {
            EngineError::Permanent("Expected uploaded file record in batch result".to_string())
        })
    }

    /// Transactional batch `create_files` workflow with binary magic-byte inspection,
    /// explicit payload decoding (`RawBytes`/`Base64`/`Utf8Text`), Google photo optimization,
    /// fail-closed privacy (`KYC`/`Dispute`/`Invoice`/`Backup`), and D1 quota enforcement.
    pub async fn create_files(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        provider: &dyn FileStorageProvider,
        ctx: &RequestContext,
        inputs: Vec<DirectFileUploadInput>,
        policy: &FileStorageQuotaPolicy,
        now_ms: i64,
    ) -> Result<Vec<FileRecordDto>, EngineError> {
        if inputs.is_empty() || inputs.len() > MAX_BULK_FILES {
            return Err(EngineError::Validation {
                code: "INVALID_FILE_BATCH_SIZE",
                message: format!("Batch upload supports 1..={MAX_BULK_FILES} files per request"),
            });
        }
        for input in &inputs {
            authorize_file_purpose_write(ctx, input.purpose, "create")?;
        }

        let total_raw_wire_bytes: usize = inputs
            .iter()
            .try_fold(0_usize, |acc, item| acc.checked_add(item.bytes.len()))
            .ok_or(EngineError::Validation {
                code: "INLINE_BATCH_TOO_LARGE",
                message: "Combined inline upload payload exceeds Cloudflare Worker memory limit".to_string(),
            })?;
        // Allow headroom (~1.4x) for base64 encoded payloads up to MAX_INLINE_BATCH_BYTES decoded.
        if total_raw_wire_bytes > MAX_INLINE_BATCH_BYTES.saturating_mul(2) {
            return Err(EngineError::Validation {
                code: "INLINE_BATCH_TOO_LARGE",
                message: format!(
                    "Direct inline batch raw payload exceeds Worker RAM budget ({} bytes)",
                    MAX_INLINE_BATCH_BYTES * 2
                ),
            });
        }

        let initial_used = FileRepository::sum_active_storage_bytes(store, &ctx.shop_id).await?;
        let mut cumulative_used = initial_used;
        let mut cumulative_decoded_bytes: usize = 0;
        let mut created = Vec::with_capacity(inputs.len());
        let mut uploaded_keys: Vec<String> = Vec::with_capacity(inputs.len());
        let mut stmts = Vec::with_capacity(inputs.len());

        for input in inputs {
            let _clean_meta = validate_clean_metadata(&input.metadata, "SECRET_IN_FILE_METADATA")?;
            let decoded = decode_explicit_payload(input.encoding, input.bytes)?;
            if decoded.len() > MAX_INLINE_UPLOAD_BYTES {
                return Err(EngineError::Validation {
                    code: "INLINE_UPLOAD_TOO_LARGE",
                    message: format!(
                        "Direct inline upload cannot exceed {MAX_INLINE_UPLOAD_BYTES} bytes; use presigned upload URLs"
                    ),
                });
            }
            cumulative_decoded_bytes = cumulative_decoded_bytes
                .checked_add(decoded.len())
                .filter(|&sum| sum <= MAX_INLINE_BATCH_BYTES)
                .ok_or_else(|| EngineError::Validation {
                    code: "INLINE_BATCH_TOO_LARGE",
                    message: format!(
                        "Combined inline upload batch cannot exceed {MAX_INLINE_BATCH_BYTES} decoded bytes"
                    ),
                })?;

            let is_svg_input = input
                .file_name
                .trim()
                .to_ascii_lowercase()
                .ends_with(".svg");

            let (working_name, working_mime, working_bytes, width_px, height_px) =
                if let Some(spec) = &input.convert_photo_preset
                    && !is_svg_input
                    && input.purpose != FilePurpose::BackupArchive
                {
                    let outcome = convert_photo_for_google(
                        &decoded,
                        &input.file_name,
                        spec.target_format,
                        spec.preset,
                        spec.avif_quality,
                    )?;
                    (
                        outcome.file_name,
                        Some(outcome.mime_type),
                        outcome.bytes,
                        Some(outcome.width_px),
                        Some(outcome.height_px),
                    )
                } else {
                    (
                        input.file_name.clone(),
                        input.declared_mime.clone(),
                        decoded,
                        None,
                        None,
                    )
                };

            let verified = verify_and_sanitize_upload_bytes(
                &working_name,
                working_mime.as_deref(),
                &working_bytes,
                input.purpose,
                policy.max_single_video_bytes,
                policy.allow_3d_spline_hls,
            )?;

            let size_i64 = i64::try_from(verified.sanitized_bytes.len())
                .map_err(|_| EngineError::MathOverflow)?;
            let next_used = cumulative_used.checked_add(size_i64).ok_or(EngineError::MathOverflow)?;
            if next_used > policy.total_storage_cap_bytes {
                return Err(EngineError::Validation {
                    code: "EXCEEDS_STORAGE_QUOTA",
                    message: format!(
                        "Upload would bring shop storage to {next_used} bytes, exceeding cap of {} bytes",
                        policy.total_storage_cap_bytes
                    ),
                });
            }
            cumulative_used = next_used;

            let access = resolve_enforced_access(input.purpose, input.access);
            let sha256 = sha256_hex(&verified.sanitized_bytes);
            let (object_key, seo_slug) = build_tenant_object_key(
                &ctx.shop_id,
                input.purpose,
                access,
                &verified.normalized_file_name,
                input.seo_title.as_deref(),
                None,
                now_ms,
            )?;

            if let Err(err) = provider
                .upload_bytes(&object_key, &verified.canonical_mime, verified.sanitized_bytes)
                .await
            {
                for prev_key in &uploaded_keys {
                    let _ = provider.delete_object(prev_key).await;
                }
                return Err(err);
            }
            uploaded_keys.push(object_key.clone());

            let file_id = FileId::new();
            let url = canonical_url_for_record(
                &ctx.shop_id,
                input.purpose,
                access,
                &object_key,
                &file_id,
            );
            let record = FileRecordDto {
                id: file_id,
                shop_id: ctx.shop_id.clone(),
                object_key,
                file_name: verified.normalized_file_name,
                mime_type: verified.canonical_mime,
                purpose: input.purpose,
                access,
                status: FileStatus::Ready,
                available: true,
                size_bytes: size_i64,
                sha256_hex: sha256,
                url,
                seo_slug,
                width_px,
                height_px,
                duration_secs: None,
                provider_id: provider.provider_id().to_string(),
                metadata: input.metadata,
                version: 1,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                deleted_at_ms: None,
            };
            stmts.push(FileRepository::insert_stmt(&record)?);
            created.push(record);
        }

        let created_ids: Vec<String> = created.iter().map(|r| r.id.to_string()).collect();
        let mutation = OutboxMutation::named(
            "file.created",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "file_ids": created_ids,
                "count": created.len(),
            }),
        );
        if let Err(err) = commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await {
            for key in &uploaded_keys {
                let _ = provider.delete_object(key).await;
            }
            return Err(err);
        }
        Ok(created)
    }

    /// Generates an AWS SigV4 presigned `PUT` URL straight to Backblaze B2 / R2 / S3 and creates
    /// a `PENDING_UPLOAD` (`available = false`) DB record until `confirm_presigned_upload` runs.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_presigned_upload_url(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        b2_cfg: &B2S3Config,
        input: PresignUploadInput,
        policy: &FileStorageQuotaPolicy,
        now_ms: i64,
    ) -> Result<PresignedUploadDto, EngineError> {
        authorize_file_purpose_write(ctx, input.purpose, "create")?;
        let _clean_meta = validate_clean_metadata(&input.metadata, "SECRET_IN_FILE_METADATA")?;

        let size_i64 = i64::try_from(input.size_bytes).map_err(|_| EngineError::MathOverflow)?;
        let current_used = FileRepository::sum_active_storage_bytes(store, &ctx.shop_id).await?;
        let next_used = current_used.checked_add(size_i64).ok_or(EngineError::MathOverflow)?;
        if next_used > policy.total_storage_cap_bytes {
            return Err(EngineError::Validation {
                code: "EXCEEDS_STORAGE_QUOTA",
                message: format!(
                    "Presigned upload of {size_i64} bytes would exceed shop storage cap of {} bytes",
                    policy.total_storage_cap_bytes
                ),
            });
        }

        let access = resolve_enforced_access(input.purpose, input.access);
        let bundle_ulid = input.bundle_id.as_ref().map(|b| b.as_ulid().clone());
        let (put_url, bucket, object_key, canonical_mime, expires_secs, _, seo_slug) =
            presign_validated_media_put(
                b2_cfg,
                &ctx.shop_id,
                input.purpose,
                access,
                &input.file_name,
                &input.mime_type,
                input.size_bytes,
                input.seo_title.as_deref(),
                bundle_ulid.as_ref(),
                input.expires_secs,
                policy.max_single_video_bytes,
                policy.allow_3d_spline_hls,
                now_ms,
            )?;

        let file_id = FileId::new();
        let public_url =
            canonical_url_for_record(&ctx.shop_id, input.purpose, access, &object_key, &file_id);
        let leaf_name = object_key
            .rsplit('/')
            .next()
            .unwrap_or(&input.file_name)
            .to_string();

        let record = FileRecordDto {
            id: file_id.clone(),
            shop_id: ctx.shop_id.clone(),
            object_key: object_key.clone(),
            file_name: leaf_name,
            mime_type: canonical_mime.to_string(),
            purpose: input.purpose,
            access,
            status: FileStatus::PendingUpload,
            available: false,
            size_bytes: size_i64,
            sha256_hex: String::new(),
            url: public_url.clone(),
            seo_slug,
            width_px: None,
            height_px: None,
            duration_secs: None,
            provider_id: "b2_s3".to_string(),
            metadata: input.metadata,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        };

        let stmts = vec![FileRepository::insert_stmt(&record)?];
        let mutation = OutboxMutation::named(
            "file.presigned",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "file_id": file_id,
                "object_key": object_key,
                "purpose": input.purpose.as_str(),
            }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;

        Ok(PresignedUploadDto {
            file_id,
            method: "PUT".to_string(),
            url: put_url,
            bucket,
            object_key,
            content_type: canonical_mime.to_string(),
            size_bytes: input.size_bytes,
            expires_secs,
            public_url,
            status: FileStatus::PendingUpload,
        })
    }

    /// Marks a presigned upload `READY` (`available = true`) after verifying quota and OCC version.
    pub async fn confirm_presigned_upload(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ConfirmUploadInput,
        policy: &FileStorageQuotaPolicy,
        now_ms: i64,
    ) -> Result<FileRecordDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "file", "update")?;
        let existing = FileRepository::find_by_id(store, &ctx.shop_id, &input.file_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "file".to_string(),
                id: input.file_id.to_string(),
            })?;
        if existing.purpose == FilePurpose::BackupArchive {
            guard_platform(ctx, "file", "update")?;
        }
        if let Some(expected_ver) = input.expected_version
            && existing.version != expected_ver
        {
            return Err(EngineError::Conflict {
                message: format!(
                    "File version conflict: expected {expected_ver}, found {}",
                    existing.version
                ),
            });
        }

        let actual_size = match input.actual_size_bytes {
            Some(sz) => {
                if sz == 0 {
                    return Err(EngineError::Validation {
                        code: "INVALID_FILE_SIZE",
                        message: "Confirmed upload size must be > 0 bytes".to_string(),
                    });
                }
                i64::try_from(sz).map_err(|_| EngineError::MathOverflow)?
            }
            None => existing.size_bytes,
        };
        if existing.status == FileStatus::Ready && input.actual_size_bytes.is_none() {
            return Ok(existing);
        }
        if actual_size > existing.size_bytes {
            let delta = actual_size - existing.size_bytes;
            let used = FileRepository::sum_active_storage_bytes(store, &ctx.shop_id).await?;
            let projected = used.checked_add(delta).ok_or(EngineError::MathOverflow)?;
            if projected > policy.total_storage_cap_bytes {
                return Err(EngineError::Validation {
                    code: "EXCEEDS_STORAGE_QUOTA",
                    message: "Confirmed upload exceeds tenant storage quota".to_string(),
                });
            }
        }

        let sha = validate_optional_sha256(input.sha256_hex.as_deref())?;
        let stmts = vec![FileRepository::confirm_upload_stmt(
            &ctx.shop_id,
            &existing.id,
            existing.version,
            actual_size,
            &sha,
            input.width_px,
            input.height_px,
            input.duration_secs,
            now_ms,
        )];
        let mutation = OutboxMutation::named(
            "file.confirmed",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "file_id": existing.id,
                "url": existing.url,
            }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;

        Ok(FileRecordDto {
            status: FileStatus::Ready,
            available: true,
            size_bytes: actual_size,
            sha256_hex: sha,
            width_px: input.width_px.or(existing.width_px),
            height_px: input.height_px.or(existing.height_px),
            duration_secs: input.duration_secs.or(existing.duration_secs),
            version: existing.version + 1,
            updated_at_ms: now_ms,
            ..existing
        })
    }

    pub async fn retrieve_file(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id_or_key: &str,
    ) -> Result<FileRecordDto, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "file" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;

        let record = FileRepository::find_by_id_or_key(store, &ctx.shop_id, id_or_key, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "file".to_string(),
                id: id_or_key.to_string(),
            })?;

        if storefront
            && (record.access != FileAccess::Public
                || !record.available
                || record.status != FileStatus::Ready
                || !matches!(
                    record.purpose,
                    FilePurpose::ProductMedia | FilePurpose::StorefrontBundle
                ))
        {
            return Err(EngineError::Forbidden {
                resource: "file".to_string(),
                operation: "read_private_or_pending".to_string(),
            });
        }
        Ok(record)
    }

    pub async fn presign_private_download(
        store: &dyn SqlStore,
        provider: &dyn FileStorageProvider,
        ctx: &RequestContext,
        file_id: &FileId,
        expires_secs: u64,
        now_ms: i64,
    ) -> Result<String, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        if storefront {
            return Err(EngineError::Forbidden {
                resource: "file".to_string(),
                operation: "presign_download".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "file", "read")?;

        let record = FileRepository::find_by_id(store, &ctx.shop_id, file_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "file".to_string(),
                id: file_id.to_string(),
            })?;
        if record.purpose == FilePurpose::BackupArchive {
            guard_platform(ctx, "file", "read")?;
        }
        if !record.available || record.status != FileStatus::Ready {
            return Err(EngineError::Validation {
                code: "FILE_NOT_AVAILABLE",
                message: "Cannot generate download URL while upload is not confirmed ready"
                    .to_string(),
            });
        }
        provider.presign_download_url(&record.object_key, expires_secs, now_ms)
    }

    pub async fn list_files(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: FileFilter,
    ) -> Result<Vec<FileRecordDto>, EngineError> {
        Ok(Self::list_and_count_files(store, ctx, filter).await?.items)
    }

    pub async fn list_and_count_files(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: FileFilter,
    ) -> Result<PaginatedResponse<FileRecordDto>, EngineError> {
        let storefront = is_storefront_actor(&ctx.actor);
        let perm_res = if storefront { "store_storefront" } else { "file" };
        guard_read(ctx, &ctx.shop_id, perm_res, "read")?;
        FileRepository::list_and_count(store, &ctx.shop_id, &filter, storefront).await
    }

    pub async fn delete_file(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        provider: &dyn FileStorageProvider,
        ctx: &RequestContext,
        file_id: FileId,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        Self::delete_files(store, sink, provider, ctx, &[file_id], now_ms).await
    }

    /// Fail-closed delete: removes upstream object from B2/provider FIRST; only if upstream
    /// succeeds does it soft-delete the D1 record, free tenant quota, and queue CDN purge paths.
    pub async fn delete_files(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        provider: &dyn FileStorageProvider,
        ctx: &RequestContext,
        file_ids: &[FileId],
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        guard_write(ctx, &ctx.shop_id, "file", "delete")?;
        if file_ids.is_empty() || file_ids.len() > 40 {
            return Err(EngineError::Validation {
                code: "INVALID_DELETE_BATCH",
                message: "Provide 1..=40 file IDs to delete".to_string(),
            });
        }

        let records = FileRepository::find_many_by_ids(store, &ctx.shop_id, file_ids, false).await?;
        if records.is_empty() {
            return Ok(0);
        }
        for rec in &records {
            if rec.purpose == FilePurpose::BackupArchive {
                guard_platform(ctx, "file", "delete")?;
            }
        }

        // Fail closed upstream: never free DB quota or delete records if B2 delete fails.
        for rec in &records {
            provider.delete_object(&rec.object_key).await?;
        }

        let mut stmts = Vec::with_capacity(records.len());
        let mut deleted_ids = Vec::with_capacity(records.len());
        let mut cdn_purge_paths = Vec::new();
        for rec in &records {
            stmts.push(FileRepository::soft_delete_stmt(&ctx.shop_id, &rec.id, now_ms));
            deleted_ids.push(rec.id.to_string());
            if rec.access == FileAccess::Public && rec.url.starts_with("/cdn/") {
                cdn_purge_paths.push(rec.url.clone());
            }
        }
        let deleted_count = records.len();
        let mutation = OutboxMutation::named(
            "file.deleted",
            serde_json::json!({
                "shop_id": ctx.shop_id,
                "file_ids": deleted_ids,
                "cdn_purge_paths": cdn_purge_paths,
            }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(deleted_count)
    }
}

fn authorize_file_purpose_write(
    ctx: &RequestContext,
    purpose: FilePurpose,
    operation: &str,
) -> Result<(), EngineError> {
    if purpose == FilePurpose::BackupArchive {
        guard_platform(ctx, "file", operation)?;
    }
    guard_write(ctx, &ctx.shop_id, "file", operation)
}

const fn resolve_enforced_access(purpose: FilePurpose, requested: Option<FileAccess>) -> FileAccess {
    match purpose {
        FilePurpose::DisputeEvidence
        | FilePurpose::MerchantKyc
        | FilePurpose::InvoiceDocument
        | FilePurpose::MailboxAttachment
        | FilePurpose::BackupArchive => FileAccess::Private,
        FilePurpose::ProductMedia | FilePurpose::StorefrontBundle => match requested {
            Some(acc) => acc,
            None => FileAccess::Public,
        },
    }
}

fn decode_explicit_payload(
    encoding: UploadContentEncoding,
    raw: Vec<u8>,
) -> Result<Vec<u8>, EngineError> {
    match encoding {
        UploadContentEncoding::RawBytes | UploadContentEncoding::Utf8Text => Ok(raw),
        UploadContentEncoding::Base64 => {
            let b64_str = std::str::from_utf8(&raw).map_err(|_| EngineError::Validation {
                code: "INVALID_BASE64_UTF8",
                message: "Base64 upload wrapper must be valid UTF-8 text".to_string(),
            })?;
            decode_base64_standard(b64_str.trim())
        }
    }
}

fn validate_optional_sha256(raw: Option<&str>) -> Result<String, EngineError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(EngineError::Validation {
            code: "INVALID_SHA256_HEX",
            message: "SHA-256 digest must be 64 hexadecimal characters".to_string(),
        });
    }
    Ok(s.to_ascii_lowercase())
}
