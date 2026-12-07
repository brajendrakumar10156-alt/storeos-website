//! D1/SQLite repository core for `customers`, `customer_addresses`, `customer_groups`,
//! `customer_consents`, `customer_notes`, `customer_history`, and `customer_wishlists`.

use crate::decoders::{
    decode_address_row, decode_consent_row, decode_customer_row, decode_group_row,
    decode_history_row, decode_note_row, decode_wishlist_row,
};
use crate::inputs::CustomerFilter;
use crate::models::{
    ConsentRecordDto, CustomerAddressDto, CustomerDto, CustomerGroupDto, CustomerHistoryEntryDto,
    CustomerNoteDto, CustomerWishlistItemDto,
};
use crate::pii_crypto::{blind_index_email, blind_index_phone, CustomerPiiKeys};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{
    CustomerAddressId, CustomerGroupId, CustomerId, EngineError, PaginatedResponse, SellerId,
    ShopId,
};
use storeos_mod_common::{
    dedup_typed_ids, escape_like_query, normalize_limit_offset, row_i64,
};

pub const D1_IN_CHUNK: usize = 70;

pub struct CustomerRepository;

impl CustomerRepository {
    pub async fn find_customer_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        id: &CustomerId,
        with_deleted: bool,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Option<CustomerDto>, EngineError> {
        let mut sql = String::from(
            "SELECT * FROM customers WHERE shop_id = ? AND id = ?",
        );
        if !with_deleted {
            sql.push_str(" AND deleted_at_ms IS NULL");
        }
        let row = store
            .query_one_opt(&sql, vec![shop_id.into(), id.into()])
            .await?;
        row.as_ref()
            .map(|r| decode_customer_row(r, keys_opt))
            .transpose()
    }

    pub async fn find_by_email_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        email_hmac: &str,
        has_account: bool,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Option<CustomerDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM customers
                 WHERE shop_id = ? AND email_hmac = ? AND has_account = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), email_hmac.into(), has_account.into()],
            )
            .await?;
        row.as_ref()
            .map(|r| decode_customer_row(r, keys_opt))
            .transpose()
    }

    pub async fn find_by_phone_hmac(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        phone_hmac: &str,
        has_account: bool,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Option<CustomerDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM customers
                 WHERE shop_id = ? AND phone_hmac = ? AND has_account = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![shop_id.into(), phone_hmac.into(), has_account.into()],
            )
            .await?;
        row.as_ref()
            .map(|r| decode_customer_row(r, keys_opt))
            .transpose()
    }

    pub async fn fetch_customers(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        filter: &CustomerFilter,
        keys: &CustomerPiiKeys,
    ) -> Result<PaginatedResponse<CustomerDto>, EngineError> {
        let (page, limit, offset) = normalize_limit_offset(filter.take, filter.skip, 50)?;
        let clean_ids = dedup_typed_ids(&filter.ids);
        if clean_ids.len() > D1_IN_CHUNK {
            return Err(EngineError::Validation {
                code: "TOO_MANY_FILTER_IDS",
                message: format!("Filter ids must contain <= {D1_IN_CHUNK} items"),
            });
        }

        let mut where_sql = String::from("WHERE shop_id = ?");
        let mut params: Vec<SqlValue> = vec![shop_id.into()];
        if !filter.with_deleted {
            where_sql.push_str(" AND deleted_at_ms IS NULL");
        }
        if !clean_ids.is_empty() {
            append_in_clause(&mut where_sql, "id", &clean_ids, &mut params);
        }
        if let Some(ref eq) = filter.email_query {
            let hmac = blind_index_email(keys, shop_id, eq)?;
            where_sql.push_str(" AND email_hmac = ?");
            params.push(hmac.into());
        }
        if let Some(ref pq) = filter.phone_query {
            let hmac = blind_index_phone(keys, shop_id, pq)?;
            where_sql.push_str(" AND phone_hmac = ?");
            params.push(hmac.into());
        }
        if let Some(status) = filter.status {
            where_sql.push_str(" AND status = ?");
            params.push(status.as_str().into());
        }
        if let Some(has_acc) = filter.has_account {
            where_sql.push_str(" AND has_account = ?");
            params.push(has_acc.into());
        }
        if let Some(ref seller) = filter.seller_id {
            where_sql.push_str(
                " AND id IN (SELECT customer_id FROM seller_customer_links WHERE shop_id = ? AND seller_id = ?)",
            );
            params.push(shop_id.into());
            params.push(seller.into());
        }
        if let Some(ref grp) = filter.group_id {
            where_sql.push_str(
                " AND id IN (SELECT customer_id FROM customer_group_members WHERE shop_id = ? AND customer_group_id = ?)",
            );
            params.push(shop_id.into());
            params.push(grp.into());
        }
        if let Some(ref comp) = filter.company_id {
            where_sql.push_str(
                " AND id IN (SELECT customer_id FROM company_members WHERE shop_id = ? AND company_id = ? AND is_active = 1)",
            );
            params.push(shop_id.into());
            params.push(comp.into());
        }
        if let Some(ref q) = filter.q {
            let pat = format!("%{}%", escape_like_query(q.trim()));
            where_sql.push_str(
                " AND (LOWER(COALESCE(first_name, '')) LIKE LOWER(?) ESCAPE '\\'
                   OR LOWER(COALESCE(last_name, '')) LIKE LOWER(?) ESCAPE '\\'
                   OR LOWER(COALESCE(company_name, '')) LIKE LOWER(?) ESCAPE '\\'
                   OR LOWER(COALESCE(customer_number, '')) LIKE LOWER(?) ESCAPE '\\')",
            );
            for _ in 0..4 {
                params.push(pat.clone().into());
            }
        }

        let count_sql = format!("SELECT COUNT(*) AS cnt FROM customers {where_sql}");
        let count_row = store.query_one_opt(&count_sql, params.clone()).await?;
        let count = count_row
            .as_ref()
            .and_then(|r| row_i64(r, "cnt").ok())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);

        let list_sql = format!(
            "SELECT * FROM customers {where_sql} ORDER BY created_at_ms DESC, id ASC LIMIT ? OFFSET ?"
        );
        params.push(limit.into());
        params.push(offset.into());
        let rows = store.query_all(&list_sql, params).await?.rows;
        let mut items = Vec::with_capacity(rows.len());
        for r in &rows {
            items.push(decode_customer_row(r, Some(keys))?);
        }
        Ok(PaginatedResponse {
            items,
            count,
            offset: filter.skip,
            limit: page.get(),
            next_cursor: None,
        })
    }

    pub async fn fetch_addresses_for_customer(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Vec<CustomerAddressDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM customer_addresses
                 WHERE shop_id = ? AND customer_id = ? AND deleted_at_ms IS NULL
                 ORDER BY is_default_shipping DESC, is_default_billing DESC, created_at_ms ASC",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_address_row(r, keys_opt)?);
        }
        Ok(out)
    }

    pub async fn find_address_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        addr_id: &CustomerAddressId,
        keys_opt: Option<&CustomerPiiKeys>,
    ) -> Result<Option<CustomerAddressDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM customer_addresses WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), addr_id.into()],
            )
            .await?;
        row.as_ref()
            .map(|r| decode_address_row(r, keys_opt))
            .transpose()
    }

    pub async fn find_group_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        group_id: &CustomerGroupId,
    ) -> Result<Option<CustomerGroupDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT * FROM customer_groups WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), group_id.into()],
            )
            .await?;
        row.as_ref().map(decode_group_row).transpose()
    }

    pub async fn fetch_groups(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        seller_id: Option<&SellerId>,
    ) -> Result<Vec<CustomerGroupDto>, EngineError> {
        let (sql, params) = match seller_id {
            Some(sid) => (
                "SELECT * FROM customer_groups WHERE shop_id = ? AND seller_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC",
                vec![shop_id.into(), sid.into()],
            ),
            None => (
                "SELECT * FROM customer_groups WHERE shop_id = ? AND deleted_at_ms IS NULL ORDER BY created_at_ms ASC",
                vec![shop_id.into()],
            ),
        };
        let rows = store.query_all(sql, params).await?.rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_group_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_groups_for_customer(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        seller_scope: Option<&SellerId>,
    ) -> Result<Vec<CustomerGroupDto>, EngineError> {
        let (sql, params) = match seller_scope {
            Some(sid) => (
                "SELECT g.* FROM customer_groups g
                 JOIN customer_group_members m ON m.shop_id = g.shop_id AND m.customer_group_id = g.id
                 WHERE g.shop_id = ? AND m.customer_id = ? AND g.seller_id = ? AND g.deleted_at_ms IS NULL
                 ORDER BY g.created_at_ms ASC",
                vec![shop_id.into(), customer_id.into(), sid.into()],
            ),
            None => (
                "SELECT g.* FROM customer_groups g
                 JOIN customer_group_members m ON m.shop_id = g.shop_id AND m.customer_group_id = g.id
                 WHERE g.shop_id = ? AND m.customer_id = ? AND g.deleted_at_ms IS NULL
                 ORDER BY g.created_at_ms ASC",
                vec![shop_id.into(), customer_id.into()],
            ),
        };
        let rows = store.query_all(sql, params).await?.rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_group_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_consents(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<ConsentRecordDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM customer_consents WHERE shop_id = ? AND customer_id = ? ORDER BY recorded_at_ms DESC LIMIT 100",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_consent_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_notes(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
        public_only: bool,
    ) -> Result<Vec<CustomerNoteDto>, EngineError> {
        let mut sql = String::from(
            "SELECT * FROM customer_notes WHERE shop_id = ? AND customer_id = ? AND deleted_at_ms IS NULL",
        );
        if public_only {
            sql.push_str(" AND is_public = 1");
        }
        sql.push_str(" ORDER BY created_at_ms DESC LIMIT 100");
        let rows = store
            .query_all(&sql, vec![shop_id.into(), customer_id.into()])
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_note_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_history(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerHistoryEntryDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM customer_history WHERE shop_id = ? AND customer_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_history_row(r)?);
        }
        Ok(out)
    }

    pub async fn fetch_wishlists(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        customer_id: &CustomerId,
    ) -> Result<Vec<CustomerWishlistItemDto>, EngineError> {
        let rows = store
            .query_all(
                "SELECT * FROM customer_wishlists WHERE shop_id = ? AND customer_id = ? ORDER BY created_at_ms DESC LIMIT 100",
                vec![shop_id.into(), customer_id.into()],
            )
            .await?
            .rows;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(decode_wishlist_row(r)?);
        }
        Ok(out)
    }
}

pub fn append_in_clause<Tag>(
    sql: &mut String,
    col: &str,
    ids: &[storeos_kernel::types::TypedId<Tag>],
    params: &mut Vec<SqlValue>,
) {
    sql.push_str(&format!(" AND {col} IN ("));
    for (idx, id) in ids.iter().enumerate() {
        if idx > 0 {
            sql.push(',');
        }
        sql.push('?');
        params.push(id.as_str().into());
    }
    sql.push(')');
}

pub fn opt_text_sql(v: Option<&str>) -> SqlValue {
    match v {
        Some(s) => SqlValue::Text(s.to_string()),
        None => SqlValue::Null,
    }
}

pub fn opt_i64_sql(v: Option<i64>) -> SqlValue {
    match v {
        Some(n) => SqlValue::Int(n),
        None => SqlValue::Null,
    }
}

pub fn opt_id_sql<Tag>(v: Option<&storeos_kernel::types::TypedId<Tag>>) -> SqlValue {
    match v {
        Some(id) => SqlValue::Text(id.as_str().to_string()),
        None => SqlValue::Null,
    }
}
