//! `storeos-media` — Mini-FFmpeg Universal Google Photo & Video Converter CLI.
//!
//! Drop ANY photo (`PNG/JPG/GIF/WebP/BMP/ICO/TGA/PNM/HDR/DDS/FF/HEIC/TIFF/EXR/SVG`) or video
//! (`MP4/MOV/MKV/AVI/FLV/WMV/3GP/TS/M4V/WebM/OGV/MPEG/VOB`) file or directory and emit
//! Google-optimized `.webp` / `.avif` + `.webm` (VP9) / `.mp4` (H.264 FastStart) + `-poster.webp`
//! plus ready-to-store B2 tenant keys and domain-free `/cdn/{shop_id}/...` paths.

use serde::Serialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use storeos_file::{
    build_google_ffmpeg_plan, build_google_photo_ffmpeg_args, canonical_cdn_media_path,
    classify_media_for_mini_ffmpeg, convert_photo_for_google, execute_ffmpeg_args,
    probe_media_info, GoogleImageFormat, GoogleImagePreset, GoogleVideoTarget, MiniFfmpegMediaKind,
};
use storeos_kernel::security::hmac::sha256_hex;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::{sanitize_and_namespace_svg, sanitize_slug};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PhotoMode {
    Webp,
    Avif,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoMode {
    Webm,
    Mp4,
    Both,
}

struct CliOptions {
    input: PathBuf,
    output_dir: PathBuf,
    photo_mode: PhotoMode,
    video_mode: VideoMode,
    preset: GoogleImagePreset,
    quality: u8,
    include_poster: bool,
    lossy_webp_via_ffmpeg: bool,
    seo_title: Option<String>,
    shop_id: Option<ShopId>,
    json_output: bool,
}

#[derive(Serialize)]
struct ConvertedArtifactSummary {
    source_file: String,
    detected_kind: String,
    output_path: String,
    output_mime: String,
    original_bytes: u64,
    output_bytes: u64,
    saved_percent: i64,
    width_px: Option<u32>,
    height_px: Option<u32>,
    duration_secs: Option<u32>,
    sha256_hex: String,
    cdn_path: Option<String>,
    b2_object_key: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_help()?;
        return Ok(());
    }

    let opts = parse_cli_args(&args)?;
    if !opts.input.exists() {
        return Err(format!("Input path does not exist: {}", opts.input.display()).into());
    }
    fs::create_dir_all(&opts.output_dir)?;

    let mut inputs = Vec::new();
    collect_input_files(&opts.input, &mut inputs)?;
    if inputs.is_empty() {
        return Err("No media files found at input path".into());
    }

    let mut results = Vec::new();
    let multi_file = inputs.len() > 1;
    for file_path in &inputs {
        let mut items = convert_single_media_file(file_path, &opts, multi_file)?;
        results.append(&mut items);
    }

    if opts.json_output {
        let payload = serde_json::to_string_pretty(&serde_json::json!({
            "converted_count": results.len(),
            "output_dir": opts.output_dir.to_string_lossy(),
            "artifacts": results,
        }))?;
        writeln!(std::io::stdout(), "{payload}")?;
    } else {
        writeln!(
            std::io::stdout(),
            "storeos-media (Mini-FFmpeg): generated {} Google-optimized artifact(s) in {}",
            results.len(),
            opts.output_dir.display()
        )?;
        for item in &results {
            let cdn_hint = item
                .cdn_path
                .as_deref()
                .unwrap_or("(pass --shop-id <ULID> for /cdn/{shop_id}/... path)");
            writeln!(
                std::io::stdout(),
                "  [{}] {} -> {} ({} B -> {} B, {}% saved) | sha256={}.. | {}",
                item.detected_kind,
                item.source_file,
                item.output_path,
                item.original_bytes,
                item.output_bytes,
                item.saved_percent,
                item.sha256_hex.chars().take(12).collect::<String>(),
                cdn_hint
            )?;
        }
    }
    Ok(())
}

fn convert_single_media_file(
    src_path: &Path,
    opts: &CliOptions,
    multi_file: bool,
) -> Result<Vec<ConvertedArtifactSummary>, Box<dyn std::error::Error>> {
    let file_name = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid UTF-8 file name")?;
    let meta = fs::metadata(src_path)?;
    let orig_bytes = meta.len();
    let header = read_header_prefix(src_path, 8_192)?;
    let kind = classify_media_for_mini_ffmpeg(file_name, &header)
        .map_err(|e| format!("{file_name}: {e}"))?;

    let raw_stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let clean_stem = if !multi_file
        && let Some(title) = opts.seo_title.as_deref()
    {
        sanitize_slug(title, "INVALID_SEO_SLUG", 80)?
    } else {
        sanitize_slug(raw_stem, "INVALID_FILE_STEM", 80)?
    };

    let max_width = opts.preset.max_dimension_px().unwrap_or(1_920);
    let mut out = Vec::new();

    match kind {
        MiniFfmpegMediaKind::PureRustRasterPhoto if !opts.lossy_webp_via_ffmpeg => {
            let raw_bytes = fs::read(src_path)?;
            for fmt in target_photo_formats(opts.photo_mode) {
                let outcome =
                    convert_photo_for_google(&raw_bytes, file_name, fmt, opts.preset, opts.quality)
                        .map_err(|e| format!("{file_name}: {e}"))?;
                let out_leaf = format!("{clean_stem}.{}", fmt.extension());
                let out_path = opts.output_dir.join(&out_leaf);
                fs::write(&out_path, &outcome.bytes)?;
                let out_len = u64::try_from(outcome.converted_bytes)?;
                out.push(build_summary(
                    file_name,
                    "raster_photo_pure_rust",
                    &out_path,
                    &out_leaf,
                    fmt.mime_type(),
                    orig_bytes,
                    out_len,
                    Some(outcome.width_px),
                    Some(outcome.height_px),
                    None,
                    outcome.sha256_hex,
                    opts.shop_id.as_ref(),
                ));
            }
        }
        MiniFfmpegMediaKind::PureRustRasterPhoto | MiniFfmpegMediaKind::ExoticOrAnimatedPhoto => {
            let in_str = src_path.to_str().ok_or("Input path must be valid UTF-8")?;
            for fmt in target_photo_formats(opts.photo_mode) {
                let out_leaf = format!("{clean_stem}.{}", fmt.extension());
                let out_path = opts.output_dir.join(&out_leaf);
                let out_str = out_path.to_str().ok_or("Output path must be valid UTF-8")?;
                let ff_args = build_google_photo_ffmpeg_args(
                    in_str,
                    out_str,
                    fmt == GoogleImageFormat::Avif,
                    max_width,
                    opts.quality,
                )
                .map_err(|e| format!("{file_name}: {e}"))?;
                execute_ffmpeg_args(&ff_args).map_err(|e| format!("{file_name}: {e}"))?;
                let out_bytes = fs::read(&out_path)?;
                let probed = probe_media_info(out_str).unwrap_or_default();
                out.push(build_summary(
                    file_name,
                    "photo_mini_ffmpeg",
                    &out_path,
                    &out_leaf,
                    fmt.mime_type(),
                    orig_bytes,
                    u64::try_from(out_bytes.len())?,
                    probed.width_px,
                    probed.height_px,
                    probed.duration_secs,
                    sha256_hex(&out_bytes),
                    opts.shop_id.as_ref(),
                ));
            }
        }
        MiniFfmpegMediaKind::SvgVector => {
            let raw_svg = fs::read_to_string(src_path)?;
            let sanitized =
                sanitize_and_namespace_svg(&raw_svg).map_err(|e| format!("{file_name}: {e}"))?;
            let out_leaf = format!("{clean_stem}.svg");
            let out_path = opts.output_dir.join(&out_leaf);
            let sanitized_bytes = sanitized.svg.into_bytes();
            fs::write(&out_path, &sanitized_bytes)?;
            out.push(build_summary(
                file_name,
                "svg_sanitized",
                &out_path,
                &out_leaf,
                "image/svg+xml",
                orig_bytes,
                u64::try_from(sanitized_bytes.len())?,
                None,
                None,
                None,
                sha256_hex(&sanitized_bytes),
                opts.shop_id.as_ref(),
            ));
        }
        MiniFfmpegMediaKind::VideoStream => {
            let in_str = src_path.to_str().ok_or("Input path must be valid UTF-8")?;
            let mut targets = match opts.video_mode {
                VideoMode::Webm => vec![GoogleVideoTarget::WebmVp9],
                VideoMode::Mp4 => vec![GoogleVideoTarget::Mp4H264FastStart],
                VideoMode::Both => vec![
                    GoogleVideoTarget::WebmVp9,
                    GoogleVideoTarget::Mp4H264FastStart,
                ],
            };
            if opts.include_poster {
                targets.push(GoogleVideoTarget::PosterWebp);
            }
            for target in targets {
                let out_leaf = match target {
                    GoogleVideoTarget::PosterWebp => format!("{clean_stem}-poster.webp"),
                    _ => format!("{clean_stem}.{}", target.extension()),
                };
                let out_path = opts.output_dir.join(&out_leaf);
                let out_str = out_path.to_str().ok_or("Output path must be valid UTF-8")?;
                let plan = build_google_ffmpeg_plan(in_str, out_str, target, max_width, None)
                    .map_err(|e| format!("{file_name}: {e}"))?;
                execute_ffmpeg_args(&plan.args).map_err(|e| format!("{file_name}: {e}"))?;
                let out_bytes = fs::read(&out_path)?;
                let probed = probe_media_info(out_str).unwrap_or_default();
                out.push(build_summary(
                    file_name,
                    "video_mini_ffmpeg",
                    &out_path,
                    &out_leaf,
                    target.mime_type(),
                    orig_bytes,
                    u64::try_from(out_bytes.len())?,
                    probed.width_px,
                    probed.height_px,
                    probed.duration_secs,
                    sha256_hex(&out_bytes),
                    opts.shop_id.as_ref(),
                ));
            }
        }
    }

    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn build_summary(
    source_file: &str,
    detected_kind: &str,
    out_path: &Path,
    out_leaf: &str,
    output_mime: &str,
    original_bytes: u64,
    output_bytes: u64,
    width_px: Option<u32>,
    height_px: Option<u32>,
    duration_secs: Option<u32>,
    sha256: String,
    shop_id: Option<&ShopId>,
) -> ConvertedArtifactSummary {
    let saved_percent = if original_bytes == 0 {
        0
    } else {
        let orig_i = i128::from(original_bytes);
        let out_i = i128::from(output_bytes);
        let pct = ((orig_i - out_i) * 100) / orig_i;
        i64::try_from(pct).unwrap_or(0)
    };
    let (cdn_path, b2_object_key) = match shop_id {
        Some(sid) => {
            let key = format!("tenants/{}/media/{out_leaf}", sid.as_str());
            let cdn = canonical_cdn_media_path(sid, &key);
            (Some(cdn), Some(key))
        }
        None => (None, None),
    };
    ConvertedArtifactSummary {
        source_file: source_file.to_string(),
        detected_kind: detected_kind.to_string(),
        output_path: out_path.to_string_lossy().to_string(),
        output_mime: output_mime.to_string(),
        original_bytes,
        output_bytes,
        saved_percent,
        width_px,
        height_px,
        duration_secs,
        sha256_hex: sha256,
        cdn_path,
        b2_object_key,
    }
}

fn target_photo_formats(mode: PhotoMode) -> Vec<GoogleImageFormat> {
    match mode {
        PhotoMode::Webp => vec![GoogleImageFormat::Webp],
        PhotoMode::Avif => vec![GoogleImageFormat::Avif],
        PhotoMode::Both => vec![GoogleImageFormat::Webp, GoogleImageFormat::Avif],
    }
}

fn collect_input_files(path: &Path, out: &mut Vec<PathBuf>) -> Result<(), std::io::Error> {
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)?
            .filter_map(|e| e.ok().map(|de| de.path()))
            .collect();
        entries.sort();
        for entry in entries {
            collect_input_files(&entry, out)?;
        }
    }
    Ok(())
}

fn read_header_prefix(path: &Path, cap: usize) -> Result<Vec<u8>, std::io::Error> {
    let mut f = fs::File::open(path)?;
    let mut buf = vec![0_u8; cap];
    let n = f.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

fn parse_cli_args(args: &[String]) -> Result<CliOptions, EngineError> {
    let mut input: Option<PathBuf> = None;
    let mut output_dir = PathBuf::from("./google_media_out");
    let mut photo_mode = PhotoMode::Webp;
    let mut video_mode = VideoMode::Both;
    let mut preset = GoogleImagePreset::ProductGallery1600;
    let mut quality: u8 = 82;
    let mut include_poster = true;
    let mut lossy_webp_via_ffmpeg = false;
    let mut seo_title: Option<String> = None;
    let mut shop_id: Option<ShopId> = None;
    let mut json_output = false;

    let mut i = 0_usize;
    while i < args.len() {
        let flag = args.get(i).map(String::as_str).unwrap_or("");
        match flag {
            "--input" | "-i" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                input = Some(PathBuf::from(val));
            }
            "--output" | "-o" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                output_dir = PathBuf::from(val);
            }
            "--photo" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                photo_mode = match val.to_ascii_lowercase().as_str() {
                    "webp" => PhotoMode::Webp,
                    "avif" => PhotoMode::Avif,
                    "both" => PhotoMode::Both,
                    _ => return Err(bad_arg("--photo must be webp, avif, or both")),
                };
            }
            "--video" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                video_mode = match val.to_ascii_lowercase().as_str() {
                    "webm" => VideoMode::Webm,
                    "mp4" => VideoMode::Mp4,
                    "both" => VideoMode::Both,
                    _ => return Err(bad_arg("--video must be webm, mp4, or both")),
                };
            }
            "--preset" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                preset = match val.to_ascii_lowercase().as_str() {
                    "hero1920" => GoogleImagePreset::HeroBanner1920,
                    "gallery1600" => GoogleImagePreset::ProductGallery1600,
                    "square1200" => GoogleImagePreset::SquareMerchant1200,
                    "thumb800" => GoogleImagePreset::Thumbnail800,
                    "original" => GoogleImagePreset::OriginalDimensions,
                    _ => return Err(bad_arg("--preset must be hero1920|gallery1600|square1200|thumb800|original")),
                };
            }
            "--quality" | "-q" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                quality = val
                    .parse::<u8>()
                    .map_err(|_| bad_arg("--quality must be integer 10..=100"))?
                    .clamp(10, 100);
            }
            "--seo-title" => {
                i += 1;
                seo_title = Some(args.get(i).ok_or(missing_val(flag))?.clone());
            }
            "--shop-id" => {
                i += 1;
                let val = args.get(i).ok_or(missing_val(flag))?;
                shop_id = Some(ShopId::parse(val)?);
            }
            "--no-poster" => include_poster = false,
            "--lossy-webp" => lossy_webp_via_ffmpeg = true,
            "--json" => json_output = true,
            other => {
                if !other.starts_with('-') && input.is_none() {
                    input = Some(PathBuf::from(other));
                } else {
                    return Err(bad_arg(&format!("Unknown flag '{other}' (pass --help)")));
                }
            }
        }
        i += 1;
    }

    Ok(CliOptions {
        input: input.ok_or_else(|| bad_arg("Missing required --input <file|dir>"))?,
        output_dir,
        photo_mode,
        video_mode,
        preset,
        quality,
        include_poster,
        lossy_webp_via_ffmpeg,
        seo_title,
        shop_id,
        json_output,
    })
}

fn missing_val(flag: &str) -> EngineError {
    EngineError::Validation {
        code: "MISSING_CLI_ARG",
        message: format!("Flag {flag} requires a value"),
    }
}

fn bad_arg(msg: &str) -> EngineError {
    EngineError::Validation {
        code: "INVALID_CLI_ARG",
        message: msg.to_string(),
    }
}

fn print_help() -> Result<(), std::io::Error> {
    writeln!(
        std::io::stdout(),
        "storeos-media — StoreOS V2 Mini-FFmpeg Google Photo & Video Converter\n\
         \n\
         USAGE:\n\
           storeos-media --input <file|dir> [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           -i, --input <path>        Any photo (PNG/JPG/GIF/WebP/BMP/ICO/TGA/PNM/HDR/DDS/HEIC/TIFF/SVG)\n\
                                     or video (MP4/MOV/MKV/AVI/FLV/WMV/3GP/TS/WebM/OGV) file or folder\n\
           -o, --output <dir>        Output directory (default: ./google_media_out)\n\
               --photo <mode>        webp | avif | both (default: webp)\n\
               --video <mode>        webm | mp4 | both (default: both)\n\
               --preset <size>       hero1920 | gallery1600 | square1200 | thumb800 | original\n\
           -q, --quality <10..100>   Output compression quality (default: 82)\n\
               --lossy-webp          Use ffmpeg libwebp lossy compression instead of lossless WebP\n\
               --no-poster           Skip generating -poster.webp thumbnail for video files\n\
               --seo-title <title>   Generate Google SEO slug filename (single file input)\n\
               --shop-id <ulid>      Print B2 key & domain-free /cdn/{{shop_id}}/... URL\n\
               --json                Emit structured JSON summary"
    )
}
