//! Creator Affiliate Codes (`?ref=CODE`, BPS commission) and Search Console / SEO configs.

use crate::models::{
    CreatorAffiliateDto, RegisterAffiliateInput, SeoConfigDto, UpsertSeoConfigInput,
};
use crate::repository::{
    decode_affiliate_row, decode_seo_row, opt_sql, SalesChannelRepository,
};
use crate::validators::sanitize_opt_pixel_id;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CreatorAffiliateId, EngineError, Paise, RequestContext, D1_MAX_SAFE_INT,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, row_typed_id,
    sanitize_slug, OutboxMutation,
};

pub struct ChannelAffiliateSeoService;

impl ChannelAffiliateSeoService {
    pub async fn register_creator_affiliate(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: RegisterAffiliateInput,
        now_ms: i64,
    ) -> Result<CreatorAffiliateDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "marketing", "write")?;
        if let Some(sc_id) = &req.sales_channel_id
            && SalesChannelRepository::find_by_id(store, &ctx.shop_id, sc_id, false)
                .await?
                .is_none()
        {
            return Err(EngineError::NotFound {
                entity: "sales_channel".to_string(),
                id: sc_id.to_string(),
            });
        }
        let code_slug = sanitize_slug(&req.ref_code, "INVALID_AFFILIATE_CODE", 24)?;
        let ref_code = code_slug.to_ascii_uppercase();
        let creator_name =
            require_non_empty(&req.creator_name, "INVALID_CREATOR_NAME", "Creator name", 80)?;
        if req.commission_bps == 0 || req.commission_bps > 5_000 {
            return Err(EngineError::Validation {
                code: "INVALID_AFFILIATE_BPS",
                message: "Affiliate commission must be between 1 bps (0.01%) and 5000 bps (50%)"
                    .to_string(),
            });
        }
        let hold_window_days = req.hold_window_days.unwrap_or(14);
        if hold_window_days > 365 {
            return Err(EngineError::Validation {
                code: "INVALID_HOLD_WINDOW",
                message: "Affiliate hold window must be <= 365 days".to_string(),
            });
        }

        let id = CreatorAffiliateId::new();
        let sc_sql = req
            .sales_channel_id
            .as_ref()
            .map_or(SqlValue::Null, Into::into);
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO creator_affiliate_codes
                 (id, shop_id, sales_channel_id, ref_code, creator_name, commission_bps, hold_window_days, attributed_paise, created_at_ms, updated_at_ms, deleted_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, NULL)",
                vec![
                    (&id).into(),
                    (&ctx.shop_id).into(),
                    sc_sql,
                    ref_code.clone().into(),
                    creator_name.clone().into(),
                    i64::from(req.commission_bps).into(),
                    i64::from(hold_window_days).into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "sales_channel.affiliate_created",
                serde_json::json!({ "id": id, "shop_id": ctx.shop_id, "ref_code": ref_code }),
            ),
            now_ms,
        )
        .await?;

        Ok(CreatorAffiliateDto {
            id,
            shop_id: ctx.shop_id.clone(),
            sales_channel_id: req.sales_channel_id,
            query_link_suffix: format!("?ref={ref_code}"),
            ref_code,
            creator_name,
            commission_bps: req.commission_bps,
            hold_window_days,
            attributed_paise: 0,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn list_creator_affiliates(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Vec<CreatorAffiliateDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "marketing", "read")?;
        let res = store
            .query_all(
                "SELECT id, shop_id, sales_channel_id, ref_code, creator_name, commission_bps, hold_window_days, attributed_paise, created_at_ms, updated_at_ms
                 FROM creator_affiliate_codes WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms DESC LIMIT 200",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        res.rows.iter().map(decode_affiliate_row).collect()
    }

    pub async fn record_affiliate_attribution(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        ref_code_raw: &str,
        order_total: Paise,
        now_ms: i64,
    ) -> Result<Paise, EngineError> {
        guard_write(ctx, &ctx.shop_id, "marketing", "write")?;
        let safe_total = Paise::from_non_negative(order_total.0)?;
        let code = sanitize_slug(ref_code_raw, "INVALID_AFFILIATE_CODE", 24)?.to_ascii_uppercase();
        let row = store
            .query_one_opt(
                "SELECT id, commission_bps, attributed_paise FROM creator_affiliate_codes
                 WHERE shop_id = ? AND ref_code = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), code.clone().into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "creator_affiliate".to_string(),
                id: code,
            })?;
        let aff_id: CreatorAffiliateId = row_typed_id(&row, "id")?;
        let bps = u32::try_from(row_i64(&row, "commission_bps")?)
            .map_err(|_| EngineError::MathOverflow)?;
        let current_attr = Paise::from_non_negative(row_i64(&row, "attributed_paise")?)?;
        let commission = safe_total.mul_bps_half_up(bps)?;
        let _checked_next = current_attr.checked_add(commission)?;

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE creator_affiliate_codes
                 SET attributed_paise = attributed_paise + ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL
                   AND attributed_paise <= ? - ?",
                vec![
                    commission.0.into(),
                    now_ms.into(),
                    (&ctx.shop_id).into(),
                    (&aff_id).into(),
                    D1_MAX_SAFE_INT.into(),
                    commission.0.into(),
                ],
            )],
            OutboxMutation::named(
                "sales_channel.affiliate_attributed",
                serde_json::json!({ "id": aff_id, "commission_paise": commission.0 }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::Conflict {
                message: format!("Affiliate attribution conflicted or overflowed on {aff_id}"),
            });
        }
        Ok(commission)
    }

    pub async fn soft_delete_creator_affiliate(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        id: &CreatorAffiliateId,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        guard_write(ctx, &ctx.shop_id, "marketing", "write")?;
        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE creator_affiliate_codes SET deleted_at_ms = ?, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![now_ms.into(), now_ms.into(), (&ctx.shop_id).into(), id.into()],
            )],
            OutboxMutation::named(
                "sales_channel.affiliate_deleted",
                serde_json::json!({ "id": id, "shop_id": ctx.shop_id }),
            ),
            now_ms,
        )
        .await?;
        if res.first().is_none_or(|r| r.rows_affected == 0) {
            return Err(EngineError::NotFound {
                entity: "creator_affiliate".to_string(),
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub async fn upsert_seo_config(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        input: UpsertSeoConfigInput,
        now_ms: i64,
    ) -> Result<SeoConfigDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "marketing", "write")?;
        let gsc = sanitize_opt_pixel_id(input.gsc_txt_record.as_deref(), "INVALID_GSC_TOKEN")?;
        let indexnow =
            sanitize_opt_pixel_id(input.indexnow_key.as_deref(), "INVALID_INDEXNOW_KEY")?;
        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO seo_search_console_configs (shop_id, gsc_txt_record, indexnow_key, llms_txt_enabled, sitemap_last_ping_ms, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?)
                 ON CONFLICT(shop_id) DO UPDATE SET
                    gsc_txt_record = excluded.gsc_txt_record,
                    indexnow_key = excluded.indexnow_key,
                    llms_txt_enabled = excluded.llms_txt_enabled,
                    sitemap_last_ping_ms = excluded.sitemap_last_ping_ms,
                    updated_at_ms = excluded.updated_at_ms",
                vec![
                    (&ctx.shop_id).into(),
                    opt_sql(gsc.as_deref()),
                    opt_sql(indexnow.as_deref()),
                    input.llms_txt_enabled.into(),
                    input.sitemap_last_ping_ms.map_or(SqlValue::Null, Into::into),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(SeoConfigDto {
            shop_id: ctx.shop_id.clone(),
            gsc_txt_record: gsc,
            indexnow_key: indexnow,
            llms_txt_enabled: input.llms_txt_enabled,
            sitemap_last_ping_ms: input.sitemap_last_ping_ms,
            updated_at_ms: now_ms,
        })
    }

    pub async fn get_seo_config(
        store: &dyn SqlStore,
        ctx: &RequestContext,
    ) -> Result<Option<SeoConfigDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "marketing", "read")?;
        let opt = store
            .query_one_opt(
                "SELECT shop_id, gsc_txt_record, indexnow_key, llms_txt_enabled, sitemap_last_ping_ms, updated_at_ms
                 FROM seo_search_console_configs WHERE shop_id = ? LIMIT 1",
                vec![(&ctx.shop_id).into()],
            )
            .await?;
        opt.map(|r| decode_seo_row(&r)).transpose()
    }
}
