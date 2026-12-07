//! Fail-closed SQL decoders, safe filter builder, and chunked D1 link loaders for `storeos-sales-channel`.

use crate::models::{
    CreatorAffiliateDto, DataSharingLevel, LiveFunnelCountersDto, PixelConfigDto, SalesChannelDto,
    SalesChannelFilter, SalesChannelKind, SalesChannelSelector, SeoConfigDto,
};
use crate::repository_links::{
    append_exists_link_filter, append_in_clause, append_range_filter, escape_sql_like,
    normalize_filter_names, LINK_QUERY_CHUNK,
};
use crate::validators::dedup_typed_ids;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStore, SqlValue, MAX_D1_SQL_PARAMS};
use storeos_kernel::types::{
    CreatorAffiliateId, EngineError, SalesChannelId, ShopId, MAX_PAGE_SIZE,
};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub const SC_SELECT_COLS: &str = "sc.id, sc.shop_id, sc.name, sc.description, sc.channel_kind, sc.is_disabled, sc.metadata_json, sc.version, sc.created_at_ms, sc.updated_at_ms, sc.deleted_at_ms";

pub fn opt_sql(v: Option<&str>) -> SqlValue {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.into(),
        None => SqlValue::Null,
    }
}

pub fn decode_sales_channel_row(row: &Map<String, Value>) -> Result<SalesChannelDto, EngineError> {
    let id: SalesChannelId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let channel_kind = SalesChannelKind::parse(&row_str(row, "channel_kind")?)?;
    Ok(SalesChannelDto {
        id,
        shop_id,
        name: row_str(row, "name")?,
        description: row_opt_str(row, "description"),
        channel_kind,
        is_disabled: row_bool(row, "is_disabled")?,
        metadata: row_json_map(row, "metadata_json")?,
        location_ids: Vec::new(),
        product_ids: Vec::new(),
        api_key_ids: Vec::new(),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
        deleted_at_ms: row_opt_i64(row, "deleted_at_ms"),
    })
}

pub fn decode_pixel_row(row: &Map<String, Value>) -> Result<PixelConfigDto, EngineError> {
    let sales_channel_id: SalesChannelId = row_typed_id(row, "sales_channel_id")?;
    let has_meta = row_opt_str(row, "meta_capi_token_enc").is_some();
    let has_tiktok = row_opt_str(row, "tiktok_token_enc").is_some();
    let data_sharing_level = DataSharingLevel::parse(&row_str(row, "data_sharing_level")?)?;
    Ok(PixelConfigDto {
        sales_channel_id,
        meta_pixel_id: row_opt_str(row, "meta_pixel_id"),
        has_meta_capi_token: has_meta,
        tiktok_pixel_id: row_opt_str(row, "tiktok_pixel_id"),
        has_tiktok_token: has_tiktok,
        ga4_measurement_id: row_opt_str(row, "ga4_measurement_id"),
        data_sharing_level,
        attribution_window: row_str(row, "attribution_window")?,
        gateway_secret: (has_meta || has_tiktok).then(|| "[CONFIGURED]".to_string()),
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_affiliate_row(
    row: &Map<String, Value>,
) -> Result<CreatorAffiliateDto, EngineError> {
    let id: CreatorAffiliateId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let sales_channel_id: Option<SalesChannelId> = row_opt_typed_id(row, "sales_channel_id")?;
    let ref_code = row_str(row, "ref_code")?;
    let bps_i64 = row_i64(row, "commission_bps")?;
    let hold_i64 = row_i64(row, "hold_window_days")?;
    let commission_bps = u32::try_from(bps_i64).map_err(|_| EngineError::MathOverflow)?;
    let hold_window_days = u32::try_from(hold_i64).map_err(|_| EngineError::MathOverflow)?;
    Ok(CreatorAffiliateDto {
        id,
        shop_id,
        sales_channel_id,
        query_link_suffix: format!("?ref={ref_code}"),
        ref_code,
        creator_name: row_str(row, "creator_name")?,
        commission_bps,
        hold_window_days,
        attributed_paise: row_i64(row, "attributed_paise")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_seo_row(row: &Map<String, Value>) -> Result<SeoConfigDto, EngineError> {
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    Ok(SeoConfigDto {
        shop_id,
        gsc_txt_record: row_opt_str(row, "gsc_txt_record"),
        indexnow_key: row_opt_str(row, "indexnow_key"),
        llms_txt_enabled: row_bool(row, "llms_txt_enabled")?,
        sitemap_last_ping_ms: row_opt_i64(row, "sitemap_last_ping_ms"),
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_funnel_row(
    sales_channel_id: &SalesChannelId,
    row: &Map<String, Value>,
) -> Result<LiveFunnelCountersDto, EngineError> {
    Ok(LiveFunnelCountersDto {
        sales_channel_id: sales_channel_id.clone(),
        active_carts: row_i64(row, "active_carts")?,
        checking_out: row_i64(row, "checking_out")?,
        purchased_count: row_i64(row, "purchased_count")?,
        purchased_paise: row_i64(row, "purchased_paise")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub struct SalesChannelRepository;

impl SalesChannelRepository {
    pub async fn find_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &SalesChannelId,
        with_deleted: bool,
    ) -> Result<Option<SalesChannelDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND sc.deleted_at_ms IS NULL"
        };
        let sql = format!(
            "SELECT {SC_SELECT_COLS} FROM sales_channels sc WHERE sc.shop_id = ? AND sc.id = ?{deleted_clause} LIMIT 1"
        );
        let opt = store
            .query_one_opt(&sql, vec![shop_id.into(), id.into()])
            .await?;
        opt.map(|r| decode_sales_channel_row(&r)).transpose()
    }

    pub async fn list_and_count(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &SalesChannelFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SalesChannelDto>, u64), EngineError> {
        let mut clauses = vec!["sc.shop_id = ?".to_string()];
        let mut params: Vec<SqlValue> = vec![shop_id.into()];

        if !filter.with_deleted {
            clauses.push("sc.deleted_at_ms IS NULL".to_string());
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let escaped = escape_sql_like(&q.to_ascii_lowercase());
            let pat = format!("%{escaped}%");
            clauses.push(
                "(LOWER(sc.name) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(sc.description, '')) LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            params.push(pat.clone().into());
            params.push(pat.into());
        }
        append_in_clause(
            &mut clauses,
            &mut params,
            "sc.id",
            &filter.ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            false,
        )?;
        let clean_names = normalize_filter_names(filter);
        append_in_clause(&mut clauses, &mut params, "LOWER(sc.name)", &clean_names, false)?;

        if let Some(desc) = filter
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let escaped = escape_sql_like(&desc.to_ascii_lowercase());
            clauses.push("LOWER(COALESCE(sc.description, '')) LIKE ? ESCAPE '\\'".to_string());
            params.push(format!("%{escaped}%").into());
        }
        if let Some(disabled) = filter.is_disabled {
            clauses.push("sc.is_disabled = ?".to_string());
            params.push(disabled.into());
        }
        if let Some(kind) = filter.channel_kind {
            clauses.push("sc.channel_kind = ?".to_string());
            params.push(kind.as_str().into());
        }
        if !filter.location_ids.is_empty() {
            append_exists_link_filter(
                &mut clauses,
                &mut params,
                "sales_channel_stock_locations",
                "stock_location_id",
                &filter
                    .location_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )?;
        }
        if !filter.publishable_key_ids.is_empty() {
            append_exists_link_filter(
                &mut clauses,
                &mut params,
                "api_key_sales_channels",
                "api_key_id",
                &filter
                    .publishable_key_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )?;
        }
        append_range_filter(&mut clauses, &mut params, "sc.created_at_ms", filter.created_after_ms, filter.created_before_ms);
        append_range_filter(&mut clauses, &mut params, "sc.updated_at_ms", filter.updated_after_ms, filter.updated_before_ms);

        if params.len().saturating_add(2) > MAX_D1_SQL_PARAMS {
            return Err(EngineError::Validation {
                code: "FILTER_TOO_BROAD",
                message: format!("Too many combined filter parameters (max {MAX_D1_SQL_PARAMS})"),
            });
        }

        let where_sql = clauses.join(" AND ");
        let order_dir = if filter.order_desc { "DESC" } else { "ASC" };
        let count_sql = format!("SELECT COUNT(*) AS total FROM sales_channels sc WHERE {where_sql}");
        let count_row = store
            .query_one_opt(&count_sql, params.clone())
            .await?
            .ok_or_else(|| EngineError::Permanent("COUNT(*) query returned zero rows".to_string()))?;
        let total = u64::try_from(row_i64(&count_row, "total")?).map_err(|_| EngineError::MathOverflow)?;

        let mut list_params = params;
        list_params.push(limit.into());
        list_params.push(offset.into());
        let list_sql = format!(
            "SELECT {SC_SELECT_COLS} FROM sales_channels sc WHERE {where_sql} ORDER BY sc.created_at_ms {order_dir}, sc.id ASC LIMIT ? OFFSET ?"
        );
        let res = store.query_all(&list_sql, list_params).await?;
        let mut items = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            items.push(decode_sales_channel_row(row)?);
        }
        if filter.include_links && !items.is_empty() {
            Self::attach_links(store, shop_id, &mut items).await?;
        }
        Ok((items, total))
    }

    pub async fn find_by_selector(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        selector: &SalesChannelSelector,
    ) -> Result<Vec<SalesChannelDto>, EngineError> {
        let filter = SalesChannelFilter {
            ids: selector.ids.clone(),
            names: selector.names.clone(),
            channel_kind: selector.channel_kind,
            is_disabled: selector.is_disabled,
            with_deleted: false,
            include_links: false,
            take: Some(u32::from(MAX_PAGE_SIZE)),
            skip: 0,
            ..Default::default()
        };
        let (items, _) = Self::list_and_count(
            store,
            shop_id,
            &filter,
            i64::from(MAX_PAGE_SIZE),
            0,
        )
        .await?;
        Ok(items)
    }

    /// Returns any IDs from `candidate_ids` currently bound as `stores.default_sales_channel_id`.
    pub async fn find_default_channels_in_use(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        candidate_ids: &[SalesChannelId],
    ) -> Result<Vec<SalesChannelId>, EngineError> {
        let deduped = dedup_typed_ids(candidate_ids);
        let mut in_use = Vec::new();
        for chunk in deduped.chunks(LINK_QUERY_CHUNK) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT default_sales_channel_id FROM stores
                 WHERE id = ? AND deleted_at_ms IS NULL AND default_sales_channel_id IN ({placeholders})"
            );
            let mut params: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
            params.push(shop_id.into());
            for id in chunk {
                params.push(id.into());
            }
            let res = store.query_all(&sql, params).await?;
            for row in &res.rows {
                if let Some(sc_id) = row_opt_typed_id(row, "default_sales_channel_id")? {
                    in_use.push(sc_id);
                }
            }
        }
        Ok(in_use)
    }
}
