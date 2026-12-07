//! XML-escaped Sitemap, GEO `/llms.txt`, Google Merchant / Meta Catalog RSS 2.0 XML,
//! and Video Sitemap XML feed builders for `storeos-sales-channel`.

use crate::models::{CatalogFeedItem, VideoSitemapEntry};
use storeos_kernel::security::sanitize::normalize_and_verify_host;
use storeos_kernel::types::{CurrencyCode, EngineError};
use storeos_mod_common::{escape_xml, require_non_empty, sanitize_safe_image_url, sanitize_slug};

pub struct ChannelFeedService;

impl ChannelFeedService {
    pub fn build_sitemap_xml(hostname: &str, slug_paths: &[&str]) -> Result<String, EngineError> {
        let clean_host = normalize_and_verify_host(hostname)?;
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
        );
        for raw_path in slug_paths {
            let clean_path = raw_path.trim().trim_start_matches('/');
            if clean_path.contains("..")
                || clean_path
                    .bytes()
                    .any(|b| b.is_ascii_control() || matches!(b, b'<' | b'>' | b' ' | b'\\'))
            {
                continue;
            }
            xml.push_str("  <url><loc>https://");
            xml.push_str(&escape_xml(&clean_host));
            xml.push('/');
            xml.push_str(&escape_xml(clean_path));
            xml.push_str("</loc></url>\n");
        }
        xml.push_str("</urlset>");
        Ok(xml)
    }

    pub fn build_llms_txt(
        store_name: &str,
        hostname: &str,
        top_collections: &[(&str, &str)],
    ) -> Result<String, EngineError> {
        let clean_host = normalize_and_verify_host(hostname)?;
        let clean_name = sanitize_markdown_inline(
            &require_non_empty(store_name, "INVALID_STORE_NAME", "Store name", 96)?,
        );
        let mut out = format!(
            "# {clean_name}\n> Official store catalog for https://{clean_host}\n\n## Collections\n"
        );
        for (title, path) in top_collections {
            let safe_path = path.trim().trim_start_matches('/');
            if safe_path.contains("..")
                || safe_path.bytes().any(|b| {
                    b.is_ascii_control()
                        || matches!(b, b'(' | b')' | b' ' | b'<' | b'>' | b'"' | b'\'' | b'\\')
                })
            {
                continue;
            }
            let safe_title = sanitize_markdown_inline(title);
            out.push_str(&format!("- [{safe_title}](https://{clean_host}/{safe_path})\n"));
        }
        out.push_str(&format!("\n## Feeds\n- [Sitemap](https://{clean_host}/sitemap.xml)\n"));
        Ok(out)
    }

    pub fn build_merchant_catalog_xml(
        store_name: &str,
        hostname: &str,
        items: &[CatalogFeedItem],
    ) -> Result<String, EngineError> {
        let clean_host = normalize_and_verify_host(hostname)?;
        let clean_store = require_non_empty(store_name, "INVALID_STORE_NAME", "Store name", 96)?;
        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss xmlns:g=\"http://base.google.com/ns/1.0\" version=\"2.0\">\n<channel>\n  <title>{}</title>\n  <link>https://{}</link>\n",
            escape_xml(&clean_store),
            escape_xml(&clean_host),
        );
        for item in items.iter().take(500) {
            if item.price_paise < 0 {
                continue;
            }
            let Ok(slug) = sanitize_slug(&item.handle, "INVALID_HANDLE", 120) else {
                continue;
            };
            let Ok(safe_img) = sanitize_safe_image_url(&item.image_url, "INVALID_FEED_IMAGE")
            else {
                continue;
            };
            let cur_code = CurrencyCode::parse(&item.currency).unwrap_or(CurrencyCode::INR);
            let formatted = cur_code.format_minor_amount(item.price_paise)?;
            let price_str = format!("{formatted} {}", cur_code.as_str());
            let avail = if item.in_stock {
                "in_stock"
            } else {
                "out_of_stock"
            };
            let video_tag = match item.video_url.as_deref() {
                Some(raw_vid) => match sanitize_safe_image_url(raw_vid, "INVALID_FEED_VIDEO") {
                    Ok(safe_vid) => format!(
                        "\n    <g:video_link>{}</g:video_link>",
                        escape_xml(&resolve_feed_url(&clean_host, &safe_vid))
                    ),
                    Err(_) => String::new(),
                },
                None => String::new(),
            };
            xml.push_str(&format!(
                "  <item>\n    <g:id>{}</g:id>\n    <g:title>{}</g:title>\n    <g:description>{}</g:description>\n    <g:link>https://{}/products/{}</g:link>\n    <g:image_link>{}</g:image_link>{}\n    <g:availability>{}</g:availability>\n    <g:price>{price_str}</g:price>\n    <g:brand>{}</g:brand>\n  </item>\n",
                escape_xml(item.id.trim()),
                escape_xml(item.title.trim()),
                escape_xml(item.description.trim()),
                escape_xml(&clean_host),
                escape_xml(&slug),
                escape_xml(&resolve_feed_url(&clean_host, &safe_img)),
                video_tag,
                avail,
                escape_xml(item.brand.trim()),
            ));
        }
        xml.push_str("</channel>\n</rss>");
        Ok(xml)
    }

    pub fn build_video_sitemap_xml(
        hostname: &str,
        entries: &[VideoSitemapEntry],
    ) -> Result<String, EngineError> {
        let clean_host = normalize_and_verify_host(hostname)?;
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:video=\"http://www.google.com/schemas/sitemap-video/1.1\">\n",
        );
        for entry in entries.iter().take(500) {
            let safe_path = entry.page_path.trim().trim_start_matches('/');
            if safe_path.contains("..")
                || safe_path
                    .bytes()
                    .any(|b| b.is_ascii_control() || matches!(b, b'<' | b'>' | b'"' | b'\'' | b'\\' | b' '))
            {
                continue;
            }
            let Ok(thumb) = sanitize_safe_image_url(&entry.thumbnail_url, "INVALID_THUMB_URL")
            else {
                continue;
            };
            let Ok(content) = sanitize_safe_image_url(&entry.content_url, "INVALID_VIDEO_URL")
            else {
                continue;
            };
            let dur_xml = entry
                .duration_secs
                .filter(|&d| d > 0 && d <= 28_800)
                .map(|d| format!("\n      <video:duration>{d}</video:duration>"))
                .unwrap_or_default();
            xml.push_str(&format!(
                "  <url>\n    <loc>https://{}/{}</loc>\n    <video:video>\n      <video:thumbnail_loc>{}</video:thumbnail_loc>\n      <video:title>{}</video:title>\n      <video:description>{}</video:description>\n      <video:content_loc>{}</video:content_loc>{}\n    </video:video>\n  </url>\n",
                escape_xml(&clean_host),
                escape_xml(safe_path),
                escape_xml(&resolve_feed_url(&clean_host, &thumb)),
                escape_xml(entry.title.trim()),
                escape_xml(entry.description.trim()),
                escape_xml(&resolve_feed_url(&clean_host, &content)),
                dur_xml,
            ));
        }
        xml.push_str("</urlset>");
        Ok(xml)
    }

    /// Generates tenant `robots.txt` blocking crawling (`Disallow: /`) on non-canonical or private storefronts.
    pub fn build_robots_txt(
        hostname: &str,
        is_canonical_domain: bool,
        is_private_store: bool,
        custom_robots_txt: Option<&str>,
    ) -> Result<String, EngineError> {
        let clean_host = normalize_and_verify_host(hostname)?;
        if !is_canonical_domain || is_private_store {
            return Ok("User-agent: *\nDisallow: /\n".to_string());
        }
        if let Some(custom) = custom_robots_txt.map(str::trim).filter(|s| !s.is_empty()) {
            if custom.len() > 8_192
                || custom
                    .bytes()
                    .any(|b| b.is_ascii_control() && !matches!(b, b'\n' | b'\r' | b'\t'))
            {
                return Err(EngineError::Validation {
                    code: "INVALID_ROBOTS_TXT",
                    message: "Custom robots.txt exceeds 8192 bytes or contains invalid control bytes"
                        .to_string(),
                });
            }
            return Ok(format!("{custom}\n"));
        }
        Ok(format!(
            "User-agent: *\nAllow: /\nDisallow: /checkout\nDisallow: /cart\nDisallow: /account\nDisallow: /admin\nDisallow: /api\nSitemap: https://{clean_host}/sitemap.xml\n"
        ))
    }
}

fn resolve_feed_url(clean_host: &str, safe_url: &str) -> String {
    if safe_url.starts_with('/') {
        format!("https://{clean_host}{safe_url}")
    } else {
        safe_url.to_string()
    }
}

fn sanitize_markdown_inline(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '[' | ']' | '(' | ')' | '<' | '>'))
        .collect()
}
