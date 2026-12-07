//! Product marketplace moderation transitions and cascade soft-delete.

use crate::inputs::ModerateProductInput;
use crate::models::{ProductDto, ProductStatus};
use crate::products_service::opt_own_val;
use crate::repository::ProductRepository;
use crate::validators::can_transition_status;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{DomainEvent, EventSink};
use storeos_kernel::types::{EngineError, ProductId, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, normalize_optional_clean, table_exists, OutboxMutation,
};

pub struct ProductLifecycleService;

impl ProductLifecycleService {
    pub async fn moderate_or_transition_status(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        req: ModerateProductInput,
        now_ms: i64,
    ) -> Result<ProductDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let existing = ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })?;
        let expected_version = req.expected_version.unwrap_or(existing.version);
        if expected_version != existing.version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Product version conflict: expected {expected_version}, actual {}",
                    existing.version
                ),
            });
        }
        if !can_transition_status(existing.status, req.target_status) {
            return Err(EngineError::Validation {
                code: "INVALID_PRODUCT_STATUS_TRANSITION",
                message: format!(
                    "Cannot transition product from {} to {}",
                    existing.status.as_str(),
                    req.target_status.as_str()
                ),
            });
        }
        let reason = normalize_optional_clean(
            req.reason,
            "INVALID_MODERATION_REASON",
            "Moderation reason",
            512,
        )?;
        if req.target_status == ProductStatus::Rejected && reason.is_none() {
            return Err(EngineError::Validation {
                code: "MISSING_REJECTION_REASON",
                message: "Rejecting a proposed marketplace product requires a moderation reason"
                    .to_string(),
            });
        }
        if req.target_status == ProductStatus::Active
            && existing.origin_country.as_deref().is_some_and(|c| c != "IN")
            && existing.importer_info.is_none()
        {
            return Err(EngineError::Validation {
                code: "MISSING_IMPORTER_FOR_ORIGIN",
                message: "Cannot publish imported product without Legal Metrology importer_info"
                    .to_string(),
            });
        }

        let outbox = if req.target_status == ProductStatus::Active && existing.status != ProductStatus::Active {
            OutboxMutation::named(
                "product.published",
                json!({ "product_id": id.as_str(), "from": existing.status.as_str(), "to": req.target_status.as_str(), "title": existing.title }),
            )
            .with_event(DomainEvent::ProductPublished {
                shop_id: ctx.shop_id.clone(),
                product_id: id.clone(),
                title: existing.title.clone(),
            })
        } else {
            OutboxMutation::named(
                "product.status_changed",
                json!({ "product_id": id.as_str(), "from": existing.status.as_str(), "to": req.target_status.as_str() }),
            )
        };
        let results = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE products SET status = ?, moderation_reason = ?, version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL",
                vec![
                    req.target_status.as_str().into(),
                    opt_own_val(reason),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    id.into(),
                    expected_version.into(),
                ],
            )],
            outbox,
            now_ms,
        )
        .await?;
        if results.first().map(|r| r.rows_affected).unwrap_or(0) == 0 {
            return Err(EngineError::Conflict {
                message: format!("Concurrent state update conflicted on product {id}"),
            });
        }
        ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn soft_delete_product(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &ProductId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "delete")?;
        let existing = ProductRepository::find_product_by_id(store, ctx, id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: id.to_string(),
            })?;
        let mut stmts = vec![
            SqlStmt::new("UPDATE products SET deleted_at_ms = ?, updated_at_ms = ?, version = version + 1 WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into(), existing.version.into()]),
            SqlStmt::new("UPDATE product_variants SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_options SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_option_values SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND option_id IN (SELECT id FROM product_options WHERE shop_id = ? AND product_id = ?)", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_variant_option_values SET deleted_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND variant_id IN (SELECT id FROM product_variants WHERE shop_id = ? AND product_id = ?)", vec![now_ms.into(), (&ctx.shop_id).into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_option_exclusions SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_images SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_variant_images SET deleted_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND variant_id IN (SELECT id FROM product_variants WHERE shop_id = ? AND product_id = ?)", vec![now_ms.into(), (&ctx.shop_id).into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE variant_inventory_items SET deleted_at_ms = ? WHERE shop_id = ? AND deleted_at_ms IS NULL AND variant_id IN (SELECT id FROM product_variants WHERE shop_id = ? AND product_id = ?)", vec![now_ms.into(), (&ctx.shop_id).into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_category_products SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_collection_products SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_tag_products SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_attribute_values SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_downloads SET deleted_at_ms = ?, updated_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()]),
            SqlStmt::new("UPDATE product_cross_sells SET deleted_at_ms = ? WHERE shop_id = ? AND (product_id = ? OR target_product_id = ?) AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into(), id.into()]),
            SqlStmt::new("UPDATE product_combo_items SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL", vec![now_ms.into(), (&ctx.shop_id).into(), id.into()]),
        ];
        if table_exists(store, "product_sales_channels").await? {
            stmts.push(SqlStmt::new(
                "UPDATE product_sales_channels SET deleted_at_ms = ? WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), (&ctx.shop_id).into(), id.into()],
            ));
        }
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "product.deleted",
                json!({ "product_id": id.as_str(), "handle": existing.handle }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: format!("Concurrent update conflicted deleting product {id}"),
            });
        }
        Ok(())
    }
}
