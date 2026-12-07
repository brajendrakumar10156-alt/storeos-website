//! Bounded pagination (`PageSize`, `FindParams`, `CursorPage`) and `PaginatedResponse`.
//!
//! Enforces Cloudflare Worker 128 MB RAM & D1 row-scan budgets (`1..=100`, offset `<= 100_000`)
//! while validating SQL sort columns against injection.

use super::{EngineError, UlidId};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PAGE_SIZE: u16 = 20;
pub const MAX_PAGE_SIZE: u16 = 100;
pub const MAX_OFFSET: u64 = 100_000;
pub const MAX_FIELD_SELECTIONS: usize = 32;

/// Bounded per-page limit (`1..=100`) guarding D1 & Worker memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u16")]
pub struct PageSize(u16);

impl PageSize {
    pub const DEFAULT: Self = Self(DEFAULT_PAGE_SIZE);
    pub const MAX: Self = Self(MAX_PAGE_SIZE);

    pub fn try_new(raw: u32) -> Result<Self, EngineError> {
        if raw == 0 || raw > u32::from(MAX_PAGE_SIZE) {
            return Err(EngineError::Validation {
                code: "INVALID_PAGE_SIZE",
                message: format!("Pagination limit must be in 1..={MAX_PAGE_SIZE}, got {raw}"),
            });
        }
        #[allow(clippy::cast_possible_truncation)]
        Ok(Self(raw as u16))
    }

    pub fn get(self) -> u16 {
        self.0
    }

    pub fn as_usize(self) -> usize {
        usize::from(self.0)
    }
}

impl Default for PageSize {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl TryFrom<u32> for PageSize {
    type Error = EngineError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::try_new(value)
    }
}

impl From<PageSize> for u16 {
    fn from(value: PageSize) -> Self {
        value.0
    }
}

/// Safe parsed sort directive (`order=-created_at` syntax).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    Asc(String),
    Desc(String),
}

impl SortOrder {
    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let trimmed = raw.trim();
        let (is_desc, col) = match trimmed.strip_prefix('-') {
            Some(rest) => (true, rest.trim()),
            None => (false, trimmed),
        };
        if !is_safe_identifier(col, false) {
            return Err(EngineError::Validation {
                code: "INVALID_SORT_FIELD",
                message: "Sort field must be an ASCII snake_case identifier".to_string(),
            });
        }
        Ok(if is_desc {
            Self::Desc(col.to_string())
        } else {
            Self::Asc(col.to_string())
        })
    }

    pub fn column(&self) -> &str {
        match self {
            Self::Asc(c) | Self::Desc(c) => c,
        }
    }

    pub fn is_desc(&self) -> bool {
        matches!(self, Self::Desc(_))
    }
}

/// Offset/field query parameters with strict D1 bounds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindParams {
    pub limit: PageSize,
    pub offset: u64,
    pub order: Option<SortOrder>,
    pub fields: Vec<String>,
    pub with_deleted: bool,
}

impl FindParams {
    pub fn try_new(
        limit: Option<u32>,
        offset: Option<u64>,
        order: Option<&str>,
        fields_csv: Option<&str>,
        with_deleted: bool,
    ) -> Result<Self, EngineError> {
        let page_limit = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        let page_offset = offset.unwrap_or(0);
        if page_offset > MAX_OFFSET {
            return Err(EngineError::Validation {
                code: "OFFSET_TOO_LARGE",
                message: format!("Offset cannot exceed {MAX_OFFSET}; use cursor pagination"),
            });
        }
        let parsed_order = order
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(SortOrder::parse)
            .transpose()?;

        let mut fields = Vec::new();
        if let Some(csv) = fields_csv {
            for part in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if !is_safe_identifier(part, true) {
                    return Err(EngineError::Validation {
                        code: "INVALID_FIELD_SELECTOR",
                        message: "Field selector contains disallowed characters".to_string(),
                    });
                }
                if fields.len() >= MAX_FIELD_SELECTIONS {
                    return Err(EngineError::Validation {
                        code: "TOO_MANY_FIELDS",
                        message: format!("At most {MAX_FIELD_SELECTIONS} field selectors allowed"),
                    });
                }
                fields.push(part.to_string());
            }
        }

        Ok(Self {
            limit: page_limit,
            offset: page_offset,
            order: parsed_order,
            fields,
            with_deleted,
        })
    }
}

/// Fast D1 keyset pagination avoiding deep SQL `OFFSET` full scans.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorPage {
    pub limit: PageSize,
    pub after: Option<UlidId>,
    pub before: Option<UlidId>,
}

impl CursorPage {
    pub fn try_new(
        limit: Option<u32>,
        after: Option<UlidId>,
        before: Option<UlidId>,
    ) -> Result<Self, EngineError> {
        if after.is_some() && before.is_some() {
            return Err(EngineError::Validation {
                code: "AMBIGUOUS_CURSOR",
                message: "Cannot specify both 'after' and 'before' cursors".to_string(),
            });
        }
        let page_limit = match limit {
            Some(v) => PageSize::try_new(v)?,
            None => PageSize::DEFAULT,
        };
        Ok(Self {
            limit: page_limit,
            after,
            before,
        })
    }
}

/// Paginated response envelope plus optional D1 keyset cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaginatedResponse<T> {
    pub items: Vec<T>,
    pub count: u64,
    pub offset: u64,
    pub limit: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<UlidId>,
}

impl<T> PaginatedResponse<T> {
    pub fn from_offset(items: Vec<T>, count: u64, params: &FindParams) -> Self {
        Self {
            items,
            count,
            offset: params.offset,
            limit: params.limit.get(),
            next_cursor: None,
        }
    }

    pub fn from_cursor(
        items: Vec<T>,
        count: u64,
        limit: PageSize,
        next_cursor: Option<UlidId>,
    ) -> Self {
        Self {
            items,
            count,
            offset: 0,
            limit: limit.get(),
            next_cursor,
        }
    }
}

fn is_safe_identifier(raw: &str, allow_dot: bool) -> bool {
    if raw.is_empty() || raw.len() > 64 || raw.starts_with('.') || raw.ends_with('.') || raw.contains("..") {
        return false;
    }
    raw.bytes().all(|b| {
        b.is_ascii_alphanumeric() || b == b'_' || (allow_dot && b == b'.')
    })
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn page_size_and_sort_guard_rejects_oom_and_sql_injection() {
        assert!(PageSize::try_new(20).is_ok());
        assert!(matches!(
            PageSize::try_new(500),
            Err(EngineError::Validation { code: "INVALID_PAGE_SIZE", .. })
        ));
        assert!(matches!(
            SortOrder::parse("created_at; DROP TABLE orders"),
            Err(EngineError::Validation { code: "INVALID_SORT_FIELD", .. })
        ));

        let valid = FindParams::try_new(
            Some(50),
            Some(20),
            Some("-created_at"),
            Some("id,total,items.title"),
            false,
        )
        .expect("valid find params");
        assert_eq!(valid.limit.get(), 50);
        assert_eq!(
            valid.order,
            Some(SortOrder::Desc("created_at".to_string()))
        );
        assert_eq!(valid.fields.len(), 3);
    }

    #[test]
    fn cursor_page_rejects_ambiguous_bounds() {
        let a = UlidId::new();
        let b = UlidId::new();
        assert!(matches!(
            CursorPage::try_new(Some(10), Some(a), Some(b)),
            Err(EngineError::Validation { code: "AMBIGUOUS_CURSOR", .. })
        ));
    }
}
