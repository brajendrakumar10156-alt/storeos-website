//! Sealed `TaxIdentifier` persistence/precedence (`CART_OVERRIDE > COMPANY > CUSTOMER`)
//! & `TaxExemptionCertificate` lifecycle (`storeos-tax`).

use crate::decoders::{opt_i64_sql, opt_text_sql};
use crate::decoders_gst::decode_exemption_cert_row;
use crate::models_gst::{
    ExemptionStatus, IdentifierOwnerKind, TaxExemptionCertDto, TaxIdentifierDto,
    TaxIdentifierKind, VerificationStatus,
};
use crate::models_gst_inputs::{
    CreateTaxExemptionCertInput, ReviewTaxExemptionCertInput, UpsertTaxIdentifierInput,
};
use crate::repository_gst::GstRepository;
use crate::validators::{
    mask_tax_identifier, normalize_opt_province, validate_country_iso2, validate_pan_number,
};
use serde_json::json;
use std::fmt;
use storeos_kernel::db::{SqlStmt, SqlStore, SqlValue};
use storeos_kernel::events::EventSink;
use storeos_kernel::security::auth_tokens::{seal_secret_v2, unseal_secret_v2};
use storeos_kernel::security::hmac::compute_hmac_sha256_hex;
use storeos_kernel::types::{
    CompanyId, CustomerId, EngineError, RequestContext, SecretString, TaxExemptionCertId,
    TaxIdentifierId,
};
use storeos_mod_common::{
    commit_with_outbox, guard_read, guard_write, is_storefront_actor, require_non_empty,
    OutboxMutation,
};
use storeos_region::validate_gstin_15_mod36;

#[derive(Clone)]
pub struct ResolvedTaxIdentifier {
    pub dto: TaxIdentifierDto,
    pub unsealed_value: String,
}

impl fmt::Debug for ResolvedTaxIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedTaxIdentifier")
            .field("dto", &self.dto)
            .field("unsealed_value", &"[REDACTED]")
            .finish()
    }
}

pub(crate) async fn upsert_tax_identifier_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    master_key: &SecretString,
    input: UpsertTaxIdentifierInput,
    now_ms: i64,
) -> Result<TaxIdentifierDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_identifier", "update")?;
    let owner_id = require_non_empty(&input.owner_id, "INVALID_OWNER_ID", "owner_id", 128)?;
    let country_code = validate_country_iso2(&input.country_code)?;
    let clean_raw = validate_identifier_raw(input.identifier_kind, &input.raw_value)?;
    let derived_state =
        if input.identifier_kind == TaxIdentifierKind::Gstin && input.state_code.is_none() {
            clean_raw.get(..2).map(str::to_string)
        } else {
            input.state_code
        };
    let state_code = normalize_opt_province(&country_code, derived_state.as_deref(), true)?;

    let okind = owner_kind_str(input.owner_kind);
    let ikind = identifier_kind_str(input.identifier_kind);
    let aad = format!("tax_id:{}:{okind}:{owner_id}", ctx.shop_id);
    let sealed = seal_secret_v2(master_key, &aad, &SecretString::new(clean_raw.as_str()))?;
    let hmac = compute_hmac_sha256_hex(
        master_key.expose_secret().as_bytes(),
        format!("{}|{ikind}|{clean_raw}", ctx.shop_id).as_bytes(),
    )?;
    let masked = mask_tax_identifier(&clean_raw);
    let verif = verification_str(input.verification_status);

    let existing = GstRepository::find_tax_identifier(
        store,
        &ctx.shop_id,
        input.owner_kind,
        &owner_id,
        input.identifier_kind,
    )
    .await?;

    let (stmt, id, created_at_ms) = if let Some((prev, _)) = existing {
        if prev.is_frozen {
            return Err(EngineError::InvalidStateTransition {
                entity: "tax_identifier",
                from: "FROZEN".to_string(),
                to: "UPDATED".to_string(),
            });
        }
        let stmt = SqlStmt::new(
            "UPDATE tax_identifiers
             SET value_sealed = ?, value_hmac = ?, value_masked = ?, country_code = ?,
                 state_code = ?, gst_category = ?, verification_status = ?, updated_at_ms = ?
             WHERE shop_id = ? AND id = ?",
            vec![
                sealed.into(),
                hmac.into(),
                masked.clone().into(),
                country_code.clone().into(),
                opt_text_sql(state_code.as_deref()),
                input.gst_category.as_str().into(),
                verif.into(),
                now_ms.into(),
                (&ctx.shop_id).into(),
                (&prev.id).into(),
            ],
        );
        (stmt, prev.id, prev.created_at_ms)
    } else {
        let id = TaxIdentifierId::new();
        let stmt = SqlStmt::new(
            "INSERT INTO tax_identifiers (
                id, shop_id, owner_kind, owner_id, identifier_kind, value_sealed, value_hmac,
                value_masked, country_code, state_code, gst_category, verification_status,
                is_frozen, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)",
            vec![
                (&id).into(),
                (&ctx.shop_id).into(),
                okind.into(),
                owner_id.clone().into(),
                ikind.into(),
                sealed.into(),
                hmac.into(),
                masked.clone().into(),
                country_code.clone().into(),
                opt_text_sql(state_code.as_deref()),
                input.gst_category.as_str().into(),
                verif.into(),
                now_ms.into(),
                now_ms.into(),
            ],
        );
        (stmt, id, now_ms)
    };

    let mutation = OutboxMutation::named(
        "tax.identifier.upserted",
        json!({ "shop_id": ctx.shop_id, "id": id, "owner_kind": okind, "value_masked": masked }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

    Ok(TaxIdentifierDto {
        id,
        shop_id: ctx.shop_id.clone(),
        owner_kind: input.owner_kind,
        owner_id,
        identifier_kind: input.identifier_kind,
        value_masked: masked,
        country_code,
        state_code,
        gst_category: input.gst_category,
        verification_status: input.verification_status,
        is_frozen: false,
        created_at_ms,
        updated_at_ms: now_ms,
    })
}

pub(crate) async fn resolve_tax_identifier_impl(
    store: &dyn SqlStore,
    ctx: &RequestContext,
    master_key: &SecretString,
    cart_override_id: Option<&str>,
    company_id: Option<&CompanyId>,
    customer_id: Option<&CustomerId>,
    kind: TaxIdentifierKind,
) -> Result<Option<ResolvedTaxIdentifier>, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "tax_identifier".to_string(),
            operation: "unseal".to_string(),
        });
    }
    guard_read(ctx, &ctx.shop_id, "tax_identifier", "read")?;
    let mut candidates: Vec<(IdentifierOwnerKind, &str)> = Vec::new();
    if let Some(cid) = cart_override_id {
        candidates.push((IdentifierOwnerKind::CartOverride, cid));
    }
    if let Some(comp) = company_id {
        candidates.push((IdentifierOwnerKind::Company, comp.as_str()));
    }
    if let Some(cust) = customer_id {
        candidates.push((IdentifierOwnerKind::Customer, cust.as_str()));
    }
    for (okind, oid) in candidates {
        if let Some((dto, sealed)) =
            GstRepository::find_tax_identifier(store, &ctx.shop_id, okind, oid, kind).await?
        {
            let aad = format!("tax_id:{}:{}:{}", ctx.shop_id, owner_kind_str(okind), oid);
            let plain = unseal_secret_v2(master_key, &aad, &sealed)?;
            return Ok(Some(ResolvedTaxIdentifier {
                dto,
                unsealed_value: plain.expose_secret().to_string(),
            }));
        }
    }
    Ok(None)
}

pub(crate) async fn create_exemption_cert_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: CreateTaxExemptionCertInput,
    now_ms: i64,
) -> Result<TaxExemptionCertDto, EngineError> {
    guard_write(ctx, &ctx.shop_id, "tax_exemption", "create")?;
    if input.customer_id.is_none() && input.company_id.is_none() {
        return Err(EngineError::Validation {
            code: "EXEMPTION_PARTY_REQUIRED",
            message: "Exemption certificate requires customer_id or company_id".to_string(),
        });
    }
    let country_code = validate_country_iso2(&input.country_code)?;
    let state_code = normalize_opt_province(&country_code, input.state_code.as_deref(), false)?;
    let reason_code =
        require_non_empty(&input.reason_code, "INVALID_EXEMPTION_REASON", "reason_code", 64)?;
    let cert_no = require_non_empty(
        &input.certificate_number,
        "INVALID_EXEMPTION_NUMBER",
        "certificate_number",
        96,
    )?;
    if input.expires_at_ms.is_some_and(|exp| input.valid_from_ms > exp) {
        return Err(EngineError::Validation {
            code: "INVALID_EXEMPTION_WINDOW",
            message: "valid_from_ms cannot exceed expires_at_ms".to_string(),
        });
    }
    let overrides_json = serde_json::to_string(&input.item_overrides)
        .map_err(|e| EngineError::Permanent(format!("Failed to serialize overrides: {e}")))?;

    let id = TaxExemptionCertId::new();
    let stmt = SqlStmt::new(
        "INSERT INTO tax_exemption_certificates (
            id, shop_id, customer_id, company_id, country_code, state_code, reason_code,
            certificate_number, status, valid_from_ms, expires_at_ms, item_overrides_json,
            version, created_at_ms, updated_at_ms
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'PENDING', ?, ?, ?, 1, ?, ?)",
        vec![
            (&id).into(),
            (&ctx.shop_id).into(),
            input.customer_id.as_ref().map_or(SqlValue::Null, Into::into),
            input.company_id.as_ref().map_or(SqlValue::Null, Into::into),
            country_code.clone().into(),
            opt_text_sql(state_code.as_deref()),
            reason_code.clone().into(),
            cert_no.clone().into(),
            input.valid_from_ms.into(),
            opt_i64_sql(input.expires_at_ms),
            overrides_json.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "tax.exemption.created",
        json!({ "shop_id": ctx.shop_id, "id": id, "country_code": country_code }),
    );
    commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;

    Ok(TaxExemptionCertDto {
        id,
        shop_id: ctx.shop_id.clone(),
        customer_id: input.customer_id,
        company_id: input.company_id,
        country_code,
        state_code,
        reason_code,
        certificate_number: cert_no,
        status: ExemptionStatus::Pending,
        valid_from_ms: input.valid_from_ms,
        expires_at_ms: input.expires_at_ms,
        item_overrides: input.item_overrides,
        version: 1,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    })
}

pub(crate) async fn review_exemption_cert_impl(
    store: &dyn SqlStore,
    sink: &dyn EventSink,
    ctx: &RequestContext,
    input: ReviewTaxExemptionCertInput,
    now_ms: i64,
) -> Result<TaxExemptionCertDto, EngineError> {
    if is_storefront_actor(&ctx.actor) {
        return Err(EngineError::Forbidden {
            resource: "tax_exemption".to_string(),
            operation: "review".to_string(),
        });
    }
    guard_write(ctx, &ctx.shop_id, "tax_exemption", "update")?;
    let row = store
        .query_one_opt(
            "SELECT * FROM tax_exemption_certificates WHERE shop_id = ? AND id = ? LIMIT 1",
            vec![(&ctx.shop_id).into(), (&input.cert_id).into()],
        )
        .await?
        .ok_or_else(|| EngineError::NotFound {
            entity: "TaxExemptionCertificate".to_string(),
            id: input.cert_id.to_string(),
        })?;
    let mut cert = decode_exemption_cert_row(&row)?;
    if cert.version != input.expected_version {
        return Err(EngineError::Conflict {
            message: "Exemption certificate version mismatch".to_string(),
        });
    }

    let status_str = match input.status {
        ExemptionStatus::Pending => "PENDING",
        ExemptionStatus::Verified => "VERIFIED",
        ExemptionStatus::Expired => "EXPIRED",
        ExemptionStatus::Revoked => "REVOKED",
    };
    cert.status = input.status;
    cert.version += 1;
    cert.updated_at_ms = now_ms;

    let stmt = SqlStmt::new(
        "UPDATE tax_exemption_certificates
         SET status = ?, version = ?, updated_at_ms = ?
         WHERE shop_id = ? AND id = ? AND version = ?",
        vec![
            status_str.into(),
            cert.version.into(),
            now_ms.into(),
            (&ctx.shop_id).into(),
            (&input.cert_id).into(),
            input.expected_version.into(),
        ],
    );
    let mutation = OutboxMutation::named(
        "tax.exemption.reviewed",
        json!({ "shop_id": ctx.shop_id, "id": input.cert_id, "status": status_str }),
    );
    let res = commit_with_outbox(store, sink, ctx, vec![stmt], mutation, now_ms).await?;
    if res.first().is_some_and(|r| r.rows_affected == 0) {
        return Err(EngineError::Conflict {
            message: "Exemption certificate modified concurrently".to_string(),
        });
    }
    Ok(cert)
}

fn validate_identifier_raw(kind: TaxIdentifierKind, raw: &str) -> Result<String, EngineError> {
    match kind {
        TaxIdentifierKind::Gstin => validate_gstin_15_mod36(raw),
        TaxIdentifierKind::PanNumber => validate_pan_number(raw),
        TaxIdentifierKind::TanNumber | TaxIdentifierKind::VatId | TaxIdentifierKind::Uin => {
            let clean = require_non_empty(raw, "INVALID_TAX_IDENTIFIER", "Tax identifier", 32)?;
            Ok(clean.to_ascii_uppercase())
        }
    }
}

const fn owner_kind_str(kind: IdentifierOwnerKind) -> &'static str {
    match kind {
        IdentifierOwnerKind::Customer => "CUSTOMER",
        IdentifierOwnerKind::Company => "COMPANY",
        IdentifierOwnerKind::Seller => "SELLER",
        IdentifierOwnerKind::CartOverride => "CART_OVERRIDE",
        IdentifierOwnerKind::OrderSnapshot => "ORDER_SNAPSHOT",
    }
}

const fn identifier_kind_str(kind: TaxIdentifierKind) -> &'static str {
    match kind {
        TaxIdentifierKind::Gstin => "GSTIN",
        TaxIdentifierKind::PanNumber => "PAN_NUMBER",
        TaxIdentifierKind::TanNumber => "TAN_NUMBER",
        TaxIdentifierKind::VatId => "VAT_ID",
        TaxIdentifierKind::Uin => "UIN",
    }
}

const fn verification_str(v: VerificationStatus) -> &'static str {
    match v {
        VerificationStatus::Unverified => "UNVERIFIED",
        VerificationStatus::Verified => "VERIFIED",
        VerificationStatus::Rejected => "REJECTED",
    }
}
