//! Top-level `PaymentModuleService` facade:
//! PaymentCollection CRUD, AccountHolder sync, Webhook entry, and shared `actor_label`.

use crate::connectors::ConnectorCredentials;
use crate::models::{
    AccountHolderDto, CollectionStatus, CreatePaymentCollectionInput, GatewayCode,
    PaymentCollectionDto, PaymentCollectionFilter,
};
use crate::repository::PaymentRepository;
use crate::webhooks::{ReconcileWebhookInput, WebhookProcessor, WebhookReconcileOutcome};
use serde_json::{json, Map, Value};
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::locking::LinearizableLock;
use storeos_kernel::types::{
    AccountHolderId, Actor, CustomerId, EngineError, OrderId, PaginatedResponse, Paise,
    PaymentCollectionId, RequestContext,
};
use storeos_kernel::workflow::{TransactionOrchestrator, TransactionStorage};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, require_non_empty, validate_clean_metadata,
    OutboxMutation,
};

pub struct PaymentModuleService;

impl PaymentModuleService {
    /// Creates a `PaymentCollection` for a cart/order in `NOT_PAID` status.
    pub async fn create_payment_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        input: CreatePaymentCollectionInput,
        now_ms: i64,
    ) -> Result<PaymentCollectionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment_collection", "create")?;
        input.amount_minor.validate_d1_safe()?;
        if input.amount_minor.0 <= 0 {
            return Err(EngineError::Validation {
                code: "INVALID_PAYMENT_AMOUNT",
                message: "Payment collection amount must be strictly positive".to_string(),
            });
        }
        let _ = validate_clean_metadata(&input.metadata, "SECRET_IN_PAYMENT_METADATA")?;

        let dto = PaymentCollectionDto {
            id: PaymentCollectionId::new(),
            shop_id: ctx.shop_id.clone(),
            order_id: input.order_id,
            region_id: input.region_id,
            currency_code: input.currency_code,
            amount_minor: input.amount_minor,
            authorized_minor: Paise(0),
            captured_minor: Paise(0),
            refunded_minor: Paise(0),
            status: CollectionStatus::NotPaid,
            metadata: input.metadata,
            version: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            completed_at_ms: None,
            deleted_at_ms: None,
        };
        let stmts = vec![PaymentRepository::insert_collection_stmt(&dto)?];
        let mutation = OutboxMutation::named(
            "payment_collection.created",
            json!({ "shop_id": ctx.shop_id, "collection_id": dto.id, "amount_minor": dto.amount_minor.0 }),
        );
        commit_with_outbox(store, sink, ctx, stmts, mutation, now_ms).await?;
        Ok(dto)
    }

    pub async fn retrieve_payment_collection(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        id: &PaymentCollectionId,
    ) -> Result<PaymentCollectionDto, EngineError> {
        guard_read(ctx, &ctx.shop_id, "payment_collection", "read")?;
        PaymentRepository::find_collection_by_id(store, &ctx.shop_id, id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_collection".to_string(),
                id: id.to_string(),
            })
    }

    pub async fn list_payment_collections(
        store: &dyn SqlStore,
        ctx: &RequestContext,
        filter: PaymentCollectionFilter,
    ) -> Result<PaginatedResponse<PaymentCollectionDto>, EngineError> {
        guard_read(ctx, &ctx.shop_id, "payment_collection", "read")?;
        PaymentRepository::list_collections(store, &ctx.shop_id, &filter).await
    }

    /// Binds a newly placed `OrderId` to a cart-originated `PaymentCollection` with OCC guard.
    pub async fn attach_order_to_collection(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        collection_id: &PaymentCollectionId,
        expected_version: i64,
        order_id: &OrderId,
        now_ms: i64,
    ) -> Result<PaymentCollectionDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment_collection", "update")?;
        let cur = PaymentRepository::find_collection_by_id(store, &ctx.shop_id, collection_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_collection".to_string(),
                id: collection_id.to_string(),
            })?;
        if cur.version != expected_version {
            return Err(EngineError::Conflict {
                message: format!(
                    "Payment collection OCC conflict: expected {expected_version}, found {}",
                    cur.version
                ),
            });
        }
        if let Some(existing) = &cur.order_id
            && existing != order_id
        {
            return Err(EngineError::Conflict {
                message: "Payment collection is already bound to another order".to_string(),
            });
        }
        let stmt = SqlStmt::new(
            "UPDATE payment_collections SET order_id = ?, version = version + 1, updated_at_ms = ?
             WHERE shop_id = ? AND id = ? AND version = ? AND deleted_at_ms IS NULL RETURNING id",
            vec![
                order_id.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                collection_id.into(),
                expected_version.into(),
            ],
        );
        let mutation = OutboxMutation::named(
            "payment_collection.order_attached",
            json!({
                "shop_id": ctx.shop_id,
                "collection_id": collection_id,
                "order_id": order_id,
            }),
        );
        let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
        if res
            .first()
            .is_none_or(|r| r.rows_affected == 0 && r.rows.is_empty())
        {
            return Err(EngineError::Conflict {
                message: "Concurrent modification attaching order to payment collection"
                    .to_string(),
            });
        }
        PaymentRepository::find_collection_by_id(store, &ctx.shop_id, collection_id)
            .await?
            .ok_or_else(|| EngineError::NotFound {
                entity: "payment_collection".to_string(),
                id: collection_id.to_string(),
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_account_holder(
        store: &dyn SqlStore,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        customer_id: CustomerId,
        provider_id: &str,
        external_id: &str,
        metadata: Map<String, Value>,
        now_ms: i64,
    ) -> Result<AccountHolderDto, EngineError> {
        guard_write(ctx, &ctx.shop_id, "payment", "create")?;
        let (_, norm_prov) = GatewayCode::parse_id(provider_id)?;
        let ext = require_non_empty(external_id, "INVALID_EXTERNAL_HOLDER", "External ID", 128)?;
        let _ = validate_clean_metadata(&metadata, "SECRET_IN_HOLDER_METADATA")?;
        let dto = AccountHolderDto {
            id: AccountHolderId::new(),
            shop_id: ctx.shop_id.clone(),
            customer_id,
            provider_id: norm_prov,
            external_id: ext,
            metadata,
            created_at_ms: now_ms,
        };
        commit_with_outbox(
            store,
            sink,
            ctx,
            vec![PaymentRepository::insert_account_holder_stmt(&dto)?],
            OutboxMutation::named(
                "payment.account_holder_synced",
                json!({ "shop_id": ctx.shop_id, "provider_id": dto.provider_id }),
            ),
            now_ms,
        )
        .await?;
        Ok(dto)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_incoming_webhook(
        store: &dyn SqlStore,
        locks: &dyn LinearizableLock,
        sink: &dyn EventSink,
        ctx: &RequestContext,
        creds: &ConnectorCredentials,
        input: ReconcileWebhookInput<'_>,
        workflow: Option<(&TransactionOrchestrator, &dyn TransactionStorage)>,
    ) -> Result<WebhookReconcileOutcome, EngineError> {
        WebhookProcessor::process_incoming_webhook(store, locks, sink, ctx, creds, input, workflow)
            .await
    }
}

pub(crate) fn actor_label(actor: &Actor) -> Option<String> {
    match actor {
        Actor::MerchantMember { user_id, .. } | Actor::PlatformAdmin { user_id } => {
            Some(user_id.to_string())
        }
        Actor::SecretApiKey { key_id, .. } => Some(format!("key:{key_id}")),
        Actor::WebhookVerifier { provider, .. } => Some(format!("webhook:{provider}")),
        Actor::SystemJob { job_name, .. } => Some(format!("job:{job_name}")),
        Actor::Rider { rider_id, .. } => Some(format!("rider:{rider_id}")),
        Actor::PublishableStorefront { .. } => None,
    }
}
