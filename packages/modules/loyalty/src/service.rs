//! Public service facade for `storeos-loyalty`.

use crate::inputs::{
    AdjustLoyaltyPointsInput, AuthorizeLoyaltyHoldInput, AwardEventLoyaltyPointsInput,
    AwardOrderLoyaltyPointsInput, ProcessLoyaltyClawbackInput, RedeemLoyaltyRewardInput,
    SaveLoyaltyProgramInput, SaveLoyaltyRewardInput, SaveLoyaltyRuleInput, SaveLoyaltyTierInput,
};
use crate::migrations;
use crate::models::{
    LoyaltyAccountDto, LoyaltyHoldDto, LoyaltyProgramDto, LoyaltyRewardDto, LoyaltyRuleDto,
    LoyaltyTierDto, LoyaltyTxDto,
};
use crate::models_ops::{
    ClawbackOutcomeDto, EarnAwardOutcomeDto, LoyaltyCheckoutQuoteDto, LoyaltySummaryViewDto,
    MergeLoyaltyOutcomeDto, RedeemRewardOutcomeDto,
};
use crate::repository::LoyaltyRepository;
use crate::{
    service_accounts, service_clawbacks, service_events_expiry, service_holds_burn,
    service_holds_capture, service_merge, service_programs, service_rewards, service_views,
};
use storeos_kernel::db::SqlStore;
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CurrencyCode, CustomerId, EngineError, LoyaltyAccountId, LoyaltyHoldId, LoyaltyProgramId,
    RequestContext,
};
use storeos_mod_common::{guard_read, is_storefront_actor};

pub struct LoyaltyService;

impl LoyaltyService {
    pub async fn apply_migrations(store: &dyn SqlStore, now_ms: i64) -> Result<(), EngineError> {
        migrations::apply_migrations(store, now_ms).await
    }

    pub async fn save_program(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SaveLoyaltyProgramInput,
        now_ms: i64,
    ) -> Result<LoyaltyProgramDto, EngineError> {
        service_programs::save_program(store, sink, ctx, input, now_ms).await
    }

    pub async fn get_default_program(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        currency_code: CurrencyCode,
    ) -> Result<Option<LoyaltyProgramDto>, EngineError> {
        service_programs::get_default_program(store, ctx, currency_code).await
    }

    pub async fn save_tier(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SaveLoyaltyTierInput,
        now_ms: i64,
    ) -> Result<LoyaltyTierDto, EngineError> {
        service_programs::save_tier(store, sink, ctx, input, now_ms).await
    }

    pub async fn list_tiers(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        program_id: &LoyaltyProgramId,
    ) -> Result<Vec<LoyaltyTierDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "loyalty_program", "read")
            .or_else(|_| guard_read(ctx, &ctx.shop_id, "store_loyalty", "read"))?;
        LoyaltyRepository::list_tiers(store, &ctx.shop_id, program_id).await
    }

    pub async fn save_rule(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SaveLoyaltyRuleInput,
        now_ms: i64,
    ) -> Result<LoyaltyRuleDto, EngineError> {
        service_programs::save_rule(store, sink, ctx, input, now_ms).await
    }

    pub async fn save_reward(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: SaveLoyaltyRewardInput,
        now_ms: i64,
    ) -> Result<LoyaltyRewardDto, EngineError> {
        service_programs::save_reward(store, sink, ctx, input, now_ms).await
    }

    pub async fn award_points_for_order(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AwardOrderLoyaltyPointsInput,
        now_ms: i64,
    ) -> Result<EarnAwardOutcomeDto, EngineError> {
        service_accounts::award_points_for_order(store, sink, ctx, input, now_ms).await
    }

    pub async fn award_points_for_event(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AwardEventLoyaltyPointsInput,
        now_ms: i64,
    ) -> Result<EarnAwardOutcomeDto, EngineError> {
        service_events_expiry::award_points_for_event(store, sink, ctx, input, now_ms).await
    }

    pub async fn adjust_points_manual(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AdjustLoyaltyPointsInput,
        now_ms: i64,
    ) -> Result<LoyaltyAccountDto, EngineError> {
        service_events_expiry::adjust_points_manual(store, sink, ctx, input, now_ms).await
    }

    pub async fn authorize_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: AuthorizeLoyaltyHoldInput,
        now_ms: i64,
    ) -> Result<LoyaltyHoldDto, EngineError> {
        service_holds_burn::authorize_loyalty_hold(store, sink, ctx, input, now_ms).await
    }

    pub async fn capture_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        hold_id: &LoyaltyHoldId,
        now_ms: i64,
    ) -> Result<LoyaltyHoldDto, EngineError> {
        service_holds_capture::capture_loyalty_hold(store, sink, ctx, hold_id, now_ms).await
    }

    pub async fn release_hold(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        hold_id: &LoyaltyHoldId,
        now_ms: i64,
    ) -> Result<LoyaltyHoldDto, EngineError> {
        service_holds_capture::release_loyalty_hold(store, sink, ctx, hold_id, now_ms).await
    }

    pub async fn redeem_reward(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: RedeemLoyaltyRewardInput,
        now_ms: i64,
    ) -> Result<RedeemRewardOutcomeDto, EngineError> {
        service_rewards::redeem_reward(store, sink, ctx, input, now_ms).await
    }

    pub async fn process_order_clawback(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: ProcessLoyaltyClawbackInput,
        now_ms: i64,
    ) -> Result<ClawbackOutcomeDto, EngineError> {
        service_clawbacks::process_order_clawback(store, sink, ctx, input, now_ms).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn merge_customer_accounts(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        program_id: Option<&LoyaltyProgramId>,
        source_customer_id: &CustomerId,
        target_customer_id: &CustomerId,
        currency_code: CurrencyCode,
        now_ms: i64,
    ) -> Result<MergeLoyaltyOutcomeDto, EngineError> {
        service_merge::merge_loyalty_accounts(
            store,
            sink,
            ctx,
            program_id,
            source_customer_id,
            target_customer_id,
            currency_code,
            now_ms,
        )
        .await
    }

    pub async fn get_loyalty_summary(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        program_id: Option<&LoyaltyProgramId>,
        customer_id: &CustomerId,
        currency_code: CurrencyCode,
        now_ms: i64,
    ) -> Result<LoyaltySummaryViewDto, EngineError> {
        service_views::get_loyalty_summary(store, ctx, program_id, customer_id, currency_code, now_ms)
            .await
    }

    pub async fn quote_checkout_redemption(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        program_id: Option<&LoyaltyProgramId>,
        customer_id: &CustomerId,
        currency_code: CurrencyCode,
        order_payable_minor: i64,
        now_ms: i64,
    ) -> Result<LoyaltyCheckoutQuoteDto, EngineError> {
        service_views::quote_checkout_redemption(
            store, ctx, program_id, customer_id, currency_code, order_payable_minor, now_ms,
        )
        .await
    }

    pub async fn sweep_expired_point_lots(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        account_id: Option<&LoyaltyAccountId>,
        now_ms: i64,
    ) -> Result<i64, EngineError> {
        service_holds_capture::sweep_expired_point_lots(store, sink, ctx, account_id, now_ms).await
    }

    pub async fn list_transactions(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        account_id: &LoyaltyAccountId,
        limit: i64,
    ) -> Result<Vec<LoyaltyTxDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "store_loyalty", "read")
            .or_else(|_| guard_read(ctx, &ctx.shop_id, "loyalty_account", "read"))?;
        if is_storefront_actor(&ctx.actor) {
            let acct = LoyaltyRepository::find_account_by_id(store, &ctx.shop_id, account_id)
                .await?;
            if acct.as_ref().is_some_and(|a| Some(&a.customer_id) != ctx.actor.customer_id()) {
                return Err(EngineError::Forbidden {
                    resource: "store_loyalty".to_string(),
                    operation: "cross_customer_tx_read_blocked".to_string(),
                });
            }
        }
        LoyaltyRepository::list_transactions(store, &ctx.shop_id, account_id, limit).await
    }
}
