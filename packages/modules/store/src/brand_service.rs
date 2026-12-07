//! Storefront brand, legal, SEO, sender identity, and compliance profile service.

use crate::brand_models::{
    clean_json_object, clean_opt_email, clean_opt_gstin, clean_opt_media_or_policy_url,
    clean_opt_text, StoreBrandProfileDto, UpsertStoreBrandProfileInput,
};
use crate::brand_repository::{default_brand_dto, StoreBrandRepository};
use crate::company_repository::opt_text;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::sanitize::{sanitize_route_path_prefix, validate_e164_phone_basic};
use storeos_kernel::types::{EngineError, RequestContext, ShopId};
use storeos_mod_common::{commit_with_outbox, guard_read, guard_write, OutboxMutation};

pub struct StoreBrandService;

impl StoreBrandService {
    pub async fn get_brand_profile(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<StoreBrandProfileDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_brand", "read")?;
        Self::load_or_default(store, &ctx.shop_id, 0).await
    }

    pub(crate) async fn load_or_default(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        now_ms: i64,
    ) -> Result<StoreBrandProfileDto, EngineError> {
        Ok(StoreBrandRepository::find_by_shop_id(store, shop_id)
            .await?
            .unwrap_or_else(|| default_brand_dto(shop_id, now_ms)))
    }

    pub async fn upsert_brand_profile(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: UpsertStoreBrandProfileInput,
        now_ms: i64,
    ) -> Result<StoreBrandProfileDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "store_brand", "update")?;
        let existing = StoreBrandRepository::find_by_shop_id(store, &ctx.shop_id).await?;
        let cur = match existing {
            Some(ref found) => {
                if found.version != req.expected_version {
                    return Err(EngineError::Conflict {
                        message: format!(
                            "Stale store brand version: expected {}, found {}",
                            req.expected_version, found.version
                        ),
                    });
                }
                found.clone()
            }
            None => default_brand_dto(&ctx.shop_id, now_ms),
        };
        let is_insert = existing.is_none();

        let next_display = match req.display_name {
            Some(n) => clean_opt_text(Some(n), 120, "INVALID_BRAND_NAME")?.unwrap_or_default(),
            None => cur.display_name,
        };
        let next_tagline = clean_opt_text(req.tagline.or(cur.tagline), 240, "INVALID_TAGLINE")?;
        let next_logo = clean_opt_media_or_policy_url(req.logo_url.or(cur.logo_url), "INVALID_LOGO_URL")?;
        let next_dark_logo = clean_opt_media_or_policy_url(req.dark_logo_url.or(cur.dark_logo_url), "INVALID_DARK_LOGO_URL")?;
        let next_favicon = clean_opt_media_or_policy_url(req.favicon_url.or(cur.favicon_url), "INVALID_FAVICON_URL")?;
        let next_og = clean_opt_media_or_policy_url(req.social_og_image_url.or(cur.social_og_image_url), "INVALID_OG_IMAGE_URL")?;
        let next_kit = encode_obj(req.brand_kit.as_ref().unwrap_or(&cur.brand_kit))?;
        let next_home = match req.homepage_path {
            Some(ref p) => sanitize_route_path_prefix(p)?,
            None => cur.homepage_path,
        };
        let next_nav = serde_json::to_string(&req.navigation_menu.unwrap_or(cur.navigation_menu))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let next_footer = serde_json::to_string(&req.footer_menu.unwrap_or(cur.footer_menu))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let next_seo_title = clean_opt_text(req.seo_title.or(cur.seo_title), 160, "INVALID_SEO_TITLE")?;
        let next_seo_tpl = clean_opt_text(req.seo_title_template.or(cur.seo_title_template), 160, "INVALID_SEO_TITLE_TEMPLATE")?;
        let next_seo_desc = clean_opt_text(req.seo_description.or(cur.seo_description), 500, "INVALID_SEO_DESCRIPTION")?;
        let next_seo_kw = serde_json::to_string(&normalize_keywords(req.seo_keywords.unwrap_or(cur.seo_keywords)))
            .map_err(|e| EngineError::Permanent(e.to_string()))?;
        let next_schema = encode_obj(req.social_schema.as_ref().unwrap_or(&cur.social_schema))?;
        let next_head = clean_opt_text(req.custom_head_html.or(cur.custom_head_html), 8_192, "CUSTOM_HTML_TOO_LARGE")?;
        let next_foot_html = clean_opt_text(req.custom_footer_html.or(cur.custom_footer_html), 8_192, "CUSTOM_HTML_TOO_LARGE")?;
        let next_legal = clean_opt_text(req.legal_business_name.or(cur.legal_business_name), 160, "INVALID_LEGAL_NAME")?;
        let next_gstin = clean_opt_gstin(req.gstin.or(cur.gstin))?;
        let next_sup_email = clean_opt_email(req.support_email.or(cur.support_email), "INVALID_SUPPORT_EMAIL")?;
        let next_sup_phone = normalize_opt_phone(req.support_phone.or(cur.support_phone))?;
        let next_wa = normalize_opt_phone(req.whatsapp_number.or(cur.whatsapp_number))?;
        let next_addr = encode_obj(req.business_address.as_ref().unwrap_or(&cur.business_address))?;
        let next_social = encode_obj(req.social_links.as_ref().unwrap_or(&cur.social_links))?;
        let next_copy = clean_opt_text(req.copyright_text.or(cur.copyright_text), 240, "INVALID_COPYRIGHT")?;
        let next_priv = clean_opt_media_or_policy_url(req.privacy_policy_url.or(cur.privacy_policy_url), "INVALID_POLICY_URL")?;
        let next_terms = clean_opt_media_or_policy_url(req.terms_policy_url.or(cur.terms_policy_url), "INVALID_POLICY_URL")?;
        let next_ref = clean_opt_media_or_policy_url(req.refund_policy_url.or(cur.refund_policy_url), "INVALID_POLICY_URL")?;
        let next_ship = clean_opt_media_or_policy_url(req.shipping_policy_url.or(cur.shipping_policy_url), "INVALID_POLICY_URL")?;
        let next_griev = encode_obj(req.grievance_officer.as_ref().unwrap_or(&cur.grievance_officer))?;
        let next_from = clean_opt_email(req.default_from_email.or(cur.default_from_email), "INVALID_FROM_EMAIL")?;
        let next_from_name = clean_opt_text(req.default_from_name.or(cur.default_from_name), 120, "INVALID_FROM_NAME")?;
        let next_reply = clean_opt_email(req.reply_to_email.or(cur.reply_to_email), "INVALID_REPLY_TO_EMAIL")?;
        let next_bcc = clean_opt_email(req.bcc_email.or(cur.bcc_email), "INVALID_BCC_EMAIL")?;
        let next_email_theme = encode_obj(req.email_branding.as_ref().unwrap_or(&cur.email_branding))?;
        let next_cdn = clean_opt_media_or_policy_url(req.cdn_base_url.or(cur.cdn_base_url), "INVALID_CDN_URL")?;
        let next_robots_mode = req.robots_txt_mode.unwrap_or(cur.robots_txt_mode);
        let next_robots = clean_opt_text(req.custom_robots_txt.or(cur.custom_robots_txt), 4_096, "CUSTOM_ROBOTS_TOO_LARGE")?;
        let next_llms = clean_opt_text(req.llms_txt_override.or(cur.llms_txt_override), 8_192, "LLMS_TXT_TOO_LARGE")?;

        let stmt = if is_insert {
            SqlStmt::new(
                "INSERT INTO store_brand_profiles
                 (shop_id, display_name, tagline, logo_url, dark_logo_url, favicon_url, social_og_image_url,
                  brand_kit_json, homepage_path, navigation_menu_json, footer_menu_json, seo_title, seo_title_template,
                  seo_description, seo_keywords_json, social_schema_json, custom_head_html, custom_footer_html,
                  legal_business_name, gstin, support_email, support_phone, whatsapp_number, business_address_json,
                  social_links_json, copyright_text, privacy_policy_url, terms_policy_url, refund_policy_url,
                  shipping_policy_url, grievance_officer_json, default_from_email, default_from_name, reply_to_email,
                  bcc_email, email_branding_json, cdn_base_url, robots_txt_mode, custom_robots_txt, llms_txt_override,
                  version, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
                vec![
                    (&ctx.shop_id).into(),
                    next_display.into(),
                    opt_text(next_tagline.as_deref()),
                    opt_text(next_logo.as_deref()),
                    opt_text(next_dark_logo.as_deref()),
                    opt_text(next_favicon.as_deref()),
                    opt_text(next_og.as_deref()),
                    next_kit.into(),
                    next_home.into(),
                    next_nav.into(),
                    next_footer.into(),
                    opt_text(next_seo_title.as_deref()),
                    opt_text(next_seo_tpl.as_deref()),
                    opt_text(next_seo_desc.as_deref()),
                    next_seo_kw.into(),
                    next_schema.into(),
                    opt_text(next_head.as_deref()),
                    opt_text(next_foot_html.as_deref()),
                    opt_text(next_legal.as_deref()),
                    opt_text(next_gstin.as_deref()),
                    opt_text(next_sup_email.as_deref()),
                    opt_text(next_sup_phone.as_deref()),
                    opt_text(next_wa.as_deref()),
                    next_addr.into(),
                    next_social.into(),
                    opt_text(next_copy.as_deref()),
                    opt_text(next_priv.as_deref()),
                    opt_text(next_terms.as_deref()),
                    opt_text(next_ref.as_deref()),
                    opt_text(next_ship.as_deref()),
                    next_griev.into(),
                    opt_text(next_from.as_deref()),
                    opt_text(next_from_name.as_deref()),
                    opt_text(next_reply.as_deref()),
                    opt_text(next_bcc.as_deref()),
                    next_email_theme.into(),
                    opt_text(next_cdn.as_deref()),
                    next_robots_mode.as_str().into(),
                    opt_text(next_robots.as_deref()),
                    opt_text(next_llms.as_deref()),
                    now_ms.into(),
                ],
            )
        } else {
            SqlStmt::new(
                "UPDATE store_brand_profiles SET
                    display_name = ?, tagline = ?, logo_url = ?, dark_logo_url = ?, favicon_url = ?, social_og_image_url = ?,
                    brand_kit_json = ?, homepage_path = ?, navigation_menu_json = ?, footer_menu_json = ?, seo_title = ?,
                    seo_title_template = ?, seo_description = ?, seo_keywords_json = ?, social_schema_json = ?,
                    custom_head_html = ?, custom_footer_html = ?, legal_business_name = ?, gstin = ?, support_email = ?,
                    support_phone = ?, whatsapp_number = ?, business_address_json = ?, social_links_json = ?,
                    copyright_text = ?, privacy_policy_url = ?, terms_policy_url = ?, refund_policy_url = ?,
                    shipping_policy_url = ?, grievance_officer_json = ?, default_from_email = ?, default_from_name = ?,
                    reply_to_email = ?, bcc_email = ?, email_branding_json = ?, cdn_base_url = ?, robots_txt_mode = ?,
                    custom_robots_txt = ?, llms_txt_override = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND version = ?",
                vec![
                    next_display.into(),
                    opt_text(next_tagline.as_deref()),
                    opt_text(next_logo.as_deref()),
                    opt_text(next_dark_logo.as_deref()),
                    opt_text(next_favicon.as_deref()),
                    opt_text(next_og.as_deref()),
                    next_kit.into(),
                    next_home.into(),
                    next_nav.into(),
                    next_footer.into(),
                    opt_text(next_seo_title.as_deref()),
                    opt_text(next_seo_tpl.as_deref()),
                    opt_text(next_seo_desc.as_deref()),
                    next_seo_kw.into(),
                    next_schema.into(),
                    opt_text(next_head.as_deref()),
                    opt_text(next_foot_html.as_deref()),
                    opt_text(next_legal.as_deref()),
                    opt_text(next_gstin.as_deref()),
                    opt_text(next_sup_email.as_deref()),
                    opt_text(next_sup_phone.as_deref()),
                    opt_text(next_wa.as_deref()),
                    next_addr.into(),
                    next_social.into(),
                    opt_text(next_copy.as_deref()),
                    opt_text(next_priv.as_deref()),
                    opt_text(next_terms.as_deref()),
                    opt_text(next_ref.as_deref()),
                    opt_text(next_ship.as_deref()),
                    next_griev.into(),
                    opt_text(next_from.as_deref()),
                    opt_text(next_from_name.as_deref()),
                    opt_text(next_reply.as_deref()),
                    opt_text(next_bcc.as_deref()),
                    next_email_theme.into(),
                    opt_text(next_cdn.as_deref()),
                    next_robots_mode.as_str().into(),
                    opt_text(next_robots.as_deref()),
                    opt_text(next_llms.as_deref()),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    req.expected_version.into(),
                ],
            )
        };

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named("store_brand.updated", serde_json::json!({ "shop_id": ctx.shop_id })),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: "Concurrent modification on store brand profile".to_string(),
            });
        }
        Self::get_brand_profile(store, ctx).await
    }
}

fn encode_obj(obj: &Map<String, Value>) -> Result<String, EngineError> {
    clean_json_object(obj)
}

fn normalize_keywords(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .take(32)
        .collect()
}

fn normalize_opt_phone(raw: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(validate_e164_phone_basic(&s)?))
}
