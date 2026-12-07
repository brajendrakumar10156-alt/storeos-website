//! Fail-closed Cloudflare D1 / SQLite row decoders for `storeos-customer` tables,
//! unsealing AAD-bound PII envelopes only when `CustomerPiiKeys` is supplied and record is not GDPR-erased.

use crate::models::{
    AccountType, AddressKind, CompanyCreditLedgerDto, CompanyDto, CompanyMemberDto, CompanyRole,
    ConsentPurpose, ConsentRecordDto, CreditTxKind, CustomerAddressDto, CustomerDto,
    CustomerGroupDto, CustomerHistoryEntryDto, CustomerNoteDto, CustomerStatus,
    CustomerWishlistItemDto, GstCategory, StoreCreditAccountDto, StoreCreditTxDto,
    StoreCreditTxKind,
};
use crate::pii_crypto::{
    unseal_address_phone, unseal_company_gstin, unseal_customer_field, CustomerPiiKeys,
};
use serde_json::{Map, Value};
use storeos_kernel::types::{
    CompanyId, CurrencyCode, CustomerAddressId, CustomerId, EngineError, ShopId,
};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};

pub fn decode_customer_row(
    row: &Map<String, Value>,
    keys_opt: Option<&CustomerPiiKeys>,
) -> Result<CustomerDto, EngineError> {
    let id: CustomerId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let status = CustomerStatus::parse(&row_str(row, "status")?)?;

    let unseal_opt = |col: &str| -> Result<Option<String>, EngineError> {
        if status == CustomerStatus::Redacted {
            return Ok(None);
        }
        let (Some(keys), Some(sealed)) = (keys_opt, row_opt_str(row, col)) else {
            return Ok(None);
        };
        if sealed.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(unseal_customer_field(keys, &shop_id, &id, &sealed)?))
    };

    Ok(CustomerDto {
        id: id.clone(),
        shop_id: shop_id.clone(),
        customer_number: row_opt_str(row, "customer_number"),
        account_type: AccountType::parse(&row_str(row, "account_type")?)?,
        status,
        on_hold_until_ms: row_opt_i64(row, "on_hold_until_ms"),
        email: unseal_opt("email_sealed")?,
        email_masked: row_opt_str(row, "email_masked"),
        email_verified: row_bool(row, "email_verified")?,
        phone: unseal_opt("phone_sealed")?,
        phone_masked: row_opt_str(row, "phone_masked"),
        phone_verified: row_bool(row, "phone_verified")?,
        first_name: row_opt_str(row, "first_name"),
        last_name: row_opt_str(row, "last_name"),
        company_name: row_opt_str(row, "company_name"),
        gstin: unseal_opt("gstin_sealed")?,
        gstin_masked: row_opt_str(row, "gstin_masked"),
        gst_category: GstCategory::parse(&row_str(row, "gst_category")?)?,
        pan_number: row_opt_str(row, "pan_number"),
        has_account: row_bool(row, "has_account")?,
        bound_sales_channel_id: row_opt_typed_id(row, "bound_sales_channel_id")?,
        preferred_locale: row_opt_str(row, "preferred_locale").unwrap_or_else(|| "en-IN".to_string()),
        primary_company_id: row_opt_typed_id(row, "primary_company_id")?,
        order_count: row_i64(row, "order_count")?,
        order_total_minor: row_i64(row, "order_total_minor")?,
        last_order_at_ms: row_opt_i64(row, "last_order_at_ms"),
        loyalty_tier: row_opt_str(row, "loyalty_tier"),
        loyalty_points: row_i64(row, "loyalty_points")?,
        rto_risk_score: Some(row_i64(row, "rto_risk_score")?),
        rto_risk_notes: row_opt_str(row, "rto_risk_notes"),
        internal_note: row_opt_str(row, "internal_note"),
        created_by: row_opt_str(row, "created_by"),
        metadata: row_json_map(row, "metadata_json")?,
        private_metadata: Some(row_json_map(row, "private_metadata_json")?),
        double_opt_in_confirmed_at_ms: row_opt_i64(row, "double_opt_in_confirmed_at_ms"),
        erased_at_ms: row_opt_i64(row, "erased_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_address_row(
    row: &Map<String, Value>,
    keys_opt: Option<&CustomerPiiKeys>,
) -> Result<CustomerAddressDto, EngineError> {
    let id: CustomerAddressId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let phone = match (keys_opt, row_opt_str(row, "phone_sealed")) {
        (Some(keys), Some(sealed)) if !sealed.trim().is_empty() => {
            Some(unseal_address_phone(keys, &shop_id, &id, &sealed)?)
        }
        _ => None,
    };

    Ok(CustomerAddressDto {
        id,
        shop_id,
        customer_id: row_opt_typed_id(row, "customer_id")?,
        company_id: row_opt_typed_id(row, "company_id")?,
        label: row_opt_str(row, "label"),
        address_kind: AddressKind::parse(&row_str(row, "address_kind")?)?,
        recipient_name: row_opt_str(row, "recipient_name"),
        first_name: row_opt_str(row, "first_name"),
        last_name: row_opt_str(row, "last_name"),
        company: row_opt_str(row, "company"),
        house: row_opt_str(row, "house"),
        street: row_opt_str(row, "street"),
        landmark: row_opt_str(row, "landmark"),
        line_1: row_str(row, "line_1")?,
        line_2: row_opt_str(row, "line_2"),
        city: row_opt_str(row, "city"),
        province: row_opt_str(row, "province"),
        gst_state_code: row_opt_str(row, "gst_state_code"),
        postal_code: row_opt_str(row, "postal_code"),
        country_code: row_str(row, "country_code")?,
        courier_line: row_str(row, "courier_line")?,
        is_vague_landmark: row_bool(row, "is_vague_landmark")?,
        cod_eligible_hint: row_bool(row, "cod_eligible_hint")?,
        phone,
        phone_masked: row_opt_str(row, "phone_masked"),
        is_default_shipping: row_bool(row, "is_default_shipping")?,
        is_default_billing: row_bool(row, "is_default_billing")?,
        is_locked_snapshot: row_bool(row, "is_locked_snapshot")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_group_row(row: &Map<String, Value>) -> Result<CustomerGroupDto, EngineError> {
    Ok(CustomerGroupDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        name: row_str(row, "name")?,
        description: row_opt_str(row, "description").unwrap_or_default(),
        seller_id: row_opt_typed_id(row, "seller_id")?,
        is_system_default: row_bool(row, "is_system_default")?,
        registration_active: row_bool(row, "registration_active")?,
        only_company_registration: row_bool(row, "only_company_registration")?,
        default_payment_terms_days: row_i64(row, "default_payment_terms_days")?,
        tax_code: row_opt_str(row, "tax_code"),
        created_by: row_opt_str(row, "created_by"),
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_company_row(
    row: &Map<String, Value>,
    keys_opt: Option<&CustomerPiiKeys>,
) -> Result<CompanyDto, EngineError> {
    let id: CompanyId = row_typed_id(row, "id")?;
    let shop_id: ShopId = row_typed_id(row, "shop_id")?;
    let gstin = match (keys_opt, row_opt_str(row, "gstin_sealed")) {
        (Some(keys), Some(sealed)) if !sealed.trim().is_empty() => {
            Some(unseal_company_gstin(keys, &shop_id, &id, &sealed)?)
        }
        _ => None,
    };
    let credit_limit_minor = row_i64(row, "credit_limit_minor")?;
    let used_credit_minor = row_i64(row, "used_credit_minor")?;

    Ok(CompanyDto {
        id,
        shop_id,
        parent_company_id: row_opt_typed_id(row, "parent_company_id")?,
        name: row_str(row, "name")?,
        gstin,
        gstin_masked: row_opt_str(row, "gstin_masked"),
        gst_category: GstCategory::parse(&row_str(row, "gst_category")?)?,
        pan_number: row_opt_str(row, "pan_number"),
        gst_state_code: row_opt_str(row, "gst_state_code"),
        tax_exempt: row_bool(row, "tax_exempt")?,
        tax_code: row_opt_str(row, "tax_code"),
        payment_terms_days: row_i64(row, "payment_terms_days")?,
        credit_limit_minor,
        used_credit_minor,
        available_credit_minor: credit_limit_minor.saturating_sub(used_credit_minor),
        overdue_threshold_minor: row_i64(row, "overdue_threshold_minor")?,
        overdue_balance_minor: row_i64(row, "overdue_balance_minor")?,
        approval_threshold_minor: row_opt_i64(row, "approval_threshold_minor"),
        bypass_credit_check: row_bool(row, "bypass_credit_check")?,
        status: CustomerStatus::parse(&row_str(row, "status")?)?,
        sales_rep_user_id: row_opt_typed_id(row, "sales_rep_user_id")?,
        metadata: row_json_map(row, "metadata_json")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_company_member_row(row: &Map<String, Value>) -> Result<CompanyMemberDto, EngineError> {
    Ok(CompanyMemberDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        company_id: row_typed_id(row, "company_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        role: CompanyRole::parse(&row_str(row, "role")?)?,
        single_order_limit_minor: row_opt_i64(row, "single_order_limit_minor"),
        is_active: row_bool(row, "is_active")?,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_company_ledger_row(
    row: &Map<String, Value>,
) -> Result<CompanyCreditLedgerDto, EngineError> {
    Ok(CompanyCreditLedgerDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        company_id: row_typed_id(row, "company_id")?,
        tx_kind: CreditTxKind::parse(&row_str(row, "tx_kind")?)?,
        amount_minor: row_i64(row, "amount_minor")?,
        balance_after_minor: row_i64(row, "balance_after_minor")?,
        reference_id: row_opt_str(row, "reference_id"),
        note: row_opt_str(row, "note"),
        created_by: row_opt_str(row, "created_by"),
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_store_credit_account_row(
    row: &Map<String, Value>,
) -> Result<StoreCreditAccountDto, EngineError> {
    let balance = row_i64(row, "balance_minor")?;
    let auth = row_i64(row, "authorized_minor")?;
    Ok(StoreCreditAccountDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        currency_code: CurrencyCode::parse(&row_str(row, "currency_code")?)?,
        balance_minor: balance,
        authorized_minor: auth,
        available_minor: balance.saturating_sub(auth).max(0),
        credits_minor: row_i64(row, "credits_minor")?,
        debits_minor: row_i64(row, "debits_minor")?,
        expires_at_ms: row_opt_i64(row, "expires_at_ms"),
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_store_credit_tx_row(row: &Map<String, Value>) -> Result<StoreCreditTxDto, EngineError> {
    Ok(StoreCreditTxDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        account_id: row_typed_id(row, "account_id")?,
        tx_kind: StoreCreditTxKind::parse(&row_str(row, "tx_kind")?)?,
        amount_minor: row_i64(row, "amount_minor")?,
        balance_after_minor: row_i64(row, "balance_after_minor")?,
        reference_id: row_opt_str(row, "reference_id"),
        reason: row_str(row, "reason")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_consent_row(row: &Map<String, Value>) -> Result<ConsentRecordDto, EngineError> {
    Ok(ConsentRecordDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        purpose: ConsentPurpose::parse(&row_str(row, "purpose")?)?,
        granted: row_bool(row, "granted")?,
        policy_version: row_str(row, "policy_version")?,
        policy_snapshot_hash: row_str(row, "policy_snapshot_hash")?,
        ip_hash: row_opt_str(row, "ip_hash"),
        user_agent_summary: row_opt_str(row, "user_agent_summary"),
        recorded_at_ms: row_i64(row, "recorded_at_ms")?,
    })
}

pub fn decode_note_row(row: &Map<String, Value>) -> Result<CustomerNoteDto, EngineError> {
    Ok(CustomerNoteDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        author_label: row_str(row, "author_label")?,
        is_public: row_bool(row, "is_public")?,
        content: row_str(row, "content")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub fn decode_history_row(row: &Map<String, Value>) -> Result<CustomerHistoryEntryDto, EngineError> {
    Ok(CustomerHistoryEntryDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        event_type: row_str(row, "event_type")?,
        actor_label: row_str(row, "actor_label")?,
        data: row_json_map(row, "data_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

pub fn decode_wishlist_row(row: &Map<String, Value>) -> Result<CustomerWishlistItemDto, EngineError> {
    Ok(CustomerWishlistItemDto {
        id: row_str(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        customer_id: row_typed_id(row, "customer_id")?,
        product_id: row_typed_id(row, "product_id")?,
        variant_id: row_opt_typed_id(row, "variant_id")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}
