//! Cryptographic 128-bit CSPRNG + HMAC buyer tracking links & white-label multi-seller
//! shipment steppers (`storeos-fulfillment`). Zero floats, zero freight/cost/PII leakage.

use crate::errors::ensure_occ_updated;
use crate::models::FulfillmentStatus;
use crate::models_tracking_v2::{
    BuyerGroupTrackingDto, BuyerPublicTrackingEventDto, BuyerShipmentStepperDto,
    TrackingLinkIssuedDto,
};
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::rbac_filter::redact_terminal_tracking_json;
use storeos_kernel::security::auth_tokens::random_hex;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    EngineError, FulfillmentId, OrderId, RequestContext, SellerId, TrackingLinkId,
};
use storeos_mod_common::{guard_read, guard_write, is_storefront_actor};

const MIN_SIGNING_SECRET_LEN: usize = 16;
const MIN_LINK_TTL_SECS: i64 = 60;
const MAX_LINK_TTL_SECS: i64 = 30 * 86_400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTrackingLinkInput {
    pub order_id: OrderId,
    pub order_group_id: Option<String>,
    pub fulfillment_id: Option<FulfillmentId>,
    pub caller_seller_id: Option<SellerId>,
    pub ttl_secs: i64,
}

pub struct TrackingLinkService;

impl TrackingLinkService {
    pub async fn issue_tracking_link(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        signing_secret: &[u8],
        input: IssueTrackingLinkInput,
        now_ms: i64,
    ) -> Result<TrackingLinkIssuedDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "tracking_link", "create")?;
        if signing_secret.len() < MIN_SIGNING_SECRET_LEN {
            return Err(EngineError::Unauthorized(
                "Tracking link signing secret must be >= 16 bytes".to_string(),
            ));
        }
        if !(MIN_LINK_TTL_SECS..=MAX_LINK_TTL_SECS).contains(&input.ttl_secs) {
            return Err(EngineError::Validation {
                code: "INVALID_TRACKING_LINK_TTL",
                message: "Tracking link ttl_secs must be 60..=2592000".to_string(),
            });
        }
        let ship_list = FulfillmentTrackingV2Repository::list_fulfillments_by_order_or_group(
            store,
            &ctx.shop_id,
            &input.order_id,
            input.order_group_id.as_deref(),
        )
        .await?;
        if let Some(ref fid) = input.fulfillment_id {
            let target_ship = ship_list.iter().find(|f| &f.id == fid).ok_or_else(|| {
                EngineError::NotFound {
                    entity: "order_fulfillment".into(),
                    id: input.order_id.to_string(),
                }
            })?;
            FulfillmentAnomalyService::enforce_seller_scope(
                "fulfillment",
                target_ship.id.as_str(),
                target_ship.seller_id.as_ref(),
                input.caller_seller_id.as_ref(),
            )?;
        } else {
            if ship_list.is_empty() {
                return Err(EngineError::NotFound {
                    entity: "order_fulfillment".into(),
                    id: input.order_id.to_string(),
                });
            }
            if let Some(ref caller) = input.caller_seller_id
                && !ship_list.iter().all(|f| f.seller_id.as_ref() == Some(caller))
            {
                return Err(EngineError::NotFound {
                    entity: "order_fulfillment".into(),
                    id: input.order_id.to_string(),
                });
            }
        }

        let raw_token = random_hex(16)?;
        let token_hmac = compute_hmac_sha256_hex(signing_secret, raw_token.as_bytes())?;
        let token_prefix: String = raw_token.chars().take(8).collect();
        let expires_at_ms = now_ms
            .checked_add(input.ttl_secs.saturating_mul(1_000))
            .ok_or(EngineError::MathOverflow)?;
        let lid = TrackingLinkId::new();

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO tracking_links (id, shop_id, order_id, order_group_id, fulfillment_id, token_hmac, token_prefix, expires_at_ms, revoked_at_ms, view_count, version, created_at_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, 0, 1, ?, ?)",
                vec![
                    (&lid).into(),
                    (&ctx.shop_id).into(),
                    (&input.order_id).into(),
                    input.order_group_id.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                    input.fulfillment_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                    token_hmac.into(),
                    token_prefix.clone().into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )])
            .await?;

        Ok(TrackingLinkIssuedDto {
            id: lid,
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id,
            order_group_id: input.order_group_id,
            fulfillment_id: input.fulfillment_id,
            token_prefix,
            raw_token,
            expires_at_ms,
        })
    }

    pub async fn revoke_tracking_link(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        link_id: &TrackingLinkId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        Self::revoke_tracking_link_for_seller(store, ctx, None, link_id, now_ms).await
    }

    pub async fn revoke_tracking_link_for_seller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        link_id: &TrackingLinkId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "tracking_link", "update")?;
        if let Some(caller) = caller_seller_id {
            let link = FulfillmentTrackingV2Repository::find_tracking_link_by_id(
                store,
                &ctx.shop_id,
                link_id,
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "tracking_link".into(),
                id: link_id.to_string(),
            })?;
            if let Some(ref fid) = link.fulfillment_id {
                let ful = FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, fid)
                    .await?
                    .ok_or_else(|| EngineError::NotFound {
                        entity: "tracking_link".into(),
                        id: link_id.to_string(),
                    })?;
                FulfillmentAnomalyService::enforce_seller_scope(
                    "tracking_link",
                    link_id.as_str(),
                    ful.seller_id.as_ref(),
                    Some(caller),
                )?;
            } else {
                let ships = FulfillmentTrackingV2Repository::list_fulfillments_by_order_or_group(
                    store,
                    &ctx.shop_id,
                    &link.order_id,
                    link.order_group_id.as_deref(),
                )
                .await?;
                let all_match = !ships.is_empty()
                    && ships.iter().all(|f| f.seller_id.as_ref() == Some(caller));
                if !all_match {
                    return Err(EngineError::NotFound {
                        entity: "tracking_link".into(),
                        id: link_id.to_string(),
                    });
                }
            }
        }
        let res = store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE tracking_links SET revoked_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND revoked_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), link_id.into()],
            )])
            .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "tracking_link", link_id.as_str())
    }

    pub async fn get_buyer_tracking_by_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        signing_secret: &[u8],
        raw_token: &str,
        now_ms: i64,
    ) -> Result<BuyerGroupTrackingDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_read(ctx, &ctx.shop_id, "store_tracking", "read")?;
        } else {
            guard_read(ctx, &ctx.shop_id, "shipment", "read")?;
        }
        let clean_tok = raw_token.trim();
        if signing_secret.len() < MIN_SIGNING_SECRET_LEN || clean_tok.len() < 16 {
            return Err(EngineError::Unauthorized("Invalid tracking token".to_string()));
        }
        let hmac_hex = compute_hmac_sha256_hex(signing_secret, clean_tok.as_bytes())?;
        let link = FulfillmentTrackingV2Repository::find_tracking_link_by_hmac(
            store, &ctx.shop_id, &hmac_hex,
        )
        .await?
        .ok_or_else(|| EngineError::Unauthorized("Unknown tracking token".to_string()))?;

        if link.revoked_at_ms.is_some() {
            return Err(EngineError::Unauthorized("Tracking link was revoked".to_string()));
        }
        if now_ms > link.expires_at_ms {
            return Err(EngineError::Unauthorized("Tracking link expired".to_string()));
        }

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "UPDATE tracking_links SET view_count = view_count + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                vec![now_ms.into(), (&ctx.shop_id).into(), (&link.id).into()],
            )])
            .await?;

        let all_shipments = FulfillmentTrackingV2Repository::list_fulfillments_by_order_or_group(
            store,
            &ctx.shop_id,
            &link.order_id,
            link.order_group_id.as_deref(),
        )
        .await?;
        let filtered: Vec<_> = all_shipments
            .into_iter()
            .filter(|f| link.fulfillment_id.as_ref().is_none_or(|fid| &f.id == fid))
            .collect();

        let dest_city = filtered
            .first()
            .and_then(|f| f.delivery_address.city.clone());
        let dest_pin_masked = filtered
            .first()
            .and_then(|f| f.destination_pincode.as_deref())
            .map(mask_pincode);

        let mut shipments = Vec::with_capacity(filtered.len());
        for ful in filtered {
            let meta = FulfillmentTrackingV2Repository::find_fulfillment_v2_meta(
                store, &ctx.shop_id, &ful.id,
            )
            .await?;
            let raw_events =
                FulfillmentOpsRepository::list_tracking_events(store, &ctx.shop_id, &ful.id).await?;
            let public_events = raw_events
                .into_iter()
                .map(|e| BuyerPublicTrackingEventDto {
                    status_code: e.status_code,
                    status_label: e.status_label,
                    location_city: e.location_city,
                    hub_name: e.hub_name,
                    remarks: e.remarks,
                    is_return: e.is_return,
                    qc_passed: e.qc_passed,
                    event_time_ms: e.event_time_ms,
                })
                .collect();

            let mut label_meta = serde_json::json!({ "status": ful.status.as_str() });
            redact_terminal_tracking_json(&mut label_meta, ful.status.as_str());

            shipments.push(BuyerShipmentStepperDto {
                fulfillment_id: ful.id,
                seller_id: ful.seller_id,
                carrier_name: ful.carrier_name,
                awb_masked: mask_awb(ful.awb_number.as_deref()),
                current_status: ful.status.as_str().to_string(),
                stepper_stage: map_stepper_stage(ful.status),
                promised_edd_ms: meta.as_ref().and_then(|m| m.promised_edd_ms),
                sla_breached: meta.as_ref().is_some_and(|m| m.sla_breached),
                is_delivered: matches!(ful.status, FulfillmentStatus::Delivered)
                    || ful.delivered_at_ms.is_some(),
                is_rto: matches!(
                    ful.status,
                    FulfillmentStatus::RtoInitiated
                        | FulfillmentStatus::RtoInTransit
                        | FulfillmentStatus::RtoDelivered
                ),
                delivered_at_ms: ful.delivered_at_ms,
                tracking_url_safe: ful.labels.first().and_then(|l| l.tracking_url.clone()),
                events: public_events,
            });
        }

        Ok(BuyerGroupTrackingDto {
            shop_id: ctx.shop_id.clone(),
            order_id: link.order_id,
            order_group_id: link.order_group_id,
            destination_city: dest_city,
            destination_pincode_masked: dest_pin_masked,
            shipments,
        })
    }
}

fn mask_awb(awb: Option<&str>) -> String {
    let Some(s) = awb.map(str::trim).filter(|v| !v.is_empty()) else {
        return "PENDING".to_string();
    };
    let tail: String = s.chars().rev().take(4).collect::<String>().chars().rev().collect();
    format!("****{tail}")
}

fn mask_pincode(pin: &str) -> String {
    let prefix: String = pin.trim().chars().take(3).collect();
    if prefix.is_empty() {
        "***".to_string()
    } else {
        format!("{prefix}***")
    }
}

const fn map_stepper_stage(status: FulfillmentStatus) -> u8 {
    match status {
        FulfillmentStatus::Pending | FulfillmentStatus::Picking | FulfillmentStatus::Packing => 0,
        FulfillmentStatus::Packed | FulfillmentStatus::Manifested => 1,
        FulfillmentStatus::PickedUp
        | FulfillmentStatus::InTransit
        | FulfillmentStatus::ReachedHub => 2,
        FulfillmentStatus::OutForDelivery
        | FulfillmentStatus::NdrPending
        | FulfillmentStatus::DeliveryAttemptFailed => 3,
        FulfillmentStatus::Delivered
        | FulfillmentStatus::RtoInitiated
        | FulfillmentStatus::RtoInTransit
        | FulfillmentStatus::RtoDelivered
        | FulfillmentStatus::Canceled => 4,
    }
}
