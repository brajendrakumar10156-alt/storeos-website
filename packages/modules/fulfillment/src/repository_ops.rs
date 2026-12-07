//! Repository queries for Fulfillments, Items, Labels, Parcels, PackingSlips, Manifests, NDR & CRF.

use crate::decoders_ops::{
    decode_cod_remittance_batch_row, decode_fulfillment_item_row, decode_fulfillment_label_row,
    decode_fulfillment_parcel_row, decode_fulfillment_row, decode_ndr_event_row,
    decode_packing_slip_row, decode_pickup_manifest_row, decode_tracking_event_row,
};
use crate::models::{FulfillmentDto, FulfillmentItemDto, FulfillmentLabelDto};
use crate::models_logistics::{
    CodRemittanceBatchDto, FulfillmentParcelDto, NdrEventDto, PackingSlipDto, PickupManifestDto,
    TrackingEventDto,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{
    EngineError, FulfillmentId, FulfillmentParcelId, NdrEventId, OrderId, PickupManifestId,
    ShopId,
};

pub struct FulfillmentOpsRepository;

const FULFILLMENT_COLS: &str = "id, shop_id, seller_id, order_id, order_group_id, location_id, shipping_option_id, provider_id, pickup_manifest_id, workflow_mode, fulfillment_status, tracking_status, is_return, requires_shipping, awb_number, carrier_name, carrier_mode, zone_label, destination_pincode, weight_grams, volumetric_grams, chargeable_grams, freight_cost_minor, platform_fee_minor, collectable_cod_minor, cod_advance_paid_minor, value_of_goods_minor, requires_eway_bill, eway_bill_id, ewb_number, eway_status, crf_id, bank_utr, cod_remitted_at_ms, delivery_otp_required, delivery_otp_verified, pod_signature_ref, pod_photo_url, packed_at_ms, shipped_at_ms, delivered_at_ms, canceled_at_ms, rto_initiated_at_ms, rto_delivered_at_ms, delivery_address_json, data_json, metadata_json, version, created_at_ms, updated_at_ms";

impl FulfillmentOpsRepository {
    pub async fn find_fulfillment(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &FulfillmentId,
    ) -> Result<Option<FulfillmentDto>, EngineError> {
        let sql = format!(
            "SELECT {FULFILLMENT_COLS} FROM fulfillments WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), id.into()])
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let items = Self::list_items(store, shop_id, id).await?;
        let labels = Self::list_labels(store, shop_id, id).await?;
        Ok(Some(decode_fulfillment_row(&r, items, labels)?))
    }

    pub async fn find_fulfillment_by_awb(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        awb: &str,
    ) -> Result<Option<FulfillmentDto>, EngineError> {
        let sql = format!(
            "SELECT {FULFILLMENT_COLS} FROM fulfillments WHERE shop_id = ? AND awb_number = ? AND deleted_at_ms IS NULL LIMIT 1"
        );
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), awb.into()])
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let fid: FulfillmentId = storeos_mod_common::row_typed_id(&r, "id")?;
        let items = Self::list_items(store, shop_id, &fid).await?;
        let labels = Self::list_labels(store, shop_id, &fid).await?;
        Ok(Some(decode_fulfillment_row(&r, items, labels)?))
    }

    pub async fn find_fulfillment_by_awb_or_parcel(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        awb_or_parcel: &str,
    ) -> Result<Option<(FulfillmentDto, Option<FulfillmentParcelId>)>, EngineError> {
        let clean = awb_or_parcel.trim();
        if clean.is_empty() {
            return Ok(None);
        }
        if let Some(ful) = Self::find_fulfillment_by_awb(store, shop_id, clean).await? {
            return Ok(Some((ful, None)));
        }
        let row = store
            .query_one_opt(
                "SELECT id, fulfillment_id FROM fulfillment_parcels WHERE shop_id = ? AND tracking_number = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), clean.into()],
            )
            .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        let pid: FulfillmentParcelId = storeos_mod_common::row_typed_id(&r, "id")?;
        let fid: FulfillmentId = storeos_mod_common::row_typed_id(&r, "fulfillment_id")?;
        let Some(ful) = Self::find_fulfillment(store, shop_id, &fid).await? else {
            return Ok(None);
        };
        Ok(Some((ful, Some(pid))))
    }

    pub async fn list_fulfillments_by_order(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_id: &OrderId,
    ) -> Result<Vec<FulfillmentDto>, EngineError> {
        let sql = format!(
            "SELECT {FULFILLMENT_COLS} FROM fulfillments WHERE shop_id = ? AND order_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 50"
        );
        let res = store
            .query_all(&sql, vec![shop_id.into(), order_id.into()])
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for r in &res.rows {
            let fid: FulfillmentId = storeos_mod_common::row_typed_id(r, "id")?;
            let items = Self::list_items(store, shop_id, &fid).await?;
            let labels = Self::list_labels(store, shop_id, &fid).await?;
            out.push(decode_fulfillment_row(r, items, labels)?);
        }
        Ok(out)
    }

    pub async fn list_items(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<FulfillmentItemDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, line_item_id, variant_id, inventory_item_id, title, sku, barcode, hsn_code, quantity, packed_quantity, unit_weight_grams, length_mm, width_mm, height_mm, lot_code
                 FROM fulfillment_items WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL ORDER BY id ASC LIMIT 200",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_fulfillment_item_row).collect()
    }

    pub async fn list_labels(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<FulfillmentLabelDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, tracking_number, tracking_url, label_url, case_no, is_return_label
                 FROM fulfillment_labels WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL ORDER BY case_no ASC LIMIT 100",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_fulfillment_label_row).collect()
    }

    pub async fn list_parcels(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<FulfillmentParcelDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, package_type_id, case_no, length_mm, width_mm, height_mm, net_weight_grams, tare_weight_grams, gross_weight_grams, volumetric_grams, chargeable_grams, tracking_number
                 FROM fulfillment_parcels WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL ORDER BY case_no ASC LIMIT 100",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_fulfillment_parcel_row).collect()
    }

    pub async fn list_packing_slips(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<PackingSlipDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, fulfillment_id, slip_number, from_case_no, to_case_no, slip_status, net_weight_grams, gross_weight_grams, packed_by, items_json, created_at_ms
                 FROM packing_slips WHERE shop_id = ? AND fulfillment_id = ? AND deleted_at_ms IS NULL ORDER BY from_case_no ASC LIMIT 100",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_packing_slip_row).collect()
    }

    pub async fn find_pickup_manifest(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &PickupManifestId,
    ) -> Result<Option<PickupManifestDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, seller_id, location_id, provider_id, manifest_number, manifest_status, dock_code, transporter_id, driver_name, driver_phone, vehicle_no, lr_no, max_weight_grams, total_weight_grams, parcel_count, dispatched_at_ms, completed_at_ms, version
                 FROM pickup_manifests WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(decode_pickup_manifest_row).transpose()
    }

    pub async fn list_tracking_events(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        fulfillment_id: &FulfillmentId,
    ) -> Result<Vec<TrackingEventDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, fulfillment_id, awb_number, status_code, status_label, location_city, hub_name, remarks, is_return, delivery_otp_verified, qc_passed, qc_image_url, qc_failure_reason, event_time_ms
                 FROM shipment_tracking_events WHERE shop_id = ? AND fulfillment_id = ? ORDER BY event_time_ms ASC, created_at_ms ASC LIMIT 200",
                vec![shop_id.into(), fulfillment_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_tracking_event_row).collect()
    }

    pub async fn find_ndr_event(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &NdrEventId,
    ) -> Result<Option<NdrEventDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, fulfillment_id, awb_number, attempt_no, reason_code, reason_text, ndr_status, buyer_action, updated_phone, reschedule_date, action_taken_at_ms, created_at_ms
                 FROM ndr_events WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        row.as_ref().map(decode_ndr_event_row).transpose()
    }

    pub async fn list_cod_remittance_batches(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<Vec<CodRemittanceBatchDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, provider_id, crf_id, bank_utr, remitted_at_ms, gross_cod_minor, freight_deducted_minor, cod_fee_deducted_minor, rto_charge_deducted_minor, net_remitted_minor, fulfillment_ids_json
                 FROM cod_remittance_batches WHERE shop_id = ? ORDER BY remitted_at_ms DESC LIMIT 100",
                vec![shop_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_cod_remittance_batch_row).collect()
    }
}
