//! StoreOS V2 File Storage, Backblaze B2/S3 SigV4 Vault, Magic-Byte Security &
//! Universal Google Photo/Video Converter (`packages/modules/file`).
//!
//! Combines transactional `upload / presign / list / delete` APIs, binary magic-byte inspection
//! (`infer`) & `available` publication guards, tenant object-key jails, domain-free
//! `/cdn/{shop_id}/...` zero-egress URLs, and pure-Rust Google `WebP`/`AVIF` + native
//! `storeos-media` mini-ffmpeg transcoding.

pub mod b2_sigv4;
pub mod migrations;
pub mod models;
pub mod photo_converter;
pub mod provider;
pub mod repository;
pub mod service;
pub mod sniff_and_validate;
pub mod video_presets;

#[cfg(test)]
mod tests;

pub use b2_sigv4::{
    build_tenant_object_key, epoch_secs_to_aws_date_and_amz, presign_validated_media_put,
    resolve_public_cdn_url, sign_aws_sigv4_presigned_url, B2S3Config,
};
pub use migrations::{apply_migrations, DDL_STATEMENTS, MODULE_KEY, SCHEMA_VERSION};
pub use models::{
    ConfirmUploadInput, DirectFileUploadInput, FileAccess, FileFilter, FilePurpose, FileRecordDto,
    FileStatus, FileStorageQuotaPolicy, GoogleImageFormat, GoogleImagePreset,
    GooglePhotoOptimizeSpec, GoogleVideoTarget, PhotoConversionOutcome, PresignUploadInput,
    PresignedUploadDto, UploadContentEncoding, VideoTranscodePlan, MAX_BACKUP_ARCHIVE_BYTES,
    MAX_BUNDLE_OR_3D_BYTES, MAX_CACHEABLE_VIDEO_BYTES, MAX_DISPUTE_EVIDENCE_BYTES, MAX_IMAGE_BYTES,
    MAX_INLINE_UPLOAD_BYTES,
};
pub use photo_converter::convert_photo_for_google;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
pub use provider::LocalFsFileStorage;
pub use provider::{FileStorageProvider, MemoryFileStorage, StoredObject};
pub use repository::FileRepository;
pub use service::{FileService, StorageUsageDto};
pub use sniff_and_validate::{
    build_google_seo_media_path, canonical_cdn_media_path, canonical_url_for_record,
    extract_lower_extension, normalize_leaf_path, parse_cdn_request_path,
    validate_backup_extension_and_mime, validate_presign_descriptor,
    verify_and_sanitize_upload_bytes, CdnRequestTarget, VerifiedUploadDescriptor,
};
#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
pub use video_presets::{execute_ffmpeg_args, probe_media_info, ProbedMediaInfo};
pub use video_presets::{
    build_google_ffmpeg_plan, build_google_photo_ffmpeg_args, classify_media_for_mini_ffmpeg,
    MiniFfmpegMediaKind,
};
