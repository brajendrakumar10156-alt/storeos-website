//! Extended ledger SQL builders for shipping methods, adjustments, tax lines,
//! credit lines, and payment/dispute transactions (`storeos-order`).

use crate::models::{HydratedOrderDto, OrderCreditLineDto, OrderShippingMethodDto, OrderTransactionDto};
use crate::repository::OrderRepository;
use serde_json::Map;
use storeos_cart::decoders::{opt_i64_sql, opt_str_sql};
use storeos_kernel::db::SqlStmt;
use storeos_kernel::types::{
    OrderCreditLineId, OrderShippingAdjustmentId, OrderShippingMethodId, OrderShippingTaxLineId,
    OrderTransactionId,
};

pub fn append_shipping_and_trailers_stmts(
    stmts: &mut Vec<SqlStmt>,
    hydrated: &HydratedOrderDto,
    target_version: i64,
    now_ms: i64,
) {
    for sm in &hydrated.shipping_methods {
        let new_sm_id = if target_version != sm.version {
            OrderShippingMethodId::new()
        } else {
            sm.id.clone()
        };
        stmts.push(build_shipping_method_stmt(sm, &new_sm_id, target_version, now_ms));
        for sadj in &sm.adjustments {
            let aid = if target_version != sm.version {
                OrderShippingAdjustmentId::new()
            } else {
                sadj.id.clone()
            };
            stmts.push(SqlStmt::new(
                "INSERT INTO order_shipping_adjustments (
                    id, shop_id, order_id, version, shipping_method_id, promotion_id, promotion_code,
                    description, amount_minor, is_tax_inclusive, provider_id, metadata_json,
                    created_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&aid).into(),
                    (&sadj.shop_id).into(),
                    (&sadj.order_id).into(),
                    target_version.into(),
                    (&new_sm_id).into(),
                    opt_str_sql(sadj.promotion_id.as_ref().map(|v| v.as_str())),
                    opt_str_sql(sadj.promotion_code.as_deref()),
                    opt_str_sql(sadj.description.as_deref()),
                    sadj.amount_minor.into(),
                    sadj.is_tax_inclusive.into(),
                    opt_str_sql(sadj.provider_id.as_deref()),
                    OrderRepository::serialize_map(&sadj.metadata).into(),
                    now_ms.into(),
                ],
            ));
        }
        for stl in &sm.tax_lines {
            let tid = if target_version != sm.version {
                OrderShippingTaxLineId::new()
            } else {
                stl.id.clone()
            };
            stmts.push(SqlStmt::new(
                "INSERT INTO order_shipping_tax_lines (
                    id, shop_id, order_id, version, shipping_method_id, tax_rate_id, code,
                    description, rate_ppm, amount_minor, tax_component, provider_id, metadata_json,
                    created_at_ms, deleted_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&tid).into(),
                    (&stl.shop_id).into(),
                    (&stl.order_id).into(),
                    target_version.into(),
                    (&new_sm_id).into(),
                    opt_str_sql(stl.tax_rate_id.as_ref().map(|v| v.as_str())),
                    stl.code.clone().into(),
                    opt_str_sql(stl.description.as_deref()),
                    stl.rate_ppm.into(),
                    opt_i64_sql(stl.amount_minor),
                    stl.tax_component.to_string().into(),
                    opt_str_sql(stl.provider_id.as_deref()),
                    OrderRepository::serialize_map(&stl.metadata).into(),
                    now_ms.into(),
                ],
            ));
        }
    }

    for cl in &hydrated.credit_lines {
        let cid = if target_version != cl.version {
            OrderCreditLineId::new()
        } else {
            cl.id.clone()
        };
        stmts.push(build_credit_line_stmt(cl, &cid, target_version, now_ms));
    }

    for tx in &hydrated.transactions {
        let txid = if target_version != tx.version {
            OrderTransactionId::new()
        } else {
            tx.id.clone()
        };
        stmts.push(build_transaction_stmt(tx, &txid, target_version, now_ms));
    }
}

pub fn build_shipping_method_stmt(
    sm: &OrderShippingMethodDto,
    id: &OrderShippingMethodId,
    version: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_shipping_methods (
            id, shop_id, order_id, version, seller_id, shipping_option_id, shipping_profile_id,
            collection_point_id, return_id, claim_id, exchange_id, name, description, amount_minor,
            is_tax_inclusive, is_custom_amount, data_json, metadata_json, created_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            id.into(),
            (&sm.shop_id).into(),
            (&sm.order_id).into(),
            version.into(),
            opt_str_sql(sm.seller_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.shipping_option_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.shipping_profile_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.collection_point_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.return_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.claim_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(sm.exchange_id.as_ref().map(|v| v.as_str())),
            sm.name.clone().into(),
            opt_str_sql(sm.description.as_deref()),
            sm.amount_minor.into(),
            sm.is_tax_inclusive.into(),
            sm.is_custom_amount.into(),
            OrderRepository::serialize_map(&sm.data).into(),
            OrderRepository::serialize_map(&sm.metadata).into(),
            now_ms.into(),
        ],
    )
}

pub fn build_credit_line_stmt(
    cl: &OrderCreditLineDto,
    id: &OrderCreditLineId,
    version: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_credit_lines (
            id, shop_id, order_id, version, kind, reference, reference_id, amount_minor, note,
            metadata_json, created_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            id.into(),
            (&cl.shop_id).into(),
            (&cl.order_id).into(),
            version.into(),
            cl.kind.to_string().into(),
            opt_str_sql(cl.reference.as_deref()),
            opt_str_sql(cl.reference_id.as_deref()),
            cl.amount_minor.into(),
            opt_str_sql(cl.note.as_deref()),
            OrderRepository::serialize_map(&cl.metadata).into(),
            now_ms.into(),
        ],
    )
}

pub fn build_transaction_stmt(
    tx: &OrderTransactionDto,
    id: &OrderTransactionId,
    version: i64,
    now_ms: i64,
) -> SqlStmt {
    SqlStmt::new(
        "INSERT INTO order_transactions (
            id, shop_id, order_id, version, amount_minor, currency_code, reference, reference_id,
            return_id, claim_id, exchange_id, payment_collection_id, is_dispute_hold, note,
            metadata_json, created_at_ms, deleted_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        vec![
            id.into(),
            (&tx.shop_id).into(),
            (&tx.order_id).into(),
            version.into(),
            tx.amount_minor.into(),
            tx.currency_code.as_str().into(),
            opt_str_sql(tx.reference.as_deref()),
            opt_str_sql(tx.reference_id.as_deref()),
            opt_str_sql(tx.return_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(tx.claim_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(tx.exchange_id.as_ref().map(|v| v.as_str())),
            opt_str_sql(tx.payment_collection_id.as_ref().map(|v| v.as_str())),
            tx.is_dispute_hold.into(),
            opt_str_sql(tx.note.as_deref()),
            OrderRepository::serialize_map(&Map::new()).into(),
            now_ms.into(),
        ],
    )
}
