//! Digital downloads (with sanitized B2 keys), product cross-sells, and Odoo-style combo groups.

use crate::decoders::{decode_combo_item_row, decode_combo_row, decode_cross_sell_row, decode_download_row};
use crate::inputs::{AddComboItemInput, CreateComboInput, CreateCrossSellInput, CreateDownloadInput};
use crate::models::{ProductComboDto, ProductCrossSellDto, ProductDownloadDto};
use crate::products_service::opt_str_val;
use crate::repository::ProductRepository;
use serde_json::json;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    EngineError, ProductComboId, ProductComboItemId, ProductCrossSellId, ProductDownloadId,
    ProductId, RequestContext, ShopId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_write, require_non_empty, sanitize_b2_object_key, OutboxMutation,
};

pub struct MerchandisingService;

impl MerchandisingService {
    pub async fn register_download(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateDownloadInput,
        now_ms: i64,
    ) -> Result<ProductDownloadDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let _ = ProductRepository::find_product_by_id(store, ctx, &req.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: req.product_id.to_string(),
            })?;
        let label = require_non_empty(&req.label, "INVALID_DOWNLOAD_LABEL", "Download label", 120)?;
        let key = sanitize_b2_object_key(&req.b2_object_key)?;
        let max_dl = req.max_downloads.unwrap_or(5).clamp(1, 100);
        let id = ProductDownloadId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_downloads (id, shop_id, product_id, variant_id, label, b2_object_key, max_downloads, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    (&req.product_id).into(),
                    opt_str_val(req.variant_id.as_ref().map(|v| v.as_str())),
                    label.into(),
                    key.into(),
                    max_dl.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_download.created",
                json!({ "download_id": id.as_str(), "product_id": req.product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, product_id, variant_id, label, b2_object_key, max_downloads, version FROM product_downloads WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created download not found".to_string()))?;
        decode_download_row(&row, ctx)
    }

    pub async fn list_downloads(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        product_id: &ProductId,
    ) -> Result<Vec<ProductDownloadDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, product_id, variant_id, label, b2_object_key, max_downloads, version FROM product_downloads WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC LIMIT 50",
                vec![(&ctx.shop_id).into(), product_id.into()],
            )
            .await?;
        res.rows.iter().map(|r| decode_download_row(r, ctx)).collect()
    }

    pub async fn link_cross_sell(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateCrossSellInput,
        now_ms: i64,
    ) -> Result<ProductCrossSellDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        if req.product_id == req.target_product_id {
            return Err(EngineError::Validation {
                code: "SELF_CROSS_SELL_INVALID",
                message: "A product cannot cross-sell itself".to_string(),
            });
        }
        let id = ProductCrossSellId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_cross_sells (id, shop_id, product_id, target_product_id, relation_kind, sort_order, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    (&req.product_id).into(),
                    (&req.target_product_id).into(),
                    req.relation_kind.as_str().into(),
                    req.sort_order.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "product_cross_sell.linked",
                json!({ "id": id.as_str(), "product_id": req.product_id.as_str(), "target_product_id": req.target_product_id.as_str() }),
            ),
            now_ms,
        )
        .await?;
        let row = store
            .query_one_opt(
                "SELECT id, product_id, target_product_id, relation_kind, sort_order FROM product_cross_sells WHERE shop_id = ? AND id = ?",
                vec![(&ctx.shop_id).into(), (&id).into()],
            )
            .await?
            .ok_or_else(|| EngineError::Permanent("Created cross sell not found".to_string()))?;
        decode_cross_sell_row(&row)
    }

    pub async fn list_cross_sells(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        product_id: &ProductId,
    ) -> Result<Vec<ProductCrossSellDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, product_id, target_product_id, relation_kind, sort_order FROM product_cross_sells WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL ORDER BY sort_order ASC LIMIT 50",
                vec![shop_id.into(), product_id.into()],
            )
            .await?;
        res.rows.iter().map(decode_cross_sell_row).collect()
    }

    pub async fn create_combo_group(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreateComboInput,
        now_ms: i64,
    ) -> Result<ProductComboDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let name = require_non_empty(&req.name, "INVALID_COMBO_NAME", "Combo group name", 120)?;
        if req.min_choices < 1 || req.max_choices < req.min_choices || req.items.is_empty() {
            return Err(EngineError::Validation {
                code: "INVALID_COMBO_BOUNDS",
                message: "Combo must have at least 1 item and 1 <= min_choices <= max_choices".to_string(),
            });
        }
        let cid = ProductComboId::new();
        let mut stmts = vec![SqlStmt::new(
            "INSERT INTO product_combos (id, shop_id, name, sequence, min_choices, max_choices, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, NULL)",
            vec![
                (&cid).into(),
                (&ctx.shop_id).into(),
                name.into(),
                req.sequence.into(),
                req.min_choices.into(),
                req.max_choices.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        )];
        for (pid, extra) in req.items {
            let clean_extra = extra.as_d1_safe_i64()?;
            if clean_extra < 0 {
                return Err(EngineError::Validation {
                    code: "NEGATIVE_COMBO_EXTRA",
                    message: "Combo extra price must be >= 0".to_string(),
                });
            }
            stmts.push(SqlStmt::new(
                "INSERT INTO product_combo_items (id, shop_id, combo_id, product_id, extra_price_minor, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    ProductComboItemId::new().as_str().into(),
                    (&ctx.shop_id).into(),
                    (&cid).into(),
                    pid.as_str().into(),
                    clean_extra.into(),
                    now_ms.into(),
                ],
            ));
        }
        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named("product_combo.created", json!({ "combo_id": cid.as_str() })),
            now_ms,
        )
        .await?;
        Self::get_combo_group(store, &ctx.shop_id, &cid).await
    }

    pub async fn add_combo_item(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: AddComboItemInput,
        now_ms: i64,
    ) -> Result<ProductComboDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product", "write")?;
        let extra = req.extra_price_minor.as_d1_safe_i64()?;
        if extra < 0 {
            return Err(EngineError::Validation {
                code: "NEGATIVE_COMBO_EXTRA",
                message: "Combo extra price must be >= 0".to_string(),
            });
        }
        let item_id = ProductComboItemId::new();
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO product_combo_items (id, shop_id, combo_id, product_id, extra_price_minor, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, NULL)",
                vec![
                    (&item_id).into(),
                    (&ctx.shop_id).into(),
                    (&req.combo_id).into(),
                    (&req.product_id).into(),
                    extra.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named("product_combo.item_added", json!({ "combo_id": req.combo_id.as_str() })),
            now_ms,
        )
        .await?;
        Self::get_combo_group(store, &ctx.shop_id, &req.combo_id).await
    }

    async fn get_combo_group(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &ProductComboId,
    ) -> Result<ProductComboDto, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, name, sequence, min_choices, max_choices, version FROM product_combos WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_combo".to_string(),
                id: id.to_string(),
            })?;
        let mut combo = decode_combo_row(&row)?;
        let items_res = store
            .query_all(
                "SELECT id, combo_id, product_id, extra_price_minor FROM product_combo_items WHERE shop_id = ? AND combo_id = ? AND deleted_at_ms IS NULL LIMIT 50",
                vec![shop_id.into(), id.into()],
            )
            .await?;
        for r in &items_res.rows {
            combo.items.push(decode_combo_item_row(r)?);
        }
        Ok(combo)
    }
}
