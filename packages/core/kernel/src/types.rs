//! Core strongly-typed domain primitives: typed IDs, currency-safe money, redacted secrets,
//! scoped keys, request context, pagination, and sanitized error classification.

pub mod context;
pub mod error;
pub mod ids;
pub mod ids_logistics;
pub mod ids_platform_billing;
pub mod ids_subscription;
pub mod keys;
pub mod money;
pub mod pagination;
pub mod secret;

use std::{future::Future, pin::Pin};

/// Single-threaded portable async future result (`Send` not required on Cloudflare WASM isolates).
pub type BoxLocal<'a, T> = Pin<Box<dyn Future<Output = Result<T, EngineError>> + 'a>>;

pub use context::{Actor, RequestContext, ResiliencyFlags, SubscriptionState};
pub use error::EngineError;
pub use ids::{
    AccountHolderId, ApiKeyId, AuthIdentityId, AuthMfaFactorId, AuthMfaRecoveryCodeId,
    AuthPasswordResetTokenId, AuthVerificationId, CaptureId, CartAddressId, CartCreditLineId,
    CartId, CartLineAdjustmentId, CartLineItemId, CartLineTaxLineId, CartPromoCodeId,
    CartRecoveryTokenId, CartShippingAdjustmentId, CartShippingMethodId, CartShippingTaxLineId,
    ChannelPixelId,
    ColorSwatchId, CompanyId, CompanyMemberId, CreatorAffiliateId, CurrencyPricingRuleId,
    CustomSchemaFieldId, CustomerAddressId, CustomerConsentId, CustomerGroupId,
    CustomerGroupMemberId, CustomerId, CustomerNoteId, DropshipSupplierId, EmailSuppressionId,
    FileId, FulfillmentId, FxRateId, GiftCardBatchId, GiftCardDesignId, GiftCardHoldId,
    GiftCardId, GiftCardTxId, InventoryItemId, InventoryLevelId, InventoryLotId, LocationId,
    LoyaltyAccountId, LoyaltyHoldId, LoyaltyLotId, LoyaltyProgramId, LoyaltyRewardId,
    LoyaltyRuleId, LoyaltySpendEventId, LoyaltyTierId, LoyaltyTxId,
    MailAliasId, MailDomainConfigId, MailMessageId, MailThreadId, MediaBundleId,
    CustomBridgeId, InAppNotificationId, MessageRelayId, NotificationDeliveryLogId,
    NotificationDigestId, NotificationId, NotificationJobId, NotificationPrefId,
    NotificationProviderId, NotificationProviderRouteId, NotificationRuleId,
    NotificationTemplateId, OAuthAccountId, OrderAddressId,
    PhoneSuppressionId, PushSubscriptionId,
    OrderChangeActionId, OrderChangeId, OrderClaimId, OrderClaimImageId, OrderClaimItemId,
    OrderCreditLineId, OrderExchangeId, OrderExchangeItemId, OrderGroupId, OrderId, OrderItemId,
    OrderLineAdjustmentId, OrderLineItemId, OrderLineTaxLineId, OrderShippingAdjustmentId,
    OrderShippingMethodId, OrderShippingTaxLineId, OrderSummaryId, OrderTimelineEventId,
    OrderTransactionId, OrderTransferRequestId,
    OtpChallengeId,
    OutboxEventId, PartnerId, PaymentAttemptId, PaymentCollectionId, PaymentId,
    PaymentProviderConfigId, PaymentSessionId, PriceHistoryId, PriceId, PriceListId,
    PriceListRuleId, PricePreferenceId, PriceRuleId, PriceSetId, ProductAttributeId,
    ReorderLinkId, ReturnId, ReturnItemId, ReturnReasonId,
    ProductAttributeValueId, ProductCategoryId, ProductCollectionId, ProductComboId,
    ProductComboItemId, ProductCrossSellId, ProductDownloadId, ProductId, ProductImageId,
    ProductImportId, ProductOptionId, ProductOptionValueId, ProductTagId, ProductTypeId,
    ProviderIdentityId, PublishableKeyId, RbacPolicyId, RbacRoleAssignmentId, RefundId,
    RefundReasonId, RegionId, RegionPaymentProviderId, ReservationId, RoleId, SalesChannelId,
    SellerId, ShipmentId, ShopId, ShopMembershipId, SmartViewConfigId, StockLocationAddressId,
    StockLocationZoneId, StockMovementId, StoreCompanyId, StoreCreditAccountId, StoreCreditTxId,
    StoreCurrencyId, StoreDomainId, StoreLocaleId, StoreRedirectId, StoreSequenceId,
    StoreSequenceRangeId, TaxExemptionCertId, TaxGstinProfileId, TaxIdentifierId, TaxLineId,
    TaxProviderConfigId, TaxRateId, TaxRateRuleId, TaxRegionId, TaxWithholdingEntryId,
    TrustedDeviceId, TypedId, UlidId, UrlRedirectId, UserId, UserInviteId,
    CaExportBatchId, EwayBillId, GstCreditNoteId, GstInvoiceId, GstInvoiceLineId,
    LowerDeductionCertId, CampaignBudgetId, CampaignBudgetUsageId, CampaignId,
    PaymentOfferQuoteId, PromotionAppMethodId, PromotionCodeBatchId, PromotionCodeId,
    PromotionId, PromotionRedemptionId, PromotionRuleId, PromotionSetGroupId,
    PromotionTierSlabId, RedemptionReversalId, StrategyRuleId,
    CarrierConfigId, CodRemittanceBatchId, FulfillmentItemId, FulfillmentLabelId,
    FulfillmentParcelId, FulfillmentSetId, GeoZoneId, NdrEventId, PackageTypeId, PackingSlipId,
    PickupManifestId, ServiceZoneId, ShippingOptionId, ShippingOptionRuleId,
    ShippingOptionTypeId, ShippingPriceSlabId, ShippingProfileId, TrackingEventId,
    DeliveryTaskId, GeofenceZoneId, GpsPingId, RiderId, RiderShiftId, TrackingLinkId,
    SubscriptionCycleId, SubscriptionEventId, SubscriptionId, SubscriptionInvoiceId,
    SubscriptionItemId, SubscriptionMandateId, SubscriptionPlanId, SubscriptionPlanItemId,
    PlatformBillingSweepId, PlatformCouponId, PlatformCreditNoteId, PlatformCycleId,
    PlatformEventId, PlatformFeeLedgerId, PlatformInvoiceId, PlatformLdcId, PlatformMandateId,
    PlatformPartnerId, PlatformPayoutBatchId, PlatformPlanId, PlatformSubscriptionId,
    PlatformUsageWalletId,
    VariantId, VendorId, WebhookDeliveryId, WebhookEndpointId, WebhookEventId, WorkflowTxId,
};
pub use keys::{EdgeCacheKey, LinearizableKey, LockOwnerToken, ScopedKey};
pub use money::{CurrencyCode, Money, Paise, VerifiedServerAmount, D1_MAX_SAFE_INT};
pub use pagination::{
    CursorPage, FindParams, PageSize, PaginatedResponse, SortOrder, DEFAULT_PAGE_SIZE, MAX_OFFSET,
    MAX_PAGE_SIZE,
};
pub use secret::{
    looks_like_raw_payment_card_number, reject_pci_or_bank_json, reject_raw_card_or_bank_key,
    Redacted, SecretString,
};
