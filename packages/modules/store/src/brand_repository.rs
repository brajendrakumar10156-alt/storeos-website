//! SQLite / D1 repository & row decoders for `store_brand_profiles`.

use crate::brand_models::{RobotsTxtMode, StoreBrandProfileDto};
use serde_json::{Map, Value};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::{row_i64, row_json_map, row_opt_str, row_str};

pub struct StoreBrandRepository;

impl StoreBrandRepository {
    pub async fn find_by_shop_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Option<StoreBrandProfileDto>, EngineError> {
        let opt = store
            .query_one_opt(
                "SELECT * FROM store_brand_profiles WHERE shop_id = ? LIMIT 1",
                vec![shop_id.into()],
            )
            .await?;
        opt.map(|r| decode_brand_row(shop_id, &r)).transpose()
    }
}

pub fn default_brand_dto(shop_id: &ShopId, now_ms: i64) -> StoreBrandProfileDto {
    StoreBrandProfileDto {
        shop_id: shop_id.clone(),
        display_name: String::new(),
        tagline: None,
        logo_url: None,
        dark_logo_url: None,
        favicon_url: None,
        social_og_image_url: None,
        brand_kit: Map::new(),
        homepage_path: "/".to_string(),
        navigation_menu: Vec::new(),
        footer_menu: Vec::new(),
        seo_title: None,
        seo_title_template: None,
        seo_description: None,
        seo_keywords: Vec::new(),
        social_schema: Map::new(),
        custom_head_html: None,
        custom_footer_html: None,
        legal_business_name: None,
        gstin: None,
        support_email: None,
        support_phone: None,
        whatsapp_number: None,
        business_address: Map::new(),
        social_links: Map::new(),
        copyright_text: None,
        privacy_policy_url: None,
        terms_policy_url: None,
        refund_policy_url: None,
        shipping_policy_url: None,
        grievance_officer: Map::new(),
        default_from_email: None,
        default_from_name: None,
        reply_to_email: None,
        bcc_email: None,
        email_branding: Map::new(),
        cdn_base_url: None,
        robots_txt_mode: RobotsTxtMode::Auto,
        custom_robots_txt: None,
        llms_txt_override: None,
        version: 1,
        updated_at_ms: now_ms,
    }
}

pub fn decode_brand_row(
    shop_id: &ShopId,
    row: &Map<String, Value>,
) -> Result<StoreBrandProfileDto, EngineError> {
    let parse_vec_val = |col: &str| -> Result<Vec<Value>, EngineError> {
        let s = row_str(row, col)?;
        serde_json::from_str(&s).map_err(|e| EngineError::Permanent(e.to_string()))
    };
    let parse_vec_str = |col: &str| -> Result<Vec<String>, EngineError> {
        let s = row_str(row, col)?;
        serde_json::from_str(&s).map_err(|e| EngineError::Permanent(e.to_string()))
    };
    Ok(StoreBrandProfileDto {
        shop_id: shop_id.clone(),
        display_name: row_str(row, "display_name")?,
        tagline: row_opt_str(row, "tagline"),
        logo_url: row_opt_str(row, "logo_url"),
        dark_logo_url: row_opt_str(row, "dark_logo_url"),
        favicon_url: row_opt_str(row, "favicon_url"),
        social_og_image_url: row_opt_str(row, "social_og_image_url"),
        brand_kit: row_json_map(row, "brand_kit_json").unwrap_or_default(),
        homepage_path: row_str(row, "homepage_path")?,
        navigation_menu: parse_vec_val("navigation_menu_json")?,
        footer_menu: parse_vec_val("footer_menu_json")?,
        seo_title: row_opt_str(row, "seo_title"),
        seo_title_template: row_opt_str(row, "seo_title_template"),
        seo_description: row_opt_str(row, "seo_description"),
        seo_keywords: parse_vec_str("seo_keywords_json")?,
        social_schema: row_json_map(row, "social_schema_json").unwrap_or_default(),
        custom_head_html: row_opt_str(row, "custom_head_html"),
        custom_footer_html: row_opt_str(row, "custom_footer_html"),
        legal_business_name: row_opt_str(row, "legal_business_name"),
        gstin: row_opt_str(row, "gstin"),
        support_email: row_opt_str(row, "support_email"),
        support_phone: row_opt_str(row, "support_phone"),
        whatsapp_number: row_opt_str(row, "whatsapp_number"),
        business_address: row_json_map(row, "business_address_json").unwrap_or_default(),
        social_links: row_json_map(row, "social_links_json").unwrap_or_default(),
        copyright_text: row_opt_str(row, "copyright_text"),
        privacy_policy_url: row_opt_str(row, "privacy_policy_url"),
        terms_policy_url: row_opt_str(row, "terms_policy_url"),
        refund_policy_url: row_opt_str(row, "refund_policy_url"),
        shipping_policy_url: row_opt_str(row, "shipping_policy_url"),
        grievance_officer: row_json_map(row, "grievance_officer_json").unwrap_or_default(),
        default_from_email: row_opt_str(row, "default_from_email"),
        default_from_name: row_opt_str(row, "default_from_name"),
        reply_to_email: row_opt_str(row, "reply_to_email"),
        bcc_email: row_opt_str(row, "bcc_email"),
        email_branding: row_json_map(row, "email_branding_json").unwrap_or_default(),
        cdn_base_url: row_opt_str(row, "cdn_base_url"),
        robots_txt_mode: RobotsTxtMode::parse(&row_str(row, "robots_txt_mode")?)?,
        custom_robots_txt: row_opt_str(row, "custom_robots_txt"),
        llms_txt_override: row_opt_str(row, "llms_txt_override"),
        version: row_i64(row, "version")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}
