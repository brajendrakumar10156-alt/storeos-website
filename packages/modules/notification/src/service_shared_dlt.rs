//! Runtime Custom Bridge unsealing and India TRAI DLT live template/variable resolution.

use crate::decoders::{decode_bridge_row, decode_dlt_wa_template_row};
use crate::engine_sms_dlt::validate_dlt_template_vars;
use crate::models::{OrchestratorChannel, StoreNotificationPolicyDto, TemplateApprovalStatus};
use crate::service_bridges_templates::bridge_secret_aad;
use crate::service_shared::NotificationRuntimeContext;
use serde_json::{Map, Value};
use storeos_kernel::security::auth_tokens::unseal_secret_v2;
use storeos_kernel::types::{CustomBridgeId, EngineError, SecretString, ShopId};
use storeos_mailbox::{CustomBridgeDispatchSpec, DltDispatchMeta, NotificationProviderKind};
use storeos_mod_common::row_opt_str;

pub struct ResolvedBridgeAndDlt {
    pub custom_bridge: Option<CustomBridgeDispatchSpec>,
    pub custom_bridge_secret: Option<SecretString>,
    pub dlt_meta: Option<DltDispatchMeta>,
    pub resolved_sms_text: Option<String>,
}

fn render_dlt_vars_into_body(tpl: &str, vars: &Map<String, Value>) -> String {
    let mut out = tpl.to_string();
    for idx in 1..=10 {
        let key = format!("var{idx}");
        let val_str = vars
            .get(&key)
            .or_else(|| if idx == 1 { vars.get("otp_code") } else { None })
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        if let Some(pos) = out.find("{#var#}") {
            out.replace_range(pos..pos + "{#var#}".len(), &val_str);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub async fn resolve_bridge_and_dlt(
    rt: &NotificationRuntimeContext<'_>,
    shop_id: &ShopId,
    policy: &StoreNotificationPolicyDto,
    channel: OrchestratorChannel,
    preferred_provider: Option<NotificationProviderKind>,
    bridge_id: Option<&CustomBridgeId>,
    template_key: &str,
    locale_code: &str,
    runtime_vars: &Map<String, Value>,
) -> Result<ResolvedBridgeAndDlt, EngineError> {
    let mut bridge_spec = None;
    let mut bridge_secret = None;
    let mut dlt_meta = None;
    let mut resolved_sms_text = None;

    let want_bridge = bridge_id.is_some()
        || channel == OrchestratorChannel::Webhook
        || matches!(
            preferred_provider,
            Some(
                NotificationProviderKind::CustomEmailBridge
                    | NotificationProviderKind::CustomSmsBridge
                    | NotificationProviderKind::CustomWhatsappBridge
            )
        );
    if want_bridge {
        let row = if let Some(bid) = bridge_id {
            let r = rt
                .store_db
                .query_one_opt(
                    "SELECT * FROM custom_channel_bridges
                     WHERE shop_id = ? AND id = ? AND is_enabled = 1 AND deleted_at_ms IS NULL LIMIT 1",
                    vec![shop_id.into(), bid.into()],
                )
                .await?
                .ok_or_else(|| EngineError::NotFound {
                    entity: "custom_channel_bridges".into(),
                    id: bid.as_str().to_string(),
                })?;
            Some(r)
        } else {
            rt.store_db
                .query_one_opt(
                    "SELECT * FROM custom_channel_bridges
                     WHERE shop_id = ? AND channel = ? AND is_enabled = 1 AND deleted_at_ms IS NULL
                     ORDER BY updated_at_ms DESC LIMIT 1",
                    vec![shop_id.into(), channel.as_str().into()],
                )
                .await?
        };
        if let Some(r) = row {
            let dto = decode_bridge_row(&r)?;
            let compat = dto.channel == channel
                || (channel == OrchestratorChannel::Webhook && dto.channel == OrchestratorChannel::Email);
            if !compat {
                return Err(EngineError::Validation {
                    code: "BRIDGE_CHANNEL_MISMATCH",
                    message: "Requested custom bridge does not match dispatch channel".into(),
                });
            }
            if let Some(enc) = row_opt_str(&r, "auth_secret_sealed").filter(|s| !s.is_empty()) {
                let aad = bridge_secret_aad(shop_id, &dto.id);
                bridge_secret = Some(unseal_secret_v2(rt.master_seal_key, &aad, &enc)?);
            }
            if let (Some(pe), Some(sender), Some(tpl)) =
                (dto.dlt_pe_id, dto.dlt_sender_id, dto.dlt_template_id)
            {
                dlt_meta = Some(DltDispatchMeta {
                    pe_id: pe,
                    telemarketer_id: None,
                    sender_id: sender,
                    dlt_template_id: tpl,
                });
            }
            bridge_spec = Some(CustomBridgeDispatchSpec {
                endpoint_url: dto.endpoint_url,
                auth_header_name: dto.auth_header_name,
                hmac_header_name: dto.hmac_header_name,
                body_auth_token_field: dto.body_auth_token_field,
                custom_headers: dto.custom_headers,
                payload_template: dto.payload_template,
            });
        }
    }

    if channel == OrchestratorChannel::Sms {
        let tpl_row = rt
            .store_db
            .query_one_opt(
                "SELECT * FROM notification_dlt_and_wa_templates
                 WHERE shop_id = ? AND template_key = ? AND locale_code IN (?, 'en-IN')
                   AND channel = 'SMS' AND approval_status = ? AND deleted_at_ms IS NULL
                 ORDER BY CASE WHEN locale_code = ? THEN 0 ELSE 1 END ASC, updated_at_ms DESC LIMIT 1",
                vec![
                    shop_id.into(),
                    template_key.into(),
                    locale_code.into(),
                    TemplateApprovalStatus::Approved.as_str().into(),
                    locale_code.into(),
                ],
            )
            .await?;
        let approved_tpl = tpl_row.as_ref().map(decode_dlt_wa_template_row).transpose()?;
        if policy.india_dlt_enabled {
            let tpl_dto = approved_tpl.as_ref().ok_or_else(|| EngineError::Validation {
                code: "DLT_TEMPLATE_NOT_APPROVED",
                message: format!("India DLT requires an APPROVED SMS template for '{template_key}'"),
            })?;
            let pe_id = tpl_dto
                .pe_id
                .clone()
                .or_else(|| dlt_meta.as_ref().map(|d| d.pe_id.clone()))
                .or_else(|| policy.dlt_principal_entity_id.clone())
                .ok_or_else(|| EngineError::Validation {
                    code: "DLT_PE_ID_REQUIRED",
                    message: "India DLT requires Principal Entity ID on template, bridge, or policy".into(),
                })?;
            let sender_id = tpl_dto
                .sender_id
                .clone()
                .or_else(|| dlt_meta.as_ref().map(|d| d.sender_id.clone()))
                .ok_or_else(|| EngineError::Validation {
                    code: "DLT_SENDER_ID_REQUIRED",
                    message: "India DLT requires registered sender header ID".into(),
                })?;
            let dlt_tpl_id = tpl_dto
                .dlt_template_id
                .clone()
                .or_else(|| dlt_meta.as_ref().map(|d| d.dlt_template_id.clone()))
                .ok_or_else(|| EngineError::Validation {
                    code: "DLT_TEMPLATE_ID_REQUIRED",
                    message: "India DLT requires approved DLT template ID".into(),
                })?;
            validate_dlt_template_vars(&tpl_dto.body_text, Some(&pe_id), Some(&sender_id), runtime_vars)?;
            resolved_sms_text = Some(render_dlt_vars_into_body(&tpl_dto.body_text, runtime_vars));
            dlt_meta = Some(DltDispatchMeta {
                pe_id,
                telemarketer_id: tpl_dto.telemarketer_id.clone(),
                sender_id,
                dlt_template_id: dlt_tpl_id,
            });
        } else if let Some(tpl_dto) = approved_tpl {
            resolved_sms_text = Some(render_dlt_vars_into_body(&tpl_dto.body_text, runtime_vars));
        }
    }

    Ok(ResolvedBridgeAndDlt {
        custom_bridge: bridge_spec,
        custom_bridge_secret: bridge_secret,
        dlt_meta,
        resolved_sms_text,
    })
}
