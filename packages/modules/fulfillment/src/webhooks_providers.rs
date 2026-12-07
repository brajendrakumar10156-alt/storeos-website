//! Heterogeneous carrier webhook normalizers (`delhivery`, `shiprocket`, `nimbuspost`,
//! `ekart`, `xpressbees`, `bluedart`, `manual_default`, `custom:*`). Zero floats, zero indexing.

use crate::models_tracking_v2::{NormalizedWebhookScan, WebhookAuthMode};
use crate::validators::validate_provider_id;
use serde_json::Value;
use std::collections::BTreeMap;
use storeos_kernel::types::EngineError;
use storeos_mod_common::require_non_empty;

pub struct ProviderWebhookParser;

impl ProviderWebhookParser {
    pub fn select_webhook_auth_mode(
        provider_id: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<WebhookAuthMode, EngineError> {
        let clean_prov = validate_provider_id(provider_id)?;
        let lower: BTreeMap<String, String> = headers
            .iter()
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();

        let ts_opt = [
            "x-webhook-timestamp",
            "x-timestamp",
            "x-event-timestamp",
            "x-delhivery-timestamp",
            "x-shiprocket-timestamp",
        ]
        .iter()
        .find_map(|k| lower.get(*k).filter(|v| !v.is_empty()));
        let timestamp_secs = match ts_opt {
            Some(raw) => Some(raw.parse::<i64>().map_err(|_| {
                EngineError::Unauthorized("Invalid webhook timestamp header".to_string())
            })?),
            None => None,
        };

        let sig_opt = [
            "x-webhook-signature",
            "x-signature",
            "x-hub-signature-256",
            "x-delhivery-signature",
            "x-nimbuspost-signature",
            "x-hmac-sha256",
        ]
        .iter()
        .find_map(|k| lower.get(*k).filter(|v| !v.is_empty()))
        .map(|raw| {
            raw.strip_prefix("sha256=")
                .or_else(|| raw.strip_prefix("SHA256="))
                .unwrap_or(raw)
                .trim()
                .to_string()
        });

        let tok_opt = ["x-api-key", "x-webhook-token", "authorization"]
            .iter()
            .find_map(|k| lower.get(*k).filter(|v| !v.is_empty()))
            .map(|raw| {
                raw.strip_prefix("Bearer ")
                    .or_else(|| raw.strip_prefix("bearer "))
                    .unwrap_or(raw)
                    .trim()
                    .to_string()
            });

        if clean_prov == "shiprocket"
            && let Some(token) = tok_opt.as_ref().filter(|_| sig_opt.is_none())
        {
            return Ok(WebhookAuthMode::ConstantTimeToken {
                token: token.clone(),
                timestamp_secs,
            });
        }
        if let Some(signature_hex) = sig_opt {
            let ts = timestamp_secs.ok_or_else(|| {
                EngineError::Unauthorized(
                    "Webhook timestamp header required for HMAC verification".to_string(),
                )
            })?;
            return Ok(WebhookAuthMode::HmacSha256Hex {
                signature_hex,
                timestamp_secs: ts,
            });
        }
        if let Some(token) = tok_opt {
            return Ok(WebhookAuthMode::ConstantTimeToken {
                token,
                timestamp_secs,
            });
        }
        Err(EngineError::Unauthorized(
            "Webhook request missing authentication headers".to_string(),
        ))
    }

    pub fn parse_provider_webhook_batch(
        provider_id: &str,
        _headers: &BTreeMap<String, String>,
        raw_body: &[u8],
    ) -> Result<Vec<NormalizedWebhookScan>, EngineError> {
        Self::parse_scans(provider_id, raw_body)
    }

    pub fn parse_scans(
        provider_id: &str,
        raw_body: &[u8],
    ) -> Result<Vec<NormalizedWebhookScan>, EngineError> {
        let prov = validate_provider_id(provider_id)?;
        let root: Value = serde_json::from_slice(raw_body).map_err(|e| EngineError::Validation {
            code: "INVALID_WEBHOOK_JSON",
            message: format!("Malformed courier webhook JSON: {e}"),
        })?;

        if prov == "delhivery"
            && let Some(arr) = root.get("ShipmentData").and_then(Value::as_array)
        {
            return parse_delhivery_batch(arr);
        }

        let top_awb = extract_awb(&root)?;
        let default_billed = extract_billed_weight_grams(&root);
        let default_edd = extract_opt_i64(&root, &["promised_edd_ms", "etd_ms"]);
        let default_ret = extract_bool(&root, &["is_return"]);

        if let Some(scans_arr) = root
            .get("scans")
            .or_else(|| root.get("Scans"))
            .or_else(|| root.get("history"))
            .and_then(Value::as_array)
            && !scans_arr.is_empty()
        {
            let mut out = Vec::with_capacity(scans_arr.len());
            for item in scans_arr {
                let node = item.get("ScanDetail").unwrap_or(item);
                out.push(parse_single_scan(
                    node,
                    &top_awb,
                    default_billed,
                    default_edd,
                    default_ret,
                )?);
            }
            return Ok(out);
        }

        Ok(vec![parse_single_scan(
            &root,
            &top_awb,
            default_billed,
            default_edd,
            default_ret,
        )?])
    }
}

fn parse_delhivery_batch(arr: &[Value]) -> Result<Vec<NormalizedWebhookScan>, EngineError> {
    let mut out = Vec::new();
    for entry in arr {
        let ship = entry.get("Shipment").unwrap_or(entry);
        let awb = extract_awb(ship)?;
        let billed = extract_billed_weight_grams(ship);
        let edd = extract_opt_i64(ship, &["promised_edd_ms"]);
        let is_ret = extract_bool(ship, &["is_return"]);
        if let Some(scans) = ship.get("Scans").and_then(Value::as_array)
            && !scans.is_empty()
        {
            for item in scans {
                let detail = item.get("ScanDetail").unwrap_or(item);
                out.push(parse_single_scan(detail, &awb, billed, edd, is_ret)?);
            }
            continue;
        }
        let status_obj = ship.get("Status").unwrap_or(ship);
        let mut scan = parse_single_scan(status_obj, &awb, billed, edd, is_ret)?;
        if scan.event_time_ms == 0 {
            scan.event_time_ms = extract_opt_i64(ship, &["event_time_ms"]).unwrap_or(0);
        }
        out.push(scan);
    }
    if out.is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_CARRIER_SCANS",
            message: "ShipmentData contained no parseable scan events".to_string(),
        });
    }
    Ok(out)
}

fn parse_single_scan(
    node: &Value,
    fallback_awb: &str,
    fallback_billed: Option<i64>,
    fallback_edd: Option<i64>,
    fallback_ret: bool,
) -> Result<NormalizedWebhookScan, EngineError> {
    let awb = try_extract_awb(node).unwrap_or_else(|| fallback_awb.to_string());
    let raw_status = extract_str(
        node,
        &["status_code", "current_status", "StatusCode", "status", "Status", "Scan"],
    )
    .ok_or_else(|| EngineError::Validation {
        code: "MISSING_SCAN_STATUS",
        message: "Webhook scan is missing status_code/status".to_string(),
    })?;
    let status_lbl = extract_str(
        node,
        &["status_label", "Instructions", "status", "Status", "current_status"],
    )
    .unwrap_or_else(|| raw_status.clone());
    let clean_lbl = require_non_empty(&status_lbl, "INVALID_STATUS_LABEL", "Status label", 128)?;

    let qc_passed = node
        .get("qc_passed")
        .and_then(Value::as_bool)
        .or_else(|| match extract_str(node, &["qc_status"]).as_deref() {
            Some(s) if s.eq_ignore_ascii_case("PASSED") || s.eq_ignore_ascii_case("QC_PASSED") => {
                Some(true)
            }
            Some(s) if s.eq_ignore_ascii_case("FAILED") || s.eq_ignore_ascii_case("QC_FAILED") => {
                Some(false)
            }
            _ => None,
        });

    Ok(NormalizedWebhookScan {
        awb_or_parcel: awb,
        status_code: raw_status,
        status_label: clean_lbl,
        provider_sub_status: extract_str(node, &["provider_sub_status", "StatusType", "sub_status"]),
        location_city: extract_str(
            node,
            &["location_city", "city", "location", "ScannedLocation", "StatusLocation"],
        )
        .unwrap_or_default(),
        hub_name: extract_str(node, &["hub_name", "hub", "ScannedLocation"]).unwrap_or_default(),
        remarks: extract_str(node, &["remarks", "Instructions", "description"]).unwrap_or_default(),
        is_return: extract_bool(node, &["is_return"]) || fallback_ret,
        delivery_otp_verified: extract_bool(node, &["delivery_otp_verified", "otp_verified"]),
        qc_passed,
        qc_image_url: extract_str(node, &["qc_image_url"]),
        qc_failure_reason: extract_str(node, &["qc_failure_reason", "qc_reason"]),
        ndr_reason_code: extract_str(node, &["ndr_reason_code", "NDRReasonCode", "NSLCode", "nsl_code"]),
        pod_photo_url: extract_str(node, &["pod_photo_url"]),
        pod_signature_ref: extract_str(node, &["pod_signature_ref"]),
        receiver_name: extract_str(node, &["receiver_name"]),
        receiver_relation: extract_str(node, &["receiver_relation"]),
        pod_lat_e7: extract_opt_i64(node, &["pod_lat_e7"]),
        pod_lng_e7: extract_opt_i64(node, &["pod_lng_e7"]),
        billed_weight_grams: extract_billed_weight_grams(node).or(fallback_billed),
        promised_edd_ms: extract_opt_i64(node, &["promised_edd_ms", "etd_ms"]).or(fallback_edd),
        event_time_ms: extract_opt_i64(node, &["event_time_ms", "date_ms"]).unwrap_or(0),
    })
}

fn try_extract_awb(node: &Value) -> Option<String> {
    extract_str(node, &["awb_number", "awb", "AWB", "WaybillNo", "tracking_id", "tracking_number"])
}

fn extract_awb(node: &Value) -> Result<String, EngineError> {
    try_extract_awb(node).ok_or_else(|| EngineError::Validation {
        code: "MISSING_AWB",
        message: "Courier webhook payload missing AWB / tracking number".to_string(),
    })
}

fn extract_str(node: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = node.get(*k).and_then(Value::as_str).map(str::trim)
            && !s.is_empty()
        {
            return Some(s.to_string());
        }
    }
    None
}

fn extract_bool(node: &Value, keys: &[&str]) -> bool {
    for k in keys {
        if let Some(b) = node.get(*k).and_then(Value::as_bool) {
            return b;
        }
    }
    false
}

fn extract_opt_i64(node: &Value, keys: &[&str]) -> Option<i64> {
    for k in keys {
        if let Some(v) = node.get(*k).and_then(Value::as_i64) {
            return Some(v);
        }
    }
    None
}

fn extract_billed_weight_grams(node: &Value) -> Option<i64> {
    if let Some(g) = extract_opt_i64(node, &["billed_weight_grams"]) {
        return (g > 0).then_some(g);
    }
    for key in ["ChargedWeight", "charged_weight_kg", "weight"] {
        let Some(val) = node.get(key) else {
            continue;
        };
        let raw_s = match val {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        if let Some(grams) = parse_decimal_kg_to_grams(&raw_s) {
            return Some(grams);
        }
    }
    None
}

/// Parses a decimal kilogram string (e.g. `"2.4"`, `"0.5"`, `"1.250"`) into integer grams
/// strictly without IEEE-754 floating-point math.
fn parse_decimal_kg_to_grams(raw: &str) -> Option<i64> {
    let clean = raw.trim();
    if clean.is_empty() || clean.starts_with('-') {
        return None;
    }
    let mut parts = clean.split('.');
    let whole_s = parts.next()?;
    let frac_s = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return None;
    }
    if !whole_s.bytes().all(|b| b.is_ascii_digit()) || !frac_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: i64 = if whole_s.is_empty() { 0 } else { whole_s.parse().ok()? };
    let mut frac_buf = frac_s.chars().take(3).collect::<String>();
    while frac_buf.len() < 3 {
        frac_buf.push('0');
    }
    let frac_grams: i64 = if frac_buf.is_empty() { 0 } else { frac_buf.parse().ok()? };
    whole.checked_mul(1_000)?.checked_add(frac_grams)
}
