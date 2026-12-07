//! Recursive `FieldFilterPolicy` JSON response redaction and secret field allow/deny matrix.

use crate::types::Actor;
use serde_json::Value;
use std::collections::HashSet;

pub const SECRET_CREDENTIAL_FIELDS: &[&str] = &[
    "api_key_sealed",
    "api_secret_hash",
    "api_secret_sealed",
    "api_token_enc",
    "assigned_email_hmac",
    "b2_app_key",
    "b2_secret",
    "billing_client_secret_hmac",
    "card_alias_hmac",
    "carrier_token_sealed",
    "cf_custom_hostname_id",
    "client_secret_sealed",
    "clone_recovery_token_hmac",
    "cod_upi_swap_token_sha256",
    "code_hash",
    "code_hmac",
    "code_sealed",
    "code_verifier",
    "customer_identity_hmac",
    "customer_ip_hash",
    "device_hmac_secret_sealed",
    "encryption_key_ref",
    "gate_password_salt",
    "gate_password_sha256",
    "gateway_secret",
    "guest_token_sha256",
    "indexnow_key",
    "instrument_fingerprint_hmac",
    "invite_token_hash",
    "meta_capi_token_enc",
    "nonce",
    "open_box_otp_sha256",
    "otp_sha256",
    "pan_hmac",
    "pan_number",
    "partner_sub_account_id",
    "password_sha256",
    "pay_link_token_sha256",
    "payout_account_sealed",
    "phone_sealed",
    "portal_client_secret_hmac",
    "provider_customer_id_sealed",
    "provider_mandate_ref_hmac",
    "provider_mandate_token_sealed",
    "provider_sub_account_sealed",
    "pin_hash",
    "pin_hash_phc",
    "pin_hmac",
    "pin_sha256",
    "provider_metadata",
    "quote_hmac",
    "recipient_contact_sealed",
    "recovery_codes",
    "relay_bridge_token",
    "salt",
    "scheduled_code_sealed",
    "sealed_credentials",
    "sealed_webhook_secret",
    "secret_enc",
    "session_token_sha256",
    "tiktok_token_enc",
    "token_hash",
    "token_sha256",
    "totp_secret_enc",
    "tracking_token_hmac",
    "transfer_token_sha256",
    "verification_token",
    "webhook_secret",
    "webhook_secret_sealed",
];

/// Defines sensitive credential/profit/PII keys stripped recursively from JSON payloads.
#[derive(Clone, Debug)]
pub struct FieldFilterPolicy {
    pub public_hidden_fields: HashSet<String>,
    pub platform_hidden_fields: HashSet<String>,
}

impl Default for FieldFilterPolicy {
    fn default() -> Self {
        let creds: HashSet<String> = SECRET_CREDENTIAL_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let mut public_hidden_fields = creds.clone();
        for f in [
            "cost_paise",
            "cost_minor",
            "supplier_cost_minor",
            "cogs_paise",
            "cogs_minor",
            "margin_paise",
            "margin_minor",
            "min_margin_minor",
            "max_margin_minor",
            "total_revenue",
            "rto_reasons",
            "rto_reasons_json",
            "rto_global_hash_hit",
            "rto_risk_notes",
            "rto_risk_score",
            "internal_note",
            "private_metadata",
            "email_sealed",
            "phone_sealed",
            "gstin_sealed",
            "email_hmac",
            "phone_hmac",
            "gstin_hmac",
            "code_hmac",
            "code_sealed",
            "customer_identity_hmac",
            "card_alias_hmac",
            "instrument_fingerprint_hmac",
            "quote_hmac",
            "utr_12digit",
            "bank_utr",
            "crf_id",
            "freight_cost_minor",
            "carrier_cost_minor",
            "platform_fee_minor",
            "rto_charge_minor",
            "net_remitted_minor",
            "maintenance_ip_allowlist",
            "allowed_registration_group_ids",
            "bcc_email",
            "payment_details",
            "professional_details",
            "member_invites",
            "seller_members",
            "rider_phone",
            "driver_phone",
            "updated_phone",
            "updated_address_json",
            "receiver_name",
            "pod_photo_url",
            "pod_signature_ref",
            "pod_lat_e7",
            "pod_lng_e7",
            "lat_e7",
            "lng_e7",
            "last_lat_e7",
            "last_lng_e7",
            "billed_weight_grams",
            "courier_cost_minor",
            "seller_payout_minor",
            "weight_discrepancy_grams",
        ] {
            public_hidden_fields.insert(f.to_string());
        }
        Self {
            public_hidden_fields,
            platform_hidden_fields: creds,
        }
    }
}

pub fn strip_restricted_fields(
    actor: &Actor,
    policy: &FieldFilterPolicy,
    extra_fields: &[String],
    value: &mut Value,
) {
    let mut blocked: HashSet<String> = match actor {
        Actor::SystemJob { .. } | Actor::WebhookVerifier { .. } => {
            policy.platform_hidden_fields.clone()
        }
        Actor::MerchantMember {
            is_owner: true, ..
        } => policy.platform_hidden_fields.clone(),
        Actor::PlatformAdmin { .. } => policy.platform_hidden_fields.clone(),
        Actor::MerchantMember {
            is_owner: false,
            permissions,
            ..
        }
        | Actor::SecretApiKey { permissions, .. } => {
            let mut set = collect_staff_blocked_fields(permissions);
            for f in &policy.platform_hidden_fields {
                set.insert(f.clone());
            }
            set
        }
        Actor::Rider { .. } => {
            let mut set = collect_rider_blocked_fields();
            for f in &policy.platform_hidden_fields {
                set.insert(f.clone());
            }
            set
        }
        Actor::PublishableStorefront { .. } => policy.public_hidden_fields.clone(),
    };

    for f in extra_fields {
        let trimmed = f.trim();
        if !trimmed.is_empty() {
            blocked.insert(trimmed.to_string());
        }
    }
    strip_recursive(value, &blocked);
}

fn collect_rider_blocked_fields() -> HashSet<String> {
    let mut blocked: HashSet<String> = SECRET_CREDENTIAL_FIELDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for f in [
        "cost_paise",
        "cost_minor",
        "supplier_cost_minor",
        "cogs_paise",
        "cogs_minor",
        "margin_paise",
        "margin_minor",
        "min_margin_minor",
        "max_margin_minor",
        "total_revenue",
        "freight_cost_minor",
        "carrier_cost_minor",
        "courier_cost_minor",
        "platform_fee_minor",
        "rto_charge_minor",
        "net_remitted_minor",
        "seller_payout_minor",
        "utr_12digit",
        "bank_utr",
        "crf_id",
        "rto_risk_score",
        "rto_reasons",
        "rto_reasons_json",
        "rto_global_hash_hit",
        "rto_risk_notes",
        "billed_weight_grams",
        "weight_discrepancy_grams",
        "open_box_otp_sha256",
        "email_sealed",
        "phone_sealed",
        "gstin_sealed",
        "email_hmac",
        "phone_hmac",
        "gstin_hmac",
        "customer_email",
        "customer_phone",
        "payment_details",
        "professional_details",
        "internal_note",
        "private_metadata",
    ] {
        blocked.insert(f.to_string());
    }
    blocked
}

fn collect_staff_blocked_fields(permissions: &[String]) -> HashSet<String> {
    let perms = crate::rbac::PermissionSet::from_strings(permissions.iter().map(String::as_str));
    let mut blocked: HashSet<String> = SECRET_CREDENTIAL_FIELDS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if !perms.is_granted("finance", "read") && !perms.is_granted("analytics", "read") {
        for f in [
            "cost_paise",
            "cost_minor",
            "supplier_cost_minor",
            "cogs_paise",
            "cogs_minor",
            "margin_paise",
            "margin_minor",
            "min_margin_minor",
            "max_margin_minor",
            "total_revenue",
            "freight_cost_minor",
            "carrier_cost_minor",
            "courier_cost_minor",
            "platform_fee_minor",
            "rto_charge_minor",
            "bank_utr",
            "crf_id",
            "net_remitted_minor",
            "seller_payout_minor",
            "billed_weight_grams",
            "weight_discrepancy_grams",
        ] {
            blocked.insert(f.to_string());
        }
    }
    if !perms.is_granted("customer", "read") && !perms.is_granted("customers_pii", "read") {
        for f in [
            "customer_email",
            "customer_phone",
            "rider_phone",
            "driver_phone",
            "updated_phone",
            "updated_address_json",
            "rto_reasons",
            "rto_reasons_json",
            "rto_global_hash_hit",
            "rto_risk_notes",
            "rto_risk_score",
            "internal_note",
            "private_metadata",
            "email_sealed",
            "phone_sealed",
            "gstin_sealed",
            "email_hmac",
            "phone_hmac",
            "gstin_hmac",
        ] {
            blocked.insert(f.to_string());
        }
    }
    blocked
}

/// Immediately scrubs live GPS coordinates, POD coordinates, rider/updated phone,
/// receiver PII, and polyline trails from JSON payloads when a shipment/task reaches
/// a terminal state (`DELIVERED`, `CANCELED`, `RTO_INITIATED`, `RTO_IN_TRANSIT`, `RTO_DELIVERED`).
pub fn redact_terminal_tracking_json(value: &mut Value, status: &str) {
    let norm = status.trim().to_ascii_uppercase();
    if !matches!(
        norm.as_str(),
        "DELIVERED"
            | "CANCELED"
            | "CANCELLED"
            | "RTO_INITIATED"
            | "RTOINITIATED"
            | "RTO_IN_TRANSIT"
            | "RTOINTRANSIT"
            | "RTO_DELIVERED"
            | "RTODELIVERED"
    ) {
        return;
    }
    let blocked: HashSet<String> = [
        "lat_e7",
        "lng_e7",
        "last_lat_e7",
        "last_lng_e7",
        "pod_lat_e7",
        "pod_lng_e7",
        "rider_phone",
        "driver_phone",
        "updated_phone",
        "updated_address_json",
        "receiver_name",
        "polyline",
        "encoded_polyline",
        "encoded_polyline5",
        "encoded_polyline6",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    strip_recursive(value, &blocked);
}

fn strip_recursive(node: &mut Value, blocked: &HashSet<String>) {
    match node {
        Value::Object(map) => {
            map.retain(|k, _| !blocked.contains(k));
            for val in map.values_mut() {
                strip_recursive(val, blocked);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                strip_recursive(item, blocked);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}
