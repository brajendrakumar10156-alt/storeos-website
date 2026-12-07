//! Pluggable pure-Rust WASM-safe email, WhatsApp, SMS, and forwarding provider adapters.

pub mod custom_and_sms;
pub mod dlr_parsers;
pub mod email_apis;
pub mod relay_and_otp;
pub mod traits;

pub use custom_and_sms::{
    prepare_custom_bridge_dispatch, prepare_fast2sms_dispatch, prepare_twilio_sms_dispatch,
};
pub use dlr_parsers::parse_provider_webhook_feedback;
pub use email_apis::{
    build_resend_domain_create_request, build_resend_domain_verify_request,
    parse_resend_webhook_feedback, prepare_elastic_email_dispatch, prepare_resend_dispatch,
    prepare_ses_v2_dispatch, prepare_zeptomail_dispatch,
};
pub use relay_and_otp::{
    prepare_brevo_dispatch, prepare_cf_email_routing_dispatch, prepare_kumomta_dispatch,
    prepare_local_stub_dispatch, prepare_meta_whatsapp_dispatch, prepare_msg91_otp_dispatch,
    prepare_sendgrid_dispatch,
};
pub use traits::{
    prepare_provider_dispatch, CustomBridgeDispatchSpec, DispatchEnvelope, DltDispatchMeta,
    MemoryNotificationTransport, NotificationHttpTransport, PlatformSecretsMap,
    PreparedHttpDispatch, ResolvedInlineAttachment, WebhookBounceFeedback, WebhookDisposition,
    WhatsappTemplatePayload,
};
