//! Event-Driven Notification Rules Engine: Priority Sorting, Stop-Processing,
//! Credential Event Glob Firewall, Pre/Post Threshold Crossing, Cooldown & OrderGroup Dedup.

use crate::decoders::decode_rule_row;
use crate::engine_rules_glob::{eval_transition_conditions, matches_event_glob_safe};
use crate::inputs::UpsertNotificationRuleInput;
use crate::models::{NotificationRuleDto, OrchestratorChannel, RuleAudienceType};
use crate::models_ops::{
    CreateNotificationItemInput, EventAudienceTarget, NotificationBatchResult,
    NotificationEventEnvelope,
};
use crate::service_dispatch::{create_notifications, NotificationRuntimeContext};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    Actor, EngineError, NotificationRuleId, RequestContext, SecretString, ShopId,
};
use storeos_mailbox::is_credential_event;
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, row_i64, OutboxMutation,
};

fn validate_condition_syntax(raw: Option<&str>) -> Result<Option<String>, EngineError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let _ = eval_transition_conditions(Some(trimmed), None, &json!({}), &json!({}))?;
    Ok(Some(trimmed.to_string()))
}

pub async fn upsert_notification_rule(
    store_db: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: UpsertNotificationRuleInput,
    now_ms: i64,
) -> Result<NotificationRuleDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    let name = require_non_empty(&input.name, "INVALID_RULE_NAME", "name", 100)?;
    let glob = require_non_empty(&input.event_glob, "INVALID_EVENT_GLOB", "event_glob", 100)?;
    let tpl_key = require_non_empty(&input.template_key, "INVALID_TEMPLATE_KEY", "template_key", 80)?;
    if input.channel_cascade.is_empty() || input.channel_cascade.len() > 5 {
        return Err(EngineError::Validation {
            code: "INVALID_CHANNEL_CASCADE",
            message: "Rule channel_cascade must contain 1..=5 channels".into(),
        });
    }
    if !(0..=2_592_000).contains(&input.delay_secs) || !(0..=2_592_000).contains(&input.cooldown_secs) {
        return Err(EngineError::Validation {
            code: "INVALID_RULE_TIMING",
            message: "Rule delay_secs and cooldown_secs must be within 0..=2592000".into(),
        });
    }
    let pre_clean = validate_condition_syntax(input.pre_condition_json.as_deref())?;
    let post_clean = validate_condition_syntax(input.post_condition_json.as_deref())?;
    let cascade_strs: Vec<&str> = input.channel_cascade.iter().map(|c| c.as_str()).collect();
    let cascade_json =
        serde_json::to_string(&cascade_strs).map_err(|e| EngineError::Permanent(e.to_string()))?;
    let topic = input
        .topic_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("transactional");

    let (id, prev_ver) = if let Some(ref rid) = input.rule_id {
        let row = store_db
            .query_one_opt(
                "SELECT version FROM notification_rules WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![(&ctx.shop_id).into(), rid.into()],
            )
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "notification_rules".into(),
                id: rid.as_str().to_string(),
            })?;
        (rid.clone(), Some(row_i64(&row, "version")?))
    } else {
        (NotificationRuleId::new(), None)
    };

    let stmt = if let Some(ver) = prev_ver {
        SqlStmt::new(
            "UPDATE notification_rules
             SET name = ?, event_glob = ?, is_credential_safe = ?, sort_order = ?, stop_processing = ?,
                 is_enabled = ?, pre_condition_json = ?, post_condition_json = ?, audience_type = ?,
                 audience_role_key = ?, channel_cascade_json = ?, template_key = ?, topic_key = ?,
                 delay_secs = ?, cooldown_secs = ?, order_group_dedup = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ?",
            vec![
                name.as_str().into(),
                glob.as_str().into(),
                input.is_credential_safe.into(),
                input.sort_order.into(),
                input.stop_processing.into(),
                input.is_enabled.into(),
                pre_clean.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                post_clean.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.audience_type.as_str().into(),
                input.audience_role_key.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                cascade_json.as_str().into(),
                tpl_key.as_str().into(),
                topic.into(),
                input.delay_secs.into(),
                input.cooldown_secs.into(),
                input.order_group_dedup.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&id).into(),
                ver.into(),
            ],
        )
    } else {
        SqlStmt::new(
            "INSERT INTO notification_rules (
                id, shop_id, name, event_glob, is_credential_safe, sort_order, stop_processing, is_enabled,
                pre_condition_json, post_condition_json, audience_type, audience_role_key,
                channel_cascade_json, template_key, topic_key, delay_secs, cooldown_secs, order_group_dedup,
                version, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                name.as_str().into(),
                glob.as_str().into(),
                input.is_credential_safe.into(),
                input.sort_order.into(),
                input.stop_processing.into(),
                input.is_enabled.into(),
                pre_clean.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                post_clean.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                input.audience_type.as_str().into(),
                input.audience_role_key.as_deref().map(Into::into).unwrap_or(SqlValue::Null),
                cascade_json.as_str().into(),
                tpl_key.as_str().into(),
                topic.into(),
                input.delay_secs.into(),
                input.cooldown_secs.into(),
                input.order_group_dedup.into(),
                now_ms.into(),
            ],
        )
    };
    let ev = OutboxMutation::named(
        "notification.rule.upserted",
        json!({ "shop_id": ctx.shop_id.as_str(), "rule_id": id.as_str() }),
    );
    let res = commit_with_outbox(store_db, sink, ctx, vec![stmt], ev, now_ms).await?;
    if prev_ver.is_some() && res.first().map(|r| r.rows_affected).unwrap_or(0) != 1 {
        return Err(EngineError::Conflict {
            message: "Concurrent update on notification rule".into(),
        });
    }
    let row = store_db
        .query_one_opt(
            "SELECT * FROM notification_rules WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "notification_rules".into(),
            id: id.as_str().to_string(),
        })?;
    decode_rule_row(&row)
}

pub async fn list_notification_rules(
    store_db: &dyn SqlStore,
    ctx: &RequestContext,
) -> Result<Vec<NotificationRuleDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "notification", "read")?;
    let res = store_db
        .query_all(
            "SELECT * FROM notification_rules WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY sort_order ASC, id ASC LIMIT 200",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    res.rows.iter().map(decode_rule_row).collect()
}

fn select_channel_and_target(
    cascade: &[OrchestratorChannel],
    target: &EventAudienceTarget,
) -> Option<(OrchestratorChannel, String)> {
    for &ch in cascade {
        match ch {
            OrchestratorChannel::Email => {
                if let Some(ref em) = target.email
                    && !em.trim().is_empty()
                {
                    return Some((ch, em.trim().to_string()));
                }
            }
            OrchestratorChannel::Sms | OrchestratorChannel::Whatsapp => {
                if let Some(ref ph) = target.phone
                    && !ph.trim().is_empty()
                {
                    return Some((ch, ph.trim().to_string()));
                }
            }
            OrchestratorChannel::InApp | OrchestratorChannel::SellerFeed => {
                return Some((ch, target.receiver_id.clone()));
            }
            _ => {}
        }
    }
    None
}

fn extract_rule_payload(
    snapshot: &Value,
    rule_name: &str,
    is_cred: bool,
) -> (Map<String, Value>, BTreeMap<String, SecretString>) {
    let mut data = Map::new();
    let mut eph = BTreeMap::new();
    if let Some(obj) = snapshot.as_object() {
        for (k, v) in obj {
            let low = k.to_ascii_lowercase();
            if is_cred
                && (low.contains("otp")
                    || low.contains("token")
                    || low.contains("secret")
                    || low == "code"
                    || low.contains("magic_link"))
            {
                if let Some(s) = v.as_str() {
                    eph.insert(k.clone(), SecretString::new(s));
                } else {
                    eph.insert(k.clone(), SecretString::new(v.to_string()));
                }
            } else {
                data.insert(k.clone(), v.clone());
            }
        }
    }
    data.entry("store_name").or_insert_with(|| json!("StoreOS"));
    data.entry("title").or_insert_with(|| json!(rule_name));
    (data, eph)
}

async fn is_order_group_already_sent(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    order_group_id: &str,
    rule_id: &NotificationRuleId,
) -> Result<bool, EngineError> {
    Ok(db
        .query_one_opt(
            "SELECT id FROM notification_jobs WHERE shop_id = ? AND order_group_id = ? AND rule_id = ? LIMIT 1",
            vec![shop_id.into(), order_group_id.into(), rule_id.into()],
        )
        .await?
        .is_some())
}

async fn is_in_cooldown(
    db: &dyn SqlStore,
    shop_id: &ShopId,
    rule_id: &NotificationRuleId,
    receiver_id: &str,
    since_ms: i64,
) -> Result<bool, EngineError> {
    Ok(db
        .query_one_opt(
            "SELECT id FROM notification_jobs WHERE shop_id = ? AND rule_id = ? AND receiver_id = ? AND created_at_ms >= ? LIMIT 1",
            vec![shop_id.into(), rule_id.into(), receiver_id.into(), since_ms.into()],
        )
        .await?
        .is_some())
}

pub async fn evaluate_event_and_enqueue(
    rt: &NotificationRuntimeContext<'_>,
    ctx: &RequestContext,
    env: &NotificationEventEnvelope,
    now_ms: i64,
) -> Result<NotificationBatchResult, EngineError> {
    storeos_kernel::rbac::enforce_tenant_access(ctx, &ctx.shop_id)?;
    if !matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }) {
        guard_write(ctx, &ctx.shop_id, "notification", "write")?;
    }

    let rules_res = rt
        .store_db
        .query_all(
            "SELECT * FROM notification_rules
             WHERE shop_id = ? AND is_enabled = 1 AND deleted_at_ms IS NULL
             ORDER BY sort_order ASC, id ASC LIMIT 200",
            vec![(&ctx.shop_id).into()],
        )
        .await?;
    let is_cred = is_credential_event(&env.event_name);
    let mut items = Vec::new();
    let mut queued_og_keys: HashSet<(String, String)> = HashSet::new();

    for row in &rules_res.rows {
        let rule = decode_rule_row(row)?;
        if env.no_notification && !(is_cred || rule.is_credential_safe) {
            continue;
        }
        if !matches_event_glob_safe(&rule.event_glob, &env.event_name, is_cred) {
            continue;
        }
        if !eval_transition_conditions(
            rule.pre_condition_json.as_deref(),
            rule.post_condition_json.as_deref(),
            &env.pre_snapshot,
            &env.post_snapshot,
        )? {
            continue;
        }

        let mut matched_targets: Vec<&EventAudienceTarget> = Vec::new();
        match rule.audience_type {
            RuleAudienceType::Buyer => {
                if let Some(ref b) = env.buyer_target {
                    matched_targets.push(b);
                }
            }
            RuleAudienceType::Seller => matched_targets.extend(env.seller_targets.iter()),
            RuleAudienceType::AdminUser
            | RuleAudienceType::StaffRole
            | RuleAudienceType::PlatformAdmin
            | RuleAudienceType::ExplicitRecipient => {
                for t in &env.admin_targets {
                    if t.audience_type == rule.audience_type
                        && rule
                            .audience_role_key
                            .as_ref()
                            .is_none_or(|rk| t.role_key.as_deref() == Some(rk.as_str()))
                    {
                        matched_targets.push(t);
                    }
                }
            }
        }

        let mut produced_for_rule = false;
        for tgt in matched_targets {
            let Some((channel, to_addr)) = select_channel_and_target(&rule.channel_cascade, tgt) else {
                continue;
            };
            if rule.order_group_dedup
                && tgt.audience_type == RuleAudienceType::Buyer
                && let Some(ref og) = env.order_group_id
            {
                let pair = (og.clone(), rule.id.as_str().to_string());
                if queued_og_keys.contains(&pair)
                    || is_order_group_already_sent(rt.store_db, &ctx.shop_id, og, &rule.id).await?
                {
                    continue;
                }
                queued_og_keys.insert(pair);
            }
            if rule.cooldown_secs > 0 {
                let since = now_ms.saturating_sub(rule.cooldown_secs.saturating_mul(1000));
                if is_in_cooldown(rt.store_db, &ctx.shop_id, &rule.id, &tgt.receiver_id, since).await? {
                    continue;
                }
            }

            let (data, eph_map) = extract_rule_payload(&env.post_snapshot, &rule.name, is_cred);
            let eph_flag = !eph_map.is_empty();
            let idem = format!(
                "rule:{}:{}:{}:{}:{}",
                rule.id.as_str(),
                env.order_group_id.as_deref().unwrap_or(&env.event_name),
                tgt.receiver_id,
                tgt.seller_id.as_deref().unwrap_or("_"),
                channel.as_str()
            );
            let is_mkt = rule.topic_key == "marketing";
            items.push(CreateNotificationItemInput {
                idempotency_key: idem,
                to_recipient: to_addr,
                channel,
                template_key: rule.template_key.clone(),
                locale_code: env.locale_code.clone(),
                timezone: env.timezone.clone(),
                data,
                ephemeral_secrets: eph_map,
                ephemeral_secrets_flag: eph_flag,
                trigger_type: Some(env.event_name.clone()),
                resource_type: env.order_group_id.as_ref().map(|_| "order_group".to_string()),
                resource_id: env.order_group_id.clone(),
                receiver_id: Some(tgt.receiver_id.clone()),
                order_group_id: env.order_group_id.clone(),
                seller_id: tgt.seller_id.clone(),
                topic_key: rule.topic_key.clone(),
                is_marketing: is_mkt,
                is_otp: is_cred,
                dpdp_marketing_consented: env.dpdp_marketing_consented,
                preferred_provider: None,
                bridge_id: None,
                rule_id: Some(rule.id.clone()),
                original_notification_id: None,
                delay_until_ms: (rule.delay_secs > 0).then(|| now_ms.saturating_add(rule.delay_secs * 1000)),
                client_ip_hash: Some("rule_engine".into()),
                bot_challenge_verified: is_cred && matches!(ctx.actor, Actor::PlatformAdmin { .. } | Actor::SystemJob { .. }),
                from_email_override: None,
                from_name_override: None,
            });
            produced_for_rule = true;
        }
        if produced_for_rule && rule.stop_processing {
            break;
        }
    }

    create_notifications(rt, ctx, &items, now_ms).await
}
