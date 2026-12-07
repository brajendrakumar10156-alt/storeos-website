//! Safe Google Video & Batch Media `ffmpeg` Argument Builder (WASM-safe planner + native runner):
//! builds injection-proof `argv` arrays (`WebM VP9 + Opus`, `MP4 H.264 + AAC -movflags +faststart`,
//! and `WebP` poster frames) with zero shell interpolation.

use crate::models::{GoogleVideoTarget, VideoTranscodePlan};
use storeos_kernel::types::EngineError;

/// Constructs a hardened `ffmpeg` argv plan (no shell commands) for Google-friendly video & poster output.
pub fn build_google_ffmpeg_plan(
    input_path: &str,
    output_path: &str,
    target: GoogleVideoTarget,
    max_width_px: u32,
    crf_override: Option<u8>,
) -> Result<VideoTranscodePlan, EngineError> {
    let clean_in = sanitize_cli_media_path(input_path, "INVALID_INPUT_MEDIA_PATH")?;
    let clean_out = sanitize_cli_media_path(output_path, "INVALID_OUTPUT_MEDIA_PATH")?;
    let bounded_w = max_width_px.clamp(320, 3_840);
    let scale_expr = format!("scale='min({bounded_w},iw)':-2");

    let (crf, args) = match target {
        GoogleVideoTarget::WebmVp9 => {
            let crf = crf_override.unwrap_or(32).clamp(15, 45);
            (
                crf,
                vec![
                    "-y".to_string(),
                    "-i".to_string(),
                    clean_in.clone(),
                    "-vf".to_string(),
                    scale_expr,
                    "-c:v".to_string(),
                    "libvpx-vp9".to_string(),
                    "-crf".to_string(),
                    crf.to_string(),
                    "-b:v".to_string(),
                    "0".to_string(),
                    "-row-mt".to_string(),
                    "1".to_string(),
                    "-pix_fmt".to_string(),
                    "yuv420p".to_string(),
                    "-c:a".to_string(),
                    "libopus".to_string(),
                    "-b:a".to_string(),
                    "128k".to_string(),
                    clean_out.clone(),
                ],
            )
        }
        GoogleVideoTarget::Mp4H264FastStart => {
            let crf = crf_override.unwrap_or(23).clamp(16, 35);
            (
                crf,
                vec![
                    "-y".to_string(),
                    "-i".to_string(),
                    clean_in.clone(),
                    "-vf".to_string(),
                    scale_expr,
                    "-c:v".to_string(),
                    "libx264".to_string(),
                    "-profile:v".to_string(),
                    "high".to_string(),
                    "-level".to_string(),
                    "4.1".to_string(),
                    "-crf".to_string(),
                    crf.to_string(),
                    "-preset".to_string(),
                    "medium".to_string(),
                    "-pix_fmt".to_string(),
                    "yuv420p".to_string(),
                    "-c:a".to_string(),
                    "aac".to_string(),
                    "-b:a".to_string(),
                    "128k".to_string(),
                    "-movflags".to_string(),
                    "+faststart".to_string(),
                    clean_out.clone(),
                ],
            )
        }
        GoogleVideoTarget::PosterWebp => {
            let quality = crf_override.unwrap_or(82).clamp(20, 100);
            (
                quality,
                vec![
                    "-y".to_string(),
                    "-ss".to_string(),
                    "00:00:00".to_string(),
                    "-i".to_string(),
                    clean_in.clone(),
                    "-frames:v".to_string(),
                    "1".to_string(),
                    "-vf".to_string(),
                    scale_expr,
                    "-c:v".to_string(),
                    "libwebp".to_string(),
                    "-quality".to_string(),
                    quality.to_string(),
                    "-update".to_string(),
                    "1".to_string(),
                    clean_out.clone(),
                ],
            )
        }
    };

    Ok(VideoTranscodePlan {
        input_path: clean_in,
        output_path: clean_out,
        target,
        max_width_px: bounded_w,
        crf,
        args,
    })
}

/// Builds an `ffmpeg` argv plan for lossy Google `WebP` (`-c:v libwebp -quality 82`) or `AVIF` (`libsvtav1` / `libaom-av1`) photo batch runs.
pub fn build_google_photo_ffmpeg_args(
    input_path: &str,
    output_path: &str,
    is_avif: bool,
    max_width_px: u32,
    quality: u8,
) -> Result<Vec<String>, EngineError> {
    let clean_in = sanitize_cli_media_path(input_path, "INVALID_INPUT_MEDIA_PATH")?;
    let clean_out = sanitize_cli_media_path(output_path, "INVALID_OUTPUT_MEDIA_PATH")?;
    let bounded_w = max_width_px.clamp(64, 4_096);
    let q = quality.clamp(20, 100);

    let mut args = vec![
        "-y".to_string(),
        "-i".to_string(),
        clean_in,
        "-map_metadata".to_string(),
        "-1".to_string(), // explicitly strip EXIF/GPS metadata
        "-vf".to_string(),
        format!("scale='min({bounded_w},iw)':-2"),
    ];
    if is_avif {
        args.extend([
            "-c:v".to_string(),
            "libaom-av1".to_string(),
            "-still-picture".to_string(),
            "1".to_string(),
            "-crf".to_string(),
            (63_u8.saturating_sub(q / 2)).to_string(),
        ]);
    } else {
        args.extend([
            "-c:v".to_string(),
            "libwebp".to_string(),
            "-quality".to_string(),
            q.to_string(),
        ]);
    }
    args.push(clean_out);
    Ok(args)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
pub fn execute_ffmpeg_args(args: &[String]) -> Result<(), EngineError> {
    let output = std::process::Command::new("ffmpeg")
        .args(args)
        .output()
        .map_err(|e| EngineError::Transient(format!("Failed to invoke ffmpeg binary: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Permanent(format!(
            "ffmpeg exited with error: {}",
            stderr.chars().take(400).collect::<String>()
        )));
    }
    Ok(())
}

fn sanitize_cli_media_path(raw: &str, code: &'static str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r')
    {
        return Err(EngineError::Validation {
            code,
            message: "Media file path cannot be empty, start with '-', or contain control bytes"
                .to_string(),
        });
    }
    Ok(trimmed.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MiniFfmpegMediaKind {
    PureRustRasterPhoto,
    ExoticOrAnimatedPhoto,
    SvgVector,
    VideoStream,
}

/// Universal "mini-ffmpeg" classifier: inspects magic bytes (`infer`) FIRST (blocking disguised
/// executables) and falls back cleanly to extension matching so a human can drop ANY photo or video
/// format (`PNG/JPG/GIF/BMP/ICO/TGA/PNM/HDR/DDS/FF/HEIC/TIFF/AVIF/EXR/PSD/RAW/SVG` or
/// `MP4/MOV/MKV/AVI/FLV/WMV/TS/M4V/3GP/WebM/OGV/MPEG/MTS/VOB/RMVB`).
pub fn classify_media_for_mini_ffmpeg(
    file_name: &str,
    header_bytes: &[u8],
) -> Result<MiniFfmpegMediaKind, EngineError> {
    crate::sniff_and_validate::reject_dangerous_executable_bytes(header_bytes)?;
    if let Some(kind) = infer::get(header_bytes) {
        let mime = kind.mime_type();
        if mime.starts_with("video/") {
            return Ok(MiniFfmpegMediaKind::VideoStream);
        }
        if mime == "image/gif" && is_animated_gif_header(header_bytes) {
            return Ok(MiniFfmpegMediaKind::ExoticOrAnimatedPhoto);
        }
        if matches!(
            mime,
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "image/x-ms-bmp"
                | "image/x-icon"
                | "image/vnd.microsoft.icon"
        ) {
            return Ok(MiniFfmpegMediaKind::PureRustRasterPhoto);
        }
        if mime.starts_with("image/") {
            return Ok(MiniFfmpegMediaKind::ExoticOrAnimatedPhoto);
        }
    }

    let ext = file_name
        .trim()
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "svg" => Ok(MiniFfmpegMediaKind::SvgVector),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "ico" | "tga" | "pnm" | "ppm" | "pgm"
        | "pbm" | "pam" | "hdr" | "dds" | "ff" => Ok(MiniFfmpegMediaKind::PureRustRasterPhoto),
        "gif" => {
            if is_animated_gif_header(header_bytes) {
                Ok(MiniFfmpegMediaKind::ExoticOrAnimatedPhoto)
            } else {
                Ok(MiniFfmpegMediaKind::PureRustRasterPhoto)
            }
        }
        "avif" | "heic" | "heif" | "tif" | "tiff" | "jxl" | "exr" | "psd" | "qoi" | "raw"
        | "cr2" | "nef" | "arw" | "dng" | "apng" => Ok(MiniFfmpegMediaKind::ExoticOrAnimatedPhoto),
        "mp4" | "mov" | "mkv" | "avi" | "flv" | "wmv" | "ts" | "m4v" | "3gp" | "3g2"
        | "webm" | "ogv" | "mpeg" | "mpg" | "mts" | "m2ts" | "vob" | "rmvb" | "mxf" | "f4v" => {
            Ok(MiniFfmpegMediaKind::VideoStream)
        }
        _ => Err(EngineError::Validation {
            code: "UNKNOWN_MEDIA_FORMAT",
            message: format!("Unrecognized photo or video format for '{file_name}'"),
        }),
    }
}

fn is_animated_gif_header(bytes: &[u8]) -> bool {
    // GIF files with multiple graphic control blocks (0x21 0xF9) contain animation frames.
    bytes.windows(2).filter(|w| *w == [0x21, 0xF9]).take(2).count() >= 2
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
#[derive(Clone, Debug, Default)]
pub struct ProbedMediaInfo {
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub duration_secs: Option<u32>,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
pub fn probe_media_info(input_path: &str) -> Result<ProbedMediaInfo, EngineError> {
    let clean_in = sanitize_cli_media_path(input_path, "INVALID_INPUT_MEDIA_PATH")?;
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
            &clean_in,
        ])
        .output();
    let Ok(out) = output else {
        return Ok(ProbedMediaInfo::default());
    };
    if !out.status.success() {
        return Ok(ProbedMediaInfo::default());
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or(serde_json::Value::Null);
    let mut info = ProbedMediaInfo::default();
    if let Some(streams) = parsed.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            if s.get("width").and_then(|v| v.as_u64()).is_some() {
                info.width_px = s
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok());
                info.height_px = s
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .and_then(|n| u32::try_from(n).ok());
                break;
            }
        }
    }
    if let Some(dur_str) = parsed
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        && let Ok(secs_f) = dur_str.parse::<f64>()
        && secs_f.is_finite()
        && secs_f >= 0.0
    {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            info.duration_secs = Some(secs_f.round() as u32);
        }
    }
    Ok(info)
}
