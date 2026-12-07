//! Option-combination matrix generator (respecting exclusions) & step-aligned purchase bounds.

use crate::inputs::GenerateMatrixInput;
use crate::models::{ProductOptionValueDto, ProductVariantDto, PurchaseBoundsDto, VariantCreationMode};
use crate::products_service::{opt_i64_val, opt_own_val, opt_str_val};
use crate::repository::ProductRepository;
use crate::validators::{canonical_pair_order, compute_aligned_max_purchase, MAX_VARIANT_MATRIX};
use serde_json::json;
use std::collections::HashSet;
use storeos_kernel::db::{SqlStmt, SqlStore, MAX_D1_BATCH_STATEMENTS};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{EngineError, ProductId, RequestContext, ShopId, UlidId, VariantId};
use storeos_mod_common::{commit_with_outbox, guard_write, normalize_sku, row_str, OutboxMutation};

pub struct VariantMatrixService;

impl VariantMatrixService {
    pub async fn generate_variants_matrix(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: GenerateMatrixInput,
        now_ms: i64,
    ) -> Result<Vec<ProductVariantDto>, EngineError> {
        guard_write(ctx, &ctx.shop_id, "product_variant", "write")?;
        let product = ProductRepository::find_product_by_id(store, ctx, &req.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: req.product_id.to_string(),
            })?;
        let requested_set: HashSet<String> =
            req.option_ids.iter().map(|id| id.to_string()).collect();
        let active_groups: Vec<&[ProductOptionValueDto]> = product
            .options
            .iter()
            .filter(|o| {
                o.create_variants_mode == VariantCreationMode::Always
                    && !o.values.is_empty()
                    && (requested_set.is_empty() || requested_set.contains(o.id.as_str()))
            })
            .map(|o| o.values.as_slice())
            .collect();
        if active_groups.is_empty() {
            return Err(EngineError::Validation {
                code: "NO_VARIANT_MATRIX_OPTIONS",
                message: "No ALWAYS-mode product options with values found for matrix generation"
                    .to_string(),
            });
        }

        let excluded_pairs = load_exclusion_pairs(store, &ctx.shop_id, &req.product_id).await?;
        let mut combos: Vec<Vec<&ProductOptionValueDto>> = vec![Vec::new()];
        for group in active_groups {
            let mut next = Vec::new();
            for prefix in &combos {
                for val in group {
                    let clashes = prefix.iter().any(|prev| {
                        canonical_pair_order(prev.id.as_str(), val.id.as_str())
                            .is_ok_and(|pair| excluded_pairs.contains(&pair))
                    });
                    if clashes {
                        continue;
                    }
                    let mut candidate = prefix.clone();
                    candidate.push(val);
                    if next.len() >= MAX_VARIANT_MATRIX {
                        return Err(EngineError::Validation {
                            code: "VARIANT_MATRIX_LIMIT_EXCEEDED",
                            message: format!(
                                "Generated variants exceed max limit ({MAX_VARIANT_MATRIX})"
                            ),
                        });
                    }
                    next.push(candidate);
                }
            }
            combos = next;
        }

        let prefix_clean = req
            .sku_prefix
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(normalize_sku)
            .transpose()?;
        let mut stmts = Vec::new();
        let mut created_ids = Vec::with_capacity(combos.len());
        for (idx, combo) in combos.iter().enumerate() {
            let title = combo
                .iter()
                .map(|v| v.value.as_str())
                .collect::<Vec<_>>()
                .join(" / ");
            let extra_sum: i64 = combo.iter().map(|v| v.price_extra_minor.0).sum();
            let vid = VariantId::new();
            let sku = prefix_clean.as_ref().map(|p| format!("{p}-{:03}", idx + 1));
            let mrp = product.mrp_minor.map(|m| m.0.saturating_add(extra_sum));
            stmts.push(SqlStmt::new(
                "INSERT INTO product_variants (id, shop_id, product_id, seller_id, title, sku, variant_rank, mrp_minor, min_purchase, max_purchase, purchase_steps, allow_backorder, manage_inventory, requires_lot_tracking, metadata_json, version, created_at_ms, updated_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, NULL, 1, 0, 1, 0, '{}', 1, ?, ?, NULL)",
                vec![
                    (&vid).into(),
                    (&ctx.shop_id).into(),
                    (&req.product_id).into(),
                    opt_str_val(product.seller_id.as_ref().map(|s| s.as_str())),
                    title.into(),
                    opt_own_val(sku),
                    (idx as i64).into(),
                    opt_i64_val(mrp),
                    now_ms.into(),
                    now_ms.into(),
                ],
            ));
            for val in combo {
                stmts.push(SqlStmt::new(
                    "INSERT INTO product_variant_option_values (id, shop_id, variant_id, option_value_id, created_at_ms, deleted_at_ms) VALUES (?, ?, ?, ?, ?, NULL)",
                    vec![
                        UlidId::new().as_str().into(),
                        (&ctx.shop_id).into(),
                        (&vid).into(),
                        (&val.id).into(),
                        now_ms.into(),
                    ],
                ));
            }
            created_ids.push(vid);
        }

        if stmts.len() <= MAX_D1_BATCH_STATEMENTS - 2 {
            commit_with_outbox(
                store,
                sink,
                ctx,
                stmts,
                OutboxMutation::named(
                    "product_variant.matrix_generated",
                    json!({ "product_id": req.product_id.as_str(), "count": created_ids.len() }),
                ),
                now_ms,
            )
            .await?;
        } else {
            ProductRepository::exec_statements_chunked(store, stmts).await?;
            commit_with_outbox(
                store,
                sink,
                ctx,
                vec![],
                OutboxMutation::named(
                    "product_variant.matrix_generated",
                    json!({ "product_id": req.product_id.as_str(), "count": created_ids.len() }),
                ),
                now_ms,
            )
            .await?;
        }

        let mut out = Vec::with_capacity(created_ids.len());
        for vid in &created_ids {
            if let Some(v) = ProductRepository::find_variant_by_id(store, ctx, vid, false).await? {
                out.push(v);
            }
        }
        Ok(out)
    }

    pub async fn compute_purchase_bounds(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        variant_id: &VariantId,
        available_stock: Option<i64>,
    ) -> Result<PurchaseBoundsDto, EngineError> {
        let variant = ProductRepository::find_variant_by_id(store, ctx, variant_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product_variant".to_string(),
                id: variant_id.to_string(),
            })?;
        let product = ProductRepository::find_product_by_id(store, ctx, &variant.product_id, false)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "product".to_string(),
                id: variant.product_id.to_string(),
            })?;
        let max_p = compute_aligned_max_purchase(
            variant.min_purchase,
            variant.max_purchase,
            variant.purchase_steps,
            available_stock,
            product.is_closeout,
        );
        let mut sample = Vec::new();
        let mut cur = variant.min_purchase;
        while cur <= max_p && sample.len() < 5 {
            sample.push(cur);
            cur += variant.purchase_steps;
        }
        Ok(PurchaseBoundsDto {
            variant_id: variant.id,
            min_purchase: variant.min_purchase,
            max_purchase: max_p,
            purchase_steps: variant.purchase_steps,
            valid_step_sample: sample,
        })
    }
}

pub async fn load_exclusion_pairs(
    store: &dyn SqlStore,
    shop_id: &ShopId,
    product_id: &ProductId,
) -> Result<HashSet<(String, String)>, EngineError> {
    let res = store
        .query_all(
            "SELECT option_value_a_id, option_value_b_id FROM product_option_exclusions WHERE shop_id = ? AND product_id = ? AND deleted_at_ms IS NULL LIMIT 200",
            vec![shop_id.into(), product_id.into()],
        )
        .await?;
    let mut set = HashSet::with_capacity(res.rows.len());
    for row in &res.rows {
        let a = row_str(row, "option_value_a_id")?;
        let b = row_str(row, "option_value_b_id")?;
        set.insert(canonical_pair_order(&a, &b)?);
    }
    Ok(set)
}
