//! Canonical multi-gateway commerce & orchestration models for `storeos-payment`:
//! `PaymentCollection`, `PaymentSession`, `PaymentAttempt`, `PaymentRecord`, `Capture`, `Refund`,
//! `RefundReason`, `AccountHolder`, `GatewayProviderConfig`, and `UniversalGatewayBlueprint`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    AccountHolderId, CaptureId, CurrencyCode, CustomerId, EngineError, OrderId, Paise,
    PaymentAttemptId, PaymentCollectionId, PaymentId, PaymentProviderConfigId, PaymentSessionId,
    RefundId, RefundReasonId, RegionId, SecretString, ShopId,
};

pub const DEFAULT_SESSION_TTL_MS: i64 = 30 * 60 * 1_000;
pub const MAX_SESSION_TTL_MS: i64 = 60 * 60 * 1_000;
pub const PENDING_REFUND_RECOVERY_MS: i64 = 15 * 60 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayCode {
    Razorpay,
    PhonePe,
    Paytm,
    Cashfree,
    Easebuzz,
    Bkash,
    SslCommerz,
    Stripe,
    Adyen,
    PayPal,
    Cod,
    System,
    CustomUniversal,
}

impl GatewayCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Razorpay => "razorpay",
            Self::PhonePe => "phonepe",
            Self::Paytm => "paytm",
            Self::Cashfree => "cashfree",
            Self::Easebuzz => "easebuzz",
            Self::Bkash => "bkash",
            Self::SslCommerz => "sslcommerz",
            Self::Stripe => "stripe",
            Self::Adyen => "adyen",
            Self::PayPal => "paypal",
            Self::Cod => "cod",
            Self::System => "system",
            Self::CustomUniversal => "custom_universal",
        }
    }

    pub fn parse_id(raw: &str) -> Result<(Self, String), EngineError> {
        let lower = raw.trim().to_ascii_lowercase();
        let norm = lower
            .strip_prefix("pp_")
            .unwrap_or(lower.as_str())
            .to_string();
        match norm.as_str() {
            "razorpay" => Ok((Self::Razorpay, "razorpay".to_string())),
            "phonepe" => Ok((Self::PhonePe, "phonepe".to_string())),
            "paytm" => Ok((Self::Paytm, "paytm".to_string())),
            "cashfree" => Ok((Self::Cashfree, "cashfree".to_string())),
            "easebuzz" => Ok((Self::Easebuzz, "easebuzz".to_string())),
            "bkash" => Ok((Self::Bkash, "bkash".to_string())),
            "sslcommerz" => Ok((Self::SslCommerz, "sslcommerz".to_string())),
            "stripe" => Ok((Self::Stripe, "stripe".to_string())),
            "adyen" => Ok((Self::Adyen, "adyen".to_string())),
            "paypal" => Ok((Self::PayPal, "paypal".to_string())),
            "cod" | "cash_on_delivery" => Ok((Self::Cod, "cod".to_string())),
            "system" => Ok((Self::System, "system".to_string())),
            s if s == "universal" || s.starts_with("custom:") => {
                if s.len() > 64 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-')) {
                    return Err(EngineError::Validation {
                        code: "INVALID_GATEWAY_ID",
                        message: "Custom gateway slug contains invalid characters".to_string(),
                    });
                }
                Ok((Self::CustomUniversal, s.to_string()))
            }
            other => Err(EngineError::Validation {
                code: "UNSUPPORTED_PAYMENT_GATEWAY",
                message: format!("Unsupported payment gateway identifier '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GatewayEnvironment {
    Sandbox,
    Live,
}

impl GatewayEnvironment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sandbox => "SANDBOX",
            Self::Live => "LIVE",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "SANDBOX" | "TEST" => Ok(Self::Sandbox),
            "LIVE" | "PROD" | "PRODUCTION" => Ok(Self::Live),
            other => Err(EngineError::Validation {
                code: "INVALID_GATEWAY_ENV",
                message: format!("Unknown gateway environment '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CollectionStatus {
    NotPaid,
    Awaiting,
    Authorized,
    PartiallyAuthorized,
    PartiallyCaptured,
    Captured,
    Canceled,
}

impl CollectionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotPaid => "NOT_PAID",
            Self::Awaiting => "AWAITING",
            Self::Authorized => "AUTHORIZED",
            Self::PartiallyAuthorized => "PARTIALLY_AUTHORIZED",
            Self::PartiallyCaptured => "PARTIALLY_CAPTURED",
            Self::Captured => "CAPTURED",
            Self::Canceled => "CANCELED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "NOT_PAID" => Ok(Self::NotPaid),
            "AWAITING" => Ok(Self::Awaiting),
            "AUTHORIZED" => Ok(Self::Authorized),
            "PARTIALLY_AUTHORIZED" => Ok(Self::PartiallyAuthorized),
            "PARTIALLY_CAPTURED" => Ok(Self::PartiallyCaptured),
            "CAPTURED" => Ok(Self::Captured),
            "CANCELED" | "CANCELLED" => Ok(Self::Canceled),
            other => Err(EngineError::Validation {
                code: "INVALID_COLLECTION_STATUS",
                message: format!("Unknown collection status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SessionStatus {
    Pending,
    RequiresMore,
    Authorized,
    Captured,
    Error,
    Canceled,
}

impl SessionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::RequiresMore => "REQUIRES_MORE",
            Self::Authorized => "AUTHORIZED",
            Self::Captured => "CAPTURED",
            Self::Error => "ERROR",
            Self::Canceled => "CANCELED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING" => Ok(Self::Pending),
            "REQUIRES_MORE" => Ok(Self::RequiresMore),
            "AUTHORIZED" => Ok(Self::Authorized),
            "CAPTURED" => Ok(Self::Captured),
            "ERROR" => Ok(Self::Error),
            "CANCELED" | "CANCELLED" => Ok(Self::Canceled),
            other => Err(EngineError::Validation {
                code: "INVALID_SESSION_STATUS",
                message: format!("Unknown payment session status '{other}'"),
            }),
        }
    }
}

/// Fine-grained connector execution attempt states preventing illegal backward jumps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AttemptStatus {
    Started,
    AuthenticationPending,
    Authorized,
    PartialCharged,
    Charged,
    Failure,
    Voided,
    AutoRefunded,
}

impl AttemptStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "STARTED",
            Self::AuthenticationPending => "AUTHENTICATION_PENDING",
            Self::Authorized => "AUTHORIZED",
            Self::PartialCharged => "PARTIAL_CHARGED",
            Self::Charged => "CHARGED",
            Self::Failure => "FAILURE",
            Self::Voided => "VOIDED",
            Self::AutoRefunded => "AUTO_REFUNDED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "STARTED" => Ok(Self::Started),
            "AUTHENTICATION_PENDING" => Ok(Self::AuthenticationPending),
            "AUTHORIZED" => Ok(Self::Authorized),
            "PARTIAL_CHARGED" => Ok(Self::PartialCharged),
            "CHARGED" | "SUCCEEDED" => Ok(Self::Charged),
            "FAILURE" | "FAILED" => Ok(Self::Failure),
            "VOIDED" | "CANCELED" => Ok(Self::Voided),
            "AUTO_REFUNDED" => Ok(Self::AutoRefunded),
            other => Err(EngineError::Validation {
                code: "INVALID_ATTEMPT_STATUS",
                message: format!("Unknown attempt status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RefundStatus {
    PendingApproval,
    PendingGateway,
    Succeeded,
    Failed,
    Rejected,
}

impl RefundStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PendingApproval => "PENDING_APPROVAL",
            Self::PendingGateway => "PENDING_GATEWAY",
            Self::Succeeded => "SUCCEEDED",
            Self::Failed => "FAILED",
            Self::Rejected => "REJECTED",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PENDING_APPROVAL" => Ok(Self::PendingApproval),
            "PENDING_GATEWAY" | "PENDING" => Ok(Self::PendingGateway),
            "SUCCEEDED" | "APPROVED" | "CAPTURED" => Ok(Self::Succeeded),
            "FAILED" => Ok(Self::Failed),
            "REJECTED" => Ok(Self::Rejected),
            other => Err(EngineError::Validation {
                code: "INVALID_REFUND_STATUS",
                message: format!("Unknown refund status '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RefundMethod {
    GatewayNormal,
    GatewayInstant,
    StoreWallet,
    PayoutLinkCashgram,
    ManualUtr,
}

impl RefundMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GatewayNormal => "GATEWAY_NORMAL",
            Self::GatewayInstant => "GATEWAY_INSTANT",
            Self::StoreWallet => "STORE_WALLET",
            Self::PayoutLinkCashgram => "PAYOUT_LINK_CASHGRAM",
            Self::ManualUtr => "MANUAL_UTR",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "GATEWAY_NORMAL" => Ok(Self::GatewayNormal),
            "GATEWAY_INSTANT" => Ok(Self::GatewayInstant),
            "STORE_WALLET" => Ok(Self::StoreWallet),
            "PAYOUT_LINK_CASHGRAM" => Ok(Self::PayoutLinkCashgram),
            "MANUAL_UTR" => Ok(Self::ManualUtr),
            other => Err(EngineError::Validation {
                code: "INVALID_REFUND_METHOD",
                message: format!("Unknown refund method '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentMethodKind {
    Card,
    UpiCollect,
    UpiIntent,
    UpiQr,
    Wallet,
    NetBanking,
    MobileFinancialService,
    CashOnDelivery,
    OfflineBankUtr,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaymentCollectionDto {
    pub id: PaymentCollectionId,
    pub shop_id: ShopId,
    pub order_id: Option<OrderId>,
    pub region_id: Option<RegionId>,
    pub currency_code: CurrencyCode,
    pub amount_minor: Paise,
    pub authorized_minor: Paise,
    pub captured_minor: Paise,
    pub refunded_minor: Paise,
    pub status: CollectionStatus,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub completed_at_ms: Option<i64>,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaymentSessionDto {
    pub id: PaymentSessionId,
    pub shop_id: ShopId,
    pub payment_collection_id: PaymentCollectionId,
    pub provider_id: String,
    pub currency_code: CurrencyCode,
    pub amount_minor: Paise,
    pub gateway_fee_minor: Paise,
    pub status: SessionStatus,
    pub provider_order_id: Option<String>,
    pub idempotency_key: String,
    pub workflow_response_key: Option<String>,
    pub data: Map<String, Value>,
    pub expires_at_ms: i64,
    pub version: i64,
    pub authorized_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaymentAttemptDto {
    pub id: PaymentAttemptId,
    pub shop_id: ShopId,
    pub payment_session_id: PaymentSessionId,
    pub provider_id: String,
    pub connector_tx_id: Option<String>,
    pub status: AttemptStatus,
    pub method_kind: Option<PaymentMethodKind>,
    pub amount_minor: Paise,
    pub currency_code: CurrencyCode,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub attempt_seq: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaymentRecordDto {
    pub id: PaymentId,
    pub shop_id: ShopId,
    pub payment_collection_id: PaymentCollectionId,
    pub payment_session_id: PaymentSessionId,
    pub provider_id: String,
    pub provider_payment_id: String,
    pub utr_12digit: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount_minor: Paise,
    pub captured_minor: Paise,
    pub refunded_minor: Paise,
    pub webhook_verified: bool,
    pub data: Map<String, Value>,
    pub metadata: Map<String, Value>,
    pub version: i64,
    pub captured_at_ms: Option<i64>,
    pub canceled_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureDto {
    pub id: CaptureId,
    pub shop_id: ShopId,
    pub payment_id: PaymentId,
    pub amount_minor: Paise,
    pub currency_code: CurrencyCode,
    pub connector_capture_id: Option<String>,
    pub captured_by: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefundDto {
    pub id: RefundId,
    pub shop_id: ShopId,
    pub payment_id: PaymentId,
    pub payment_collection_id: PaymentCollectionId,
    pub refund_reason_id: Option<RefundReasonId>,
    pub amount_minor: Paise,
    pub currency_code: CurrencyCode,
    pub method: RefundMethod,
    pub status: RefundStatus,
    pub idempotency_key: Option<String>,
    pub connector_refund_id: Option<String>,
    pub note: Option<String>,
    pub requires_owner_approval: bool,
    pub version: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundReasonDto {
    pub id: RefundReasonId,
    pub shop_id: ShopId,
    pub label: String,
    pub code: String,
    pub description: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountHolderDto {
    pub id: AccountHolderId,
    pub shop_id: ShopId,
    pub customer_id: CustomerId,
    pub provider_id: String,
    pub external_id: String,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GatewayProviderConfigDto {
    pub id: PaymentProviderConfigId,
    pub shop_id: ShopId,
    pub provider_id: String,
    pub display_name: String,
    pub environment: GatewayEnvironment,
    pub is_enabled: bool,
    pub fee_bps: u32,
    pub priority_rank: i32,
    pub public_key_id: Option<String>,
    pub has_sealed_credentials: bool,
    pub has_webhook_secret: bool,
    pub extra_config: Map<String, Value>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UniversalGatewayBlueprintDto {
    pub provider_slug: String,
    pub display_name: String,
    pub create_url: String,
    pub capture_url: Option<String>,
    pub refund_url: Option<String>,
    pub status_url: Option<String>,
    pub auth_scheme: String,
    pub auth_header_name: Option<String>,
    pub payload_template: Value,
    pub order_id_json_path: String,
    pub client_token_json_path: Option<String>,
    pub webhook_sig_header: String,
    pub webhook_algorithm: String,
    pub priority: i32,
    pub is_enabled: bool,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePaymentCollectionInput {
    pub order_id: Option<OrderId>,
    pub region_id: Option<RegionId>,
    pub currency_code: CurrencyCode,
    pub amount_minor: Paise,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePaymentSessionInput {
    pub payment_collection_id: PaymentCollectionId,
    pub provider_id: String,
    pub idempotency_key: String,
    pub pass_gateway_fee_to_buyer: bool,
    pub gateway_fee_bps: u32,
    pub provider_order_id: Option<String>,
    pub workflow_response_key: Option<String>,
    pub ttl_ms: Option<i64>,
    #[serde(default)]
    pub data: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorizeSessionInput {
    pub session_id: PaymentSessionId,
    pub provider_payment_id: String,
    pub method_kind: PaymentMethodKind,
    pub verified_amount_minor: Paise,
    pub verified_currency: CurrencyCode,
    pub utr_12digit: Option<String>,
    pub webhook_verified: bool,
    #[serde(default)]
    pub connector_data: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapturePaymentInput {
    pub payment_id: PaymentId,
    pub amount_minor: Option<Paise>,
    pub connector_capture_id: Option<String>,
    pub expected_collection_version: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestRefundInput {
    pub payment_id: PaymentId,
    pub amount_minor: Paise,
    pub method: RefundMethod,
    pub refund_reason_id: Option<RefundReasonId>,
    pub idempotency_key: Option<String>,
    pub note: Option<String>,
    pub require_owner_approval: bool,
}

#[derive(Clone, Debug)]
pub struct UpsertProviderConfigInput {
    pub provider_id: String,
    pub display_name: Option<String>,
    pub environment: GatewayEnvironment,
    pub is_enabled: bool,
    pub fee_bps: u32,
    pub priority_rank: i32,
    pub public_key_id: Option<String>,
    pub api_secret: Option<SecretString>,
    pub secondary_secret: Option<SecretString>,
    pub webhook_secret: Option<SecretString>,
    pub extra_config: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PaymentCollectionFilter {
    #[serde(default)]
    pub ids: Vec<PaymentCollectionId>,
    pub order_id: Option<OrderId>,
    pub status: Option<CollectionStatus>,
    pub take: Option<u32>,
    #[serde(default)]
    pub skip: u64,
}
