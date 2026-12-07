//! Zero-cost phantom-typed ULID identifiers (`TypedId<Tag>` discipline).
//!
//! Prevents passing a `VariantId` where an `InventoryItemId` or `OrderId` is expected
//! at compile time while keeping wire serialization identical to plain ULID strings.

use super::EngineError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use ulid::Ulid;

/// Canonical 26-character Crockford Base32 ULID identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UlidId(String);

impl UlidId {
    /// Generates a sortable ULID (uses `web_time` on `wasm32-unknown-unknown`).
    pub fn new() -> Self {
        Self(Ulid::generate().to_string())
    }

    /// Parses and normalizes a ULID string, rejecting malformed or traversal-bearing values.
    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let parsed = Ulid::from_string(raw.trim()).map_err(|_| EngineError::Validation {
            code: "INVALID_ULID",
            message: format!("Malformed ULID identifier: '{raw}'"),
        })?;
        Ok(Self(parsed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for UlidId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for UlidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for UlidId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for UlidId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Zero-size phantom-tagged entity identifier (`#[repr(transparent)]` over `UlidId`).
#[repr(transparent)]
pub struct TypedId<Tag> {
    inner: UlidId,
    _tag: PhantomData<fn() -> Tag>,
}

impl<Tag> TypedId<Tag> {
    pub fn new() -> Self {
        Self {
            inner: UlidId::new(),
            _tag: PhantomData,
        }
    }

    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        Ok(Self {
            inner: UlidId::parse(raw)?,
            _tag: PhantomData,
        })
    }

    pub fn from_ulid(inner: UlidId) -> Self {
        Self {
            inner,
            _tag: PhantomData,
        }
    }

    pub fn as_ulid(&self) -> &UlidId {
        &self.inner
    }

    pub fn as_str(&self) -> &str {
        self.inner.as_str()
    }
}

impl<Tag> Clone for TypedId<Tag> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            _tag: PhantomData,
        }
    }
}

impl<Tag> Default for TypedId<Tag> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Tag> PartialEq for TypedId<Tag> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<Tag> Eq for TypedId<Tag> {}

impl<Tag> PartialOrd for TypedId<Tag> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<Tag> Ord for TypedId<Tag> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.inner.cmp(&other.inner)
    }
}

impl<Tag> Hash for TypedId<Tag> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

impl<Tag> fmt::Debug for TypedId<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TypedId({})", self.inner.as_str())
    }
}

impl<Tag> fmt::Display for TypedId<Tag> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<Tag> Serialize for TypedId<Tag> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.inner.serialize(serializer)
    }
}

impl<'de, Tag> Deserialize<'de> for TypedId<Tag> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let inner = UlidId::deserialize(deserializer)?;
        Ok(Self::from_ulid(inner))
    }
}

macro_rules! define_typed_ids {
    ($($alias:ident => $tag:ident),* $(,)?) => {
        $(
            pub struct $tag;
            pub type $alias = TypedId<$tag>;
        )*
    };
}

define_typed_ids!(
    ShopId => ShopTag,
    StoreCurrencyId => StoreCurrencyTag,
    StoreDomainId => StoreDomainTag,
    StoreLocaleId => StoreLocaleTag,
    FxRateId => FxRateTag,
    RegionId => RegionTag,
    RegionPaymentProviderId => RegionPaymentProviderTag,
    UserId => UserTag,
    ShopMembershipId => ShopMembershipTag,
    UserInviteId => UserInviteTag,
    AuthIdentityId => AuthIdentityTag,
    ProviderIdentityId => ProviderIdentityTag,
    AuthMfaFactorId => AuthMfaFactorTag,
    AuthMfaRecoveryCodeId => AuthMfaRecoveryCodeTag,
    AuthPasswordResetTokenId => AuthPasswordResetTokenTag,
    AuthVerificationId => AuthVerificationTag,
    OtpChallengeId => OtpChallengeTag,
    OAuthAccountId => OAuthAccountTag,
    TrustedDeviceId => TrustedDeviceTag,
    PartnerId => PartnerTag,
    CustomerId => CustomerTag,
    CompanyId => CompanyTag,
    VendorId => VendorTag,
    RoleId => RoleTag,
    RbacPolicyId => RbacPolicyTag,
    RbacRoleAssignmentId => RbacRoleAssignmentTag,
    ApiKeyId => ApiKeyTag,
    PublishableKeyId => PublishableKeyTag,
    SalesChannelId => SalesChannelTag,
    ChannelPixelId => ChannelPixelTag,
    CreatorAffiliateId => CreatorAffiliateTag,
    ProductId => ProductTag,
    VariantId => VariantTag,
    ProductCategoryId => ProductCategoryTag,
    ProductCollectionId => ProductCollectionTag,
    ProductTagId => ProductTagTag,
    ProductTypeId => ProductTypeTag,
    ProductOptionId => ProductOptionTag,
    ProductOptionValueId => ProductOptionValueTag,
    ProductImageId => ProductImageTag,
    ProductAttributeId => ProductAttributeTag,
    ProductAttributeValueId => ProductAttributeValueTag,
    ProductComboId => ProductComboTag,
    ProductComboItemId => ProductComboItemTag,
    ProductCrossSellId => ProductCrossSellTag,
    ProductDownloadId => ProductDownloadTag,
    ColorSwatchId => ColorSwatchTag,
    CustomSchemaFieldId => CustomSchemaFieldTag,
    UrlRedirectId => UrlRedirectTag,
    ProductImportId => ProductImportTag,
    SellerId => SellerTag,
    InventoryItemId => InventoryItemTag,
    InventoryLevelId => InventoryLevelTag,
    InventoryLotId => InventoryLotTag,
    StockMovementId => StockMovementTag,
    DropshipSupplierId => DropshipSupplierTag,
    LocationId => LocationTag,
    StockLocationAddressId => StockLocationAddressTag,
    StockLocationZoneId => StockLocationZoneTag,
    ReservationId => ReservationTag,
    CartId => CartTag,
    OrderId => OrderTag,
    OrderGroupId => OrderGroupTag,
    PaymentCollectionId => PaymentCollectionTag,
    PaymentSessionId => PaymentSessionTag,
    PaymentAttemptId => PaymentAttemptTag,
    PaymentId => PaymentTag,
    CaptureId => CaptureTag,
    RefundId => RefundTag,
    RefundReasonId => RefundReasonTag,
    AccountHolderId => AccountHolderTag,
    PaymentProviderConfigId => PaymentProviderConfigTag,
    WebhookEventId => WebhookEventTag,
    FulfillmentId => FulfillmentTag,
    ShipmentId => ShipmentTag,
    FileId => FileTag,
    MediaBundleId => MediaBundleTag,
    MailThreadId => MailThreadTag,
    MailMessageId => MailMessageTag,
    NotificationId => NotificationTag,
    NotificationTemplateId => NotificationTemplateTag,
    NotificationProviderId => NotificationProviderTag,
    NotificationProviderRouteId => NotificationProviderRouteTag,
    NotificationRuleId => NotificationRuleTag,
    NotificationJobId => NotificationJobTag,
    NotificationDeliveryLogId => NotificationDeliveryLogTag,
    NotificationPrefId => NotificationPrefTag,
    InAppNotificationId => InAppNotificationTag,
    PushSubscriptionId => PushSubscriptionTag,
    CustomBridgeId => CustomBridgeTag,
    PhoneSuppressionId => PhoneSuppressionTag,
    NotificationDigestId => NotificationDigestTag,
    MessageRelayId => MessageRelayTag,
    MailDomainConfigId => MailDomainConfigTag,
    MailAliasId => MailAliasTag,
    EmailSuppressionId => EmailSuppressionTag,
    WebhookEndpointId => WebhookEndpointTag,
    WebhookDeliveryId => WebhookDeliveryTag,
    SmartViewConfigId => SmartViewConfigTag,
    PriceSetId => PriceSetTag,
    PriceId => PriceTag,
    PriceListId => PriceListTag,
    PriceListRuleId => PriceListRuleTag,
    PriceRuleId => PriceRuleTag,
    PricePreferenceId => PricePreferenceTag,
    PriceHistoryId => PriceHistoryTag,
    CurrencyPricingRuleId => CurrencyPricingRuleTag,
    CustomerAddressId => CustomerAddressTag,
    CustomerGroupId => CustomerGroupTag,
    CustomerGroupMemberId => CustomerGroupMemberTag,
    CompanyMemberId => CompanyMemberTag,
    CustomerConsentId => CustomerConsentTag,
    CustomerNoteId => CustomerNoteTag,
    StoreCreditAccountId => StoreCreditAccountTag,
    StoreCreditTxId => StoreCreditTxTag,
    TaxRegionId => TaxRegionTag,
    TaxRateId => TaxRateTag,
    TaxRateRuleId => TaxRateRuleTag,
    TaxProviderConfigId => TaxProviderConfigTag,
    TaxLineId => TaxLineTag,
    TaxIdentifierId => TaxIdentifierTag,
    TaxExemptionCertId => TaxExemptionCertTag,
    TaxGstinProfileId => TaxGstinProfileTag,
    GstInvoiceId => GstInvoiceTag,
    GstInvoiceLineId => GstInvoiceLineTag,
    GstCreditNoteId => GstCreditNoteTag,
    EwayBillId => EwayBillTag,
    CaExportBatchId => CaExportBatchTag,
    TaxWithholdingEntryId => TaxWithholdingEntryTag,
    LowerDeductionCertId => LowerDeductionCertTag,
    CampaignId => CampaignTag,
    CampaignBudgetId => CampaignBudgetTag,
    CampaignBudgetUsageId => CampaignBudgetUsageTag,
    PromotionId => PromotionTag,
    PromotionAppMethodId => PromotionAppMethodTag,
    PromotionRuleId => PromotionRuleTag,
    PromotionSetGroupId => PromotionSetGroupTag,
    PromotionTierSlabId => PromotionTierSlabTag,
    PromotionCodeBatchId => PromotionCodeBatchTag,
    PromotionCodeId => PromotionCodeTag,
    PromotionRedemptionId => PromotionRedemptionTag,
    PaymentOfferQuoteId => PaymentOfferQuoteTag,
    RedemptionReversalId => RedemptionReversalTag,
    StrategyRuleId => StrategyRuleTag,
    CarrierConfigId => CarrierConfigTag,
    CodRemittanceBatchId => CodRemittanceBatchTag,
    FulfillmentItemId => FulfillmentItemTag,
    FulfillmentLabelId => FulfillmentLabelTag,
    FulfillmentParcelId => FulfillmentParcelTag,
    FulfillmentSetId => FulfillmentSetTag,
    GeoZoneId => GeoZoneTag,
    NdrEventId => NdrEventTag,
    PackageTypeId => PackageTypeTag,
    PackingSlipId => PackingSlipTag,
    PickupManifestId => PickupManifestTag,
    ServiceZoneId => ServiceZoneTag,
    ShippingOptionId => ShippingOptionTag,
    ShippingOptionRuleId => ShippingOptionRuleTag,
    ShippingOptionTypeId => ShippingOptionTypeTag,
    ShippingPriceSlabId => ShippingPriceSlabTag,
    ShippingProfileId => ShippingProfileTag,
    TrackingEventId => TrackingEventTag,
    StoreCompanyId => StoreCompanyTag,
    StoreRedirectId => StoreRedirectTag,
    StoreSequenceId => StoreSequenceTag,
    StoreSequenceRangeId => StoreSequenceRangeTag,
    CartLineItemId => CartLineItemTag,
    CartLineAdjustmentId => CartLineAdjustmentTag,
    CartLineTaxLineId => CartLineTaxLineTag,
    CartShippingMethodId => CartShippingMethodTag,
    CartShippingAdjustmentId => CartShippingAdjustmentTag,
    CartShippingTaxLineId => CartShippingTaxLineTag,
    CartAddressId => CartAddressTag,
    CartCreditLineId => CartCreditLineTag,
    CartPromoCodeId => CartPromoCodeTag,
    CartRecoveryTokenId => CartRecoveryTokenTag,
    ReorderLinkId => ReorderLinkTag,
    OrderItemId => OrderItemTag,
    OrderLineItemId => OrderLineItemTag,
    OrderAddressId => OrderAddressTag,
    OrderShippingMethodId => OrderShippingMethodTag,
    OrderLineAdjustmentId => OrderLineAdjustmentTag,
    OrderLineTaxLineId => OrderLineTaxLineTag,
    OrderShippingAdjustmentId => OrderShippingAdjustmentTag,
    OrderShippingTaxLineId => OrderShippingTaxLineTag,
    OrderCreditLineId => OrderCreditLineTag,
    OrderTransactionId => OrderTransactionTag,
    OrderSummaryId => OrderSummaryTag,
    OrderChangeId => OrderChangeTag,
    OrderChangeActionId => OrderChangeActionTag,
    ReturnId => ReturnTag,
    ReturnItemId => ReturnItemTag,
    ReturnReasonId => ReturnReasonTag,
    OrderClaimId => OrderClaimTag,
    OrderClaimItemId => OrderClaimItemTag,
    OrderClaimImageId => OrderClaimImageTag,
    OrderExchangeId => OrderExchangeTag,
    OrderExchangeItemId => OrderExchangeItemTag,
    OrderTransferRequestId => OrderTransferRequestTag,
    OrderTimelineEventId => OrderTimelineEventTag,
    WorkflowTxId => WorkflowTxTag,
    OutboxEventId => OutboxEventTag,
    GiftCardId => GiftCardTag,
    GiftCardDesignId => GiftCardDesignTag,
    GiftCardBatchId => GiftCardBatchTag,
    GiftCardHoldId => GiftCardHoldTag,
    GiftCardTxId => GiftCardTxTag,
    LoyaltyProgramId => LoyaltyProgramTag,
    LoyaltyTierId => LoyaltyTierTag,
    LoyaltyRuleId => LoyaltyRuleTag,
    LoyaltyRewardId => LoyaltyRewardTag,
    LoyaltyAccountId => LoyaltyAccountTag,
    LoyaltyLotId => LoyaltyLotTag,
    LoyaltySpendEventId => LoyaltySpendEventTag,
    LoyaltyHoldId => LoyaltyHoldTag,
    LoyaltyTxId => LoyaltyTxTag,
);

pub use super::ids_logistics::{
    DeliveryTaskId, DeliveryTaskTag, GeofenceZoneId, GeofenceZoneTag, GpsPingId, GpsPingTag,
    RiderId, RiderShiftId, RiderShiftTag, RiderTag, TrackingLinkId, TrackingLinkTag,
};
pub use super::ids_subscription::{
    SubscriptionCycleId, SubscriptionCycleTag, SubscriptionEventId, SubscriptionEventTag,
    SubscriptionId, SubscriptionInvoiceId, SubscriptionInvoiceTag, SubscriptionItemId,
    SubscriptionItemTag, SubscriptionMandateId, SubscriptionMandateTag, SubscriptionPlanId,
    SubscriptionPlanItemId, SubscriptionPlanItemTag, SubscriptionPlanTag, SubscriptionTag,
};
pub use super::ids_platform_billing::{
    PlatformBillingSweepId, PlatformBillingSweepTag, PlatformCouponId, PlatformCouponTag,
    PlatformCreditNoteId, PlatformCreditNoteTag, PlatformCycleId, PlatformCycleTag,
    PlatformEventId, PlatformEventTag, PlatformFeeLedgerId, PlatformFeeLedgerTag,
    PlatformInvoiceId, PlatformInvoiceTag, PlatformLdcId, PlatformLdcTag, PlatformMandateId,
    PlatformMandateTag, PlatformPartnerId, PlatformPartnerTag, PlatformPayoutBatchId,
    PlatformPayoutBatchTag, PlatformPlanId, PlatformPlanTag, PlatformSubscriptionId,
    PlatformSubscriptionTag, PlatformUsageWalletId, PlatformUsageWalletTag,
};

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn typed_ids_validate_ulid_on_parse_and_serde() {
        let valid = OrderId::new();
        let raw_json = serde_json::to_string(&valid).expect("serialize");
        let parsed: OrderId = serde_json::from_str(&raw_json).expect("deserialize");
        assert_eq!(valid, parsed);
        assert_eq!(raw_json.trim_matches('"').len(), 26);

        let bad = VariantId::parse("../etc/passwd");
        assert!(matches!(
            bad,
            Err(EngineError::Validation { code: "INVALID_ULID", .. })
        ));
    }
}
