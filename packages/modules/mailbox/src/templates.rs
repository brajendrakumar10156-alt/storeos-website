//! Sandboxed `minijinja` bilingual template renderer (auto-HTML escaping)
//! with built-in OTP, GST Invoice, Order Confirmation, Tracking, and Reply-Bridge templates.

use crate::models::NotificationTemplateDto;
use minijinja::{AutoEscape, Environment, Value as JinjaValue};
use serde_json::{Map, Value};
use storeos_kernel::types::EngineError;

pub struct RenderedMessage {
    pub subject: String,
    pub html_body: String,
    pub text_body: String,
}

#[derive(Clone, Debug)]
pub struct BuiltinTemplateSpec {
    pub key: &'static str,
    pub subject: &'static str,
    pub html: &'static str,
    pub text: &'static str,
}

const BUILTIN_TEMPLATES: &[BuiltinTemplateSpec] = &[
    BuiltinTemplateSpec {
        key: "auth_login_otp",
        subject: "{{ store_name }} login OTP: {{ otp_code }}",
        html: "<p>Your login verification code for <strong>{{ store_name }}</strong> is <code>{{ otp_code }}</code>. Valid for {{ ttl_minutes | default(10) }} minutes.</p>",
        text: "Your login verification code for {{ store_name }} is {{ otp_code }}. Valid for {{ ttl_minutes | default(10) }} minutes.",
    },
    BuiltinTemplateSpec {
        key: "auth_password_reset",
        subject: "Reset your {{ store_name | default('StoreOS') }} password",
        html: "<p>Use verification code <code>{{ otp_code }}</code> to reset your password on <strong>{{ store_name | default('StoreOS') }}</strong>.</p>",
        text: "Use verification code {{ otp_code }} to reset your password on {{ store_name | default('StoreOS') }}.",
    },
    BuiltinTemplateSpec {
        key: "buyer_cod_otp",
        subject: "Confirm COD order #{{ order_number }} on {{ store_name }}",
        html: "<p>Enter OTP <strong>{{ otp_code }}</strong> to verify your Cash-on-Delivery order #{{ order_number }}.</p>",
        text: "Enter OTP {{ otp_code }} to verify your Cash-on-Delivery order #{{ order_number }}.",
    },
    BuiltinTemplateSpec {
        key: "order_confirmed",
        subject: "Order #{{ order_number }} confirmed - {{ store_name }}",
        html: "<p>Thank you {{ customer_name | default('Customer') }}! Order #{{ order_number }} (Total {{ total_display }}) is confirmed.</p>",
        text: "Thank you {{ customer_name | default('Customer') }}! Order #{{ order_number }} (Total {{ total_display }}) is confirmed.",
    },
    BuiltinTemplateSpec {
        key: "gst_invoice_ready",
        subject: "GST Tax Invoice #{{ invoice_number }} for Order #{{ order_number }}",
        html: "<p>Your GST invoice #{{ invoice_number }} for order #{{ order_number }} is attached or ready to view.</p>",
        text: "Your GST invoice #{{ invoice_number }} for order #{{ order_number }} is ready.",
    },
    BuiltinTemplateSpec {
        key: "shipment_tracking",
        subject: "Order #{{ order_number }} shipped via {{ courier_name | default('Express') }}",
        html: "<p>Tracking AWB: <strong>{{ awb_number }}</strong> for order #{{ order_number }}.</p>",
        text: "Order #{{ order_number }} shipped via {{ courier_name | default('Express') }}. AWB: {{ awb_number }}.",
    },
    BuiltinTemplateSpec {
        key: "support_reply",
        subject: "{{ subject }}",
        html: "<div>{{ body_html | safe }}</div><hr><small>Replying regarding ticket {{ thread_id }}</small>",
        text: "{{ body_text }}\n--\nTicket: {{ thread_id }}",
    },
];

pub fn lookup_builtin_template(key: &str) -> Option<&'static BuiltinTemplateSpec> {
    let norm = key.trim().to_ascii_lowercase();
    BUILTIN_TEMPLATES.iter().find(|t| t.key == norm)
}

pub fn render_notification_template(
    custom_tpl: Option<&NotificationTemplateDto>,
    template_key: &str,
    variables: &Map<String, Value>,
) -> Result<RenderedMessage, EngineError> {
    let (subj_tpl, html_tpl, text_tpl) = if let Some(c) = custom_tpl {
        (
            c.subject_tpl.as_str(),
            c.html_tpl.as_str(),
            c.text_tpl.as_str(),
        )
    } else if let Some(b) = lookup_builtin_template(template_key) {
        (b.subject, b.html, b.text)
    } else {
        return Err(EngineError::NotFound {
            entity: "notification_template".to_string(),
            id: template_key.to_string(),
        });
    };

    let ctx = json_map_to_jinja(variables);

    let mut plain_env = Environment::new();
    plain_env.set_recursion_limit(64);
    plain_env.set_auto_escape_callback(|_| AutoEscape::None);
    let subject = plain_env
        .render_str(subj_tpl, ctx.clone())
        .map_err(|e| EngineError::Validation {
            code: "TEMPLATE_RENDER_ERROR",
            message: format!("Subject template error: {e}"),
        })?
        .replace(['\r', '\n'], " ")
        .trim()
        .to_string();
    let text_body = plain_env
        .render_str(text_tpl, ctx.clone())
        .map_err(|e| EngineError::Validation {
            code: "TEMPLATE_RENDER_ERROR",
            message: format!("Text template error: {e}"),
        })?;

    let mut html_env = Environment::new();
    html_env.set_recursion_limit(64);
    html_env.set_auto_escape_callback(|_| AutoEscape::Html);
    let html_body = html_env
        .render_str(html_tpl, ctx)
        .map_err(|e| EngineError::Validation {
            code: "TEMPLATE_RENDER_ERROR",
            message: format!("HTML template error: {e}"),
        })?;

    Ok(RenderedMessage {
        subject,
        html_body,
        text_body,
    })
}

pub(crate) fn json_map_to_jinja(map: &Map<String, Value>) -> JinjaValue {
    JinjaValue::from_pairs(map.iter().map(|(k, v)| (k.as_str(), json_val_to_jinja(v))))
}

fn json_val_to_jinja(val: &Value) -> JinjaValue {
    match val {
        Value::Null => JinjaValue::from(()),
        Value::Bool(b) => JinjaValue::from(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                JinjaValue::from(i)
            } else if let Some(u) = n.as_u64() {
                JinjaValue::from(u)
            } else {
                JinjaValue::from(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => JinjaValue::from(s.as_str()),
        Value::Array(arr) => JinjaValue::from(arr.iter().map(json_val_to_jinja).collect::<Vec<_>>()),
        Value::Object(obj) => json_map_to_jinja(obj),
    }
}
