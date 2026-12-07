//! Gateway provider config sealing/unsealing and Universal REST blueprint registration.

use crate::connectors::ConnectorCredentials;
use crate::migrations;
use crate::models::{GatewayCode, GatewayProviderConfigDto, UniversalGatewayBlueprintDto, UpsertProviderConfigInput};
use crate::repository::{opt_text_sql, PaymentRepository};
use crate::service::PaymentModuleService;
use serde_json::{json, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::types::{EngineError, PaymentProviderConfigId, RequestContext, SecretString, ShopId};
use storeos_mod_common::{
    commit_with_outbox, guard_owner_or_admin, require_non_empty, validate_clean_metadata,
    OutboxMutation,
};

impl PaymentModuleService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn upsert_provider_config(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        master_key: &SecretString,
        input: UpsertProviderConfigInput,
        now_ms: i64,
    ) -> Result<GatewayProviderConfigDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "payment", "update")?;
        let (_, norm_provider) = GatewayCode::parse_id(&input.provider_id)?;
        let clean_meta = validate_clean_metadata(&input.extra_config, "SECRET_IN_PROVIDER_EXTRA")?;
        let display_name = match input.display_name.as_deref() {
            Some(d) => require_non_empty(d, "INVALID_PROVIDER_NAME", "Display name", 80)?,
            None => norm_provider.to_ascii_uppercase(),
        };

        let aad = provider_secret_aad(&ctx.shop_id, &norm_provider);
        let prev_strings = if input.api_secret.is_none()
            || input.secondary_secret.is_none()
            || input.webhook_secret.is_none()
        {
            PaymentRepository::find_sealed_provider_strings(store, &ctx.shop_id, &norm_provider)
                .await?
        } else {
            None
        };
        let prev_has_creds = prev_strings.as_ref().and_then(|p| p.2.as_ref()).is_some();
        let prev_has_wh = prev_strings.as_ref().and_then(|p| p.3.as_ref()).is_some();

        let (merged_api, merged_secondary) =
            match (input.api_secret.as_ref(), input.secondary_secret.as_ref()) {
                (Some(a), Some(s)) => (
                    Some(a.expose_secret().to_string()),
                    Some(s.expose_secret().to_string()),
                ),
                (Some(a), None) => {
                    let prev_sec = if let Some(sealed) = prev_strings.as_ref().and_then(|p| p.2.as_ref()) {
                        let unsealed = unseal_secret_v2(master_key, &aad, sealed)?;
                        serde_json::from_str::<Value>(unsealed.expose_secret())
                            .ok()
                            .and_then(|v| {
                                v.get("secondary_secret")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                            })
                    } else {
                        None
                    };
                    (Some(a.expose_secret().to_string()), prev_sec)
                }
                (None, Some(s)) => {
                    let prev_api = if let Some(sealed) = prev_strings.as_ref().and_then(|p| p.2.as_ref()) {
                        let unsealed = unseal_secret_v2(master_key, &aad, sealed)?;
                        serde_json::from_str::<Value>(unsealed.expose_secret())
                            .ok()
                            .and_then(|v| {
                                v.get("api_secret")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                            })
                    } else {
                        None
                    };
                    (prev_api, Some(s.expose_secret().to_string()))
                }
                (None, None) => (None, None),
            };

        let sealed_creds = if merged_api.is_some() || merged_secondary.is_some() {
            let cred_bundle = json!({
                "api_secret": merged_api,
                "secondary_secret": merged_secondary,
            });
            Some(seal_secret_v2(
                master_key,
                &aad,
                &SecretString::new(cred_bundle.to_string()),
            )?)
        } else {
            None
        };
        let sealed_wh = match &input.webhook_secret {
            Some(wh) => Some(seal_secret_v2(master_key, &aad, wh)?),
            None => None,
        };

        let cfg_id = PaymentProviderConfigId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO payment_provider_configs (
                id, shop_id, provider_id, display_name, environment, is_enabled,
                fee_bps, priority_rank, public_key_id, sealed_credentials,
                sealed_webhook_secret, extra_config_json, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id, provider_id) DO UPDATE SET
                display_name = excluded.display_name,
                environment = excluded.environment,
                is_enabled = excluded.is_enabled,
                fee_bps = excluded.fee_bps,
                priority_rank = excluded.priority_rank,
                public_key_id = COALESCE(excluded.public_key_id, payment_provider_configs.public_key_id),
                sealed_credentials = COALESCE(excluded.sealed_credentials, payment_provider_configs.sealed_credentials),
                sealed_webhook_secret = COALESCE(excluded.sealed_webhook_secret, payment_provider_configs.sealed_webhook_secret),
                extra_config_json = excluded.extra_config_json,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&cfg_id).into(),
                (&ctx.shop_id).into(),
                norm_provider.clone().into(),
                display_name.clone().into(),
                input.environment.as_str().into(),
                input.is_enabled.into(),
                i64::from(input.fee_bps).into(),
                i64::from(input.priority_rank).into(),
                opt_text_sql(input.public_key_id.as_deref()),
                opt_text_sql(sealed_creds.as_deref()),
                opt_text_sql(sealed_wh.as_deref()),
                clean_meta.to_string().into(),
                now_ms.into(),
            ],
        );

        let mutation = OutboxMutation::named(
            "payment.provider_configured",
            json!({ "shop_id": ctx.shop_id, "provider_id": norm_provider }),
        );
        commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

        Ok(GatewayProviderConfigDto {
            id: cfg_id,
            shop_id: ctx.shop_id.clone(),
            provider_id: norm_provider,
            display_name,
            environment: input.environment,
            is_enabled: input.is_enabled,
            fee_bps: input.fee_bps,
            priority_rank: input.priority_rank,
            public_key_id: input.public_key_id,
            has_sealed_credentials: sealed_creds.is_some() || prev_has_creds,
            has_webhook_secret: sealed_wh.is_some() || prev_has_wh,
            extra_config: input.extra_config,
            updated_at_ms: now_ms,
        })
    }

    pub async fn unseal_provider_credentials(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        provider_id: &str,
        master_key: &SecretString,
    ) -> Result<ConnectorCredentials, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "payment_provider", "unseal")?;
        let shop_id = &ctx.shop_id;
        let (_, norm_provider) = GatewayCode::parse_id(provider_id)?;
        let (env, key_id, sealed_creds, sealed_wh, extra) =
            PaymentRepository::find_sealed_provider_strings(store, shop_id, &norm_provider)
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "payment_provider_config".to_string(),
                    id: norm_provider.clone(),
                })?;

        let aad = provider_secret_aad(shop_id, &norm_provider);
        let mut api_secret = SecretString::new(String::new());
        let mut secondary_secret = None;
        if let Some(sealed) = sealed_creds {
            let unsealed = unseal_secret_v2(master_key, &aad, &sealed)?;
            let parsed: Value = serde_json::from_str(unsealed.expose_secret())
                .map_err(|_| EngineError::Unauthorized("Corrupted sealed credential bundle".into()))?;
            if let Some(s) = parsed.get("api_secret").and_then(Value::as_str) {
                api_secret = SecretString::new(s.to_string());
            }
            if let Some(sec) = parsed.get("secondary_secret").and_then(Value::as_str) {
                secondary_secret = Some(SecretString::new(sec.to_string()));
            }
        }
        let webhook_secret = match sealed_wh {
            Some(sealed) => Some(unseal_secret_v2(master_key, &aad, &sealed)?),
            None => None,
        };

        Ok(ConnectorCredentials {
            environment: env,
            key_id,
            api_secret,
            secondary_secret,
            webhook_secret,
            oauth_token: None,
            extra,
        })
    }

    pub async fn upsert_universal_blueprint(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        bp: UniversalGatewayBlueprintDto,
        now_ms: i64,
    ) -> Result<UniversalGatewayBlueprintDto, EngineError> {
        guard_owner_or_admin(ctx, &ctx.shop_id, "payment", "update")?;
        let (_, norm_slug) = GatewayCode::parse_id(&bp.provider_slug)?;
        if !norm_slug.starts_with("custom:") && norm_slug != "universal" {
            return Err(EngineError::Validation {
                code: "INVALID_UNIVERSAL_SLUG",
                message: "Custom universal blueprint slug must be 'universal' or start with 'custom:'"
                    .to_string(),
            });
        }
        let validated = crate::connectors::universal::UniversalConnector::from_blueprint(bp.clone())?;
        let tmpl_json = validated.blueprint.payload_template.to_string();
        let stmt = SqlStmt::new(
            "INSERT INTO universal_gateway_blueprints (
                shop_id, provider_slug, display_name, create_url, capture_url, refund_url,
                status_url, auth_scheme, auth_header_name, payload_template_json,
                order_id_json_path, client_token_json_path, webhook_sig_header,
                webhook_algorithm, priority, is_enabled, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(shop_id, provider_slug) DO UPDATE SET
                display_name = excluded.display_name,
                create_url = excluded.create_url,
                capture_url = excluded.capture_url,
                refund_url = excluded.refund_url,
                status_url = excluded.status_url,
                auth_scheme = excluded.auth_scheme,
                auth_header_name = excluded.auth_header_name,
                payload_template_json = excluded.payload_template_json,
                order_id_json_path = excluded.order_id_json_path,
                client_token_json_path = excluded.client_token_json_path,
                webhook_sig_header = excluded.webhook_sig_header,
                webhook_algorithm = excluded.webhook_algorithm,
                priority = excluded.priority,
                is_enabled = excluded.is_enabled,
                updated_at_ms = excluded.updated_at_ms",
            vec![
                (&ctx.shop_id).into(),
                norm_slug.into(),
                validated.blueprint.display_name.clone().into(),
                validated.blueprint.create_url.clone().into(),
                opt_text_sql(validated.blueprint.capture_url.as_deref()),
                opt_text_sql(validated.blueprint.refund_url.as_deref()),
                opt_text_sql(validated.blueprint.status_url.as_deref()),
                validated.blueprint.auth_scheme.clone().into(),
                opt_text_sql(validated.blueprint.auth_header_name.as_deref()),
                tmpl_json.into(),
                validated.blueprint.order_id_json_path.clone().into(),
                opt_text_sql(validated.blueprint.client_token_json_path.as_deref()),
                validated.blueprint.webhook_sig_header.clone().into(),
                validated.blueprint.webhook_algorithm.clone().into(),
                i64::from(validated.blueprint.priority).into(),
                validated.blueprint.is_enabled.into(),
                now_ms.into(),
            ],
        );
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![stmt],
            OutboxMutation::named(
                "payment.universal_blueprint_upserted",
                json!({ "shop_id": ctx.shop_id, "provider_slug": validated.blueprint.provider_slug }),
            ),
            now_ms,
        )
        .await?;
        Ok(validated.blueprint)
    }
}

fn provider_secret_aad(shop_id: &ShopId, provider_id: &str) -> String {
    format!("shop:{}:pg:{provider_id}", shop_id.as_str())
}
