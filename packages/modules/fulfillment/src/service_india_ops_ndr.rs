//! NDR Buyer Action resolution with seller/order ownership & token guards (`storeos-fulfillment`).

use crate::engine_fsm::assert_can_modify_ndr_address;
use crate::errors::{ensure_occ_updated, occ_abort_fulfillment_stmt};
use crate::models::NdrBuyerAction;
use crate::models_inputs::ResolveNdrBuyerInput;
use crate::models_logistics::NdrEventDto;
use crate::repository_ops::FulfillmentOpsRepository;
use crate::repository_tracking_v2::FulfillmentTrackingV2Repository;
use crate::service_anomalies::FulfillmentAnomalyService;
use crate::service_india_ops::IndiaLogisticsOpsService;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::security::sanitize::mask_india_phone_display;
use storeos_kernel::types::{EngineError, OrderId, RequestContext, SellerId};
use storeos_mod_common::{guard_write, is_storefront_actor};

const MIN_TOKEN_SECRET_LEN: usize = 16;

impl IndiaLogisticsOpsService {
    pub async fn resolve_ndr_buyer_action(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: ResolveNdrBuyerInput,
        now_ms: i64,
    ) -> Result<NdrEventDto, EngineError> {
        Self::resolve_ndr_buyer_action_for_caller(store, ctx, None, None, input, now_ms).await
    }

    pub async fn resolve_ndr_buyer_action_for_caller(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        caller_seller_id: Option<&SellerId>,
        expected_order_id: Option<&OrderId>,
        input: ResolveNdrBuyerInput,
        now_ms: i64,
    ) -> Result<NdrEventDto, EngineError> {
        if is_storefront_actor(&ctx.actor) {
            guard_write(ctx, &ctx.shop_id, "store_ndr", "write")?;
            if caller_seller_id.is_some() {
                return Err(EngineError::Forbidden {
                    resource: "store_ndr".into(),
                    operation: "seller_scope_forbidden".into(),
                });
            }
        } else {
            guard_write(ctx, &ctx.shop_id, "ndr_event", "update")?;
        }

        let ndr = FulfillmentOpsRepository::find_ndr_event(store, &ctx.shop_id, &input.ndr_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "ndr_event".into(),
                id: input.ndr_id.to_string(),
            })?;
        let ful =
            FulfillmentOpsRepository::find_fulfillment(store, &ctx.shop_id, &ndr.fulfillment_id)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "fulfillment".into(),
                    id: ndr.fulfillment_id.to_string(),
                })?;

        FulfillmentAnomalyService::enforce_seller_scope(
            "fulfillment",
            ful.id.as_str(),
            ful.seller_id.as_ref(),
            caller_seller_id,
        )?;
        if let Some(exp_oid) = expected_order_id
            && ful.order_id.as_ref() != Some(exp_oid)
        {
            return Err(EngineError::NotFound {
                entity: "ndr_event".into(),
                id: ndr.id.to_string(),
            });
        }

        assert_can_modify_ndr_address(ful.status)?;
        validate_ndr_action_inputs(&input)?;

        let masked_phone = input
            .updated_phone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(mask_india_phone_display);
        let addr_json = input
            .updated_address
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| EngineError::Permanent(e.to_string()))?;

        let mut stmts = vec![SqlStmt::new(
            "UPDATE ndr_events SET ndr_status = 'ACTIONED', buyer_action = ?, updated_address_json = COALESCE(?, updated_address_json), updated_phone = COALESCE(?, updated_phone), reschedule_date = COALESCE(?, reschedule_date), action_taken_at_ms = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![
                input.action.to_string().into(),
                addr_json.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                masked_phone.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.reschedule_date.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                now_ms.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&ndr.id).into(),
            ],
        )];

        let mut ful_upd_idx: Option<usize> = None;
        if matches!(input.action, NdrBuyerAction::CancelToRto) {
            ful_upd_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE fulfillments SET fulfillment_status = 'RTO_INITIATED', tracking_status = 'RTO_INITIATED', rto_initiated_at_ms = ?, version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    now_ms.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ));
            stmts.push(occ_abort_fulfillment_stmt());
        } else if let Some(ref addr_s) = addr_json {
            ful_upd_idx = Some(stmts.len());
            stmts.push(SqlStmt::new(
                "UPDATE fulfillments SET delivery_address_json = ?, destination_pincode = COALESCE(?, destination_pincode), version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ?",
                vec![
                    addr_s.as_str().into(),
                    input
                        .updated_address
                        .as_ref()
                        .and_then(|a| a.postal_code.as_deref())
                        .map(Into::into)
                        .unwrap_or(SqlValue::Null),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&ful.id).into(),
                    ful.version.into(),
                ],
            ));
            stmts.push(occ_abort_fulfillment_stmt());
        }

        let res = store.exec_batch_atomic(stmts).await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "ndr_event", ndr.id.as_str())?;
        if let Some(idx) = ful_upd_idx {
            ensure_occ_updated(res.get(idx).map_or(0, |r| r.rows_affected), "fulfillment", ful.id.as_str())?;
        }

        FulfillmentOpsRepository::find_ndr_event(store, &ctx.shop_id, &ndr.id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "ndr_event".into(),
                id: ndr.id.to_string(),
            })
    }

    /// Resolves an NDR action using a signed `TrackingLink` token bound to the order/fulfillment.
    pub async fn resolve_ndr_buyer_action_by_token(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        signing_secret: &[u8],
        raw_token: &str,
        input: ResolveNdrBuyerInput,
        now_ms: i64,
    ) -> Result<NdrEventDto, EngineError> {
        let clean_tok = raw_token.trim();
        if signing_secret.len() < MIN_TOKEN_SECRET_LEN || clean_tok.len() < 16 {
            return Err(EngineError::Unauthorized("Invalid tracking token".to_string()));
        }
        let hmac_hex = compute_hmac_sha256_hex(signing_secret, clean_tok.as_bytes())?;
        let link = FulfillmentTrackingV2Repository::find_tracking_link_by_hmac(
            store, &ctx.shop_id, &hmac_hex,
        )
        .await?
        .ok_or_else(|| EngineError::Unauthorized("Unknown tracking token".to_string()))?;
        if link.revoked_at_ms.is_some() || now_ms > link.expires_at_ms {
            return Err(EngineError::Unauthorized("Tracking link expired or revoked".to_string()));
        }
        if let Some(ref link_fid) = link.fulfillment_id {
            let ndr = FulfillmentOpsRepository::find_ndr_event(store, &ctx.shop_id, &input.ndr_id)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "ndr_event".into(),
                    id: input.ndr_id.to_string(),
                })?;
            if &ndr.fulfillment_id != link_fid {
                return Err(EngineError::NotFound {
                    entity: "ndr_event".into(),
                    id: ndr.id.to_string(),
                });
            }
        }
        Self::resolve_ndr_buyer_action_for_caller(
            store,
            ctx,
            None,
            Some(&link.order_id),
            input,
            now_ms,
        )
        .await
    }
}

fn validate_ndr_action_inputs(input: &ResolveNdrBuyerInput) -> Result<(), EngineError> {
    match input.action {
        NdrBuyerAction::UpdateAddressAndPhone => {
            if input.updated_address.is_none()
                || input
                    .updated_phone
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
            {
                return Err(EngineError::Validation {
                    code: "MISSING_NDR_ADDRESS_OR_PHONE",
                    message: "UPDATE_ADDRESS_AND_PHONE requires updated_address and updated_phone".to_string(),
                });
            }
        }
        NdrBuyerAction::UpdateAddress if input.updated_address.is_none() => {
            return Err(EngineError::Validation {
                code: "MISSING_NDR_ADDRESS",
                message: "UPDATE_ADDRESS requires updated_address".to_string(),
            });
        }
        NdrBuyerAction::AlternatePhone
            if input
                .updated_phone
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty) =>
        {
            return Err(EngineError::Validation {
                code: "MISSING_NDR_PHONE",
                message: "ALTERNATE_PHONE requires updated_phone".to_string(),
            });
        }
        _ => {}
    }
    Ok(())
}
