//! PostgreSQL schema 54 zero-downtime physical rename bridge (`proj_*` -> clean).
//!
//! During rolling upgrades from schema 52/53 to schema 54, N-1/N-2 Pods still
//! read and write the 14 legacy `proj_*` tables (including `proj_runs.actions_json`)
//! while schema 54 Pods read and write the 14 clean canonical tables (without
//! `runs.actions_json`).
//!
//! The 4-phase `--expand` protocol keeps both table sets consistent without
//! taking long locks or dropping writes:
//! 1. **TX 1** ([`install_v54_expand_forward_bridge_in_tx`]): clean tables exist
//!    (PK-only during bridge activation) with forced RLS and runtime grants;
//!    attach 14 `AFTER INSERT/UPDATE/DELETE` forward triggers (`proj_* -> clean`)
//!    and, until Phase 4 completes, an owner-only `_neha_v54_delete_log` + 14
//!    `AFTER DELETE/UPDATE` delete-log triggers on `proj_*`.
//! 2. **Autocommit** ([`backfill_v54_renamed_tables`]): keyset-paginated 5,000-row
//!    per-Space backfill (`proj_* -> clean` with `ON CONFLICT DO NOTHING` and
//!    deadlock retry), followed by `_neha_v54_delete_log` replay under
//!    `REPEATABLE READ` (retrying `40001`/`40P01`) guarded by `AND NOT EXISTS`
//!    against `proj_*`.
//! 3. **Autocommit** (`ensure_concurrent_space_indexes`): builds all 56 clean
//!    table indexes (`CONCURRENTLY`, recovering any `indisvalid = false` leftovers).
//! 4. **TX 2** ([`finalize_v54_expand_mirror`]): drops the 14 delete-log triggers
//!    on `proj_*` FIRST (`DROP TRIGGER` takes `ACCESS EXCLUSIVE` on `proj_*`,
//!    matching live N-1 `proj_* -> clean` lock order and quiescing writes),
//!    drains any final `_neha_v54_delete_log` rows, drops `_neha_v54_delete_log`
//!    plus the delete-log functions, attaches all 14 reverse triggers
//!    (`CREATE TRIGGER` / `ENABLE TRIGGER` takes `SHARE ROW EXCLUSIVE` on clean
//!    tables, supplying `'[]'` for `proj_runs.actions_json`), and revokes
//!    `EXECUTE` on all v54 trigger functions from `PUBLIC` and the runtime role
//!    (wrapped in `40P01` retry).
//!
//! During `--contract` (once `old_active_nodes == 0` and all clean indexes are
//! valid): drop reverse triggers on clean tables FIRST
//! ([`drop_v54_mirror_triggers_for_contract`]), then drop all retired tables
//! including the 14 `proj_*` tables, then drop all mirror functions
//! ([`drop_v54_mirror_functions_for_contract`]).

use std::collections::HashMap;
use std::time::Duration;

use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::schema::{
    column_exists, configured_runtime_role, current_schema_name, existing_table_count,
    existing_tables, quote_pg_identifier,
};
use crate::schema::SchemaError;

pub(super) const V54_DELETE_LOG_TABLE: &str = "_neha_v54_delete_log";
const V54_DELETE_LOG_SEQ: &str = "_neha_v54_delete_log_id_seq";
const V54_FORWARD_TRIGGER_NAME: &str = "neha_v54_mirror_to_clean";
const V54_REVERSE_TRIGGER_NAME: &str = "neha_v54_mirror_to_proj";
const V54_DELETE_LOG_TRIGGER_NAME: &str = "neha_v54_backfill_delete_log";
const V54_BACKFILL_BATCH_SIZE: i64 = 5_000;
const V54_DEADLOCK_MAX_ATTEMPTS: usize = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum V54PrimaryKey {
    Text1(&'static str),
    Text2(&'static str, &'static str),
    Text3(&'static str, &'static str, &'static str),
    TextInt(&'static str, &'static str),
    TextBigInt(&'static str, &'static str),
}

impl V54PrimaryKey {
    pub(super) fn non_space_columns(self) -> Vec<&'static str> {
        match self {
            Self::Text1(a) => vec![a],
            Self::Text2(a, b) | Self::TextInt(a, b) | Self::TextBigInt(a, b) => vec![a, b],
            Self::Text3(a, b, c) => vec![a, b, c],
        }
    }

    fn pk_columns_with_space(self) -> Vec<&'static str> {
        let mut cols = Vec::with_capacity(4);
        cols.push("space_id");
        cols.extend(self.non_space_columns());
        cols
    }

    fn old_pk_match(self) -> String {
        self.pk_columns_with_space()
            .into_iter()
            .map(|c| format!("{c} = OLD.{c}"))
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn pk_changed_cond(self) -> String {
        self.pk_columns_with_space()
            .into_iter()
            .map(|c| format!("OLD.{c} IS DISTINCT FROM NEW.{c}"))
            .collect::<Vec<_>>()
            .join(" OR ")
    }

    fn old_delete_log_values(self) -> String {
        match self {
            Self::Text1(k1) => format!("OLD.{k1}, NULL, NULL, NULL"),
            Self::Text2(k1, k2) => format!("OLD.{k1}, OLD.{k2}, NULL, NULL"),
            Self::Text3(k1, k2, k3) => format!("OLD.{k1}, OLD.{k2}, NULL, OLD.{k3}"),
            Self::TextInt(k1, k2) => format!("OLD.{k1}, NULL, OLD.{k2}::BIGINT, NULL"),
            Self::TextBigInt(k1, k2) => format!("OLD.{k1}, NULL, OLD.{k2}, NULL"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct V54TableSpec {
    pub legacy: &'static str,
    pub clean: &'static str,
    pub pk: V54PrimaryKey,
    pub clean_columns: &'static [&'static str],
    /// Extra NOT NULL column present only on the legacy `proj_*` table when
    /// reverse-mirroring from the clean table (`proj_runs.actions_json`).
    pub legacy_extra_column: Option<(&'static str, &'static str)>,
}

pub(super) const V54_LEGACY_TABLES: [&str; 14] = [
    "proj_messages",
    "proj_threads",
    "proj_files",
    "proj_file_scopes",
    "proj_runs",
    "proj_run_actions",
    "proj_approvals",
    "proj_questions",
    "proj_pages",
    "proj_page_versions",
    "proj_compactions",
    "proj_tasks",
    "proj_standing_firings",
    "proj_group_bot_activity",
];

pub(super) const V54_CLEAN_TABLES: [&str; 14] = [
    "messages",
    "threads",
    "files",
    "file_scopes",
    "runs",
    "run_actions",
    "approvals",
    "questions",
    "pages",
    "page_versions",
    "compactions",
    "tasks",
    "standing_firings",
    "group_bot_activity",
];

pub(super) const V54_TABLES: [V54TableSpec; 14] = [
    V54TableSpec {
        legacy: "proj_messages",
        clean: "messages",
        pk: V54PrimaryKey::Text1("message_id"),
        clean_columns: &[
            "space_id",
            "message_id",
            "chat_id",
            "thread_id",
            "run_id",
            "author",
            "acting_id",
            "text",
            "text_folded",
            "file_id",
            "card_json",
            "at",
            "seq",
            "reply_to_id",
            "handoff_json",
            "runs_json",
            "mentions_json",
            "all_bots",
            "compacted",
            "compacted_summary",
            "automation_json",
            "bot_id",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_threads",
        clean: "threads",
        pk: V54PrimaryKey::Text1("thread_id"),
        clean_columns: &[
            "space_id",
            "thread_id",
            "group_id",
            "author",
            "preview",
            "card_kind",
            "file_id",
            "created",
            "created_seq",
            "reply_count",
            "latest_json",
            "participants_json",
            "last_activity",
            "last_activity_seq",
            "last_run_status",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_files",
        clean: "files",
        pk: V54PrimaryKey::Text1("file_id"),
        clean_columns: &[
            "space_id",
            "file_id",
            "chat_id",
            "name",
            "name_folded",
            "media_type",
            "sha256",
            "size",
            "author",
            "acting_id",
            "at",
            "seq",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_file_scopes",
        clean: "file_scopes",
        pk: V54PrimaryKey::Text2("chat_id", "file_id"),
        clean_columns: &[
            "space_id",
            "chat_id",
            "file_id",
            "name",
            "name_folded",
            "media_type",
            "sha256",
            "size",
            "author",
            "acting_id",
            "at",
            "seq",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_runs",
        clean: "runs",
        pk: V54PrimaryKey::Text1("run_id"),
        clean_columns: &[
            "space_id",
            "run_id",
            "chat_id",
            "thread_id",
            "bot_id",
            "acting_id",
            "command_id",
            "message_id",
            "origin",
            "quiet",
            "standing_work_id",
            "standing_scheduled_at",
            "standing_command",
            "standing_interval",
            "standing_generation",
            "standing_manual",
            "status",
            "started_at",
            "started_seq",
            "seq",
            "usage_seq",
            "reply_id",
            "error",
            "approval_id",
            "vault_request_id",
            "question_id",
            "cwd",
            "cwd_writable",
            "computer_id",
            "access_json",
            "usage_uncached_input",
            "usage_cache_read",
            "usage_cache_write",
            "usage_output",
            "usage_reasoning",
            "steps_json",
            "plan_json",
            "waiting_json",
            "subagent",
            "subagent_title",
            "subagent_parent",
            "input",
            "result",
            "delivered",
            "tainted",
        ],
        legacy_extra_column: Some(("actions_json", "'[]'")),
    },
    V54TableSpec {
        legacy: "proj_run_actions",
        clean: "run_actions",
        pk: V54PrimaryKey::Text1("action_id"),
        clean_columns: &[
            "space_id",
            "action_id",
            "run_id",
            "step",
            "seq",
            "tool",
            "arguments_json",
            "server_id",
            "computer_id",
            "skill_id",
            "script",
            "script_sha256",
            "finished",
            "status",
            "output",
            "shell_json",
            "truncated",
            "omitted_bytes",
            "error",
            "image_sha256",
            "screenshot_generation",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_approvals",
        clean: "approvals",
        pk: V54PrimaryKey::Text1("approval_id"),
        clean_columns: &[
            "space_id",
            "approval_id",
            "run_id",
            "chat_id",
            "bot_id",
            "action_id",
            "tool",
            "summary",
            "reason",
            "decided",
            "expired",
            "expires_at",
            "seq",
            "handoff",
            "card_json",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_questions",
        clean: "questions",
        pk: V54PrimaryKey::Text1("question_id"),
        clean_columns: &[
            "space_id",
            "question_id",
            "message_id",
            "run_id",
            "chat_id",
            "bot_id",
            "acting_id",
            "step",
            "call",
            "input_json",
            "decision_json",
            "answer_id",
            "expired",
            "closed",
            "expires_at",
            "seq",
            "call_index",
            "answer_app_context_seq",
            "answer_app_context_json",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_pages",
        clean: "pages",
        pk: V54PrimaryKey::Text1("page_id"),
        clean_columns: &[
            "space_id",
            "page_id",
            "chat_id",
            "owner_id",
            "bot_id",
            "title",
            "access",
            "read_only",
            "current_version",
            "media_type",
            "size",
            "sha256",
            "created",
            "updated",
            "seq",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_page_versions",
        clean: "page_versions",
        pk: V54PrimaryKey::TextInt("page_id", "version"),
        clean_columns: &[
            "space_id",
            "page_id",
            "version",
            "media_type",
            "size",
            "sha256",
            "at",
            "seq",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_compactions",
        clean: "compactions",
        pk: V54PrimaryKey::Text3("chat_id", "thread_key", "bot_id"),
        clean_columns: &[
            "space_id",
            "chat_id",
            "thread_id",
            "thread_key",
            "bot_id",
            "up_to_seq",
            "summary",
            "seq",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_tasks",
        clean: "tasks",
        pk: V54PrimaryKey::Text1("task_id"),
        clean_columns: &[
            "space_id",
            "task_id",
            "group_id",
            "root_message_id",
            "thread_id",
            "owner_id",
            "assignee_id",
            "state",
            "active_run_id",
            "claimed_by_id",
            "created",
            "changed_seq",
            "tags_json",
            "needs_json",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_standing_firings",
        clean: "standing_firings",
        pk: V54PrimaryKey::TextBigInt("work_id", "scheduled_at"),
        clean_columns: &[
            "space_id",
            "work_id",
            "scheduled_at",
            "fired_at",
            "seq",
            "outcome_json",
            "run_id",
            "run_status",
            "run_error",
        ],
        legacy_extra_column: None,
    },
    V54TableSpec {
        legacy: "proj_group_bot_activity",
        clean: "group_bot_activity",
        pk: V54PrimaryKey::Text2("group_id", "bot_id"),
        clean_columns: &[
            "space_id",
            "group_id",
            "bot_id",
            "last_message_id",
            "last_seq",
        ],
        legacy_extra_column: None,
    },
];

fn spec_by_clean_name(clean: &str) -> Option<&'static V54TableSpec> {
    V54_TABLES.iter().find(|spec| spec.clean == clean)
}

fn forward_fn_name(clean: &str) -> String {
    format!("neha_v54_fn_to_clean_{clean}")
}

fn reverse_fn_name(clean: &str) -> String {
    format!("neha_v54_fn_to_proj_{clean}")
}

fn delete_log_fn_name(clean: &str) -> String {
    format!("neha_v54_fn_del_log_{clean}")
}

async fn raw_table_exists_raw(
    connection: &mut PgConnection,
    table: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = $1 \
           AND c.relkind IN ('r', 'p'))",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await
}

/// Checks whether a table exists in `current_schema()` regardless of runtime
/// privileges (used for internal staging and legacy pre-contract detection).
pub(super) async fn raw_table_exists(
    connection: &mut PgConnection,
    table: &str,
) -> Result<bool, SchemaError> {
    raw_table_exists_raw(connection, table)
        .await
        .map_err(crate::schema::schema_database)
}

async fn raw_existing_tables(
    connection: &mut PgConnection,
    tables: &[&str],
) -> Result<Vec<String>, SchemaError> {
    sqlx::query_scalar(
        "SELECT c.relname::text \
         FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND c.relkind IN ('r', 'p')",
    )
    .bind(tables)
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)
}

/// Maps `(table_name, trigger_name) -> is_enabled` (`t.tgenabled <> 'D'`) for
/// all schema 54 mirror and delete-log triggers in `current_schema()`.
async fn existing_v54_triggers_raw(
    connection: &mut PgConnection,
) -> Result<HashMap<(String, String), bool>, sqlx::Error> {
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT c.relname::text, t.tgname::text, (t.tgenabled <> 'D') \
         FROM pg_catalog.pg_trigger t \
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND NOT t.tgisinternal \
           AND t.tgname IN ($1, $2, $3)",
    )
    .bind(V54_FORWARD_TRIGGER_NAME)
    .bind(V54_REVERSE_TRIGGER_NAME)
    .bind(V54_DELETE_LOG_TRIGGER_NAME)
    .fetch_all(&mut *connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(table, trigger, enabled)| ((table, trigger), enabled))
        .collect())
}

async fn existing_v54_triggers(
    connection: &mut PgConnection,
) -> Result<HashMap<(String, String), bool>, SchemaError> {
    existing_v54_triggers_raw(connection)
        .await
        .map_err(crate::schema::schema_database)
}

fn trigger_enabled(triggers: &HashMap<(String, String), bool>, table: &str, trigger: &str) -> bool {
    triggers.get(&(table.to_owned(), trigger.to_owned())) == Some(&true)
}

fn all_reverse_triggers_installed(
    existing_legacy: &[String],
    triggers: &HashMap<(String, String), bool>,
) -> bool {
    !existing_legacy.is_empty()
        && V54_TABLES
            .iter()
            .filter(|spec| existing_legacy.iter().any(|name| name == spec.legacy))
            .all(|spec| trigger_enabled(triggers, spec.clean, V54_REVERSE_TRIGGER_NAME))
}

fn mirror_function_ddl(
    quoted_schema: &str,
    fn_name: &str,
    target_table: &str,
    spec: &V54TableSpec,
    include_legacy_extra: bool,
) -> String {
    let pk_cols = spec.pk.pk_columns_with_space();
    let pk_list = pk_cols.join(", ");
    let old_pk_match = spec.pk.old_pk_match();
    let pk_changed_cond = spec.pk.pk_changed_cond();

    let mut insert_cols: Vec<&str> = spec.clean_columns.to_vec();
    let mut values_exprs: Vec<String> = spec
        .clean_columns
        .iter()
        .map(|col| format!("NEW.{col}"))
        .collect();
    let mut update_sets: Vec<String> = spec
        .clean_columns
        .iter()
        .filter(|col| !pk_cols.contains(col))
        .map(|col| format!("{col} = EXCLUDED.{col}"))
        .collect();

    if include_legacy_extra && let Some((extra_col, literal)) = spec.legacy_extra_column {
        insert_cols.push(extra_col);
        values_exprs.push(literal.to_owned());
        update_sets.push(format!("{extra_col} = {literal}"));
    }

    let insert_cols_sql = insert_cols.join(", ");
    let values_sql = values_exprs.join(", ");
    let updates_sql = update_sets.join(", ");

    format!(
        "CREATE OR REPLACE FUNCTION {quoted_schema}.{fn_name}() \
         RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {quoted_schema}, pg_catalog, pg_temp \
         AS $neha$ \
         DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
           row_space UUID; \
         BEGIN \
           IF pg_catalog.pg_trigger_depth() > 1 THEN \
             RETURN NULL; \
           END IF; \
           IF TG_OP = 'DELETE' THEN \
             row_space := OLD.space_id; \
             IF (scoped IS NOT NULL AND scoped IS DISTINCT FROM row_space) \
                OR (current_user IS DISTINCT FROM session_user \
                    AND (scoped IS NULL OR scoped IS DISTINCT FROM row_space)) THEN \
               RAISE EXCEPTION 'neha_v54_mirror: transaction Space scope mismatch'; \
             END IF; \
             DELETE FROM {quoted_schema}.{target_table} WHERE {old_pk_match}; \
             RETURN NULL; \
           END IF; \
           row_space := NEW.space_id; \
           IF (scoped IS NOT NULL AND scoped IS DISTINCT FROM row_space) \
              OR (current_user IS DISTINCT FROM session_user \
                  AND (scoped IS NULL OR scoped IS DISTINCT FROM row_space)) THEN \
             RAISE EXCEPTION 'neha_v54_mirror: transaction Space scope mismatch'; \
           END IF; \
           IF TG_OP = 'UPDATE' THEN \
             IF (scoped IS NOT NULL AND scoped IS DISTINCT FROM OLD.space_id) \
                OR (current_user IS DISTINCT FROM session_user \
                    AND (scoped IS NULL OR scoped IS DISTINCT FROM OLD.space_id)) THEN \
               RAISE EXCEPTION 'neha_v54_mirror: transaction Space scope mismatch'; \
             END IF; \
             IF {pk_changed_cond} THEN \
               DELETE FROM {quoted_schema}.{target_table} WHERE {old_pk_match}; \
             END IF; \
           END IF; \
           INSERT INTO {quoted_schema}.{target_table} ({insert_cols_sql}) \
           VALUES ({values_sql}) \
           ON CONFLICT ({pk_list}) DO UPDATE SET {updates_sql}; \
           RETURN NULL; \
         END $neha$;"
    )
}

fn delete_log_function_ddl(quoted_schema: &str, spec: &V54TableSpec) -> String {
    let fn_name = delete_log_fn_name(spec.clean);
    let pk_changed_cond = spec.pk.pk_changed_cond();
    let old_values = spec.pk.old_delete_log_values();
    format!(
        "CREATE OR REPLACE FUNCTION {quoted_schema}.{fn_name}() \
         RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER \
         SET search_path = {quoted_schema}, pg_catalog, pg_temp \
         AS $neha$ \
         DECLARE \
           scoped UUID := NULLIF(current_setting('neha.space_id', true), '')::UUID; \
         BEGIN \
           IF pg_catalog.pg_trigger_depth() > 1 THEN \
             RETURN NULL; \
           END IF; \
           IF (scoped IS NOT NULL AND scoped IS DISTINCT FROM OLD.space_id) \
              OR (current_user IS DISTINCT FROM session_user \
                  AND (scoped IS NULL OR scoped IS DISTINCT FROM OLD.space_id)) THEN \
             RAISE EXCEPTION 'neha_v54_delete_log: transaction Space scope mismatch'; \
           END IF; \
           IF TG_OP = 'DELETE' THEN \
             INSERT INTO {quoted_schema}.{V54_DELETE_LOG_TABLE} \
               (table_name, space_id, k1, k2_text, k2_int, k3_text) \
             VALUES ('{clean}', OLD.space_id, {old_values}); \
           ELSIF {pk_changed_cond} THEN \
             INSERT INTO {quoted_schema}.{V54_DELETE_LOG_TABLE} \
               (table_name, space_id, k1, k2_text, k2_int, k3_text) \
             VALUES ('{clean}', OLD.space_id, {old_values}); \
           END IF; \
           RETURN NULL; \
         END $neha$;",
        clean = spec.clean,
    )
}

async fn revoke_v54_internal_privileges_raw(
    connection: &mut PgConnection,
    quoted_schema: &str,
    runtime_role: Option<&str>,
) -> Result<(), sqlx::Error> {
    let quoted_role = runtime_role.map(quote_pg_identifier);
    let mut script = String::new();
    if raw_table_exists_raw(connection, V54_DELETE_LOG_TABLE).await? {
        script.push_str(&format!(
            "REVOKE ALL ON TABLE {quoted_schema}.{V54_DELETE_LOG_TABLE} FROM PUBLIC;\n\
             REVOKE ALL ON SEQUENCE {quoted_schema}.{V54_DELETE_LOG_SEQ} FROM PUBLIC;\n"
        ));
        if let Some(role) = &quoted_role {
            script.push_str(&format!(
                "REVOKE ALL ON TABLE {quoted_schema}.{V54_DELETE_LOG_TABLE} FROM {role};\n\
                 REVOKE ALL ON SEQUENCE {quoted_schema}.{V54_DELETE_LOG_SEQ} FROM {role};\n"
            ));
        }
    }
    let functions: Vec<String> = sqlx::query_scalar(
        "SELECT p.proname::text \
         FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = current_schema() \
           AND p.proname LIKE 'neha\\_v54\\_fn\\_%' ESCAPE '\\' \
           AND p.pronargs = 0",
    )
    .fetch_all(&mut *connection)
    .await?;
    for fn_name in functions {
        let quoted_fn = quote_pg_identifier(&fn_name);
        script.push_str(&format!(
            "REVOKE ALL ON FUNCTION {quoted_schema}.{quoted_fn}() FROM PUBLIC;\n"
        ));
        if let Some(role) = &quoted_role {
            script.push_str(&format!(
                "REVOKE ALL ON FUNCTION {quoted_schema}.{quoted_fn}() FROM {role};\n"
            ));
        }
    }
    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

async fn effective_runtime_role_for_revoke(
    connection: &mut PgConnection,
) -> Result<Option<String>, SchemaError> {
    if let Some(role) = configured_runtime_role()? {
        return Ok(Some(role));
    }
    let default_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = 'neha_runtime')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(default_exists.then(|| "neha_runtime".to_owned()))
}

/// Revokes all privileges on the owner-only `_neha_v54_delete_log` table, its
/// sequence, and every existing schema 54 `SECURITY DEFINER` trigger function
/// (`neha_v54_fn_*()`) from `PUBLIC` and any configured runtime role (falling
/// back to the default `neha_runtime` role if it exists when
/// `NEHA_PG_RUNTIME_ROLE` is unset).
///
/// PostgreSQL fires triggers during DML without checking `EXECUTE` on the
/// trigger function for the DML caller; revoking `EXECUTE` prevents the
/// runtime role from attaching these `SECURITY DEFINER` functions to a
/// `pg_temp` table and invoking them directly.
pub(super) async fn revoke_v54_internal_privileges(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let runtime_role = effective_runtime_role_for_revoke(connection).await?;
    revoke_v54_internal_privileges_raw(connection, &quoted_schema, runtime_role.as_deref())
        .await
        .map_err(crate::schema::schema_database)
}

/// Phase 1 (TX 1): installs forward mirror triggers (`proj_* -> clean`) and,
/// when reverse triggers are not yet installed, creates the owner-only
/// `_neha_v54_delete_log` table and temporary delete-log triggers on `proj_*`.
///
/// Must run inside the `--expand` owner transaction AFTER clean tables are
/// created, RLS is enabled, and `grant_runtime_role` has run.
pub(super) async fn install_v54_expand_forward_bridge_in_tx(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let existing_legacy = existing_tables(connection, &V54_LEGACY_TABLES).await?;
    if existing_legacy.is_empty() {
        return Ok(());
    }
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let triggers = existing_v54_triggers(connection).await?;
    let reverse_ready = all_reverse_triggers_installed(&existing_legacy, &triggers);

    let mut script = String::with_capacity(32 * 1024);
    for spec in V54_TABLES {
        if !existing_legacy.iter().any(|name| name == spec.legacy) {
            continue;
        }
        let fn_name = forward_fn_name(spec.clean);
        script.push_str(&mirror_function_ddl(
            &quoted_schema,
            &fn_name,
            spec.clean,
            &spec,
            false,
        ));
        script.push('\n');
        match triggers.get(&(spec.legacy.to_owned(), V54_FORWARD_TRIGGER_NAME.to_owned())) {
            Some(true) => {}
            Some(false) => {
                script.push_str(&format!(
                    "ALTER TABLE {quoted_schema}.{legacy} ENABLE TRIGGER {V54_FORWARD_TRIGGER_NAME};\n",
                    legacy = spec.legacy,
                ));
            }
            None => {
                script.push_str(&format!(
                    "CREATE TRIGGER {V54_FORWARD_TRIGGER_NAME} \
                     AFTER INSERT OR UPDATE OR DELETE ON {quoted_schema}.{legacy} \
                     FOR EACH ROW WHEN (pg_catalog.pg_trigger_depth() < 1) \
                     EXECUTE FUNCTION {quoted_schema}.{fn_name}();\n",
                    legacy = spec.legacy,
                ));
            }
        }
    }

    if !reverse_ready {
        script.push_str(&format!(
            "CREATE TABLE IF NOT EXISTS {quoted_schema}.{V54_DELETE_LOG_TABLE} (\
               id BIGSERIAL PRIMARY KEY, \
               table_name TEXT NOT NULL, \
               space_id UUID NOT NULL, \
               k1 TEXT NOT NULL, \
               k2_text TEXT, \
               k2_int BIGINT, \
               k3_text TEXT\
             );\n"
        ));
        for spec in V54_TABLES {
            if !existing_legacy.iter().any(|name| name == spec.legacy) {
                continue;
            }
            let del_fn = delete_log_fn_name(spec.clean);
            script.push_str(&delete_log_function_ddl(&quoted_schema, &spec));
            script.push('\n');
            match triggers.get(&(
                spec.legacy.to_owned(),
                V54_DELETE_LOG_TRIGGER_NAME.to_owned(),
            )) {
                Some(true) => {}
                Some(false) => {
                    script.push_str(&format!(
                        "ALTER TABLE {quoted_schema}.{legacy} ENABLE TRIGGER {V54_DELETE_LOG_TRIGGER_NAME};\n",
                        legacy = spec.legacy,
                    ));
                }
                None => {
                    script.push_str(&format!(
                        "CREATE TRIGGER {V54_DELETE_LOG_TRIGGER_NAME} \
                         AFTER DELETE OR UPDATE ON {quoted_schema}.{legacy} \
                         FOR EACH ROW WHEN (pg_catalog.pg_trigger_depth() < 1) \
                         EXECUTE FUNCTION {quoted_schema}.{del_fn}();\n",
                        legacy = spec.legacy,
                    ));
                }
            }
        }
    }

    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    revoke_v54_internal_privileges(connection).await?;
    Ok(())
}

/// Enumerates every distinct `space_id` present in `{quoted_schema}.{legacy}`
/// using a loose index scan over the leading `space_id` PK column.
///
/// When `current_user` is a superuser or has `BYPASSRLS`, runs directly with no
/// DDL lock; for `NOSUPERUSER NOBYPASSRLS` owners under `FORCE ROW LEVEL
/// SECURITY`, installs a temporary owner-only `SELECT` policy inside a short
/// rolled-back transaction so the policy never persists.
async fn list_table_spaces(
    connection: &mut PgConnection,
    quoted_schema: &str,
    legacy_table: &str,
) -> Result<Vec<Uuid>, SchemaError> {
    let query = format!(
        "WITH RECURSIVE spaces AS ( \
           (SELECT space_id FROM {quoted_schema}.{legacy_table} ORDER BY space_id ASC LIMIT 1) \
           UNION ALL \
           SELECT ( \
             SELECT t.space_id FROM {quoted_schema}.{legacy_table} t \
             WHERE t.space_id > spaces.space_id \
             ORDER BY t.space_id ASC \
             LIMIT 1 \
           ) \
           FROM spaces \
           WHERE spaces.space_id IS NOT NULL \
         ) \
         SELECT space_id FROM spaces WHERE space_id IS NOT NULL"
    );
    let bypasses_rls: bool = sqlx::query_scalar(
        "SELECT COALESCE(bool_or(rolsuper OR rolbypassrls), false) \
         FROM pg_catalog.pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if bypasses_rls {
        return sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database);
    }
    let mut tx = connection
        .begin()
        .await
        .map_err(crate::schema::schema_database)?;
    let owner: String = sqlx::query_scalar("SELECT current_user")
        .fetch_one(&mut *tx)
        .await
        .map_err(crate::schema::schema_database)?;
    let owner = quote_pg_identifier(&owner);
    let policy = format!("neha_v54_list_{legacy_table}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE POLICY {policy} ON {quoted_schema}.{legacy_table} FOR SELECT TO {owner} USING (true)"
    )))
    .execute(&mut *tx)
    .await
    .map_err(crate::schema::schema_database)?;
    let rows: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .fetch_all(&mut *tx)
        .await
        .map_err(crate::schema::schema_database)?;
    tx.rollback()
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(rows)
}

#[derive(Clone, Debug)]
enum BackfillCursor {
    Text1(String),
    Text2(String, String),
    Text3(String, String, String),
    TextInt(String, i32),
    TextBigInt(String, i64),
}

fn is_pg_deadlock(err: &sqlx::Error) -> bool {
    err.as_database_error().and_then(|db| db.code()).as_deref() == Some("40P01")
}

fn is_pg_retryable_tx_error(err: &sqlx::Error) -> bool {
    matches!(
        err.as_database_error().and_then(|db| db.code()).as_deref(),
        Some("40P01" | "40001")
    )
}

async fn backfill_one_batch(
    connection: &mut PgConnection,
    quoted_schema: &str,
    spec: &V54TableSpec,
    space_id: Uuid,
    cursor: Option<&BackfillCursor>,
) -> Result<(i64, i64, Option<BackfillCursor>), sqlx::Error> {
    let cols = spec.clean_columns.join(", ");
    let pk_cols = spec.pk.pk_columns_with_space().join(", ");
    let non_space_pk = spec.pk.non_space_columns();
    let pk_asc = non_space_pk
        .iter()
        .map(|c| format!("{c} ASC"))
        .collect::<Vec<_>>()
        .join(", ");
    let pk_desc = non_space_pk
        .iter()
        .map(|c| format!("{c} DESC"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut tx = connection.begin().await?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *tx)
        .await?;

    let (scanned, inserted, next_cursor) = match spec.pk {
        V54PrimaryKey::Text1(k1) => {
            let (where_extra, limit_param) = if cursor.is_some() {
                (format!(" AND {k1} > $2"), "$3")
            } else {
                (String::new(), "$2")
            };
            let sql = format!(
                "WITH page AS ( \
                   SELECT {cols} FROM {quoted_schema}.{legacy} \
                   WHERE space_id = $1{where_extra} \
                   ORDER BY {pk_asc} LIMIT {limit_param} \
                 ), inserted AS ( \
                   INSERT INTO {quoted_schema}.{clean} ({cols}) \
                   SELECT {cols} FROM page \
                   ON CONFLICT ({pk_cols}) DO NOTHING \
                   RETURNING 1 \
                 ), tail AS ( \
                   SELECT {k1} FROM page ORDER BY {pk_desc} LIMIT 1 \
                 ) \
                 SELECT (SELECT COUNT(*) FROM page), \
                        (SELECT COUNT(*) FROM inserted), \
                        (SELECT {k1} FROM tail)",
                legacy = spec.legacy,
                clean = spec.clean,
            );
            let mut q = sqlx::query_as::<_, (i64, i64, Option<String>)>(sqlx::AssertSqlSafe(sql))
                .bind(space_id);
            if let Some(BackfillCursor::Text1(c1)) = cursor {
                q = q.bind(c1);
            }
            let (s, i, l1) = q.bind(V54_BACKFILL_BATCH_SIZE).fetch_one(&mut *tx).await?;
            (s, i, l1.map(BackfillCursor::Text1))
        }
        V54PrimaryKey::Text2(k1, k2) => {
            let (where_extra, limit_param) = if cursor.is_some() {
                (format!(" AND ({k1}, {k2}) > ($2, $3)"), "$4")
            } else {
                (String::new(), "$2")
            };
            let sql = format!(
                "WITH page AS ( \
                   SELECT {cols} FROM {quoted_schema}.{legacy} \
                   WHERE space_id = $1{where_extra} \
                   ORDER BY {pk_asc} LIMIT {limit_param} \
                 ), inserted AS ( \
                   INSERT INTO {quoted_schema}.{clean} ({cols}) \
                   SELECT {cols} FROM page \
                   ON CONFLICT ({pk_cols}) DO NOTHING \
                   RETURNING 1 \
                 ), tail AS ( \
                   SELECT {k1}, {k2} FROM page ORDER BY {pk_desc} LIMIT 1 \
                 ) \
                 SELECT (SELECT COUNT(*) FROM page), \
                        (SELECT COUNT(*) FROM inserted), \
                        (SELECT {k1} FROM tail), \
                        (SELECT {k2} FROM tail)",
                legacy = spec.legacy,
                clean = spec.clean,
            );
            let mut q = sqlx::query_as::<_, (i64, i64, Option<String>, Option<String>)>(
                sqlx::AssertSqlSafe(sql),
            )
            .bind(space_id);
            if let Some(BackfillCursor::Text2(c1, c2)) = cursor {
                q = q.bind(c1).bind(c2);
            }
            let (s, i, l1, l2) = q.bind(V54_BACKFILL_BATCH_SIZE).fetch_one(&mut *tx).await?;
            (s, i, l1.zip(l2).map(|(a, b)| BackfillCursor::Text2(a, b)))
        }
        V54PrimaryKey::Text3(k1, k2, k3) => {
            let (where_extra, limit_param) = if cursor.is_some() {
                (format!(" AND ({k1}, {k2}, {k3}) > ($2, $3, $4)"), "$5")
            } else {
                (String::new(), "$2")
            };
            let sql = format!(
                "WITH page AS ( \
                   SELECT {cols} FROM {quoted_schema}.{legacy} \
                   WHERE space_id = $1{where_extra} \
                   ORDER BY {pk_asc} LIMIT {limit_param} \
                 ), inserted AS ( \
                   INSERT INTO {quoted_schema}.{clean} ({cols}) \
                   SELECT {cols} FROM page \
                   ON CONFLICT ({pk_cols}) DO NOTHING \
                   RETURNING 1 \
                 ), tail AS ( \
                   SELECT {k1}, {k2}, {k3} FROM page ORDER BY {pk_desc} LIMIT 1 \
                 ) \
                 SELECT (SELECT COUNT(*) FROM page), \
                        (SELECT COUNT(*) FROM inserted), \
                        (SELECT {k1} FROM tail), \
                        (SELECT {k2} FROM tail), \
                        (SELECT {k3} FROM tail)",
                legacy = spec.legacy,
                clean = spec.clean,
            );
            let mut q = sqlx::query_as::<
                _,
                (i64, i64, Option<String>, Option<String>, Option<String>),
            >(sqlx::AssertSqlSafe(sql))
            .bind(space_id);
            if let Some(BackfillCursor::Text3(c1, c2, c3)) = cursor {
                q = q.bind(c1).bind(c2).bind(c3);
            }
            let (s, i, l1, l2, l3) = q.bind(V54_BACKFILL_BATCH_SIZE).fetch_one(&mut *tx).await?;
            let next = match (l1, l2, l3) {
                (Some(a), Some(b), Some(c)) => Some(BackfillCursor::Text3(a, b, c)),
                _ => None,
            };
            (s, i, next)
        }
        V54PrimaryKey::TextInt(k1, k2) => {
            let (where_extra, limit_param) = if cursor.is_some() {
                (format!(" AND ({k1}, {k2}) > ($2, $3)"), "$4")
            } else {
                (String::new(), "$2")
            };
            let sql = format!(
                "WITH page AS ( \
                   SELECT {cols} FROM {quoted_schema}.{legacy} \
                   WHERE space_id = $1{where_extra} \
                   ORDER BY {pk_asc} LIMIT {limit_param} \
                 ), inserted AS ( \
                   INSERT INTO {quoted_schema}.{clean} ({cols}) \
                   SELECT {cols} FROM page \
                   ON CONFLICT ({pk_cols}) DO NOTHING \
                   RETURNING 1 \
                 ), tail AS ( \
                   SELECT {k1}, {k2} FROM page ORDER BY {pk_desc} LIMIT 1 \
                 ) \
                 SELECT (SELECT COUNT(*) FROM page), \
                        (SELECT COUNT(*) FROM inserted), \
                        (SELECT {k1} FROM tail), \
                        (SELECT {k2} FROM tail)",
                legacy = spec.legacy,
                clean = spec.clean,
            );
            let mut q = sqlx::query_as::<_, (i64, i64, Option<String>, Option<i32>)>(
                sqlx::AssertSqlSafe(sql),
            )
            .bind(space_id);
            if let Some(BackfillCursor::TextInt(c1, c2)) = cursor {
                q = q.bind(c1).bind(*c2);
            }
            let (s, i, l1, l2) = q.bind(V54_BACKFILL_BATCH_SIZE).fetch_one(&mut *tx).await?;
            (s, i, l1.zip(l2).map(|(a, b)| BackfillCursor::TextInt(a, b)))
        }
        V54PrimaryKey::TextBigInt(k1, k2) => {
            let (where_extra, limit_param) = if cursor.is_some() {
                (format!(" AND ({k1}, {k2}) > ($2, $3)"), "$4")
            } else {
                (String::new(), "$2")
            };
            let sql = format!(
                "WITH page AS ( \
                   SELECT {cols} FROM {quoted_schema}.{legacy} \
                   WHERE space_id = $1{where_extra} \
                   ORDER BY {pk_asc} LIMIT {limit_param} \
                 ), inserted AS ( \
                   INSERT INTO {quoted_schema}.{clean} ({cols}) \
                   SELECT {cols} FROM page \
                   ON CONFLICT ({pk_cols}) DO NOTHING \
                   RETURNING 1 \
                 ), tail AS ( \
                   SELECT {k1}, {k2} FROM page ORDER BY {pk_desc} LIMIT 1 \
                 ) \
                 SELECT (SELECT COUNT(*) FROM page), \
                        (SELECT COUNT(*) FROM inserted), \
                        (SELECT {k1} FROM tail), \
                        (SELECT {k2} FROM tail)",
                legacy = spec.legacy,
                clean = spec.clean,
            );
            let mut q = sqlx::query_as::<_, (i64, i64, Option<String>, Option<i64>)>(
                sqlx::AssertSqlSafe(sql),
            )
            .bind(space_id);
            if let Some(BackfillCursor::TextBigInt(c1, c2)) = cursor {
                q = q.bind(c1).bind(*c2);
            }
            let (s, i, l1, l2) = q.bind(V54_BACKFILL_BATCH_SIZE).fetch_one(&mut *tx).await?;
            (
                s,
                i,
                l1.zip(l2).map(|(a, b)| BackfillCursor::TextBigInt(a, b)),
            )
        }
    };

    tx.commit().await?;
    Ok((scanned, inserted, next_cursor))
}

type DeleteLogRow = (
    i64,
    String,
    Uuid,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
);

/// Replays one batch of `_neha_v54_delete_log` rows inside an existing
/// transaction, deleting from clean tables ONLY when the primary key is still
/// absent from the corresponding `proj_*` table (protecting against concurrent
/// delete-then-reinsert on the same PK).
///
/// Callers running while live N-1 writers are active MUST run this under
/// `REPEATABLE READ` (retrying `40001`/`40P01`) so PostgreSQL never evaluates
/// `READ COMMITTED` EvalPlanQual against an updated clean tuple with a stale
/// statement snapshot of `proj_*`.
async fn replay_delete_log_batch_in_tx(
    tx: &mut PgConnection,
    quoted_schema: &str,
) -> Result<usize, sqlx::Error> {
    let rows: Vec<DeleteLogRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, table_name, space_id, k1, k2_text, k2_int, k3_text \
         FROM {quoted_schema}.{V54_DELETE_LOG_TABLE} \
         ORDER BY id ASC LIMIT {V54_BACKFILL_BATCH_SIZE} FOR UPDATE"
    )))
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }

    let mut current_space: Option<Uuid> = None;
    let mut ids = Vec::with_capacity(rows.len());
    for (id, table_name, space_id, k1, k2_text, k2_int, k3_text) in rows {
        ids.push(id);
        let Some(spec) = spec_by_clean_name(&table_name) else {
            continue;
        };
        if current_space != Some(space_id) {
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(space_id.to_string())
                .execute(&mut *tx)
                .await?;
            current_space = Some(space_id);
        }
        match spec.pk {
            V54PrimaryKey::Text1(c1) => {
                let sql = format!(
                    "DELETE FROM {quoted_schema}.{clean} c \
                     WHERE c.space_id = $1 AND c.{c1} = $2 \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM {quoted_schema}.{legacy} p \
                         WHERE p.space_id = c.space_id AND p.{c1} = c.{c1} \
                       )",
                    clean = spec.clean,
                    legacy = spec.legacy,
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(&k1)
                    .execute(&mut *tx)
                    .await?;
            }
            V54PrimaryKey::Text2(c1, c2) => {
                let Some(v2) = k2_text else {
                    continue;
                };
                let sql = format!(
                    "DELETE FROM {quoted_schema}.{clean} c \
                     WHERE c.space_id = $1 AND c.{c1} = $2 AND c.{c2} = $3 \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM {quoted_schema}.{legacy} p \
                         WHERE p.space_id = c.space_id AND p.{c1} = c.{c1} AND p.{c2} = c.{c2} \
                       )",
                    clean = spec.clean,
                    legacy = spec.legacy,
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(&k1)
                    .bind(&v2)
                    .execute(&mut *tx)
                    .await?;
            }
            V54PrimaryKey::Text3(c1, c2, c3) => {
                let (Some(v2), Some(v3)) = (k2_text, k3_text) else {
                    continue;
                };
                let sql = format!(
                    "DELETE FROM {quoted_schema}.{clean} c \
                     WHERE c.space_id = $1 AND c.{c1} = $2 AND c.{c2} = $3 AND c.{c3} = $4 \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM {quoted_schema}.{legacy} p \
                         WHERE p.space_id = c.space_id AND p.{c1} = c.{c1} \
                           AND p.{c2} = c.{c2} AND p.{c3} = c.{c3} \
                       )",
                    clean = spec.clean,
                    legacy = spec.legacy,
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(&k1)
                    .bind(&v2)
                    .bind(&v3)
                    .execute(&mut *tx)
                    .await?;
            }
            V54PrimaryKey::TextInt(c1, c2) => {
                let Some(v2) = k2_int.and_then(|v| i32::try_from(v).ok()) else {
                    continue;
                };
                let sql = format!(
                    "DELETE FROM {quoted_schema}.{clean} c \
                     WHERE c.space_id = $1 AND c.{c1} = $2 AND c.{c2} = $3 \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM {quoted_schema}.{legacy} p \
                         WHERE p.space_id = c.space_id AND p.{c1} = c.{c1} AND p.{c2} = c.{c2} \
                       )",
                    clean = spec.clean,
                    legacy = spec.legacy,
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(&k1)
                    .bind(v2)
                    .execute(&mut *tx)
                    .await?;
            }
            V54PrimaryKey::TextBigInt(c1, c2) => {
                let Some(v2) = k2_int else {
                    continue;
                };
                let sql = format!(
                    "DELETE FROM {quoted_schema}.{clean} c \
                     WHERE c.space_id = $1 AND c.{c1} = $2 AND c.{c2} = $3 \
                       AND NOT EXISTS ( \
                         SELECT 1 FROM {quoted_schema}.{legacy} p \
                         WHERE p.space_id = c.space_id AND p.{c1} = c.{c1} AND p.{c2} = c.{c2} \
                       )",
                    clean = spec.clean,
                    legacy = spec.legacy,
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(space_id)
                    .bind(&k1)
                    .bind(v2)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }

    if current_space.is_some() {
        sqlx::query("SELECT set_config('neha.space_id', '', true)")
            .execute(&mut *tx)
            .await?;
    }

    let count = ids.len();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {quoted_schema}.{V54_DELETE_LOG_TABLE} WHERE id = ANY($1)"
    )))
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    Ok(count)
}

/// Phase 2 (autocommit): keyset-backfills all existing `proj_*` tables into
/// their clean schema 54 counterparts in 5,000-row per-Space transactions and
/// replays `_neha_v54_delete_log` guarded by `AND NOT EXISTS`.
///
/// No-op once `proj_*` tables are absent or all reverse triggers are already
/// installed. Must run on an autocommit connection under
/// `CONCURRENT_INDEX_SESSION_LOCK_KEY`.
pub async fn backfill_v54_renamed_tables(
    connection: &mut PgConnection,
) -> Result<u64, SchemaError> {
    let existing_legacy = existing_tables(connection, &V54_LEGACY_TABLES).await?;
    if existing_legacy.is_empty() {
        return Ok(0);
    }
    let triggers = existing_v54_triggers(connection).await?;
    if all_reverse_triggers_installed(&existing_legacy, &triggers) {
        return Ok(0);
    }
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let mut total_inserted = 0_u64;

    for spec in V54_TABLES {
        if !existing_legacy.iter().any(|name| name == spec.legacy) {
            continue;
        }
        let spaces = list_table_spaces(connection, &quoted_schema, spec.legacy).await?;
        for space_id in spaces {
            let mut cursor: Option<BackfillCursor> = None;
            loop {
                let mut attempt = 0usize;
                let (scanned, inserted, next_cursor) = loop {
                    match backfill_one_batch(
                        connection,
                        &quoted_schema,
                        &spec,
                        space_id,
                        cursor.as_ref(),
                    )
                    .await
                    {
                        Ok(result) => break result,
                        Err(err)
                            if is_pg_deadlock(&err) && attempt + 1 < V54_DEADLOCK_MAX_ATTEMPTS =>
                        {
                            attempt += 1;
                            tokio::time::sleep(Duration::from_millis(10 * attempt as u64)).await;
                        }
                        Err(err) => return Err(crate::schema::schema_database(err)),
                    }
                };
                total_inserted =
                    total_inserted.saturating_add(u64::try_from(inserted).unwrap_or(0));
                let Some(next) = next_cursor else {
                    break;
                };
                cursor = Some(next);
                if scanned < V54_BACKFILL_BATCH_SIZE {
                    break;
                }
            }
        }
    }

    if raw_table_exists(connection, V54_DELETE_LOG_TABLE).await? {
        loop {
            let mut attempt = 0usize;
            let drained = loop {
                let mut tx = connection
                    .begin()
                    .await
                    .map_err(crate::schema::schema_database)?;
                let batch_result: Result<usize, sqlx::Error> = async {
                    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                        .execute(&mut *tx)
                        .await?;
                    replay_delete_log_batch_in_tx(&mut tx, &quoted_schema).await
                }
                .await;
                let commit_result = match batch_result {
                    Ok(count) => tx.commit().await.map(|()| count),
                    Err(err) => {
                        let _ = tx.rollback().await;
                        Err(err)
                    }
                };
                match commit_result {
                    Ok(count) => break count,
                    Err(err)
                        if is_pg_retryable_tx_error(&err)
                            && attempt + 1 < V54_DEADLOCK_MAX_ATTEMPTS =>
                    {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(10 * attempt as u64)).await;
                    }
                    Err(err) => return Err(crate::schema::schema_database(err)),
                }
            };
            if drained == 0 {
                break;
            }
        }
    }

    Ok(total_inserted)
}

/// Phase 4 (TX 2): drops temporary delete-log triggers on `proj_*` FIRST
/// (`DROP TRIGGER` takes `ACCESS EXCLUSIVE` on `proj_*`, matching live N-1
/// `proj_* -> clean` lock order and quiescing writes), drains any remaining
/// `_neha_v54_delete_log` rows with `AND NOT EXISTS`, drops
/// `_neha_v54_delete_log` plus its trigger functions, attaches all reverse
/// mirror triggers (`CREATE TRIGGER` / `ENABLE TRIGGER` takes
/// `SHARE ROW EXCLUSIVE` on clean tables), and revokes `EXECUTE` on all v54
/// trigger functions from `PUBLIC` and the runtime role.
///
/// Must run on an autocommit connection AFTER Phase 2 backfill and Phase 3
/// concurrent index build under `CONCURRENT_INDEX_SESSION_LOCK_KEY`.
pub async fn finalize_v54_expand_mirror(connection: &mut PgConnection) -> Result<(), SchemaError> {
    let existing_legacy = existing_tables(connection, &V54_LEGACY_TABLES).await?;
    if existing_legacy.is_empty() {
        return Ok(());
    }
    let triggers = existing_v54_triggers(connection).await?;
    let delete_log_exists = raw_table_exists(connection, V54_DELETE_LOG_TABLE).await?;
    if all_reverse_triggers_installed(&existing_legacy, &triggers) && !delete_log_exists {
        revoke_v54_internal_privileges(connection).await?;
        return Ok(());
    }
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let runtime_role = effective_runtime_role_for_revoke(connection).await?;

    let mut attempt = 0usize;
    loop {
        let mut tx = connection
            .begin()
            .await
            .map_err(crate::schema::schema_database)?;
        let tx_result: Result<(), sqlx::Error> = async {
            let triggers = existing_v54_triggers_raw(&mut tx).await?;
            let delete_log_exists = raw_table_exists_raw(&mut tx, V54_DELETE_LOG_TABLE).await?;

            // 1. Lock legacy `proj_*` tables FIRST (`DROP TRIGGER` acquires
            //    `ACCESS EXCLUSIVE` on `proj_*`, matching live N-1 `proj_* -> clean`
            //    lock order and quiescing concurrent writes before draining
            //    `_neha_v54_delete_log`).
            let mut drop_delete_log_triggers_sql = String::new();
            for spec in V54_TABLES {
                if !existing_legacy.iter().any(|name| name == spec.legacy) {
                    continue;
                }
                if delete_log_exists
                    || triggers.contains_key(&(
                        spec.legacy.to_owned(),
                        V54_DELETE_LOG_TRIGGER_NAME.to_owned(),
                    ))
                {
                    drop_delete_log_triggers_sql.push_str(&format!(
                        "DROP TRIGGER IF EXISTS {V54_DELETE_LOG_TRIGGER_NAME} \
                         ON {quoted_schema}.{legacy};\n",
                        legacy = spec.legacy,
                    ));
                }
            }
            if !drop_delete_log_triggers_sql.is_empty() {
                sqlx::raw_sql(sqlx::AssertSqlSafe(drop_delete_log_triggers_sql))
                    .execute(&mut *tx)
                    .await?;
            }

            // 2. Drain any final `_neha_v54_delete_log` rows while `ACCESS EXCLUSIVE`
            //    is held on `proj_*` and before reverse triggers are attached on clean tables.
            if delete_log_exists {
                loop {
                    let drained = replay_delete_log_batch_in_tx(&mut tx, &quoted_schema).await?;
                    if drained == 0 {
                        break;
                    }
                }
            }

            // 3. Drop the staging table and temporary delete-log trigger functions.
            let mut cleanup_sql =
                format!("DROP TABLE IF EXISTS {quoted_schema}.{V54_DELETE_LOG_TABLE};\n");
            for spec in V54_TABLES {
                let del_fn = delete_log_fn_name(spec.clean);
                cleanup_sql.push_str(&format!(
                    "DROP FUNCTION IF EXISTS {quoted_schema}.{del_fn}();\n"
                ));
            }
            sqlx::raw_sql(sqlx::AssertSqlSafe(cleanup_sql))
                .execute(&mut *tx)
                .await?;

            // 4. Create reverse mirror functions and attach (or re-enable) reverse
            //    triggers on clean tables (`CREATE TRIGGER` / `ENABLE TRIGGER`
            //    acquires `SHARE ROW EXCLUSIVE` on clean tables) AFTER `proj_*`
            //    `ACCESS EXCLUSIVE` locks are already held.
            let mut attach_sql = String::with_capacity(32 * 1024);
            for spec in V54_TABLES {
                if !existing_legacy.iter().any(|name| name == spec.legacy) {
                    continue;
                }
                let fn_name = reverse_fn_name(spec.clean);
                attach_sql.push_str(&mirror_function_ddl(
                    &quoted_schema,
                    &fn_name,
                    spec.legacy,
                    &spec,
                    true,
                ));
                attach_sql.push('\n');
                match triggers.get(&(spec.clean.to_owned(), V54_REVERSE_TRIGGER_NAME.to_owned())) {
                    Some(true) => {}
                    Some(false) => {
                        attach_sql.push_str(&format!(
                            "ALTER TABLE {quoted_schema}.{clean} ENABLE TRIGGER {V54_REVERSE_TRIGGER_NAME};\n",
                            clean = spec.clean,
                        ));
                    }
                    None => {
                        attach_sql.push_str(&format!(
                            "CREATE TRIGGER {V54_REVERSE_TRIGGER_NAME} \
                             AFTER INSERT OR UPDATE OR DELETE ON {quoted_schema}.{clean} \
                             FOR EACH ROW WHEN (pg_catalog.pg_trigger_depth() < 1) \
                             EXECUTE FUNCTION {quoted_schema}.{fn_name}();\n",
                            clean = spec.clean,
                        ));
                    }
                }
            }
            if !attach_sql.is_empty() {
                sqlx::raw_sql(sqlx::AssertSqlSafe(attach_sql))
                    .execute(&mut *tx)
                    .await?;
            }

            // 5. Revoke EXECUTE on all v54 SECURITY DEFINER trigger functions.
            revoke_v54_internal_privileges_raw(&mut tx, &quoted_schema, runtime_role.as_deref())
                .await?;
            Ok(())
        }
        .await;
        let commit_result = match tx_result {
            Ok(()) => tx.commit().await,
            Err(err) => {
                let _ = tx.rollback().await;
                Err(err)
            }
        };
        match commit_result {
            Ok(()) => return Ok(()),
            Err(err) if is_pg_deadlock(&err) && attempt + 1 < V54_DEADLOCK_MAX_ATTEMPTS => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(10 * attempt as u64)).await;
            }
            Err(err) => return Err(crate::schema::schema_database(err)),
        }
    }
}

/// Checks whether the schema 54 canonical clean tables exist (without
/// `runs.actions_json`), and — while any legacy `proj_*` table still exists
/// prior to `--contract` — that every existing `proj_*` table has BOTH forward
/// and reverse mirror triggers installed and enabled and `_neha_v54_delete_log`
/// is gone.
pub async fn v54_schema_present(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    if existing_table_count(connection, &V54_CLEAN_TABLES).await? != V54_CLEAN_TABLES.len() {
        return Ok(false);
    }
    if column_exists(connection, "runs", "actions_json").await? {
        return Ok(false);
    }
    let existing_legacy = raw_existing_tables(connection, &V54_LEGACY_TABLES).await?;
    if existing_legacy.is_empty() {
        return Ok(true);
    }
    if raw_table_exists(connection, V54_DELETE_LOG_TABLE).await? {
        return Ok(false);
    }
    let triggers = existing_v54_triggers(connection).await?;
    for spec in V54_TABLES {
        if !existing_legacy.iter().any(|name| name == spec.legacy) {
            continue;
        }
        if !trigger_enabled(&triggers, spec.legacy, V54_FORWARD_TRIGGER_NAME)
            || !trigger_enabled(&triggers, spec.clean, V54_REVERSE_TRIGGER_NAME)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Contract step 1 (inside contract TX, BEFORE dropping `proj_*` tables):
/// drops all reverse mirror triggers on clean tables FIRST so live schema 54
/// writes never invoke a trigger targeting a dropped `proj_*` table, then drops
/// forward and delete-log triggers on any remaining `proj_*` tables.
pub async fn drop_v54_mirror_triggers_for_contract(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let existing_clean = existing_tables(connection, &V54_CLEAN_TABLES).await?;
    let existing_legacy = existing_tables(connection, &V54_LEGACY_TABLES).await?;

    let mut script = String::with_capacity(4 * 1024);
    for spec in V54_TABLES {
        if existing_clean.iter().any(|name| name == spec.clean) {
            script.push_str(&format!(
                "DROP TRIGGER IF EXISTS {V54_REVERSE_TRIGGER_NAME} \
                 ON {quoted_schema}.{clean};\n",
                clean = spec.clean,
            ));
        }
    }
    for spec in V54_TABLES {
        if existing_legacy.iter().any(|name| name == spec.legacy) {
            script.push_str(&format!(
                "DROP TRIGGER IF EXISTS {V54_FORWARD_TRIGGER_NAME} \
                 ON {quoted_schema}.{legacy};\n\
                 DROP TRIGGER IF EXISTS {V54_DELETE_LOG_TRIGGER_NAME} \
                 ON {quoted_schema}.{legacy};\n",
                legacy = spec.legacy,
            ));
        }
    }
    if !script.is_empty() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(script))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Contract step 3 (inside contract TX, AFTER dropping retired `proj_*` tables):
/// drops `_neha_v54_delete_log` (if any) and all schema 54 mirror/delete-log
/// trigger functions.
pub async fn drop_v54_mirror_functions_for_contract(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    let mut script = format!("DROP TABLE IF EXISTS {quoted_schema}.{V54_DELETE_LOG_TABLE};\n");
    for spec in V54_TABLES {
        let fwd = forward_fn_name(spec.clean);
        let rev = reverse_fn_name(spec.clean);
        let del = delete_log_fn_name(spec.clean);
        script.push_str(&format!(
            "DROP FUNCTION IF EXISTS {quoted_schema}.{rev}();\n\
             DROP FUNCTION IF EXISTS {quoted_schema}.{fwd}();\n\
             DROP FUNCTION IF EXISTS {quoted_schema}.{del}();\n"
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}
