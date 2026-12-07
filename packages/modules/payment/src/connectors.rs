//! Modular multi-gateway connector directory + resolver supporting South Asia (`Razorpay`,
//! `PhonePe`, `Paytm`, `Cashfree`, `Easebuzz`, `bKash`, `SSLCommerz`, `COD`), Global (`Stripe`,
//! `Adyen`, `PayPal`), and declarative `custom:*` Universal gateways.

pub mod adyen;
pub mod bkash;
pub mod cashfree;
pub mod cod;
pub mod easebuzz;
pub mod paypal;
pub mod paytm;
pub mod phonepe;
pub mod razorpay;
pub mod sslcommerz;
pub mod stripe;
pub mod traits;
pub mod universal;

use crate::models::{GatewayCode, UniversalGatewayBlueprintDto};
use storeos_kernel::types::EngineError;
pub use traits::{
    ConnectorCredentials, GatewayAmountFormat, GatewayCaptureRequest, GatewayHttpRequest,
    GatewayHttpResponse, GatewayPaymentRequest, GatewayRefundRequest, GatewaySyncRequest,
    GatewayVoidRequest, IncomingWebhookInput, ParsedGatewayPayment, PaymentGatewayConnector,
    VerifiedWebhookEvent, WebhookDomainKind,
};

static RAZORPAY: razorpay::RazorpayConnector = razorpay::RazorpayConnector;
static PHONEPE: phonepe::PhonePeConnector = phonepe::PhonePeConnector;
static PAYTM: paytm::PaytmConnector = paytm::PaytmConnector;
static CASHFREE: cashfree::CashfreeConnector = cashfree::CashfreeConnector;
static EASEBUZZ: easebuzz::EasebuzzConnector = easebuzz::EasebuzzConnector;
static BKASH: bkash::BkashConnector = bkash::BkashConnector;
static SSLCOMMERZ: sslcommerz::SslCommerzConnector = sslcommerz::SslCommerzConnector;
static STRIPE: stripe::StripeConnector = stripe::StripeConnector;
static ADYEN: adyen::AdyenConnector = adyen::AdyenConnector;
static PAYPAL: paypal::PayPalConnector = paypal::PayPalConnector;
static COD: cod::CodConnector = cod::CodConnector;

/// Resolves any built-in connector static instance by provider ID (or returns `None` for `custom:*`).
pub fn resolve_builtin_connector(
    raw_provider_id: &str,
) -> Result<Option<&'static dyn PaymentGatewayConnector>, EngineError> {
    let (code, _) = GatewayCode::parse_id(raw_provider_id)?;
    let conn: Option<&'static dyn PaymentGatewayConnector> = match code {
        GatewayCode::Razorpay => Some(&RAZORPAY),
        GatewayCode::PhonePe => Some(&PHONEPE),
        GatewayCode::Paytm => Some(&PAYTM),
        GatewayCode::Cashfree => Some(&CASHFREE),
        GatewayCode::Easebuzz => Some(&EASEBUZZ),
        GatewayCode::Bkash => Some(&BKASH),
        GatewayCode::SslCommerz => Some(&SSLCOMMERZ),
        GatewayCode::Stripe => Some(&STRIPE),
        GatewayCode::Adyen => Some(&ADYEN),
        GatewayCode::PayPal => Some(&PAYPAL),
        GatewayCode::Cod | GatewayCode::System => Some(&COD),
        GatewayCode::CustomUniversal => None,
    };
    Ok(conn)
}

/// Resolves either a built-in connector or an SSRF-validated custom universal connector blueprint.
pub fn resolve_connector_boxed<'a>(
    raw_provider_id: &str,
    blueprint: Option<UniversalGatewayBlueprintDto>,
) -> Result<Box<dyn PaymentGatewayConnector + 'a>, EngineError> {
    let (code, _) = GatewayCode::parse_id(raw_provider_id)?;
    match code {
        GatewayCode::Razorpay => Ok(Box::new(razorpay::RazorpayConnector)),
        GatewayCode::PhonePe => Ok(Box::new(phonepe::PhonePeConnector)),
        GatewayCode::Paytm => Ok(Box::new(paytm::PaytmConnector)),
        GatewayCode::Cashfree => Ok(Box::new(cashfree::CashfreeConnector)),
        GatewayCode::Easebuzz => Ok(Box::new(easebuzz::EasebuzzConnector)),
        GatewayCode::Bkash => Ok(Box::new(bkash::BkashConnector)),
        GatewayCode::SslCommerz => Ok(Box::new(sslcommerz::SslCommerzConnector)),
        GatewayCode::Stripe => Ok(Box::new(stripe::StripeConnector)),
        GatewayCode::Adyen => Ok(Box::new(adyen::AdyenConnector)),
        GatewayCode::PayPal => Ok(Box::new(paypal::PayPalConnector)),
        GatewayCode::Cod | GatewayCode::System => Ok(Box::new(cod::CodConnector)),
        GatewayCode::CustomUniversal => {
            let bp = blueprint.ok_or_else(|| EngineError::Validation {
                code: "MISSING_UNIVERSAL_BLUEPRINT",
                message: format!("No declarative gateway blueprint found for '{raw_provider_id}'"),
            })?;
            Ok(Box::new(universal::UniversalConnector::from_blueprint(bp)?))
        }
    }
}

pub fn list_builtin_gateway_ids() -> &'static [&'static str] {
    &[
        "razorpay",
        "phonepe",
        "paytm",
        "cashfree",
        "easebuzz",
        "bkash",
        "sslcommerz",
        "stripe",
        "adyen",
        "paypal",
        "cod",
    ]
}
