//! Public service facade for `storeos-gift-card`.

use crate::inputs::{
    CaptureGiftCardHoldInput, ClaimGiftCardToWalletInput, CreateGiftCardBatchInput,
    GiftCardCryptoConfig, IssueGiftCardInput, PlaceGiftCardHoldInput, RefundToGiftCardInput,
    ReleaseGiftCardHoldInput, TopUpGiftCardInput, UpdateGiftCardPolicyInput,
    UpsertGiftCardDesignInput, VerifyGiftCardInput,
};
use crate::migrations;
use crate::models::{
    GiftCardDesignDto, GiftCardDto, GiftCardHoldDto, GiftCardPolicyDto, GiftCardTxDto,
    IssuedGiftCardRevealDto,
};
use crate::models_ops::{
    DueScheduledDeliveryItem, GiftCardBatchMintOutcomeDto, GiftCardSummaryQuoteDto,
    WalletPassManifestDto,
};
use crate::repository::GiftCardRepository;
use crate::validators::{
    compute_spv_gst_offsets_for_lines, compute_spv_gst_offsets_with_mode,
    validate_cart_allows_cod_with_gift_card_items,
};
use crate::{
    service_auth_quote, service_batches_delivery, service_claim_void, service_holds,
    service_issuance, service_lifecycle, service_policies_designs, service_wallet,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerId, EngineError, GiftCardId, OrderId, RequestContext, SecretString,
};
use storeos_mod_common::guard_read;
use storeos_tax::models_gst_inputs::GstInvoiceLineInput;

pub struct GiftCardService;

impl GiftCardService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn get_policy(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<GiftCardPolicyDto, EngineError> {
        service_policies_designs::get_policy(store, ctx, now_ms).await
    }

    pub async fn update_policy(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpdateGiftCardPolicyInput,
        now_ms: i64,
    ) -> Result<GiftCardPolicyDto, EngineError> {
        service_policies_designs::update_policy(store, sink, ctx, input, now_ms).await
    }

    pub async fn upsert_design(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: UpsertGiftCardDesignInput,
        now_ms: i64,
    ) -> Result<GiftCardDesignDto, EngineError> {
        service_policies_designs::upsert_design(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_designs(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        active_only: bool,
    ) -> Result<Vec<GiftCardDesignDto>, EngineError> {
        service_policies_designs::list_designs(store, ctx, active_only).await
    }

    pub async fn issue_gift_cards(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: IssueGiftCardInput,
        now_ms: i64,
    ) -> Result<Vec<IssuedGiftCardRevealDto>, EngineError> {
        service_issuance::issue_gift_cards(store, sink, ctx, cfg, input, now_ms).await
    }

    pub async fn create_batch(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: CreateGiftCardBatchInput,
        now_ms: i64,
    ) -> Result<GiftCardBatchMintOutcomeDto, EngineError> {
        service_batches_delivery::create_batch(store, sink, ctx, cfg, input, now_ms).await
    }

    pub async fn activate_purchased_gift_cards_for_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        now_ms: i64,
    ) -> Result<Vec<GiftCardDto>, EngineError> {
        service_batches_delivery::activate_purchased_gift_cards_for_order(store, sink, ctx, order_id, now_ms).await
    }

    pub async fn dispatch_due_scheduled_deliveries(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<DueScheduledDeliveryItem>, EngineError> {
        service_batches_delivery::dispatch_due_scheduled_deliveries(store, sink, ctx, cfg, now_ms, limit).await
    }

    pub async fn get_wallet_pass_manifest(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        card_id: &GiftCardId,
        shop_display_name: &str,
    ) -> Result<WalletPassManifestDto, EngineError> {
        service_wallet::get_wallet_pass_manifest(store, ctx, card_id, shop_display_name).await
    }

    pub async fn get_wallet_pass_manifest_by_code(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        code: &SecretString,
        pin: Option<&SecretString>,
        shop_display_name: &str,
        now_ms: i64,
    ) -> Result<WalletPassManifestDto, EngineError> {
        service_wallet::get_wallet_pass_manifest_by_code(
            store, ctx, cfg, code, pin, shop_display_name, now_ms,
        )
        .await
    }

    pub async fn scrub_customer_pii_for_dpdp(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        customer_id: &CustomerId,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        service_wallet::scrub_customer_pii_for_dpdp(store, sink, ctx, customer_id, now_ms).await
    }

    pub async fn verify_and_quote(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: VerifyGiftCardInput,
        now_ms: i64,
    ) -> Result<GiftCardSummaryQuoteDto, EngineError> {
        service_auth_quote::verify_and_quote(store, ctx, cfg, input, now_ms).await
    }

    pub async fn sweep_expired_holds(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        service_auth_quote::sweep_expired_holds(store, sink, ctx, now_ms).await
    }

    pub async fn place_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: PlaceGiftCardHoldInput,
        now_ms: i64,
    ) -> Result<GiftCardHoldDto, EngineError> {
        service_holds::place_hold(store, sink, ctx, cfg, input, now_ms).await
    }

    pub async fn capture_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CaptureGiftCardHoldInput,
        now_ms: i64,
    ) -> Result<GiftCardHoldDto, EngineError> {
        service_holds::capture_hold(store, sink, ctx, input, now_ms).await
    }

    pub async fn release_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ReleaseGiftCardHoldInput,
        now_ms: i64,
    ) -> Result<GiftCardHoldDto, EngineError> {
        service_holds::release_hold(store, sink, ctx, input, now_ms).await
    }

    pub async fn release_hold_by_code(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: ReleaseGiftCardHoldInput,
        now_ms: i64,
    ) -> Result<GiftCardHoldDto, EngineError> {
        service_holds::release_hold_by_code(store, sink, ctx, cfg, input, now_ms).await
    }

    pub async fn refund_to_gift_card(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RefundToGiftCardInput,
        now_ms: i64,
    ) -> Result<GiftCardDto, EngineError> {
        service_lifecycle::refund_to_gift_card(store, sink, ctx, input, now_ms).await
    }

    pub async fn top_up_gift_card(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: TopUpGiftCardInput,
        now_ms: i64,
    ) -> Result<GiftCardDto, EngineError> {
        service_lifecycle::top_up_gift_card(store, sink, ctx, input, now_ms).await
    }

    pub async fn deactivate_gift_card(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        card_id: &GiftCardId,
        reason: &str,
        now_ms: i64,
    ) -> Result<GiftCardDto, EngineError> {
        service_lifecycle::deactivate_gift_card(store, sink, ctx, card_id, reason, now_ms).await
    }

    pub async fn void_purchased_gift_cards_for_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        order_id: &OrderId,
        reason: &str,
        now_ms: i64,
    ) -> Result<Vec<GiftCardDto>, EngineError> {
        service_claim_void::void_purchased_gift_cards_for_order(store, sink, ctx, order_id, reason, now_ms).await
    }

    pub async fn claim_gift_card_to_store_credit(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        cfg: &GiftCardCryptoConfig,
        input: ClaimGiftCardToWalletInput,
        now_ms: i64,
    ) -> Result<GiftCardDto, EngineError> {
        service_claim_void::claim_gift_card_to_store_credit(store, sink, ctx, cfg, input, now_ms).await
    }

    pub async fn list_cards(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<GiftCardDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "gift_card", "read")?;
        GiftCardRepository::list_cards(store, &ctx.shop_id, limit, offset).await
    }

    pub async fn list_transactions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        card_id: &GiftCardId,
        limit: i64,
    ) -> Result<Vec<GiftCardTxDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "gift_card", "read")?;
        GiftCardRepository::list_transactions_for_card(store, &ctx.shop_id, card_id, limit).await
    }

    pub async fn validate_cart_allows_cod(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        cart_has_digital_gift_card_item: bool,
        is_cod_payment: bool,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let policy = GiftCardRepository::get_or_default_policy(store, &ctx.shop_id, now_ms).await?;
        validate_cart_allows_cod_with_gift_card_items(policy_ref(&policy), cart_has_digital_gift_card_item, is_cod_payment)
    }

    pub fn compute_spv_gst_offsets(
        card: &GiftCardDto,
        card_spend_minor: i64,
        invoice_lines: &[GstInvoiceLineInput],
    ) -> Result<crate::models_ops::SpvOrderTaxOffsetDto, EngineError> {
        compute_spv_gst_offsets_for_lines(card, card_spend_minor, invoice_lines)
    }

    pub fn compute_spv_gst_offsets_for_mode(
        card: &GiftCardDto,
        card_spend_minor: i64,
        invoice_lines: &[GstInvoiceLineInput],
        gst_mode: storeos_tax::models_gst::GstMode,
    ) -> Result<crate::models_ops::SpvOrderTaxOffsetDto, EngineError> {
        compute_spv_gst_offsets_with_mode(card, card_spend_minor, invoice_lines, gst_mode)
    }
}

fn policy_ref(p: &GiftCardPolicyDto) -> &GiftCardPolicyDto {
    p
}
