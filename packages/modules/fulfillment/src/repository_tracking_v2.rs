//! D1 SQLite repository queries for v2 tracking links, multi-parcel statuses, anomalies & SLAs.

use crate::decoders_ops::decode_fulfillment_row;
use crate::decoders_tracking_v2::{
    decode_carrier_lane_sla_row, decode_fulfillment_parcel_v2_row, decode_fulfillment_v2_meta_row,
    decode_scan_anomaly_row, decode_tracking_link_row,
};
use crate::models::FulfillmentDto;
use crate::models_tracking_v2::{
    CarrierLaneSlaDto, FulfillmentParcelV2Dto, FulfillmentV2MetaDto, ScanAnomalyDto,
    TrackingLinkRecord,
};
use crate::repository_ops::FulfillmentOpsRepository;
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, FulfillmentId, OrderId, ShopId, TrackingLinkId};
use storeos_mod_common::row_opt_i64;

pub struct FulfillmentTrackingV2Repository;

impl FulfillmentTrackingV2Repository {
    pub async fn find_fulfillment_v2_meta(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Option<FulfillmentV2MetaDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, promised_edd_ms, sla_breached, sla_breach_reason, billed_weight_grams,
                        weight_discrepancy_grams, rto_awb_number, rto_reason_code,
                        rvp_dispute_status, rvp_dispute_reason, max_ndr_attempts, seller_payout_minor
                 FROM fulfillments
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        row.as_ref().map(decode_fulfillment_v2_meta_row).transpose()
    }

    pub async fn list_parcels_v2(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<FulfillmentParcelV2Dto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, package_type_id, case_no, length_mm, width_mm, height_mm,
                        net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams,
                        chargeable_grams, tracking_number, parcel_status, delivered_at_ms,
                        rto_delivered_at_ms, canceled_at_ms
                 FROM fulfillment_parcels
                 WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL
                 ORDER BY case_no ASC LIMIT 100",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows
            .iter()
            .map(decode_fulfillment_parcel_v2_row)
            .collect()
    }

    pub async fn list_fulfillments_by_order_or_group(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
        order_group_id: Option<&str>,
    ) -> Result<Vec<FulfillmentDto>, EngineError> {
        let res = if let Some(og_id) = order_group_id.map(str::trim).filter(|s| !s.is_empty()) {
            store
                .query_all(
                    "SELECT id, shop_id, seller_id, order_id, order_group_id, location_id, shipping_option_id, provider_id, pickup_manifest_id, workflow_mode, fulfillment_status, tracking_status, is_return, requires_shipping, awb_number, carrier_name, carrier_mode, zone_label, destination_pincode, weight_grams, volumetric_grams, chargeable_grams, freight_cost_minor, platform_fee_minor, collectable_cod_minor, cod_advance_paid_minor, value_of_goods_minor, requires_eway_bill, eway_bill_id, ewb_number, eway_status, crf_id, bank_utr, cod_remitted_at_ms, delivery_otp_required, delivery_otp_verified, pod_signature_ref, pod_photo_url, packed_at_ms, shipped_at_ms, delivered_at_ms, canceled_at_ms, rto_initiated_at_ms, rto_delivered_at_ms, delivery_address_json, data_json, metadata_json, version, created_at_ms, updated_at_ms
                     FROM fulfillments
                     WHERE shop_id = ? AND (order_id = ? OR order_group_id = ?) AND deleted_at_ms IS NULL
                     ORDER BY created_at_ms ASC LIMIT 50",
                    vec![shop_id.into(), order_id.into(), og_id.into()],
                )
                .await?
        } else {
            store
                .query_all(
                    "SELECT id, shop_id, seller_id, order_id, order_group_id, location_id, shipping_option_id, provider_id, pickup_manifest_id, workflow_mode, fulfillment_status, tracking_status, is_return, requires_shipping, awb_number, carrier_name, carrier_mode, zone_label, destination_pincode, weight_grams, volumetric_grams, chargeable_grams, freight_cost_minor, platform_fee_minor, collectable_cod_minor, cod_advance_paid_minor, value_of_goods_minor, requires_eway_bill, eway_bill_id, ewb_number, eway_status, crf_id, bank_utr, cod_remitted_at_ms, delivery_otp_required, delivery_otp_verified, pod_signature_ref, pod_photo_url, packed_at_ms, shipped_at_ms, delivered_at_ms, canceled_at_ms, rto_initiated_at_ms, rto_delivered_at_ms, delivery_address_json, data_json, metadata_json, version, created_at_ms, updated_at_ms
                     FROM fulfillments
                     WHERE shop_id = ? AND order_id = ? AND deleted_at_ms IS NULL
                     ORDER BY created_at_ms ASC LIMIT 50",
                    vec![shop_id.into(), order_id.into()],
                )
                .await?
        };
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            let fid: FulfillmentId = storeos_mod_common::row_typed_id(r, "id")?;
            let items = FulfillmentOpsRepository::list_items(store, shop_id, &fid).await?;
            let labels = FulfillmentOpsRepository::list_labels(store, shop_id, &fid).await?;
            out.push(decode_fulfillment_row(r, items, labels)?);
        }
        Ok(out)
    }

    pub async fn find_tracking_link_by_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        token_hmac: &str,
    ) -> Result<Option<TrackingLinkRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, order_group_id, fulfillment_id, token_hmac, token_prefix,
                        expires_at_ms, revoked_at_ms, view_count, version
                 FROM tracking_links WHERE shop_id = ? AND token_hmac = ? LIMIT 1",
                vec![shop_id.into(), token_hmac.into()],
            )
            .await?;
        row.as_ref().map(decode_tracking_link_row).transpose()
    }

    pub async fn find_tracking_link_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        link_id: &TrackingLinkId,
    ) -> Result<Option<TrackingLinkRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, order_id, order_group_id, fulfillment_id, token_hmac, token_prefix,
                        expires_at_ms, revoked_at_ms, view_count, version
                 FROM tracking_links WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), link_id.into()],
            )
            .await?;
        row.as_ref().map(decode_tracking_link_row).transpose()
    }

    pub async fn list_scan_anomalies(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<ScanAnomalyDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, tracking_event_id, anomaly_kind, severity, status,
                        details_json, billed_weight_grams, chargeable_grams, resolved_by, resolved_at_ms,
                        version, created_at_ms
                 FROM scan_anomalies
                 WHERE shop_id = ? AND fulfillment_id = ?
                 ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_scan_anomaly_row).collect()
    }

    pub async fn find_matching_lane_sla(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        provider_id: &str,
        origin_pin: &str,
        dest_pin: &str,
        mode: &str,
    ) -> Result<Option<CarrierLaneSlaDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, provider_id, origin_pin_prefix, dest_pin_prefix, mode,
                        min_days, max_days, cutoff_hour_ist, is_active
                 FROM carrier_lane_slas
                 WHERE shop_id = ? AND provider_id = ? AND mode = ? AND is_active = 1
                 ORDER BY LENGTH(origin_pin_prefix) DESC, LENGTH(dest_pin_prefix) DESC LIMIT 100",
                vec![shop_id.into(), provider_id.into(), mode.into()],
            )
            .await?;
        let orig = origin_pin.trim();
        let dest = dest_pin.trim();
        for row in &res.rows {
            let lane = decode_carrier_lane_sla_row(row)?;
            let o_ok = lane.origin_pin_prefix == "*" || orig.starts_with(&lane.origin_pin_prefix);
            let d_ok = lane.dest_pin_prefix == "*" || dest.starts_with(&lane.dest_pin_prefix);
            if o_ok && d_ok {
                return Ok(Some(lane));
            }
        }
        Ok(None)
    }

    pub async fn max_ndr_attempt_no(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT MAX(attempt_no) AS max_att FROM ndr_events WHERE shop_id = ? AND fulfillment_id = ? LIMIT 1",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        Ok(row
            .as_ref()
            .and_then(|r| row_opt_i64(r, "max_att"))
            .unwrap_or(0)
            .max(0))
    }
}
