//! Strict D1 row decoders & queries for `users`, `shop_memberships`, and `user_invites`.

use crate::models::{ShopMemberViewDto, ShopMembershipDto, UserDto, UserInviteDto};
use crate::validators::validate_ist_shift_hours;
use serde_json::{Map, Value};
use storeos_kernel::db::{SqlStore, SqlValue};
use storeos_kernel::types::{EngineError, ShopId, ShopMembershipId, UserId, UserInviteId};
use storeos_mod_common::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_str,
    row_typed_id,
};
use storeos_rbac::StaffRolePreset;

pub struct UserRepository;

impl UserRepository {
    pub async fn find_user_by_id(
        store: &dyn SqlStore,
        user_id: &UserId,
    ) -> Result<Option<UserDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms
                 FROM users WHERE id = ? AND deleted_at_ms IS NULL",
                vec![user_id.into()],
            )
            .await?;
        row.as_ref().map(|r| decode_user_row(r, "")).transpose()
    }

    pub async fn find_user_by_email(
        store: &dyn SqlStore,
        email: &str,
    ) -> Result<Option<UserDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms
                 FROM users WHERE email = ? AND deleted_at_ms IS NULL",
                vec![email.into()],
            )
            .await?;
        row.as_ref().map(|r| decode_user_row(r, "")).transpose()
    }

    pub async fn list_users(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        with_deleted: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<UserDto>, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND u.deleted_at_ms IS NULL"
        };
        let (sql, params) = match scope_shop_id {
            Some(sid) => (
                format!(
                    "SELECT DISTINCT u.id, u.email, u.first_name, u.last_name, u.avatar_url, u.metadata_json, u.version, u.created_at_ms, u.updated_at_ms
                     FROM users u
                     INNER JOIN shop_memberships m ON m.user_id = u.id AND m.shop_id = ? AND m.deleted_at_ms IS NULL
                     WHERE 1=1{deleted_clause}
                     ORDER BY u.created_at_ms DESC LIMIT ? OFFSET ?"
                ),
                vec![sid.into(), limit.into(), offset.into()],
            ),
            None => {
                let where_sql = if with_deleted {
                    ""
                } else {
                    "WHERE deleted_at_ms IS NULL "
                };
                (
                    format!(
                        "SELECT id, email, first_name, last_name, avatar_url, metadata_json, version, created_at_ms, updated_at_ms
                         FROM users {where_sql}ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
                    ),
                    vec![limit.into(), offset.into()],
                )
            }
        };
        let res = store.query_all(&sql, params).await?;
        res.rows.iter().map(|r| decode_user_row(r, "")).collect()
    }

    pub async fn count_user_owned_shops(
        store: &dyn SqlStore,
        user_id: &UserId,
    ) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM shop_memberships WHERE user_id = ? AND is_owner = 1 AND is_active = 1 AND deleted_at_ms IS NULL",
                vec![user_id.into()],
            )
            .await?;
        match row {
            Some(r) => row_i64(&r, "cnt"),
            None => Ok(0),
        }
    }

    pub async fn find_membership_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        membership_id: &ShopMembershipId,
    ) -> Result<Option<ShopMembershipDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, allowed_shift_start_ist, allowed_shift_end_ist, version, created_at_ms, updated_at_ms
                 FROM shop_memberships WHERE shop_id = ? AND id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), membership_id.into()],
            )
            .await?;
        row.as_ref().map(decode_membership_row).transpose()
    }

    pub async fn find_membership_by_shop_user(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        user_id: &UserId,
    ) -> Result<Option<ShopMembershipDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, user_id, role_id, role_preset, custom_permissions_json, is_owner, is_active, token_version, allowed_shift_start_ist, allowed_shift_end_ist, version, created_at_ms, updated_at_ms
                 FROM shop_memberships WHERE shop_id = ? AND user_id = ? AND deleted_at_ms IS NULL",
                vec![shop_id.into(), user_id.into()],
            )
            .await?;
        row.as_ref().map(decode_membership_row).transpose()
    }

    pub async fn list_shop_members(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        include_inactive: bool,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<ShopMemberViewDto>, EngineError> {
        let active_filter = if include_inactive {
            ""
        } else {
            " AND m.is_active = 1"
        };
        let sql = format!(
            "SELECT m.id, m.shop_id, m.user_id, m.role_id, m.role_preset, m.custom_permissions_json, m.is_owner, m.is_active, m.token_version, m.allowed_shift_start_ist, m.allowed_shift_end_ist, m.version, m.created_at_ms, m.updated_at_ms,
                    u.id AS u_id, u.email AS u_email, u.first_name AS u_first_name, u.last_name AS u_last_name, u.avatar_url AS u_avatar_url, u.metadata_json AS u_metadata_json, u.version AS u_version, u.created_at_ms AS u_created_at_ms, u.updated_at_ms AS u_updated_at_ms
             FROM shop_memberships m
             INNER JOIN users u ON u.id = m.user_id AND u.deleted_at_ms IS NULL
             WHERE m.shop_id = ? AND m.deleted_at_ms IS NULL{active_filter}
             ORDER BY m.is_owner DESC, m.created_at_ms DESC LIMIT ? OFFSET ?"
        );
        let res = store
            .query_all(&sql, vec![shop_id.into(), limit.into(), offset.into()])
            .await?;
        let mut out = Vec::with_capacity(res.rows.len());
        for row in &res.rows {
            out.push(ShopMemberViewDto {
                membership: decode_membership_row(row)?,
                user: decode_user_row(row, "u_")?,
            });
        }
        Ok(out)
    }

    pub async fn count_shop_owners(store: &dyn SqlStore, shop_id: &ShopId) -> Result<i64, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT COUNT(*) AS cnt FROM shop_memberships WHERE shop_id = ? AND is_owner = 1 AND is_active = 1 AND deleted_at_ms IS NULL",
                vec![shop_id.into()],
            )
            .await?;
        match row {
            Some(r) => row_i64(&r, "cnt"),
            None => Ok(0),
        }
    }

    pub async fn find_pending_invite_by_id(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        invite_id: &UserInviteId,
    ) -> Result<Option<UserInviteDto>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, email, role_id, role_preset, permissions_json, invited_by, accepted_at_ms, expires_at_ms, metadata_json, created_at_ms
                 FROM user_invites WHERE shop_id = ? AND id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL",
                vec![shop_id.into(), invite_id.into()],
            )
            .await?;
        row.as_ref().map(decode_invite_row).transpose()
    }

    pub async fn find_invite_by_hash(
        store: &dyn SqlStore,
        token_hash: &str,
    ) -> Result<Option<(UserInviteDto, String, Option<i64>)>, EngineError> {
        let row = store
            .query_one_opt(
                "SELECT id, shop_id, email, role_id, role_preset, permissions_json, token_hash, invited_by, accepted_at_ms, revoked_at_ms, expires_at_ms, metadata_json, created_at_ms
                 FROM user_invites WHERE token_hash = ? AND deleted_at_ms IS NULL LIMIT 1",
                vec![token_hash.into()],
            )
            .await?;
        match row {
            Some(ref r) => Ok(Some((
                decode_invite_row(r)?,
                row_str(r, "token_hash")?,
                row_opt_i64(r, "revoked_at_ms"),
            ))),
            None => Ok(None),
        }
    }

    pub async fn list_pending_invites(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<UserInviteDto>, EngineError> {
        let res = store
            .query_all(
                "SELECT id, shop_id, email, role_id, role_preset, permissions_json, invited_by, accepted_at_ms, expires_at_ms, metadata_json, created_at_ms
                 FROM user_invites WHERE shop_id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL
                 ORDER BY created_at_ms DESC LIMIT ? OFFSET ?",
                vec![shop_id.into(), limit.into(), offset.into()],
            )
            .await?;
        res.rows.iter().map(decode_invite_row).collect()
    }

    pub async fn count_users(
        store: &dyn SqlStore,
        scope_shop_id: Option<&ShopId>,
        with_deleted: bool,
    ) -> Result<u64, EngineError> {
        let deleted_clause = if with_deleted {
            ""
        } else {
            " AND u.deleted_at_ms IS NULL"
        };
        let (sql, params) = match scope_shop_id {
            Some(sid) => (
                format!(
                    "SELECT COUNT(DISTINCT u.id) AS cnt FROM users u
                     INNER JOIN shop_memberships m ON m.user_id = u.id AND m.shop_id = ? AND m.deleted_at_ms IS NULL
                     WHERE 1=1{deleted_clause}"
                ),
                vec![sid.into()],
            ),
            None => {
                let where_sql = if with_deleted {
                    ""
                } else {
                    "WHERE deleted_at_ms IS NULL"
                };
                (format!("SELECT COUNT(*) AS cnt FROM users {where_sql}"), vec![])
            }
        };
        count_from_opt_row(store.query_one_opt(&sql, params).await?)
    }

    pub async fn count_shop_members(
        store: &dyn SqlStore,
        shop_id: &ShopId,
        include_inactive: bool,
    ) -> Result<u64, EngineError> {
        let active_filter = if include_inactive {
            ""
        } else {
            " AND m.is_active = 1"
        };
        let sql = format!(
            "SELECT COUNT(*) AS cnt FROM shop_memberships m
             INNER JOIN users u ON u.id = m.user_id AND u.deleted_at_ms IS NULL
             WHERE m.shop_id = ? AND m.deleted_at_ms IS NULL{active_filter}"
        );
        count_from_opt_row(store.query_one_opt(&sql, vec![shop_id.into()]).await?)
    }

    pub async fn count_pending_invites(
        store: &dyn SqlStore,
        shop_id: &ShopId,
    ) -> Result<u64, EngineError> {
        count_from_opt_row(
            store
                .query_one_opt(
                    "SELECT COUNT(*) AS cnt FROM user_invites WHERE shop_id = ? AND accepted_at_ms IS NULL AND revoked_at_ms IS NULL AND deleted_at_ms IS NULL",
                    vec![shop_id.into()],
                )
                .await?,
        )
    }
}

fn count_from_opt_row(row: Option<Map<String, Value>>) -> Result<u64, EngineError> {
    match row {
        Some(r) => u64::try_from(row_i64(&r, "cnt")?).map_err(|_| EngineError::MathOverflow),
        None => Ok(0),
    }
}

pub(crate) fn decode_user_row(row: &Map<String, Value>, p: &str) -> Result<UserDto, EngineError> {
    let k = |name: &str| format!("{p}{name}");
    Ok(UserDto {
        id: row_typed_id(row, &k("id"))?,
        email: row_str(row, &k("email"))?,
        first_name: row_opt_str(row, &k("first_name")),
        last_name: row_opt_str(row, &k("last_name")),
        avatar_url: row_opt_str(row, &k("avatar_url")),
        metadata: row_json_map(row, &k("metadata_json"))?,
        version: row_i64(row, &k("version"))?,
        created_at_ms: row_i64(row, &k("created_at_ms"))?,
        updated_at_ms: row_i64(row, &k("updated_at_ms"))?,
    })
}

pub(crate) fn decode_membership_row(row: &Map<String, Value>) -> Result<ShopMembershipDto, EngineError> {
    let perms = decode_perms_array(&row_str(row, "custom_permissions_json")?, "custom_permissions_json")?;
    let start = decode_opt_hour(row_opt_i64(row, "allowed_shift_start_ist"), "allowed_shift_start_ist")?;
    let end = decode_opt_hour(row_opt_i64(row, "allowed_shift_end_ist"), "allowed_shift_end_ist")?;
    validate_ist_shift_hours(start, end)?;

    Ok(ShopMembershipDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        user_id: row_typed_id(row, "user_id")?,
        role_id: row_opt_typed_id::<_>(row, "role_id")?,
        role_preset: StaffRolePreset::parse(&row_str(row, "role_preset")?)?,
        permissions: perms,
        is_owner: row_bool(row, "is_owner")?,
        is_active: row_bool(row, "is_active")?,
        token_version: row_i64(row, "token_version")?,
        allowed_shift_start_ist: start,
        allowed_shift_end_ist: end,
        version: row_i64(row, "version")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
        updated_at_ms: row_i64(row, "updated_at_ms")?,
    })
}

pub(crate) fn decode_invite_row(row: &Map<String, Value>) -> Result<UserInviteDto, EngineError> {
    let perms = decode_perms_array(&row_str(row, "permissions_json")?, "permissions_json")?;
    Ok(UserInviteDto {
        id: row_typed_id(row, "id")?,
        shop_id: row_typed_id(row, "shop_id")?,
        email: row_str(row, "email")?,
        role_id: row_opt_typed_id::<_>(row, "role_id")?,
        role_preset: StaffRolePreset::parse(&row_str(row, "role_preset")?)?,
        permissions: perms,
        invited_by: row_str(row, "invited_by")?,
        accepted_at_ms: row_opt_i64(row, "accepted_at_ms"),
        expires_at_ms: row_i64(row, "expires_at_ms")?,
        metadata: row_json_map(row, "metadata_json")?,
        created_at_ms: row_i64(row, "created_at_ms")?,
    })
}

fn decode_perms_array(raw: &str, col: &str) -> Result<Vec<String>, EngineError> {
    serde_json::from_str::<Vec<String>>(raw)
        .map_err(|e| EngineError::Permanent(format!("Corrupted JSON array in '{col}': {e}")))
}

fn decode_opt_hour(raw: Option<i64>, col: &str) -> Result<Option<u8>, EngineError> {
    match raw {
        None => Ok(None),
        Some(v) => {
            let hour = u8::try_from(v)
                .map_err(|_| EngineError::Permanent(format!("Out-of-range hour in '{col}': {v}")))?;
            Ok(Some(hour))
        }
    }
}

pub(crate) fn opt_text(val: &Option<String>) -> SqlValue {
    match val {
        Some(s) => SqlValue::Text(s.clone()),
        None => SqlValue::Null,
    }
}

pub(crate) fn opt_hour(val: Option<u8>) -> SqlValue {
    match val {
        Some(h) => SqlValue::Int(i64::from(h)),
        None => SqlValue::Null,
    }
}

pub(crate) fn opt_role_id(val: &Option<storeos_kernel::types::RoleId>) -> SqlValue {
    match val {
        Some(id) => id.into(),
        None => SqlValue::Null,
    }
}
