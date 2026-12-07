//! Incremental D1/SQLite `v1 -> v2` schema migration for `storeos-fulfillment`:
//! SLA/EDD tracking, billed weight discrepancy, RTO/RVP dispute metadata, per-parcel status,
//! POD fields, `tracking_links`, `scan_anomalies`, and `carrier_lane_slas` (`0` SQL FKs).

use storeos_mod_common::MigrationStep;

pub const V2_UPGRADE_STATEMENTS: &[&str] = &[
    "ALTER TABLE fulfillments ADD COLUMN promised_edd_ms INTEGER",
    "ALTER TABLE fulfillments ADD COLUMN sla_breached INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE fulfillments ADD COLUMN sla_breach_reason TEXT",
    "ALTER TABLE fulfillments ADD COLUMN billed_weight_grams INTEGER",
    "ALTER TABLE fulfillments ADD COLUMN weight_discrepancy_grams INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE fulfillments ADD COLUMN rto_awb_number TEXT",
    "ALTER TABLE fulfillments ADD COLUMN rto_reason_code TEXT",
    "ALTER TABLE fulfillments ADD COLUMN rvp_dispute_status TEXT NOT NULL DEFAULT 'NONE'",
    "ALTER TABLE fulfillments ADD COLUMN rvp_dispute_reason TEXT",
    "ALTER TABLE fulfillments ADD COLUMN max_ndr_attempts INTEGER NOT NULL DEFAULT 3",
    "ALTER TABLE fulfillments ADD COLUMN seller_payout_minor INTEGER NOT NULL DEFAULT 0",
    "CREATE INDEX IF NOT EXISTS idx_fulfillments_shop_order_group
     ON fulfillments(shop_id, order_group_id) WHERE deleted_at_ms IS NULL",
    "ALTER TABLE fulfillment_parcels ADD COLUMN parcel_status TEXT NOT NULL DEFAULT 'PENDING'",
    "ALTER TABLE fulfillment_parcels ADD COLUMN delivered_at_ms INTEGER",
    "ALTER TABLE fulfillment_parcels ADD COLUMN rto_delivered_at_ms INTEGER",
    "ALTER TABLE fulfillment_parcels ADD COLUMN canceled_at_ms INTEGER",
    "CREATE INDEX IF NOT EXISTS idx_fparcels_shop_tracking
     ON fulfillment_parcels(shop_id, tracking_number) WHERE deleted_at_ms IS NULL AND tracking_number IS NOT NULL",
    "ALTER TABLE shipment_tracking_events ADD COLUMN parcel_id TEXT",
    "ALTER TABLE shipment_tracking_events ADD COLUMN pod_photo_url TEXT",
    "ALTER TABLE shipment_tracking_events ADD COLUMN pod_signature_ref TEXT",
    "ALTER TABLE shipment_tracking_events ADD COLUMN receiver_name TEXT",
    "ALTER TABLE shipment_tracking_events ADD COLUMN receiver_relation TEXT",
    "ALTER TABLE shipment_tracking_events ADD COLUMN pod_lat_e7 INTEGER",
    "ALTER TABLE shipment_tracking_events ADD COLUMN pod_lng_e7 INTEGER",
    "ALTER TABLE shipment_tracking_events ADD COLUMN billed_weight_grams INTEGER",
    "ALTER TABLE shipment_tracking_events ADD COLUMN provider_sub_status TEXT",
    "CREATE TABLE IF NOT EXISTS tracking_links (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        order_id TEXT NOT NULL,
        order_group_id TEXT,
        fulfillment_id TEXT,
        token_hmac TEXT NOT NULL,
        token_prefix TEXT NOT NULL,
        expires_at_ms INTEGER NOT NULL,
        revoked_at_ms INTEGER,
        view_count INTEGER NOT NULL DEFAULT 0,
        last_viewed_at_ms INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        CHECK (view_count >= 0)
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_tracking_links_shop_hmac
     ON tracking_links(shop_id, token_hmac)",
    "CREATE INDEX IF NOT EXISTS idx_tracking_links_order
     ON tracking_links(shop_id, order_id, order_group_id)",
    "CREATE TABLE IF NOT EXISTS scan_anomalies (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        fulfillment_id TEXT NOT NULL,
        tracking_event_id TEXT,
        anomaly_kind TEXT NOT NULL,
        severity TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'OPEN',
        details_json TEXT NOT NULL DEFAULT '{}',
        billed_weight_grams INTEGER,
        chargeable_grams INTEGER,
        resolved_by TEXT,
        resolved_at_ms INTEGER,
        version INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_scan_anomalies_ful
     ON scan_anomalies(shop_id, fulfillment_id, status, created_at_ms DESC)",
    "CREATE TABLE IF NOT EXISTS carrier_lane_slas (
        id TEXT PRIMARY KEY,
        shop_id TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        origin_pin_prefix TEXT NOT NULL,
        dest_pin_prefix TEXT NOT NULL,
        mode TEXT NOT NULL,
        min_days INTEGER NOT NULL,
        max_days INTEGER NOT NULL,
        cutoff_hour_ist INTEGER NOT NULL DEFAULT 17,
        is_active INTEGER NOT NULL DEFAULT 1,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        CHECK (min_days >= 0 AND max_days >= min_days),
        CHECK (cutoff_hour_ist >= 0 AND cutoff_hour_ist <= 23),
        CHECK (is_active IN (0, 1))
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_carrier_lane_slas_unique
     ON carrier_lane_slas(shop_id, provider_id, origin_pin_prefix, dest_pin_prefix, mode)",
];

pub fn build_steps(
    primary_v1: &'static [&'static str],
    secondary_v1: &'static [&'static str],
) -> [MigrationStep; 3] {
    [
        MigrationStep {
            version: 1,
            statements: primary_v1,
        },
        MigrationStep {
            version: 1,
            statements: secondary_v1,
        },
        MigrationStep {
            version: 2,
            statements: V2_UPGRADE_STATEMENTS,
        },
    ]
}
