//! D1/SQLite repository layer for `storeos-subscription` (Part 1: Plans, Items, Mandates, Subscriptions).

use crate::decoders::{
    decode_mandate_row, decode_plan_item_row, decode_plan_row, decode_sub_item_row,
    decode_subscription_row,
};
use crate::inputs::{SubscriptionFilter, SubscriptionPlanFilter};
use crate::models::{
    CustomerSubscriptionDto, SubscriptionItemDto, SubscriptionMandateDto, SubscriptionPlanDto,
    SubscriptionPlanItemDto,
};
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::types::{
    CustomerId, EngineError, FindParams, PaginatedResponse, ShopId, SubscriptionId,
    SubscriptionMandateId, SubscriptionPlanId,
};
use storeos_mod_common::{normalize_limit_offset, row_i64, row_opt_i64, row_opt_str, row_str};

pub struct SubscriptionRepository;

pub(crate) fn opt_str_sql(val: Option<&str>) -> SqlValue {
    match val.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

pub(crate) fn opt_i64_sql(val: Option<i64>) -> SqlValue {
    match val {
        Some(v) => v.into(),
        None => SqlValue::Null,
    }
}

impl SubscriptionRepository {
    /// Verifies store operational status & customer status without requiring PII DEK keys.
    pub async fn verify_store_and_customer_active(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<(String, String), EngineError> {
        let store_row = store
            .query_one_opt(
                "SELECT timezone, operational_status FROM stores WHERE id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "store".to_string(),
                id: shop_id.to_string(),
            })?;
        let op = row_opt_str(&store_row, "operational_status").unwrap_or_else(|| "ACTIVE".to_string());
        if op.eq_ignore_ascii_case("SUSPENDED") {
            return Err(EngineError::Forbidden {
                resource: "subscription".to_string(),
                operation: "store_suspended".to_string(),
            });
        }
        let tz = row_opt_str(&store_row, "timezone").unwrap_or_else(|| "Asia/Kolkata".to_string());

        let cust_row = store
            .query_one_opt(
                "SELECT status, gst_category, erased_at_ms FROM customers WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "customer".to_string(),
                id: customer_id.to_string(),
            })?;
        if row_opt_i64(&cust_row, "erased_at_ms").is_some() {
            return Err(EngineError::Forbidden {
                resource: "customer".to_string(),
                operation: "customer_erased".to_string(),
            });
        }
        let c_status = row_str(&cust_row, "status")?;
        if !c_status.eq_ignore_ascii_case("ACTIVE") {
            return Err(EngineError::Forbidden {
                resource: "customer".to_string(),
                operation: format!("customer_status_{}", c_status.to_ascii_lowercase()),
            });
        }
        let gst_cat = row_opt_str(&cust_row, "gst_category").unwrap_or_else(|| "UNREGISTERED".to_string());
        Ok((tz, gst_cat))
    }

    pub async fn find_plan_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        plan_id: &SubscriptionPlanId,
    ) -> Result<Option<SubscriptionPlanDto>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT * FROM subscription_plans WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), plan_id.into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let items = Self::list_plan_items(store, shop_id, plan_id).await?;
        Ok(Some(decode_plan_row(&row, items)?))
    }

    pub async fn list_plan_items(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        plan_id: &SubscriptionPlanId,
    ) -> Result<Vec<SubscriptionPlanItemDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM subscription_plan_items WHERE shop_id = ? AND plan_id = ? ORDER BY sort_order ASC, id ASC LIMIT 50",
                vec![shop_id.into(), plan_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_plan_item_row).collect()
    }

    pub async fn list_plans(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &SubscriptionPlanFilter,
    ) -> Result<PaginatedResponse<SubscriptionPlanDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let mut clauses = vec!["shop_id = ?", "deleted_at_ms IS NULL"];
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        if filter.active_only == Some(true) {
            clauses.push("is_active = 1");
        }
        if let Some(pk) = filter.plan_kind {
            clauses.push("plan_kind = ?");
            params.push(pk.as_str().into());
        }
        let where_sql = clauses.join(" AND ");
        let count_row = store
            .query_one_opt(&format!("SELECT COUNT(1) AS total FROM subscription_plans WHERE {where_sql}"), params.clone())
            .await?;
        let total = count_row.as_ref().and_then(|r| row_i64(r, "total").ok()).unwrap_or(0).max(0) as u64;
        params.push(limit.into());
        params.push(offset.into());
        let rows = store
            .query_all(
                &format!("SELECT * FROM subscription_plans WHERE {where_sql} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"),
                params,
            )
            .await?;
        let mut out = Vec::with_capacity(rows.rows.len());
        for r in &rows.rows {
            let pid = storeos_mod_common::row_typed_id::<storeos_kernel::types::ids_subscription::SubscriptionPlanTag>(r, "id")?;
            let items = Self::list_plan_items(store, shop_id, &pid).await?;
            out.push(decode_plan_row(r, items)?);
        }
        let fp = FindParams {
            limit: page,
            offset: filter.skip,
            ..Default::default()
        };
        Ok(PaginatedResponse::from_offset(out, total, &fp))
    }

    pub async fn find_mandate_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        mandate_id: &SubscriptionMandateId,
    ) -> Result<Option<SubscriptionMandateDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM subscription_mandates WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), mandate_id.into()],
            )
            .await?;
        row.as_ref().map(decode_mandate_row).transpose()
    }

    pub async fn list_customer_mandates(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<SubscriptionMandateDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM subscription_mandates WHERE shop_id = ? AND customer_id = ? ORDER BY created_at_ms DESC LIMIT 50",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_mandate_row).collect()
    }

    pub async fn find_subscription_raw_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Option<(CustomerSubscriptionDto, Option<String>, Option<i64>)>, EngineError> {
        let Some(row) = store
            .query_one_opt(
                "SELECT * FROM customer_subscriptions WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?
        else {
            return Ok(None);
        };
        let secret_hmac = row_opt_str(&row, "portal_client_secret_hmac");
        let secret_exp = row_opt_i64(&row, "portal_secret_expires_at_ms");
        let items = Self::list_subscription_items(store, shop_id, sub_id).await?;
        Ok(Some((decode_subscription_row(&row, items)?, secret_hmac, secret_exp)))
    }

    pub async fn find_subscription_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Option<CustomerSubscriptionDto>, EngineError> {
        Ok(Self::find_subscription_raw_by_id(store, shop_id, sub_id).await?.map(|(s, _, _)| s))
    }

    pub async fn list_subscription_items(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        sub_id: &SubscriptionId,
    ) -> Result<Vec<SubscriptionItemDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT * FROM customer_subscription_items WHERE shop_id = ? AND subscription_id = ? AND is_active = 1 ORDER BY id ASC LIMIT 50",
                vec![shop_id.into(), sub_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_sub_item_row).collect()
    }

    pub async fn list_subscriptions(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &SubscriptionFilter,
    ) -> Result<PaginatedResponse<CustomerSubscriptionDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let mut clauses = vec!["shop_id = ?", "deleted_at_ms IS NULL"];
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        if let Some(cid) = &filter.customer_id {
            clauses.push("customer_id = ?");
            params.push(cid.into());
        }
        if let Some(pid) = &filter.plan_id {
            clauses.push("plan_id = ?");
            params.push(pid.into());
        }
        if let Some(st) = &filter.status {
            clauses.push("status = ?");
            params.push(st.trim().to_ascii_uppercase().into());
        }
        let where_sql = clauses.join(" AND ");
        let count_row = store
            .query_one_opt(&format!("SELECT COUNT(1) AS total FROM customer_subscriptions WHERE {where_sql}"), params.clone())
            .await?;
        let total = count_row.as_ref().and_then(|r| row_i64(r, "total").ok()).unwrap_or(0).max(0) as u64;
        params.push(limit.into());
        params.push(offset.into());
        let rows = store
            .query_all(
                &format!("SELECT * FROM customer_subscriptions WHERE {where_sql} ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"),
                params,
            )
            .await?;
        let mut out = Vec::with_capacity(rows.rows.len());
        for r in &rows.rows {
            let sid = storeos_mod_common::row_typed_id::<storeos_kernel::types::ids_subscription::SubscriptionTag>(r, "id")?;
            let items = Self::list_subscription_items(store, shop_id, &sid).await?;
            out.push(decode_subscription_row(r, items)?);
        }
        let fp = FindParams {
            limit: page,
            offset: filter.skip,
            ..Default::default()
        };
        Ok(PaginatedResponse::from_offset(out, total, &fp))
    }

    pub fn insert_plan_item_stmt(it: &SubscriptionPlanItemDto, now_ms: i64) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO subscription_plan_items (id, shop_id, plan_id, item_kind, product_id, variant_id, title, hsn_sac_code, is_service, unit_amount_minor, default_qty, is_qty_mutable, min_qty, max_qty, gst_rate_bps, sort_order, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&it.id).into(),
                (&it.shop_id).into(),
                (&it.plan_id).into(),
                it.item_kind.as_str().into(),
                it.product_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                it.variant_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                it.title.as_str().into(),
                it.hsn_sac_code.as_str().into(),
                it.is_service.into(),
                it.unit_amount_minor.0.into(),
                i64::from(it.default_qty).into(),
                it.is_qty_mutable.into(),
                i64::from(it.min_qty).into(),
                i64::from(it.max_qty).into(),
                i64::from(it.gst_rate_bps).into(),
                i64::from(it.sort_order).into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )
    }

    pub fn insert_sub_item_stmt(it: &SubscriptionItemDto, now_ms: i64) -> SqlStmt {
        SqlStmt::new(
            "INSERT INTO customer_subscription_items (id, shop_id, subscription_id, plan_item_id, item_kind, product_id, variant_id, title, hsn_sac_code, is_service, qty, unit_amount_minor, gst_rate_bps, is_active, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&it.id).into(),
                (&it.shop_id).into(),
                (&it.subscription_id).into(),
                it.plan_item_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                it.item_kind.as_str().into(),
                it.product_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                it.variant_id.as_ref().map(Into::into).unwrap_or(SqlValue::Null),
                it.title.as_str().into(),
                it.hsn_sac_code.as_str().into(),
                it.is_service.into(),
                i64::from(it.qty).into(),
                it.unit_amount_minor.0.into(),
                i64::from(it.gst_rate_bps).into(),
                it.is_active.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )
    }

    pub fn meta_json(map: &Map<String, Value>) -> Result<String, EngineError> {
        serde_json::to_string(map).map_err(|e| EngineError::Permanent(e.to_string()))
    }
}
