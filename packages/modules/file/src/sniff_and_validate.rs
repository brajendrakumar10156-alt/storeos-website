//! Magic-byte MIME verification (`infer`), fail-closed extension/purpose allowlists,
//! SVG XSS neutralization, Google SEO slug generation, and tenant path jail helpers.

use crate::models::{
    FileAccess, FilePurpose, MAX_BACKUP_ARCHIVE_BYTES, MAX_BUNDLE_OR_3D_BYTES,
    MAX_CACHEABLE_VIDEO_BYTES, MAX_DISPUTE_EVIDENCE_BYTES, MAX_IMAGE_BYTES,
};
use storeos_kernel::types::{EngineError, FileId, ShopId, UlidId};
use storeos_mod_common::{sanitize_and_namespace_svg, sanitize_b2_object_key};

#[derive(Clone, Copy, Debug)]
struct MediaSpec {
    ext: &'static str,
    mime: &'static str,
    max_bytes: u64,
    requires_binary_magic: bool,
    is_video_or_stream: bool,
    is_3d_or_hls: bool,
}

const PRODUCT_MEDIA_SPECS: &[MediaSpec] = &[
    MediaSpec { ext: "webp", mime: "image/webp", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "avif", mime: "image/avif", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "png", mime: "image/png", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "jpg", mime: "image/jpeg", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "jpeg", mime: "image/jpeg", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "gif", mime: "image/gif", max_bytes: MAX_IMAGE_BYTES, requires_binary_magic: true, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "svg", mime: "image/svg+xml", max_bytes: 2_000_000, requires_binary_magic: false, is_video_or_stream: false, is_3d_or_hls: false },
    MediaSpec { ext: "glb", mime: "model/gltf-binary", max_bytes: MAX_BUNDLE_OR_3D_BYTES, requires_binary_magic: false, is_video_or_stream: false, is_3d_or_hls: true },
    MediaSpec { ext: "splinecode", mime: "application/octet-stream", max_bytes: MAX_BUNDLE_OR_3D_BYTES, requires_binary_magic: false, is_video_or_stream: false, is_3d_or_hls: true },
    MediaSpec { ext: "mp4", mime: "video/mp4", max_bytes: MAX_CACHEABLE_VIDEO_BYTES, requires_binary_magic: true, is_video_or_stream: true, is_3d_or_hls: false },
    MediaSpec { ext: "webm", mime: "video/webm", max_bytes: MAX_CACHEABLE_VIDEO_BYTES, requires_binary_magic: true, is_video_or_stream: true, is_3d_or_hls: false },
    MediaSpec { ext: "m3u8", mime: "application/vnd.apple.mpegurl", max_bytes: MAX_CACHEABLE_VIDEO_BYTES, requires_binary_magic: false, is_video_or_stream: true, is_3d_or_hls: true },
    MediaSpec { ext: "ts", mime: "video/mp2t", max_bytes: MAX_CACHEABLE_VIDEO_BYTES, requires_binary_magic: false, is_video_or_stream: true, is_3d_or_hls: true },
    MediaSpec { ext: "m4s", mime: "video/iso.segment", max_bytes: MAX_CACHEABLE_VIDEO_BYTES, requires_binary_magic: false, is_video_or_stream: true, is_3d_or_hls: true },
];

const BUNDLE_SPECS: &[(&str, &str)] = &[
    ("html", "text/html; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("js", "application/javascript; charset=utf-8"),
    ("mjs", "application/javascript; charset=utf-8"),
    ("json", "application/json; charset=utf-8"),
    ("webmanifest", "application/manifest+json; charset=utf-8"),
    ("svg", "image/svg+xml; charset=utf-8"),
    ("xml", "application/xml; charset=utf-8"),
    ("txt", "text/plain; charset=utf-8"),
    ("map", "application/json; charset=utf-8"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("ico", "image/x-icon"),
    ("woff2", "font/woff2"),
    ("wasm", "application/wasm"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedUploadDescriptor {
    pub normalized_file_name: String,
    pub canonical_mime: String,
    pub sanitized_bytes: Vec<u8>,
}

pub fn normalize_leaf_path(raw: &str) -> Result<String, EngineError> {
    let clean = raw.trim().replace('\\', "/");
    if clean.is_empty()
        || clean.len() > 160
        || clean.starts_with('/')
        || clean.ends_with('/')
        || clean.contains("..")
        || clean.contains("//")
        || clean
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/')))
    {
        return Err(EngineError::Validation {
            code: "INVALID_FILE_NAME",
            message: "File path contains unsupported characters or path traversal".to_string(),
        });
    }
    Ok(clean)
}

pub fn extract_lower_extension(file_name: &str) -> &str {
    file_name.trim().rsplit('.').next().unwrap_or("")
}

/// Validates presign metadata before generating a direct B2/S3 `PUT` URL.
pub fn validate_presign_descriptor(
    file_name: &str,
    declared_mime: &str,
    size_bytes: u64,
    purpose: FilePurpose,
    max_video_cap: Option<u64>,
    allow_3d_spline_hls: bool,
) -> Result<(String, &'static str), EngineError> {
    let clean_rel = normalize_leaf_path(file_name)?;
    let ext = extract_lower_extension(&clean_rel).to_ascii_lowercase();
    let mime = declared_mime.trim().to_ascii_lowercase();

    match purpose {
        FilePurpose::ProductMedia => {
            let spec = PRODUCT_MEDIA_SPECS
                .iter()
                .find(|s| s.ext == ext)
                .ok_or_else(|| EngineError::Validation {
                    code: "UNSUPPORTED_MEDIA_TYPE",
                    message: format!("Extension '.{ext}' is not allowed for product media"),
                })?;
            if spec.is_3d_or_hls && !allow_3d_spline_hls {
                return Err(EngineError::Forbidden {
                    resource: "3d_spline_hls_media".to_string(),
                    operation: "upgrade_plan_for_3d_or_hls_upload".to_string(),
                });
            }
            let mime_ok = mime == spec.mime
                || (spec.ext == "m3u8" && mime == "application/x-mpegurl")
                || (spec.ext == "jpg" && mime == "image/jpg");
            if !mime_ok {
                return Err(EngineError::Validation {
                    code: "MIME_EXTENSION_MISMATCH",
                    message: format!("MIME '{declared_mime}' does not match extension '.{ext}'"),
                });
            }
            let max_cap = if spec.is_video_or_stream {
                max_video_cap.map(|c| c.min(spec.max_bytes)).unwrap_or(spec.max_bytes)
            } else {
                spec.max_bytes
            };
            enforce_size_bounds(size_bytes, max_cap, spec.mime)?;
            Ok((clean_rel, spec.mime))
        }
        FilePurpose::DisputeEvidence | FilePurpose::MerchantKyc | FilePurpose::InvoiceDocument => {
            let canonical = match (ext.as_str(), mime.as_str()) {
                ("pdf", "application/pdf") => "application/pdf",
                ("png", "image/png") => "image/png",
                ("jpg" | "jpeg", "image/jpeg" | "image/jpg") => "image/jpeg",
                ("webp", "image/webp") => "image/webp",
                _ => {
                    return Err(EngineError::Validation {
                        code: "UNSUPPORTED_DOCUMENT_TYPE",
                        message: "Private documents/evidence allow only .pdf, .png, .jpg, or .webp".to_string(),
                    });
                }
            };
            enforce_size_bounds(size_bytes, MAX_DISPUTE_EVIDENCE_BYTES, canonical)?;
            Ok((clean_rel, canonical))
        }
        FilePurpose::MailboxAttachment => {
            let canonical = match (ext.as_str(), mime.as_str()) {
                ("pdf", "application/pdf") => "application/pdf",
                ("png", "image/png") => "image/png",
                ("jpg" | "jpeg", "image/jpeg" | "image/jpg") => "image/jpeg",
                ("webp", "image/webp") => "image/webp",
                ("txt", "text/plain") => "text/plain",
                ("eml", "message/rfc822") => "message/rfc822",
                ("lz4", "application/x-lz4" | "application/octet-stream") => "application/x-lz4",
                _ => {
                    return Err(EngineError::Validation {
                        code: "UNSUPPORTED_MAILBOX_ATTACHMENT",
                        message: "Mailbox attachments allow only .pdf, .png, .jpg, .webp, .txt, .eml, or .lz4".to_string(),
                    });
                }
            };
            enforce_size_bounds(size_bytes, MAX_DISPUTE_EVIDENCE_BYTES, canonical)?;
            Ok((clean_rel, canonical))
        }
        FilePurpose::StorefrontBundle => {
            let canonical = BUNDLE_SPECS
                .iter()
                .find(|(e, _)| *e == ext)
                .map(|(_, m)| *m)
                .ok_or_else(|| EngineError::Validation {
                    code: "UNSUPPORTED_BUNDLE_EXT",
                    message: format!("Extension '.{ext}' is not allowed in storefront bundles"),
                })?;
            enforce_size_bounds(size_bytes, MAX_BUNDLE_OR_3D_BYTES, canonical)?;
            Ok((clean_rel, canonical))
        }
        FilePurpose::BackupArchive => {
            let canonical = validate_backup_extension_and_mime(&clean_rel, declared_mime)?;
            enforce_size_bounds(size_bytes, MAX_BACKUP_ARCHIVE_BYTES, canonical)?;
            Ok((clean_rel, canonical))
        }
    }
}

/// Verifies ACTUAL binary magic bytes (`infer`) against declared extension/MIME, blocks polyglots
/// or executables, and sanitizes SVG XML before storing.
pub fn verify_and_sanitize_upload_bytes(
    file_name: &str,
    declared_mime: Option<&str>,
    raw_bytes: &[u8],
    purpose: FilePurpose,
    max_video_cap: Option<u64>,
    allow_3d_spline_hls: bool,
) -> Result<VerifiedUploadDescriptor, EngineError> {
    if raw_bytes.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_FILE_UPLOAD",
            message: "Uploaded file payload cannot be empty".to_string(),
        });
    }
    let clean_rel = normalize_leaf_path(file_name)?;
    let ext = extract_lower_extension(&clean_rel).to_ascii_lowercase();
    let declared_clean = declared_mime.unwrap_or("").trim().to_ascii_lowercase();

    // Detect binary signature & executable prefixes upfront; block executables universally.
    reject_dangerous_executable_bytes(raw_bytes)?;
    let detected = infer::get(raw_bytes);

    if ext == "svg" && matches!(purpose, FilePurpose::ProductMedia | FilePurpose::StorefrontBundle) {
        let raw_svg = std::str::from_utf8(raw_bytes).map_err(|_| EngineError::Validation {
            code: "INVALID_SVG_UTF8",
            message: "SVG payload must be valid UTF-8 XML".to_string(),
        })?;
        let sanitized = sanitize_and_namespace_svg(raw_svg)?;
        return Ok(VerifiedUploadDescriptor {
            normalized_file_name: clean_rel,
            canonical_mime: "image/svg+xml".to_string(),
            sanitized_bytes: sanitized.svg.into_bytes(),
        });
    }

    let expected_mime = match declared_clean.as_str() {
        "" => infer_default_mime_for_ext(&ext, purpose)?,
        _ => declared_clean.as_str(),
    };
    let (norm_name, canonical) = validate_presign_descriptor(
        &clean_rel,
        expected_mime,
        u64::try_from(raw_bytes.len()).map_err(|_| EngineError::MathOverflow)?,
        purpose,
        max_video_cap,
        allow_3d_spline_hls,
    )?;

    let requires_magic = PRODUCT_MEDIA_SPECS
        .iter()
        .find(|s| s.ext == ext)
        .map(|s| s.requires_binary_magic)
        .unwrap_or(matches!(
            ext.as_str(),
            "pdf" | "png" | "jpg" | "jpeg" | "webp" | "avif" | "gif" | "wasm"
        ));

    if requires_magic {
        verify_magic_matches_expected(&ext, canonical, raw_bytes, detected)?;
    }

    Ok(VerifiedUploadDescriptor {
        normalized_file_name: norm_name,
        canonical_mime: canonical.to_string(),
        sanitized_bytes: raw_bytes.to_vec(),
    })
}

pub fn reject_dangerous_executable_bytes(bytes: &[u8]) -> Result<(), EngineError> {
    if let Some(kind) = infer::get(bytes) {
        let m = kind.mime_type();
        if matches!(
            m,
            "application/x-executable"
                | "application/x-msdownload"
                | "application/vnd.microsoft.portable-executable"
                | "application/x-dosexec"
                | "application/x-elf"
                | "application/x-mach-binary"
                | "application/x-sharedlib"
                | "application/x-sh"
        ) {
            return Err(EngineError::Validation {
                code: "EXECUTABLE_UPLOAD_FORBIDDEN",
                message: "Executable binary payloads are strictly forbidden".to_string(),
            });
        }
    }
    let dangerous_prefix = bytes.starts_with(b"MZ")
        || bytes.starts_with(b"\x7fELF")
        || bytes.starts_with(b"\xCA\xFE\xBA\xBE")
        || bytes.starts_with(b"\xFE\xED\xFA\xCE")
        || bytes.starts_with(b"\xFE\xED\xFA\xCF")
        || bytes.starts_with(b"\xCE\xFA\xED\xFE")
        || bytes.starts_with(b"\xCF\xFA\xED\xFE")
        || bytes.starts_with(b"#!")
        || bytes.starts_with(b"<?php");
    if dangerous_prefix {
        return Err(EngineError::Validation {
            code: "EXECUTABLE_UPLOAD_FORBIDDEN",
            message: "Executable or script signature prefix is strictly forbidden".to_string(),
        });
    }
    Ok(())
}

fn verify_magic_matches_expected(
    ext: &str,
    canonical_mime: &str,
    raw_bytes: &[u8],
    detected: Option<infer::Type>,
) -> Result<(), EngineError> {
    if ext == "avif" && is_iso_bmff_avif(raw_bytes) {
        return Ok(());
    }
    let Some(kind) = detected else {
        return Err(EngineError::Validation {
            code: "SPOOFED_OR_UNKNOWN_MAGIC_BYTES",
            message: format!("File bytes do not contain a valid '{ext}' binary header"),
        });
    };
    let actual_mime = kind.mime_type();
    if actual_mime == canonical_mime {
        Ok(())
    } else {
        Err(EngineError::Validation {
            code: "MIME_MAGIC_MISMATCH",
            message: format!(
                "Uploaded bytes match '{actual_mime}' instead of declared '{canonical_mime}'"
            ),
        })
    }
}

fn is_iso_bmff_avif(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && bytes.get(4..8) == Some(b"ftyp")
        && matches!(bytes.get(8..12), Some(b"avif") | Some(b"avis"))
}

fn infer_default_mime_for_ext(ext: &str, purpose: FilePurpose) -> Result<&'static str, EngineError> {
    if purpose == FilePurpose::StorefrontBundle {
        return BUNDLE_SPECS
            .iter()
            .find(|(e, _)| *e == ext)
            .map(|(_, m)| *m)
            .ok_or_else(|| EngineError::Validation {
                code: "UNSUPPORTED_BUNDLE_EXT",
                message: format!("Extension '.{ext}' is not supported"),
            });
    }
    if purpose == FilePurpose::BackupArchive {
        return Ok("application/octet-stream");
    }
    if purpose == FilePurpose::MailboxAttachment {
        match ext {
            "txt" => return Ok("text/plain"),
            "eml" => return Ok("message/rfc822"),
            "lz4" => return Ok("application/x-lz4"),
            _ => {}
        }
    }
    if let Some(spec) = PRODUCT_MEDIA_SPECS.iter().find(|s| s.ext == ext) {
        return Ok(spec.mime);
    }
    if ext == "pdf" {
        return Ok("application/pdf");
    }
    Err(EngineError::Validation {
        code: "UNSUPPORTED_MEDIA_TYPE",
        message: format!("Unsupported extension '.{ext}'"),
    })
}

pub fn build_google_seo_media_path(
    normalized_rel: &str,
    seo_title: &str,
) -> Result<String, EngineError> {
    let clean_rel = normalize_leaf_path(normalized_rel)?;
    let ext = extract_lower_extension(&clean_rel).to_ascii_lowercase();
    let dir_prefix = clean_rel
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();

    let mut slug = String::with_capacity(seo_title.len());
    let mut prev_dash = true;
    for ch in seo_title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && slug.len() < 80 {
            slug.push('-');
            prev_dash = true;
        }
    }
    let clean_slug = slug.trim_matches('-');
    if clean_slug.is_empty() {
        return Ok(clean_rel);
    }
    sanitize_b2_object_key(&format!("{dir_prefix}{clean_slug}.{ext}"))
}

pub fn canonical_cdn_media_path(shop_id: &ShopId, object_key: &str) -> String {
    let prefix = format!("tenants/{}/media/", shop_id.as_str());
    let rel_path = object_key.strip_prefix(&prefix).unwrap_or(object_key);
    format!("/cdn/{}/{rel_path}", shop_id.as_str())
}

/// Returns a domain-free relative URL persisted in D1 so switching custom domains never breaks
/// existing catalog/order links: public product/bundle assets route through `/cdn/{shop_id}/...`
/// (Cloudflare Bandwidth Alliance unlimited zero-egress B2 proxy), while private files route
/// through authenticated short-lived SigV4 presigned downloads.
pub fn canonical_url_for_record(
    shop_id: &ShopId,
    purpose: FilePurpose,
    access: FileAccess,
    object_key: &str,
    file_id: &FileId,
) -> String {
    if access == FileAccess::Private {
        return format!("/api/v1/files/{file_id}/download");
    }
    match purpose {
        FilePurpose::ProductMedia => canonical_cdn_media_path(shop_id, object_key),
        FilePurpose::StorefrontBundle => {
            let prefix = format!("tenants/{}/bundles/", shop_id.as_str());
            let rel = object_key.strip_prefix(&prefix).unwrap_or(object_key);
            format!("/cdn/{}/bundles/{rel}", shop_id.as_str())
        }
        FilePurpose::DisputeEvidence
        | FilePurpose::MerchantKyc
        | FilePurpose::InvoiceDocument
        | FilePurpose::MailboxAttachment
        | FilePurpose::BackupArchive => format!("/api/v1/files/{file_id}/download"),
    }
}

pub fn validate_backup_extension_and_mime(
    file_name: &str,
    raw_mime: &str,
) -> Result<&'static str, EngineError> {
    let ext = extract_lower_extension(file_name).to_ascii_lowercase();
    let mime = raw_mime.trim().to_ascii_lowercase();
    if !matches!(ext.as_str(), "sqlite" | "sqlite3" | "db" | "lz4") {
        return Err(EngineError::Validation {
            code: "INVALID_BACKUP_EXTENSION",
            message: "Platform backup must use .sqlite, .sqlite3, .db, or .lz4".to_string(),
        });
    }
    match mime.as_str() {
        "application/x-sqlite3" => Ok("application/x-sqlite3"),
        "application/vnd.sqlite3" => Ok("application/vnd.sqlite3"),
        "application/octet-stream" => Ok("application/octet-stream"),
        _ => Err(EngineError::Validation {
            code: "INVALID_BACKUP_MIME",
            message: "Invalid MIME type for backup archive".to_string(),
        }),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CdnRequestTarget<'a> {
    ShopScoped { shop_id: UlidId, rel_path: &'a str },
    LibScoped { rel_path: &'a str },
    HostScoped { rel_path: &'a str },
}

pub fn parse_cdn_request_path(path: &str) -> Option<CdnRequestTarget<'_>> {
    let rest = path.strip_prefix("/cdn/")?;
    let (seg, tail) = rest.split_once('/')?;
    let clean_tail = tail.trim();
    if clean_tail.is_empty()
        || clean_tail.starts_with('/')
        || clean_tail.starts_with('.')
        || clean_tail.contains("..")
        || clean_tail.contains("//")
        || clean_tail.contains('\\')
        || clean_tail.contains(';')
        || clean_tail.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return None;
    }
    let lower_tail = clean_tail.to_ascii_lowercase();
    if lower_tail.contains("%00")
        || lower_tail.contains("%25")
        || lower_tail.contains("%2e")
        || lower_tail.contains("%2f")
        || lower_tail.contains("%5c")
    {
        return None;
    }
    if seg == "media" {
        return Some(CdnRequestTarget::HostScoped { rel_path: clean_tail });
    }
    if seg == "lib" {
        return Some(CdnRequestTarget::LibScoped { rel_path: clean_tail });
    }
    let shop_id = UlidId::parse(seg).ok()?;
    Some(CdnRequestTarget::ShopScoped {
        shop_id,
        rel_path: clean_tail,
    })
}

fn enforce_size_bounds(
    size_bytes: u64,
    max_bytes: u64,
    mime: &str,
) -> Result<(), EngineError> {
    if size_bytes == 0 || size_bytes > max_bytes {
        return Err(EngineError::Validation {
            code: "INVALID_FILE_SIZE",
            message: format!("Size for '{mime}' must be in 1..={max_bytes} bytes"),
        });
    }
    Ok(())
}
