//! Typed identifiers for `storeos-platform-billing` (`packages/modules/platform_billing`).

use super::TypedId;

pub struct PlatformPlanTag;
pub type PlatformPlanId = TypedId<PlatformPlanTag>;

pub struct PlatformCouponTag;
pub type PlatformCouponId = TypedId<PlatformCouponTag>;

pub struct PlatformSubscriptionTag;
pub type PlatformSubscriptionId = TypedId<PlatformSubscriptionTag>;

pub struct PlatformMandateTag;
pub type PlatformMandateId = TypedId<PlatformMandateTag>;

pub struct PlatformCycleTag;
pub type PlatformCycleId = TypedId<PlatformCycleTag>;

pub struct PlatformInvoiceTag;
pub type PlatformInvoiceId = TypedId<PlatformInvoiceTag>;

pub struct PlatformCreditNoteTag;
pub type PlatformCreditNoteId = TypedId<PlatformCreditNoteTag>;

pub struct PlatformUsageWalletTag;
pub type PlatformUsageWalletId = TypedId<PlatformUsageWalletTag>;

pub struct PlatformPartnerTag;
pub type PlatformPartnerId = TypedId<PlatformPartnerTag>;

pub struct PlatformFeeLedgerTag;
pub type PlatformFeeLedgerId = TypedId<PlatformFeeLedgerTag>;

pub struct PlatformPayoutBatchTag;
pub type PlatformPayoutBatchId = TypedId<PlatformPayoutBatchTag>;

pub struct PlatformLdcTag;
pub type PlatformLdcId = TypedId<PlatformLdcTag>;

pub struct PlatformEventTag;
pub type PlatformEventId = TypedId<PlatformEventTag>;

pub struct PlatformBillingSweepTag;
pub type PlatformBillingSweepId = TypedId<PlatformBillingSweepTag>;
