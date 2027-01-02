//! SQLite/PostgreSQL schema parity and PostgreSQL rollout contract tests.

use super::test_support::*;
use std::collections::BTreeMap;

use super::{
    BASELINE_V36_TABLE_NAMES, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_SPACE_TABLES, SPACE_SCHEMA,
    SPACE_TABLES, V37_SCHEMA, V38_SCHEMA, V40_SCHEMA, V42_SCHEMA, V44_SCHEMA, V45_SCHEMA,
    V46_FILE_SCOPES_NAME_TRGM_INDEX, V46_FILES_NAME_TRGM_INDEX, V46_MESSAGES_TEXT_TRGM_INDEX,
    V50_SCHEMA, V51_SCHEMA, V52_SCHEMA, V56_SCHEMA, V58_SCHEMA, V59_SCHEMA, V60_SCHEMA, V61_SCHEMA,
    V63_SCHEMA, V64_SCHEMA, V65_SCHEMA, V66_SCHEMA, V67_SCHEMA, V68_SCHEMA, V69_SCHEMA, V70_SCHEMA,
    V71_SCHEMA, V72_SCHEMA, V73_SCHEMA, V74_SCHEMA, V75_SCHEMA, V76_SCHEMA, V77_SCHEMA, V78_SCHEMA,
    V79_SCHEMA, V80_SCHEMA, V81_SCHEMA, V82_SCHEMA, V83_SCHEMA, V84_SCHEMA, V86_SCHEMA, V87_SCHEMA,
};

type RlsSnapshotRow = (String, String, String, bool, bool, String, String, String);
type ChannelCandidateRow = (
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<i64>,
    i64,
);
use crate::schema::{
    V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V42_TABLES, V44_TABLES, V45_TABLES,
    V50_TABLES, V51_TABLES, V52_TABLES, V56_TABLES, V58_TABLES, V59_TABLES, V60_TABLES, V61_TABLES,
    V63_TABLES, V64_TABLES, V65_TABLES, V69_TABLES, V70_TABLES, V74_TABLES, V76_TABLES, V77_TABLES,
    V83_TABLES,
};

async fn assert_search_indexes(connection: &mut sqlx::postgres::PgConnection) {
    let event_indexes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_indexes \
         WHERE schemaname = current_schema() AND indexname = 'events_kind_seq'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(event_indexes, 1);
    let carrier: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
         WHERE schemaname = current_schema() \
           AND indexname = 'messages_chat_file_seq'",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(
        carrier.to_ascii_uppercase().contains("FILE_ID IS NOT NULL"),
        "{carrier}"
    );
}

/// One isolated schema verifies fresh-baseline RLS/retirement invariants
/// and confirms that an unexpanded oldest-supported baseline refuses
/// startup until `expand_space_in_tx` installs the missing schema 65
/// objects and schema 66 columns and the concurrent phase installs the
/// schema 67 indexes.
#[tokio::test]
async fn postgres_version_contracts_guard_expand_and_preserve_legacy_baselines() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();

    assert_v51_core_tables_rls_and_cursor_retirement(&admin).await;
    assert_missing_expanded_objects_require_expand(&runtime, &admin).await;
    assert_v66_probe_refuses_gaps(&admin).await;
    assert_v69_probe_refuses_gaps(&admin).await;
    assert_v70_probe_refuses_gaps(&admin).await;
    assert_v71_probe_refuses_gaps(&admin).await;
    assert_v76_probe_refuses_gaps(&admin).await;
    assert_v77_probe_refuses_gaps(&admin).await;
    assert_v78_probe_refuses_gaps(&admin).await;
    assert_v79_probe_refuses_gaps(&admin).await;
    assert_v80_probe_refuses_gaps(&admin).await;
    assert_v82_probe_refuses_gaps(&admin).await;
    assert_v83_probe_refuses_gaps(&admin).await;
    assert_v84_probe_refuses_gaps(&admin).await;
    assert_v86_probe_refuses_gaps(&admin).await;
    assert_v87_probe_refuses_gaps(&admin).await;
    assert_v65_probe_refuses_gaps(&admin).await;
    assert_baseline_catalog_probe_refuses_gaps(&runtime, &admin).await;

    runtime.close().await;
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[test]
fn every_space_table_is_selected_for_security_and_starts_with_space_id() {
    assert!(SPACE_TABLES.contains(&"space_leases"));
    assert!(SPACE_TABLES.contains(&"space_worker_cleanups"));
    assert!(SPACE_TABLES.contains(&"space_next_wakeups"));
    assert!(!SPACE_TABLES.contains(&"cluster_nodes"));
    for retired in RETIRED_SPACE_TABLES {
        assert!(
            !SPACE_TABLES.contains(&retired),
            "retired table {retired} must not be in SPACE_TABLES"
        );
        let create = format!("CREATE TABLE IF NOT EXISTS {retired} (");
        assert!(
            SPACE_SCHEMA
                .iter()
                .all(|statement| !statement.starts_with(&create)),
            "fresh SPACE_SCHEMA must not create retired table {retired}"
        );
    }
    let v37_start = BASELINE_V36_TABLE_NAMES.len();
    let v38_start = v37_start + V37_TABLES.len();
    let v38_proj_start = v38_start + V38_TABLES.len();
    assert_eq!(&SPACE_TABLES[v37_start..v38_start], V37_TABLES);
    assert_eq!(&SPACE_TABLES[v38_start..v38_proj_start], V38_TABLES);
    let v40_start = v38_proj_start + V38_PROJECTION_TABLES.len();
    assert_eq!(
        &SPACE_TABLES[v38_proj_start..v40_start],
        V38_PROJECTION_TABLES
    );
    assert_eq!(
        &SPACE_TABLES[v40_start..v40_start + V40_TABLES.len()],
        V40_TABLES
    );
    let v42_start = v40_start + V40_TABLES.len();
    assert_eq!(
        &SPACE_TABLES[v42_start..v42_start + V42_TABLES.len()],
        V42_TABLES
    );
    let v44_start = v42_start + V42_TABLES.len();
    let v45_start = v44_start + V44_TABLES.len();
    let v50_start = v45_start + V45_TABLES.len();
    let v51_start = v50_start + V50_TABLES.len();
    let v52_start = v51_start + V51_TABLES.len();
    let v56_start = v52_start + V52_TABLES.len();
    let v58_start = v56_start + V56_TABLES.len();
    let v59_start = v58_start + V58_TABLES.len();
    let v60_start = v59_start + V59_TABLES.len();
    let v61_start = v60_start + V60_TABLES.len();
    let v63_start = v61_start + V61_TABLES.len();
    let v64_start = v63_start + V63_TABLES.len();
    let v65_start = v64_start + V64_TABLES.len();
    let v69_start = v65_start + V65_TABLES.len();
    let v70_start = v69_start + V69_TABLES.len();
    let v74_start = v70_start + V70_TABLES.len();
    let v76_start = v74_start + V74_TABLES.len();
    assert_eq!(&SPACE_TABLES[v44_start..v45_start], V44_TABLES);
    assert_eq!(&SPACE_TABLES[v45_start..v50_start], V45_TABLES);
    assert_eq!(&SPACE_TABLES[v50_start..v51_start], V50_TABLES);
    assert_eq!(&SPACE_TABLES[v51_start..v52_start], V51_TABLES);
    assert_eq!(&SPACE_TABLES[v52_start..v56_start], V52_TABLES);
    assert_eq!(&SPACE_TABLES[v56_start..v58_start], V56_TABLES);
    assert_eq!(&SPACE_TABLES[v58_start..v59_start], V58_TABLES);
    assert_eq!(&SPACE_TABLES[v59_start..v60_start], V59_TABLES);
    assert_eq!(&SPACE_TABLES[v60_start..v61_start], V60_TABLES);
    assert_eq!(&SPACE_TABLES[v61_start..v63_start], V61_TABLES);
    assert_eq!(&SPACE_TABLES[v63_start..v64_start], V63_TABLES);
    assert_eq!(&SPACE_TABLES[v64_start..v65_start], V64_TABLES);
    assert_eq!(&SPACE_TABLES[v65_start..v69_start], V65_TABLES);
    assert_eq!(&SPACE_TABLES[v69_start..v70_start], V69_TABLES);
    assert_eq!(&SPACE_TABLES[v70_start..v74_start], V70_TABLES);
    assert_eq!(&SPACE_TABLES[v74_start..v76_start], V74_TABLES);
    let v77_start = v76_start + V76_TABLES.len();
    let v83_start = v77_start + V77_TABLES.len();
    assert_eq!(&SPACE_TABLES[v76_start..v77_start], V76_TABLES);
    assert_eq!(&SPACE_TABLES[v77_start..v83_start], V77_TABLES);
    assert_eq!(&SPACE_TABLES[v83_start..SPACE_TABLES.len() - 1], V83_TABLES);
    assert!(
        SPACE_SCHEMA
            .iter()
            .all(|statement| !statement.contains("neha_assign_space_id"))
    );
    for table in SPACE_TABLES {
        let statement = SPACE_SCHEMA
            .iter()
            .chain(V37_SCHEMA)
            .chain(V38_SCHEMA)
            .chain(V40_SCHEMA)
            .chain(V42_SCHEMA)
            .chain(V44_SCHEMA)
            .chain(V45_SCHEMA)
            .chain(V50_SCHEMA)
            .chain(V51_SCHEMA)
            .chain(V52_SCHEMA)
            .chain(V56_SCHEMA)
            .chain(V58_SCHEMA)
            .chain(V59_SCHEMA)
            .chain(V60_SCHEMA)
            .chain(V61_SCHEMA)
            .chain(V63_SCHEMA)
            .chain(V64_SCHEMA)
            .chain(V65_SCHEMA)
            .chain(V66_SCHEMA)
            .chain(V67_SCHEMA)
            .chain(V68_SCHEMA)
            .chain(V69_SCHEMA)
            .chain(V70_SCHEMA)
            .chain(V71_SCHEMA)
            .chain(V72_SCHEMA)
            .chain(V73_SCHEMA)
            .chain(V74_SCHEMA)
            .chain(V75_SCHEMA)
            .chain(V76_SCHEMA)
            .chain(V77_SCHEMA)
            .chain(V78_SCHEMA)
            .chain(V79_SCHEMA)
            .chain(V80_SCHEMA)
            .chain(V81_SCHEMA)
            .chain(V82_SCHEMA)
            .chain(V83_SCHEMA)
            .find(|statement| {
                let prefix = format!("CREATE TABLE IF NOT EXISTS {table} (");
                statement.starts_with(&prefix)
            })
            .unwrap_or_else(|| panic!("missing baseline table {table}"));
        assert!(statement.contains(&format!("{table} (space_id UUID")));
    }
}

/// The Space catalog must stay shape-compatible across both SQL
/// dialects. PostgreSQL adds multi-tenant `space_id` columns, forced row
/// level security, and a few server-local bookkeeping tables; SQLite adds
/// the FTS5 search index. Everything else is one portable schema.
#[tokio::test]
async fn sqlite_and_postgres_ddl_have_the_same_portable_shape() {
    use sqlx::Connection as _;

    let mut sqlite = sqlx::SqliteConnection::connect("sqlite::memory:")
        .await
        .expect("an in-memory SQLite database");
    crate::schema::migrate(&mut sqlite)
        .await
        .expect("the current SQLite Space schema");

    let mut sqlite_tables = BTreeMap::new();
    let table_names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut sqlite)
    .await
    .unwrap();
    for name in table_names {
        let rows: Vec<(String, String, i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk, dflt_value \
             FROM pragma_table_info(?) ORDER BY cid",
        )
        .bind(&name)
        .fetch_all(&mut sqlite)
        .await
        .unwrap();
        let rows = rows
            .into_iter()
            .map(|(column, data_type, not_null, primary_key, default)| {
                (column, data_type, not_null != 0, primary_key, default)
            })
            .collect::<Vec<_>>();
        let unique_indexes: Vec<(String, String)> =
            sqlx::query_as("SELECT name, origin FROM pragma_index_list(?) ORDER BY name")
                .bind(&name)
                .fetch_all(&mut sqlite)
                .await
                .unwrap();
        let mut unique = Vec::new();
        for (index_name, origin) in unique_indexes {
            if origin != "u" {
                continue;
            }
            let columns: Vec<(Option<String>,)> =
                sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                    .bind(&index_name)
                    .fetch_all(&mut sqlite)
                    .await
                    .unwrap();
            unique.push(
                columns
                    .into_iter()
                    .map(|(column,)| column.expect("a UNIQUE constraint has plain columns"))
                    .collect(),
            );
        }
        sqlite_tables.insert(name, sqlite_table_shape_with_defaults(&rows, unique));
    }

    let mut sqlite_indexes = BTreeMap::new();
    let index_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT name, tbl_name, sql FROM sqlite_master \
         WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(&mut sqlite)
    .await
    .unwrap();
    for (name, table, sql) in index_rows {
        let pragma_columns: Vec<Option<String>> =
            sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                .bind(&name)
                .fetch_all(&mut sqlite)
                .await
                .unwrap()
                .into_iter()
                .map(|(column,): (Option<String>,)| column)
                .collect();
        let expression = pragma_columns.iter().any(Option::is_none);
        // An expression key has no per-column pragma name; compare the
        // complete normalized key from the DDL instead of a substring.
        let columns: Vec<String> = if expression {
            let parsed = index_expressions(&sql);
            assert_eq!(
                parsed.len(),
                pragma_columns.len(),
                "SQLite index {name} expression key count: {sql}"
            );
            parsed
        } else {
            pragma_columns
                .into_iter()
                .map(|column| column.expect("a plain SQLite index column has a name"))
                .collect()
        };
        let predicate = sql
            .split_once(" WHERE ")
            .map(|(_, predicate)| predicate.trim().to_owned());
        let unique = sql.to_ascii_uppercase().starts_with("CREATE UNIQUE INDEX");
        sqlite_indexes.insert(
            name,
            IndexShape {
                table,
                columns,
                predicate,
                unique,
                expression,
            },
        );
    }
    for index in sqlite_indexes.values() {
        if !index.unique || index.expression {
            continue;
        }
        if let Some(table) = sqlite_tables.get_mut(&index.table) {
            table.unique.push(index.columns.clone());
        }
    }
    assert!(
        sqlite_tables.contains_key("messages_fts"),
        "SQLite keeps its FTS5 search table"
    );

    // The primary PostgreSQL comparison reads the fresh baseline SQL directly,
    // split the same way `fresh_baseline_space_tables_match_rls_catalog_exactly`
    // reads it, so SQLite parity is checked against what a fresh Space runs.
    let fresh_statements: Vec<&str> = super::FRESH_BASELINE_SQL
        .split(";\n")
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
        .collect();
    let fresh_tables = postgres_tables(&fresh_statements);
    let fresh_indexes = postgres_indexes(&fresh_statements);

    // The expand-upgrade statement chain must reproduce the fresh baseline's
    // tables and indexes exactly: every additive schema group, the legacy
    // baseline indexes, the clean B-tree index catalog, and the cluster
    // rollout DDL. The three trigram search indexes are optional (installed
    // only when `pg_trgm` and `btree_gin` are available, so they never appear
    // in `FRESH_BASELINE_SQL`); they are added here and set aside explicitly.
    let mut expand_statements: Vec<&str> = SPACE_SCHEMA
        .iter()
        .chain(V37_SCHEMA)
        .chain(V38_SCHEMA)
        .chain(V40_SCHEMA)
        .chain(V42_SCHEMA)
        .chain(V44_SCHEMA)
        .chain(V45_SCHEMA)
        .chain(V50_SCHEMA)
        .chain(V51_SCHEMA)
        .chain(V52_SCHEMA)
        .chain(V56_SCHEMA)
        .chain(V58_SCHEMA)
        .chain(V59_SCHEMA)
        .chain(V60_SCHEMA)
        .chain(V61_SCHEMA)
        .chain(V63_SCHEMA)
        .chain(V64_SCHEMA)
        .chain(V65_SCHEMA)
        .chain(V66_SCHEMA)
        .chain(V67_SCHEMA)
        .chain(V68_SCHEMA)
        .chain(V69_SCHEMA)
        .chain(V70_SCHEMA)
        .chain(V71_SCHEMA)
        .chain(V72_SCHEMA)
        .chain(V73_SCHEMA)
        .chain(V74_SCHEMA)
        .chain(V75_SCHEMA)
        .chain(V76_SCHEMA)
        .chain(V77_SCHEMA)
        .chain(V78_SCHEMA)
        .chain(V79_SCHEMA)
        .chain(V80_SCHEMA)
        .chain(V81_SCHEMA)
        .chain(V82_SCHEMA)
        .chain(V83_SCHEMA)
        .chain(V84_SCHEMA)
        .chain(V86_SCHEMA)
        .chain(V87_SCHEMA)
        .copied()
        .collect();
    expand_statements.extend(super::indexes::BASELINE_SPACE_INDEXES);
    expand_statements.extend(super::CLEAN_TABLE_BTREE_INDEXES.iter().map(|spec| spec.ddl));
    expand_statements.extend(
        super::upgrades::CLUSTER_SCHEMA_SQL
            .split(";\n")
            .map(str::trim)
            .filter(|statement| !statement.is_empty()),
    );
    const OPTIONAL_TRGM_INDEX_STATEMENTS: [&str; 3] = [
        V46_MESSAGES_TEXT_TRGM_INDEX,
        V46_FILES_NAME_TRGM_INDEX,
        V46_FILE_SCOPES_NAME_TRGM_INDEX,
    ];
    let trgm_indexes = postgres_indexes(&OPTIONAL_TRGM_INDEX_STATEMENTS);
    for (index_name, table, _) in super::indexes::CLEAN_TABLE_TRGM_INDEXES {
        let shape = trgm_indexes
            .get(index_name)
            .unwrap_or_else(|| panic!("optional trigram index {index_name} has no DDL"));
        assert_eq!(shape.table, table, "{index_name} table");
    }
    expand_statements.extend(OPTIONAL_TRGM_INDEX_STATEMENTS);
    let expand_tables = postgres_tables(&expand_statements);
    let mut expand_indexes = postgres_indexes(&expand_statements);
    for (index_name, _, _) in super::indexes::CLEAN_TABLE_TRGM_INDEXES {
        assert!(
            expand_indexes.remove(index_name).is_some(),
            "the expand chain must install optional trigram index {index_name}"
        );
    }
    fn differing_shapes<T: PartialEq + std::fmt::Debug>(
        expected: &BTreeMap<String, T>,
        actual: &BTreeMap<String, T>,
    ) -> Vec<String> {
        let mut differences = Vec::new();
        for (name, expected_shape) in expected {
            match actual.get(name) {
                Some(actual_shape) if actual_shape == expected_shape => {}
                Some(actual_shape) => differences.push(format!(
                    "{name}: fresh {expected_shape:?} != expand {actual_shape:?}"
                )),
                None => differences.push(format!("{name}: missing from the expand chain")),
            }
        }
        for name in actual.keys() {
            if !expected.contains_key(name) {
                differences.push(format!("{name}: unexpected in the expand chain"));
            }
        }
        differences
    }
    let table_differences = differing_shapes(&fresh_tables, &expand_tables);
    assert!(
        table_differences.is_empty(),
        "expand-upgrade tables must match FRESH_BASELINE_SQL exactly: {table_differences:?}"
    );
    let index_differences = differing_shapes(&fresh_indexes, &expand_indexes);
    assert!(
        index_differences.is_empty(),
        "expand-upgrade indexes outside the optional trigram indexes must match \
         FRESH_BASELINE_SQL exactly: {index_differences:?}"
    );

    // The SQLite-vs-PostgreSQL comparison includes the optional trigram
    // indexes a fresh install adds when both extensions are present.
    let mut postgres_space_tables = fresh_tables;
    let mut postgres_space_indexes = fresh_indexes;
    postgres_space_indexes.extend(trgm_indexes);

    // `DEFAULT` parsing covers both inline `CREATE TABLE` columns and
    // `ALTER TABLE ... ADD COLUMN` rollout columns (schema 66's `DEFAULT 0`).
    for (table, column) in [
        ("runs", "usage_web_search_requests"),
        ("usage_records", "web_search_requests"),
    ] {
        assert_eq!(
            postgres_space_tables[table].columns[column]
                .default
                .as_deref(),
            Some("0"),
            "FRESH_BASELINE_SQL {table}.{column} DEFAULT"
        );
        assert_eq!(
            sqlite_tables[table].columns[column].default.as_deref(),
            Some("0"),
            "SQLite {table}.{column} DEFAULT"
        );
    }
    assert_eq!(
        postgres_space_tables["accounts"].columns["role"]
            .default
            .as_deref(),
        Some("'member'"),
        "CREATE TABLE role DEFAULT"
    );
    assert_eq!(
        sqlite_tables["accounts"].columns["role"].default.as_deref(),
        Some("'member'"),
        "SQLite CREATE TABLE role DEFAULT"
    );
    for index in postgres_space_indexes.values().filter(|index| index.unique) {
        let group: Vec<String> = index
            .columns
            .iter()
            .filter(|column| *column != "space_id")
            .cloned()
            .collect();
        // Expression UNIQUE indexes (such as `lower(display_name)`) have no
        // portable per-column constraint shape; the index comparison below
        // still checks them.
        if group.is_empty() || group.iter().any(|column| column.contains('(')) {
            continue;
        }
        if let Some(table) = postgres_space_tables.get_mut(&index.table) {
            table.unique.push(group);
        }
    }

    // PostgreSQL-only tables are the cluster and rollout bookkeeping. The
    // SQLite FTS table (and its shadow tables) are the only SQLite-only
    // objects; the retired schema 39 identity tables exist on neither.
    const PG_ONLY_SPACE_TABLES: [&str; 6] = [
        "neha_schema",
        "space_cursors",
        "space_leases",
        "space_worker_cleanups",
        "space_next_wakeups",
        "cluster_nodes",
    ];
    for table in PG_ONLY_SPACE_TABLES {
        assert!(
            postgres_space_tables.contains_key(table),
            "PostgreSQL must keep its server-local {table} table"
        );
    }
    let shared_pg_tables: BTreeMap<_, _> = postgres_space_tables
        .iter()
        .filter(|(name, _)| {
            !PG_ONLY_SPACE_TABLES.contains(&name.as_str())
                && !crate::postgres::RETIRED_SPACE_TABLES.contains(&name.as_str())
        })
        .map(|(name, shape)| (name.clone(), shape.clone()))
        .collect();
    assert_eq!(
        shared_pg_tables.len() + PG_ONLY_SPACE_TABLES.len(),
        postgres_space_tables.len(),
        "every PostgreSQL Space table is either shared or on the PG-only whitelist"
    );

    let sqlite_only: Vec<&String> = sqlite_tables
        .keys()
        .filter(|name| !shared_pg_tables.contains_key(name.as_str()))
        .collect();
    for name in &sqlite_only {
        assert!(
            name.starts_with("messages_fts"),
            "unexpected SQLite-only Space table {name}"
        );
    }
    for (table, pg) in &shared_pg_tables {
        let sqlite = sqlite_tables
            .get(table)
            .unwrap_or_else(|| panic!("SQLite is missing the shared table {table}"));
        compare_tables(
            table,
            sqlite,
            pg,
            table != "space_master_keys",
            &[("accounts", &["display_name"])],
        );
        compare_table_defaults(table, sqlite, pg);
    }

    // Indexes on PostgreSQL-only tables belong to server-local bookkeeping
    // and have no portable counterpart to compare.
    let postgres_space_indexes: BTreeMap<_, _> = postgres_space_indexes
        .into_iter()
        .filter(|(_, index)| shared_pg_tables.contains_key(&index.table))
        .collect();

    // Every shared index has the same name, columns, and partial predicate;
    // expression indexes and version-local indexes are explicit exceptions.
    const SPACE_INDEX_RENAMES: [(&str, &str); 1] = [("accounts_name", "accounts_name_lower")];
    const SPACE_PG_ONLY_INDEXES: [(&str, &str); 4] = [
        (
            "account_identities_subject",
            "SQLite enforces the pair through its table-level UNIQUE constraint",
        ),
        (
            "messages_text_trgm",
            "SQLite uses messages_fts trigram FTS5 instead of pg_trgm GIN",
        ),
        (
            "files_name_trgm",
            "PostgreSQL pg_trgm composite GIN search index has no SQLite equivalent",
        ),
        (
            "file_scopes_name_trgm",
            "PostgreSQL pg_trgm composite GIN search index has no SQLite equivalent",
        ),
    ];
    const SPACE_EXPRESSION_INDEXES: [(&str, &str, &str); 1] = [(
        "accounts_name",
        "accounts_name_lower",
        "lower(display_name)",
    )];
    let mut matched_sqlite = std::collections::BTreeSet::new();
    for (pg_name, pg) in &postgres_space_indexes {
        let renamed = SPACE_INDEX_RENAMES
            .iter()
            .find(|(name, _)| name == pg_name)
            .map(|(_, sqlite_name)| *sqlite_name);
        let sqlite_name = renamed.unwrap_or(pg_name.as_str());
        let Some(sqlite) = sqlite_indexes.get(sqlite_name) else {
            assert!(
                SPACE_PG_ONLY_INDEXES
                    .iter()
                    .any(|(name, _)| *name == pg_name.as_str()),
                "PostgreSQL index {pg_name} has no SQLite counterpart"
            );
            continue;
        };
        matched_sqlite.insert(sqlite_name.to_owned());
        if let Some((_, _, expression)) = SPACE_EXPRESSION_INDEXES
            .iter()
            .find(|(name, _, _)| *name == pg_name.as_str())
        {
            assert_eq!(
                pg.columns.first().map(String::as_str),
                Some("space_id"),
                "{pg_name} must be tenant-scoped"
            );
            assert_eq!(
                pg.columns[1..].to_vec(),
                vec![normalize_expression(expression)],
                "{pg_name} expression key"
            );
            assert_eq!(
                sqlite.columns,
                vec![normalize_expression(expression)],
                "{sqlite_name} must index the complete expression {expression}: {sqlite:?}"
            );
        } else if sqlite.expression {
            // SQLite reports no per-column name for an expression key.
            // Compare the complete normalized key expressions on both
            // dialects so a changed or wrapped expression cannot pass.
            assert_eq!(
                pg.columns.first().map(String::as_str),
                Some("space_id"),
                "{pg_name} must be tenant-scoped"
            );
            assert_eq!(
                pg.columns.len() - 1,
                sqlite.columns.len(),
                "{pg_name} column count"
            );
            assert_eq!(
                pg.columns[1..].to_vec(),
                sqlite.columns,
                "{pg_name} expression keys: {sqlite:?}"
            );
        } else {
            assert_eq!(
                pg.columns.first().map(String::as_str),
                Some("space_id"),
                "{pg_name} must be tenant-scoped"
            );
            assert_eq!(
                pg.columns[1..].to_vec(),
                sqlite.columns,
                "{pg_name} columns"
            );
        }
        assert_eq!(pg.predicate, sqlite.predicate, "{pg_name} predicate");
        assert_eq!(pg.unique, sqlite.unique, "{pg_name} uniqueness");
    }
    let unmatched_sqlite: Vec<&String> = sqlite_indexes
        .keys()
        .filter(|name| !matched_sqlite.contains(name.as_str()))
        .collect();
    assert!(
        unmatched_sqlite.is_empty(),
        "SQLite-only Space indexes are not on a whitelist: {unmatched_sqlite:?}"
    );

    // The additive deployment-usage partial index must keep both its scope
    // and its predicate on both dialects.
    for indexes in [&postgres_space_indexes, &sqlite_indexes] {
        let index = indexes
            .get("usage_records_unsynced_deployment")
            .expect("the unsynced deployment-usage index");
        assert_eq!(
            index.predicate.as_deref(),
            Some("provider_scope = 'deployment' AND deployment_synced = 0")
        );
    }
}

async fn assert_missing_expanded_objects_require_expand(
    runtime: &sqlx::PgPool,
    admin: &sqlx::PgPool,
) {
    let mut connection = admin.acquire().await.unwrap();
    assert_search_indexes(&mut connection).await;
    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
        .bind(OLDEST_SUPPORTED_SPACE_VERSION)
        .execute(&mut *connection)
        .await
        .unwrap();
    for table in V65_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for table in V69_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for table in V70_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for table in V76_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for table in V77_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for index in ["threads_group_archived_activity", "tasks_group_archived"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
        .execute(&mut *connection)
        .await
        .unwrap();
    for statement in [
        "ALTER TABLE space_settings DROP COLUMN web_search_json",
        "ALTER TABLE space_settings DROP COLUMN limits_json",
        "ALTER TABLE user_preferences DROP COLUMN web_search_json",
        "ALTER TABLE runs DROP COLUMN usage_web_search_requests",
        "ALTER TABLE usage_records DROP COLUMN web_search_requests",
        "ALTER TABLE computers DROP COLUMN update_policy",
        "ALTER TABLE computers DROP COLUMN app_grants_json",
        "ALTER TABLE computers DROP COLUMN require_foreground_consent",
        "ALTER TABLE threads DROP COLUMN archived_at",
        "ALTER TABLE tasks DROP COLUMN archived_at",
        "ALTER TABLE tasks DROP COLUMN state_changed_at",
        "ALTER TABLE mcps DROP COLUMN user_oauth_clients_json",
        "ALTER TABLE threads DROP COLUMN plan_json",
        "ALTER TABLE threads DROP COLUMN plan_updated_at",
        "ALTER TABLE threads DROP COLUMN plan_updated_by",
        "ALTER TABLE chats DROP COLUMN work_plan_json",
        "ALTER TABLE chats DROP COLUMN work_plan_updated_at",
    ] {
        sqlx::query(statement)
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for column in ["agent_tool", "agent_session_id", "conversation_snapshot"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
    }
    for statement in [
        "ALTER TABLE tasks DROP COLUMN external_taint",
        "ALTER TABLE tasks DROP COLUMN origin_message_id",
        "DROP INDEX runs_queued_at",
        "ALTER TABLE runs DROP COLUMN origin_automation_id",
        "ALTER TABLE runs DROP COLUMN queued_at",
        "ALTER TABLE runs DROP COLUMN locale",
        "ALTER TABLE commands DROP COLUMN actor_id",
        "ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id",
    ] {
        sqlx::query(statement)
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    for index in [
        "approvals_bot",
        "compactions_bot",
        "library_pins_item",
        "library_pins_scope",
        "background_processes_owner_key",
        "p2p_peers_owner",
        "usage_records_bot_created",
        "runs_started_at",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    assert!(
        !super::clean_space_indexes_valid(&mut connection)
            .await
            .unwrap(),
        "missing schema 67 indexes must fail clean-index validation before expand"
    );
    drop(connection);
    let error = crate::postgres::verify_schema_versions(runtime)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("migrate-schema --expand"),
        "{error}"
    );
    let error = super::initialize(admin).await.unwrap_err();
    assert!(
        matches!(
            &error,
            super::SchemaError::Database(message)
                if message.contains("migrate-schema --expand")
        ),
        "{error}"
    );
    let mut connection = admin.acquire().await.unwrap();
    assert!(
        super::space_tables_present(&mut connection).await.unwrap(),
        "startup must leave the schema 64 baseline tables in place"
    );
    assert!(
        super::baseline_space_catalog_present(&mut connection)
            .await
            .unwrap(),
        "startup must leave the schema 64 baseline catalog in place"
    );
    assert!(
        super::v63_schema_present(&mut connection).await.unwrap(),
        "startup must keep the schema 63 digest_watermarks table"
    );
    assert!(
        super::v64_schema_present(&mut connection).await.unwrap(),
        "startup must keep the schema 64 p2p_peers table"
    );
    assert!(
        !super::v65_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 65 objects"
    );
    assert!(
        !super::v66_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 66 columns"
    );
    assert!(
        !super::v68_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 68 update policy"
    );
    assert!(
        !super::v69_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 69 usage-total objects"
    );
    assert!(
        !super::v70_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 70 reservation table"
    );
    assert!(
        !super::v71_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 71 conversation columns"
    );
    assert!(
        !super::v76_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 76 memory-tombstone table"
    );
    assert!(
        !super::v77_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 77 event-fact columns and run-steers table"
    );
    assert!(
        !super::v78_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 78 command actor column"
    );
    assert!(
        !super::v79_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 79 Workspace archive multipart upload column"
    );
    assert!(
        !super::v80_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 80 space limits column"
    );
    assert!(
        !super::v82_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 82 application policy columns"
    );
    assert!(
        !super::v84_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 84 thread/task archive columns"
    );
    assert!(
        !super::v86_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 86 per-member MCP OAuth client column"
    );
    assert!(
        !super::v87_schema_present(&mut connection).await.unwrap(),
        "startup must not add the missing schema 87 work progress columns"
    );

    // The explicit owner-side expand remains the repair path. It must not
    // consult the startup presence gate that just refused this database.
    // Indexes are built by the concurrent phase after the transactional
    // expand, matching migrate-schema --expand.
    super::expand_space_in_tx(&mut connection).await.unwrap();
    super::ensure_concurrent_space_indexes(&mut connection)
        .await
        .unwrap();
    drop(connection);
    super::initialize(admin).await.unwrap();
    let mut connection = admin.acquire().await.unwrap();
    assert_search_indexes(&mut connection).await;
    assert!(super::v63_schema_present(&mut connection).await.unwrap());
    assert!(super::v64_schema_present(&mut connection).await.unwrap());
    assert!(super::v65_schema_present(&mut connection).await.unwrap());
    assert!(super::v66_schema_present(&mut connection).await.unwrap());
    assert!(super::v68_schema_present(&mut connection).await.unwrap());
    assert!(super::v69_schema_present(&mut connection).await.unwrap());
    assert!(super::v70_schema_present(&mut connection).await.unwrap());
    assert!(super::v71_schema_present(&mut connection).await.unwrap());
    assert!(super::v76_schema_present(&mut connection).await.unwrap());
    assert!(super::v77_schema_present(&mut connection).await.unwrap());
    assert!(super::v78_schema_present(&mut connection).await.unwrap());
    assert!(super::v79_schema_present(&mut connection).await.unwrap());
    assert!(super::v80_schema_present(&mut connection).await.unwrap());
    assert!(super::v82_schema_present(&mut connection).await.unwrap());
    assert!(super::v83_schema_present(&mut connection).await.unwrap());
    assert!(super::v84_schema_present(&mut connection).await.unwrap());
    assert!(super::v86_schema_present(&mut connection).await.unwrap());
    assert!(super::v87_schema_present(&mut connection).await.unwrap());
    assert!(
        super::clean_space_indexes_valid(&mut connection)
            .await
            .unwrap()
    );
}

async fn assert_v66_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for (table, column, definition) in [
        ("space_settings", "web_search_json", "TEXT"),
        ("user_preferences", "web_search_json", "TEXT"),
        (
            "runs",
            "usage_web_search_requests",
            "BIGINT NOT NULL DEFAULT 0",
        ),
        (
            "usage_records",
            "web_search_requests",
            "BIGINT NOT NULL DEFAULT 0",
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !super::v66_schema_present(&mut connection).await.unwrap(),
            "schema 66 probe accepted missing {table}.{column}"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            super::v66_schema_present(&mut connection).await.unwrap(),
            "schema 66 probe rejected restored {table}.{column}"
        );
    }
}

async fn assert_v69_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for case in [
        "missing-usage-column",
        "missing-cost-column",
        "missing-index",
        "invalid-index",
    ] {
        match case {
            "missing-usage-column" => {
                sqlx::query("ALTER TABLE bot_usage_totals DROP COLUMN output_lo")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-cost-column" => {
                sqlx::query("ALTER TABLE bot_usage_cost_totals DROP COLUMN cache_savings_lo")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-index" => {
                sqlx::query("DROP INDEX runs_started_at")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = false \
                     WHERE indexrelid = 'runs_started_at'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown schema 69 probe case {other}"),
        }
        assert!(
            !super::v69_schema_present(&mut connection).await.unwrap(),
            "{case}: schema 69 probe accepted a gap"
        );
        match case {
            "missing-usage-column" => {
                sqlx::query(
                    "ALTER TABLE bot_usage_totals \
                     ADD COLUMN output_lo BIGINT NOT NULL DEFAULT 0",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-cost-column" => {
                sqlx::query(
                    "ALTER TABLE bot_usage_cost_totals \
                     ADD COLUMN cache_savings_lo BIGINT NOT NULL DEFAULT 0",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-index" => {
                sqlx::query("CREATE INDEX runs_started_at ON runs(space_id, started_at)")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = true \
                     WHERE indexrelid = 'runs_started_at'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown schema 69 probe case {other}"),
        }
        assert!(
            super::v69_schema_present(&mut connection).await.unwrap(),
            "{case}: restored schema 69 object must pass the probe"
        );
    }
}

async fn assert_v70_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    sqlx::query("ALTER TABLE bot_workspace_dir_reservations DROP COLUMN owner_bot_id")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        !super::v70_schema_present(&mut connection).await.unwrap(),
        "schema 70 probe accepted a missing owner_bot_id column"
    );
    sqlx::query("ALTER TABLE bot_workspace_dir_reservations ADD COLUMN owner_bot_id TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        super::v70_schema_present(&mut connection).await.unwrap(),
        "schema 70 probe rejected the restored reservation column"
    );
}

async fn assert_v71_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for column in ["agent_tool", "agent_session_id", "conversation_snapshot"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !super::v71_schema_present(&mut connection).await.unwrap(),
            "schema 71 probe accepted a missing {column} column"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE background_processes ADD COLUMN {column} TEXT"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
    }
    assert!(
        super::v71_schema_present(&mut connection).await.unwrap(),
        "schema 71 probe rejected the restored conversation columns"
    );
}

async fn assert_v76_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for case in ["missing-index", "invalid-index", "missing-column"] {
        match case {
            "missing-index" => {
                sqlx::query("DROP INDEX memory_tombstones_scope_seq")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = false \
                     WHERE indexrelid = 'memory_tombstones_scope_seq'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-column" => {
                sqlx::query("ALTER TABLE memory_tombstones DROP COLUMN text")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            other => panic!("unknown schema 76 probe case {other}"),
        }
        assert!(
            !super::v76_schema_present(&mut connection).await.unwrap(),
            "{case}: schema 76 probe accepted a gap"
        );
        match case {
            "missing-index" => {
                sqlx::query(
                    "CREATE INDEX memory_tombstones_scope_seq ON memory_tombstones \
                     (space_id, bot_id, scope, scope_id, acting_user_id, removed_seq DESC)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = true \
                     WHERE indexrelid = 'memory_tombstones_scope_seq'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-column" => {
                sqlx::query(
                    "ALTER TABLE memory_tombstones ADD COLUMN text TEXT NOT NULL DEFAULT ''",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown schema 76 probe case {other}"),
        }
        assert!(
            super::v76_schema_present(&mut connection).await.unwrap(),
            "{case}: restored schema 76 object must pass the probe"
        );
    }
}

async fn assert_v77_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for case in [
        "missing-table",
        "missing-steer-column",
        "missing-index",
        "invalid-index",
        "missing-tasks-column",
        "missing-runs-column",
    ] {
        match case {
            "missing-table" => {
                sqlx::query("DROP INDEX run_steers_seq")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query("DROP TABLE run_steers")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-steer-column" => {
                sqlx::query("DROP INDEX run_steers_seq")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query("ALTER TABLE run_steers DROP COLUMN seq")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-index" => {
                sqlx::query("DROP INDEX runs_queued_at")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = false \
                     WHERE indexrelid = 'run_steers_seq'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-tasks-column" => {
                sqlx::query("ALTER TABLE tasks DROP COLUMN external_taint")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-runs-column" => {
                sqlx::query("ALTER TABLE runs DROP COLUMN locale")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            other => panic!("unknown schema 77 probe case {other}"),
        }
        assert!(
            !super::v77_schema_present(&mut connection).await.unwrap(),
            "{case}: schema 77 probe accepted a gap"
        );
        match case {
            "missing-table" => {
                sqlx::query(
                    "CREATE TABLE run_steers (space_id UUID NOT NULL, run_id TEXT NOT NULL, \
                     message_id TEXT NOT NULL, seq BIGINT NOT NULL, \
                     PRIMARY KEY(space_id, run_id, message_id))",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
                sqlx::query("CREATE INDEX run_steers_seq ON run_steers(space_id, seq)")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                for statement in [
                    "ALTER TABLE run_steers ENABLE ROW LEVEL SECURITY",
                    "ALTER TABLE run_steers FORCE ROW LEVEL SECURITY",
                    "CREATE POLICY neha_space_isolation ON run_steers \
                     USING (space_id = neha_current_space_id()) \
                     WITH CHECK (space_id = neha_current_space_id())",
                    "GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE run_steers TO neha_runtime",
                ] {
                    sqlx::query(statement)
                        .execute(&mut *connection)
                        .await
                        .unwrap();
                }
            }
            "missing-steer-column" => {
                sqlx::query("ALTER TABLE run_steers ADD COLUMN seq BIGINT NOT NULL DEFAULT 0")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query("CREATE INDEX run_steers_seq ON run_steers(space_id, seq)")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-index" => {
                sqlx::query("CREATE INDEX runs_queued_at ON runs(space_id, queued_at)")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "invalid-index" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = true \
                     WHERE indexrelid = 'run_steers_seq'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-tasks-column" => {
                sqlx::query("ALTER TABLE tasks ADD COLUMN external_taint INTEGER")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-runs-column" => {
                sqlx::query("ALTER TABLE runs ADD COLUMN locale TEXT")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            other => panic!("unknown schema 77 probe case {other}"),
        }
        assert!(
            super::v77_schema_present(&mut connection).await.unwrap(),
            "{case}: restored schema 77 object must pass the probe"
        );
    }
}

/// The schema 78 probe fails closed on a `commands` table without the actor
/// column and passes once the column is restored.
async fn assert_v78_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    sqlx::query("ALTER TABLE commands DROP COLUMN actor_id")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        !super::v78_schema_present(&mut connection).await.unwrap(),
        "schema 78 probe accepted a missing command actor column"
    );
    sqlx::query("ALTER TABLE commands ADD COLUMN actor_id TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        super::v78_schema_present(&mut connection).await.unwrap(),
        "restored schema 78 command actor column must pass the probe"
    );
}

/// The schema 79 probe fails closed on an archive table without the multipart
/// upload column and passes once the column is restored.
async fn assert_v79_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    sqlx::query("ALTER TABLE computer_workspace_archives DROP COLUMN multipart_upload_id")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        !super::v79_schema_present(&mut connection).await.unwrap(),
        "schema 79 probe accepted a missing archive multipart upload column"
    );
    sqlx::query("ALTER TABLE computer_workspace_archives ADD COLUMN multipart_upload_id TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        super::v79_schema_present(&mut connection).await.unwrap(),
        "restored schema 79 archive multipart upload column must pass the probe"
    );
}

/// The schema 80 probe fails closed on a `space_settings` table without the
/// limits column and passes once the column is restored.
async fn assert_v80_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    sqlx::query("ALTER TABLE space_settings DROP COLUMN limits_json")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        !super::v80_schema_present(&mut connection).await.unwrap(),
        "schema 80 probe accepted a missing space limits column"
    );
    sqlx::query("ALTER TABLE space_settings ADD COLUMN limits_json TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        super::v80_schema_present(&mut connection).await.unwrap(),
        "restored schema 80 space limits column must pass the probe"
    );
}

/// The schema 82 probe fails closed on a `computers` table missing either
/// application policy column and passes once both columns are restored.
async fn assert_v82_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for (column, data_type) in [
        ("app_grants_json", "TEXT"),
        ("require_foreground_consent", "INTEGER"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE computers DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !super::v82_schema_present(&mut connection).await.unwrap(),
            "schema 82 probe accepted a missing {column} column"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE computers ADD COLUMN {column} {data_type}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
    }
    assert!(
        super::v82_schema_present(&mut connection).await.unwrap(),
        "restored schema 82 application policy columns must pass the probe"
    );
}

/// The schema 83 probe fails closed when `deferred_wakes` or its indexes are
/// missing and passes once restored.
async fn assert_v83_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for (index, ddl) in [
        (
            "deferred_wakes_due",
            "CREATE INDEX deferred_wakes_due ON deferred_wakes(space_id, status, due_at)",
        ),
        (
            "deferred_wakes_chat",
            "CREATE INDEX deferred_wakes_chat ON deferred_wakes(space_id, chat_id, thread_key, status)",
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {index}")))
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v83_schema_present(&mut connection).await.unwrap(),
            "schema 83 probe accepted missing index {index}"
        );
        sqlx::query(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *connection)
            .await
            .unwrap();
    }
    assert!(
        super::v83_schema_present(&mut connection).await.unwrap(),
        "restored schema 83 deferred_wakes objects must pass the probe"
    );
}

/// The schema 84 probe fails closed when any Thread/Task archive column is
/// missing and passes once all three are restored.
async fn assert_v84_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for (table, column, data_type) in [
        ("threads", "archived_at", "BIGINT"),
        ("tasks", "archived_at", "BIGINT"),
        ("tasks", "state_changed_at", "BIGINT"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !super::v84_schema_present(&mut connection).await.unwrap(),
            "schema 84 probe accepted a missing {table}.{column} column"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN {column} {data_type}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
    }
    assert!(
        super::v84_schema_present(&mut connection).await.unwrap(),
        "restored schema 84 thread/task archive columns must pass the probe"
    );
}

/// The schema 87 probe fails closed when any Thread/Chat work progress
/// column is missing and passes once all five are restored.
async fn assert_v87_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for (table, column, data_type) in [
        ("threads", "plan_json", "TEXT"),
        ("threads", "plan_updated_at", "BIGINT"),
        ("threads", "plan_updated_by", "TEXT"),
        ("chats", "work_plan_json", "TEXT"),
        ("chats", "work_plan_updated_at", "BIGINT"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP COLUMN {column}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
        assert!(
            !super::v87_schema_present(&mut connection).await.unwrap(),
            "schema 87 probe accepted a missing {table}.{column} column"
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD COLUMN {column} {data_type}"
        )))
        .execute(&mut *connection)
        .await
        .unwrap();
    }
    assert!(
        super::v87_schema_present(&mut connection).await.unwrap(),
        "restored schema 87 work progress columns must pass the probe"
    );
}

/// The schema 84 DDL is additive only: the state-change backfill runs through
/// the Space-scoped helper instead of an unscoped `UPDATE` in `V84_SCHEMA`.
#[test]
fn v84_schema_is_additive_without_unscoped_updates() {
    assert_eq!(V84_SCHEMA.len(), 3);
    for statement in V84_SCHEMA {
        let upper = statement.to_ascii_uppercase();
        assert!(
            upper.starts_with("ALTER TABLE "),
            "schema 84 DDL must be additive: {statement}"
        );
        assert!(
            !upper.contains("UPDATE "),
            "schema 84 DDL must not embed an unscoped UPDATE: {statement}"
        );
    }
}

/// The schema 86 probe fails closed when the per-member MCP OAuth client
/// column is missing and passes once restored.
async fn assert_v86_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    sqlx::query("ALTER TABLE mcps DROP COLUMN user_oauth_clients_json")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        !super::v86_schema_present(&mut connection).await.unwrap(),
        "schema 86 probe accepted a missing mcps.user_oauth_clients_json column"
    );
    sqlx::query("ALTER TABLE mcps ADD COLUMN user_oauth_clients_json TEXT")
        .execute(&mut *connection)
        .await
        .unwrap();
    assert!(
        super::v86_schema_present(&mut connection).await.unwrap(),
        "restored schema 86 per-member MCP OAuth client column must pass the probe"
    );
}

/// The schema 86 DDL is additive only.
#[test]
fn v86_schema_is_additive() {
    assert_eq!(V86_SCHEMA.len(), 1);
    for statement in V86_SCHEMA {
        let upper = statement.to_ascii_uppercase();
        assert!(
            upper.starts_with("ALTER TABLE MCPS ADD COLUMN IF NOT EXISTS "),
            "schema 86 DDL must be additive: {statement}"
        );
    }
}

/// The schema 87 DDL is additive only.
#[test]
fn v87_schema_is_additive() {
    assert_eq!(V87_SCHEMA.len(), 5);
    for statement in V87_SCHEMA {
        let upper = statement.to_ascii_uppercase();
        assert!(
            upper.starts_with("ALTER TABLE "),
            "schema 87 DDL must be additive: {statement}"
        );
    }
}

/// The single-Space backfill fills only null timestamps in its own Space and
/// succeeds under the `NOBYPASSRLS` runtime role when the Space scope is set.
#[tokio::test]
async fn postgres_backfill_task_state_changed_at_is_space_scoped_under_rls() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let space_a = neha::id::Id::new();
    let space_b = neha::id::Id::new();
    let (with_thread, without_thread, already_set, other_space) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );

    for (space, task, thread, created, state_changed_at, with_thread_row) in [
        (space_a, with_thread, Some("thread-a"), 100_i64, None, true),
        (space_a, without_thread, None, 200_i64, None, false),
        (
            space_a,
            already_set,
            Some("thread-set"),
            300_i64,
            Some(999_i64),
            true,
        ),
        (space_b, other_space, Some("thread-b"), 400_i64, None, true),
    ] {
        if with_thread_row {
            sqlx::query(
                "INSERT INTO threads \
                 (space_id, thread_id, group_id, author, preview, created, created_seq, \
                  reply_count, participants_json, last_activity, last_activity_seq, \
                  last_run_status) \
                 VALUES ($1, $2, 'g1', '{\"kind\":\"user\",\"id\":\"u1\"}', 'preview', \
                         $3, 1, 0, '[]', 500, 1, 'idle')",
            )
            .bind(*space.as_uuid())
            .bind(thread.unwrap_or(""))
            .bind(created)
            .execute(&admin)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO tasks \
             (space_id, task_id, group_id, root_message_id, thread_id, owner_id, state, \
              created, changed_seq, tags_json, needs_json, state_changed_at) \
             VALUES ($1, $2, 'g1', $3, $3, 'u1', 'ready', $4, 1, '[]', '[]', $5)",
        )
        .bind(*space.as_uuid())
        .bind(task.to_string())
        .bind(thread.unwrap_or("missing-thread"))
        .bind(created)
        .bind(state_changed_at)
        .execute(&admin)
        .await
        .unwrap();
    }

    let mut tx = runtime.begin().await.unwrap();
    let bypass: bool =
        sqlx::query_scalar("SELECT rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(!bypass, "the runtime role must remain NOBYPASSRLS");
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut exec = neha_sql::db::DbExec::Postgres {
        conn: &mut tx,
        space_id: Some(*space_a.as_uuid()),
    };
    let updated = crate::schema::backfill_task_state_changed_at(&mut exec)
        .await
        .unwrap();
    assert_eq!(
        updated, 2,
        "only null timestamps in the scoped Space change"
    );
    let repeated = crate::schema::backfill_task_state_changed_at(&mut exec)
        .await
        .unwrap();
    assert_eq!(repeated, 0, "the backfill is idempotent");
    tx.commit().await.unwrap();

    let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT task_id, state_changed_at FROM tasks \
         WHERE task_id IN ($1, $2, $3, $4)",
    )
    .bind(with_thread.to_string())
    .bind(without_thread.to_string())
    .bind(already_set.to_string())
    .bind(other_space.to_string())
    .fetch_all(&admin)
    .await
    .unwrap();
    let values: BTreeMap<_, _> = rows.into_iter().collect();
    assert_eq!(values[&with_thread.to_string()], Some(500));
    assert_eq!(values[&without_thread.to_string()], Some(200));
    assert_eq!(values[&already_set.to_string()], Some(999));
    assert_eq!(
        values[&other_space.to_string()],
        None,
        "another Space's null timestamp stays untouched"
    );

    runtime.close().await;
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}
async fn assert_v65_probe_refuses_gaps(admin: &sqlx::PgPool) {
    let mut connection = admin.acquire().await.unwrap();
    for case in [
        "missing-starter-prompts-column",
        "missing-token-index",
        "token-nonunique",
        "token-invalid",
    ] {
        match case {
            "missing-starter-prompts-column" => {
                sqlx::query("ALTER TABLE bots DROP COLUMN starter_prompts_json")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-token-index" => {
                sqlx::query("DROP INDEX bot_template_links_token")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "token-nonunique" => {
                sqlx::query("DROP INDEX bot_template_links_token")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query(
                    "CREATE INDEX bot_template_links_token \
                     ON bot_template_links(space_id, token_hash)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "token-invalid" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = false \
                     WHERE indexrelid = 'bot_template_links_token'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown schema 65 probe case {other}"),
        }
        assert!(
            !super::v65_schema_present(&mut connection).await.unwrap(),
            "{case}: schema 65 probe accepted a gap"
        );
        match case {
            "missing-starter-prompts-column" => {
                sqlx::query("ALTER TABLE bots ADD COLUMN starter_prompts_json TEXT")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-token-index" => {
                sqlx::query(
                    "CREATE UNIQUE INDEX bot_template_links_token \
                     ON bot_template_links(space_id, token_hash)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "token-nonunique" => {
                sqlx::query("DROP INDEX bot_template_links_token")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query(
                    "CREATE UNIQUE INDEX bot_template_links_token \
                     ON bot_template_links(space_id, token_hash)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "token-invalid" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = true \
                     WHERE indexrelid = 'bot_template_links_token'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown schema 65 probe case {other}"),
        }
        assert!(
            super::v65_schema_present(&mut connection).await.unwrap(),
            "{case}: restored schema 65 object must pass the probe"
        );
    }
}

async fn assert_baseline_catalog_probe_refuses_gaps(runtime: &sqlx::PgPool, admin: &sqlx::PgPool) {
    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
        .bind(crate::schema::SCHEMA_VERSION)
        .execute(admin)
        .await
        .unwrap();
    for case in [
        "missing-finished-at",
        "token-nonunique",
        "token-invalid",
        "missing-library-pin-column",
        "missing-approval-exception-column",
        "missing-labs-override-column",
        "missing-channel-column",
    ] {
        let mut connection = admin.acquire().await.unwrap();
        match case {
            "missing-finished-at" => {
                sqlx::query("ALTER TABLE runs DROP COLUMN finished_at")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "token-nonunique" => {
                sqlx::query("DROP INDEX page_public_links_token")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query(
                    "CREATE INDEX page_public_links_token \
                     ON page_public_links(space_id, token_hash)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "token-invalid" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = false \
                     WHERE indexrelid = 'page_public_links_token'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-library-pin-column" => {
                sqlx::query("ALTER TABLE library_pins DROP COLUMN pinned_at")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-approval-exception-column" => {
                sqlx::query("ALTER TABLE approval_exceptions DROP COLUMN effect")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-labs-override-column" => {
                sqlx::query("ALTER TABLE labs_overrides DROP COLUMN updated_seq")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "missing-channel-column" => {
                sqlx::query("ALTER TABLE channel_missed_notices DROP COLUMN kind")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            other => panic!("unknown baseline catalog case {other}"),
        }
        assert!(
            !super::baseline_space_catalog_present(&mut connection)
                .await
                .unwrap(),
            "{case}: baseline catalog probe accepted a gap"
        );
        let offline = super::verify_existing_space_objects_in_tx(
            &mut connection,
            OLDEST_SUPPORTED_SPACE_VERSION,
        )
        .await
        .unwrap_err();
        assert!(
            offline
                .to_string()
                .contains("missing required Space baseline objects")
                && !offline.to_string().contains("--expand"),
            "{case}: {offline}"
        );
        let expand = super::expand_space_in_tx(&mut connection)
            .await
            .unwrap_err();
        assert!(
            expand
                .to_string()
                .contains("missing required baseline objects")
                && !expand.to_string().contains("--expand"),
            "{case}: {expand}"
        );
        drop(connection);

        let startup = crate::postgres::verify_schema_versions(runtime)
            .await
            .unwrap_err();
        assert!(
            startup
                .to_string()
                .contains("missing required Space baseline objects")
                && !startup.to_string().contains("--expand"),
            "{case}: {startup}"
        );
        let owner = super::initialize(admin).await.unwrap_err();
        assert!(
            owner
                .to_string()
                .contains("missing required Space baseline objects")
                && !owner.to_string().contains("--expand"),
            "{case}: {owner}"
        );

        let mut connection = admin.acquire().await.unwrap();
        match case {
            "missing-finished-at" => {
                sqlx::query("ALTER TABLE runs ADD COLUMN finished_at BIGINT")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
            "token-nonunique" => {
                sqlx::query("DROP INDEX page_public_links_token")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
                sqlx::query(
                    "CREATE UNIQUE INDEX page_public_links_token \
                     ON page_public_links(space_id, token_hash)",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "token-invalid" => {
                sqlx::query(
                    "UPDATE pg_catalog.pg_index SET indisvalid = true \
                     WHERE indexrelid = 'page_public_links_token'::regclass",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-library-pin-column" => {
                sqlx::query(
                    "ALTER TABLE library_pins ADD COLUMN pinned_at BIGINT NOT NULL DEFAULT 0",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-approval-exception-column" => {
                sqlx::query(
                    "ALTER TABLE approval_exceptions \
                     ADD COLUMN effect TEXT NOT NULL DEFAULT ''",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-labs-override-column" => {
                sqlx::query(
                    "ALTER TABLE labs_overrides \
                     ADD COLUMN updated_seq BIGINT NOT NULL DEFAULT 0",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            "missing-channel-column" => {
                sqlx::query(
                    "ALTER TABLE channel_missed_notices \
                     ADD COLUMN kind TEXT NOT NULL DEFAULT ''",
                )
                .execute(&mut *connection)
                .await
                .unwrap();
            }
            other => panic!("unknown baseline catalog case {other}"),
        }
        assert!(
            super::baseline_space_catalog_present(&mut connection)
                .await
                .unwrap(),
            "{case}: restored baseline catalog must pass the probe"
        );
    }
}

async fn assert_v51_core_tables_rls_and_cursor_retirement(admin: &sqlx::PgPool) {
    let cursor_present: bool =
        sqlx::query_scalar("SELECT to_regclass('proj_message_cursors') IS NOT NULL")
            .fetch_one(admin)
            .await
            .unwrap();
    assert!(
        !cursor_present,
        "fresh schema 51 baseline must not create retired proj_message_cursors"
    );
    for table in V51_TABLES
        .into_iter()
        .chain(V52_TABLES)
        .chain(V59_TABLES)
        .chain(V60_TABLES)
        .chain(V61_TABLES)
        .chain(V63_TABLES)
        .chain(V64_TABLES)
        .chain(V65_TABLES)
    {
        let (rls, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
             WHERE oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_one(admin)
        .await
        .unwrap();
        assert!(rls && forced, "{table} must enable and force RLS");
        let policies: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_policies \
             WHERE schemaname = current_schema() AND tablename = $1 \
               AND policyname = 'neha_space_isolation'",
        )
        .bind(table)
        .fetch_one(admin)
        .await
        .unwrap();
        assert_eq!(policies, 1, "{table} must have neha_space_isolation policy");
    }
}

#[tokio::test]
async fn postgres_fresh_baseline_matches_full_convergence() {
    use sqlx::Connection as _;

    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (runtime, fresh_schema) = crate::postgres::test_pool_in_schema(&url).await.unwrap();
    let fresh_admin = crate::postgres::test_admin_pool(&url, &fresh_schema)
        .await
        .unwrap();

    // Initialize an independent empty schema exclusively through the full
    // convergence path so any drift in either direction is caught.
    let converged_schema = format!("neha_converge_{}", uuid::Uuid::new_v4().simple());
    let mut conn = sqlx::PgConnection::connect(&url).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {converged_schema};\nSET search_path TO {converged_schema}, public;\n"
    )))
    .execute(&mut conn)
    .await
    .unwrap();
    let mut tx = conn.begin().await.unwrap();
    super::initialize_convergence(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    super::ensure_concurrent_space_indexes(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    let converged_admin = crate::postgres::test_admin_pool(&url, &converged_schema)
        .await
        .unwrap();

    #[derive(Debug, Eq, PartialEq)]
    struct CatalogSnapshot {
        columns: Vec<(String, String, String, bool, String)>,
        constraints: Vec<(String, String, String, String)>,
        indexes: Vec<(String, String)>,
        rls: Vec<RlsSnapshotRow>,
        cross_space_functions: Vec<(String, String, bool, Vec<String>, String)>,
        space_version: (i64, i64),
    }

    async fn snapshot_catalog(pool: &sqlx::PgPool, schema: &str) -> CatalogSnapshot {
        let schema_prefix = format!("{schema}.");
        let columns: Vec<(String, String, String, bool, String)> = sqlx::query_as(
            "SELECT c.relname::text, a.attname::text, \
                    pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
                    COALESCE(pg_catalog.pg_get_expr(ad.adbin, ad.adrelid), '') \
             FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_catalog.pg_attrdef ad \
               ON ad.adrelid = a.attrelid AND ad.adnum = a.attnum \
             WHERE n.nspname = current_schema() \
               AND c.relkind IN ('r', 'p') \
               AND a.attnum > 0 AND NOT a.attisdropped \
             ORDER BY c.relname, a.attnum",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let constraints: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT c.relname::text, con.conname::text, con.contype::text, \
                    pg_catalog.pg_get_constraintdef(con.oid) \
             FROM pg_catalog.pg_constraint con \
             JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
             ORDER BY c.relname, con.conname",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let indexes: Vec<(String, String)> = sqlx::query_as(
            "SELECT indexname::text, indexdef::text \
             FROM pg_indexes WHERE schemaname = current_schema() \
             ORDER BY indexname",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(name, def): (String, String)| (name, def.replace(&schema_prefix, "<schema>.")))
        .collect();
        let rls: Vec<RlsSnapshotRow> = sqlx::query_as(
            "SELECT c.relname::text, COALESCE(p.polname::text, ''), \
                    COALESCE(p.polcmd::text, ''), \
                    c.relrowsecurity, c.relforcerowsecurity, \
                    COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), ''), \
                    COALESCE(pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid), ''), \
                    COALESCE((SELECT string_agg( \
                        CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(r) END, ',' \
                        ORDER BY CASE WHEN r = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(r) END) \
                      FROM unnest(p.polroles) AS r), '') \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_catalog.pg_policy p ON p.polrelid = c.oid \
             WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p') \
             ORDER BY c.relname, p.polname",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let cross_space_functions: Vec<(String, String, bool, Vec<String>, String)> =
            sqlx::query_as::<_, (String, String, bool, Vec<String>, String)>(
                "SELECT p.proname::text, \
                        pg_catalog.pg_get_function_identity_arguments(p.oid), \
                        p.prosecdef, COALESCE(p.proconfig, ARRAY[]::text[]), p.prosrc \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = current_schema() \
                   AND p.proname = ANY($1) \
                 ORDER BY p.proname",
            )
            .bind(
                [
                    "neha_due_wakeups",
                    "neha_pending_worker_cleanups",
                    "neha_channel_poll_candidates",
                ]
                .as_slice(),
            )
            .fetch_all(pool)
            .await
            .unwrap()
            .into_iter()
            .map(|(name, args, security_definer, config, source)| {
                (
                    name,
                    args,
                    security_definer,
                    config
                        .into_iter()
                        .map(|item| item.replace(schema, "<schema>"))
                        .collect(),
                    source.replace(schema, "<schema>"),
                )
            })
            .collect();
        let space_version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(pool)
                .await
                .unwrap();
        CatalogSnapshot {
            columns,
            constraints,
            indexes,
            rls,
            cross_space_functions,
            space_version,
        }
    }

    let fresh_snap = snapshot_catalog(&fresh_admin, &fresh_schema).await;
    let converged_snap = snapshot_catalog(&converged_admin, &converged_schema).await;
    assert_eq!(
        fresh_snap.cross_space_functions.len(),
        super::CROSS_SPACE_SCAN_FUNCTIONS.len(),
        "fresh baseline must install every additive cross-Space function"
    );
    for table in super::CROSS_SPACE_SCAN_TABLES {
        assert!(
            fresh_snap
                .rls
                .iter()
                .any(|row| { row.0 == table && row.1 == super::OWNER_CROSS_SPACE_SCAN_POLICY }),
            "fresh baseline must install the owner cross-Space policy on {table}"
        );
    }
    assert_eq!(
        fresh_snap, converged_snap,
        "fresh baseline fast path must match full convergence bidirectionally"
    );

    super::initialize(&fresh_admin).await.unwrap();
    let after_reinit = snapshot_catalog(&fresh_admin, &fresh_schema).await;
    assert_eq!(
        fresh_snap, after_reinit,
        "re-running initialize on a fresh baseline must be idempotent"
    );

    // Runtime schema admission must still fail closed when neha_runtime
    // lacks table privileges (matching information_schema privilege checks).
    crate::postgres::verify_schema_versions(&runtime)
        .await
        .unwrap();
    sqlx::query("REVOKE ALL ON TABLE file_scopes FROM neha_runtime")
        .execute(&fresh_admin)
        .await
        .unwrap();
    assert!(
        crate::postgres::verify_schema_versions(&runtime)
            .await
            .is_err(),
        "verify_schema_versions must reject tables inaccessible to neha_runtime"
    );

    converged_admin.close().await;
    let mut cleanup = sqlx::PgConnection::connect(&url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA {converged_schema} CASCADE"
    )))
    .execute(&mut cleanup)
    .await
    .unwrap();
    cleanup.close().await.unwrap();
    crate::postgres::drop_test_schema(&url, &fresh_schema)
        .await
        .unwrap();
}

#[test]
fn clean_table_btree_indexes_are_present_in_fresh_baseline() {
    // Every B-tree index in CLEAN_TABLE_BTREE_INDEXES must also appear in
    // FRESH_BASELINE_SQL so fresh baselines and expanded databases stay identical.
    for spec in super::CLEAN_TABLE_BTREE_INDEXES {
        assert!(
            super::FRESH_BASELINE_SQL.contains(spec.ddl),
            "FRESH_BASELINE_SQL missing clean index {}",
            spec.name
        );
    }
}

#[test]
fn valid_role_rejects_postgres_pseudo_roles_case_insensitively() {
    for allowed in [
        "neha_runtime",
        "neha_gateway",
        "_custom_role_1",
        "public_app",
    ] {
        assert!(super::valid_role(allowed), "{allowed} should be accepted");
    }
    for rejected in [
        "",
        "1bad",
        "bad-role",
        "bad;drop",
        "public",
        "PUBLIC",
        "Public",
        "none",
        "NONE",
        "None",
        "current_user",
        "CURRENT_USER",
        "Current_User",
        "session_user",
        "SESSION_USER",
        "current_role",
        "CURRENT_ROLE",
        "user",
        "USER",
        "User",
    ] {
        assert!(!super::valid_role(rejected), "{rejected} must be rejected");
    }
}

#[test]
fn space_isolation_expression_matcher_checks_exact_predicate() {
    assert!(super::matches_space_isolation_expr(
        "(space_id = neha_current_space_id())",
        "public",
    ));
    assert!(super::matches_space_isolation_expr(
        "((space_id = neha_current_space_id()))",
        "neha_s1",
    ));
    assert!(super::matches_space_isolation_expr(
        "(space_id = neha_s1.neha_current_space_id())",
        "neha_s1",
    ));
    assert!(super::matches_space_isolation_expr(
        "(space_id = \"my schema\".neha_current_space_id())",
        "my schema",
    ));
    for drifted in [
        "",
        "true",
        "(space_id = other_schema.neha_current_space_id())",
        "(space_id = neha_current_space_id()) OR true",
        "(space_id = neha_current_space_id() AND true)",
    ] {
        assert!(
            !super::matches_space_isolation_expr(drifted, "public"),
            "drifted predicate {drifted:?} must not match"
        );
    }
}

#[test]
fn fresh_baseline_space_tables_match_rls_catalog_exactly() {
    use std::collections::BTreeSet;

    let statements: Vec<&str> = super::FRESH_BASELINE_SQL
        .split(";\n")
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
        .collect();
    let mut baseline_tables: BTreeSet<String> = postgres_tables(&statements).into_keys().collect();
    assert!(
        baseline_tables.remove("neha_schema"),
        "FRESH_BASELINE_SQL must define neha_schema"
    );
    assert!(
        baseline_tables.remove("cluster_nodes"),
        "FRESH_BASELINE_SQL must define cluster_nodes"
    );
    let expected: BTreeSet<String> = SPACE_TABLES.iter().map(|t| (*t).to_owned()).collect();
    assert_eq!(
        baseline_tables, expected,
        "FRESH_BASELINE_SQL tables minus {{neha_schema, cluster_nodes}} must equal SPACE_TABLES"
    );
}

#[tokio::test]
async fn postgres_catalog_rls_and_schema_version_read_only_for_runtime_role() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    const CHILD_ENV: &str = "NEHA_TEST_CATALOG_RLS_RUNTIME_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "postgres_catalog_rls_and_schema_version_read_only_for_runtime_role",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .env("NEHA_TEST_DATABASE_URL", &url)
            .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
            .env_remove("NEHA_PG_GATEWAY_ROLE")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "catalog RLS/runtime child failed:\n{stdout}\n{stderr}"
        );
        return;
    }

    let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();

    // Re-apply production runtime grants so the test helper's broad
    // `GRANT ... ON ALL TABLES` does not mask production `neha_schema`
    // read-only tightening.
    {
        let mut admin_conn = admin.acquire().await.unwrap();
        super::grant_runtime_role(&mut admin_conn).await.unwrap();
        super::finalize_event_delete_guard(&mut admin_conn, true)
            .await
            .unwrap();
    }

    let rows: Vec<(String, bool, bool, i64)> = sqlx::query_as(
        "SELECT c.relname::text, c.relrowsecurity, c.relforcerowsecurity, \
                (SELECT COUNT(*) FROM pg_catalog.pg_policy p \
                 WHERE p.polrelid = c.oid \
                   AND p.polname = 'neha_space_isolation') \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p') \
           AND a.attname = 'space_id' \
           AND a.attnum > 0 \
           AND NOT a.attisdropped \
         ORDER BY c.relname",
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(
        rows.len(),
        SPACE_TABLES.len(),
        "every catalog table carrying space_id must belong to SPACE_TABLES"
    );
    for (table, enabled, forced, policy_count) in rows {
        assert!(
            enabled && forced,
            "table {table} must enable and force row-level security"
        );
        assert_eq!(
            policy_count, 1,
            "table {table} must carry exactly one neha_space_isolation policy"
        );
    }

    let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
        .fetch_one(&*runtime)
        .await
        .unwrap();
    assert_eq!(version, crate::schema::SCHEMA_VERSION);

    let err = sqlx::query("UPDATE neha_schema SET min_reader_version = 99")
        .execute(&*runtime)
        .await
        .expect_err("neha_runtime must not be able to UPDATE neha_schema");
    assert_eq!(
        err.as_database_error().and_then(|db| db.code()).as_deref(),
        Some("42501"),
        "expected SQLSTATE 42501 (insufficient_privilege), got: {err}"
    );

    runtime.close().await;
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_cross_space_scan_contract_for_non_superuser_owner() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    const CHILD_ENV: &str = "NEHA_TEST_CROSS_SPACE_CONTRACT_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "postgres_cross_space_scan_contract_for_non_superuser_owner",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .env("NEHA_TEST_DATABASE_URL", &url)
            .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
            .env_remove("NEHA_PG_GATEWAY_ROLE")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "cross-space contract child failed:\n{stdout}\n{stderr}"
        );
        return;
    }
    use sqlx::Connection as _;
    use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};

    let mut superuser = PgConnection::connect(&url).await.unwrap();
    let (is_super, can_create): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolcreaterole FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mut superuser)
            .await
            .unwrap();
    if !is_super || !can_create {
        eprintln!(
            "skipping PostgreSQL cross-space owner contract: the test role cannot create roles"
        );
        return;
    }
    neha_sql::postgres::ensure_test_runtime_role(&url, &mut superuser)
        .await
        .unwrap();
    // A NOSUPERUSER owner cannot create extensions; make the test
    // independent of which parallel test initializes the test database.
    let mut extension_tx = superuser.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(neha_sql::advisory_locks::SEARCH_EXTENSIONS_LOCK)
        .execute(&mut *extension_tx)
        .await
        .unwrap();
    for extension in ["pg_trgm", "btree_gin"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE EXTENSION IF NOT EXISTS {extension} SCHEMA public"
        )))
        .execute(&mut *extension_tx)
        .await
        .unwrap();
    }
    extension_tx.commit().await.unwrap();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let role = format!("neha_b2_owner_{suffix}");
    let schema = format!("neha_b2_{suffix}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN PASSWORD 'b2-owner' \
         NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE"
    )))
    .execute(&mut superuser)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema} AUTHORIZATION {role}"
    )))
    .execute(&mut superuser)
    .await
    .unwrap();
    let owner_options = url
        .parse::<PgConnectOptions>()
        .unwrap()
        .username(&role)
        .password("b2-owner")
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);
    let owner = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(owner_options)
        .await
        .unwrap();
    crate::postgres::initialize(&owner).await.unwrap();
    let (owner_super, owner_bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(
        !owner_super && !owner_bypass,
        "the schema owner must be a NOSUPERUSER NOBYPASSRLS role"
    );

    let space_a = neha::id::Id::new();
    let space_b = neha::id::Id::new();
    let connection_a = neha::id::Id::new();
    let connection_b = neha::id::Id::new();
    let user = neha::id::Id::new();
    let live_pod = uuid::Uuid::new_v4();
    let live_pod_text = live_pod.to_string();
    for (space, label) in [(space_a, "a"), (space_b, "b")] {
        let mut tx = owner.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        if label == "a" {
            sqlx::query(
                "INSERT INTO cluster_nodes \
                 (pod_id, pod_addr, last_heartbeat, draining, compute_pool) \
                 VALUES ($1, '127.0.0.1:7001', now(), false, 'default')",
            )
            .bind(live_pod)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO space_leases \
             (space_id, owner_id, owner_pod_id, fencing_token, heartbeat_at, draining) \
             VALUES ($1, NULL, $2, $3, now(), false)",
        )
        .bind(*space.as_uuid())
        .bind((label == "b").then_some(live_pod))
        .bind(if label == "a" { 5_i64 } else { 8_i64 })
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2)")
            .bind(*space.as_uuid())
            .bind(if label == "a" { 1_i64 } else { 2_i64 })
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_worker_cleanups (space_id, epoch, keep_data, created_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(*space.as_uuid())
        .bind(if label == "a" { 5_i64 } else { 7_i64 })
        .bind(label == "a")
        .bind(if label == "a" { 11_i64 } else { 22_i64 })
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO channel_connections \
             (space_id, id, user_id, channel_kind, target_bot_id, external_bot_id, \
              external_user_id, base_url, sync_cursor, last_context_token, last_inbound_at, \
              sync_mode, status, token_generation, paused_until, last_error, poller_pod_id, \
              poller_lease_until, created_at, updated_at) \
             VALUES ($1, $2, $3, 'weixin', NULL, $4, $5, 'http://127.0.0.1:1', $6, $7, NULL, \
                     'smart', $8, $9, $10, NULL, $11, $12, 1, 1)",
        )
        .bind(*space.as_uuid())
        .bind(if label == "a" {
            connection_a.to_string()
        } else {
            connection_b.to_string()
        })
        .bind(user.to_string())
        .bind(format!("secret-ext-bot-{label}"))
        .bind(format!("secret-ext-user-{label}"))
        .bind(format!("secret-cursor-{label}"))
        .bind(format!("secret-context-{label}"))
        .bind(if label == "a" { "active" } else { "paused" })
        .bind(if label == "a" { 4_i64 } else { 6_i64 })
        .bind((label == "b").then_some(99_i64))
        .bind((label == "a").then_some(live_pod_text.as_str()))
        .bind((label == "a").then_some(12345_i64))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    let runtime_options = url
        .parse::<PgConnectOptions>()
        .unwrap()
        .username("neha_runtime")
        .password("neha_runtime")
        .options([("search_path", format!("{schema},public"))])
        .statement_cache_capacity(0);
    let runtime = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(runtime_options)
        .await
        .unwrap();

    // ① Metadata: owner-only policies, SECURITY DEFINER functions with
    // fixed search_path and cross-space GUC, no PUBLIC EXECUTE, and no
    // host_spaces reference inside the Space-only functions.
    for table in super::CROSS_SPACE_SCAN_TABLES {
        let rows: Vec<(String, bool, bool, String, String)> = sqlx::query_as(
            "SELECT p.polcmd::text, p.polpermissive, (p.polroles = ARRAY[c.relowner]), \
                    pg_catalog.pg_get_userbyid(c.relowner)::text, \
                    COALESCE(pg_catalog.pg_get_expr(p.polqual, p.polrelid), '') \
             FROM pg_catalog.pg_policy p \
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = $1 \
               AND p.polname = $2",
        )
        .bind(table)
        .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
        .fetch_all(&owner)
        .await
        .unwrap();
        assert_eq!(
            rows.len(),
            1,
            "exactly one {table} owner cross-Space policy is installed"
        );
        let (cmd, permissive, owner_only, table_owner, qual) = &rows[0];
        assert_eq!(cmd, "r", "{table} owner policy is SELECT-only");
        assert!(*permissive, "{table} owner policy is permissive");
        assert!(*owner_only, "{table} owner policy targets only the owner");
        assert_eq!(table_owner, &role);
        assert!(
            super::matches_owner_cross_space_scan_expr(qual),
            "{table} owner policy predicate: {qual}"
        );
    }
    for signature in super::CROSS_SPACE_SCAN_FUNCTIONS {
        let row: Option<(bool, Vec<String>, String, String)> = sqlx::query_as(
            "SELECT p.prosecdef, COALESCE(p.proconfig, ARRAY[]::text[]), p.prosrc, \
                    pg_catalog.pg_get_function_result(p.oid) \
             FROM pg_catalog.pg_proc p \
             WHERE p.oid = pg_catalog.to_regprocedure( \
                   pg_catalog.quote_ident(current_schema()) || '.' || $1)",
        )
        .bind(signature)
        .fetch_optional(&owner)
        .await
        .unwrap();
        let (security_definer, config, source, result) =
            row.unwrap_or_else(|| panic!("missing cross-space function {signature}"));
        assert!(security_definer, "{signature} must be SECURITY DEFINER");
        assert!(
            config.iter().any(|item| {
                item.starts_with("search_path=")
                    && item.contains(&schema)
                    && item.contains("pg_catalog")
                    && item.contains("pg_temp")
            }),
            "{signature} fixed search_path: {config:?}"
        );
        let header_sets_guc = config.iter().any(|item| item == "neha.cross_space_scan=1");
        let body_sets_guc = source.contains("set_config('neha.cross_space_scan', '1', true)");
        assert!(
            header_sets_guc || body_sets_guc,
            "{signature} must activate the cross-space scan GUC: config={config:?}, source={source}"
        );
        assert!(
            !source.contains("host_spaces"),
            "{signature} must not reference host_spaces"
        );
        let expected_result = match signature {
            super::DUE_WAKEUPS_FUNCTION => "TABLE(space_id uuid)",
            super::PENDING_WORKER_CLEANUPS_FUNCTION => {
                "TABLE(space_id uuid, epoch bigint, keep_data boolean, current_epoch bigint)"
            }
            super::CHANNEL_POLL_CANDIDATES_FUNCTION => {
                "TABLE(space_id uuid, connection_id text, status text, paused_until bigint, poller_pod_id text, poller_lease_until bigint, token_generation bigint)"
            }
            other => panic!("unexpected signature {other}"),
        };
        assert_eq!(result, expected_result, "{signature} result shape");
        let grantees: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT CASE WHEN a.grantee = 0 \
                                   THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END \
             FROM pg_catalog.pg_proc p, \
                  aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
             WHERE p.oid = to_regprocedure(quote_ident(current_schema()) || '.' || $1) \
               AND a.privilege_type = 'EXECUTE'",
        )
        .bind(signature)
        .fetch_all(&owner)
        .await
        .unwrap();
        assert!(
            !grantees.iter().any(|grantee| grantee == "PUBLIC"),
            "{signature} must revoke PUBLIC EXECUTE: {grantees:?}"
        );
        assert!(
            grantees.iter().any(|grantee| grantee == "neha_runtime"),
            "{signature} must grant EXECUTE to neha_runtime: {grantees:?}"
        );
        assert!(
            grantees
                .iter()
                .all(|grantee| grantee == "neha_runtime" || grantee == &role),
            "{signature} must be executable only by its owner and runtime role: {grantees:?}"
        );
    }

    // ② FORCE RLS still blocks the owner without the function GUC and
    // blocks neha_runtime even when it sets the owner GUC itself.
    let mut owner_conn = owner.acquire().await.unwrap();
    for table in super::CROSS_SPACE_SCAN_TABLES {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut *owner_conn)
                .await
                .unwrap();
        assert_eq!(
            count, 0,
            "the NOSUPERUSER owner must be blocked by FORCE RLS on {table} without the GUC"
        );
    }
    drop(owner_conn);
    let mut owner_tx = owner.begin().await.unwrap();
    sqlx::query("SET LOCAL neha.cross_space_scan = '1'")
        .execute(&mut *owner_tx)
        .await
        .unwrap();
    for table in super::CROSS_SPACE_SCAN_TABLES {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut *owner_tx)
                .await
                .unwrap();
        assert_eq!(
            count, 2,
            "the owner cross-Space policy must expose every Space on {table}"
        );
    }
    owner_tx.rollback().await.unwrap();

    let mut runtime_conn = runtime.acquire().await.unwrap();
    sqlx::query("SET neha.cross_space_scan = '1'")
        .execute(&mut *runtime_conn)
        .await
        .unwrap();
    for table in super::CROSS_SPACE_SCAN_TABLES {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut *runtime_conn)
                .await
                .unwrap();
        assert_eq!(
            count, 0,
            "neha_runtime must still receive 0 rows from {table} after setting the owner GUC"
        );
    }
    sqlx::query("RESET neha.cross_space_scan")
        .execute(&mut *runtime_conn)
        .await
        .unwrap();
    drop(runtime_conn);

    // ③ The three functions return rows across Spaces as the runtime role.
    let due_live: Vec<String> =
        sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
            .fetch_all(&runtime)
            .await
            .unwrap();
    assert_eq!(
        due_live,
        vec![space_a.to_string()],
        "a live lease within the TTL hides its due wakeup"
    );
    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '30 seconds' WHERE pod_id = $1",
    )
    .bind(live_pod)
    .execute(&owner)
    .await
    .unwrap();
    let due_expired: Vec<String> =
        sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
            .fetch_all(&runtime)
            .await
            .unwrap();
    let mut due_expired = due_expired;
    due_expired.sort();
    let mut expected_due = vec![space_a.to_string(), space_b.to_string()];
    expected_due.sort();
    assert_eq!(
        due_expired, expected_due,
        "expired leases in both Spaces are due across the schema"
    );
    let due_long_ttl: Vec<String> =
        sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(45)")
            .fetch_all(&runtime)
            .await
            .unwrap();
    assert_eq!(
        due_long_ttl,
        vec![space_a.to_string()],
        "lease_ttl_secs is applied by the scanning function: a 45-second TTL keeps space B's 30-second-old owner live"
    );

    let cleanups: Vec<(String, i64, bool, i64)> = sqlx::query_as(
        "SELECT space_id::text, epoch, keep_data, current_epoch \
         FROM neha_pending_worker_cleanups()",
    )
    .fetch_all(&runtime)
    .await
    .unwrap();
    assert_eq!(cleanups.len(), 2);
    let cleanup_a = cleanups
        .iter()
        .find(|row| row.0 == space_a.to_string())
        .expect("Space A cleanup row");
    assert_eq!((cleanup_a.1, cleanup_a.2, cleanup_a.3), (5, true, 5));
    let cleanup_b = cleanups
        .iter()
        .find(|row| row.0 == space_b.to_string())
        .expect("Space B cleanup row");
    assert_eq!((cleanup_b.1, cleanup_b.2, cleanup_b.3), (7, false, 8));

    let candidates: Vec<ChannelCandidateRow> = sqlx::query_as(
        "SELECT space_id::text, connection_id, status, paused_until, \
                poller_pod_id, poller_lease_until, token_generation \
         FROM neha_channel_poll_candidates()",
    )
    .fetch_all(&runtime)
    .await
    .unwrap();
    assert_eq!(candidates.len(), 2);
    let candidate_a = candidates
        .iter()
        .find(|row| row.0 == space_a.to_string())
        .expect("Space A candidate row");
    assert_eq!(candidate_a.1, connection_a.to_string());
    assert_eq!(candidate_a.2, "active");
    assert_eq!(candidate_a.3, None);
    assert_eq!(candidate_a.4.as_deref(), Some(live_pod_text.as_str()));
    assert_eq!(candidate_a.5, Some(12345));
    assert_eq!(candidate_a.6, 4);
    let candidate_b = candidates
        .iter()
        .find(|row| row.0 == space_b.to_string())
        .expect("Space B candidate row");
    assert_eq!(candidate_b.1, connection_b.to_string());
    assert_eq!(candidate_b.2, "paused");
    assert_eq!(candidate_b.3, Some(99));
    assert_eq!(candidate_b.4, None);
    assert_eq!(candidate_b.5, None);
    assert_eq!(candidate_b.6, 6);
    let rendered = format!("{candidates:?}");
    for secret in [
        "secret-cursor-",
        "secret-context-",
        "secret-ext-bot-",
        "secret-ext-user-",
    ] {
        assert!(
            !rendered.contains(secret),
            "neha_channel_poll_candidates must not return sensitive column {secret}"
        );
    }

    // ③b Calling the PL/pgSQL functions inside an owner transaction must
    // restore `neha.cross_space_scan` on normal return and after a
    // rolled-back savepoint so direct unscoped owner queries stay closed.
    let mut owner_tx = owner.begin().await.unwrap();
    let owner_due: Vec<String> =
        sqlx::query_scalar("SELECT space_id::text FROM neha_due_wakeups(15)")
            .fetch_all(&mut *owner_tx)
            .await
            .unwrap();
    assert_eq!(owner_due, vec![space_a.to_string(), space_b.to_string()]);
    let leaked_after_call: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
        .fetch_one(&mut *owner_tx)
        .await
        .unwrap();
    assert_eq!(
        leaked_after_call, 0,
        "owner transaction must not retain neha.cross_space_scan after normal return"
    );
    sqlx::query("SAVEPOINT sp_guc_test")
        .execute(&mut *owner_tx)
        .await
        .unwrap();
    let _ = sqlx::query("SELECT set_config('neha.cross_space_scan', '1', true), 1 / 0")
        .execute(&mut *owner_tx)
        .await
        .expect_err("division by zero aborts the savepoint");
    sqlx::query("ROLLBACK TO SAVEPOINT sp_guc_test")
        .execute(&mut *owner_tx)
        .await
        .unwrap();
    let leaked_after_savepoint: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_leases")
        .fetch_one(&mut *owner_tx)
        .await
        .unwrap();
    assert_eq!(
        leaked_after_savepoint, 0,
        "rolling back a savepoint must revert transaction-local neha.cross_space_scan"
    );
    owner_tx.rollback().await.unwrap();

    // ④ Reinstalling policies/functions and grants is idempotent and keeps
    // the owner policy identities intact.
    async fn cross_space_oids(pool: &sqlx::PgPool) -> (Vec<(String, i64)>, Vec<(String, i64)>) {
        let policies: Vec<(String, i64)> = sqlx::query_as(
            "SELECT c.relname::text, p.oid::bigint \
             FROM pg_catalog.pg_policy p \
             JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND p.polname = $1 \
             ORDER BY c.relname",
        )
        .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
        .fetch_all(pool)
        .await
        .unwrap();
        let functions: Vec<(String, i64)> = sqlx::query_as(
            "SELECT p.proname::text, p.oid::bigint \
             FROM pg_catalog.pg_proc p \
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = current_schema() \
               AND p.proname = ANY($1) \
             ORDER BY p.proname",
        )
        .bind(
            [
                "neha_due_wakeups",
                "neha_pending_worker_cleanups",
                "neha_channel_poll_candidates",
            ]
            .as_slice(),
        )
        .fetch_all(pool)
        .await
        .unwrap();
        (policies, functions)
    }
    let (policy_before, function_before) = cross_space_oids(&owner).await;
    assert_eq!(policy_before.len(), 4);
    assert_eq!(function_before.len(), 3);
    let mut owner_conn = owner.acquire().await.unwrap();
    super::ensure_cross_space_scan(&mut owner_conn)
        .await
        .unwrap();
    super::ensure_cross_space_scan(&mut owner_conn)
        .await
        .unwrap();
    super::grant_runtime_role(&mut owner_conn).await.unwrap();
    super::grant_runtime_role(&mut owner_conn).await.unwrap();
    drop(owner_conn);
    let (policy_after, function_after) = cross_space_oids(&owner).await;
    assert_eq!(
        policy_before, policy_after,
        "idempotent reinstall must not recreate owner policies"
    );
    assert_eq!(
        function_before, function_after,
        "idempotent reinstall must keep function OIDs"
    );

    owner.close().await;
    runtime.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut superuser)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&mut superuser)
        .await
        .unwrap();
    superuser.close().await.unwrap();
}

#[tokio::test]
async fn postgres_cross_space_scan_reinstall_is_idempotent_and_skips_locked_policy_ddl() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (_runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let policies_before: Vec<(String, i64)> = sqlx::query_as(
        "SELECT c.relname::text, p.oid::bigint \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() AND p.polname = $1 \
         ORDER BY c.relname",
    )
    .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(policies_before.len(), 4);
    let functions_before: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.proname::text, p.oid::bigint \
         FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = current_schema() AND p.proname = ANY($1) \
         ORDER BY p.proname",
    )
    .bind(
        [
            "neha_due_wakeups",
            "neha_pending_worker_cleanups",
            "neha_channel_poll_candidates",
        ]
        .as_slice(),
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(functions_before.len(), 3);

    let mut lock = admin.begin().await.unwrap();
    sqlx::query(
        "LOCK TABLE channel_connections, space_leases, space_next_wakeups, \
                    space_worker_cleanups IN ACCESS SHARE MODE",
    )
    .execute(&mut *lock)
    .await
    .unwrap();
    let mut connection = admin.acquire().await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        super::ensure_cross_space_scan(&mut connection),
    )
    .await
    .expect("an idempotent reinstall must not take locks that conflict with readers")
    .unwrap();
    drop(connection);
    lock.rollback().await.unwrap();

    let policies_after: Vec<(String, i64)> = sqlx::query_as(
        "SELECT c.relname::text, p.oid::bigint \
         FROM pg_catalog.pg_policy p \
         JOIN pg_catalog.pg_class c ON c.oid = p.polrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() AND p.polname = $1 \
         ORDER BY c.relname",
    )
    .bind(super::OWNER_CROSS_SPACE_SCAN_POLICY)
    .fetch_all(&admin)
    .await
    .unwrap();
    let functions_after: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.proname::text, p.oid::bigint \
         FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = current_schema() AND p.proname = ANY($1) \
         ORDER BY p.proname",
    )
    .bind(
        [
            "neha_due_wakeups",
            "neha_pending_worker_cleanups",
            "neha_channel_poll_candidates",
        ]
        .as_slice(),
    )
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(
        policies_before, policies_after,
        "matching owner policies are left in place"
    );
    assert_eq!(
        functions_before, functions_after,
        "function replacement keeps the installed function identities"
    );
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn postgres_gateway_role_fast_path_detects_policy_expression_drift() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let gw_role = format!("neha_gw_probe_{}", uuid::Uuid::new_v4().simple());
    let mut tx = admin.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {gw_role}")))
        .execute(&mut *tx)
        .await
        .unwrap();
    super::grant_gateway_role_for(&mut tx, &gw_role)
        .await
        .unwrap();
    assert!(
        super::gateway_role_converged(&mut tx, &gw_role)
            .await
            .unwrap(),
        "freshly granted gateway role must satisfy convergence fast path"
    );

    sqlx::query("ALTER POLICY neha_gateway_routing ON space_leases USING (false)")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        !super::gateway_role_converged(&mut tx, &gw_role)
            .await
            .unwrap(),
        "drifted neha_gateway_routing USING expression must fail convergence fast path"
    );

    super::grant_gateway_role_for(&mut tx, &gw_role)
        .await
        .unwrap();
    assert!(
        super::gateway_role_converged(&mut tx, &gw_role)
            .await
            .unwrap(),
        "re-granting gateway role restores the USING (true) policy"
    );
    tx.rollback().await.unwrap();

    admin.close().await;
    runtime.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

/// A schema 81 Space with a pre-policy Computer row upgrades to schema 82
/// through the owner-side upgrade and expand paths, adding both application
/// policy columns while leaving the row's policy unset.
#[tokio::test]
async fn upgrades_a_v81_database_to_v82_with_application_policy_columns() {
    use neha::id::Id;

    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let admin = crate::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let space = Id::new();
    {
        let mut connection = admin.acquire().await.unwrap();
        for column in ["app_grants_json", "require_foreground_consent"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE computers DROP COLUMN {column}"
            )))
            .execute(&mut *connection)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 81, min_reader_version = 81")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(
            !super::v82_schema_present(&mut connection).await.unwrap(),
            "a schema 81 source has no application policy columns"
        );
    }
    // A schema-81 writer inserts a Computer without the new columns.
    {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&admin, space)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO computers \
             (space_id, computer_id, owner_id, kind, workspace, name, sharing, is_space) \
             VALUES ($1, 'legacy-computer', 'owner', 'local', '/tmp', 'Laptop', 'shared', 0)",
        )
        .bind(*space.as_uuid())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let mut connection = admin.acquire().await.unwrap();
    super::upgrade_space_tables_in_tx(&mut connection)
        .await
        .unwrap();
    assert!(super::v82_schema_present(&mut connection).await.unwrap());
    assert!(super::v83_schema_present(&mut connection).await.unwrap());
    assert!(super::v84_schema_present(&mut connection).await.unwrap());
    assert!(super::v86_schema_present(&mut connection).await.unwrap());
    assert!(super::v87_schema_present(&mut connection).await.unwrap());
    // The explicit expand path also installs them idempotently.
    super::expand_space_in_tx(&mut connection).await.unwrap();
    assert!(super::v82_schema_present(&mut connection).await.unwrap());
    let row: (Option<String>, Option<i32>) = sqlx::query_as(
        "SELECT app_grants_json, require_foreground_consent FROM computers \
         WHERE space_id = $1 AND computer_id = 'legacy-computer'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(
        row,
        (None, None),
        "the upgrade preserves the Computer row and leaves the application policy unset"
    );
    drop(connection);
    runtime.close().await;
    admin.close().await;
    crate::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

/// Per-release PostgreSQL upgrade fixture: an authentic N-2 or N-1 Space
/// (the supported rolling window) upgrades through the rollout object chain,
/// then opens and hydrates Hot `State` from its canonical tables at `last_seq`
/// without replaying events.
#[tokio::test]
async fn postgres_per_release_upgrades_open_and_hydrate() {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use serde_json::json;
    use std::sync::Arc;

    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    for release in [
        OLDEST_SUPPORTED_SPACE_VERSION,
        OLDEST_SUPPORTED_SPACE_VERSION + 1,
    ] {
        let (runtime, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let admin = crate::postgres::test_admin_pool(&url, &schema)
            .await
            .unwrap();
        let space = Id::new();
        let record = Arc::new(
            crate::store::postgres::PostgresStore::open((*runtime).clone(), space)
                .await
                .unwrap(),
        );
        let projected = crate::store::ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        // Simulate the previous release's reader gate before appending so its
        // writer persists the legacy markers the upgraded Space must retain.
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2) \
             ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(*space.as_uuid())
        .bind(release.to_string())
        .execute(&admin)
        .await
        .unwrap();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let message = Id::new();
        let task = Id::new();
        projected
            .append(crate::store::AppendRequest::new(
                Id::new(),
                format!("per-release:{release}"),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp/per-release"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Release"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": group, "text": "release"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task, "group": group, "root_message": message, "owner": owner, "state": "ready"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let marker_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM meta WHERE space_id = $1 AND key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .bind(*space.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
        let expected_markers =
            if release < neha_record::projection::MARKER_RETIREMENT_SCHEMA_VERSION {
                3
            } else {
                0
            };
        assert_eq!(
            marker_count, expected_markers,
            "the previous release keeps the legacy markers only while they are read"
        );
        let expected = projected.shared_state().read().unwrap().clone();
        drop(projected);
        Arc::try_unwrap(record)
            .ok()
            .expect("the projected record is unshared")
            .close()
            .await
            .unwrap();

        let mut connection = admin.acquire().await.unwrap();
        let mut statements = Vec::new();
        if release < 79 {
            statements.push(
                "ALTER TABLE computer_workspace_archives \
                 DROP COLUMN IF EXISTS multipart_upload_id"
                    .to_owned(),
            );
        }
        if release < neha::schema::SPACE_LIMITS_SCHEMA_VERSION {
            statements
                .push("ALTER TABLE space_settings DROP COLUMN IF EXISTS limits_json".to_owned());
        }
        if release < neha::schema::TASK_STATUS_HONESTY_SCHEMA_VERSION {
            statements.push("ALTER TABLE tasks DROP COLUMN IF EXISTS state_reason".to_owned());
            statements
                .push("ALTER TABLE tasks DROP COLUMN IF EXISTS state_history_json".to_owned());
        }
        if release < neha::schema::COMPUTER_APP_POLICY_SCHEMA_VERSION {
            statements
                .push("ALTER TABLE computers DROP COLUMN IF EXISTS app_grants_json".to_owned());
            statements.push(
                "ALTER TABLE computers DROP COLUMN IF EXISTS require_foreground_consent".to_owned(),
            );
        }
        if release < neha::schema::DEFERRED_WAKES_SCHEMA_VERSION {
            statements.push("DROP TABLE IF EXISTS deferred_wakes".to_owned());
        }
        if release < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION {
            statements.extend([
                "DROP INDEX IF EXISTS threads_group_archived_activity".to_owned(),
                "DROP INDEX IF EXISTS tasks_group_archived".to_owned(),
                "ALTER TABLE threads DROP COLUMN IF EXISTS archived_at".to_owned(),
                "ALTER TABLE tasks DROP COLUMN IF EXISTS archived_at".to_owned(),
                "ALTER TABLE tasks DROP COLUMN IF EXISTS state_changed_at".to_owned(),
            ]);
        }
        if release < neha::schema::MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION {
            statements
                .push("ALTER TABLE mcps DROP COLUMN IF EXISTS user_oauth_clients_json".to_owned());
        }
        if release < neha::schema::WORK_PLAN_SCHEMA_VERSION {
            statements.extend([
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_json".to_owned(),
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_updated_at".to_owned(),
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_updated_by".to_owned(),
                "ALTER TABLE chats DROP COLUMN IF EXISTS work_plan_json".to_owned(),
                "ALTER TABLE chats DROP COLUMN IF EXISTS work_plan_updated_at".to_owned(),
            ]);
        }
        for statement in statements {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(release)
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = $1 WHERE space_id = $2 AND key = 'min_reader_version'",
        )
        .bind(release.to_string())
        .bind(*space.as_uuid())
        .execute(&mut *connection)
        .await
        .unwrap();

        super::expand_space_in_tx_for(&mut connection, Some("neha_runtime"))
            .await
            .unwrap();
        super::ensure_concurrent_space_indexes(&mut connection)
            .await
            .unwrap();
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
            .bind(crate::schema::SCHEMA_VERSION)
            .bind(release)
            .execute(&mut *connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        admin.close().await;

        let record = Arc::new(
            crate::store::postgres::PostgresStore::open((*runtime).clone(), space)
                .await
                .unwrap(),
        );
        let projected = crate::store::ProjectedStore::open_with_clock(
            record.clone(),
            std::sync::Arc::new(crate::store::SystemClock),
        )
        .await
        .unwrap();
        neha_record::entities::verify_hot_state_parity(
            &projected.shared_state().read().unwrap(),
            &expected,
        )
        .unwrap();
        assert_eq!(projected.seq().as_i64(), 7);
        drop(projected);
        Arc::try_unwrap(record)
            .ok()
            .expect("the reopened record is unshared")
            .close()
            .await
            .unwrap();
        runtime.close().await;
        crate::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
