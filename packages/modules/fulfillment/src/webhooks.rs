//! Verified Carrier Webhooks (`Actor::WebhookVerifier`, fail-closed DEK secret,
//! HMAC / constant-time token + replay check + dedup_hash + batch provider parser),
//! redacted Admin Public Timeline (`storefront` raw AWB blocked) & W3C SSE frames.

use crate::models::FulfillmentStatus;
use crate::models_logistics::PublicTrackingTimelineDto;
use crate::models_tracking_v2::WebhookAuthMode;
use crate::provider_traits::CarrierSecurityCoordinator;
use crate::repository::FulfillmentCatalogRepository;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::validators::{validate_awb, validate_provider_id};
use crate::webhooks_ingest::process_normalized_scan;
use crate::webhooks_providers::ProviderWebhookParser;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::rbac::enforce_tenant_access;
use storeos_kernel::security::hmac::{
    sha256_hex, verify_hmac_sha256_hex, verify_sha256_token_hex,
};
use storeos_kernel::types::{
    Actor, CarrierConfigId, EngineError, RequestContext, SecretString,
};
use storeos_mod_common::{guard_read, is_storefront_actor};

const DEFAULT_MAX_SKEW_SECS: i64 = 300;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestCourierWebhookOutcome {
    pub deduped_noop: bool,
    pub fulfillment_id: storeos_kernel::types::FulfillmentId,
    pub awb_number: String,
    pub normalized_status: FulfillmentStatus,
    pub ndr_created: bool,
}

pub struct TrackingWebhookProcessor;

impl TrackingWebhookProcessor {
    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_verified_carrier_webhook(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_kek: Option<&SecretString>,
        sealed_tenant_dek: Option<&str>,
        provider_id: &str,
        signature_hex: &str,
        timestamp_secs: i64,
        raw_body: &[u8],
        now_ms: i64,
    ) -> Result<IngestCourierWebhookOutcome, EngineError> {
        Self::ingest_carrier_webhook_with_auth(
            store,
            sink,
            ctx,
            master_kek,
            sealed_tenant_dek,
            provider_id,
            WebhookAuthMode::HmacSha256Hex {
                signature_hex: signature_hex.to_string(),
                timestamp_secs,
            },
            raw_body,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_carrier_webhook_with_auth(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_kek: Option<&SecretString>,
        sealed_tenant_dek: Option<&str>,
        provider_id: &str,
        auth: WebhookAuthMode,
        raw_body: &[u8],
        now_ms: i64,
    ) -> Result<IngestCourierWebhookOutcome, EngineError> {
        Self::ingest_carrier_webhook_with_lock(
            store,
            sink,
            None,
            ctx,
            master_kek,
            sealed_tenant_dek,
            provider_id,
            auth,
            None,
            raw_body,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_verified_carrier_webhook_with_headers(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        lock_store: Option<&dyn LinearizableLock>,
        ctx: &RequestContext,
        master_kek: Option<&SecretString>,
        sealed_tenant_dek: Option<&str>,
        provider_id: &str,
        headers: &BTreeMap<String, String>,
        raw_body: &[u8],
        now_ms: i64,
    ) -> Result<IngestCourierWebhookOutcome, EngineError> {
        let auth = ProviderWebhookParser::select_webhook_auth_mode(provider_id, headers)?;
        Self::ingest_carrier_webhook_with_lock(
            store,
            sink,
            lock_store,
            ctx,
            master_kek,
            sealed_tenant_dek,
            provider_id,
            auth,
            Some(headers),
            raw_body,
            now_ms,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_carrier_webhook_with_lock(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        lock_store: Option<&dyn LinearizableLock>,
        ctx: &RequestContext,
        master_kek: Option<&SecretString>,
        sealed_tenant_dek: Option<&str>,
        provider_id: &str,
        auth: WebhookAuthMode,
        headers: Option<&BTreeMap<String, String>>,
        raw_body: &[u8],
        now_ms: i64,
    ) -> Result<IngestCourierWebhookOutcome, EngineError> {
        enforce_tenant_access(ctx, &ctx.shop_id)?;
        let Actor::WebhookVerifier {
            provider: actor_prov,
            ..
        } = &ctx.actor
        else {
            return Err(EngineError::Forbidden {
                resource: "shipment".into(),
                operation: "requires_webhook_verifier".into(),
            });
        };

        let clean_prov = validate_provider_id(provider_id)?;
        let clean_actor = validate_provider_id(actor_prov)?;
        if clean_prov != clean_actor {
            return Err(EngineError::Forbidden {
                resource: "shipment".into(),
                operation: "webhook_provider_mismatch".into(),
            });
        }

        let Some((cfg_id_str, _, Some(sealed_wh))) =
            FulfillmentCatalogRepository::find_sealed_carrier_secrets(
                store,
                &ctx.shop_id,
                &clean_prov,
            )
            .await?
        else {
            return Err(EngineError::Unauthorized(
                "No carrier webhook secret registered for shop provider".into(),
            ));
        };

        let (Some(kek), Some(dek)) = (master_kek, sealed_tenant_dek) else {
            return Err(EngineError::Unauthorized(
                "Missing decryption keys for carrier webhook secret".into(),
            ));
        };
        let cfg_id = CarrierConfigId::parse(&cfg_id_str)?;
        let plain_sec = CarrierSecurityCoordinator::unseal_carrier_secret(
            kek,
            dek,
            &ctx.shop_id,
            &cfg_id,
            "whsec",
            &sealed_wh,
        )?;
        let secret_bytes = plain_sec.expose_secret().as_bytes();
        if secret_bytes.is_empty() {
            return Err(EngineError::Unauthorized("Empty unsealed carrier webhook secret".into()));
        }

        match auth {
            WebhookAuthMode::HmacSha256Hex {
                signature_hex,
                timestamp_secs,
            } => {
                let skew = ((now_ms / 1_000) - timestamp_secs).abs();
                if skew > DEFAULT_MAX_SKEW_SECS {
                    return Err(EngineError::Unauthorized(
                        "Courier webhook timestamp outside 300s replay window".into(),
                    ));
                }
                verify_hmac_sha256_hex(secret_bytes, raw_body, &signature_hex)?;
            }
            WebhookAuthMode::ConstantTimeToken {
                token,
                timestamp_secs,
            } => {
                if let Some(ts) = timestamp_secs {
                    let skew = ((now_ms / 1_000) - ts).abs();
                    if skew > DEFAULT_MAX_SKEW_SECS {
                        return Err(EngineError::Unauthorized(
                            "Courier webhook timestamp outside 300s replay window".into(),
                        ));
                    }
                }
                let expected_hex = sha256_hex(secret_bytes);
                verify_sha256_token_hex(&token, &expected_hex)?;
            }
        }

        let empty_headers = BTreeMap::new();
        let scans = ProviderWebhookParser::parse_provider_webhook_batch(
            &clean_prov,
            headers.unwrap_or(&empty_headers),
            raw_body,
        )?;
        let mut last_outcome: Option<IngestCourierWebhookOutcome> = None;
        for scan in scans {
            last_outcome = Some(
                process_normalized_scan(
                    store,
                    sink,
                    lock_store,
                    ctx,
                    &clean_prov,
                    scan,
                    now_ms,
                )
                .await?,
            );
        }
        last_outcome.ok_or_else(|| EngineError::Validation {
            code: "EMPTY_CARRIER_SCANS",
            message: "Webhook contained zero scans".to_string(),
        })
    }

    /// Merchant/admin timeline by AWB. Strictly forbids storefront actors (must use signed token).
    pub async fn get_public_tracking_timeline(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        awb_number: &str,
    ) -> Result<PublicTrackingTimelineDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            return Err(EngineError::Forbidden {
                resource: "store_tracking".into(),
                operation: "raw_awb_lookup_forbidden".into(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "shipment", "read")?;
        let awb = validate_awb(awb_number)?;
        let (ful, _) =
            FulfillmentOpsRepository::find_fulfillment_by_awb_or_parcel(store, &ctx.shop_id, &awb)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment_awb".into(),
                    id: awb.clone(),
                })?;
        let events =
            FulfillmentOpsRepository::list_tracking_events(store, &ctx.shop_id, &ful.id).await?;
        Ok(PublicTrackingTimelineDto {
            fulfillment_id: ful.id,
            awb_number: awb,
            carrier_name: ful.carrier_name,
            current_status: ful.status.as_str().to_string(),
            zone_label: ful.zone_label,
            destination_pincode: ful.destination_pincode,
            is_delivered: matches!(ful.status, FulfillmentStatus::Delivered)
                || ful.delivered_at_ms.is_some(),
            delivered_at_ms: ful.delivered_at_ms,
            events,
        })
    }

    pub fn render_sse_tracking_frame(
        timeline: &PublicTrackingTimelineDto,
    ) -> Result<String, EngineError> {
        let last_id = timeline
            .events
            .last()
            .map(|e| e.id.as_str().to_string())
            .unwrap_or_else(|| timeline.fulfillment_id.as_str().to_string());
        let data =
            serde_json::to_string(timeline).map_err(|e| EngineError::Permanent(e.to_string()))?;
        Ok(format!("id: {last_id}\nevent: tracking_update\ndata: {data}\n\n"))
    }
}
