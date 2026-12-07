//! Shared internal service & `FindConfig` typed contracts in Rust:
//! phantom `TypedId<Tag>`, optimistic concurrency `version`, soft-delete cascades, and typed filters.

use crate::links::CascadeTarget;
use crate::types::{EngineError, PageSize, ShopId, SortOrder, TypedId, MAX_OFFSET};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Standard entity metadata carried across all isolated V2 module tables.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(bound(serialize = "TypedId<Tag>: Serialize", deserialize = "TypedId<Tag>: Deserialize<'de>"))]
pub struct EntityMeta<Tag> {
    pub id: TypedId<Tag>,
    pub shop_id: ShopId,
    pub version: i64,
    pub is_hidden: bool,
    pub metadata: Map<String, Value>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted_at_ms: Option<i64>,
}

impl<Tag> EntityMeta<Tag> {
    pub fn new(shop_id: ShopId, now_ms: i64) -> Self {
        Self {
            id: TypedId::new(),
            shop_id,
            version: 1,
            is_hidden: false,
            metadata: Map::new(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            deleted_at_ms: None,
        }
    }

    pub const fn is_soft_deleted(&self) -> bool {
        self.deleted_at_ms.is_some()
    }
}

/// Static descriptor for every isolated domain module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModuleDescriptor {
    pub key: &'static str,
    pub table_prefix: &'static str,
    pub is_queryable: bool,
}

/// Query configuration (`FindConfig`) with Rust compile-time safety & D1 caps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindConfig {
    pub select: Vec<String>,
    pub relations: Vec<String>,
    pub take: PageSize,
    pub skip: u64,
    pub order: Option<SortOrder>,
    pub with_deleted: bool,
    pub include_hidden: bool,
}

impl FindConfig {
    pub fn try_new(
        take: Option<u32>,
        skip: Option<u64>,
        order: Option<&str>,
        with_deleted: bool,
    ) -> Result<Self, EngineError> {
        let page_size = match take {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let offset = skip.unwrap_or(0);
        if offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Skip/offset cannot exceed {MAX_OFFSET}"),
            });
        }
        let parsed_order = order
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SortOrder::parse)
            .transpose()?;

        Ok(Self {
            select: Vec::new(),
            relations: Vec::new(),
            take: page_size,
            skip: offset,
            order: parsed_order,
            with_deleted,
            include_hidden: false,
        })
    }
}

/// Return tuple for `soft_delete` / `restore` (`[entities, cascade_targets]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoftDeleteOutcome<E> {
    pub entities: Vec<E>,
    pub cascaded: Vec<CascadeTarget>,
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::types::ids::ProductTag;

    #[test]
    fn entity_meta_and_find_config_enforce_typed_ids_and_d1_bounds() {
        let shop = ShopId::new();
        let meta: EntityMeta<ProductTag> = EntityMeta::new(shop, 1_733_000_000_000);
        assert_eq!(meta.version, 1);
        assert!(!meta.is_soft_deleted());

        let cfg = FindConfig::try_new(Some(25), Some(50), Some("-created_at"), false)
            .expect("valid find config");
        assert_eq!(cfg.take.get(), 25);
        assert_eq!(cfg.skip, 50);

        assert!(matches!(
            FindConfig::try_new(Some(999), None, None, false),
            Err(EngineError::Validation { code: "INVALID_PAGE_SIZE", .. })
        ));
    }
}
