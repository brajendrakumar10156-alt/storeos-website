//! Billing, plan, mandate, cycle, and invoice typed IDs for `storeos-subscription`.

use super::TypedId;

pub struct SubscriptionPlanTag;
pub type SubscriptionPlanId = TypedId<SubscriptionPlanTag>;

pub struct SubscriptionPlanItemTag;
pub type SubscriptionPlanItemId = TypedId<SubscriptionPlanItemTag>;

pub struct SubscriptionMandateTag;
pub type SubscriptionMandateId = TypedId<SubscriptionMandateTag>;

pub struct SubscriptionTag;
pub type SubscriptionId = TypedId<SubscriptionTag>;

pub struct SubscriptionItemTag;
pub type SubscriptionItemId = TypedId<SubscriptionItemTag>;

pub struct SubscriptionCycleTag;
pub type SubscriptionCycleId = TypedId<SubscriptionCycleTag>;

pub struct SubscriptionInvoiceTag;
pub type SubscriptionInvoiceId = TypedId<SubscriptionInvoiceTag>;

pub struct SubscriptionEventTag;
pub type SubscriptionEventId = TypedId<SubscriptionEventTag>;
