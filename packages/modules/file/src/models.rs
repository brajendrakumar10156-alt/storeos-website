//! Domain DTOs, security enums, quota policy, and Google Photo/Video preset definitions for `storeos-file`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, FileId, MediaBundleId, ShopId};

pub const MAX_IMAGE_BYTES: u64 = 10_000_000;
pub const MAX_DISPUTE_EVIDENCE_BYTES: u64 = 5_242_880;
pub const MAX_BUNDLE_OR_3D_BYTES: u64 = 50_000_000;
pub const MAX_CACHEABLE_VIDEO_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_BACKUP_ARCHIVE_BYTES: u64 = 500_000_000;
pub const MAX_INLINE_UPLOAD_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_INLINE_BATCH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FilePurpose {
    ProductMedia,
    StorefrontBundle,
    DisputeEvidence,
    MerchantKyc,
    BackupArchive,
    InvoiceDocument,
    MailboxAttachment,
}

impl FilePurpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProductMedia => "PRODUCT_MEDIA",
            Self::StorefrontBundle => "STOREFRONT_BUNDLE",
            Self::DisputeEvidence => "DISPUTE_EVIDENCE",
            Self::MerchantKyc => "MERCHANT_KYC",
            Self::BackupArchive => "BACKUP_ARCHIVE",
            Self::InvoiceDocument => "INVOICE_DOCUMENT",
            Self::MailboxAttachment => "MAILBOX_ATTACHMENT",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PRODUCT_MEDIA" => Ok(Self::ProductMedia),
            "STOREFRONT_BUNDLE" => Ok(Self::StorefrontBundle),
            "DISPUTE_EVIDENCE" => Ok(Self::DisputeEvidence),
            "MERCHANT_KYC" => Ok(Self::MerchantKyc),
            "BACKUP_ARCHIVE" => Ok(Self::BackupArchive),
            "INVOICE_DOCUMENT" => Ok(Self::InvoiceDocument),
            "MAILBOX_ATTACHMENT" => Ok(Self::MailboxAttachment),
            other => Err(EngineError::Validation {
                code: "INVALID_FILE_PURPOSE",
                message: format!("Unknown file purpose '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileAccess {
    Public,
    Private,
}

impl FileAccess {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "public" => Ok(Self::Public),
            "private" => Ok(Self::Private),
            other => Err(EngineError::Validation {
                code: "INVALID_FILE_ACCESS",
                message: format!("File access must be 'public' or 'private', got '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileStatus {
    PendingUpload,
    Ready,
    Deleted,
}

impl FileStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingUpload => "PENDING_UPLOAD",
            Self::Ready => "READY",
            Self::Deleted => "DELETED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING_UPLOAD" | "PENDING" => Ok(Self::PendingUpload),
            "READY" => Ok(Self::Ready),
            "DELETED" => Ok(Self::Deleted),
            other => Err(EngineError::Validation {
                code: "INVALID_FILE_STATUS",
                message: format!("Unknown file status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UploadContentEncoding {
    RawBytes,
    Base64,
    Utf8Text,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRecordDto {
    pub id: FileId,
    pub shop_id: ShopId,
    pub object_key: String,
    pub file_name: String,
    pub mime_type: String,
    pub purpose: FilePurpose,
    pub access: FileAccess,
    pub status: FileStatus,
    pub available: bool,
    pub size_bytes: i64,
    pub sha256_hex: String,
    pub url: String,
    pub seo_slug: Option<String>,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub duration_secs: Option<u32>,
    pub provider_id: String,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileStorageQuotaPolicy {
    pub total_storage_cap_bytes: i64,
    pub max_single_video_bytes: Option<u64>,
    pub allow_3d_spline_hls: bool,
}

impl Default for FileStorageQuotaPolicy {
    fn default() -> Self {
        Self {
            total_storage_cap_bytes: 10 * 1024 * 1024 * 1024, // 10 GiB default cap
            max_single_video_bytes: Some(MAX_CACHEABLE_VIDEO_BYTES),
            allow_3d_spline_hls: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresignUploadInput {
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub purpose: FilePurpose,
    pub access: Option<FileAccess>,
    pub seo_title: Option<String>,
    pub bundle_id: Option<MediaBundleId>,
    pub expires_secs: Option<u64>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresignedUploadDto {
    pub file_id: FileId,
    pub method: String,
    pub url: String,
    pub bucket: String,
    pub object_key: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub expires_secs: u64,
    pub public_url: String,
    pub status: FileStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectFileUploadInput {
    pub file_name: String,
    pub declared_mime: Option<String>,
    pub purpose: FilePurpose,
    pub access: Option<FileAccess>,
    pub seo_title: Option<String>,
    pub encoding: UploadContentEncoding,
    pub bytes: Vec<u8>,
    pub convert_photo_preset: Option<GooglePhotoOptimizeSpec>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfirmUploadInput {
    pub file_id: FileId,
    pub expected_version: Option<i64>,
    pub actual_size_bytes: Option<u64>,
    pub sha256_hex: Option<String>,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub duration_secs: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub ids: Vec<FileId>,
    pub purpose: Option<FilePurpose>,
    pub access: Option<FileAccess>,
    pub status: Option<FileStatus>,
    pub with_deleted: bool,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoogleImageFormat {
    Webp,
    Avif,
}

impl GoogleImageFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Webp => "webp",
            Self::Avif => "avif",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Webp => "image/webp",
            Self::Avif => "image/avif",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GoogleImagePreset {
    HeroBanner1920,
    ProductGallery1600,
    SquareMerchant1200,
    Thumbnail800,
    OriginalDimensions,
}

impl GoogleImagePreset {
    pub const fn max_dimension_px(self) -> Option<u32> {
        match self {
            Self::HeroBanner1920 => Some(1920),
            Self::ProductGallery1600 => Some(1600),
            Self::SquareMerchant1200 => Some(1200),
            Self::Thumbnail800 => Some(800),
            Self::OriginalDimensions => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GooglePhotoOptimizeSpec {
    pub target_format: GoogleImageFormat,
    pub preset: GoogleImagePreset,
    #[serde(default = "default_avif_quality")]
    pub avif_quality: u8,
}

const fn default_avif_quality() -> u8 {
    78
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoConversionOutcome {
    pub file_name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub sha256_hex: String,
    pub width_px: u32,
    pub height_px: u32,
    pub original_bytes: usize,
    pub converted_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GoogleVideoTarget {
    WebmVp9,
    Mp4H264FastStart,
    PosterWebp,
}

impl GoogleVideoTarget {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::WebmVp9 => "webm",
            Self::Mp4H264FastStart => "mp4",
            Self::PosterWebp => "webp",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::WebmVp9 => "video/webm",
            Self::Mp4H264FastStart => "video/mp4",
            Self::PosterWebp => "image/webp",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoTranscodePlan {
    pub input_path: String,
    pub output_path: String,
    pub target: GoogleVideoTarget,
    pub max_width_px: u32,
    pub crf: u8,
    pub args: Vec<String>,
}
