//! Brand, SEO, legal, grievance officer, mail sender, and robots/llms DTOs & validators.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{EngineError, ShopId};
use storeos_mod_common::{
    clean_metadata_map, sanitize_route_path, sanitize_safe_image_url, validate_email_basic,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RobotsTxtMode {
    #[default]
    Auto,
    Custom,
}

impl RobotsTxtMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Custom => "CUSTOM",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "AUTO" => Ok(Self::Auto),
            "CUSTOM" => Ok(Self::Custom),
            _ => Err(EngineError::Validation {
                code: "INVALID_ROBOTS_MODE",
                message: format!("Unknown robots_txt_mode '{raw}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoreBrandProfileDto {
    pub shop_id: ShopId,
    pub display_name: String,
    pub tagline: Option<String>,
    pub logo_url: Option<String>,
    pub dark_logo_url: Option<String>,
    pub favicon_url: Option<String>,
    pub social_og_image_url: Option<String>,
    pub brand_kit: Map<String, Value>,
    pub homepage_path: String,
    pub navigation_menu: Vec<Value>,
    pub footer_menu: Vec<Value>,
    pub seo_title: Option<String>,
    pub seo_title_template: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Vec<String>,
    pub social_schema: Map<String, Value>,
    pub custom_head_html: Option<String>,
    pub custom_footer_html: Option<String>,
    pub legal_business_name: Option<String>,
    pub gstin: Option<String>,
    pub support_email: Option<String>,
    pub support_phone: Option<String>,
    pub whatsapp_number: Option<String>,
    pub business_address: Map<String, Value>,
    pub social_links: Map<String, Value>,
    pub copyright_text: Option<String>,
    pub privacy_policy_url: Option<String>,
    pub terms_policy_url: Option<String>,
    pub refund_policy_url: Option<String>,
    pub shipping_policy_url: Option<String>,
    pub grievance_officer: Map<String, Value>,
    pub default_from_email: Option<String>,
    pub default_from_name: Option<String>,
    pub reply_to_email: Option<String>,
    pub bcc_email: Option<String>,
    pub email_branding: Map<String, Value>,
    pub cdn_base_url: Option<String>,
    pub robots_txt_mode: RobotsTxtMode,
    pub custom_robots_txt: Option<String>,
    pub llms_txt_override: Option<String>,
    pub version: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UpsertStoreBrandProfileInput {
    pub expected_version: i64,
    pub display_name: Option<String>,
    pub tagline: Option<String>,
    pub logo_url: Option<String>,
    pub dark_logo_url: Option<String>,
    pub favicon_url: Option<String>,
    pub social_og_image_url: Option<String>,
    pub brand_kit: Option<Map<String, Value>>,
    pub homepage_path: Option<String>,
    pub navigation_menu: Option<Vec<Value>>,
    pub footer_menu: Option<Vec<Value>>,
    pub seo_title: Option<String>,
    pub seo_title_template: Option<String>,
    pub seo_description: Option<String>,
    pub seo_keywords: Option<Vec<String>>,
    pub social_schema: Option<Map<String, Value>>,
    pub custom_head_html: Option<String>,
    pub custom_footer_html: Option<String>,
    pub legal_business_name: Option<String>,
    pub gstin: Option<String>,
    pub support_email: Option<String>,
    pub support_phone: Option<String>,
    pub whatsapp_number: Option<String>,
    pub business_address: Option<Map<String, Value>>,
    pub social_links: Option<Map<String, Value>>,
    pub copyright_text: Option<String>,
    pub privacy_policy_url: Option<String>,
    pub terms_policy_url: Option<String>,
    pub refund_policy_url: Option<String>,
    pub shipping_policy_url: Option<String>,
    pub grievance_officer: Option<Map<String, Value>>,
    pub default_from_email: Option<String>,
    pub default_from_name: Option<String>,
    pub reply_to_email: Option<String>,
    pub bcc_email: Option<String>,
    pub email_branding: Option<Map<String, Value>>,
    pub cdn_base_url: Option<String>,
    pub robots_txt_mode: Option<RobotsTxtMode>,
    pub custom_robots_txt: Option<String>,
    pub llms_txt_override: Option<String>,
}

pub fn clean_opt_text(raw: Option<String>, max_len: usize, code: &'static str) -> Result<Option<String>, EngineError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > max_len {
        return Err(EngineError::Validation {
            code,
            message: format!("Text field exceeds {max_len} bytes"),
        });
    }
    Ok(Some(trimmed.to_string()))
}

pub fn clean_opt_media_or_policy_url(raw: Option<String>, code: &'static str) -> Result<Option<String>, EngineError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('/') {
        let safe = sanitize_route_path(trimmed, code)?;
        return Ok(Some(safe));
    }
    Ok(Some(sanitize_safe_image_url(trimmed, code)?))
}

pub fn clean_opt_email(raw: Option<String>, code: &'static str) -> Result<Option<String>, EngineError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(validate_email_basic(&s, code)?))
}

pub fn clean_opt_gstin(raw: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let upper = s.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return Ok(None);
    }
    if upper.len() != 15 || !upper.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(EngineError::Validation {
            code: "INVALID_GSTIN",
            message: "GSTIN must be 15 alphanumeric characters".to_string(),
        });
    }
    Ok(Some(upper))
}

pub fn clean_json_object(obj: &Map<String, Value>) -> Result<String, EngineError> {
    let (_, json) = clean_metadata_map(Some(obj.clone()))?;
    Ok(json)
}
