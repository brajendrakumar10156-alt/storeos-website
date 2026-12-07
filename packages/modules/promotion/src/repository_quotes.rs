//! D1/SQLite repository for payment offer quotes & reversals (`<= 80`-param chunks).

use crate::decoders_rules::{decode_payment_quote_row, decode_reversal_row};
use crate::models::{PaymentOfferQuoteRecord, PromotionRedemptionReversalRecord};
use storeos_kernel::db::SqlStore;
use storeos_kernel::types::{EngineError, PaymentOfferQuoteId, ShopId};

pub struct QuoteRepository;

impl QuoteRepository {
    pub async fn find_quote_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        quote_id: &PaymentOfferQuoteId,
    ) -> Result<Option<PaymentOfferQuoteRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, promotion_id, order_or_cart_id, eligible_base_minor,
                        offer_discount_minor, cashback_minor, currency_code, status, expires_at_ms, version
                 FROM payment_offer_quotes
                 WHERE shop_id = ? AND id = ? LIMIT 1",
                vec![shop_id.into(), quote_id.into()],
            )
            .await?;
        row.as_ref().map(decode_payment_quote_row).transpose()
    }

    pub async fn find_latest_cart_quote(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        order_or_cart_id: &str,
    ) -> Result<Option<PaymentOfferQuoteRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, promotion_id, order_or_cart_id, eligible_base_minor,
                        offer_discount_minor, cashback_minor, currency_code, status, expires_at_ms, version
                 FROM payment_offer_quotes
                 WHERE shop_id = ? AND order_or_cart_id = ? AND status IN ('QUOTED', 'LOCKED')
                 ORDER BY created_at_ms DESC LIMIT 1",
                vec![shop_id.into(), order_or_cart_id.into()],
            )
            .await?;
        row.as_ref().map(decode_payment_quote_row).transpose()
    }

    pub async fn find_reversal_by_idem_key(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        idem_key: &str,
    ) -> Result<Option<PromotionRedemptionReversalRecord>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM promotion_redemption_reversals
                 WHERE shop_id = ? AND reversal_idempotency_key = ? LIMIT 1",
                vec![shop_id.into(), idem_key.into()],
            )
            .await?;
        row.as_ref().map(decode_reversal_row).transpose()
    }
}
