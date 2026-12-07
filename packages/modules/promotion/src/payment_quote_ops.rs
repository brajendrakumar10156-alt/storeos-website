//! Payment-offer HMAC quote locking and mismatch verification (`RejectPayment` vs `DowngradeToFullCapture`).

use crate::errors::{ensure_occ_updated, PromotionModuleError};
use crate::models::{
    PaymentOfferMismatchPolicy, PaymentOfferQuoteRecord, PaymentQuoteStatus, PromoStatus,
    PromotionLane,
};
use crate::models_requests::CreatePaymentOfferQuoteRequest;
use crate::repository::PromotionRepository;
use crate::repository_codes::CodeRepository;
use crate::repository_quotes::QuoteRepository;
use crate::validators::{hmac_identity_hex, validate_non_neg_safe_minor, verify_code_hmac_ct};
use serde::{Deserialize, Serialize};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{EngineError, PaymentOfferQuoteId, RequestContext};
use storeos_mod_common::{
    commit_with_outbox, guard_write, is_storefront_actor, require_non_empty, OutboxMutation,
};
use zeroize::Zeroizing;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedPaymentOfferDecision {
    pub quote: PaymentOfferQuoteRecord,
    pub policy_applied: PaymentOfferMismatchPolicy,
    pub downgraded_to_full_capture: bool,
    pub locked_discount_minor: i64,
    pub locked_cashback_minor: i64,
}

pub struct PaymentQuoteOps;

impl PaymentQuoteOps {
    pub async fn create_payment_offer_quote(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        req: CreatePaymentOfferQuoteRequest,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<PaymentOfferQuoteRecord, EngineError> {
        guard_quote_write(ctx, "create")?;
        let cart_id =
            require_non_empty(&req.order_or_cart_id, "INVALID_CART_ID", "order_or_cart_id", 128)?;
        let currency_code =
            require_non_empty(&req.currency_code, "INVALID_CURRENCY", "currency_code", 8)?
                .to_ascii_uppercase();
        validate_non_neg_safe_minor(req.eligible_base_minor, "eligible_base_minor")?;
        validate_non_neg_safe_minor(req.offer_discount_minor, "offer_discount_minor")?;
        validate_non_neg_safe_minor(req.cashback_minor, "cashback_minor")?;
        if req.eligible_base_minor <= 0 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_ELIGIBLE_BASE",
                message: "eligible_base_minor must be positive".to_string(),
            }
            .into());
        }
        if req.offer_discount_minor == 0 && req.cashback_minor == 0 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_OFFER_DISCOUNT",
                message: "offer_discount_minor or cashback_minor must be positive".to_string(),
            }
            .into());
        }
        if req.offer_discount_minor > req.eligible_base_minor {
            return Err(PromotionModuleError::Validation {
                code: "OFFER_DISCOUNT_EXCEEDS_BASE",
                message: "offer_discount_minor cannot exceed eligible_base_minor".to_string(),
            }
            .into());
        }
        if req.ttl_ms <= 0 {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_QUOTE_TTL",
                message: "ttl_ms must be positive".to_string(),
            }
            .into());
        }
        let Some(agg) = PromotionRepository::get_promotion_aggregate(
            store,
            &ctx.shop_id,
            &req.promotion_id,
        )
        .await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: req.promotion_id.to_string(),
            }
            .into());
        };
        let p = &agg.promotion;
        if p.status != PromoStatus::Active || p.lane != PromotionLane::PaymentOffer {
            return Err(PromotionModuleError::Validation {
                code: "INVALID_PAYMENT_OFFER_PROMOTION",
                message: "Promotion must be active and in PAYMENT_OFFER lane".to_string(),
            }
            .into());
        }
        if !p.currency_codes.is_empty()
            && !p.currency_codes.iter().any(|c| c.eq_ignore_ascii_case(&currency_code))
            && !p.allow_fx_conversion
        {
            return Err(PromotionModuleError::Validation {
                code: "CURRENCY_MISMATCH",
                message: "Quote currency is not supported by promotion".to_string(),
            }
            .into());
        }
        if let Some(am) = &agg.app_method
            && let Some(am_cur) = am.currency_code.as_deref()
            && !am_cur.eq_ignore_ascii_case(&currency_code)
            && !p.allow_fx_conversion
        {
            return Err(PromotionModuleError::Validation {
                code: "CURRENCY_MISMATCH",
                message: "Quote currency does not match payment offer currency".to_string(),
            }
            .into());
        }

        let fp_hmac = hmac_identity_hex(ctx.shop_id.as_str(), hmac_pepper, &req.instrument_fingerprint_raw)?;
        let qid = PaymentOfferQuoteId::new();
        let expires_at_ms = now_ms.saturating_add(req.ttl_ms.max(1_000));
        let quote_hmac = sign_quote_hmac(
            hmac_pepper,
            &qid,
            ctx.shop_id.as_str(),
            req.promotion_id.as_str(),
            &cart_id,
            &fp_hmac,
            req.eligible_base_minor,
            req.offer_discount_minor,
            req.cashback_minor,
            &currency_code,
            expires_at_ms,
        )?;

        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "INSERT INTO payment_offer_quotes (
                    id, shop_id, promotion_id, order_or_cart_id, instrument_fingerprint_hmac,
                    quote_hmac, eligible_base_minor, offer_discount_minor, cashback_minor,
                    currency_code, status, expires_at_ms, version, created_at_ms, updated_at_ms
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'QUOTED', ?, 1, ?, ?)",
                vec![
                    (&qid).into(),
                    (&ctx.shop_id).into(),
                    (&req.promotion_id).into(),
                    cart_id.clone().into(),
                    fp_hmac.into(),
                    quote_hmac.into(),
                    req.eligible_base_minor.into(),
                    req.offer_discount_minor.into(),
                    req.cashback_minor.into(),
                    currency_code.clone().into(),
                    expires_at_ms.into(),
                    now_ms.into(),
                    now_ms.into(),
                ],
            )],
            OutboxMutation::named(
                "promotion.payment_quote.created",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": qid }),
            ),
            now_ms,
        )
        .await?;

        Ok(PaymentOfferQuoteRecord {
            id: qid,
            shop_id: ctx.shop_id.clone(),
            promotion_id: req.promotion_id,
            order_or_cart_id: cart_id,
            eligible_base_minor: req.eligible_base_minor,
            offer_discount_minor: req.offer_discount_minor,
            cashback_minor: req.cashback_minor,
            currency_code,
            status: PaymentQuoteStatus::Quoted,
            expires_at_ms,
            version: 1,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn verify_and_lock_payment_offer(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        quote_id: &PaymentOfferQuoteId,
        actual_instrument_fingerprint_raw: &str,
        card_alias_hmac: Option<&str>,
        hmac_pepper: &[u8],
        now_ms: i64,
    ) -> Result<VerifiedPaymentOfferDecision, EngineError> {
        guard_quote_write(ctx, "update")?;
        let Some(mut quote) = QuoteRepository::find_quote_by_id(store, &ctx.shop_id, quote_id).await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "PaymentOfferQuote",
                id: quote_id.to_string(),
            }
            .into());
        };
        if !matches!(quote.status, PaymentQuoteStatus::Quoted | PaymentQuoteStatus::Locked) {
            return Err(EngineError::InvalidStateTransition {
                entity: "payment_offer_quote",
                from: quote.status.to_string(),
                to: "LOCKED".to_string(),
            });
        }
        if now_ms > quote.expires_at_ms {
            store
                .exec_batch_atomic(vec![SqlStmt::new(
                    "UPDATE payment_offer_quotes SET status = 'EXPIRED', version = version + 1, updated_at_ms = ? WHERE shop_id = ? AND id = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), quote_id.into()],
                )])
                .await?;
            return Err(PromotionModuleError::Validation {
                code: "PAYMENT_QUOTE_EXPIRED",
                message: "Payment offer quote has expired".to_string(),
            }
            .into());
        }

        let sec_row = store
            .query_one_opt(
                "SELECT instrument_fingerprint_hmac, quote_hmac FROM payment_offer_quotes WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![(&ctx.shop_id).into(), quote_id.into()],
            )
            .await?
            .ok_or_else(|| PromotionModuleError::NotFound {
                entity: "PaymentOfferQuote",
                id: quote_id.to_string(),
            })?;
        let stored_fp = sec_row
            .get("instrument_fingerprint_hmac")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let stored_qhmac = sec_row
            .get("quote_hmac")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let expected_qhmac = sign_quote_hmac(
            hmac_pepper,
            &quote.id,
            ctx.shop_id.as_str(),
            quote.promotion_id.as_str(),
            &quote.order_or_cart_id,
            stored_fp,
            quote.eligible_base_minor,
            quote.offer_discount_minor,
            quote.cashback_minor,
            &quote.currency_code,
            quote.expires_at_ms,
        )?;
        if !verify_code_hmac_ct(stored_qhmac, &expected_qhmac) {
            return Err(PromotionModuleError::Validation {
                code: "PAYMENT_QUOTE_HMAC_INVALID",
                message: "Payment offer quote signature failed integrity verification".to_string(),
            }
            .into());
        }

        let Some(agg) = PromotionRepository::get_promotion_aggregate(
            store,
            &ctx.shop_id,
            &quote.promotion_id,
        )
        .await?
        else {
            return Err(PromotionModuleError::NotFound {
                entity: "Promotion",
                id: quote.promotion_id.to_string(),
            }
            .into());
        };
        let policy = agg.promotion.payment_offer_mismatch_policy;

        if let Some(climit) = agg.promotion.per_card_alias_limit {
            let alias = card_alias_hmac.ok_or_else(|| PromotionModuleError::Validation {
                code: "CARD_ALIAS_REQUIRED",
                message: "Card alias HMAC required for card velocity check".to_string(),
            })?;
            if CodeRepository::count_card_alias_redemptions(
                store,
                &ctx.shop_id,
                &quote.promotion_id,
                alias,
            )
            .await?
                >= climit
            {
                return Err(PromotionModuleError::Validation {
                    code: "CARD_ALIAS_VELOCITY_EXCEEDED",
                    message: "Per-card offer velocity limit exceeded".to_string(),
                }
                .into());
            }
        }

        let actual_fp =
            hmac_identity_hex(ctx.shop_id.as_str(), hmac_pepper, actual_instrument_fingerprint_raw)?;
        if !verify_code_hmac_ct(stored_fp, &actual_fp) {
            let vres = commit_with_outbox(
                store,
                sink,
                ctx,
                vec![SqlStmt::new(
                    "UPDATE payment_offer_quotes SET status = 'VOID', version = version + 1, updated_at_ms = ?
                     WHERE shop_id = ? AND id = ? AND version = ?",
                    vec![now_ms.into(), (&ctx.shop_id).into(), quote_id.into(), quote.version.into()],
                )],
                OutboxMutation::named(
                    "promotion.payment_quote.voided",
                    serde_json::json!({ "shop_id": ctx.shop_id, "id": quote_id }),
                ),
                now_ms,
            )
            .await?;
            ensure_occ_updated(vres.first().map_or(0, |r| r.rows_affected), "PaymentOfferQuote", quote_id.as_str())?;
            quote.status = PaymentQuoteStatus::Void;
            quote.version = quote.version.saturating_add(1);
            if policy == PaymentOfferMismatchPolicy::RejectPayment {
                return Err(PromotionModuleError::Validation {
                    code: "PAYMENT_OFFER_INSTRUMENT_MISMATCH",
                    message: "Gateway payment instrument did not match locked payment offer"
                        .to_string(),
                }
                .into());
            }
            return Ok(VerifiedPaymentOfferDecision {
                quote,
                policy_applied: policy,
                downgraded_to_full_capture: true,
                locked_discount_minor: 0,
                locked_cashback_minor: 0,
            });
        }

        let res = commit_with_outbox(
            store,
            sink,
            ctx,
            vec![SqlStmt::new(
                "UPDATE payment_offer_quotes SET status = 'LOCKED', version = version + 1, updated_at_ms = ?
                 WHERE shop_id = ? AND id = ? AND version = ? AND status IN ('QUOTED', 'LOCKED')",
                vec![now_ms.into(), (&ctx.shop_id).into(), quote_id.into(), quote.version.into()],
            )],
            OutboxMutation::named(
                "promotion.payment_quote.locked",
                serde_json::json!({ "shop_id": ctx.shop_id, "id": quote_id }),
            ),
            now_ms,
        )
        .await?;
        ensure_occ_updated(res.first().map_or(0, |r| r.rows_affected), "PaymentOfferQuote", quote_id.as_str())?;
        quote.status = PaymentQuoteStatus::Locked;
        quote.version = quote.version.saturating_add(1);

        Ok(VerifiedPaymentOfferDecision {
            locked_discount_minor: quote.offer_discount_minor,
            locked_cashback_minor: quote.cashback_minor,
            quote,
            policy_applied: policy,
            downgraded_to_full_capture: false,
        })
    }
}

fn guard_quote_write(ctx: &RequestContext, op: &str) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        guard_write(ctx, &ctx.shop_id, "store_cart", "write")
    } else {
        guard_write(ctx, &ctx.shop_id, "payment_offer_quote", op)
    }
}

#[allow(clippy::too_many_arguments)]
fn sign_quote_hmac(
    pepper: &[u8],
    qid: &PaymentOfferQuoteId,
    shop_id: &str,
    promo_id: &str,
    cart_id: &str,
    fp_hmac: &str,
    eligible_base: i64,
    disc: i64,
    cashback: i64,
    currency: &str,
    expires_at: i64,
) -> Result<String, EngineError> {
    let msg = Zeroizing::new(format!(
        "storeos:promo:pquote:v1:{}:{shop_id}:{promo_id}:{cart_id}:{fp_hmac}:{eligible_base}:{disc}:{cashback}:{currency}:{expires_at}",
        qid.as_str()
    ));
    compute_hmac_sha256_hex(pepper, msg.as_bytes())
}
