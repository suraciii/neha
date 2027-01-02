//! Full PostgreSQL baseline schemas.
//!
//! PostgreSQL starts at the current baseline instead of replaying SQLite's
//! historical migrations. Every Space table carries `space_id` as its first
//! column and in every key. Application queries add explicit predicates, and
//! forced row-level security makes a missing or wrong scope fail closed.
//!
//! Submodules own one axis each: baseline and additive DDL (`ddl`), index DDL
//! and search-extension setup (`indexes`), `pg_catalog` probes and schema
//! locks (`catalog`), fresh/expand/converge installation (`upgrades`), and
//! roles, RLS, and cross-Space functions (`security`). This file re-exports
//! their items flat so every existing `postgres::schema::*` path is unchanged.

mod catalog;
mod ddl;
mod indexes;
mod security;
mod upgrades;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;

#[cfg(test)]
mod tests;

pub use catalog::{
    CONCURRENT_INDEX_SESSION_LOCK_KEY, SchemaSessionLock, acquire_init_lock,
    acquire_schema_session_lock, baseline_space_catalog_present, check_version, column_exists,
    existing_tables, release_schema_session_lock, space_tables_present, table_exists,
    table_version,
};

// Preserved crate-internal paths; the schema submodules import these directly.
#[allow(unused_imports)]
pub(super) use catalog::{current_schema_name, existing_table_count};

#[cfg(test)]
pub(super) use ddl::{
    BASELINE_V36_TABLE_NAMES, FRESH_BASELINE_SQL, SPACE_SCHEMA, V37_SCHEMA, V38_SCHEMA, V40_SCHEMA,
    V42_SCHEMA, V44_SCHEMA, V45_SCHEMA, V50_SCHEMA, V51_SCHEMA, V52_SCHEMA, V56_SCHEMA, V58_SCHEMA,
    V59_SCHEMA, V60_SCHEMA, V61_SCHEMA, V63_SCHEMA, V64_SCHEMA, V65_SCHEMA, V66_SCHEMA, V67_SCHEMA,
    V68_SCHEMA, V69_SCHEMA, V70_SCHEMA, V71_SCHEMA, V72_SCHEMA, V73_SCHEMA, V74_SCHEMA, V75_SCHEMA,
    V76_SCHEMA, V77_SCHEMA, V78_SCHEMA, V79_SCHEMA, V80_SCHEMA, V81_SCHEMA, V82_SCHEMA, V83_SCHEMA,
    V84_SCHEMA, V86_SCHEMA, V87_SCHEMA,
};
pub use ddl::{
    BOT_USAGE_COST_TOTALS_BACKFILL_DELETE, BOT_USAGE_COST_TOTALS_BACKFILL_INSERT,
    BOT_USAGE_COST_TOTALS_BACKFILL_LOCKS, BOT_USAGE_TOTALS_BACKFILL_DELETE,
    BOT_USAGE_TOTALS_BACKFILL_INSERT, BOT_USAGE_TOTALS_BACKFILL_LOCKS,
    OLDEST_MIGRATABLE_SPACE_VERSION, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES,
    SPACE_TABLES,
};

#[cfg(any(test, feature = "test-support"))]
pub use indexes::clean_space_indexes_valid_excluding;
#[cfg(test)]
pub(super) use indexes::{
    CLEAN_TABLE_BTREE_INDEXES, V46_FILE_SCOPES_NAME_TRGM_INDEX, V46_FILES_NAME_TRGM_INDEX,
    V46_MESSAGES_TEXT_TRGM_INDEX,
};
pub use indexes::{
    clean_space_indexes_valid, ensure_concurrent_space_indexes,
    ensure_concurrent_space_indexes_locked,
};

pub use security::{
    CHANNEL_POLL_CANDIDATES_FUNCTION, CROSS_SPACE_SCAN_FUNCTIONS, CROSS_SPACE_SCAN_TABLES,
    DUE_WAKEUPS_FUNCTION, EVENT_DELETE_GUARD_SIGNATURES, MIGRATE_READER_ROLE,
    MIGRATE_READER_TABLES, OWNER_CROSS_SPACE_SCAN_POLICY, PENDING_WORKER_CLEANUPS_FUNCTION,
    configured_gateway_role_if_exists, configured_runtime_role, cross_space_function_available,
    enable_space_security, ensure_cross_space_scan, ensure_event_delete_guard,
    ensure_migrate_reader, event_guard_finalized, finalize_event_delete_guard,
    finalize_event_delete_guard_for, grant_runtime_role, grant_runtime_role_for,
    is_cross_space_fallback_error, preserve_finalized_event_delete_guard,
    preserve_finalized_event_delete_guard_for, quote_pg_identifier, validate_runtime_role,
};
#[cfg(test)]
pub(super) use security::{
    gateway_role_converged, grant_gateway_role_for, matches_owner_cross_space_scan_expr,
    matches_space_isolation_expr, valid_role,
};

pub use upgrades::{
    converge_space_tables_in_tx, current_space_schema_converged_in_tx, ensure_cluster_schema,
    expand_space_in_tx, expand_space_in_tx_for, finalize_fresh_space_in_tx,
    finalize_fresh_space_in_tx_for, initialize, install_fresh_space_tables_in_tx, schema_is_empty,
    upgrade_space_tables_in_tx, v63_schema_present, v64_schema_present, v65_schema_present,
    v66_schema_present, v67_schema_present, v68_schema_present, v69_schema_present,
    v70_schema_present, v71_schema_present, v72_schema_present, v73_schema_present,
    v74_schema_present, v75_schema_present, v76_schema_present, v77_schema_present,
    v78_schema_present, v79_schema_present, v80_schema_present, v81_schema_present,
    v82_schema_present, v83_schema_present, v84_schema_present, v86_schema_present,
    v87_schema_present, verify_existing_space_objects_in_tx, verify_space_baseline_objects_in_tx,
};

// `postgres/mod.rs` reaches `initialize_connection` through this preserved
// crate-internal path from its test-support pool builders.
#[allow(unused_imports)]
pub(super) use upgrades::initialize_connection;

// Preserved crate-internal paths for the per-version schema gates and the
// convergence entry point used by the fresh-baseline convergence test.
#[allow(unused_imports)]
pub(super) use upgrades::{
    ensure_v62_schema, ensure_v63_schema, ensure_v64_schema, ensure_v65_schema, ensure_v66_schema,
    ensure_v68_schema, ensure_v69_schema, ensure_v70_schema, ensure_v71_schema, ensure_v72_schema,
    ensure_v73_schema, ensure_v74_schema, ensure_v75_schema, ensure_v76_schema, ensure_v77_schema,
    ensure_v78_schema, ensure_v79_schema, ensure_v80_schema, ensure_v81_schema, ensure_v82_schema,
    ensure_v83_schema, ensure_v84_schema, ensure_v86_schema, ensure_v87_schema,
    initialize_convergence,
};

// The schema tests build `SchemaError::Database` through `super::SchemaError`.
#[cfg(test)]
use crate::schema::SchemaError;
