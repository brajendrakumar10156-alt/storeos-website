//! Portable `FulfillmentProvider` trait (`BoxLocal`), scoped circuit breaker & DEK secret envelope.

use crate::models_tracking_v2::{ProviderTrackInput, ProviderTrackOutput};
use crate::validators::{validate_carrier_endpoint_url, validate_provider_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use storeos_kernel::security::breaker::InMemorySemianBreaker;
use storeos_kernel::security::tenant_dek::{seal_with_tenant_dek, unseal_with_tenant_dek};
use storeos_kernel::types::{BoxLocal, CarrierConfigId, EngineError, Paise, SecretString, ShopId};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderFulfillmentOptionDescriptor {
    pub id: String,
    pub is_return: bool,
    pub name: String,
    pub data: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderCalculationInput {
    pub option_data: Value,
    pub context: Value,
    pub chargeable_grams: i64,
    pub value_of_goods_minor: Paise,
    pub destination_pincode: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderBookingInput {
    pub fulfillment_id: String,
    pub awb_hint: Option<String>,
    pub destination_pincode: Option<String>,
    pub chargeable_grams: i64,
    pub collectable_cod_minor: Paise,
    pub is_return: bool,
    pub data: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderBookingOutput {
    pub awb_number: String,
    pub tracking_url: Option<String>,
    pub label_url: Option<String>,
    pub carrier_name: String,
    pub provider_data: Value,
}

/// Dyn-safe portable fulfillment & courier provider trait (`wasm32` compatible).
pub trait FulfillmentProvider {
    fn provider_id(&self) -> &str;
    fn get_fulfillment_options<'a>(
        &'a self,
    ) -> BoxLocal<'a, Vec<ProviderFulfillmentOptionDescriptor>>;
    fn validate_option(&self, data: &Value) -> Result<bool, EngineError>;
    fn validate_fulfillment_data(
        &self,
        option_data: &Value,
        data: &Value,
        context: &Value,
    ) -> Result<Value, EngineError>;
    fn can_calculate(&self, option_data: &Value) -> Result<bool, EngineError>;
    fn calculate_price<'a>(&'a self, input: &'a ProviderCalculationInput) -> BoxLocal<'a, Paise>;
    fn create_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput>;
    fn cancel_fulfillment<'a>(&'a self, data: &'a Value) -> BoxLocal<'a, Value>;
    fn create_return_fulfillment<'a>(
        &'a self,
        input: &'a ProviderBookingInput,
    ) -> BoxLocal<'a, ProviderBookingOutput>;
    fn fetch_tracking<'a>(
        &'a self,
        input: &'a ProviderTrackInput,
    ) -> BoxLocal<'a, ProviderTrackOutput>;
}

/// Coordinates carrier health via `InMemorySemianBreaker`, SSRF URL checks & DEK envelope sealing.
pub struct CarrierSecurityCoordinator {
    breaker: InMemorySemianBreaker,
}

impl Default for CarrierSecurityCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl CarrierSecurityCoordinator {
    pub fn new() -> Self {
        Self {
            breaker: InMemorySemianBreaker::new(3, 30).with_backoff_cap(300),
        }
    }

    pub fn scope_key(shop_id: &ShopId, provider_id: &str) -> String {
        format!("carrier:{shop_id}:{provider_id}")
    }

    pub fn check_breaker(
        &self,
        shop_id: &ShopId,
        provider_id: &str,
        now_secs: u64,
    ) -> Result<(), EngineError> {
        let key = Self::scope_key(shop_id, provider_id);
        self.breaker.allow(&key, now_secs)
    }

    pub fn record_outcome(&self, shop_id: &ShopId, provider_id: &str, success: bool, now_secs: u64) {
        let key = Self::scope_key(shop_id, provider_id);
        if success {
            self.breaker.record_success(&key);
        } else {
            self.breaker.record_failure(&key, now_secs);
        }
    }

    pub fn validate_custom_provider_endpoint(
        provider_id: &str,
        endpoint_url: Option<&str>,
    ) -> Result<Option<String>, EngineError> {
        let pid = validate_provider_id(provider_id)?;
        if let Some(raw_url) = endpoint_url.map(str::trim).filter(|s| !s.is_empty()) {
            let clean = validate_carrier_endpoint_url(raw_url)?;
            return Ok(Some(clean));
        }
        if pid.starts_with("custom:") {
            return Err(EngineError::Validation {
                code: "CUSTOM_CARRIER_URL_REQUIRED",
                message: "Declarative custom:* courier adapters require an HTTPS endpoint_url".to_string(),
            });
        }
        Ok(None)
    }

    pub fn seal_carrier_secret(
        master_kek: &SecretString,
        sealed_dek: &str,
        shop_id: &ShopId,
        config_id: &CarrierConfigId,
        field_tag: &str,
        plaintext: &str,
    ) -> Result<String, EngineError> {
        let clean = plaintext.trim();
        if clean.is_empty() {
            return Err(EngineError::Validation {
                code: "EMPTY_CARRIER_SECRET",
                message: "Carrier secret cannot be empty".to_string(),
            });
        }
        let secret = SecretString::new(clean);
        seal_with_tenant_dek(
            master_kek,
            sealed_dek,
            shop_id,
            &format!("carrier:{config_id}:{field_tag}"),
            &secret,
        )
    }

    pub fn unseal_carrier_secret(
        master_kek: &SecretString,
        sealed_dek: &str,
        shop_id: &ShopId,
        config_id: &CarrierConfigId,
        field_tag: &str,
        ciphertext: &str,
    ) -> Result<SecretString, EngineError> {
        unseal_with_tenant_dek(
            master_kek,
            sealed_dek,
            shop_id,
            &format!("carrier:{config_id}:{field_tag}"),
            ciphertext,
        )
    }

    pub async fn fetch_tracking_guarded(
        &self,
        shop_id: &ShopId,
        provider: &dyn FulfillmentProvider,
        input: &ProviderTrackInput,
    ) -> Result<ProviderTrackOutput, EngineError> {
        if let Some(raw_url) = input.endpoint_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            validate_carrier_endpoint_url(raw_url)?;
        }
        let pid = provider.provider_id();
        self.check_breaker(shop_id, pid, input.now_secs)?;
        let res = provider.fetch_tracking(input).await;
        self.record_outcome(shop_id, pid, res.is_ok(), input.now_secs);
        res
    }
}
