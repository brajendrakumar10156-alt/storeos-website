//! Sealed server-side Pixels (`seal_secret_v2`) and anti-spoof Live Funnel counters for `storeos-sales-channel`.

use crate::models::{
    ConfigurePixelInput, LiveFunnelCountersDto, PixelConfigDto, UnsealedPixelSecrets,
};
use crate::repository::{decode_funnel_row, decode_pixel_row, opt_sql, SalesChannelRepository};
use crate::validators::sanitize_opt_pixel_id;
use serde_json::Value;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::{EventSink, PixelStandardEvent};
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::types::{
    Actor, ChannelPixelId, EngineError, RequestContext, SalesChannelId, SecretString,
    D1_MAX_SAFE_INT,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, row_opt_str, to_filtered_json, OutboxMutation,
};

pub struct ChannelPixelService;

impl ChannelPixelService {
    /// Saves Meta CAPI / TikTok / GA4 pixels with `seal_secret_v2` AEAD token sealing.
    pub async fn configure_pixels(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_key: &SecretString,
        req: ConfigurePixelInput,
        now_ms: i64,
    ) -> Result<PixelConfigDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "marketing", "write")?;
        if SalesChannelRepository::find_by_id(store, &ctx.shop_id, &req.sales_channel_id, false)
            .await?
            .is_none()
        {
            return Err(EngineError::NotFound {
                entity: "sales_channel".to_string(),
                id: req.sales_channel_id.to_string(),
            });
        }

        let meta_pixel_id =
            sanitize_opt_pixel_id(req.meta_pixel_id.as_deref(), "INVALID_META_PIXEL_ID")?;
        let tiktok_pixel_id =
            sanitize_opt_pixel_id(req.tiktok_pixel_id.as_deref(), "INVALID_TIKTOK_PIXEL_ID")?;
        let ga4_measurement_id =
            sanitize_opt_pixel_id(req.ga4_measurement_id.as_deref(), "INVALID_GA4_MEASUREMENT_ID")?;

        let aad = pixel_aad(ctx, &req.sales_channel_id);
        let meta_sealed = seal_optional_token(master_key, &aad, req.meta_capi_token.as_ref())?;
        let tiktok_sealed = seal_optional_token(master_key, &aad, req.tiktok_token.as_ref())?;
        let has_meta = meta_sealed.is_some();
        let has_tiktok = tiktok_sealed.is_some();

        let id = ChannelPixelId::new();
        let stmts = vec![SqlStmt::new(
            "INSERT INTO channel_pixels (id, shop_id, sales_channel_id, meta_pixel_id, meta_capi_token_enc, tiktok_pixel_id, tiktok_token_enc, ga4_measurement_id, data_sharing_level, attribution_window, updated_at_ms, deleted_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, '7D_CLICK_1D_VIEW', ?, NULL)
             ON CONFLICT(shop_id, sales_channel_id) WHERE deleted_at_ms IS NULL DO UPDATE SET
                 meta_pixel_id = COALESCE(excluded.meta_pixel_id, channel_pixels.meta_pixel_id),
                 meta_capi_token_enc = COALESCE(excluded.meta_capi_token_enc, channel_pixels.meta_capi_token_enc),
                 tiktok_pixel_id = COALESCE(excluded.tiktok_pixel_id, channel_pixels.tiktok_pixel_id),
                 tiktok_token_enc = COALESCE(excluded.tiktok_token_enc, channel_pixels.tiktok_token_enc),
                 ga4_measurement_id = COALESCE(excluded.ga4_measurement_id, channel_pixels.ga4_measurement_id),
                 data_sharing_level = excluded.data_sharing_level,
                 updated_at_ms = excluded.updated_at_ms",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                (&req.sales_channel_id).into(),
                opt_sql(meta_pixel_id.as_deref()),
                opt_sql(meta_sealed.as_deref()),
                opt_sql(tiktok_pixel_id.as_deref()),
                opt_sql(tiktok_sealed.as_deref()),
                opt_sql(ga4_measurement_id.as_deref()),
                req.data_sharing_level.as_str().into(),
                now_ms.into(),
            ],
        )];

        commit_with_outbox(
            store,
            sink,
            ctx,
            stmts,
            OutboxMutation::named(
                "sales_channel.pixels_configured",
                serde_json::json!({
                    "shop_id": ctx.shop_id,
                    "sales_channel_id": req.sales_channel_id,
                    "level": req.data_sharing_level.as_str(),
                }),
            ),
            now_ms,
        )
        .await?;

        Ok(PixelConfigDto {
            sales_channel_id: req.sales_channel_id,
            meta_pixel_id,
            has_meta_capi_token: has_meta,
            tiktok_pixel_id,
            has_tiktok_token: has_tiktok,
            ga4_measurement_id,
            data_sharing_level: req.data_sharing_level,
            attribution_window: "7D_CLICK_1D_VIEW".to_string(),
            gateway_secret: (has_meta || has_tiktok).then(|| "[CONFIGURED]".to_string()),
            updated_at_ms: now_ms,
        })
    }

    pub async fn get_pixel_config(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
    ) -> Result<Option<PixelConfigDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "marketing", "read")?;
        let row = store
            .query_one_opt(
                "SELECT sales_channel_id, meta_pixel_id, meta_capi_token_enc, tiktok_pixel_id, tiktok_token_enc, ga4_measurement_id, data_sharing_level, attribution_window, updated_at_ms
                 FROM channel_pixels WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?;
        row.map(|r| decode_pixel_row(&r)).transpose()
    }

    /// Unseals server pixel API tokens strictly inside `SecretString` with tenant AAD binding.
    pub async fn unseal_pixel_secrets(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        master_key: &SecretString,
        sales_channel_id: &SalesChannelId,
    ) -> Result<UnsealedPixelSecrets, EngineError> {
        guard_read(ctx, &ctx.shop_id, "marketing", "read")?;
        let row = store
            .query_one_opt(
                "SELECT meta_capi_token_enc, tiktok_token_enc
                 FROM channel_pixels WHERE shop_id = ? AND sales_channel_id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "channel_pixel".to_string(),
                id: sales_channel_id.to_string(),
            })?;
        let aad = pixel_aad(ctx, sales_channel_id);
        let meta_capi_token = row_opt_str(&row, "meta_capi_token_enc")
            .map(|sealed| unseal_secret_v2(master_key, &aad, &sealed))
            .transpose()?;
        let tiktok_token = row_opt_str(&row, "tiktok_token_enc")
            .map(|sealed| unseal_secret_v2(master_key, &aad, &sealed))
            .transpose()?;
        Ok(UnsealedPixelSecrets {
            meta_capi_token,
            tiktok_token,
        })
    }

    pub fn serialize_pixel_for_actor(
        ctx: &RequestContext,
        dto: &PixelConfigDto,
    ) -> Result<Value, EngineError> {
        to_filtered_json(ctx, dto)
    }

    /// Updates `Live View` funnel counters while blocking unprivileged actors from spoofing revenue.
    pub async fn record_pixel_event(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
        event: &PixelStandardEvent,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        ctx.require_store_mutation()?;
        let (cart_delta, checkout_delta, purchase_delta, purchase_paise) = match event {
            PixelStandardEvent::AddToCart { .. } => (1_i64, 0_i64, 0_i64, 0_i64),
            PixelStandardEvent::InitiateCheckout { .. } => (0, 1, 0, 0),
            PixelStandardEvent::CheckoutCompleted { total_minor, .. } => {
                let is_trusted_revenue_writer = match &ctx.actor {
                    Actor::MerchantMember { .. }
                    | Actor::PlatformAdmin { .. }
                    | Actor::WebhookVerifier { .. } => true,
                    Actor::SecretApiKey { permissions, .. } => {
                        let pset = storeos_kernel::rbac::PermissionSet::from_strings(
                            permissions.iter().map(String::as_str),
                        );
                        pset.is_granted("live_funnel", "write")
                            || pset.is_granted("marketing", "write")
                            || pset.is_granted("sales_channel", "write")
                    }
                    _ => false,
                };
                if !is_trusted_revenue_writer {
                    return Err(EngineError::Forbidden {
                        resource: "live_funnel".to_string(),
                        operation: "spoof_checkout_completed".to_string(),
                    });
                }
                if total_minor.0 < 0 || total_minor.0 > D1_MAX_SAFE_INT {
                    return Err(EngineError::Validation {
                        code: "INVALID_FUNNEL_TOTAL",
                        message: "Completed checkout minor total out of bounds".to_string(),
                    });
                }
                (0, 0, 1, total_minor.0)
            }
            PixelStandardEvent::PageViewed { .. } | PixelStandardEvent::ProductViewed { .. } => {
                // Skip D1 SQLite writes for high-frequency view events (zero counter change).
                return Ok(());
            }
        };

        store
            .exec_batch_atomic(vec![SqlStmt::new(
                "INSERT INTO live_funnel_counters (shop_id, sales_channel_id, active_carts, checking_out, purchased_count, purchased_paise, updated_at_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(shop_id, sales_channel_id) DO UPDATE SET
                    active_carts = live_funnel_counters.active_carts + excluded.active_carts,
                    checking_out = live_funnel_counters.checking_out + excluded.checking_out,
                    purchased_count = live_funnel_counters.purchased_count + excluded.purchased_count,
                    purchased_paise = live_funnel_counters.purchased_paise + excluded.purchased_paise,
                    updated_at_ms = excluded.updated_at_ms",
                vec![
                    (&ctx.shop_id).into(),
                    sales_channel_id.into(),
                    cart_delta.into(),
                    checkout_delta.into(),
                    purchase_delta.into(),
                    purchase_paise.into(),
                    now_ms.into(),
                ],
            )])
            .await?;
        Ok(())
    }

    pub async fn get_live_funnel_counters(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        sales_channel_id: &SalesChannelId,
    ) -> Result<LiveFunnelCountersDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "analytics", "read")?;
        let opt = store
            .query_one_opt(
                "SELECT active_carts, checking_out, purchased_count, purchased_paise, updated_at_ms
                 FROM live_funnel_counters WHERE shop_id = ? AND sales_channel_id = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), sales_channel_id.into()],
            )
            .await?;
        match opt {
            Some(r) => decode_funnel_row(sales_channel_id, &r),
            None => Ok(LiveFunnelCountersDto {
                sales_channel_id: sales_channel_id.clone(),
                active_carts: 0,
                checking_out: 0,
                purchased_count: 0,
                purchased_paise: 0,
                updated_at_ms: 0,
            }),
        }
    }
}

fn pixel_aad(ctx: &RequestContext, sc_id: &SalesChannelId) -> String {
    format!("pixel:{}:{sc_id}", ctx.shop_id)
}

fn seal_optional_token(
    master_key: &SecretString,
    aad: &str,
    token: Option<&SecretString>,
) -> Result<Option<String>, EngineError> {
    let Some(secret) = token else {
        return Ok(None);
    };
    if secret.expose_secret().trim().is_empty() {
        return Err(EngineError::Validation {
            code: "EMPTY_PIXEL_TOKEN",
            message: "Pixel API token cannot be blank when provided".to_string(),
        });
    }
    seal_secret_v2(master_key, aad, secret).map(Some)
}
