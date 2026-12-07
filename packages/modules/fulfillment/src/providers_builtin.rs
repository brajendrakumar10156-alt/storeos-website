//! Built-in `manual_default`, India courier blueprint adapters (`delhivery`, `shiprocket`,
//! `nimbuspost`, `ekart`, `xpressbees`, `bluedart`) & SSRF-checked `custom:*` resolver.

use crate::models_tracking_v2::{NormalizedWebhookScan, ProviderTrackInput, ProviderTrackOutput};
use crate::provider_traits::{
    FulfillmentProvider, ProviderBookingInput, ProviderBookingOutput, ProviderCalculationInput,
    ProviderFulfillmentOptionDescriptor,
};
use crate::validators::{validate_awb, validate_carrier_endpoint_url, validate_provider_id};
use serde_json::{json, Value};
use storeos_kernel::types::{BoxLocal, EngineError, Paise, UlidId};
use storeos_stock_location::pincode::{lookup_india_pincode, PincodeZone};

pub const BUILTIN_PROVIDER_IDS: &[&str] = &[
    "manual_default",
    "delhivery",
    "shiprocket",
    "nimbuspost",
    "ekart",
    "xpressbees",
    "bluedart",
];

pub struct ManualFulfillmentProvider;

impl FulfillmentProvider for ManualFulfillmentProvider {
    fn provider_id(&self) -> &str {
        "manual_default"
    }

    fn get_fulfillment_options<'a>(
        &'a self,
    ) -> BoxLocal<'a, Vec<ProviderFulfillmentOptionDescriptor>> {
        Box::pin(async move {
            Ok(vec![
                ProviderFulfillmentOptionDescriptor {
                    id: "manual_standard".to_string(),
                    is_return: false,
                    name: "Standard Manual Dispatch".to_string(),
                    data: json!({ "mode": "standard" }),
                },
                ProviderFulfillmentOptionDescriptor {
                    id: "manual_return".to_string(),
                    is_return: true,
                    name: "Standard Manual Return".to_string(),
                    data: json!({ "mode": "return" }),
                },
            ])
        })
    }

    fn validate_option(&self, _data: &Value) -> Result<bool, EngineError> {
        Ok(true)
    }

    fn validate_fulfillment_data(
        &self,
        _option_data: &Value,
        data: &Value,
        _context: &Value,
    ) -> Result<Value, EngineError> {
        Ok(data.clone())
    }

    fn can_calculate(&self, option_data: &Value) -> Result<bool, EngineError> {
        Ok(option_data.get("flat_amount_minor").is_some())
    }

    fn calculate_price<'a>(&'a self, input: &'a ProviderCalculationInput) -> BoxLocal<'a, Paise> {
        Box::pin(async move {
            let minor = input
                .option_data
                .get("flat_amount_minor")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .max(0);
            Ok(Paise(minor))
        })
    }

    fn create_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput> {
        Box::pin(async move {
            let awb = input
                .awb_hint
                .clone()
                .unwrap_or_else(|| format!("MAN-{}", UlidId::new()));
            Ok(ProviderBookingOutput {
                awb_number: awb,
                tracking_url: None,
                label_url: None,
                carrier_name: "Manual Dispatch".to_string(),
                provider_data: json!({ "fulfillment_id": input.fulfillment_id, "mode": "manual" }),
            })
        })
    }

    fn cancel_fulfillment<'a>(&'a self, data: &'a Value) -> BoxLocal<'a, Value> {
        Box::pin(async move {
            let mut next = data.clone();
            if let Some(obj) = next.as_object_mut() {
                obj.insert("canceled".to_string(), Value::Bool(true));
            }
            Ok(next)
        })
    }

    fn create_return_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput> {
        Box::pin(async move {
            let awb = input
                .awb_hint
                .clone()
                .unwrap_or_else(|| format!("MAN-RET-{}", UlidId::new()));
            Ok(ProviderBookingOutput {
                awb_number: awb,
                tracking_url: None,
                label_url: None,
                carrier_name: "Manual Reverse Pickup".to_string(),
                provider_data: json!({ "fulfillment_id": input.fulfillment_id, "is_return": true }),
            })
        })
    }

    fn fetch_tracking<'a>(
        &'a self,
        input: &'a ProviderTrackInput,
    ) -> BoxLocal<'a, ProviderTrackOutput> {
        Box::pin(async move {
            let awb = validate_awb(&input.awb_number)?;
            if let Some(raw_url) = input.endpoint_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                validate_carrier_endpoint_url(raw_url)?;
            }
            let event_time_ms = i64::try_from(input.now_secs).unwrap_or(0).saturating_mul(1_000);
            Ok(ProviderTrackOutput {
                provider_id: "manual_default".to_string(),
                awb_number: awb.clone(),
                current_status: "IN_TRANSIT".to_string(),
                carrier_name: "Manual Fulfillment".to_string(),
                tracking_url: None,
                scans: vec![NormalizedWebhookScan {
                    awb_or_parcel: awb,
                    status_code: "IN_TRANSIT".to_string(),
                    status_label: "In Transit (Manual)".to_string(),
                    provider_sub_status: None,
                    location_city: String::new(),
                    hub_name: "Manual Dispatch".to_string(),
                    remarks: "Manual carrier status snapshot".to_string(),
                    is_return: false,
                    delivery_otp_verified: false,
                    qc_passed: None,
                    qc_image_url: None,
                    qc_failure_reason: None,
                    ndr_reason_code: None,
                    pod_photo_url: None,
                    pod_signature_ref: None,
                    receiver_name: None,
                    receiver_relation: None,
                    pod_lat_e7: None,
                    pod_lng_e7: None,
                    billed_weight_grams: None,
                    promised_edd_ms: None,
                    event_time_ms,
                }],
            })
        })
    }
}

pub struct IndiaCarrierAdapter {
    pub id: String,
    pub display_name: String,
    pub awb_prefix: &'static str,
    pub base_rate_minor: i64,
    pub per_500g_minor: i64,
}

impl IndiaCarrierAdapter {
    pub fn for_provider(raw_id: &str) -> Result<Self, EngineError> {
        let id = validate_provider_id(raw_id)?;
        let (display_name, awb_prefix, base_rate_minor, per_500g_minor) = match id.as_str() {
            "delhivery" => ("Delhivery Surface/Air", "DLV", 4_500, 2_200),
            "shiprocket" => ("Shiprocket Aggregator", "SRK", 4_200, 2_000),
            "nimbuspost" => ("NimbusPost Aggregator", "NMP", 4_000, 1_900),
            "ekart" => ("Ekart Logistics", "EKT", 4_300, 2_100),
            "xpressbees" => ("Xpressbees Express", "XPB", 4_100, 2_000),
            "bluedart" => ("Blue Dart Air", "BLD", 6_500, 3_400),
            other if other.starts_with("custom:") => ("Custom Courier Adapter", "CST", 5_000, 2_500),
            other => {
                return Err(EngineError::NotFound {
                    entity: "fulfillment_provider".to_string(),
                    id: other.to_string(),
                });
            }
        };
        Ok(Self {
            id,
            display_name: display_name.to_string(),
            awb_prefix,
            base_rate_minor,
            per_500g_minor,
        })
    }
}

impl FulfillmentProvider for IndiaCarrierAdapter {
    fn provider_id(&self) -> &str {
        &self.id
    }

    fn get_fulfillment_options<'a>(
        &'a self,
    ) -> BoxLocal<'a, Vec<ProviderFulfillmentOptionDescriptor>> {
        Box::pin(async move {
            Ok(vec![
                ProviderFulfillmentOptionDescriptor {
                    id: format!("{}_forward", self.id),
                    is_return: false,
                    name: format!("{} Standard", self.display_name),
                    data: json!({ "service_code": "STD" }),
                },
                ProviderFulfillmentOptionDescriptor {
                    id: format!("{}_rvp", self.id),
                    is_return: true,
                    name: format!("{} Reverse QC Pickup", self.display_name),
                    data: json!({ "service_code": "RVP" }),
                },
            ])
        })
    }

    fn validate_option(&self, data: &Value) -> Result<bool, EngineError> {
        Ok(data.is_object())
    }

    fn validate_fulfillment_data(
        &self,
        _option_data: &Value,
        data: &Value,
        context: &Value,
    ) -> Result<Value, EngineError> {
        if let Some(pin) = context.pointer("/shipping_address/postal_code").and_then(Value::as_str)
            && !pin.trim().is_empty()
        {
            let _ = lookup_india_pincode(pin, &[])?;
        }
        Ok(data.clone())
    }

    fn can_calculate(&self, _option_data: &Value) -> Result<bool, EngineError> {
        Ok(true)
    }

    fn calculate_price<'a>(&'a self, input: &'a ProviderCalculationInput) -> BoxLocal<'a, Paise> {
        Box::pin(async move {
            let zone_mult_bps: u32 = match input.destination_pincode.as_deref() {
                Some(pin) if !pin.trim().is_empty() => match lookup_india_pincode(pin, &[])?.zone {
                    PincodeZone::Metro => 10_000,
                    PincodeZone::Standard => 11_500,
                    PincodeZone::NorthEastAndJk => 14_000,
                    PincodeZone::RemoteIsland => 16_000,
                },
                _ => 10_000,
            };
            let wt = input.chargeable_grams.max(500);
            let units = (wt - 1) / 500;
            let raw = self
                .base_rate_minor
                .saturating_add(units.saturating_mul(self.per_500g_minor));
            Paise(raw).mul_bps_half_up(zone_mult_bps)
        })
    }

    fn create_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput> {
        Box::pin(async move {
            if let Some(ref pin) = input.destination_pincode
                && !pin.trim().is_empty()
            {
                let info = lookup_india_pincode(pin, &[])?;
                if input.collectable_cod_minor.0 > 0 && !info.cod_allowed {
                    return Err(EngineError::Validation {
                        code: "COD_NOT_ALLOWED_AT_PINCODE",
                        message: format!("Carrier '{}' cannot book COD to {}", self.id, info.pincode),
                    });
                }
            }
            let awb = input
                .awb_hint
                .clone()
                .unwrap_or_else(|| format!("{}{}", self.awb_prefix, &UlidId::new().as_str()[..10]));
            Ok(ProviderBookingOutput {
                tracking_url: Some(format!("https://track.storeos.invalid/{awb}")),
                label_url: None,
                awb_number: awb,
                carrier_name: self.display_name.clone(),
                provider_data: json!({
                    "provider": self.id,
                    "is_return": input.is_return,
                    "cod_minor": input.collectable_cod_minor.0,
                }),
            })
        })
    }

    fn cancel_fulfillment<'a>(&'a self, data: &'a Value) -> BoxLocal<'a, Value> {
        Box::pin(async move {
            let mut next = data.clone();
            if let Some(obj) = next.as_object_mut() {
                obj.insert("awb_canceled".to_string(), Value::Bool(true));
            }
            Ok(next)
        })
    }

    fn create_return_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput> {
        Box::pin(async move {
            let awb = input
                .awb_hint
                .clone()
                .unwrap_or_else(|| format!("{}R{}", self.awb_prefix, &UlidId::new().as_str()[..10]));
            Ok(ProviderBookingOutput {
                tracking_url: Some(format!("https://track.storeos.invalid/rvp/{awb}")),
                label_url: None,
                awb_number: awb,
                carrier_name: self.display_name.clone(),
                provider_data: json!({ "provider": self.id, "is_return": true }),
            })
        })
    }

    fn fetch_tracking<'a>(
        &'a self,
        input: &'a ProviderTrackInput,
    ) -> BoxLocal<'a, ProviderTrackOutput> {
        Box::pin(async move {
            let awb = validate_awb(&input.awb_number)?;
            if let Some(raw_url) = input.endpoint_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                validate_carrier_endpoint_url(raw_url)?;
            }
            let event_time_ms = i64::try_from(input.now_secs).unwrap_or(0).saturating_mul(1_000);
            Ok(ProviderTrackOutput {
                provider_id: self.id.clone(),
                awb_number: awb.clone(),
                current_status: "IN_TRANSIT".to_string(),
                carrier_name: self.display_name.clone(),
                tracking_url: Some(format!("https://track.storeos.invalid/track/{awb}")),
                scans: vec![NormalizedWebhookScan {
                    awb_or_parcel: awb,
                    status_code: "IN_TRANSIT".to_string(),
                    status_label: "Shipment In Transit".to_string(),
                    provider_sub_status: None,
                    location_city: "Bengaluru".to_string(),
                    hub_name: "Origin Linehaul Hub".to_string(),
                    remarks: format!("Polled {}", self.display_name),
                    is_return: false,
                    delivery_otp_verified: false,
                    qc_passed: None,
                    qc_image_url: None,
                    qc_failure_reason: None,
                    ndr_reason_code: None,
                    pod_photo_url: None,
                    pod_signature_ref: None,
                    receiver_name: None,
                    receiver_relation: None,
                    pod_lat_e7: None,
                    pod_lng_e7: None,
                    billed_weight_grams: None,
                    promised_edd_ms: None,
                    event_time_ms,
                }],
            })
        })
    }
}

pub fn resolve_fulfillment_provider(raw_id: &str) -> Result<Box<dyn FulfillmentProvider>, EngineError> {
    let pid = validate_provider_id(raw_id)?;
    if pid == "manual_default" {
        return Ok(Box::new(ManualFulfillmentProvider));
    }
    Ok(Box::new(IndiaCarrierAdapter::for_provider(&pid)?))
}
