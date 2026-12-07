//! Shared StoreOS V2 module infrastructure (`storeos-mod-common`).

pub mod billing_math;
pub mod entity_helpers;
pub mod guards;
pub mod links_registry;
pub mod rows;
pub mod schema;
pub mod svg;
pub mod testing;
#[cfg(test)]
mod tests_billing_math;
pub mod validators;

pub use billing_math::{
    advance_billing_period, compute_dunning_backoff_ms, compute_india_fy_label,
    compute_proration_delta, compute_rbi_pre_debit_at_ms, resolve_initial_billing_cycle,
    AnchorDayPolicy, BillingInterval, ProrationBreakdown, IST_OFFSET_SECS,
};
pub use entity_helpers::{
    actor_label_for_audit, clean_metadata_map, escape_like_query, merge_clean_metadata,
    normalize_optional_clean, normalize_sku, recommend_wcag_ink_for_hex, sanitize_html_fragment,
    table_exists, validate_country_iso2_opt, validate_hex_color_opt, validate_hs_code_opt,
};
pub use storeos_kernel::security::sanitize::sanitize_csv_cell;

pub use guards::{
    guard_owner_or_admin, guard_platform, guard_platform_read, guard_platform_write, guard_read,
    guard_self_serve_billing, guard_write, is_storefront_actor, to_filtered_json,
};
pub use rows::{
    row_bool, row_i64, row_json_map, row_opt_i64, row_opt_str, row_opt_typed_id, row_paise,
    row_str, row_typed_id,
};
pub use schema::{
    apply_module_migrations, apply_versioned_migrations, commit_with_outbox,
    register_core_module_links, MigrationStep, OutboxMutation, MIGRATIONS_META_SQL,
    OUTBOX_INDEX_SQL, OUTBOX_TABLE_SQL, WORKFLOW_EXECUTIONS_INDEX_SQL,
    WORKFLOW_EXECUTIONS_TABLE_SQL,
};
pub use svg::{sanitize_and_namespace_svg, SanitizedSvgResult};
pub use validators::{
    dedup_clean_strings, dedup_typed_ids, escape_xml, format_csv_row, normalize_cdn_url_for_storage,
    normalize_json_media_urls_in_place, normalize_limit_offset, require_non_empty,
    sanitize_b2_object_key, sanitize_route_path, sanitize_safe_image_url, sanitize_slug,
    validate_clean_metadata, validate_email_basic, validate_non_negative_paise,
};
