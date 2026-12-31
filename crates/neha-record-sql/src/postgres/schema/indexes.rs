//! PostgreSQL Space index DDL, clean-index catalogs, and search extensions.

use sqlx::{Connection, PgConnection};

use crate::schema::SchemaError;

use super::catalog::{
    CONCURRENT_INDEX_SESSION_LOCK_KEY, acquire_schema_session_lock, current_schema_name,
    release_schema_session_lock, table_exists,
};
use super::ddl::{
    V38_FILE_SCOPES_INDEX, V67_APPROVALS_BOT_INDEX, V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX,
    V67_COMPACTIONS_BOT_INDEX, V67_LIBRARY_PINS_ITEM_INDEX, V67_LIBRARY_PINS_SCOPE_INDEX,
    V67_P2P_PEERS_OWNER_INDEX, V67_USAGE_RECORDS_BOT_CREATED_INDEX,
};
use super::security::quote_pg_identifier;

pub(crate) const V38_RUN_SEQ_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS runs_seq_desc ON runs(space_id, seq DESC)";

pub(crate) const V38_SUBAGENT_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_history ON runs(space_id, subagent, chat_id, bot_id, acting_id, seq DESC)";

pub(crate) const V38_RUN_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_history ON runs(space_id, acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')";

pub(crate) const V38_SUBAGENT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_thread ON runs(space_id, chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL";

pub(crate) const V38_STANDING_BASELINE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_baseline ON runs(space_id, standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')";

pub(crate) const V38_TASK_READY_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_group_ready ON tasks(space_id, group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL";

pub(crate) const V38_ACTIVE_BOT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot ON runs(space_id, bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

pub(crate) const V62_ACTIVE_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot_chat ON runs(space_id, bot_id, chat_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

pub(crate) const V38_PENDING_DELIVERY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_pending_delivery ON runs(space_id, bot_id, seq) WHERE subagent IS NOT NULL AND delivered = 0 AND status IN ('succeeded', 'failed', 'cancelled')";

pub(crate) const V38_ACTIVE_SUBAGENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_subagent ON runs(space_id, bot_id, subagent, seq) WHERE subagent IS NOT NULL AND status IN ('queued', 'running', 'waiting')";

pub(crate) const V38_STANDING_ACTIVE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_active ON runs(space_id, standing_work_id, seq) WHERE origin IN ('automation', 'standing_work') AND status IN ('queued', 'running', 'waiting')";

pub(crate) const V38_STANDING_QUIET_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_quiet ON runs(space_id, standing_work_id, standing_scheduled_at, seq) WHERE quiet = 1";

pub(crate) const V46_APPROVALS_RUN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS approvals_run ON approvals(space_id, run_id)";

pub(crate) const V46_RUNS_CHAT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_chat_thread_seq ON runs(space_id, chat_id, thread_id, seq DESC) WHERE subagent IS NULL";

pub(crate) const V46_RUNS_SUBAGENT_PARENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_parent ON runs(space_id, subagent_parent) WHERE subagent IS NOT NULL";

pub(crate) const V47_EVENTS_AT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS events_at ON events(space_id, at)";

pub(crate) const V48_COMMANDS_CREATED_AT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS commands_created_at ON commands(space_id, created_at)";

pub(crate) const V49_STANDING_FIRINGS_ADMITTED_INDEX: &str = "CREATE INDEX IF NOT EXISTS standing_firings_admitted ON standing_firings(space_id, fired_at DESC) WHERE run_id IS NOT NULL";

pub(crate) const V50_TASKS_GROUP_THREAD_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS tasks_group_thread ON tasks(space_id, group_id, thread_id)";

pub(crate) const V50_TASKS_BOUND_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_bound ON tasks(space_id, claimed_by_id, group_id) WHERE state IN ('claimed', 'blocked')";

pub(crate) const V50_TASKS_ASSIGNEE_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_assignee ON tasks(space_id, assignee_id) WHERE assignee_id IS NOT NULL";

/// Schema 84 archive lookup indexes. Both are clean B-tree indexes built
/// concurrently during `--expand` and present in the fresh baseline.
pub(crate) const V84_THREADS_GROUP_ARCHIVED_ACTIVITY_INDEX: &str = "CREATE INDEX IF NOT EXISTS threads_group_archived_activity ON threads(space_id, group_id, archived_at, last_activity_seq DESC)";
pub(crate) const V84_TASKS_GROUP_ARCHIVED_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS tasks_group_archived ON tasks(space_id, group_id, archived_at)";

pub(crate) const V52_QUESTIONS_RUN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS questions_run ON questions(space_id, run_id)";

pub(crate) const V57_MESSAGES_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_bot_chat ON messages(space_id, bot_id, chat_id) WHERE bot_id IS NOT NULL";

pub(crate) const V57_MESSAGES_HANDOFF_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_handoff_chat ON messages(space_id, chat_id) WHERE handoff_json IS NOT NULL";

pub(crate) const V57_FILE_SCOPES_AUTHOR_CHAT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS file_scopes_author_chat ON file_scopes(space_id, author, chat_id)";

#[cfg(test)]
pub(crate) const V46_MESSAGES_TEXT_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_text_trgm ON messages USING gin (space_id, text_folded gin_trgm_ops)";

#[cfg(test)]
pub(crate) const V46_FILES_NAME_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS files_name_trgm ON files USING gin (space_id, name_folded gin_trgm_ops)";

#[cfg(test)]
pub(crate) const V46_FILE_SCOPES_NAME_TRGM_INDEX: &str = "CREATE INDEX IF NOT EXISTS file_scopes_name_trgm ON file_scopes USING gin (space_id, name_folded gin_trgm_ops)";

pub(crate) const V37_EVENT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS events_kind_seq ON events(space_id, kind, seq)";

pub(crate) const V37_SEARCH_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_chat_file_seq ON messages(space_id, chat_id, file_id, seq) WHERE file_id IS NOT NULL";

pub(crate) struct CleanIndexSpec {
    pub(crate) name: &'static str,
    pub(crate) table: &'static str,
    pub(crate) required_columns: &'static [&'static str],
    pub(crate) ddl: &'static str,
}

/// Authoritative catalog of all 62 B-tree secondary indexes: the 54 indexes
/// on the 14 canonical tables renamed in schema 54 (including the 3
/// Bot/handoff/FileScope indexes added in schema 57), the 7 schema 67 lookup
/// indexes on canonical and optional auxiliary tables, and the schema 69
/// `runs_started_at` bounded-usage index. Built
/// non-blockingly with `CREATE INDEX CONCURRENTLY` during `--expand` Phase 3
/// after backfill, and required `indisvalid = true` before `--contract` may
/// drop `proj_*` or complete rollout.
pub(crate) const CLEAN_TABLE_BTREE_INDEXES: [CleanIndexSpec; 64] = [
    // messages (6 B-tree)
    CleanIndexSpec {
        name: "messages_chat_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_chat_seq ON messages(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "messages_chat_thread_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "thread_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_chat_thread_seq ON messages(space_id, chat_id, thread_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "messages_run_seq",
        table: "messages",
        required_columns: &["space_id", "run_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS messages_run_seq ON messages(space_id, run_id, seq)",
    },
    CleanIndexSpec {
        name: "messages_chat_file_seq",
        table: "messages",
        required_columns: &["space_id", "chat_id", "file_id", "seq"],
        ddl: V37_SEARCH_INDEX,
    },
    CleanIndexSpec {
        name: "messages_bot_chat",
        table: "messages",
        required_columns: &["space_id", "bot_id", "chat_id"],
        ddl: V57_MESSAGES_BOT_CHAT_INDEX,
    },
    CleanIndexSpec {
        name: "messages_handoff_chat",
        table: "messages",
        required_columns: &["space_id", "chat_id", "handoff_json"],
        ddl: V57_MESSAGES_HANDOFF_CHAT_INDEX,
    },
    // threads (3 B-tree)
    CleanIndexSpec {
        name: "threads_group_activity",
        table: "threads",
        required_columns: &["space_id", "group_id", "last_activity_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS threads_group_activity ON threads(space_id, group_id, last_activity_seq DESC)",
    },
    CleanIndexSpec {
        name: "threads_group_status_activity",
        table: "threads",
        required_columns: &[
            "space_id",
            "group_id",
            "last_run_status",
            "last_activity_seq",
        ],
        ddl: "CREATE INDEX IF NOT EXISTS threads_group_status_activity ON threads(space_id, group_id, last_run_status, last_activity_seq DESC)",
    },
    CleanIndexSpec {
        name: "threads_group_archived_activity",
        table: "threads",
        required_columns: &["space_id", "group_id", "archived_at", "last_activity_seq"],
        ddl: V84_THREADS_GROUP_ARCHIVED_ACTIVITY_INDEX,
    },
    // files (3 B-tree)
    CleanIndexSpec {
        name: "files_chat_seq",
        table: "files",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS files_chat_seq ON files(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "files_author_seq",
        table: "files",
        required_columns: &["space_id", "author", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS files_author_seq ON files(space_id, author, seq DESC)",
    },
    CleanIndexSpec {
        name: "files_sha256",
        table: "files",
        required_columns: &["space_id", "sha256"],
        ddl: "CREATE INDEX IF NOT EXISTS files_sha256 ON files(space_id, sha256)",
    },
    // file_scopes (2 B-tree)
    CleanIndexSpec {
        name: "file_scopes_file",
        table: "file_scopes",
        required_columns: &["space_id", "file_id"],
        ddl: V38_FILE_SCOPES_INDEX,
    },
    CleanIndexSpec {
        name: "file_scopes_author_chat",
        table: "file_scopes",
        required_columns: &["space_id", "author", "chat_id"],
        ddl: V57_FILE_SCOPES_AUTHOR_CHAT_INDEX,
    },
    // runs (15 B-tree)
    CleanIndexSpec {
        name: "runs_bot_started",
        table: "runs",
        required_columns: &["space_id", "bot_id", "started_at"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_bot_started ON runs(space_id, bot_id, started_at)",
    },
    CleanIndexSpec {
        name: "runs_chat_seq",
        table: "runs",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_chat_seq ON runs(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "runs_status_started",
        table: "runs",
        required_columns: &["space_id", "status", "started_at"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_status_started ON runs(space_id, status, started_at)",
    },
    CleanIndexSpec {
        name: "runs_seq_desc",
        table: "runs",
        required_columns: &["space_id", "seq"],
        ddl: V38_RUN_SEQ_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_history",
        table: "runs",
        required_columns: &[
            "space_id",
            "subagent",
            "chat_id",
            "bot_id",
            "acting_id",
            "seq",
        ],
        ddl: V38_SUBAGENT_HISTORY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_history",
        table: "runs",
        required_columns: &[
            "space_id",
            "acting_id",
            "subagent",
            "started_seq",
            "seq",
            "chat_id",
            "bot_id",
            "status",
        ],
        ddl: V38_RUN_HISTORY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_thread",
        table: "runs",
        required_columns: &[
            "space_id",
            "chat_id",
            "thread_id",
            "bot_id",
            "acting_id",
            "subagent",
            "seq",
        ],
        ddl: V38_SUBAGENT_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_baseline",
        table: "runs",
        required_columns: &[
            "space_id",
            "standing_work_id",
            "standing_scheduled_at",
            "seq",
            "quiet",
            "status",
        ],
        ddl: V38_STANDING_BASELINE_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_bot",
        table: "runs",
        required_columns: &["space_id", "bot_id", "seq", "subagent", "status"],
        ddl: V38_ACTIVE_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_bot_chat",
        table: "runs",
        required_columns: &["space_id", "bot_id", "chat_id", "seq", "subagent", "status"],
        ddl: V62_ACTIVE_BOT_CHAT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_pending_delivery",
        table: "runs",
        required_columns: &[
            "space_id",
            "bot_id",
            "seq",
            "subagent",
            "delivered",
            "status",
        ],
        ddl: V38_PENDING_DELIVERY_INDEX,
    },
    CleanIndexSpec {
        name: "runs_active_subagent",
        table: "runs",
        required_columns: &["space_id", "bot_id", "subagent", "seq", "status"],
        ddl: V38_ACTIVE_SUBAGENT_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_active",
        table: "runs",
        required_columns: &["space_id", "standing_work_id", "seq", "origin", "status"],
        ddl: V38_STANDING_ACTIVE_INDEX,
    },
    CleanIndexSpec {
        name: "runs_standing_quiet",
        table: "runs",
        required_columns: &[
            "space_id",
            "standing_work_id",
            "standing_scheduled_at",
            "seq",
            "quiet",
        ],
        ddl: V38_STANDING_QUIET_INDEX,
    },
    CleanIndexSpec {
        name: "runs_chat_thread_seq",
        table: "runs",
        required_columns: &["space_id", "chat_id", "thread_id", "seq", "subagent"],
        ddl: V46_RUNS_CHAT_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "runs_subagent_parent",
        table: "runs",
        required_columns: &["space_id", "subagent_parent", "subagent"],
        ddl: V46_RUNS_SUBAGENT_PARENT_INDEX,
    },
    // run_actions (2 B-tree)
    CleanIndexSpec {
        name: "run_actions_run_step_seq",
        table: "run_actions",
        required_columns: &["space_id", "run_id", "step", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS run_actions_run_step_seq ON run_actions(space_id, run_id, step, seq)",
    },
    CleanIndexSpec {
        name: "run_actions_run_action",
        table: "run_actions",
        required_columns: &["space_id", "run_id", "action_id"],
        ddl: "CREATE INDEX IF NOT EXISTS run_actions_run_action ON run_actions(space_id, run_id, action_id)",
    },
    // approvals (3 B-tree)
    CleanIndexSpec {
        name: "approvals_chat_seq",
        table: "approvals",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS approvals_chat_seq ON approvals(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "approvals_pending",
        table: "approvals",
        required_columns: &["space_id", "chat_id", "expires_at", "decided", "expired"],
        ddl: "CREATE INDEX IF NOT EXISTS approvals_pending ON approvals(space_id, chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
    },
    CleanIndexSpec {
        name: "approvals_run",
        table: "approvals",
        required_columns: &["space_id", "run_id"],
        ddl: V46_APPROVALS_RUN_INDEX,
    },
    // questions (3 B-tree)
    CleanIndexSpec {
        name: "questions_chat_seq",
        table: "questions",
        required_columns: &["space_id", "chat_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS questions_chat_seq ON questions(space_id, chat_id, seq DESC)",
    },
    CleanIndexSpec {
        name: "questions_pending",
        table: "questions",
        required_columns: &[
            "space_id",
            "chat_id",
            "expires_at",
            "decision_json",
            "expired",
            "closed",
        ],
        ddl: "CREATE INDEX IF NOT EXISTS questions_pending ON questions(space_id, chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    },
    CleanIndexSpec {
        name: "questions_run",
        table: "questions",
        required_columns: &["space_id", "run_id"],
        ddl: V52_QUESTIONS_RUN_INDEX,
    },
    // pages (3 B-tree)
    CleanIndexSpec {
        name: "pages_owner_updated",
        table: "pages",
        required_columns: &["space_id", "owner_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_owner_updated ON pages(space_id, owner_id, updated DESC)",
    },
    CleanIndexSpec {
        name: "pages_bot_updated",
        table: "pages",
        required_columns: &["space_id", "bot_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_bot_updated ON pages(space_id, bot_id, updated DESC)",
    },
    CleanIndexSpec {
        name: "pages_chat_updated",
        table: "pages",
        required_columns: &["space_id", "chat_id", "updated"],
        ddl: "CREATE INDEX IF NOT EXISTS pages_chat_updated ON pages(space_id, chat_id, updated DESC)",
    },
    // page_versions (1 B-tree)
    CleanIndexSpec {
        name: "page_versions_page_seq",
        table: "page_versions",
        required_columns: &["space_id", "page_id", "seq"],
        ddl: "CREATE INDEX IF NOT EXISTS page_versions_page_seq ON page_versions(space_id, page_id, seq DESC)",
    },
    // compactions (1 B-tree)
    CleanIndexSpec {
        name: "compactions_chat_bot",
        table: "compactions",
        required_columns: &["space_id", "chat_id", "bot_id"],
        ddl: "CREATE INDEX IF NOT EXISTS compactions_chat_bot ON compactions(space_id, chat_id, bot_id)",
    },
    // tasks (7 B-tree)
    CleanIndexSpec {
        name: "tasks_group_state_changed",
        table: "tasks",
        required_columns: &["space_id", "group_id", "state", "changed_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_group_state_changed ON tasks(space_id, group_id, state, changed_seq DESC)",
    },
    CleanIndexSpec {
        name: "tasks_active_run",
        table: "tasks",
        required_columns: &["space_id", "active_run_id"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_active_run ON tasks(space_id, active_run_id)",
    },
    CleanIndexSpec {
        name: "tasks_owner_changed",
        table: "tasks",
        required_columns: &["space_id", "owner_id", "changed_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS tasks_owner_changed ON tasks(space_id, owner_id, changed_seq DESC)",
    },
    CleanIndexSpec {
        name: "tasks_group_ready",
        table: "tasks",
        required_columns: &["space_id", "group_id", "task_id", "state", "active_run_id"],
        ddl: V38_TASK_READY_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_group_thread",
        table: "tasks",
        required_columns: &["space_id", "group_id", "thread_id"],
        ddl: V50_TASKS_GROUP_THREAD_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_bound",
        table: "tasks",
        required_columns: &["space_id", "claimed_by_id", "group_id", "state"],
        ddl: V50_TASKS_BOUND_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_assignee",
        table: "tasks",
        required_columns: &["space_id", "assignee_id"],
        ddl: V50_TASKS_ASSIGNEE_INDEX,
    },
    CleanIndexSpec {
        name: "tasks_group_archived",
        table: "tasks",
        required_columns: &["space_id", "group_id", "archived_at"],
        ddl: V84_TASKS_GROUP_ARCHIVED_INDEX,
    },
    // standing_firings (3 B-tree)
    CleanIndexSpec {
        name: "standing_firings_run",
        table: "standing_firings",
        required_columns: &["space_id", "run_id"],
        ddl: "CREATE INDEX IF NOT EXISTS standing_firings_run ON standing_firings(space_id, run_id)",
    },
    CleanIndexSpec {
        name: "standing_firings_work_fired",
        table: "standing_firings",
        required_columns: &["space_id", "work_id", "fired_at"],
        ddl: "CREATE INDEX IF NOT EXISTS standing_firings_work_fired ON standing_firings(space_id, work_id, fired_at DESC)",
    },
    CleanIndexSpec {
        name: "standing_firings_admitted",
        table: "standing_firings",
        required_columns: &["space_id", "fired_at", "run_id"],
        ddl: V49_STANDING_FIRINGS_ADMITTED_INDEX,
    },
    // group_bot_activity (2 B-tree)
    CleanIndexSpec {
        name: "group_bot_activity_bot_group",
        table: "group_bot_activity",
        required_columns: &["space_id", "bot_id", "group_id"],
        ddl: "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_group ON group_bot_activity(space_id, bot_id, group_id)",
    },
    CleanIndexSpec {
        name: "group_bot_activity_bot_seq",
        table: "group_bot_activity",
        required_columns: &["space_id", "bot_id", "last_seq"],
        ddl: "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_seq ON group_bot_activity(space_id, bot_id, last_seq DESC)",
    },
    // schema 67 lookup indexes (7 B-tree)
    CleanIndexSpec {
        name: "approvals_bot",
        table: "approvals",
        required_columns: &["space_id", "bot_id"],
        ddl: V67_APPROVALS_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "compactions_bot",
        table: "compactions",
        required_columns: &["space_id", "bot_id"],
        ddl: V67_COMPACTIONS_BOT_INDEX,
    },
    CleanIndexSpec {
        name: "library_pins_item",
        table: "library_pins",
        required_columns: &["space_id", "item_kind", "item_id"],
        ddl: V67_LIBRARY_PINS_ITEM_INDEX,
    },
    CleanIndexSpec {
        name: "library_pins_scope",
        table: "library_pins",
        required_columns: &["space_id", "scope_id"],
        ddl: V67_LIBRARY_PINS_SCOPE_INDEX,
    },
    CleanIndexSpec {
        name: "background_processes_owner_key",
        table: "background_processes",
        required_columns: &["space_id", "owner_key"],
        ddl: V67_BACKGROUND_PROCESSES_OWNER_KEY_INDEX,
    },
    CleanIndexSpec {
        name: "p2p_peers_owner",
        table: "p2p_peers",
        required_columns: &["space_id", "owner_user_id"],
        ddl: V67_P2P_PEERS_OWNER_INDEX,
    },
    CleanIndexSpec {
        name: "usage_records_bot_created",
        table: "usage_records",
        required_columns: &["space_id", "bot_id", "created_at"],
        ddl: V67_USAGE_RECORDS_BOT_CREATED_INDEX,
    },
    CleanIndexSpec {
        name: "runs_started_at",
        table: "runs",
        required_columns: &["space_id", "started_at"],
        ddl: "CREATE INDEX IF NOT EXISTS runs_started_at ON runs(space_id, started_at)",
    },
];

/// All 3 `pg_trgm` GIN search indexes on the schema 54 renamed tables.
pub(crate) const CLEAN_TABLE_TRGM_INDEXES: [(&str, &str, &str); 3] = [
    ("messages_text_trgm", "messages", "text_folded"),
    ("files_name_trgm", "files", "name_folded"),
    ("file_scopes_name_trgm", "file_scopes", "name_folded"),
];

const CLEAN_SPACE_INDEX_COUNT: usize =
    CLEAN_TABLE_BTREE_INDEXES.len() + CLEAN_TABLE_TRGM_INDEXES.len();

const fn clean_table_index_names() -> [&'static str; CLEAN_SPACE_INDEX_COUNT] {
    let mut names = [""; CLEAN_SPACE_INDEX_COUNT];
    let mut i = 0;
    while i < CLEAN_TABLE_BTREE_INDEXES.len() {
        names[i] = CLEAN_TABLE_BTREE_INDEXES[i].name;
        i += 1;
    }
    let mut j = 0;
    while j < CLEAN_TABLE_TRGM_INDEXES.len() {
        names[CLEAN_TABLE_BTREE_INDEXES.len() + j] = CLEAN_TABLE_TRGM_INDEXES[j].0;
        j += 1;
    }
    names
}

const CLEAN_SPACE_INDEX_NAMES: [&str; CLEAN_SPACE_INDEX_COUNT] = clean_table_index_names();

const CONCURRENT_SPACE_INDEX_COUNT: usize = CLEAN_SPACE_INDEX_COUNT + 2;

const fn concurrent_space_index_names() -> [&'static str; CONCURRENT_SPACE_INDEX_COUNT] {
    let mut names = [""; CONCURRENT_SPACE_INDEX_COUNT];
    let mut i = 0;
    while i < CLEAN_SPACE_INDEX_COUNT {
        names[i] = CLEAN_SPACE_INDEX_NAMES[i];
        i += 1;
    }
    names[CLEAN_SPACE_INDEX_COUNT] = "events_at";
    names[CLEAN_SPACE_INDEX_COUNT + 1] = "commands_created_at";
    names
}

const CONCURRENT_SPACE_INDEX_NAMES: [&str; CONCURRENT_SPACE_INDEX_COUNT] =
    concurrent_space_index_names();

pub(crate) const BASELINE_SPACE_INDEXES: [&str; 29] = [
    V37_EVENT_INDEX,
    V37_SEARCH_INDEX,
    V38_TASK_READY_INDEX,
    V38_RUN_SEQ_INDEX,
    V38_SUBAGENT_HISTORY_INDEX,
    V38_RUN_HISTORY_INDEX,
    V38_SUBAGENT_THREAD_INDEX,
    V38_STANDING_BASELINE_INDEX,
    V38_ACTIVE_BOT_INDEX,
    V62_ACTIVE_BOT_CHAT_INDEX,
    V38_PENDING_DELIVERY_INDEX,
    V38_ACTIVE_SUBAGENT_INDEX,
    V38_STANDING_ACTIVE_INDEX,
    V38_STANDING_QUIET_INDEX,
    V46_APPROVALS_RUN_INDEX,
    V46_RUNS_CHAT_THREAD_INDEX,
    V46_RUNS_SUBAGENT_PARENT_INDEX,
    V47_EVENTS_AT_INDEX,
    V48_COMMANDS_CREATED_AT_INDEX,
    V49_STANDING_FIRINGS_ADMITTED_INDEX,
    V50_TASKS_GROUP_THREAD_INDEX,
    V50_TASKS_BOUND_INDEX,
    V50_TASKS_ASSIGNEE_INDEX,
    V52_QUESTIONS_RUN_INDEX,
    V57_MESSAGES_BOT_CHAT_INDEX,
    V57_MESSAGES_HANDOFF_CHAT_INDEX,
    V57_FILE_SCOPES_AUTHOR_CHAT_INDEX,
    V84_THREADS_GROUP_ARCHIVED_ACTIVITY_INDEX,
    V84_TASKS_GROUP_ARCHIVED_INDEX,
];

/// Resolved schemas of `pg_trgm` and `btree_gin` (which may live in `public`
/// or a DBA-managed schema such as `extensions`).
#[derive(Debug, Clone)]
pub(crate) struct SearchExtensionSchemas {
    pg_trgm: String,
    btree_gin: String,
}

async fn read_search_extensions(
    connection: &mut PgConnection,
) -> Result<(Option<String>, Option<String>), SchemaError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT e.extname, n.nspname \
         FROM pg_catalog.pg_extension e \
         JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace \
         WHERE e.extname IN ('pg_trgm', 'btree_gin')",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let mut pg_trgm = None;
    let mut btree_gin = None;
    for (name, schema) in rows {
        match name.as_str() {
            "pg_trgm" => pg_trgm = Some(schema),
            "btree_gin" => btree_gin = Some(schema),
            _ => {}
        }
    }
    Ok((pg_trgm, btree_gin))
}

pub(super) async fn search_extensions_ready(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    Ok(pg_trgm.is_some() && btree_gin.is_some())
}

pub(super) async fn search_extensions_available(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let available: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_catalog.pg_available_extensions \
         WHERE name IN ('pg_trgm', 'btree_gin')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(available == 2)
}

/// Counts clean lookup indexes whose owner table is absent.
///
/// Optional tables (`library_pins`, `background_processes`, `p2p_peers`, and
/// `usage_records`) are gated by their own schema-version probes; when one is
/// missing its indexes cannot exist, so a clean-index check must not count
/// them against a schema that predates or tests the absence of that table.
async fn absent_lookup_index_count(connection: &mut PgConnection) -> Result<usize, SchemaError> {
    let mut absent = 0;
    if !table_exists(connection, "library_pins").await? {
        absent += 2;
    }
    for table in ["background_processes", "p2p_peers", "usage_records"] {
        if !table_exists(connection, table).await? {
            absent += 1;
        }
    }
    Ok(absent)
}

/// Logs once per process that PostgreSQL trigram search acceleration is
/// unavailable.
///
/// A managed PostgreSQL deployment may not let the schema owner run
/// `CREATE EXTENSION`. That must not block a Space from starting: the three
/// trigram GIN indexes are an acceleration, while search results are produced
/// by the same predicates in every case.
fn warn_search_extensions_unavailable(reason: &str) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        tracing::warn!(
            target: "neha::postgres",
            event = "postgres.search_extensions.unavailable",
            reason,
            "pg_trgm/btree_gin could not be installed by the schema owner; skipping PostgreSQL trigram search indexes. Install both extensions once as a superuser and rerun migrate-schema --expand to enable them."
        );
    });
}

pub(crate) async fn ensure_search_extensions_in_tx(
    connection: &mut PgConnection,
) -> Result<Option<SearchExtensionSchemas>, SchemaError> {
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    if let (Some(pg_trgm), Some(btree_gin)) = (pg_trgm, btree_gin) {
        return Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin }));
    }
    let available: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_catalog.pg_available_extensions \
         WHERE name IN ('pg_trgm', 'btree_gin')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if available != 2 {
        warn_search_extensions_unavailable("pg_trgm or btree_gin is not installed on the server");
        return Ok(None);
    }
    // Serialize database-wide `CREATE EXTENSION` calls across parallel test
    // schemas and concurrent Pod startups so PostgreSQL's `pg_extension`
    // unique catalog index never races.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(neha_sql::advisory_locks::SEARCH_EXTENSIONS_LOCK)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    if let (Some(pg_trgm), Some(btree_gin)) = (pg_trgm.clone(), btree_gin.clone()) {
        return Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin }));
    }
    // A permission failure aborts the current PostgreSQL transaction. Guard the
    // CREATE EXTENSION calls with a savepoint so startup/expand can skip the
    // acceleration instead of failing the Space open.
    sqlx::query("SAVEPOINT neha_search_extensions")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let install = async {
        if pg_trgm.is_none() {
            sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_trgm SCHEMA public")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        if btree_gin.is_none() {
            sqlx::query("CREATE EXTENSION IF NOT EXISTS btree_gin SCHEMA public")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        Ok::<(), SchemaError>(())
    }
    .await;
    if let Err(error) = install {
        let _ = sqlx::query("ROLLBACK TO SAVEPOINT neha_search_extensions")
            .execute(&mut *connection)
            .await;
        let _ = sqlx::query("RELEASE SAVEPOINT neha_search_extensions")
            .execute(&mut *connection)
            .await;
        warn_search_extensions_unavailable(&error.to_string());
        return Ok(None);
    }
    sqlx::query("RELEASE SAVEPOINT neha_search_extensions")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    let (pg_trgm, btree_gin) = read_search_extensions(connection).await?;
    match (pg_trgm, btree_gin) {
        (Some(pg_trgm), Some(btree_gin)) => Ok(Some(SearchExtensionSchemas { pg_trgm, btree_gin })),
        _ => {
            warn_search_extensions_unavailable(
                "pg_trgm or btree_gin was not present after installation",
            );
            Ok(None)
        }
    }
}

pub(crate) fn trgm_index_ddl(
    concurrently: bool,
    index_name: &str,
    table: &str,
    column: &str,
    ext: &SearchExtensionSchemas,
) -> String {
    let mode = if concurrently { "CONCURRENTLY " } else { "" };
    let btree_gin = quote_pg_identifier(&ext.btree_gin);
    let pg_trgm = quote_pg_identifier(&ext.pg_trgm);
    format!(
        "CREATE INDEX {mode}IF NOT EXISTS {index_name} ON {table} \
         USING gin (space_id {btree_gin}.uuid_ops, {column} {pg_trgm}.gin_trgm_ops)"
    )
}

/// Verifies that every required B-tree lookup index (62 on the canonical and
/// schema 67 lookup tables, including the schema 57 and schema 60 indexes) and,
/// when `pg_trgm` and `btree_gin` are installed, the 3 `pg_trgm` GIN search
/// indexes exist in `current_schema()` and have `indisvalid = true`.
pub async fn clean_space_indexes_valid(connection: &mut PgConnection) -> Result<bool, SchemaError> {
    let trgm_ready = search_extensions_ready(connection).await?;
    let mut required = if trgm_ready {
        CLEAN_SPACE_INDEX_NAMES.len()
    } else {
        CLEAN_TABLE_BTREE_INDEXES.len()
    };
    required -= absent_lookup_index_count(connection).await?;
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&CLEAN_SPACE_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(valid_count == required as i64)
}

/// Verifies the clean lookup indexes while ignoring named indexes that did not
/// exist yet at an older schema fixture (for pre-expand chaos fixtures).
#[cfg(any(test, feature = "test-support"))]
pub async fn clean_space_indexes_valid_excluding(
    connection: &mut PgConnection,
    excluded: &[&str],
) -> Result<bool, SchemaError> {
    let trgm_ready = search_extensions_ready(connection).await?;
    let mut required = if trgm_ready {
        CLEAN_SPACE_INDEX_NAMES.len()
    } else {
        CLEAN_TABLE_BTREE_INDEXES.len()
    };
    required -= absent_lookup_index_count(connection).await?;
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&CLEAN_SPACE_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let excluded_valid: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(excluded)
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let excluded_expected = excluded
        .iter()
        .filter(|name| CLEAN_SPACE_INDEX_NAMES.contains(name))
        .count();
    Ok((valid_count - excluded_valid) == (required as i64 - excluded_expected as i64))
}

async fn runs_standing_active_predicate_current(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let predicate: Option<String> = sqlx::query_scalar(
        "SELECT pg_catalog.pg_get_expr(i.indpred, i.indrelid) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = 'runs_standing_active' \
           AND i.indisvalid",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(predicate
        .is_some_and(|expr| expr.contains("'automation'") && expr.contains("'standing_work'")))
}

pub(super) async fn all_concurrent_space_indexes_valid(
    connection: &mut PgConnection,
) -> Result<bool, SchemaError> {
    let trgm_ready = search_extensions_ready(connection).await?;
    let mut required = if trgm_ready {
        CONCURRENT_SPACE_INDEX_NAMES.len()
    } else {
        CLEAN_TABLE_BTREE_INDEXES.len() + 2
    };
    required -= absent_lookup_index_count(connection).await?;
    let valid_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1) \
           AND i.indisvalid",
    )
    .bind(&CONCURRENT_SPACE_INDEX_NAMES[..])
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(
        valid_count == required as i64
            && runs_standing_active_predicate_current(connection).await?,
    )
}

struct ConcurrentIndexCatalog {
    quoted_schema: String,
    table_columns: std::collections::HashMap<String, std::collections::HashSet<String>>,
    index_validity: std::collections::HashMap<String, bool>,
}

impl ConcurrentIndexCatalog {
    async fn ensure(
        &self,
        connection: &mut PgConnection,
        index_name: &str,
        table: &str,
        required_columns: &[&str],
        create_sql: &str,
    ) -> Result<(), SchemaError> {
        let Some(columns) = self.table_columns.get(table) else {
            return Ok(());
        };
        if !required_columns.iter().all(|col| columns.contains(*col)) {
            return Ok(());
        }
        match self.index_validity.get(index_name).copied() {
            Some(true) => return Ok(()),
            Some(false) => {
                let quoted = quote_pg_identifier(index_name);
                let drop_sql = format!(
                    "DROP INDEX CONCURRENTLY IF EXISTS {}.{quoted}",
                    self.quoted_schema
                );
                sqlx::query(sqlx::AssertSqlSafe(drop_sql))
                    .execute(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
            }
            None => {}
        }
        sqlx::query(sqlx::AssertSqlSafe(create_sql.to_owned()))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        Ok(())
    }
}

/// Ensures all 67 concurrent Space indexes (all 62 B-tree indexes on canonical,
/// schema 67 lookup, and schema 69 usage tables plus 3 `pg_trgm` GIN indexes,
/// plus `events_at` and `commands_created_at`) non-blockingly using
/// `CREATE INDEX CONCURRENTLY`.
/// Must run outside a transaction on an autocommit connection while holding
/// [`CONCURRENT_INDEX_SESSION_LOCK_KEY`].
pub async fn ensure_concurrent_space_indexes(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if all_concurrent_space_indexes_valid(connection).await? {
        return Ok(());
    }
    let schema = current_schema_name(connection).await?;
    let quoted_schema = quote_pg_identifier(&schema);
    // Bulk-fetch table columns and existing index validity in two catalog
    // queries instead of three round-trips per index across all clean specs.
    let column_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, a.attname::text \
         FROM pg_catalog.pg_attribute a \
         JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relkind IN ('r', 'p') \
           AND a.attnum > 0 \
           AND NOT a.attisdropped",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let mut table_columns: std::collections::HashMap<String, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    for (table, column) in column_rows {
        table_columns.entry(table).or_default().insert(column);
    }
    let index_rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT c.relname::text, i.indisvalid \
         FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() \
           AND c.relname = ANY($1)",
    )
    .bind(&CONCURRENT_SPACE_INDEX_NAMES[..])
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let mut index_validity: std::collections::HashMap<String, bool> =
        index_rows.into_iter().collect();
    if index_validity.get("runs_standing_active").copied() == Some(true)
        && !runs_standing_active_predicate_current(connection).await?
    {
        index_validity.insert("runs_standing_active".to_owned(), false);
    }
    let catalog = ConcurrentIndexCatalog {
        quoted_schema,
        table_columns,
        index_validity,
    };

    for spec in CLEAN_TABLE_BTREE_INDEXES {
        let concurrent_sql = spec.ddl.replace(
            "CREATE INDEX IF NOT EXISTS ",
            "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
        );
        catalog
            .ensure(
                connection,
                spec.name,
                spec.table,
                spec.required_columns,
                &concurrent_sql,
            )
            .await?;
    }
    let events_at_sql = V47_EVENTS_AT_INDEX.replace(
        "CREATE INDEX IF NOT EXISTS ",
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
    );
    let commands_created_at_sql = V48_COMMANDS_CREATED_AT_INDEX.replace(
        "CREATE INDEX IF NOT EXISTS ",
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
    );
    catalog
        .ensure(
            connection,
            "events_at",
            "events",
            &["space_id", "at"],
            &events_at_sql,
        )
        .await?;
    catalog
        .ensure(
            connection,
            "commands_created_at",
            "commands",
            &["space_id", "created_at"],
            &commands_created_at_sql,
        )
        .await?;
    let needs_trgm = CLEAN_TABLE_TRGM_INDEXES
        .iter()
        .any(|(index_name, table, col)| {
            catalog
                .table_columns
                .get(*table)
                .is_some_and(|cols| cols.contains("space_id") && cols.contains(*col))
                && catalog.index_validity.get(*index_name).copied() != Some(true)
        });
    if needs_trgm {
        let ext = match read_search_extensions(connection).await? {
            (Some(pg_trgm), Some(btree_gin)) => Some(SearchExtensionSchemas { pg_trgm, btree_gin }),
            _ => {
                let mut tx = connection
                    .begin()
                    .await
                    .map_err(crate::schema::schema_database)?;
                let resolved = match ensure_search_extensions_in_tx(&mut tx).await {
                    Ok(resolved) => resolved,
                    Err(err) => {
                        let _ = tx.rollback().await;
                        return Err(err);
                    }
                };
                tx.commit().await.map_err(crate::schema::schema_database)?;
                resolved
            }
        };
        if let Some(ext) = ext {
            for (index_name, table, col) in CLEAN_TABLE_TRGM_INDEXES {
                let ddl = trgm_index_ddl(true, index_name, table, col, &ext);
                catalog
                    .ensure(connection, index_name, table, &["space_id", col], &ddl)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Ensures the additive concurrent Space indexes exist and are valid, taking
/// the shared [`CONCURRENT_INDEX_SESSION_LOCK_KEY`] only when at least one
/// index is missing or `indisvalid = false`.
pub async fn ensure_concurrent_space_indexes_locked(
    connection: &mut PgConnection,
) -> Result<(), SchemaError> {
    if all_concurrent_space_indexes_valid(connection).await? {
        return Ok(());
    }
    let lock = acquire_schema_session_lock(connection, CONCURRENT_INDEX_SESSION_LOCK_KEY).await?;
    let result = ensure_concurrent_space_indexes(connection).await;
    let unlock = release_schema_session_lock(connection, lock).await;
    match (result, unlock) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(err), _) => Err(err),
        (Ok(()), Err(err)) => Err(err),
    }
}
