//! DPDP immutable consent ledger, CustomerNote (`is_public` vs internal),
//! CustomerHistory timeline, and CustomerWishlist operations.

use crate::customers_service::build_history_stmt;
use crate::inputs::{AddCustomerNoteInput, RecordConsentInput, WishlistItemInput};
use crate::models::{
    ConsentRecordDto, CustomerHistoryEntryDto, CustomerNoteDto, CustomerWishlistItemDto,
};
use crate::pii_crypto::{hash_client_ip, CustomerPiiKeys};
use crate::repository::{opt_id_sql, opt_text_sql, CustomerRepository};
use crate::validators::validate_consent_input;
use storeos_kernel::db::{SqlStmt, SqlStore};
use storeos_kernel::events::EventSink;
use storeos_kernel::types::{
    CustomerConsentId, CustomerId, CustomerNoteId, EngineError, RequestContext, UlidId,
};
use storeos_mod_common::{
    actor_label_for_audit, commit_with_outbox, guard_read, guard_write, is_storefront_actor,
    normalize_optional_clean, require_non_empty, OutboxMutation,
};

pub async fn record_dpdp_consent(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    keys: &CustomerPiiKeys,
    input: RecordConsentInput,
    now_ms: i64,
) -> Result<ConsentRecordDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(&input.customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_consent_blocked".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "customer_consent", "create")?;
    }

    let (ver, hash) = validate_consent_input(&input)?;
    let ip_hash = input
        .raw_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|ip| hash_client_ip(keys, &ctx.shop_id, ip))
        .transpose()?;
    let ua =
        normalize_optional_clean(input.user_agent_summary, "INVALID_UA", "user_agent_summary", 128)?;
    let cid = CustomerConsentId::new();

    let stmts = vec![
        SqlStmt::new(
            "INSERT INTO customer_consents (id, shop_id, customer_id, purpose, granted, policy_version, policy_snapshot_hash, ip_hash, user_agent_summary, recorded_at_ms)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                (&cid).into(),
                (&ctx.shop_id).into(),
                (&input.customer_id).into(),
                input.purpose.as_str().into(),
                input.granted.into(),
                ver.clone().into(),
                hash.clone().into(),
                opt_text_sql(ip_hash.as_deref()),
                opt_text_sql(ua.as_deref()),
                now_ms.into(),
            ],
        ),
        build_history_stmt(
            ctx,
            &input.customer_id,
            "DPDP_CONSENT_RECORDED",
            serde_json::json!({ "purpose": input.purpose, "granted": input.granted, "version": ver }),
            now_ms,
        ),
    ];
    commit_with_outbox(
        store,
        sink,
        ctx,
        stmts,
        OutboxMutation::named(
            "customer.consent_recorded",
            serde_json::json!({ "customer_id": input.customer_id, "consent_id": cid }),
        ),
        now_ms,
    )
    .await?;

    Ok(ConsentRecordDto {
        id: cid,
        shop_id: ctx.shop_id.clone(),
        customer_id: input.customer_id,
        purpose: input.purpose,
        granted: input.granted,
        policy_version: ver,
        policy_snapshot_hash: hash,
        ip_hash,
        user_agent_summary: ua,
        recorded_at_ms: now_ms,
    })
}

pub async fn add_customer_note(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: AddCustomerNoteInput,
    now_ms: i64,
) -> Result<CustomerNoteDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "customer_note", "create")?;
    let content = require_non_empty(&input.content, "INVALID_NOTE", "note content", 2000)?;
    let nid = CustomerNoteId::new();
    let author = actor_label_for_audit(&ctx.actor);

    let stmt = SqlStmt::new(
        "INSERT INTO customer_notes (id, shop_id, customer_id, author_label, is_public, content, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            (&nid).into(),
            (&ctx.shop_id).into(),
            (&input.customer_id).into(),
            author.clone().into(),
            input.is_public.into(),
            content.clone().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named("customer.note_added", serde_json::json!({ "note_id": nid })),
        now_ms,
    )
    .await?;

    Ok(CustomerNoteDto {
        id: nid,
        shop_id: ctx.shop_id.clone(),
        customer_id: input.customer_id,
        author_label: author,
        is_public: input.is_public,
        content,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    })
}

pub async fn list_customer_notes(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    customer_id: &CustomerId,
) -> Result<Vec<CustomerNoteDto>, EngineError> {
    let public_only = if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_notes_blocked".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")?;
        true
    } else {
        guard_read(ctx, &ctx.shop_id, "customer_note", "read")?;
        false
    };
    CustomerRepository::fetch_notes(store, &ctx.shop_id, customer_id, public_only).await
}

pub async fn list_customer_history(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    customer_id: &CustomerId,
) -> Result<Vec<CustomerHistoryEntryDto>, EngineError> {
    guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    CustomerRepository::fetch_history(store, &ctx.shop_id, customer_id).await
}

pub async fn add_wishlist_item(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: WishlistItemInput,
    now_ms: i64,
) -> Result<(), EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(&input.customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_wishlist_blocked".to_string(),
            });
        }
        guard_write(ctx, &ctx.shop_id, "store_customer_profile", "write")?;
    } else {
        guard_write(ctx, &ctx.shop_id, "customer", "update")?;
    }
    let wid = UlidId::new();
    let stmt = SqlStmt::new(
        "INSERT OR IGNORE INTO customer_wishlists (id, shop_id, customer_id, product_id, variant_id, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)",
        vec![
            wid.into(),
            (&ctx.shop_id).into(),
            (&input.customer_id).into(),
            (&input.product_id).into(),
            opt_id_sql(input.variant_id.as_ref()),
            now_ms.into(),
        ],
    );
    commit_with_outbox(
        store,
        sink,
        ctx,
        vec![stmt],
        OutboxMutation::named(
            "customer.wishlist_added",
            serde_json::json!({ "customer_id": input.customer_id, "product_id": input.product_id }),
        ),
        now_ms,
    )
    .await
    .map(|_| ())
}

pub async fn list_wishlist(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    customer_id: &CustomerId,
) -> Result<Vec<CustomerWishlistItemDto>, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        if ctx.actor.customer_id() != Some(customer_id) {
            return Err(EngineError::Forbidden {
                resource: "store_customer_profile".to_string(),
                operation: "cross_customer_wishlist_blocked".to_string(),
            });
        }
        guard_read(ctx, &ctx.shop_id, "store_customer_profile", "read")?;
    } else {
        guard_read(ctx, &ctx.shop_id, "customer", "read")?;
    }
    CustomerRepository::fetch_wishlists(store, &ctx.shop_id, customer_id).await
}
