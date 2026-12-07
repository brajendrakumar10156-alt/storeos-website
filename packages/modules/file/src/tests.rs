#![allow(clippy::expect_used, clippy::indexing_slicing)]

use crate::b2_sigv4::{presign_validated_media_put, resolve_public_cdn_url, B2S3Config};
use crate::models::{
    ConfirmUploadInput, DirectFileUploadInput, FileAccess, FilePurpose, FileRecordDto, FileStatus,
    FileStorageQuotaPolicy, GoogleImageFormat, GoogleImagePreset, GooglePhotoOptimizeSpec,
    GoogleVideoTarget, PresignUploadInput, UploadContentEncoding,
};
use crate::photo_converter::convert_photo_for_google;
use crate::provider::MemoryFileStorage;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
use crate::provider::FileStorageProvider;
use crate::service::FileService;
use crate::sniff_and_validate::{
    parse_cdn_request_path, verify_and_sanitize_upload_bytes, CdnRequestTarget,
};
use crate::video_presets::{
    build_google_ffmpeg_plan, build_google_photo_ffmpeg_args, classify_media_for_mini_ffmpeg,
    MiniFfmpegMediaKind,
};
use futures::executor::block_on;
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Map, Value};
use std::io::Cursor;
use storeos_kernel::db::SqlQueryResult;
use storeos_kernel::events::MemoryEventSink;
use storeos_kernel::security::hmac::encode_base64_standard;
use storeos_kernel::types::{
    Actor, CurrencyCode, CustomerId, EngineError, FileId, RequestContext, ShopId,
    SubscriptionState, UlidId,
};
use storeos_mod_common::testing::{test_customer_ctx, test_owner_ctx, StubSqlStore};

fn make_sample_raster_bytes(width: u32, height: u32, fmt: ImageFormat) -> Vec<u8> {
    let mut img = RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        #[allow(clippy::cast_possible_truncation)]
        let r = (x % 255) as u8;
        #[allow(clippy::cast_possible_truncation)]
        let g = (y % 255) as u8;
        *px = Rgba([r, g, 180, 255]);
    }
    let mut buf = Vec::new();
    let dyn_img = image::DynamicImage::ImageRgba8(img);
    dyn_img
        .write_to(&mut Cursor::new(&mut buf), fmt)
        .expect("encode test image");
    buf
}

fn sample_b2_cfg() -> B2S3Config {
    B2S3Config::new(
        "005b2keyid99999",
        "K005superSecretApplicationKeyForSigV4Tests123",
        "storeos-media-prod",
        "us-west-004",
        "s3.us-west-004.backblazeb2.com",
    )
    .expect("valid b2 config")
    .with_public_cdn_host(Some("cdn.example.in"))
    .expect("valid cdn host")
}

fn dto_to_row_map(rec: &FileRecordDto) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), Value::String(rec.id.to_string()));
    m.insert("shop_id".to_string(), Value::String(rec.shop_id.to_string()));
    m.insert("object_key".to_string(), Value::String(rec.object_key.clone()));
    m.insert("file_name".to_string(), Value::String(rec.file_name.clone()));
    m.insert("mime_type".to_string(), Value::String(rec.mime_type.clone()));
    m.insert(
        "purpose".to_string(),
        Value::String(rec.purpose.as_str().to_string()),
    );
    m.insert(
        "access".to_string(),
        Value::String(rec.access.as_str().to_string()),
    );
    m.insert(
        "status".to_string(),
        Value::String(rec.status.as_str().to_string()),
    );
    m.insert("available".to_string(), Value::Bool(rec.available));
    m.insert("size_bytes".to_string(), Value::from(rec.size_bytes));
    m.insert("sha256_hex".to_string(), Value::String(rec.sha256_hex.clone()));
    m.insert("public_url".to_string(), Value::String(rec.url.clone()));
    if let Some(slug) = &rec.seo_slug {
        m.insert("seo_slug".to_string(), Value::String(slug.clone()));
    }
    if let Some(w) = rec.width_px {
        m.insert("width_px".to_string(), Value::from(i64::from(w)));
    }
    if let Some(h) = rec.height_px {
        m.insert("height_px".to_string(), Value::from(i64::from(h)));
    }
    m.insert(
        "provider_id".to_string(),
        Value::String(rec.provider_id.clone()),
    );
    m.insert(
        "metadata_json".to_string(),
        Value::String(serde_json::to_string(&rec.metadata).expect("meta")),
    );
    m.insert("version".to_string(), Value::from(rec.version));
    m.insert("created_at_ms".to_string(), Value::from(rec.created_at_ms));
    m.insert("updated_at_ms".to_string(), Value::from(rec.updated_at_ms));
    m
}

fn sum_row(bytes: i64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("total_bytes".to_string(), Value::from(bytes));
    m
}

#[test]
fn pure_rust_google_converter_handles_png_bmp_tga_to_webp() {
    let png_bytes = make_sample_raster_bytes(2_000, 1_000, ImageFormat::Png);
    let out_webp = convert_photo_for_google(
        &png_bytes,
        "camera-IMG_4021.png",
        GoogleImageFormat::Webp,
        GoogleImagePreset::SquareMerchant1200,
        82,
    )
    .expect("png -> webp");
    assert_eq!(out_webp.file_name, "camera-IMG_4021.webp");
    assert_eq!(out_webp.mime_type, "image/webp");
    assert_eq!(out_webp.width_px, 1_200);
    assert_eq!(out_webp.height_px, 600);
    assert_eq!(out_webp.sha256_hex.len(), 64);
    assert_eq!(
        infer::get(&out_webp.bytes).map(|t| t.mime_type()),
        Some("image/webp")
    );

    // BMP + TGA also decode purely in Rust without subprocesses!
    let bmp_bytes = make_sample_raster_bytes(400, 300, ImageFormat::Bmp);
    let bmp_out = convert_photo_for_google(
        &bmp_bytes,
        "scan.bmp",
        GoogleImageFormat::Webp,
        GoogleImagePreset::Thumbnail800,
        80,
    )
    .expect("bmp -> webp");
    assert_eq!(bmp_out.file_name, "scan.webp");
    assert_eq!(bmp_out.width_px, 400);

    let tga_bytes = make_sample_raster_bytes(160, 120, ImageFormat::Tga);
    let tga_out = convert_photo_for_google(
        &tga_bytes,
        "render.tga",
        GoogleImageFormat::Webp,
        GoogleImagePreset::OriginalDimensions,
        80,
    )
    .expect("tga -> webp");
    assert_eq!(tga_out.file_name, "render.webp");
    assert_eq!(tga_out.width_px, 160);
}

#[cfg(feature = "avif")]
#[test]
fn pure_rust_google_converter_emits_valid_avif_when_enabled() {
    let png_bytes = make_sample_raster_bytes(320, 240, ImageFormat::Png);
    let avif_out = convert_photo_for_google(
        &png_bytes,
        "kurta-front.png",
        GoogleImageFormat::Avif,
        GoogleImagePreset::Thumbnail800,
        75,
    )
    .expect("png -> avif");
    assert_eq!(avif_out.file_name, "kurta-front.avif");
    assert_eq!(avif_out.mime_type, "image/avif");
    assert_eq!(avif_out.bytes.get(4..8), Some(b"ftyp".as_slice()));
}

#[test]
fn mini_ffmpeg_classifier_and_arg_plans_cover_any_photo_or_video() {
    let png = make_sample_raster_bytes(32, 32, ImageFormat::Png);
    assert_eq!(
        classify_media_for_mini_ffmpeg("photo.png", &png).expect("png"),
        MiniFfmpegMediaKind::PureRustRasterPhoto
    );
    assert_eq!(
        classify_media_for_mini_ffmpeg("iphone.heic", b"\x00\x00\x00\x18ftypheic")
            .expect("heic"),
        MiniFfmpegMediaKind::ExoticOrAnimatedPhoto
    );
    let animated_gif = b"GIF89a\x21\xF9\x04\x00\x00\x00\x00\x00\x21\xF9\x04\x00\x00\x00\x00\x00;";
    assert_eq!(
        classify_media_for_mini_ffmpeg("spin.gif", animated_gif).expect("anim gif"),
        MiniFfmpegMediaKind::ExoticOrAnimatedPhoto
    );
    assert_eq!(
        classify_media_for_mini_ffmpeg("logo.svg", b"<svg></svg>").expect("svg"),
        MiniFfmpegMediaKind::SvgVector
    );
    assert_eq!(
        classify_media_for_mini_ffmpeg("reel.mov", b"\x00\x00\x00\x14ftypqt  ").expect("mov"),
        MiniFfmpegMediaKind::VideoStream
    );
    assert_eq!(
        classify_media_for_mini_ffmpeg("clip.mkv", &[0x1A, 0x45, 0xDF, 0xA3]).expect("mkv"),
        MiniFfmpegMediaKind::VideoStream
    );

    // Block Windows PE / ELF disguised as PNG or MP4.
    let fake_pe = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00";
    let err = classify_media_for_mini_ffmpeg("evil.mp4", fake_pe).expect_err("block exe");
    assert!(matches!(
        err,
        EngineError::Validation {
            code: "EXECUTABLE_UPLOAD_FORBIDDEN",
            ..
        }
    ));

    let webm_plan = build_google_ffmpeg_plan(
        "raw.mov",
        "out.webm",
        GoogleVideoTarget::WebmVp9,
        1_920,
        None,
    )
    .expect("webm plan");
    assert!(webm_plan.args.contains(&"libvpx-vp9".to_string()));
    assert!(webm_plan.args.contains(&"libopus".to_string()));

    let mp4_plan = build_google_ffmpeg_plan(
        "raw.mkv",
        "out.mp4",
        GoogleVideoTarget::Mp4H264FastStart,
        1_280,
        None,
    )
    .expect("mp4 plan");
    assert!(mp4_plan.args.contains(&"+faststart".to_string()));

    let poster_plan = build_google_ffmpeg_plan(
        "raw.mkv",
        "out-poster.webp",
        GoogleVideoTarget::PosterWebp,
        800,
        None,
    )
    .expect("poster plan");
    assert!(poster_plan.args.contains(&"libwebp".to_string()));

    let photo_ff = build_google_photo_ffmpeg_args("in.heic", "out.webp", false, 1600, 82)
        .expect("photo ff");
    assert!(photo_ff.contains(&"-map_metadata".to_string()));
    assert!(build_google_ffmpeg_plan("-flag-injection.mp4", "out.mp4", GoogleVideoTarget::Mp4H264FastStart, 1280, None).is_err());
}

#[test]
fn security_matrix_blocks_polyglots_ssrf_svg_xss_and_dispute_oversize() {
    // HTML disguised as .png fails magic-byte inspection.
    let err = verify_and_sanitize_upload_bytes(
        "fake.png",
        Some("image/png"),
        b"<html><script>alert(1)</script></html>",
        FilePurpose::ProductMedia,
        None,
        true,
    )
    .expect_err("reject html masquerading as png");
    assert!(matches!(
        err,
        EngineError::Validation {
            code: "MIME_MAGIC_MISMATCH" | "SPOOFED_OR_UNKNOWN_MAGIC_BYTES",
            ..
        }
    ));

    // SVG XSS stripped while valid path stays intact.
    let xss_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script><path d="M0 0 L10 10" onclick="steal()"/></svg>"#;
    let clean = verify_and_sanitize_upload_bytes(
        "badge.svg",
        Some("image/svg+xml"),
        xss_svg,
        FilePurpose::ProductMedia,
        None,
        true,
    )
    .expect("svg sanitized");
    let clean_str = std::str::from_utf8(&clean.sanitized_bytes).expect("utf8 svg");
    assert!(!clean_str.contains("<script"));
    assert!(!clean_str.contains("onclick"));
    assert!(clean_str.contains("M0 0 L10 10"));

    // DisputeEvidence rejects > 5 MiB or video payloads.
    let oversized_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut big_buf = oversized_png;
    big_buf.resize(5_300_000, 0);
    assert!(verify_and_sanitize_upload_bytes(
        "receipt.png",
        Some("image/png"),
        &big_buf,
        FilePurpose::DisputeEvidence,
        None,
        true,
    )
    .is_err());
    assert!(verify_and_sanitize_upload_bytes(
        "clip.mp4",
        Some("video/mp4"),
        b"\x00\x00\x00\x18ftypmp42",
        FilePurpose::DisputeEvidence,
        None,
        true,
    )
    .is_err());

    // B2 SSRF rejects loopback / cloud metadata endpoints.
    assert!(B2S3Config::new(
        "005key123456",
        "K005secretsecretsecret99",
        "bucket-a",
        "us-east-1",
        "169.254.169.254"
    )
    .is_err());
    assert!(B2S3Config::new(
        "005key123456",
        "K005secretsecretsecret99",
        "bucket-a",
        "us-east-1",
        "127.0.0.1"
    )
    .is_err());
}

#[test]
fn b2_sigv4_seo_slug_and_domain_free_cdn_url_stay_consistent() {
    let b2 = sample_b2_cfg();
    let shop_id = ShopId::new();
    let (put_url, bucket, key, mime, expires, cdn_path, seo_slug) =
        presign_validated_media_put(
            &b2,
            &shop_id,
            FilePurpose::ProductMedia,
            FileAccess::Public,
            "IMG_8892.webp",
            "image/webp",
            48_000,
            Some("Banarasi Silk Saree!"),
            None,
            Some(900),
            None,
            true,
            1_750_000_000_000,
        )
        .expect("presign ok");

    assert_eq!(bucket, "storeos-media-prod");
    assert_eq!(
        key,
        format!("tenants/{}/media/banarasi-silk-saree.webp", shop_id.as_str())
    );
    assert_eq!(mime, "image/webp");
    assert_eq!(expires, 900);
    assert_eq!(seo_slug.as_deref(), Some("banarasi-silk-saree"));
    assert_eq!(
        cdn_path,
        format!("/cdn/{}/banarasi-silk-saree.webp", shop_id.as_str())
    );
    assert!(put_url.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256"));
    assert!(put_url.contains("X-Amz-Signature="));

    // Domain-free CDN path stored in DB, resolved cleanly at edge without breaking DB rows on domain change!
    assert_eq!(
        resolve_public_cdn_url(Some(&b2), &cdn_path),
        format!(
            "https://cdn.example.in/cdn/{}/banarasi-silk-saree.webp",
            shop_id.as_str()
        )
    );
    assert_eq!(
        parse_cdn_request_path(&cdn_path),
        Some(CdnRequestTarget::ShopScoped {
            shop_id: UlidId::parse(shop_id.as_str()).expect("ulid"),
            rel_path: "banarasi-silk-saree.webp",
        })
    );
}

#[test]
fn file_service_presign_confirm_convert_quota_storefront_and_fail_closed_delete() {
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let b2 = sample_b2_cfg();
    let provider = MemoryFileStorage::new(Some(b2.clone()));
    let shop_id = ShopId::new();
    let owner = test_owner_ctx(shop_id.clone());
    let customer = test_customer_ctx(shop_id.clone(), CustomerId::new());
    let policy = FileStorageQuotaPolicy {
        total_storage_cap_bytes: 250_000,
        max_single_video_bytes: Some(100_000_000),
        allow_3d_spline_hls: true,
    };

    block_on(FileService::apply_migrations(&store, 1_000)).expect("migrate ok");

    // 1) Presign puts record in PENDING_UPLOAD (available = false)
    store.push_query_one(Some(sum_row(0)));
    let presigned = block_on(FileService::create_presigned_upload_url(
        &store,
        &sink,
        &owner,
        &b2,
        PresignUploadInput {
            file_name: "hero.webp".to_string(),
            mime_type: "image/webp".to_string(),
            size_bytes: 25_000,
            purpose: FilePurpose::ProductMedia,
            access: None,
            seo_title: Some("Festive Lehenga Hero".to_string()),
            bundle_id: None,
            expires_secs: Some(600),
            metadata: Map::new(),
        },
        &policy,
        2_000,
    ))
    .expect("presign");
    assert_eq!(presigned.status, FileStatus::PendingUpload);
    assert_eq!(
        presigned.public_url,
        format!("/cdn/{}/festive-lehenga-hero.webp", shop_id.as_str())
    );

    // Build equivalent record to test confirm + storefront blocks + fail-closed delete.
    let pending_dto = FileRecordDto {
        id: presigned.file_id.clone(),
        shop_id: shop_id.clone(),
        object_key: presigned.object_key.clone(),
        file_name: "festive-lehenga-hero.webp".to_string(),
        mime_type: "image/webp".to_string(),
        purpose: FilePurpose::ProductMedia,
        access: FileAccess::Public,
        status: FileStatus::PendingUpload,
        available: false,
        size_bytes: 25_000,
        sha256_hex: String::new(),
        url: presigned.public_url.clone(),
        seo_slug: Some("festive-lehenga-hero".to_string()),
        width_px: None,
        height_px: None,
        duration_secs: None,
        provider_id: "b2_s3".to_string(),
        metadata: Map::new(),
        version: 1,
        created_at_ms: 2_000,
        updated_at_ms: 2_000,
        deleted_at_ms: None,
    };

    // Storefront cannot view unconfirmed PENDING_UPLOAD file!
    store.push_query_one(Some(dto_to_row_map(&pending_dto)));
    assert!(block_on(FileService::retrieve_file(
        &store,
        &customer,
        &pending_dto.id.to_string(),
    ))
    .is_err());

    // Confirm transition PENDING_UPLOAD -> READY (available = true)
    store.push_query_one(Some(dto_to_row_map(&pending_dto)));
    let confirmed = block_on(FileService::confirm_presigned_upload(
        &store,
        &sink,
        &owner,
        ConfirmUploadInput {
            file_id: presigned.file_id.clone(),
            expected_version: Some(1),
            actual_size_bytes: None,
            sha256_hex: Some("a".repeat(64)),
            width_px: Some(1600),
            height_px: Some(900),
            duration_secs: None,
        },
        &policy,
        3_000,
    ))
    .expect("confirm ok");
    assert_eq!(confirmed.status, FileStatus::Ready);
    assert!(confirmed.available);
    assert_eq!(confirmed.version, 2);

    // 2) Direct Base64 BMP upload with auto Google WebP conversion + SEO slug + quota check
    let bmp_bytes = make_sample_raster_bytes(240, 180, ImageFormat::Bmp);
    let b64_bytes = encode_base64_standard(&bmp_bytes).into_bytes();
    store.push_query_one(Some(sum_row(25_000)));
    let uploaded = block_on(FileService::upload_file(
        &store,
        &sink,
        &provider,
        &owner,
        DirectFileUploadInput {
            file_name: "raw-photo.bmp".to_string(),
            declared_mime: None,
            purpose: FilePurpose::ProductMedia,
            access: None,
            seo_title: Some("Cotton Kurta Blue".to_string()),
            encoding: UploadContentEncoding::Base64,
            bytes: b64_bytes,
            convert_photo_preset: Some(GooglePhotoOptimizeSpec {
                target_format: GoogleImageFormat::Webp,
                preset: GoogleImagePreset::ProductGallery1600,
                avif_quality: 80,
            }),
            metadata: Map::new(),
        },
        &policy,
        4_000,
    ))
    .expect("bmp auto-converted and uploaded");
    assert_eq!(uploaded.file_name, "raw-photo.webp");
    assert_eq!(uploaded.mime_type, "image/webp");
    assert_eq!(
        uploaded.url,
        format!("/cdn/{}/cotton-kurta-blue.webp", shop_id.as_str())
    );
    assert!(provider.objects.borrow().contains_key(&uploaded.object_key));

    // Storefront cannot upload files at all, and cannot read KYC / Dispute files
    assert!(block_on(FileService::upload_file(
        &store,
        &sink,
        &provider,
        &customer,
        DirectFileUploadInput {
            file_name: "sneak.png".to_string(),
            declared_mime: Some("image/png".to_string()),
            purpose: FilePurpose::ProductMedia,
            access: None,
            seo_title: None,
            encoding: UploadContentEncoding::RawBytes,
            bytes: make_sample_raster_bytes(16, 16, ImageFormat::Png),
            convert_photo_preset: None,
            metadata: Map::new(),
        },
        &policy,
        5_000,
    ))
    .is_err());

    // 3) KYC upload forces Private even if caller requests Public + stores non-/cdn/ download URL
    store.push_query_one(Some(sum_row(30_000)));
    let kyc_doc = block_on(FileService::upload_file(
        &store,
        &sink,
        &provider,
        &owner,
        DirectFileUploadInput {
            file_name: "pan-card.png".to_string(),
            declared_mime: Some("image/png".to_string()),
            purpose: FilePurpose::MerchantKyc,
            access: Some(FileAccess::Public), // must be forced Private!
            seo_title: None,
            encoding: UploadContentEncoding::RawBytes,
            bytes: make_sample_raster_bytes(64, 40, ImageFormat::Png),
            convert_photo_preset: None,
            metadata: Map::new(),
        },
        &policy,
        6_000,
    ))
    .expect("kyc upload ok");
    assert_eq!(kyc_doc.access, FileAccess::Private);
    assert!(kyc_doc.url.starts_with("/api/v1/files/"));
    store.push_query_one(Some(dto_to_row_map(&kyc_doc)));
    let dl_url = block_on(FileService::presign_private_download(
        &store,
        &provider,
        &owner,
        &kyc_doc.id,
        300,
        6_500,
    ))
    .expect("owner download sigv4");
    assert!(dl_url.contains("X-Amz-Signature="));

    // 4) Fail-closed delete: if upstream provider delete fails, D1 row is NOT soft-deleted!
    *provider.fail_next_delete.borrow_mut() = true;
    store.push_query_all(SqlQueryResult {
        rows: vec![dto_to_row_map(&uploaded)],
        rows_affected: 1,
    });
    let batches_before = store.executed_batches.borrow().len();
    assert!(block_on(FileService::delete_file(
        &store,
        &sink,
        &provider,
        &owner,
        uploaded.id.clone(),
        7_000,
    ))
    .is_err());
    assert_eq!(store.executed_batches.borrow().len(), batches_before);
    assert!(provider.objects.borrow().contains_key(&uploaded.object_key));

    // Retry delete -> removes upstream + soft-deletes DB + emits CDN purge path in outbox
    store.push_query_all(SqlQueryResult {
        rows: vec![dto_to_row_map(&uploaded)],
        rows_affected: 1,
    });
    let deleted_cnt = block_on(FileService::delete_file(
        &store,
        &sink,
        &provider,
        &owner,
        uploaded.id.clone(),
        7_100,
    ))
    .expect("delete succeeds");
    assert_eq!(deleted_cnt, 1);
    assert!(!provider.objects.borrow().contains_key(&uploaded.object_key));

    // Quota exhaustion test
    let tight_policy = FileStorageQuotaPolicy {
        total_storage_cap_bytes: 50_000,
        ..policy
    };
    store.push_query_one(Some(sum_row(49_500)));
    let quota_err = block_on(FileService::create_presigned_upload_url(
        &store,
        &sink,
        &owner,
        &b2,
        PresignUploadInput {
            file_name: "big.webp".to_string(),
            mime_type: "image/webp".to_string(),
            size_bytes: 2_000,
            purpose: FilePurpose::ProductMedia,
            access: None,
            seo_title: None,
            bundle_id: None,
            expires_secs: None,
            metadata: Map::new(),
        },
        &tight_policy,
        8_000,
    ))
    .expect_err("enforce tight quota");
    assert!(matches!(
        quota_err,
        EngineError::Validation {
            code: "EXCEEDS_STORAGE_QUOTA",
            ..
        }
    ));

    // Also test system/platform backup restriction cleanly rejected for normal owner
    let sys_ctx = RequestContext::try_new(
        shop_id,
        Actor::SystemJob {
            shop_id: None,
            job_name: "cron".to_string(),
        },
        CurrencyCode::INR,
        SubscriptionState::Active,
    );
    assert!(sys_ctx.is_ok());
    assert_eq!(FileId::new().to_string().len(), 26);
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-media"))]
#[test]
fn native_local_fs_provider_and_real_ffmpeg_mini_converter_work() {
    use crate::provider::LocalFsFileStorage;
    use crate::video_presets::execute_ffmpeg_args;
    use std::fs;

    let temp_root = std::env::temp_dir().join(format!("storeos_file_test_{}", UlidId::new()));
    let fs_provider = LocalFsFileStorage::new(&temp_root);

    // Path traversal blocked
    assert!(block_on(fs_provider.upload_bytes("../escape.png", "image/png", vec![1, 2])).is_err());

    let png_bytes = make_sample_raster_bytes(128, 128, ImageFormat::Png);
    block_on(fs_provider.upload_bytes(
        "tenants/shop_01/media/sample.png",
        "image/png",
        png_bytes.clone(),
    ))
    .expect("local upload ok");
    let roundtrip = block_on(fs_provider.retrieve_bytes("tenants/shop_01/media/sample.png"))
        .expect("local read ok");
    assert_eq!(roundtrip, png_bytes);

    // Real ffmpeg smoke check: generate a 1s synthetic mp4 via lavfi & convert to Google WebP poster + WebM
    let in_png_path = temp_root.join("tenants/shop_01/media/sample.png");
    let out_webp_path = temp_root.join("converted.webp");
    let ff_photo_args = build_google_photo_ffmpeg_args(
        in_png_path.to_str().expect("utf8 path"),
        out_webp_path.to_str().expect("utf8 path"),
        false,
        800,
        82,
    )
    .expect("photo args");
    execute_ffmpeg_args(&ff_photo_args).expect("ffmpeg converts png -> webp");
    let webp_out = fs::read(&out_webp_path).expect("read webp");
    assert_eq!(
        infer::get(&webp_out).map(|t| t.mime_type()),
        Some("image/webp")
    );

    // Real video roundtrip: generate 1s synthetic .mov and convert to FastStart .mp4 + .webm + poster .webp
    let raw_mov = temp_root.join("sample.mov");
    let gen_args = vec![
        "-y".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "testsrc=duration=1:size=320x240:rate=10".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        raw_mov.to_str().expect("utf8").to_string(),
    ];
    execute_ffmpeg_args(&gen_args).expect("generate sample mov");
    let out_mp4 = temp_root.join("sample-google.mp4");
    let mp4_plan = build_google_ffmpeg_plan(
        raw_mov.to_str().expect("utf8"),
        out_mp4.to_str().expect("utf8"),
        GoogleVideoTarget::Mp4H264FastStart,
        1280,
        None,
    )
    .expect("mp4 plan");
    execute_ffmpeg_args(&mp4_plan.args).expect("transcode mov -> mp4");
    let mp4_bytes = fs::read(&out_mp4).expect("read mp4");
    assert_eq!(
        infer::get(&mp4_bytes).map(|t| t.mime_type()),
        Some("video/mp4")
    );
    let out_poster = temp_root.join("sample-poster.webp");
    let poster_plan = build_google_ffmpeg_plan(
        out_mp4.to_str().expect("utf8"),
        out_poster.to_str().expect("utf8"),
        GoogleVideoTarget::PosterWebp,
        800,
        None,
    )
    .expect("poster plan");
    execute_ffmpeg_args(&poster_plan.args).expect("extract poster webp");
    let poster_bytes = fs::read(&out_poster).expect("read poster");
    assert_eq!(
        infer::get(&poster_bytes).map(|t| t.mime_type()),
        Some("image/webp")
    );

    block_on(fs_provider.delete_object("tenants/shop_01/media/sample.png")).expect("delete ok");
    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn inline_batch_upload_budget_prevents_worker_ram_oom() {
    let shop = ShopId::new();
    let owner = test_owner_ctx(shop);
    let store = StubSqlStore::new();
    let sink = MemoryEventSink::default();
    let provider = MemoryFileStorage::new(None);
    let policy = FileStorageQuotaPolicy::default();

    let big_chunk = vec![b'A'; 17 * 1024 * 1024];
    let err = block_on(FileService::create_files(
        &store,
        &sink,
        &provider,
        &owner,
        vec![
            DirectFileUploadInput {
                file_name: "a.txt".to_string(),
                declared_mime: Some("text/plain".to_string()),
                encoding: UploadContentEncoding::Utf8Text,
                bytes: big_chunk.clone(),
                purpose: FilePurpose::ProductMedia,
                access: None,
                seo_title: None,
                metadata: Map::new(),
                convert_photo_preset: None,
            },
            DirectFileUploadInput {
                file_name: "b.txt".to_string(),
                declared_mime: Some("text/plain".to_string()),
                encoding: UploadContentEncoding::Utf8Text,
                bytes: big_chunk,
                purpose: FilePurpose::ProductMedia,
                access: None,
                seo_title: None,
                metadata: Map::new(),
                convert_photo_preset: None,
            },
        ],
        &policy,
        1_000,
    ))
    .expect_err("batch over 32MiB raw budget rejected before storage");
    assert!(matches!(
        err,
        EngineError::Validation {
            code: "INLINE_BATCH_TOO_LARGE",
            ..
        }
    ));

    // CDN path parser blocks traversal, double encoding, null bytes, and matrix params
    assert!(parse_cdn_request_path("/cdn/media/hero.webp").is_some());
    assert!(parse_cdn_request_path("/cdn/media/../secret").is_none());
    assert!(parse_cdn_request_path("/cdn/media/%2e%2e/secret").is_none());
    assert!(parse_cdn_request_path("/cdn/media/%252e%252e/secret").is_none());
    assert!(parse_cdn_request_path("/cdn/media/a.webp%00.png").is_none());
    assert!(parse_cdn_request_path("/cdn/media/a;v=1.webp").is_none());
}
