//! Pure-Rust Google Photo Converter (`WebP` on all targets + optional `AVIF` when `avif` feature
//! is enabled): verifies real magic bytes, guards pixel bombs, strips all EXIF/GPS tags, resizes
//! cleanly (`Lanczos3`), and emits verified Google-ready assets with SHA-256 digests.

use crate::models::{GoogleImageFormat, GoogleImagePreset, PhotoConversionOutcome};
#[cfg(feature = "media-codecs")]
use crate::sniff_and_validate::normalize_leaf_path;
#[cfg(feature = "media-codecs")]
use image::imageops::FilterType;
#[cfg(feature = "media-codecs")]
use image::ImageFormat;
#[cfg(feature = "media-codecs")]
use std::io::Cursor;
#[cfg(feature = "media-codecs")]
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::EngineError;

#[cfg(feature = "media-codecs")]
const MAX_PIXEL_DIMENSION: u32 = 8_000;
#[cfg(feature = "media-codecs")]
const MAX_TOTAL_PIXELS: u64 = 16_000_000;

/// Converts ANY supported raster photo (`PNG`, `JPEG`, `GIF`, `WebP`, `BMP`, `ICO`, `TGA`, `PNM`,
/// `HDR`, `DDS`, `Farbfeld`, etc.) to a Google-optimized target format (`WebP` / `AVIF`),
/// automatically stripping camera EXIF/GPS metadata and enforcing anti-OOM dimension bounds.
#[cfg(feature = "media-codecs")]
pub fn convert_photo_for_google(
    raw_bytes: &[u8],
    file_name: &str,
    target_format: GoogleImageFormat,
    preset: GoogleImagePreset,
    avif_quality: u8,
) -> Result<PhotoConversionOutcome, EngineError> {
    if raw_bytes.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_IMAGE_INPUT",
            message: "Image payload cannot be empty".to_string(),
        });
    }
    let clean_name = normalize_leaf_path(file_name)?;
    let original_bytes = raw_bytes.len();

    // Fail-closed dual magic inspection (`infer` + `image::guess_format` + safe ext fallback for
    // headerless pure-Rust raster formats like TGA) before allocating full pixel buffers.
    let img_format = detect_supported_raster_format(raw_bytes, &clean_name)?;

    let reader = image::ImageReader::with_format(Cursor::new(raw_bytes), img_format);
    let (dims_w, dims_h) = reader
        .into_dimensions()
        .map_err(|e| EngineError::Validation {
            code: "CORRUPT_IMAGE_HEADER",
            message: format!("Failed to inspect image header: {e}"),
        })?;
    if dims_w == 0
        || dims_h == 0
        || dims_w > MAX_PIXEL_DIMENSION
        || dims_h > MAX_PIXEL_DIMENSION
        || u64::from(dims_w).saturating_mul(u64::from(dims_h)) > MAX_TOTAL_PIXELS
    {
        return Err(EngineError::Validation {
            code: "IMAGE_DIMENSIONS_EXCEEDED",
            message: format!(
                "Image dimensions {dims_w}x{dims_h} exceed safe edge limits (max {MAX_PIXEL_DIMENSION}px)"
            ),
        });
    }

    let decoded = image::load_from_memory_with_format(raw_bytes, img_format)
        .map_err(|e| EngineError::Validation {
            code: "CORRUPT_IMAGE_DATA",
            message: format!("Failed to decode image pixels: {e}"),
        })?;

    let resized = match preset.max_dimension_px() {
        Some(max_px) if decoded.width() > max_px || decoded.height() > max_px => {
            decoded.resize(max_px, max_px, FilterType::Lanczos3)
        }
        _ => decoded,
    };
    let width_px = resized.width();
    let height_px = resized.height();

    // Encoding through clean RGBA/RGB buffers drops all EXIF/XMP/GPS tags automatically.
    let encoded_bytes = match target_format {
        GoogleImageFormat::Webp => encode_pure_rust_webp(&resized)?,
        GoogleImageFormat::Avif => encode_pure_rust_avif(&resized, avif_quality)?,
    };

    let out_name = replace_extension(&clean_name, target_format.extension());
    let sha256_hex = sha256_hex(&encoded_bytes);
    let converted_bytes = encoded_bytes.len();

    Ok(PhotoConversionOutcome {
        file_name: out_name,
        mime_type: target_format.mime_type().to_string(),
        bytes: encoded_bytes,
        sha256_hex,
        width_px,
        height_px,
        original_bytes,
        converted_bytes,
    })
}

#[cfg(feature = "media-codecs")]
fn detect_supported_raster_format(
    raw_bytes: &[u8],
    clean_name: &str,
) -> Result<ImageFormat, EngineError> {
    if let Some(kind) = infer::get(raw_bytes) {
        let src_mime = kind.mime_type();
        // Reject disguised executables or non-image streams immediately.
        if !src_mime.starts_with("image/") {
            return Err(EngineError::Validation {
                code: "UNSUPPORTED_RASTER_INPUT",
                message: format!(
                    "Magic bytes match '{src_mime}', which is not a raster image format"
                ),
            });
        }
        if let Ok(fmt) = image_format_from_mime(src_mime) {
            return Ok(fmt);
        }
    }
    if let Ok(guessed) = image::guess_format(raw_bytes)
        && is_enabled_pure_rust_format(guessed)
    {
        return Ok(guessed);
    }
    // TGA/HDR/PNM sometimes lack fixed initial headers; allow explicitly matched pure-Rust ext
    // only when infer did NOT match any dangerous non-image binary type.
    if let Some(ext) = clean_name.rsplit('.').next()
        && let Some(by_ext) = ImageFormat::from_extension(ext)
        && is_enabled_pure_rust_format(by_ext)
    {
        return Ok(by_ext);
    }
    Err(EngineError::Validation {
        code: "UNKNOWN_IMAGE_FORMAT",
        message: "Input bytes do not match a pure-Rust decodable raster image (use mini-ffmpeg CLI for HEIC/RAW/TIFF/EXR)".to_string(),
    })
}

#[cfg(feature = "media-codecs")]
const fn is_enabled_pure_rust_format(fmt: ImageFormat) -> bool {
    matches!(
        fmt,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::WebP
            | ImageFormat::Bmp
            | ImageFormat::Ico
            | ImageFormat::Tga
            | ImageFormat::Pnm
            | ImageFormat::Hdr
            | ImageFormat::Dds
            | ImageFormat::Farbfeld
    )
}

#[cfg(feature = "media-codecs")]
fn image_format_from_mime(mime: &str) -> Result<ImageFormat, EngineError> {
    match mime {
        "image/png" => Ok(ImageFormat::Png),
        "image/jpeg" => Ok(ImageFormat::Jpeg),
        "image/gif" => Ok(ImageFormat::Gif),
        "image/webp" => Ok(ImageFormat::WebP),
        "image/bmp" | "image/x-ms-bmp" => Ok(ImageFormat::Bmp),
        "image/x-icon" | "image/vnd.microsoft.icon" => Ok(ImageFormat::Ico),
        _ => Err(EngineError::Validation {
            code: "UNSUPPORTED_RASTER_INPUT",
            message: format!("Unsupported input MIME '{mime}' in pure-Rust decoder"),
        }),
    }
}

#[cfg(feature = "media-codecs")]
fn encode_pure_rust_webp(img: &image::DynamicImage) -> Result<Vec<u8>, EngineError> {
    let mut out = Vec::new();
    let rgba = img.to_rgba8();
    let encoder = image_webp::WebPEncoder::new(&mut out);
    encoder
        .encode(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image_webp::ColorType::Rgba8,
        )
        .map_err(|e| EngineError::Permanent(format!("WebP encoding failed: {e}")))?;
    Ok(out)
}

#[cfg(all(feature = "media-codecs", feature = "avif"))]
fn encode_pure_rust_avif(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, EngineError> {
    use rgb::FromSlice;
    let rgba = img.to_rgba8();
    let width = usize::try_from(rgba.width()).map_err(|_| EngineError::MathOverflow)?;
    let height = usize::try_from(rgba.height()).map_err(|_| EngineError::MathOverflow)?;
    let pixels = rgba.as_raw().as_rgba();
    let res = ravif::Encoder::new()
        .with_quality(f32::from(quality.clamp(10, 100)))
        .with_speed(6)
        .encode_rgba(ravif::Img::new(pixels, width, height))
        .map_err(|e| EngineError::Permanent(format!("AVIF encoding failed: {e}")))?;
    Ok(res.avif_file)
}

#[cfg(all(feature = "media-codecs", not(feature = "avif")))]
fn encode_pure_rust_avif(_img: &image::DynamicImage, _quality: u8) -> Result<Vec<u8>, EngineError> {
    Err(EngineError::Validation {
        code: "AVIF_FEATURE_DISABLED",
        message: "Pure-Rust AVIF encoding requires crate feature 'avif' or native CLI 'ffmpeg' preset".to_string(),
    })
}

#[cfg(not(feature = "media-codecs"))]
pub fn convert_photo_for_google(
    _raw_bytes: &[u8],
    _file_name: &str,
    _target_format: GoogleImageFormat,
    _preset: GoogleImagePreset,
    _avif_quality: u8,
) -> Result<PhotoConversionOutcome, EngineError> {
    Err(EngineError::Validation {
        code: "EXPORT_OFFLOADED_USE_HEAVY_RUNNER",
        message: "Raster image conversion moved to Shopkeeper/Buyer WebGPU Canvas or HeavyJobRunner on slim Free-Tier builds".to_string(),
    })
}

#[cfg(feature = "media-codecs")]
fn replace_extension(clean_path: &str, new_ext: &str) -> String {
    match clean_path.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.{new_ext}"),
        None => format!("{clean_path}.{new_ext}"),
    }
}
