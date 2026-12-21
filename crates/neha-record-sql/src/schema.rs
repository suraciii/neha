//! The Space database schema.
//!
//! One SQLite database holds the record and the Space's secret-adjacent
//! tables. A home keeps it at a fixed name; the schema version lives inside
//! the database and is upgraded in place.

use sqlx::{Connection, SqliteConnection};

use neha::search::normalize_search_character;

pub use neha::schema::{
    APPROVAL_EXCEPTIONS_SCHEMA_VERSION, BACKGROUND_PROCESSES_SCHEMA_VERSION,
    CHANNEL_AUX_AND_LOCALE_SCHEMA_VERSION, COMMAND_TTL_SCHEMA_VERSION,
    COMPUTE_POOLS_SPACE_SCHEMA_VERSION, CONFIG_ENTITIES_SOT_SCHEMA_VERSION,
    CORE_ENTITIES_SOT_SCHEMA_VERSION, DIGEST_WATERMARKS_SCHEMA_VERSION,
    EVENT_RETENTION_SCHEMA_VERSION, LABS_OVERRIDES_SCHEMA_VERSION,
    LARGE_COLLECTIONS_SOT_SCHEMA_VERSION, LIBRARY_PINS_SCHEMA_VERSION,
    PAGE_PUBLIC_LINKS_SCHEMA_VERSION, PROJ_TABLES_RENAMED_SCHEMA_VERSION,
    RUN_ACTIONS_SOT_SCHEMA_VERSION, RUN_FINISHED_AT_SCHEMA_VERSION, SCHEMA_VERSION,
    SPACE_ENTITIES_RETIRED_SCHEMA_VERSION, SchemaError, WORKSPACE_ARCHIVES_SCHEMA_VERSION,
    build_schema_version, parse_schema_build_label, schema_build_label,
};

/// Maps a SQL backend failure into the pure schema error, preserving
/// PostgreSQL deadlock (`40P01`) classification for retryable callers.
pub fn schema_database(error: sqlx::Error) -> SchemaError {
    if error
        .as_database_error()
        .and_then(|db| db.code())
        .as_deref()
        == Some("40P01")
    {
        SchemaError::Deadlock(error.to_string())
    } else {
        SchemaError::Database(error.to_string())
    }
}

pub(crate) fn schema_sql_error(error: crate::store::sql_error::SqlError) -> SchemaError {
    match error {
        crate::store::sql_error::SqlError::Database(db) => schema_database(db),
        other => SchemaError::Database(other.to_string()),
    }
}

/// The dead Space-local identity tables retired by schema 39.
///
/// SQLite drops them in the schema 39 migration; PostgreSQL keeps them across
/// `--expand` for rolling N-1 compatibility and drops them during `--contract`.
pub const RETIRED_V39_TABLES: [&str; 7] = [
    "tokens",
    "sessions",
    "device_logins",
    "invitations",
    "invitation_notices",
    "authenticators",
    "passkeys",
];

/// The 14 legacy `proj_*` table names mapped to their canonical schema 54 names.
///
/// Kept as the single authoritative mapping for SQLite in-place renames,
/// PostgreSQL zero-downtime `--expand`/`--contract` mirror bridges, and offline
/// schema 53 -> 54 migration.
pub const V54_TABLE_RENAMES: [(&str, &str); 14] = [
    ("proj_messages", "messages"),
    ("proj_threads", "threads"),
    ("proj_files", "files"),
    ("proj_file_scopes", "file_scopes"),
    ("proj_runs", "runs"),
    ("proj_run_actions", "run_actions"),
    ("proj_approvals", "approvals"),
    ("proj_questions", "questions"),
    ("proj_pages", "pages"),
    ("proj_page_versions", "page_versions"),
    ("proj_compactions", "compactions"),
    ("proj_tasks", "tasks"),
    ("proj_standing_firings", "standing_firings"),
    ("proj_group_bot_activity", "group_bot_activity"),
];

/// The business tables added by the additive schema 37 expansion (excluding
/// `space_entities`, retired in schema 53, and using canonical schema 54 names).
///
/// SQLite adds the `messages_fts` virtual table separately. Its shadow
/// tables are implementation details and are not Space business tables.
pub const V37_TABLES: [&str; 13] = [
    "messages",
    "threads",
    "files",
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

/// The auxiliary tables added by the additive schema 38 expansion.
///
/// These tables are not projections: replay rebuilds neither reasoning text,
/// Run metadata, immutable usage billing records, nor quota configuration.
pub const V38_TABLES: [&str; 5] = [
    "run_reasoning",
    "run_metadata",
    "usage_records",
    "space_quota_policy",
    "space_member_quotas",
];

/// The auxiliary tables added by the additive schema 40 expansion.
///
/// `compute_usage_records` is not a projection: replay never rebuilds the
/// immutable Hosted Compute billing ledger, and ending a Run or a Computer
/// keeps its rows.
pub const V40_TABLES: [&str; 1] = ["compute_usage_records"];

/// The auxiliary tables added by the additive schema 42 expansion.
///
/// `channel_connections` holds one external chat connection per
/// `(user_id, channel_kind)`; `channel_run_origins` maps a Run back to the
/// connection that started it so a reply can reach the external account;
/// `channel_inbound_messages` records the external message ids this Space
/// already routed; `channel_approval_tags` keeps the final Approval tag
/// assignment across a restart. They are not projections: replay rebuilds none, and
/// deleting a connection deletes its origin and inbound rows explicitly.
pub const V42_TABLES: [&str; 4] = [
    "channel_approval_tags",
    "channel_connections",
    "channel_inbound_messages",
    "channel_run_origins",
];

/// The auxiliary tables added by the additive schema 44 expansion.
///
/// `background_processes` is the durable metadata of a Bot's background
/// process that outlives its Run. It carries no ciphertext: the launch secrets
/// keep living in `space_secrets` under the same master key. The table is not a
/// projection, so replay never rebuilds it and ending a process deletes its row
/// explicitly.
pub const V44_TABLES: [&str; 1] = ["background_processes"];

/// The auxiliary table added by the additive schema 45 expansion.
///
/// `computer_workspace_archives` is the durable archive ledger of one Hosted
/// Computer's Workspace: its archive state, when the Computer was last awake,
/// when its last Bot was removed, the archive generation, and the verified S3
/// object metadata. It is not a projection, so replay never rebuilds it, and
/// it is not part of the Event Record. The table carries no ciphertext and no
/// archive bytes; the object lives in the deployment's File store.
pub const V45_TABLES: [&str; 1] = ["computer_workspace_archives"];

/// The canonical entity/fact tables promoted out of `space_entities` in schema 50.
pub const V50_TABLES: [&str; 3] = ["memories", "vault_requests", "vault_uses"];

/// The canonical core runtime entity tables promoted out of `space_entities` in schema 51.
pub const V51_TABLES: [&str; 9] = [
    "bots",
    "computers",
    "computer_grants",
    "chats",
    "groups",
    "group_members",
    "boards",
    "board_grants",
    "standing_works",
];

/// The canonical config, security, preference, consent, screen, and active-run
/// tables promoted out of `space_entities` in schema 52.
pub const V52_TABLES: [&str; 18] = [
    "space_settings",
    "space_users",
    "providers",
    "models",
    "approval_rules",
    "skills",
    "mcps",
    "plugins",
    "vault_entries",
    "user_preferences",
    "notification_mutes",
    "first_use_consents",
    "script_run_consents",
    "owner_computer_consents",
    "screen_generations",
    "screen_moves",
    "active_runs",
    "active_run_entries",
];

/// The clean projection table added by the additive schema 56 expansion.
///
/// `page_public_links` holds the active public link of every Page whose owner
/// enabled one: the digest of the token it carries and the event that enabled
/// it. It is projected from `neha.page.public_link_enabled` and
/// `neha.page.public_link_revoked` alone, so replay rebuilds it identically.
pub const V56_TABLES: [&str; 1] = ["page_public_links"];

/// The auxiliary table added by the additive schema 58 expansion.
///
/// `library_pins` holds each User's pinned Files and Pages per Library scope.
/// It is a preference written and read directly, never an event projection:
/// replay and projection resets leave it untouched.
pub const V58_TABLES: [&str; 1] = ["library_pins"];

/// The clean projection table added by the additive schema 59 expansion.
///
/// `approval_exceptions` holds each User's per-user exception rules for the
/// approval prompt: one row per rule with its effect, human-readable text, and
/// enabled bit. It is projected from the schema 59 ApprovalException events
/// alone, so replay rebuilds it identically. It is a standard rowid table so
/// the offline migrator can page it.
pub const V59_TABLES: [&str; 1] = ["approval_exceptions"];

/// The clean projection table added by the additive schema 60 expansion.
///
/// `labs_overrides` holds per-User and Space-wide experimental (`Labs`) feature
/// flag overrides. It is projected from `neha.labs.set` events alone, so replay
/// rebuilds it identically. It is a standard rowid table so the offline migrator
/// can page it.
pub const V60_TABLES: [&str; 1] = ["labs_overrides"];

/// The three independent auxiliary tables added by the additive schema 61
/// expansion.
///
/// `channel_delivered_cards` persists delivered waiting cards and optional
/// Telegram `external_message_id` mappings across restarts and Cluster
/// passivations; `channel_missed_notices` holds a bounded digest of WeChat
/// notices skipped while the 24-hour window was closed; `user_locales` holds
/// each User's synced UI locale (`en-US` / `zh-CN`). None is projected from
/// events, so replay and projection resets leave them untouched. All three are
/// standard rowid tables so the offline migrator can page them.
pub const V61_TABLES: [&str; 3] = [
    "channel_delivered_cards",
    "channel_missed_notices",
    "user_locales",
];

/// The auxiliary table added by the additive schema 63 expansion.
///
/// `digest_watermarks` holds each User's Attention Digest read position: the
/// record cursor and wall time they last marked every recent Board Task result
/// seen. It is a preference written and read directly, never an event
/// projection: replay and projection resets leave it untouched.
pub const V63_TABLES: [&str; 1] = ["digest_watermarks"];
/// The projection table added by the additive schema 38 expansion.
///
/// `file_scopes` keys a File by `(chat_id, file_id)`, so a cold read can
/// restore the exact FileView one Conversation holds. The legacy `files`
/// keeps its single row per File ID for the download path.
/// The former `proj_message_cursors` table was retired in schema 51 (Phase B).
pub const V38_PROJECTION_TABLES: [&str; 1] = ["file_scopes"];

/// The statements that create the tables of schema version 1.
///
/// A database at version 1 already has them; a new database runs them too.
/// The retired `tokens` table is no longer created for fresh databases; real
/// historical databases carrying it drop it in schema 39.
pub const VERSION_ONE_STATEMENTS: [&str; 5] = [
    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "INSERT INTO meta (key, value) VALUES ('last_seq', '0')",
    "CREATE TABLE events (\
        seq INTEGER PRIMARY KEY, kind TEXT NOT NULL, class TEXT NOT NULL, \
        version INTEGER NOT NULL, at INTEGER NOT NULL, author TEXT NOT NULL, \
        acting TEXT, command TEXT, data TEXT NOT NULL)",
    "CREATE TABLE commands (\
        command_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, \
        first_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL, result TEXT)",
    "CREATE TABLE accounts (\
        id TEXT PRIMARY KEY, display_name TEXT NOT NULL UNIQUE, \
        password_hash TEXT NOT NULL, is_admin INTEGER NOT NULL, \
        created_at INTEGER NOT NULL)",
];

/// The statements that create the tables schema version 2 adds.
pub const VERSION_TWO_STATEMENTS: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS computer_codes (\
        device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, \
        poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
        machine TEXT NOT NULL, workspace TEXT NOT NULL, \
        owner TEXT, computer TEXT, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        tries INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS computer_tokens (\
        token_hash BLOB PRIMARY KEY, computer_id TEXT NOT NULL, \
        created_at INTEGER NOT NULL)",
];

/// The statements schema version 3 adds.
///
/// A Computer token is reserved with its claim, before the Computer is
/// published: `finalized` starts at 0 and only `finalize_pairing` makes the
/// token usable. Rows written before this version were all final, so the
/// column's default upgrades them to 1; every new insert names the value.
const VERSION_THREE_STATEMENTS: [&str; 1] =
    ["ALTER TABLE computer_tokens ADD COLUMN finalized INTEGER NOT NULL DEFAULT 1"];

/// The statements schema version 4 adds.
///
/// A local pairing ticket is stored only by its digest, for one start of the
/// Space; the clear table starts empty on every start.
const VERSION_FOUR_STATEMENTS: [&str; 1] = ["CREATE TABLE IF NOT EXISTS computer_tickets (\
        ticket_hash BLOB PRIMARY KEY, owner BLOB NOT NULL, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)"];

/// The statements schema version 5 adds.
///
/// Provider-native state is tied to one Model reply. It is not part of the
/// record: losing it costs only the reasoning context of a resumed run, so it
/// lives beside the events as a cache rather than as an Authority event.
const VERSION_FIVE_STATEMENTS: [&str; 1] = [
    "CREATE TABLE IF NOT EXISTS run_continuations (        run TEXT NOT NULL, step INTEGER NOT NULL, protocol TEXT NOT NULL,         provider TEXT NOT NULL, model TEXT NOT NULL, state TEXT NOT NULL,         PRIMARY KEY (run, step))",
];

/// The statements schema version 6 adds.
///
/// Version 6 carries record vocabulary instead of a table: a Provider can
/// refresh its Models, and a Bot stores its chosen Model and thinking level.
/// The marker makes a build without that vocabulary refuse the database
/// instead of stopping on an event it cannot decode.
const VERSION_SIX_STATEMENTS: [&str; 0] = [];

/// The statements schema version 7 adds.
///
/// Remote pairing counts waiting requests per source address and gives each
/// active code one hash. The source of an old row is the empty string: it was
/// never recorded, and it only matters while that row waits.
const VERSION_SEVEN_STATEMENTS: [&str; 2] = [
    "ALTER TABLE computer_codes ADD COLUMN source TEXT NOT NULL DEFAULT ''",
    "CREATE UNIQUE INDEX computer_codes_unclaimed_code \
     ON computer_codes(code_hash) WHERE owner IS NULL",
];

/// Version 8 originally added `device_logins`, retired in schema 39.
const VERSION_EIGHT_STATEMENTS: [&str; 0] = [];

/// Version 9 gives a User a role. A Space's first account becomes its Owner;
/// every other account starts as a Member. Its legacy `invitations` and
/// `invitation_notices` tables were retired in schema 39.
const VERSION_NINE_STATEMENTS: [&str; 3] = [
    "ALTER TABLE accounts ADD COLUMN role TEXT NOT NULL DEFAULT 'member'",
    "UPDATE accounts SET role = 'owner' WHERE id = \
        (SELECT id FROM accounts ORDER BY created_at ASC, id ASC LIMIT 1)",
    "UPDATE accounts SET is_admin = CASE WHEN role = 'member' THEN 0 ELSE 1 END",
];

/// Version 10 originally added `sessions`, retired in schema 39.
const VERSION_TEN_STATEMENTS: [&str; 0] = [];

/// Version 11 carries record vocabulary instead of a table: a Model states the
/// value each thinking level sends to its Provider. The marker makes a build
/// without that vocabulary refuse the database instead of failing to decode an
/// event it cannot read.
const VERSION_ELEVEN_STATEMENTS: [&str; 0] = [];

/// Version 12 carries record vocabulary instead of a table: an approval states
/// the cautions the User reads before allowing its action. The marker makes a
/// build without that vocabulary refuse the database instead of failing to
/// decode an event it cannot read.
const VERSION_TWELVE_STATEMENTS: [&str; 0] = [];

/// Version 13 carries record vocabulary instead of a table: a run a User
/// stopped ends with the `cancelled` status. The marker makes a build without
/// that vocabulary refuse the database instead of failing to decode the event
/// that records the end.
const VERSION_THIRTEEN_STATEMENTS: [&str; 0] = [];

/// Version 14 carries record vocabulary instead of a table: a Vault entry's
/// owner can change its label, hint, and Bots, and replace the sealed generation
/// that holds its value. The marker makes a build without that vocabulary refuse
/// the database instead of failing to decode an event it cannot read.
const VERSION_FOURTEEN_STATEMENTS: [&str; 0] = [];

/// Version 15 carries record vocabulary instead of a table: a Bot's owner can
/// change who else may use it. The marker makes a build without that vocabulary
/// refuse the database instead of failing to decode an event it cannot read.
const VERSION_FIFTEEN_STATEMENTS: [&str; 0] = [];

/// Version 16 originally added `invitations.label`, retired in schema 39.
const VERSION_SIXTEEN_STATEMENTS: [&str; 0] = [];

/// Version 17 originally added `authenticators`, retired in schema 39.
const VERSION_SEVENTEEN_STATEMENTS: [&str; 0] = [];

/// Version 18 keeps one account per display name however its ASCII letters
/// are cased. `lower` folds the whole value, where `COLLATE NOCASE` stops at
/// an embedded NUL, so the index and every lookup agree with the ASCII
/// comparison the rest of the Space uses.
const VERSION_EIGHTEEN_STATEMENTS: [&str; 1] =
    ["CREATE UNIQUE INDEX IF NOT EXISTS accounts_name_lower \
      ON accounts(lower(display_name))"];

/// Version 19 stores Vault values in SQLite so their writes commit with the
/// record events that name them. Old value files are deliberately not imported.
const VERSION_NINETEEN_STATEMENTS: [&str; 1] = ["CREATE TABLE IF NOT EXISTS vault_values (\
         entry TEXT PRIMARY KEY, owner TEXT NOT NULL, sealed TEXT NOT NULL, \
         ciphertext BLOB NOT NULL)"];

/// Version 20 carries Group membership and Message routing in the record vocabulary.
const VERSION_TWENTY_STATEMENTS: [&str; 0] = [];

/// Version 21 carries Bot response mode and Group deletion in the record vocabulary.
const VERSION_TWENTY_ONE_STATEMENTS: [&str; 0] = [];

/// Version 22 carries the Bot Message handoff projection in the record vocabulary.
const VERSION_TWENTY_TWO_STATEMENTS: [&str; 0] = [];

/// Version 23 carries Bot deletion and Group tombstones in the record vocabulary.
const VERSION_TWENTY_THREE_STATEMENTS: [&str; 0] = [];

/// Version 24 originally added `passkeys`, retired in schema 39.
const VERSION_TWENTY_FOUR_STATEMENTS: [&str; 0] = [];

/// Version 25 carries Questions and unattended request expiry in the record vocabulary.
const VERSION_TWENTY_FIVE_STATEMENTS: [&str; 0] = [];

/// Version 26 originally added `sessions.passkey_id`, retired in schema 39.
const VERSION_TWENTY_SIX_STATEMENTS: [&str; 0] = [];

/// Version 27 carries per-User notification mutes in the record vocabulary.
const VERSION_TWENTY_SEVEN_STATEMENTS: [&str; 0] = [];

/// Version 28 carries Standing Work in the record vocabulary.
const VERSION_TWENTY_EIGHT_STATEMENTS: [&str; 0] = [];

/// Version 29 carries steered Messages and the in-flight-mode preference in
/// the record vocabulary. No table changes.
const VERSION_TWENTY_NINE_STATEMENTS: [&str; 0] = [];

/// Version 30 binds a delegated Account subject to a Space's local Membership.
///
/// The record keeps writing only the local membership identifier; this table
/// is the one place a Space learns which delegated identity owns that row.
const VERSION_THIRTY_STATEMENTS: [&str; 1] = ["CREATE TABLE IF NOT EXISTS account_identities (\
        account_id TEXT PRIMARY KEY, issuer TEXT NOT NULL, \
        subject TEXT NOT NULL, created_at INTEGER NOT NULL, \
        UNIQUE(issuer, subject))"];

/// Version 31 carries an explicit assignee-clear flag in the Task vocabulary.
/// No table changes; a record that clears an assignee must not be read by a
/// build that would silently ignore the flag.
const VERSION_THIRTY_ONE_STATEMENTS: [&str; 0] = [];

/// Version 32 originally added `passkeys.name`, retired in schema 39.
const VERSION_THIRTY_TWO_STATEMENTS: [&str; 0] = [];

/// Version 33 moves Web Push subscriptions and sealed auxiliary secrets into
/// the database. Existing files are imported after the schema migration.
const VERSION_THIRTY_THREE_STATEMENTS: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS push_subscriptions (\
         endpoint TEXT PRIMARY KEY, account_id TEXT NOT NULL, session_id TEXT, \
         p256dh TEXT NOT NULL, auth TEXT NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_secrets (\
         name TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, updated_at INTEGER NOT NULL)",
];

/// Version 34 stores each Space master key only as KEK-sealed ciphertext.
const VERSION_THIRTY_FOUR_STATEMENTS: [&str; 1] =
    ["CREATE TABLE IF NOT EXISTS space_master_keys (\
         space_id TEXT PRIMARY KEY, ciphertext BLOB NOT NULL, \
         created_at INTEGER NOT NULL, kek_version INTEGER NOT NULL DEFAULT 1 \
         CHECK(kek_version = 1))"];

/// Version 35 originally added `device_logins.denied_at`, retired in schema 39.
const VERSION_THIRTY_FIVE_STATEMENTS: [&str; 0] = [];

/// Version 36 adds the Cluster rollout compatibility markers. SQLite keeps the
/// same physical schema; PostgreSQL applies the additive DDL explicitly through
/// `neha migrate-schema --expand`.
const VERSION_THIRTY_SIX_STATEMENTS: [&str; 0] = [];

pub const V37_EVENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS events_kind_seq ON events(kind, seq)";

/// Supports the first-carrier lookup used by File search without indexing
/// Messages that cannot carry a File.
pub const V37_SEARCH_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_chat_file_seq ON messages(chat_id, file_id, seq) WHERE file_id IS NOT NULL";

const SEARCH_FOLD_NUL_BACKFILL_MARKER: &str = "search_fold_nul_backfill_v1";

/// Version 37 adds the core entity/fact tables (`space_entities` was retired in
/// schema 53; the 14 `proj_*` tables were renamed to their canonical names and
/// `runs.actions_json` was dropped in schema 54).
///
/// Every table keeps SQLite's standard rowid so the offline migrator can page
/// it by `_rowid_`. Business columns use only the portable types shared with
/// PostgreSQL. The FTS5 virtual table and its shadow tables are excluded from
/// the business catalog and from offline migration.
pub const VERSION_THIRTY_SEVEN_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS messages (\
         message_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, run_id TEXT, \
         author TEXT NOT NULL, acting_id TEXT, text TEXT NOT NULL, text_folded TEXT NOT NULL, \
         file_id TEXT, card_json TEXT, at BIGINT NOT NULL, seq BIGINT NOT NULL, \
         reply_to_id TEXT, handoff_json TEXT, runs_json TEXT NOT NULL, \
         mentions_json TEXT NOT NULL, all_bots INTEGER NOT NULL, \
         compacted INTEGER NOT NULL, compacted_summary TEXT, automation_json TEXT, \
         bot_id TEXT, files_json TEXT, PRIMARY KEY (message_id))",
    "CREATE INDEX IF NOT EXISTS messages_chat_seq \
      ON messages(chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS messages_chat_thread_seq \
      ON messages(chat_id, thread_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS messages_run_seq ON messages(run_id, seq)",
    "CREATE TABLE IF NOT EXISTS threads (\
         thread_id TEXT NOT NULL, group_id TEXT NOT NULL, author TEXT NOT NULL, \
         preview TEXT NOT NULL, card_kind TEXT, file_id TEXT, created BIGINT NOT NULL, \
         created_seq BIGINT NOT NULL, reply_count INTEGER NOT NULL, latest_json TEXT, \
         participants_json TEXT NOT NULL, last_activity BIGINT NOT NULL, \
         last_activity_seq BIGINT NOT NULL, last_run_status TEXT NOT NULL, \
         PRIMARY KEY (thread_id))",
    "CREATE INDEX IF NOT EXISTS threads_group_activity \
      ON threads(group_id, last_activity_seq DESC)",
    "CREATE INDEX IF NOT EXISTS threads_group_status_activity \
      ON threads(group_id, last_run_status, last_activity_seq DESC)",
    "CREATE TABLE IF NOT EXISTS files (\
         file_id TEXT NOT NULL, chat_id TEXT NOT NULL, name TEXT NOT NULL, \
         name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, \
         size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, \
         seq BIGINT NOT NULL, PRIMARY KEY (file_id))",
    "CREATE INDEX IF NOT EXISTS files_chat_seq ON files(chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS files_author_seq ON files(author, seq DESC)",
    "CREATE INDEX IF NOT EXISTS files_sha256 ON files(sha256)",
    "CREATE TABLE IF NOT EXISTS runs (\
         run_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, bot_id TEXT NOT NULL, \
         acting_id TEXT NOT NULL, command_id TEXT NOT NULL, message_id TEXT NOT NULL, \
         origin TEXT NOT NULL, quiet INTEGER NOT NULL, standing_work_id TEXT, \
         standing_scheduled_at BIGINT, status TEXT NOT NULL, started_at BIGINT, \
         standing_command TEXT, standing_interval BIGINT, standing_generation BIGINT, \
         standing_manual INTEGER NOT NULL DEFAULT 0, \
         started_seq BIGINT, seq BIGINT NOT NULL, usage_seq BIGINT NOT NULL, \
         reply_id TEXT, error TEXT, approval_id TEXT, vault_request_id TEXT, \
         question_id TEXT, cwd TEXT, cwd_writable INTEGER NOT NULL, computer_id TEXT, \
         access_json TEXT, usage_uncached_input BIGINT NOT NULL, \
         usage_cache_read BIGINT NOT NULL, usage_cache_write BIGINT NOT NULL, \
         usage_output BIGINT NOT NULL, usage_reasoning BIGINT NOT NULL, \
         steps_json TEXT NOT NULL, plan_json TEXT NOT NULL, \
         waiting_json TEXT, subagent TEXT, subagent_title TEXT, subagent_parent TEXT, \
         input TEXT, result TEXT, delivered INTEGER NOT NULL DEFAULT 0, \
         tainted INTEGER, finished_at BIGINT, PRIMARY KEY (run_id))",
    "CREATE INDEX IF NOT EXISTS runs_bot_started ON runs(bot_id, started_at)",
    "CREATE INDEX IF NOT EXISTS runs_chat_seq ON runs(chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS runs_status_started ON runs(status, started_at)",
    "CREATE TABLE IF NOT EXISTS run_actions (\
         action_id TEXT NOT NULL, run_id TEXT NOT NULL, step INTEGER NOT NULL, \
         seq BIGINT NOT NULL, tool TEXT NOT NULL, arguments_json TEXT NOT NULL, \
         server_id TEXT, computer_id TEXT, skill_id TEXT, script TEXT, script_sha256 TEXT, \
         finished INTEGER NOT NULL, status TEXT NOT NULL, output TEXT NOT NULL, \
         shell_json TEXT, truncated INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL, \
         error TEXT, image_sha256 TEXT, screenshot_generation BIGINT, PRIMARY KEY (action_id))",
    "CREATE INDEX IF NOT EXISTS run_actions_run_step_seq \
      ON run_actions(run_id, step, seq)",
    "CREATE INDEX IF NOT EXISTS run_actions_run_action \
      ON run_actions(run_id, action_id)",
    "CREATE TABLE IF NOT EXISTS approvals (\
         approval_id TEXT NOT NULL, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, \
         bot_id TEXT NOT NULL, action_id TEXT NOT NULL, tool TEXT NOT NULL, \
         summary TEXT NOT NULL, reason TEXT NOT NULL, decided INTEGER, \
         expired INTEGER NOT NULL, expires_at BIGINT, seq BIGINT NOT NULL, \
         handoff INTEGER NOT NULL, card_json TEXT NOT NULL, PRIMARY KEY (approval_id))",
    "CREATE INDEX IF NOT EXISTS approvals_chat_seq \
      ON approvals(chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS approvals_pending ON approvals(chat_id, expires_at) \
      WHERE decided IS NULL AND expired = 0",
    "CREATE TABLE IF NOT EXISTS questions (\
         question_id TEXT NOT NULL, message_id TEXT, run_id TEXT NOT NULL, \
         chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, \
         step INTEGER NOT NULL, call TEXT NOT NULL, \
         input_json TEXT NOT NULL, decision_json TEXT, answer_id TEXT, \
         expired INTEGER NOT NULL, closed INTEGER NOT NULL, expires_at BIGINT, \
         seq BIGINT NOT NULL, call_index INTEGER NOT NULL DEFAULT 0, \
         answer_app_context_seq BIGINT, answer_app_context_json TEXT, \
         PRIMARY KEY (question_id))",
    "CREATE INDEX IF NOT EXISTS questions_chat_seq \
      ON questions(chat_id, seq DESC)",
    "CREATE INDEX IF NOT EXISTS questions_pending ON questions(chat_id, expires_at) \
      WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
    "CREATE INDEX IF NOT EXISTS questions_run ON questions(run_id)",
    "CREATE TABLE IF NOT EXISTS pages (\
         page_id TEXT NOT NULL, chat_id TEXT NOT NULL, owner_id TEXT NOT NULL, \
         bot_id TEXT NOT NULL, title TEXT NOT NULL, access TEXT NOT NULL, \
         read_only INTEGER NOT NULL, current_version INTEGER NOT NULL, \
         media_type TEXT NOT NULL, size BIGINT NOT NULL, sha256 TEXT NOT NULL, \
         created BIGINT NOT NULL, updated BIGINT NOT NULL, seq BIGINT NOT NULL, \
         PRIMARY KEY (page_id))",
    "CREATE INDEX IF NOT EXISTS pages_owner_updated ON pages(owner_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS pages_bot_updated ON pages(bot_id, updated DESC)",
    "CREATE INDEX IF NOT EXISTS pages_chat_updated ON pages(chat_id, updated DESC)",
    "CREATE TABLE IF NOT EXISTS page_versions (\
         page_id TEXT NOT NULL, version INTEGER NOT NULL, media_type TEXT NOT NULL, \
         size BIGINT NOT NULL, sha256 TEXT NOT NULL, at BIGINT NOT NULL, \
         seq BIGINT NOT NULL, PRIMARY KEY (page_id, version))",
    "CREATE INDEX IF NOT EXISTS page_versions_page_seq \
      ON page_versions(page_id, seq DESC)",
    "CREATE TABLE IF NOT EXISTS compactions (\
         chat_id TEXT NOT NULL, thread_id TEXT, thread_key TEXT NOT NULL, \
         bot_id TEXT NOT NULL, up_to_seq BIGINT NOT NULL, summary TEXT NOT NULL, \
         seq BIGINT NOT NULL, PRIMARY KEY (chat_id, thread_key, bot_id))",
    "CREATE INDEX IF NOT EXISTS compactions_chat_bot \
      ON compactions(chat_id, bot_id)",
    "CREATE TABLE IF NOT EXISTS tasks (\
         task_id TEXT NOT NULL, group_id TEXT NOT NULL, root_message_id TEXT NOT NULL, \
         thread_id TEXT NOT NULL, owner_id TEXT NOT NULL, assignee_id TEXT, \
         state TEXT NOT NULL, active_run_id TEXT, claimed_by_id TEXT, \
         created BIGINT NOT NULL, changed_seq BIGINT NOT NULL, tags_json TEXT NOT NULL, \
         needs_json TEXT NOT NULL, PRIMARY KEY (task_id))",
    "CREATE INDEX IF NOT EXISTS tasks_group_state_changed \
      ON tasks(group_id, state, changed_seq DESC)",
    "CREATE INDEX IF NOT EXISTS tasks_active_run ON tasks(active_run_id)",
    "CREATE INDEX IF NOT EXISTS tasks_owner_changed \
      ON tasks(owner_id, changed_seq DESC)",
    "CREATE TABLE IF NOT EXISTS standing_firings (\
         work_id TEXT NOT NULL, scheduled_at BIGINT NOT NULL, fired_at BIGINT NOT NULL, \
         seq BIGINT, \
         outcome_json TEXT NOT NULL, run_id TEXT, run_status TEXT, run_error TEXT, \
         PRIMARY KEY (work_id, scheduled_at))",
    "CREATE INDEX IF NOT EXISTS standing_firings_run ON standing_firings(run_id)",
    "CREATE INDEX IF NOT EXISTS standing_firings_work_fired \
      ON standing_firings(work_id, fired_at DESC)",
    "CREATE TABLE IF NOT EXISTS group_bot_activity (\
         group_id TEXT NOT NULL, bot_id TEXT NOT NULL, last_message_id TEXT NOT NULL, \
         last_seq BIGINT NOT NULL, PRIMARY KEY (group_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_group \
      ON group_bot_activity(bot_id, group_id)",
    "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_seq \
      ON group_bot_activity(bot_id, last_seq DESC)",
    "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(\
         message_id UNINDEXED, chat_id UNINDEXED, text_folded, \
         tokenize = 'trigram case_sensitive 1')",
];

/// The projection table schema 38 adds for exact per-Conversation File reads.
///
/// A File is keyed by `(chat_id, file_id)`, so the same File ID in two
/// Conversations keeps two rows and a missing row means the File is absent
/// from that Conversation rather than hidden by a single-row projection.
const VERSION_THIRTY_EIGHT_FILE_SCOPE_STATEMENTS: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS file_scopes (\
         chat_id TEXT NOT NULL, file_id TEXT NOT NULL, name TEXT NOT NULL, \
         name_folded TEXT NOT NULL, media_type TEXT NOT NULL, sha256 TEXT NOT NULL, \
         size BIGINT NOT NULL, author TEXT NOT NULL, acting_id TEXT, at BIGINT NOT NULL, \
         seq BIGINT NOT NULL, PRIMARY KEY (chat_id, file_id))",
    "CREATE INDEX IF NOT EXISTS file_scopes_file ON file_scopes(file_id)",
];

/// Additive schema 38 billing ledger and Space Member monthly quota tables.
const VERSION_THIRTY_EIGHT_BILLING_STATEMENTS: [&str; 9] = [
    "CREATE TABLE IF NOT EXISTS usage_records (\
         id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, \
         month_key TEXT NOT NULL, day_key TEXT NOT NULL, acting_user_id TEXT NOT NULL, \
         bot_id TEXT, bot_name TEXT, run_id TEXT, call_kind TEXT NOT NULL, \
         provider_scope TEXT NOT NULL, provider_id TEXT NOT NULL, provider_name TEXT NOT NULL, \
         model_name TEXT NOT NULL, uncached_input BIGINT NOT NULL, cache_read BIGINT NOT NULL, \
         cache_write BIGINT NOT NULL, output BIGINT NOT NULL, reasoning BIGINT NOT NULL, \
         cost_micro_usd BIGINT NOT NULL, cache_savings_micro_usd BIGINT NOT NULL, \
         pricing_status TEXT NOT NULL, deployment_synced INTEGER NOT NULL DEFAULT 1, \
         PRIMARY KEY (id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS usage_records_idempotency ON usage_records(idempotency_key)",
    "CREATE INDEX IF NOT EXISTS usage_records_month_user_scope ON usage_records(month_key, acting_user_id, provider_scope)",
    "CREATE INDEX IF NOT EXISTS usage_records_user_created ON usage_records(acting_user_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS usage_records_scope_created ON usage_records(provider_scope, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS usage_records_run ON usage_records(run_id)",
    "CREATE INDEX IF NOT EXISTS usage_records_unsynced_deployment ON usage_records(created_at ASC) WHERE provider_scope = 'deployment' AND deployment_synced = 0",
    "CREATE TABLE IF NOT EXISTS space_quota_policy (\
         policy_key TEXT NOT NULL, default_monthly_limit_micro_usd BIGINT, \
         default_deployment_model TEXT, updated_at BIGINT NOT NULL, updated_by TEXT, \
         PRIMARY KEY (policy_key))",
    "CREATE TABLE IF NOT EXISTS space_member_quotas (\
         user_id TEXT NOT NULL, mode TEXT NOT NULL, monthly_limit_micro_usd BIGINT, \
         updated_at BIGINT NOT NULL, updated_by TEXT NOT NULL, PRIMARY KEY (user_id))",
];

/// Version 38 stores reasoning text, Run Model metadata, the `proj_file_scopes`
/// projection, immutable usage billing records, and Space Member monthly quotas.
///
/// All tables keep SQLite's standard rowid for offline logical migration.
/// Auxiliary and billing tables survive projection rebuilds and are not removed
/// when Runs or Bots end.
pub const VERSION_THIRTY_EIGHT_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS run_reasoning (\
         run TEXT NOT NULL, step INTEGER NOT NULL, text TEXT, preview TEXT NOT NULL, \
         text_bytes INTEGER NOT NULL, omitted_bytes BIGINT NOT NULL DEFAULT 0, \
         redacted INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (run, step))",
    "CREATE TABLE IF NOT EXISTS run_metadata (\
         run TEXT NOT NULL, model_name TEXT NOT NULL, thinking_level TEXT, \
         PRIMARY KEY (run))",
    VERSION_THIRTY_EIGHT_FILE_SCOPE_STATEMENTS[0],
    VERSION_THIRTY_EIGHT_FILE_SCOPE_STATEMENTS[1],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[0],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[1],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[2],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[3],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[4],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[5],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[6],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[7],
    VERSION_THIRTY_EIGHT_BILLING_STATEMENTS[8],
];

/// Supports the global recent-Run read without sorting the projection.
pub const V38_RUN_SEQ_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_seq_desc ON runs(seq DESC)";

/// Supports one Subagent's earlier turns without scanning a Chat's Runs.
pub const V38_SUBAGENT_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_history ON runs(subagent, chat_id, bot_id, acting_id, seq DESC)";

/// Supports the acting User's terminal Run page without sorting all history.
pub const V38_RUN_HISTORY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_history ON runs(acting_id, subagent, COALESCE(started_seq, seq) DESC, chat_id, bot_id) WHERE subagent IS NULL AND status IN ('succeeded', 'failed', 'cancelled')";

/// Supports one Conversation or Thread's Subagent catalog by its SQL anchor.
pub const V38_SUBAGENT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_thread ON runs(chat_id, thread_id, bot_id, acting_id, subagent, seq DESC) WHERE subagent IS NOT NULL";

/// Supports the latest matching quiet check without sorting a Work's history.
pub const V38_STANDING_BASELINE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_baseline ON runs(standing_work_id, standing_scheduled_at DESC, seq DESC) WHERE quiet = 1 AND status IN ('succeeded', 'failed')";

/// Supports the Board scheduler's ready Task scan without terminal history.
pub const V38_TASK_READY_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_group_ready ON tasks(group_id, task_id) WHERE state = 'ready' AND active_run_id IS NULL";

/// Supports the queue's active-Run count without terminal history.
pub const V38_ACTIVE_BOT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot ON runs(bot_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";
pub const V62_ACTIVE_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_bot_chat ON runs(bot_id, chat_id, seq) WHERE subagent IS NULL AND status IN ('queued', 'running')";

/// Supports one Bot's finished, unread Subagent deliveries.
pub const V38_PENDING_DELIVERY_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_pending_delivery ON runs(bot_id, seq) WHERE subagent IS NOT NULL AND delivered = 0 AND status IN ('succeeded', 'failed', 'cancelled')";

/// Supports one Bot's active Subagent lanes without scanning terminal Runs.
pub const V38_ACTIVE_SUBAGENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_active_subagent ON runs(bot_id, subagent, seq) WHERE subagent IS NOT NULL AND status IN ('queued', 'running', 'waiting')";

/// Supports active Standing Work Runs without scanning terminal Runs.
pub const V38_STANDING_ACTIVE_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_active ON runs(standing_work_id, seq) WHERE origin = 'standing_work' AND status IN ('queued', 'running', 'waiting')";

/// Supports quiet Standing Work occurrence lookups without scanning normal Runs.
pub const V38_STANDING_QUIET_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_standing_quiet ON runs(standing_work_id, standing_scheduled_at, seq) WHERE quiet = 1";

/// Supports hot Approval hydration by Run id without scanning `approvals`.
pub const V46_APPROVALS_RUN_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS approvals_run ON approvals(run_id)";

/// Supports Thread status refresh without scanning all Runs in a Group.
pub const V46_RUNS_CHAT_THREAD_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_chat_thread_seq ON runs(chat_id, thread_id, seq DESC) WHERE subagent IS NULL";

/// Supports Subagent child lookups by parent Run id without scanning `runs`.
pub const V46_RUNS_SUBAGENT_PARENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS runs_subagent_parent ON runs(subagent_parent) WHERE subagent IS NOT NULL";

/// Additive columns applied to an already expanded schema 37 database.
const V37_RUN_COLUMN_STATEMENTS: [&str; 6] = [
    "ALTER TABLE runs ADD COLUMN subagent TEXT",
    "ALTER TABLE runs ADD COLUMN subagent_title TEXT",
    "ALTER TABLE runs ADD COLUMN subagent_parent TEXT",
    "ALTER TABLE runs ADD COLUMN input TEXT",
    "ALTER TABLE runs ADD COLUMN result TEXT",
    "ALTER TABLE runs ADD COLUMN delivered INTEGER NOT NULL DEFAULT 0",
];

/// Additive Watcher identity columns; old rows keep NULL/0 and use Hot fallback.
const V38_RUN_BASELINE_COLUMN_STATEMENTS: [&str; 4] = [
    "ALTER TABLE runs ADD COLUMN standing_command TEXT",
    "ALTER TABLE runs ADD COLUMN standing_interval BIGINT",
    "ALTER TABLE runs ADD COLUMN standing_generation BIGINT",
    "ALTER TABLE runs ADD COLUMN standing_manual INTEGER NOT NULL DEFAULT 0",
];

/// Additive Standing Work history order; legacy rows keep NULL and use Hot.
const V38_STANDING_HISTORY_COLUMN_STATEMENT: &str =
    "ALTER TABLE standing_firings ADD COLUMN seq BIGINT";

/// Additive Message attribution; a row written before it reads as coming from
/// no Automation, which is what those Messages did.
const MESSAGE_AUTOMATION_COLUMN_STATEMENT: &str =
    "ALTER TABLE messages ADD COLUMN automation_json TEXT";

/// Version 39 drops the 7 dead Space-local identity tables retired by Protocol 25.
const VERSION_THIRTY_NINE_STATEMENTS: [&str; 7] = [
    "DROP TABLE IF EXISTS tokens",
    "DROP TABLE IF EXISTS sessions",
    "DROP TABLE IF EXISTS device_logins",
    "DROP TABLE IF EXISTS invitations",
    "DROP TABLE IF EXISTS invitation_notices",
    "DROP TABLE IF EXISTS authenticators",
    "DROP TABLE IF EXISTS passkeys",
];

/// The partial index the reconciliation read uses for unsynced Deployment rows.
///
/// Kept as its own constant so the migration's idempotent repair path installs
/// an index added after the table first shipped, the same way the schema 38
/// Thread index is repaired.
const V40_UNSYNCED_DEPLOYMENT_INDEX: &str = "CREATE INDEX IF NOT EXISTS \
    compute_usage_unsynced_deployment \
    ON compute_usage_records(created_at ASC) \
    WHERE billing_scope = 'deployment' AND deployment_synced = 0";

/// Version 40 adds the immutable Hosted Compute usage ledger.
///
/// Every column is TEXT, BIGINT, or INTEGER so the offline logical migration
/// can copy the table to PostgreSQL unchanged. The partial index serves the
/// reconciliation read that only ever looks at unsynced Deployment rows.
const VERSION_FORTY_STATEMENTS: [&str; 6] = [
    "CREATE TABLE IF NOT EXISTS compute_usage_records (\
         id TEXT NOT NULL, idempotency_key TEXT NOT NULL, created_at BIGINT NOT NULL, \
         month_key TEXT NOT NULL, day_key TEXT NOT NULL, owner_user_id TEXT NOT NULL, \
         computer_id TEXT NOT NULL, computer_name TEXT NOT NULL, \
         is_default INTEGER NOT NULL DEFAULT 0, session_id TEXT NOT NULL, \
         slice_index INTEGER NOT NULL, duration_seconds INTEGER NOT NULL, \
         billing_scope TEXT NOT NULL, rate_micro_usd_per_hour INTEGER NOT NULL, \
         cost_micro_usd INTEGER NOT NULL, \
         deployment_synced INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS compute_usage_idempotency \
      ON compute_usage_records(idempotency_key)",
    "CREATE INDEX IF NOT EXISTS compute_usage_month_owner \
      ON compute_usage_records(month_key, owner_user_id)",
    "CREATE INDEX IF NOT EXISTS compute_usage_owner_created \
      ON compute_usage_records(owner_user_id, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS compute_usage_created \
      ON compute_usage_records(created_at DESC)",
    V40_UNSYNCED_DEPLOYMENT_INDEX,
];

/// Version 41 records the target Computer of every projected action.
///
/// The column is added by [`ensure_v41_action_column`], which both a fresh
/// database and an upgraded one pass through, so the migration list is empty.
const VERSION_FORTY_ONE_STATEMENTS: [&str; 0] = [];

/// Version 42 adds the external channel connections and Run origins.
///
/// Every business column uses a portable TEXT, BIGINT, or INTEGER type so the
/// offline logical migration can copy both tables to PostgreSQL unchanged. The
/// poll index serves the reconciliation scan that only looks at active
/// connections and their Pod leases.
const VERSION_FORTY_TWO_STATEMENTS: [&str; 9] = [
    "CREATE TABLE IF NOT EXISTS channel_connections (\
         id TEXT PRIMARY KEY, user_id TEXT NOT NULL, channel_kind TEXT NOT NULL, \
         target_bot_id TEXT, external_bot_id TEXT NOT NULL, \
         external_user_id TEXT NOT NULL, base_url TEXT NOT NULL, \
         sync_cursor TEXT NOT NULL DEFAULT '', \
         last_context_token TEXT NOT NULL DEFAULT '', last_inbound_at INTEGER, \
         sync_mode TEXT NOT NULL DEFAULT 'smart', \
         status TEXT NOT NULL DEFAULT 'active', \
         token_generation INTEGER NOT NULL DEFAULT 1, paused_until INTEGER, \
         last_error TEXT, poller_pod_id TEXT, poller_lease_until INTEGER, \
         created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS channel_connections_user_kind \
      ON channel_connections(user_id, channel_kind)",
    "CREATE INDEX IF NOT EXISTS idx_channel_connections_poll \
      ON channel_connections(status, poller_lease_until)",
    "CREATE TABLE IF NOT EXISTS channel_run_origins (\
         run_id TEXT PRIMARY KEY, connection_id TEXT NOT NULL, \
         created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS idx_channel_run_origins_connection \
      ON channel_run_origins(connection_id)",
    // One external message is routed at most once, even when a cursor write
    // fails and the next long poll returns the same page again.
    "CREATE TABLE IF NOT EXISTS channel_inbound_messages (\
         connection_id TEXT NOT NULL, message_id TEXT NOT NULL, \
         action TEXT NOT NULL, created_at INTEGER NOT NULL, \
         PRIMARY KEY(connection_id, message_id))",
    "CREATE INDEX IF NOT EXISTS idx_channel_inbound_messages_created \
      ON channel_inbound_messages(created_at)",
    // The final tag assignment persists so a restart keeps an old card bound
    // to its own Approval instead of handing its number to a newer one.
    "CREATE TABLE IF NOT EXISTS channel_approval_tags (\
         connection_id TEXT NOT NULL, approval_id TEXT NOT NULL, \
         tag TEXT NOT NULL, created_at INTEGER NOT NULL, \
         PRIMARY KEY(connection_id, approval_id))",
    "CREATE UNIQUE INDEX IF NOT EXISTS channel_approval_tags_tag \
      ON channel_approval_tags(connection_id, tag)",
];

/// Version 43 records whether each finished Run read external untrusted text.
///
/// The column is added by [`ensure_v43_tainted_column`], which both a fresh
/// database and an upgraded one pass through, so the migration list is empty.
const VERSION_FORTY_THREE_STATEMENTS: [&str; 0] = [];

/// Version 44 adds the durable background-process metadata.
///
/// Every business column uses a portable `TEXT`, `BIGINT`, or `INTEGER` type so
/// the offline logical migration can copy the table to PostgreSQL unchanged.
/// A process belongs to one Computer and one session on that Computer, so its
/// primary key is that pair; a Computer that restarts picks a new boot scope
/// and therefore never collides with a session recorded by an earlier run. The
/// owner index serves the per-owner listing and the chat index serves the
/// cascade cleanup of a Conversation, its Threads, and its Groups. The table
/// stores only metadata and a command summary scrubbed before it is written;
/// the launch secrets live in `space_secrets`.
const VERSION_FORTY_FOUR_STATEMENTS: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS background_processes (\
         computer_id TEXT NOT NULL, session_id TEXT NOT NULL, \
         bot_id TEXT NOT NULL, chat_id TEXT NOT NULL, thread_id TEXT, \
         origin_message_id TEXT NOT NULL, acting_user_id TEXT NOT NULL, \
         owner_key TEXT NOT NULL, label TEXT NOT NULL DEFAULT '', \
         command_summary TEXT NOT NULL, cwd TEXT NOT NULL, \
         pty INTEGER NOT NULL, notify_on_exit INTEGER NOT NULL, \
         watch_id INTEGER, watch_idle_secs INTEGER, watch_max_secs INTEGER, \
         consecutive_auto_wakes INTEGER NOT NULL DEFAULT 0, \
         status TEXT NOT NULL, exit_code INTEGER, \
         created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, \
         exited_at INTEGER, expires_at INTEGER, \
         PRIMARY KEY(computer_id, session_id))",
    "CREATE INDEX IF NOT EXISTS background_processes_owner \
      ON background_processes(bot_id, owner_key)",
    "CREATE INDEX IF NOT EXISTS background_processes_chat \
      ON background_processes(chat_id, thread_id)",
];

/// Version 45 adds the Hosted Computer Workspace archive ledger.
///
/// Every column uses a portable `TEXT`, `BIGINT`, or `INTEGER` type so the
/// offline logical migration can copy the table to PostgreSQL unchanged. The
/// pair `(space_id, computer_id)` is the key in PostgreSQL and `computer_id`
/// alone is the key in this single-Space database. Timestamps are Unix
/// microseconds, matching `space_next_wakeups`, so an archive deadline
/// compares directly with the persistent wakeup index.
const VERSION_FORTY_FIVE_STATEMENTS: [&str; 1] =
    ["CREATE TABLE IF NOT EXISTS computer_workspace_archives (\
         computer_id TEXT NOT NULL, \
         state TEXT NOT NULL, \
         last_awake_at INTEGER NOT NULL, \
         unassigned_since INTEGER, \
         archive_generation INTEGER NOT NULL DEFAULT 0, \
         object_key TEXT, \
         sha256 TEXT, \
         bytes INTEGER, \
         updated_at INTEGER NOT NULL, \
         PRIMARY KEY(computer_id))"];

/// Version 46 records the Cluster Pod compute pool placement on PostgreSQL.
///
/// `cluster_nodes` is a PostgreSQL-only membership table: a single-Space
/// SQLite Home has no Pod membership to place, so the SQLite schema advances
/// only its version and reader gate. PostgreSQL adds
/// `cluster_nodes.compute_pool` and its index in `postgres::schema`.
const VERSION_FORTY_SIX_STATEMENTS: [&str; 0] = [];

/// Supports bounded retention pruning of `events` by timestamp (`at`).
pub const V47_EVENTS_AT_INDEX: &str = "CREATE INDEX IF NOT EXISTS events_at ON events(at)";

/// Version 47 adds `events_at` for bounded `events` retention pruning and
/// gates `floor_seq` pruning semantics across Cluster rolling upgrades.
///
/// The index is installed by [`ensure_v37_columns`] once `events.at` is
/// present (matching `V37_EVENT_INDEX`), so legacy restore fixtures predating
/// the column are skipped safely.
const VERSION_FORTY_SEVEN_STATEMENTS: [&str; 0] = [];

/// Supports bounded TTL pruning of settled `commands` idempotency receipts.
pub const V48_COMMANDS_CREATED_AT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS commands_created_at ON commands(created_at)";

/// Version 48 adds `commands.created_at` and its `commands_created_at` index
/// for bounded 7-day idempotency receipt TTL cleanup.
///
/// The column and index are installed by [`ensure_v48_commands_column`] inside
/// [`ensure_v37_columns`] so synthetic partial restore fixtures without a
/// `commands` table are skipped safely.
const VERSION_FORTY_EIGHT_STATEMENTS: [&str; 0] = [];

/// Supports hourly Standing Work admission-window counts directly on
/// `standing_firings` without retaining `standing_admissions` in hot state.
pub const V49_STANDING_FIRINGS_ADMITTED_INDEX: &str = "CREATE INDEX IF NOT EXISTS \
    standing_firings_admitted ON standing_firings(fired_at DESC) \
    WHERE run_id IS NOT NULL";

/// Version 49 adds `run_actions.screenshot_generation`, `messages.bot_id` (with
/// one-time historical Bot backfill), and `standing_firings_admitted`, and
/// drops the unused legacy `proj_runs_standing_seq` index.
///
/// Applied idempotently inside [`ensure_v49_schema`] from [`ensure_v37_columns`]
/// so partial synthetic restore fixtures are handled safely.
const VERSION_FORTY_NINE_STATEMENTS: [&str; 0] = [];

/// Supports `(group_id, thread_id)` Task lookup without scanning Hot `State::tasks`.
pub const V50_TASKS_GROUP_THREAD_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS tasks_group_thread ON tasks(group_id, thread_id)";

/// Supports bound (`claimed` / `blocked`) Task lookup by claiming Bot and Board.
pub const V50_TASKS_BOUND_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_bound \
    ON tasks(claimed_by_id, group_id) WHERE state IN ('claimed', 'blocked')";

/// Supports assigned Task lookup by assignee Bot.
pub const V50_TASKS_ASSIGNEE_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_assignee \
    ON tasks(assignee_id) WHERE assignee_id IS NOT NULL";

const V50_SQLITE_SCHEMA: [&str; 11] = [
    "CREATE TABLE IF NOT EXISTS memories (\
        memory_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, kind TEXT NOT NULL, \
        scope TEXT NOT NULL, scope_id TEXT, author_id TEXT NOT NULL, \
        author_bot INTEGER NOT NULL, acting_id TEXT NOT NULL, \
        source_id TEXT NOT NULL, source_kind TEXT NOT NULL, text TEXT NOT NULL, \
        at INTEGER NOT NULL, seq INTEGER NOT NULL, \
        superseded INTEGER NOT NULL DEFAULT 0, superseded_by TEXT)",
    "CREATE INDEX IF NOT EXISTS memories_bot_seq ON memories(bot_id, seq ASC)",
    "CREATE INDEX IF NOT EXISTS memories_bot_active_seq \
      ON memories(bot_id, seq ASC) WHERE superseded = 0",
    "CREATE TABLE IF NOT EXISTS vault_requests (\
        request_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, chat_id TEXT NOT NULL, \
        bot_id TEXT NOT NULL, acting_id TEXT NOT NULL, step INTEGER NOT NULL, \
        call_index INTEGER NOT NULL, call_id TEXT NOT NULL, kind TEXT NOT NULL, \
        name TEXT NOT NULL, label TEXT NOT NULL, purpose TEXT NOT NULL, \
        replace_id TEXT, template TEXT, schema_json TEXT, defaults_json TEXT, \
        ephemeral_only INTEGER NOT NULL DEFAULT 0, granted_entry_id TEXT, \
        granted_persistent INTEGER NOT NULL DEFAULT 0, \
        saved INTEGER NOT NULL DEFAULT 0, declined INTEGER NOT NULL DEFAULT 0, \
        expired INTEGER NOT NULL DEFAULT 0, answered INTEGER NOT NULL DEFAULT 0, \
        expires_at INTEGER, seq INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS vault_requests_acting_chat_seq \
      ON vault_requests(acting_id, chat_id, seq ASC)",
    "CREATE INDEX IF NOT EXISTS vault_requests_run_call \
      ON vault_requests(run_id, step, call_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_bot ON vault_requests(bot_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_chat ON vault_requests(chat_id)",
    "CREATE INDEX IF NOT EXISTS vault_requests_pending \
      ON vault_requests(seq ASC) \
      WHERE saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 AND granted_entry_id IS NULL",
    "CREATE TABLE IF NOT EXISTS vault_uses (\
        entry_id TEXT NOT NULL, computer_id TEXT NOT NULL, \
        PRIMARY KEY(entry_id, computer_id))",
    "CREATE INDEX IF NOT EXISTS vault_uses_computer ON vault_uses(computer_id, entry_id)",
];

/// Version 50 creates `memories`, `vault_requests`, `vault_uses`, backfills
/// them from `space_entities`, and installs the 3 new `proj_tasks` indexes.
///
/// Applied idempotently inside [`ensure_v50_schema`] from [`ensure_v37_columns`]
/// so partial synthetic restore fixtures are handled safely.
const VERSION_FIFTY_STATEMENTS: [&str; 0] = [];

const V51_SQLITE_SCHEMA: [&str; 24] = [
    "CREATE TABLE IF NOT EXISTS bots (\
        bot_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, access_json TEXT NOT NULL, \
        manage_bots INTEGER NOT NULL, name TEXT NOT NULL, description TEXT, \
        instructions TEXT, workspace_dir TEXT, computer_id TEXT NOT NULL, \
        chat_id TEXT NOT NULL, created INTEGER NOT NULL, full_access INTEGER NOT NULL, \
        grants_json TEXT NOT NULL, read_grants_json TEXT NOT NULL, \
        computer_access_json TEXT NOT NULL, thinking TEXT, model_id TEXT, \
        model_name TEXT, skills_json TEXT NOT NULL, mcps_json TEXT NOT NULL, \
        picture_json TEXT, response_mode TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS bots_owner ON bots(owner_id)",
    "CREATE INDEX IF NOT EXISTS bots_computer ON bots(computer_id)",
    "CREATE TABLE IF NOT EXISTS computers (\
        computer_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, kind TEXT NOT NULL, \
        workspace TEXT, name TEXT NOT NULL, sharing TEXT NOT NULL, \
        is_space INTEGER NOT NULL, ssh_json TEXT, execution_policy TEXT, \
        screen_geometry TEXT)",
    "CREATE INDEX IF NOT EXISTS computers_owner ON computers(owner_id)",
    "CREATE TABLE IF NOT EXISTS computer_grants (\
        computer_id TEXT NOT NULL, bot_id TEXT NOT NULL, \
        PRIMARY KEY(computer_id, bot_id))",
    "CREATE INDEX IF NOT EXISTS computer_grants_bot ON computer_grants(bot_id, computer_id)",
    "CREATE TABLE IF NOT EXISTS chats (\
        chat_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, bot_id TEXT NOT NULL, \
        status TEXT NOT NULL, active_run_id TEXT, plan_json TEXT, \
        waiting_json TEXT, failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS chats_owner_bot ON chats(owner_id, bot_id)",
    "CREATE INDEX IF NOT EXISTS chats_bot ON chats(bot_id)",
    "CREATE TABLE IF NOT EXISTS groups (\
        group_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, name TEXT NOT NULL, \
        description TEXT, created INTEGER NOT NULL, everyone_role TEXT, \
        status TEXT NOT NULL, active_runs_json TEXT NOT NULL, \
        deleted_bots_json TEXT NOT NULL, board_id TEXT, canvas_json TEXT, \
        failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS groups_owner ON groups(owner_id)",
    "CREATE TABLE IF NOT EXISTS group_members (\
        group_id TEXT NOT NULL, member_kind TEXT NOT NULL, member_id TEXT NOT NULL, \
        role TEXT NOT NULL, added_by TEXT, subscription TEXT, \
        ordinal INTEGER NOT NULL, PRIMARY KEY(group_id, member_kind, member_id))",
    "CREATE INDEX IF NOT EXISTS group_members_group_ordinal \
      ON group_members(group_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS group_members_member \
      ON group_members(member_kind, member_id, group_id)",
    "CREATE TABLE IF NOT EXISTS boards (\
        board_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, name TEXT NOT NULL, \
        description TEXT, claimants_json TEXT NOT NULL, tags_json TEXT NOT NULL, \
        created INTEGER NOT NULL, standalone INTEGER NOT NULL, \
        everyone_role TEXT, archived INTEGER NOT NULL, canvas_json TEXT, \
        deleted_bots_json TEXT NOT NULL, failed INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS boards_owner ON boards(owner_id)",
    "CREATE TABLE IF NOT EXISTS board_grants (\
        board_id TEXT NOT NULL, principal_kind TEXT NOT NULL, principal_id TEXT NOT NULL, \
        role TEXT NOT NULL, added_by TEXT, subscription TEXT, \
        ordinal INTEGER NOT NULL, PRIMARY KEY(board_id, principal_kind, principal_id))",
    "CREATE INDEX IF NOT EXISTS board_grants_board_ordinal \
      ON board_grants(board_id, ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS board_grants_principal \
      ON board_grants(principal_kind, principal_id, board_id)",
    "CREATE TABLE IF NOT EXISTS standing_works (\
        work_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, conversation_id TEXT NOT NULL, \
        creator_id TEXT NOT NULL, name TEXT NOT NULL, trigger_json TEXT NOT NULL, \
        prompt TEXT NOT NULL, prompt_author_id TEXT, time_zone TEXT NOT NULL, \
        paused INTEGER NOT NULL, done INTEGER NOT NULL, next_due INTEGER, \
        failures INTEGER NOT NULL, seq INTEGER NOT NULL, \
        trigger_generation INTEGER NOT NULL, last_failed_run_id TEXT, \
        fingerprint TEXT)",
    "CREATE INDEX IF NOT EXISTS standing_works_bot ON standing_works(bot_id)",
    "CREATE INDEX IF NOT EXISTS standing_works_conversation ON standing_works(conversation_id)",
    "CREATE INDEX IF NOT EXISTS standing_works_next_due \
      ON standing_works(next_due ASC) WHERE paused = 0 AND done = 0 AND next_due IS NOT NULL",
];

/// Version 51 creates the 9 Batch 1 core runtime entity tables (`bots`,
/// `computers`, `computer_grants`, `chats`, `groups`, `group_members`,
/// `boards`, `board_grants`, `standing_works`), backfills them from
/// `space_entities`, and drops the retired `proj_message_cursors` table.
///
/// Applied idempotently inside [`ensure_v51_schema`] from [`ensure_v37_columns`]
/// so partial synthetic restore fixtures are handled safely.
const VERSION_FIFTY_ONE_STATEMENTS: [&str; 0] = [];

const V52_SQLITE_SCHEMA: [&str; 29] = [
    "CREATE TABLE IF NOT EXISTS space_settings (\
        singleton TEXT PRIMARY KEY, default_thinking TEXT, review_model_id TEXT, \
        welcome_bot_setting INTEGER, standing_work_paused INTEGER NOT NULL, \
        allow_personal_providers_setting INTEGER, desktop_quotas_json TEXT, \
        user_order_json TEXT NOT NULL, computer_order_json TEXT NOT NULL, \
        group_order_json TEXT NOT NULL, updated_seq BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_users (\
        user_id TEXT PRIMARY KEY, display_name TEXT NOT NULL, role TEXT NOT NULL, \
        authenticator INTEGER NOT NULL, updated_seq BIGINT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS providers (\
        provider_id TEXT PRIMARY KEY, protocol TEXT NOT NULL, base_url TEXT NOT NULL, \
        vendor TEXT, metadata_vendor TEXT, discovery_mode TEXT, owner_id TEXT, \
        scope TEXT NOT NULL, name TEXT, enabled INTEGER)",
    "CREATE TABLE IF NOT EXISTS models (\
        model_id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, \
        context_limit BIGINT NOT NULL, max_output BIGINT NOT NULL, \
        reads_images INTEGER NOT NULL, thinks INTEGER NOT NULL, tools INTEGER NOT NULL, \
        thinking_json TEXT, thinking_levels_json TEXT NOT NULL, source_json TEXT, \
        overrides_json TEXT, display_name TEXT, status TEXT, release_date TEXT, \
        metadata_unavailable INTEGER, field_sources_json TEXT, pricing_json TEXT, \
        scope TEXT NOT NULL, is_default INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS models_provider ON models(provider_id)",
    "CREATE TABLE IF NOT EXISTS approval_rules (\
        rule_id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, user_id TEXT NOT NULL, \
        effect TEXT NOT NULL, tool TEXT NOT NULL, command_prefix TEXT, path_prefix TEXT, \
        server_id TEXT, skill_id TEXT, script TEXT, screen INTEGER NOT NULL, \
        app_computer_id TEXT, computer_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS approval_rules_ordinal ON approval_rules(ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS approval_rules_bot_user ON approval_rules(bot_id, user_id)",
    "CREATE TABLE IF NOT EXISTS skills (\
        skill_id TEXT PRIMARY KEY, library TEXT NOT NULL, bot_id TEXT, \
        name TEXT NOT NULL, description TEXT NOT NULL, body TEXT NOT NULL, \
        scripts_json TEXT NOT NULL, references_json TEXT NOT NULL, assets_json TEXT NOT NULL, \
        by_user_id TEXT NOT NULL, plugin_id TEXT, seq BIGINT NOT NULL, ordinal INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS skills_ordinal ON skills(ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS skills_bot ON skills(bot_id) WHERE bot_id IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS mcps (\
        server_id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT, command TEXT, \
        args_json TEXT NOT NULL, env_json TEXT NOT NULL, cwd TEXT, \
        data_cwd INTEGER NOT NULL, scope TEXT NOT NULL, user_id TEXT, \
        by_user_id TEXT NOT NULL, plugin_id TEXT, headers_json TEXT NOT NULL, \
        oauth_client_json TEXT, auth_required INTEGER NOT NULL, seq BIGINT NOT NULL, \
        ordinal INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS mcps_ordinal ON mcps(ordinal ASC)",
    "CREATE TABLE IF NOT EXISTS plugins (\
        plugin_id TEXT PRIMARY KEY, name TEXT NOT NULL, version TEXT, \
        digest TEXT NOT NULL, commit_sha TEXT, source TEXT NOT NULL, \
        source_identity TEXT, enabled INTEGER NOT NULL, servers_json TEXT NOT NULL, \
        skills_json TEXT NOT NULL, skipped_json TEXT NOT NULL, seq BIGINT NOT NULL, \
        ordinal INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS plugins_ordinal ON plugins(ordinal ASC)",
    "CREATE TABLE IF NOT EXISTS vault_entries (\
        entry_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, kind TEXT NOT NULL, \
        name TEXT NOT NULL, label TEXT NOT NULL, hint TEXT NOT NULL, \
        bots_json TEXT NOT NULL, template TEXT, schema_json TEXT, values_json TEXT, \
        ephemeral_run_id TEXT, sealed_id TEXT, seq BIGINT NOT NULL, \
        ordinal INTEGER NOT NULL, last_used_at BIGINT, last_used_by_bot_id TEXT)",
    "CREATE INDEX IF NOT EXISTS vault_entries_ordinal ON vault_entries(ordinal ASC)",
    "CREATE INDEX IF NOT EXISTS vault_entries_owner ON vault_entries(owner_id)",
    "CREATE TABLE IF NOT EXISTS user_preferences (\
        user_id TEXT PRIMARY KEY, in_flight_mode TEXT, approval_mode TEXT, \
        primary_bot_id TEXT, primary_bot_initialized INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS notification_mutes (\
        user_id TEXT NOT NULL, scope_json TEXT NOT NULL, muted INTEGER NOT NULL, \
        PRIMARY KEY(user_id, scope_json))",
    "CREATE TABLE IF NOT EXISTS first_use_consents (\
        bot_id TEXT NOT NULL, user_id TEXT NOT NULL, computer_id TEXT NOT NULL, \
        PRIMARY KEY(bot_id, user_id, computer_id))",
    "CREATE TABLE IF NOT EXISTS script_run_consents (\
        bot_id TEXT NOT NULL, user_id TEXT NOT NULL, skill_id TEXT NOT NULL, \
        script TEXT NOT NULL, PRIMARY KEY(bot_id, user_id, skill_id, script))",
    "CREATE TABLE IF NOT EXISTS owner_computer_consents (\
        owner_id TEXT NOT NULL, computer_id TEXT NOT NULL, \
        PRIMARY KEY(owner_id, computer_id))",
    "CREATE TABLE IF NOT EXISTS screen_generations (\
        computer_id TEXT NOT NULL, bot_key TEXT NOT NULL, generation BIGINT NOT NULL, \
        PRIMARY KEY(computer_id, bot_key))",
    "CREATE TABLE IF NOT EXISTS screen_moves (\
        bot_id TEXT PRIMARY KEY, from_computer_id TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS active_runs (\
        run_id TEXT PRIMARY KEY, chat_id TEXT NOT NULL, bot_id TEXT NOT NULL, \
        status TEXT NOT NULL, state_json TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS active_runs_bot ON active_runs(bot_id)",
    "CREATE INDEX IF NOT EXISTS active_runs_chat ON active_runs(chat_id)",
    "CREATE TABLE IF NOT EXISTS active_run_entries (\
        run_id TEXT NOT NULL, entry_kind TEXT NOT NULL, entry_key TEXT NOT NULL, \
        data_json TEXT NOT NULL, PRIMARY KEY(run_id, entry_kind, entry_key))",
];

/// Version 52 promotes all remaining 31 entity kinds out of `space_entities`
/// into 18 canonical relational tables and adds `call_index`,
/// `answer_app_context_seq`, and `answer_app_context_json` to `proj_questions`.
///
/// Applied idempotently inside [`ensure_v52_schema`] from [`ensure_v37_columns`]
/// so partial synthetic restore fixtures are handled safely.
const VERSION_FIFTY_TWO_STATEMENTS: [&str; 0] = [];

/// Version 53 retires and drops the legacy `space_entities` KV table on SQLite
/// once the schema 50/51/52 canonical tables have been created and backfilled.
///
/// Applied idempotently inside [`ensure_v53_schema`] from [`ensure_v37_columns`]
/// after [`ensure_v50_schema`], [`ensure_v51_schema`], and [`ensure_v52_schema`].
const VERSION_FIFTY_THREE_STATEMENTS: [&str; 0] = [];

/// Version 54 physically renames the 14 legacy `proj_*` tables (plus FTS5
/// `messages_fts`), recreates all 50 clean secondary indexes, and drops
/// `runs.actions_json`.
///
/// Applied idempotently inside [`ensure_v54_rename_tables`] and
/// [`ensure_v54_base_indexes`] from [`ensure_v37_columns`].
const VERSION_FIFTY_FOUR_STATEMENTS: [&str; 0] = [];

/// Version 55 adds `messages.files_json`, the ordered File list of a Message.
/// Older rows keep NULL and their single `file_id` names the whole list.
///
/// Applied idempotently inside [`ensure_v55_schema`] from [`ensure_v37_columns`]
/// after the schema 54 rename, so partial synthetic restore fixtures are safe.
const VERSION_FIFTY_FIVE_STATEMENTS: [&str; 0] = [];

/// Version 56 adds the `page_public_links` projection, one row per Page whose
/// owner enabled a public link.
///
/// A Page holds at most one link (the primary key), and a token digest belongs
/// to at most one Page in the Space (the unique index).
///
/// Applied idempotently inside `ensure_v56_schema` from `ensure_v37_columns`
/// after `ensure_v55_schema`, so partial synthetic restore fixtures are safe.
pub const VERSION_FIFTY_SIX_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS page_public_links (\
        page_id TEXT PRIMARY KEY, token_hash TEXT NOT NULL, \
        enabled_at BIGINT NOT NULL, seq BIGINT NOT NULL)",
    "CREATE UNIQUE INDEX IF NOT EXISTS page_public_links_token \
     ON page_public_links(token_hash)",
];

/// Supports Bot-authored Message Group lookup (`read_bot_affected_groups`)
/// without scanning `messages`.
pub const V57_MESSAGES_BOT_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_bot_chat ON messages(bot_id, chat_id) WHERE bot_id IS NOT NULL";

/// Supports sparse handoff-path lookup (`read_bot_affected_groups`) without
/// scanning non-handoff Messages.
pub const V57_MESSAGES_HANDOFF_CHAT_INDEX: &str = "CREATE INDEX IF NOT EXISTS messages_handoff_chat ON messages(chat_id) WHERE handoff_json IS NOT NULL";

/// Supports author-scoped FileScope lookup (`read_bot_affected_groups`)
/// without scanning `file_scopes`.
pub const V57_FILE_SCOPES_AUTHOR_CHAT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS file_scopes_author_chat ON file_scopes(author, chat_id)";

/// Version 57 adds `runs.finished_at` (preserving terminal Run timestamps
/// across `events` retention pruning) and installs the three Bot/handoff/FileScope
/// secondary indexes (`messages_bot_chat`, `messages_handoff_chat`,
/// `file_scopes_author_chat`).
///
/// Applied idempotently inside [`ensure_v57_schema`] from [`ensure_v37_columns`]
/// after [`ensure_v56_schema`], so partial synthetic restore fixtures are safe.
const VERSION_FIFTY_SEVEN_STATEMENTS: [&str; 0] = [];

/// Version 58 adds the `library_pins` preference table: one row per pinned
/// File or Page for a User in one Library scope (a Bot or Board).
///
/// A standard rowid table (no `WITHOUT ROWID`) so the offline migrator can
/// page it, and every column is a portable type.
///
/// Applied idempotently inside `ensure_v58_schema` from `ensure_v37_columns`
/// after `ensure_v56_schema`, so partial synthetic restore fixtures are safe.
pub const VERSION_FIFTY_EIGHT_STATEMENTS: &[&str] = &["CREATE TABLE IF NOT EXISTS library_pins (\
        user_id TEXT NOT NULL, scope_id TEXT NOT NULL, item_kind TEXT NOT NULL, \
        item_id TEXT NOT NULL, pinned_at INTEGER NOT NULL, \
        PRIMARY KEY (user_id, scope_id, item_kind, item_id))"];

/// Version 59 adds the `approval_exceptions` projection table: one row per
/// exception rule a User configured for the approval prompt.
///
/// The primary key is `(user_id, id)`, where `id` is a custom UUID string or
/// the built-in `builtin:payments` rule. It is a standard rowid table (no
/// `WITHOUT ROWID`) so the offline migrator can page it, and every column is a
/// portable type.
///
/// Applied idempotently inside `ensure_v59_schema` from `ensure_v37_columns`,
/// so partial synthetic restore fixtures are safe.
pub const VERSION_FIFTY_NINE_STATEMENTS: &[&str] =
    &["CREATE TABLE IF NOT EXISTS approval_exceptions (\
        user_id TEXT NOT NULL, id TEXT NOT NULL, effect TEXT NOT NULL, \
        text TEXT NOT NULL, enabled INTEGER NOT NULL, created_at BIGINT NOT NULL, \
        PRIMARY KEY (user_id, id))"];

/// Version 60 adds the `labs_overrides` projection table: one row per
/// persisted Space-wide or per-User experimental (`Labs`) feature toggle.
///
/// Applied idempotently inside `ensure_v60_schema` from `ensure_v37_columns`,
/// so partial synthetic restore fixtures are safe.
pub const VERSION_SIXTY_STATEMENTS: &[&str] = &["CREATE TABLE IF NOT EXISTS labs_overrides (\
        scope TEXT NOT NULL, user_id TEXT NOT NULL DEFAULT '', flag_key TEXT NOT NULL, \
        enabled INTEGER NOT NULL, updated_seq BIGINT NOT NULL, \
        PRIMARY KEY (scope, user_id, flag_key), \
        CHECK (scope IN ('space', 'user')), \
        CHECK ((scope = 'space' AND user_id = '') OR (scope = 'user' AND user_id <> '')))"];

/// Version 61 adds three independent auxiliary tables:
/// `channel_delivered_cards`, `channel_missed_notices`, and `user_locales`.
///
/// All three are standard rowid tables (no `WITHOUT ROWID`) using only
/// portable SQL types shared with PostgreSQL.
///
/// Applied idempotently inside `ensure_v61_schema` from `ensure_v37_columns`,
/// so partial synthetic restore fixtures are safe.
pub const VERSION_SIXTY_ONE_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS channel_delivered_cards (\
        connection_id TEXT NOT NULL, card_kind TEXT NOT NULL, card_id TEXT NOT NULL, \
        chat_id TEXT NOT NULL, external_message_id TEXT, created_at BIGINT NOT NULL, \
        PRIMARY KEY (connection_id, card_kind, card_id))",
    "CREATE INDEX IF NOT EXISTS channel_delivered_cards_card \
        ON channel_delivered_cards(card_kind, card_id)",
    "CREATE TABLE IF NOT EXISTS channel_missed_notices (\
        id TEXT NOT NULL, connection_id TEXT NOT NULL, kind TEXT NOT NULL, \
        summary TEXT NOT NULL, created_at BIGINT NOT NULL, \
        PRIMARY KEY (connection_id, id))",
    "CREATE INDEX IF NOT EXISTS channel_missed_notices_conn_created \
        ON channel_missed_notices(connection_id, created_at, id)",
    "CREATE TABLE IF NOT EXISTS user_locales (\
        user_id TEXT NOT NULL, locale TEXT NOT NULL, updated_at BIGINT NOT NULL, \
        PRIMARY KEY (user_id))",
];

/// Version 62 adds the partial index `runs_active_bot_chat` for per-`(bot, chat)`
/// Main-lane scheduling, queue-place, and active-lane-count queries.
///
/// Applied idempotently inside `ensure_v37_columns` once the `runs` table and
/// its columns exist, so partial synthetic restore fixtures are safe.
pub const VERSION_SIXTY_TWO_STATEMENTS: &[&str] = &[];

/// Version 63 adds the `digest_watermarks` preference table: one row per User
/// holding the record cursor and wall time they last marked the Attention
/// Digest seen.
///
/// A standard rowid table (no `WITHOUT ROWID`) so the offline migrator can
/// page it, and every column is a portable type.
///
/// Applied idempotently inside `ensure_v63_schema` from `ensure_v37_columns`
/// after `ensure_v61_schema`, so partial synthetic restore fixtures are safe.
pub const VERSION_SIXTY_THREE_STATEMENTS: &[&str] =
    &["CREATE TABLE IF NOT EXISTS digest_watermarks (\
        user_id TEXT PRIMARY KEY, seen_seq BIGINT NOT NULL, seen_at BIGINT NOT NULL)"];
/// The statements for each schema version, in upgrade order.
///
/// The array's length is the supported schema version, so adding a version
/// without recording its statements fails to compile rather than silently
/// leaving an older database on the wrong schema. Version 18 is a placeholder:
/// its data check and index are built together after this SQL suffix, so a
/// case collision is reported before SQLite tries to build the unique index.
const MIGRATIONS: [&[&str]; SCHEMA_VERSION as usize] = [
    &VERSION_ONE_STATEMENTS,
    &VERSION_TWO_STATEMENTS,
    &VERSION_THREE_STATEMENTS,
    &VERSION_FOUR_STATEMENTS,
    &VERSION_FIVE_STATEMENTS,
    &VERSION_SIX_STATEMENTS,
    &VERSION_SEVEN_STATEMENTS,
    &VERSION_EIGHT_STATEMENTS,
    &VERSION_NINE_STATEMENTS,
    &VERSION_TEN_STATEMENTS,
    &VERSION_ELEVEN_STATEMENTS,
    &VERSION_TWELVE_STATEMENTS,
    &VERSION_THIRTEEN_STATEMENTS,
    &VERSION_FOURTEEN_STATEMENTS,
    &VERSION_FIFTEEN_STATEMENTS,
    &VERSION_SIXTEEN_STATEMENTS,
    &VERSION_SEVENTEEN_STATEMENTS,
    &[],
    &VERSION_NINETEEN_STATEMENTS,
    &VERSION_TWENTY_STATEMENTS,
    &VERSION_TWENTY_ONE_STATEMENTS,
    &VERSION_TWENTY_TWO_STATEMENTS,
    &VERSION_TWENTY_THREE_STATEMENTS,
    &VERSION_TWENTY_FOUR_STATEMENTS,
    &VERSION_TWENTY_FIVE_STATEMENTS,
    &VERSION_TWENTY_SIX_STATEMENTS,
    &VERSION_TWENTY_SEVEN_STATEMENTS,
    &VERSION_TWENTY_EIGHT_STATEMENTS,
    &VERSION_TWENTY_NINE_STATEMENTS,
    &VERSION_THIRTY_STATEMENTS,
    &VERSION_THIRTY_ONE_STATEMENTS,
    &VERSION_THIRTY_TWO_STATEMENTS,
    &VERSION_THIRTY_THREE_STATEMENTS,
    &VERSION_THIRTY_FOUR_STATEMENTS,
    &VERSION_THIRTY_FIVE_STATEMENTS,
    &VERSION_THIRTY_SIX_STATEMENTS,
    VERSION_THIRTY_SEVEN_STATEMENTS,
    VERSION_THIRTY_EIGHT_STATEMENTS,
    &VERSION_THIRTY_NINE_STATEMENTS,
    &VERSION_FORTY_STATEMENTS,
    &VERSION_FORTY_ONE_STATEMENTS,
    &VERSION_FORTY_TWO_STATEMENTS,
    &VERSION_FORTY_THREE_STATEMENTS,
    &VERSION_FORTY_FOUR_STATEMENTS,
    &VERSION_FORTY_FIVE_STATEMENTS,
    &VERSION_FORTY_SIX_STATEMENTS,
    &VERSION_FORTY_SEVEN_STATEMENTS,
    &VERSION_FORTY_EIGHT_STATEMENTS,
    &VERSION_FORTY_NINE_STATEMENTS,
    &VERSION_FIFTY_STATEMENTS,
    &VERSION_FIFTY_ONE_STATEMENTS,
    &VERSION_FIFTY_TWO_STATEMENTS,
    &VERSION_FIFTY_THREE_STATEMENTS,
    &VERSION_FIFTY_FOUR_STATEMENTS,
    &VERSION_FIFTY_FIVE_STATEMENTS,
    VERSION_FIFTY_SIX_STATEMENTS,
    &VERSION_FIFTY_SEVEN_STATEMENTS,
    VERSION_FIFTY_EIGHT_STATEMENTS,
    VERSION_FIFTY_NINE_STATEMENTS,
    VERSION_SIXTY_STATEMENTS,
    VERSION_SIXTY_ONE_STATEMENTS,
    VERSION_SIXTY_TWO_STATEMENTS,
    VERSION_SIXTY_THREE_STATEMENTS,
];
async fn read_version_and_gate(
    connection: &mut SqliteConnection,
) -> Result<(i64, Option<i64>), SchemaError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if version > SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    let stored_min_reader_version = read_min_reader_version(connection).await?;
    let min_reader_version = stored_min_reader_version.unwrap_or(version);
    if min_reader_version > SCHEMA_VERSION {
        return Err(SchemaError::ReaderTooNew {
            found: min_reader_version,
            supported: SCHEMA_VERSION,
        });
    }
    Ok((version, stored_min_reader_version))
}

/// Checks whether an existing SQLite database is already at [`SCHEMA_VERSION`]
/// and readable by this build, without opening a write transaction.
///
/// Rejects databases that are newer than [`SCHEMA_VERSION`] or require a newer
/// reader (`min_reader_version > SCHEMA_VERSION`). Returns `Ok(false)` when
/// the caller must run [`migrate`] to upgrade the schema or record
/// `min_reader_version`.
pub async fn verify_current_reader(connection: &mut SqliteConnection) -> Result<bool, SchemaError> {
    let (version, stored_min_reader_version) = read_version_and_gate(connection).await?;
    Ok(version == SCHEMA_VERSION && stored_min_reader_version.is_some())
}

/// Creates or upgrades the Space database.
pub async fn migrate(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let (version, stored_min_reader_version) = read_version_and_gate(connection).await?;
    if version == SCHEMA_VERSION {
        let mut transaction = connection
            .begin()
            .await
            .map_err(crate::schema::schema_database)?;
        ensure_v37_columns(&mut transaction).await?;
        if stored_min_reader_version.is_none() {
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
                 ON CONFLICT(key) DO NOTHING",
            )
            .bind(SCHEMA_VERSION.to_string())
            .execute(&mut *transaction)
            .await
            .map_err(crate::schema::schema_database)?;
        }
        transaction
            .commit()
            .await
            .map_err(crate::schema::schema_database)?;
        return Ok(());
    }

    let mut transaction = connection
        .begin()
        .await
        .map_err(crate::schema::schema_database)?;
    let start = usize::try_from(version).map_err(|_| SchemaError::TooNew {
        found: version,
        supported: SCHEMA_VERSION,
    })?;
    let remaining = MIGRATIONS.get(start..).ok_or(SchemaError::TooNew {
        found: version,
        supported: SCHEMA_VERSION,
    })?;
    for statements in remaining {
        for statement in *statements {
            sqlx::query(sqlx::AssertSqlSafe(*statement))
                .execute(&mut *transaction)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    if version < 18 {
        // The unique index cannot be built over names that differ only in
        // case. The colliding names are reported and the upgrade rolls back,
        // because the record still names both accounts.
        let twins: Vec<String> = sqlx::query_scalar(
            "SELECT display_name FROM accounts \
             WHERE lower(display_name) IN ( \
                 SELECT lower(display_name) FROM accounts \
                 GROUP BY lower(display_name) HAVING COUNT(*) > 1 \
             ) \
             ORDER BY lower(display_name), display_name",
        )
        .fetch_all(&mut *transaction)
        .await
        .map_err(crate::schema::schema_database)?;
        if !twins.is_empty() {
            transaction
                .rollback()
                .await
                .map_err(crate::schema::schema_database)?;
            return Err(SchemaError::CaseTwins(twins.join(", ")));
        }
        for statement in VERSION_EIGHTEEN_STATEMENTS {
            sqlx::query(statement)
                .execute(&mut *transaction)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }

    ensure_v37_columns(&mut transaction).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {SCHEMA_VERSION}"
    )))
    .execute(&mut *transaction)
    .await
    .map_err(crate::schema::schema_database)?;
    // SQLite has no mixed-process rollout. The supported direct upgrade window
    // is N-2: both N-2 and N-1 starts admit only this build. A database older
    // than that still upgrades, but keeps its existing reader gate, so an old
    // build cannot silently read a schema it does not write.
    if stored_min_reader_version.is_none() || version >= SCHEMA_VERSION - 2 {
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES ('min_reader_version', ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(SCHEMA_VERSION.to_string())
        .execute(&mut *transaction)
        .await
        .map_err(crate::schema::schema_database)?;
    }
    transaction
        .commit()
        .await
        .map_err(crate::schema::schema_database)?;

    Ok(())
}

/// Schema 37 remains in its additive expand phase. Keep existing SQLite
/// databases aligned with the current projection row without advancing the
/// physical version that N-1 readers already understand.
async fn ensure_v37_columns(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    // Rename legacy `proj_*` tables, drop `proj_*` indexes, rebuild
    // `messages_fts`, and drop `runs.actions_json` FIRST so all subsequent
    // idempotent ensures operate solely on canonical schema 54 table names.
    ensure_v54_rename_tables(connection).await?;
    // Legacy restore fixtures may declare the current version while carrying
    // the pre-kind events shape. Do not reference a column that is not there;
    // a later normal open creates the additive index once kind exists.
    let event_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('events')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if event_columns.iter().any(|column| column == "kind") {
        sqlx::query(V37_EVENT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if event_columns.iter().any(|column| column == "at") {
        sqlx::query(V47_EVENTS_AT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    ensure_v37_search_index(connection).await?;
    ensure_v37_search_normalization(connection).await?;
    ensure_v38_file_scopes(connection).await?;
    ensure_v38_task_index(connection).await?;
    ensure_v38_standing_history_column(connection).await?;
    ensure_message_automation_column(connection).await?;
    ensure_v38_billing_tables(connection).await?;
    ensure_v40_billing_tables(connection).await?;
    // A database created before version 41 keeps NULL for an action that ran
    // before the column existed; a replay names the Run's Computer.
    ensure_v41_action_column(connection).await?;
    ensure_v42_tables(connection).await?;
    // A database created before version 43 keeps NULL for a Run that ended
    // before the column existed; a reader treats that end as tainted.
    ensure_v43_tainted_column(connection).await?;
    ensure_v44_tables(connection).await?;
    ensure_v45_tables(connection).await?;
    ensure_v48_commands_column(connection).await?;
    ensure_v49_schema(connection).await?;
    Box::pin(ensure_v50_schema(connection)).await?;
    Box::pin(ensure_v51_schema(connection)).await?;
    Box::pin(ensure_v52_schema(connection)).await?;
    ensure_v53_schema(connection).await?;
    ensure_v55_schema(connection).await?;
    ensure_v56_schema(connection).await?;
    ensure_v57_schema(connection).await?;
    ensure_v58_schema(connection).await?;
    ensure_v59_schema(connection).await?;
    ensure_v60_schema(connection).await?;
    ensure_v61_schema(connection).await?;
    ensure_v63_schema(connection).await?;
    // A restored or partially-created database may predate the runs
    // table; it has no Subagent columns to add yet.
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        ensure_v54_base_indexes(connection).await?;
        return Ok(());
    }
    let mut columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    columns.sort();
    for (column, statement) in [
        ("subagent", V37_RUN_COLUMN_STATEMENTS[0]),
        ("subagent_title", V37_RUN_COLUMN_STATEMENTS[1]),
        ("subagent_parent", V37_RUN_COLUMN_STATEMENTS[2]),
        ("input", V37_RUN_COLUMN_STATEMENTS[3]),
        ("result", V37_RUN_COLUMN_STATEMENTS[4]),
        ("delivered", V37_RUN_COLUMN_STATEMENTS[5]),
    ] {
        if columns
            .binary_search_by(|known| known.as_str().cmp(column))
            .is_err()
        {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    for (column, statement) in [
        ("standing_command", V38_RUN_BASELINE_COLUMN_STATEMENTS[0]),
        ("standing_interval", V38_RUN_BASELINE_COLUMN_STATEMENTS[1]),
        ("standing_generation", V38_RUN_BASELINE_COLUMN_STATEMENTS[2]),
        ("standing_manual", V38_RUN_BASELINE_COLUMN_STATEMENTS[3]),
    ] {
        if columns
            .binary_search_by(|known| known.as_str().cmp(column))
            .is_err()
        {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    columns = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    columns.sort();
    if [
        "standing_work_id",
        "standing_scheduled_at",
        "seq",
        "quiet",
        "status",
    ]
    .iter()
    .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_STANDING_BASELINE_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if columns.iter().any(|column| column == "seq") {
        sqlx::query(V38_RUN_SEQ_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if ["chat_id", "bot_id", "acting_id", "seq"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_SUBAGENT_HISTORY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if ["acting_id", "subagent", "started_seq", "seq", "status"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_RUN_HISTORY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if [
        "chat_id",
        "thread_id",
        "bot_id",
        "acting_id",
        "subagent",
        "seq",
    ]
    .iter()
    .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_SUBAGENT_THREAD_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if ["bot_id", "seq", "subagent", "delivered", "status"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_ACTIVE_BOT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        if columns.iter().any(|known| known == "chat_id") {
            sqlx::query(V62_ACTIVE_BOT_CHAT_INDEX)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        sqlx::query(V38_PENDING_DELIVERY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        sqlx::query(V38_ACTIVE_SUBAGENT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if [
        "origin",
        "status",
        "standing_work_id",
        "standing_scheduled_at",
        "quiet",
        "seq",
    ]
    .iter()
    .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_STANDING_ACTIVE_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        sqlx::query(V38_STANDING_QUIET_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if ["chat_id", "thread_id", "seq", "subagent"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V46_RUNS_CHAT_THREAD_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    if ["subagent_parent", "subagent"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V46_RUNS_SUBAGENT_PARENT_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    let approvals_present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'approvals'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if approvals_present > 0 {
        sqlx::query(V46_APPROVALS_RUN_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    sqlx::query("DROP INDEX IF EXISTS events_command")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    sqlx::query("DROP INDEX IF EXISTS proj_runs_standing_seq")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    ensure_v54_base_indexes(connection).await?;
    Ok(())
}

/// Renames legacy `proj_*` tables to their canonical schema 54 names, drops
/// old `proj_*` indexes, rebuilds `proj_messages_fts` into `messages_fts`, and
/// drops the retired `runs.actions_json` column idempotently.
async fn ensure_v54_rename_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    for (legacy, clean) in V54_TABLE_RENAMES {
        let has_legacy: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(legacy)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_legacy == 0 {
            continue;
        }
        let has_clean: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
        )
        .bind(clean)
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_clean == 0 {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {legacy} RENAME TO {clean}"
            )))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        }
    }

    let legacy_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'index' AND name LIKE 'proj\\_%' ESCAPE '\\' AND sql IS NOT NULL",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    for index in legacy_indexes {
        let escaped = index.replace('"', "\"\"");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP INDEX IF EXISTS \"{escaped}\""
        )))
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    }

    let has_legacy_fts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'proj_messages_fts'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_legacy_fts > 0 {
        sqlx::query("DROP TABLE IF EXISTS proj_messages_fts")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        let has_clean_fts: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_clean_fts == 0 {
            let msg_cols: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
                    .fetch_all(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
            if ["message_id", "chat_id", "text_folded"]
                .iter()
                .all(|col| msg_cols.iter().any(|known| known == col))
            {
                sqlx::query(
                    "CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(\
                         message_id UNINDEXED, chat_id UNINDEXED, text_folded, \
                         tokenize = 'trigram case_sensitive 1')",
                )
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
                sqlx::query(
                    "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                     SELECT rowid, message_id, chat_id, text_folded FROM messages",
                )
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
            }
        }
    }

    let run_cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if run_cols.iter().any(|column| column == "actions_json") {
        sqlx::query("ALTER TABLE runs DROP COLUMN actions_json")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }

    Ok(())
}

/// Recreates the 30 base clean secondary indexes originally installed by
/// `VERSION_THIRTY_SEVEN_STATEMENTS` and `VERSION_THIRTY_EIGHT_FILE_SCOPE_STATEMENTS`
/// after an in-place v53 -> v54 rename dropped the legacy `proj_*` index names.
///
/// Every index is gated on its table and columns existing so partial synthetic
/// restore fixtures remain untouched.
async fn ensure_v54_base_indexes(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    const BASE_INDEXES: &[(&str, &[&str], &str)] = &[
        (
            "messages",
            &["chat_id", "seq"],
            "CREATE INDEX IF NOT EXISTS messages_chat_seq ON messages(chat_id, seq DESC)",
        ),
        (
            "messages",
            &["chat_id", "thread_id", "seq"],
            "CREATE INDEX IF NOT EXISTS messages_chat_thread_seq ON messages(chat_id, thread_id, seq DESC)",
        ),
        (
            "messages",
            &["run_id", "seq"],
            "CREATE INDEX IF NOT EXISTS messages_run_seq ON messages(run_id, seq)",
        ),
        (
            "threads",
            &["group_id", "last_activity_seq"],
            "CREATE INDEX IF NOT EXISTS threads_group_activity ON threads(group_id, last_activity_seq DESC)",
        ),
        (
            "threads",
            &["group_id", "last_run_status", "last_activity_seq"],
            "CREATE INDEX IF NOT EXISTS threads_group_status_activity ON threads(group_id, last_run_status, last_activity_seq DESC)",
        ),
        (
            "files",
            &["chat_id", "seq"],
            "CREATE INDEX IF NOT EXISTS files_chat_seq ON files(chat_id, seq DESC)",
        ),
        (
            "files",
            &["author", "seq"],
            "CREATE INDEX IF NOT EXISTS files_author_seq ON files(author, seq DESC)",
        ),
        (
            "files",
            &["sha256"],
            "CREATE INDEX IF NOT EXISTS files_sha256 ON files(sha256)",
        ),
        (
            "file_scopes",
            &["file_id"],
            "CREATE INDEX IF NOT EXISTS file_scopes_file ON file_scopes(file_id)",
        ),
        (
            "runs",
            &["bot_id", "started_at"],
            "CREATE INDEX IF NOT EXISTS runs_bot_started ON runs(bot_id, started_at)",
        ),
        (
            "runs",
            &["chat_id", "seq"],
            "CREATE INDEX IF NOT EXISTS runs_chat_seq ON runs(chat_id, seq DESC)",
        ),
        (
            "runs",
            &["status", "started_at"],
            "CREATE INDEX IF NOT EXISTS runs_status_started ON runs(status, started_at)",
        ),
        (
            "run_actions",
            &["run_id", "step", "seq"],
            "CREATE INDEX IF NOT EXISTS run_actions_run_step_seq ON run_actions(run_id, step, seq)",
        ),
        (
            "run_actions",
            &["run_id", "action_id"],
            "CREATE INDEX IF NOT EXISTS run_actions_run_action ON run_actions(run_id, action_id)",
        ),
        (
            "approvals",
            &["chat_id", "seq"],
            "CREATE INDEX IF NOT EXISTS approvals_chat_seq ON approvals(chat_id, seq DESC)",
        ),
        (
            "approvals",
            &["chat_id", "expires_at", "decided", "expired"],
            "CREATE INDEX IF NOT EXISTS approvals_pending ON approvals(chat_id, expires_at) WHERE decided IS NULL AND expired = 0",
        ),
        (
            "questions",
            &["chat_id", "seq"],
            "CREATE INDEX IF NOT EXISTS questions_chat_seq ON questions(chat_id, seq DESC)",
        ),
        (
            "questions",
            &[
                "chat_id",
                "expires_at",
                "decision_json",
                "expired",
                "closed",
            ],
            "CREATE INDEX IF NOT EXISTS questions_pending ON questions(chat_id, expires_at) WHERE decision_json IS NULL AND expired = 0 AND closed = 0",
        ),
        (
            "pages",
            &["owner_id", "updated"],
            "CREATE INDEX IF NOT EXISTS pages_owner_updated ON pages(owner_id, updated DESC)",
        ),
        (
            "pages",
            &["bot_id", "updated"],
            "CREATE INDEX IF NOT EXISTS pages_bot_updated ON pages(bot_id, updated DESC)",
        ),
        (
            "pages",
            &["chat_id", "updated"],
            "CREATE INDEX IF NOT EXISTS pages_chat_updated ON pages(chat_id, updated DESC)",
        ),
        (
            "page_versions",
            &["page_id", "seq"],
            "CREATE INDEX IF NOT EXISTS page_versions_page_seq ON page_versions(page_id, seq DESC)",
        ),
        (
            "compactions",
            &["chat_id", "bot_id"],
            "CREATE INDEX IF NOT EXISTS compactions_chat_bot ON compactions(chat_id, bot_id)",
        ),
        (
            "tasks",
            &["group_id", "state", "changed_seq"],
            "CREATE INDEX IF NOT EXISTS tasks_group_state_changed ON tasks(group_id, state, changed_seq DESC)",
        ),
        (
            "tasks",
            &["active_run_id"],
            "CREATE INDEX IF NOT EXISTS tasks_active_run ON tasks(active_run_id)",
        ),
        (
            "tasks",
            &["owner_id", "changed_seq"],
            "CREATE INDEX IF NOT EXISTS tasks_owner_changed ON tasks(owner_id, changed_seq DESC)",
        ),
        (
            "standing_firings",
            &["run_id"],
            "CREATE INDEX IF NOT EXISTS standing_firings_run ON standing_firings(run_id)",
        ),
        (
            "standing_firings",
            &["work_id", "fired_at"],
            "CREATE INDEX IF NOT EXISTS standing_firings_work_fired ON standing_firings(work_id, fired_at DESC)",
        ),
        (
            "group_bot_activity",
            &["bot_id", "group_id"],
            "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_group ON group_bot_activity(bot_id, group_id)",
        ),
        (
            "group_bot_activity",
            &["bot_id", "last_seq"],
            "CREATE INDEX IF NOT EXISTS group_bot_activity_bot_seq ON group_bot_activity(bot_id, last_seq DESC)",
        ),
    ];

    let mut cached_table: Option<(&str, Vec<String>)> = None;
    for &(table, required_cols, ddl) in BASE_INDEXES {
        let cols = match &cached_table {
            Some((cached, cols)) if *cached == table => cols,
            _ => {
                let fetched: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT name FROM pragma_table_info('{table}')"
                )))
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
                cached_table = Some((table, fetched));
                &cached_table.as_ref().expect("just cached").1
            }
        };
        if required_cols
            .iter()
            .all(|required| cols.iter().any(|known| known == required))
        {
            sqlx::query(ddl)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    Ok(())
}

/// Adds the target Computer to an action table created before version 41.
async fn ensure_v41_action_column(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'run_actions'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        return Ok(());
    }
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('run_actions')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "computer_id") {
        sqlx::query("ALTER TABLE run_actions ADD COLUMN computer_id TEXT")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the durable taint flag to a Run table created before version 43.
async fn ensure_v43_tainted_column(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        return Ok(());
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "tainted") {
        sqlx::query("ALTER TABLE runs ADD COLUMN tainted INTEGER")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds `commands.created_at` and its `commands_created_at` index to an
/// existing SQLite Space database when `commands` is present.
async fn ensure_v48_commands_column(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'commands'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        return Ok(());
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('commands')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "created_at") {
        sqlx::query("ALTER TABLE commands ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    sqlx::query(V48_COMMANDS_CREATED_AT_INDEX)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Adds `run_actions.screenshot_generation`, `messages.bot_id` (with one-time
/// backfill for historical Bot messages), and the `standing_firings_admitted`
/// partial index idempotently.
async fn ensure_v49_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_actions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'run_actions'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_actions > 0 {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('run_actions')")
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        if !columns
            .iter()
            .any(|column| column == "screenshot_generation")
        {
            sqlx::query("ALTER TABLE run_actions ADD COLUMN screenshot_generation BIGINT")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }

    let has_messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_messages > 0 {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        if !columns.iter().any(|column| column == "bot_id") {
            sqlx::query("ALTER TABLE messages ADD COLUMN bot_id TEXT")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
            sqlx::query(
                "UPDATE messages \
                 SET bot_id = json_extract(author, '$.id') \
                 WHERE bot_id IS NULL \
                   AND json_valid(author) \
                   AND json_extract(author, '$.kind') = 'bot' \
                   AND json_extract(author, '$.id') IS NOT NULL \
                   AND json_extract(author, '$.id') != ''",
            )
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        }
    }

    let has_standing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'standing_firings'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_standing > 0 {
        sqlx::query(V49_STANDING_FIRINGS_ADMITTED_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 50 canonical tables (`memories`, `vault_requests`,
/// `vault_uses`), installs the 3 `tasks` indexes, and idempotently migrates
/// existing `'memory'`, `'vault_request'`, and `'vault_use'` rows out of
/// `space_entities`.
async fn ensure_v50_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_runs > 0 {
        for statement in V50_SQLITE_SCHEMA {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        let has_entities: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'space_entities'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_entities > 0 {
            backfill_sqlite_v50_tables(connection).await?;
        }
    }
    let has_tasks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'tasks'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_tasks > 0 {
        for index_sql in [
            V50_TASKS_GROUP_THREAD_INDEX,
            V50_TASKS_BOUND_INDEX,
            V50_TASKS_ASSIGNEE_INDEX,
        ] {
            sqlx::query(index_sql)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    Ok(())
}

/// Migrates existing `'memory'`, `'vault_request'`, and `'vault_use'` rows from
/// `space_entities` into their canonical schema 50 tables, then deletes the
/// retired entity rows.
async fn backfill_sqlite_v50_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let legacy_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind IN ('memory', 'vault_request', 'vault_use')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if legacy_count == 0 {
        return Ok(());
    }
    let mut cursor: Option<(String, String)> = None;
    loop {
        let rows: Vec<(String, String, String)> = match &cursor {
            None => sqlx::query_as(
                "SELECT kind, entity_id, data_json FROM space_entities \
                     WHERE kind IN ('memory', 'vault_request', 'vault_use') \
                     ORDER BY kind ASC, entity_id ASC LIMIT 500",
            )
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
            Some((last_kind, last_id)) => sqlx::query_as(
                "SELECT kind, entity_id, data_json FROM space_entities \
                     WHERE kind IN ('memory', 'vault_request', 'vault_use') \
                       AND (kind > ? OR (kind = ? AND entity_id > ?)) \
                     ORDER BY kind ASC, entity_id ASC LIMIT 500",
            )
            .bind(last_kind)
            .bind(last_kind)
            .bind(last_id)
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
        };
        if rows.is_empty() {
            break;
        }
        let mut mutations = Vec::with_capacity(rows.len());
        let mut next_cursor = None;
        for (kind, entity_id, data_json) in rows {
            next_cursor = Some((kind.clone(), entity_id.clone()));
            match kind.as_str() {
                "memory" => {
                    let dto: neha_record::entities::dto::MemoryDto =
                        serde_json::from_str(&data_json).map_err(|error| {
                            SchemaError::Database(format!(
                                "invalid space_entities memory {entity_id}: {error}"
                            ))
                        })?;
                    let view = neha_record::state::MemoryView::from(dto);
                    let row = crate::projection::MemoryRow::from_view(&view)
                        .map_err(|error| SchemaError::Database(error.to_string()))?;
                    mutations.push(crate::projection::ProjectionMutation::MemoryUpsert(
                        Box::new(row),
                    ));
                }
                "vault_request" => {
                    let dto: neha_record::entities::dto::VaultRequestDto =
                        serde_json::from_str(&data_json).map_err(|error| {
                            SchemaError::Database(format!(
                                "invalid space_entities vault_request {entity_id}: {error}"
                            ))
                        })?;
                    let view = neha_record::state::VaultRequestView::from(dto);
                    let row = crate::projection::VaultRequestRow::from_view(&view)
                        .map_err(|error| SchemaError::Database(error.to_string()))?;
                    mutations.push(crate::projection::ProjectionMutation::VaultRequestUpsert(
                        Box::new(row),
                    ));
                }
                "vault_use" => {
                    let dto: neha_record::entities::dto::VaultUseDto =
                        serde_json::from_str(&data_json).map_err(|error| {
                            SchemaError::Database(format!(
                                "invalid space_entities vault_use {entity_id}: {error}"
                            ))
                        })?;
                    mutations.push(crate::projection::ProjectionMutation::VaultUseUpsert(
                        Box::new(crate::projection::VaultUseRow::from_pair(
                            dto.entry,
                            dto.computer,
                        )),
                    ));
                }
                _ => {}
            }
        }
        if !mutations.is_empty() {
            let mut exec = crate::db::DbExec::Sqlite(connection);
            crate::projection::writer::write_projections(&mut exec, &mutations)
                .await
                .map_err(crate::schema::schema_sql_error)?;
        }
        cursor = next_cursor;
    }
    sqlx::query(
        "DELETE FROM space_entities WHERE kind IN ('memory', 'vault_request', 'vault_use')",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Decodes one retired Batch 1 `space_entities` row into canonical schema 51
/// projection mutations. Shared by SQLite upgrade backfill and PostgreSQL
/// `--expand` backfill / failover reconciliation so one authoritative mapping
/// governs both dialects.
pub(crate) fn push_v51_backfill_mutations(
    kind: &str,
    entity_id: &str,
    data_json: &str,
    mutations: &mut Vec<crate::projection::ProjectionMutation>,
) -> Result<(), SchemaError> {
    use crate::projection::{
        BoardGrantRow, BoardRow, BotRow, ChatRow, ComputerGrantRow, ComputerRow, GroupMemberRow,
        GroupRow, ProjectionMutation, StandingWorkRow,
    };
    use neha_record::entities::dto::{
        BoardDto, BotDto, ChatDto, ComputerDto, ComputerGrantDto, GroupDto, StandingWorkDto,
    };
    use neha_record::state::{BoardView, BotView, ChatView, GroupView, StandingWorkView};

    match kind {
        "bot" => {
            let dto: BotDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!("invalid space_entities bot {entity_id}: {error}"))
            })?;
            let view = BotView::from(dto);
            let row = BotRow::from_view(&view)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::BotUpsert(Box::new(row)));
        }
        "computer" => {
            let dto: ComputerDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!(
                    "invalid space_entities computer {entity_id}: {error}"
                ))
            })?;
            let row = ComputerRow::from_dto(&dto)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::ComputerUpsert(Box::new(row)));
        }
        "computer_grant" => {
            let dto: ComputerGrantDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!(
                    "invalid space_entities computer_grant {entity_id}: {error}"
                ))
            })?;
            mutations.push(ProjectionMutation::ComputerGrantUpsert(Box::new(
                ComputerGrantRow::from_pair(dto.computer, dto.bot),
            )));
        }
        "chat" => {
            let dto: ChatDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!("invalid space_entities chat {entity_id}: {error}"))
            })?;
            let failed = dto.failed;
            let view = ChatView::from(dto);
            let row = ChatRow::from_view(&view, failed)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::ChatUpsert(Box::new(row)));
        }
        "group" => {
            let dto: GroupDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!("invalid space_entities group {entity_id}: {error}"))
            })?;
            let failed = dto.failed;
            let view = GroupView::from(dto);
            let group_id = view.id;
            let row = GroupRow::from_view(&view, failed)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::GroupUpsert(Box::new(row)));
            mutations.push(ProjectionMutation::GroupMembersDelete { group_id });
            for (ordinal, member) in view.members.iter().enumerate() {
                let member_row = GroupMemberRow::from_view(group_id, member, ordinal)
                    .map_err(|error| SchemaError::Database(error.to_string()))?;
                mutations.push(ProjectionMutation::GroupMemberUpsert(Box::new(member_row)));
            }
        }
        "board" => {
            let dto: BoardDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!("invalid space_entities board {entity_id}: {error}"))
            })?;
            let failed = dto.failed;
            let view = BoardView::from(dto);
            let board_id = view.board;
            let row = BoardRow::from_view(&view, failed)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::BoardUpsert(Box::new(row)));
            mutations.push(ProjectionMutation::BoardGrantsDelete { board_id });
            for (ordinal, grant) in view.members.iter().enumerate() {
                let grant_row = BoardGrantRow::from_view(board_id, grant, ordinal)
                    .map_err(|error| SchemaError::Database(error.to_string()))?;
                mutations.push(ProjectionMutation::BoardGrantUpsert(Box::new(grant_row)));
            }
        }
        "standing_work" => {
            let dto: StandingWorkDto = serde_json::from_str(data_json).map_err(|error| {
                SchemaError::Database(format!(
                    "invalid space_entities standing_work {entity_id}: {error}"
                ))
            })?;
            let view = StandingWorkView::from(dto);
            let row = StandingWorkRow::from_view(&view)
                .map_err(|error| SchemaError::Database(error.to_string()))?;
            mutations.push(ProjectionMutation::StandingWorkUpsert(Box::new(row)));
        }
        _ => {}
    }
    Ok(())
}

/// Creates the schema 51 canonical core runtime entity tables (`bots`,
/// `computers`, `computer_grants`, `chats`, `groups`, `group_members`,
/// `boards`, `board_grants`, `standing_works`), idempotently migrates their
/// rows out of `space_entities`, and drops the retired `proj_message_cursors`
/// table.
async fn ensure_v51_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_runs > 0 {
        for statement in V51_SQLITE_SCHEMA {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        let has_entities: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'space_entities'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_entities > 0 {
            backfill_sqlite_v51_tables(connection).await?;
        }
    }
    sqlx::query("DROP TABLE IF EXISTS proj_message_cursors")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Migrates existing Batch 1 core runtime entity rows from `space_entities`
/// into their canonical schema 51 tables, then deletes the retired entity rows.
async fn backfill_sqlite_v51_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let legacy_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if legacy_count == 0 {
        return Ok(());
    }
    let mut cursor: Option<(String, String)> = None;
    loop {
        let rows: Vec<(String, String, String)> = match &cursor {
            None => sqlx::query_as(
                "SELECT kind, entity_id, data_json FROM space_entities \
                     WHERE kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work') \
                     ORDER BY kind ASC, entity_id ASC LIMIT 500",
            )
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
            Some((last_kind, last_id)) => sqlx::query_as(
                "SELECT kind, entity_id, data_json FROM space_entities \
                     WHERE kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work') \
                       AND (kind > ? OR (kind = ? AND entity_id > ?)) \
                     ORDER BY kind ASC, entity_id ASC LIMIT 500",
            )
            .bind(last_kind)
            .bind(last_kind)
            .bind(last_id)
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
        };
        if rows.is_empty() {
            break;
        }
        let mut mutations = Vec::with_capacity(rows.len());
        let mut next_cursor = None;
        for (kind, entity_id, data_json) in rows {
            next_cursor = Some((kind.clone(), entity_id.clone()));
            push_v51_backfill_mutations(&kind, &entity_id, &data_json, &mut mutations)?;
        }
        if !mutations.is_empty() {
            let mut exec = crate::db::DbExec::Sqlite(connection);
            crate::projection::writer::write_projections(&mut exec, &mutations)
                .await
                .map_err(crate::schema::schema_sql_error)?;
        }
        cursor = next_cursor;
    }
    sqlx::query(
        "DELETE FROM space_entities \
         WHERE kind IN ('bot', 'computer', 'computer_grant', 'chat', 'group', 'board', 'standing_work')",
    )
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// The 31 `space_entities.kind` values promoted into the 18 schema 52 canonical
/// tables (and `proj_questions`). After schema 52 contract drains them,
/// `space_entities` holds zero live kinds.
pub(crate) const V52_RETIRED_KINDS_SQL: &str = "(\
    'space_settings', 'user', 'provider', 'model', 'rule', 'skill', 'mcp_server', \
    'plugin', 'vault_entry', 'vault_last_use', 'in_flight_mode', 'user_approval_mode', \
    'primary_bot', 'primary_bot_initialized', 'notification_mute', 'first_use', \
    'script_run', 'owner_computer', 'screen_generation', 'screen_move', 'active_run', \
    'run_reply', 'run_steer', 'run_answer', 'reply_seq', 'wait_skip', 'local_run', \
    'run_denied_calls', 'screen_run', 'app_control_run', 'question'\
)";

#[derive(Default)]
struct UserPrefAccum {
    in_flight_mode: Option<neha::record::InFlightMode>,
    approval_mode: Option<neha::record::ApprovalMode>,
    primary_bot: Option<neha::id::Id>,
    primary_bot_initialized: bool,
}

/// Accumulates one Space's retired schema 52 `space_entities` rows and converts
/// them into authoritative canonical `ProjectionMutation` writes. Shared by
/// SQLite upgrade backfill and PostgreSQL `--expand` backfill / failover
/// reconciliation so one authoritative mapping governs both dialects.
#[derive(Default)]
pub(crate) struct V52BackfillAccumulator {
    mutations: Vec<crate::projection::ProjectionMutation>,
    vault_entries: Vec<(u32, neha_record::state::VaultView)>,
    vault_last_uses: std::collections::HashMap<neha::id::Id, (neha::time::Timestamp, neha::id::Id)>,
    user_prefs: std::collections::BTreeMap<neha::id::Id, UserPrefAccum>,
}

impl V52BackfillAccumulator {
    pub(crate) fn push_row(
        &mut self,
        kind: &str,
        entity_id: &str,
        dto_version: i64,
        data_json: &str,
        updated_seq: i64,
    ) -> Result<(), SchemaError> {
        use crate::projection::{
            ActiveRunEntryRow, ActiveRunRow, ApprovalRuleRow, FirstUseConsentRow, McpRow, ModelRow,
            NotificationMuteRow, OwnerComputerConsentRow, PluginRow, ProjectionMutation,
            ProviderRow, QuestionRow, ScreenGenerationRow, ScreenMoveRow, ScriptRunConsentRow,
            SkillRow, SpaceSettingsRow, SpaceUserRow,
        };
        use neha_record::entities::dto::{EntityKindName, EntityPayload};
        use neha_record::state::{
            McpServerView, ModelView, PluginView, ProviderView, RuleView, SkillView, UserView,
            VaultView,
        };

        let row_err = |error: crate::projection::ProjectionMaterializeError| {
            SchemaError::Database(error.to_string())
        };
        let seq = neha::seq::Seq::from_i64(updated_seq).ok_or_else(|| {
            SchemaError::Database(format!(
                "invalid updated_seq {updated_seq} for space_entities {kind} {entity_id}"
            ))
        })?;
        let version = u16::try_from(dto_version).map_err(|_| {
            SchemaError::Database(format!(
                "invalid dto_version {dto_version} for space_entities {kind} {entity_id}"
            ))
        })?;
        let kind_name = EntityKindName::parse(kind).ok_or_else(|| {
            SchemaError::Database(format!(
                "unknown space_entities kind {kind} for {entity_id}"
            ))
        })?;
        // Route through the single authoritative `EntityPayload::decode`
        // boundary so `dto_version`, identity (`entity_id`), and security
        // invariants (such as required `VaultEntryDto.bots`) fail closed.
        let payload = EntityPayload::decode(kind_name, entity_id, version, data_json)
            .map_err(|error| SchemaError::Database(error.to_string()))?;

        match payload {
            EntityPayload::SpaceSettings(dto) => {
                let row = SpaceSettingsRow::from_dto(&dto, seq).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::SpaceSettingsUpsert(Box::new(row)));
            }
            EntityPayload::User(dto) => {
                let view = UserView::from(dto);
                let row = SpaceUserRow::from_view(&view, seq).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::SpaceUserUpsert(Box::new(row)));
            }
            EntityPayload::Provider(dto) => {
                let view = ProviderView::from(dto);
                let row = ProviderRow::from_view(&view).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ProviderUpsert(Box::new(row)));
            }
            EntityPayload::Model(dto) => {
                let view = ModelView::from(*dto);
                let row = ModelRow::from_view(&view).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ModelUpsert(Box::new(row)));
            }
            EntityPayload::Rule(dto) => {
                let ordinal = dto.ordinal;
                let view = RuleView::from(dto);
                let row = ApprovalRuleRow::from_view(&view, ordinal).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ApprovalRuleUpsert(Box::new(row)));
            }
            EntityPayload::Skill(dto) => {
                let ordinal = dto.ordinal;
                let view = SkillView::from(dto);
                let row = SkillRow::from_view(&view, ordinal).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::SkillUpsert(Box::new(row)));
            }
            EntityPayload::McpServer(dto) => {
                let ordinal = dto.ordinal;
                let view = McpServerView::from(dto);
                let row = McpRow::from_view(&view, ordinal).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::McpUpsert(Box::new(row)));
            }
            EntityPayload::Plugin(dto) => {
                let ordinal = dto.ordinal;
                let view = PluginView::from(dto);
                let row = PluginRow::from_view(&view, ordinal).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::PluginUpsert(Box::new(row)));
            }
            EntityPayload::VaultEntry(dto) => {
                let ordinal = dto.ordinal;
                self.vault_entries.push((ordinal, VaultView::from(dto)));
            }
            EntityPayload::VaultLastUse(dto) => {
                self.vault_last_uses.insert(dto.entry, (dto.at, dto.bot));
            }
            EntityPayload::InFlightMode(dto) => {
                self.user_prefs.entry(dto.user).or_default().in_flight_mode = Some(dto.mode);
            }
            EntityPayload::UserApprovalMode(dto) => {
                self.user_prefs.entry(dto.user).or_default().approval_mode = Some(dto.mode);
            }
            EntityPayload::PrimaryBot(dto) => {
                self.user_prefs.entry(dto.user).or_default().primary_bot = Some(dto.bot);
            }
            EntityPayload::PrimaryBotInitialized(dto) => {
                self.user_prefs
                    .entry(dto.user)
                    .or_default()
                    .primary_bot_initialized = true;
            }
            EntityPayload::NotificationMute(dto) if dto.muted => {
                let row = NotificationMuteRow::from_parts(dto.user, dto.scope, dto.muted)
                    .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::NotificationMuteUpsert(Box::new(row)));
            }
            // A `muted = false` row is a retired tombstone: the projection
            // holds only muted scopes, so an upgrade must not recreate one.
            EntityPayload::NotificationMute(_) => {}
            EntityPayload::FirstUse(dto) => {
                self.mutations
                    .push(ProjectionMutation::FirstUseConsentUpsert(Box::new(
                        FirstUseConsentRow::from_triple(dto.bot, dto.user, dto.computer),
                    )));
            }
            EntityPayload::ScriptRun(dto) => {
                self.mutations
                    .push(ProjectionMutation::ScriptRunConsentUpsert(Box::new(
                        ScriptRunConsentRow::from_parts(dto.bot, dto.user, dto.skill, dto.script),
                    )));
            }
            EntityPayload::OwnerComputer(dto) => {
                self.mutations
                    .push(ProjectionMutation::OwnerComputerConsentUpsert(Box::new(
                        OwnerComputerConsentRow::from_pair(dto.owner, dto.computer),
                    )));
            }
            EntityPayload::ScreenGeneration(dto) => {
                let row = ScreenGenerationRow::from_parts(dto.computer, dto.bot, dto.generation)
                    .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ScreenGenerationUpsert(Box::new(row)));
            }
            EntityPayload::ScreenMove(dto) => {
                self.mutations
                    .push(ProjectionMutation::ScreenMoveUpsert(Box::new(
                        ScreenMoveRow::from_pair(dto.bot, dto.from_computer),
                    )));
            }
            EntityPayload::ActiveRun(dto) => {
                let row = ActiveRunRow::from_dto(&dto).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunUpsert(Box::new(row)));
            }
            EntityPayload::RunReply(dto) => {
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_REPLY,
                    dto.ordinal.to_string(),
                    &dto,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::RunSteer(dto) => {
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_STEER,
                    dto.ordinal.to_string(),
                    &dto,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::RunAnswer(dto) => {
                let entry_key = ActiveRunEntryRow::answer_key(dto.step, &dto.call);
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_ANSWER,
                    entry_key,
                    &dto,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::ReplySeq(dto) => {
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_REPLY_SEQ,
                    dto.step.to_string(),
                    &dto,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::WaitSkip(dto) => {
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_WAIT_SKIP,
                    dto.ordinal.to_string(),
                    &dto,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::LocalRun(dto) => {
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(
                        ActiveRunEntryRow {
                            run_id: dto.run.to_string(),
                            entry_kind: ActiveRunEntryRow::KIND_LOCAL_RUN.to_owned(),
                            entry_key: String::new(),
                            data_json: "{}".to_owned(),
                        },
                    )));
            }
            EntityPayload::RunDeniedCalls(dto) => {
                let row = ActiveRunEntryRow::from_payload(
                    dto.run,
                    ActiveRunEntryRow::KIND_RUN_DENIED_CALLS,
                    String::new(),
                    &dto.calls,
                )
                .map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(row)));
            }
            EntityPayload::ScreenRun(dto) => {
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(
                        ActiveRunEntryRow {
                            run_id: dto.run.to_string(),
                            entry_kind: ActiveRunEntryRow::KIND_SCREEN_RUN.to_owned(),
                            entry_key: String::new(),
                            data_json: "{}".to_owned(),
                        },
                    )));
            }
            EntityPayload::AppControlRun(dto) => {
                self.mutations
                    .push(ProjectionMutation::ActiveRunEntryUpsert(Box::new(
                        ActiveRunEntryRow {
                            run_id: dto.run.to_string(),
                            entry_kind: ActiveRunEntryRow::KIND_APP_CONTROL_RUN.to_owned(),
                            entry_key: dto.computer.to_string(),
                            data_json: "{}".to_owned(),
                        },
                    )));
            }
            EntityPayload::Question(dto) => {
                let row = QuestionRow::from_dto(&dto).map_err(row_err)?;
                self.mutations
                    .push(ProjectionMutation::QuestionUpsert(Box::new(row)));
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
    ) -> Result<Vec<crate::projection::ProjectionMutation>, SchemaError> {
        use crate::projection::{ProjectionMutation, UserPreferenceRow, VaultEntryRow};

        let row_err = |error: crate::projection::ProjectionMaterializeError| {
            SchemaError::Database(error.to_string())
        };
        for (ordinal, view) in self.vault_entries {
            let last_use = self.vault_last_uses.get(&view.entry).copied();
            let row = VaultEntryRow::from_view(&view, ordinal, last_use).map_err(row_err)?;
            self.mutations
                .push(ProjectionMutation::VaultEntryUpsert(Box::new(row)));
        }
        for (user, pref) in self.user_prefs {
            let row = UserPreferenceRow::from_parts(
                user,
                pref.in_flight_mode,
                pref.approval_mode,
                pref.primary_bot,
                pref.primary_bot_initialized,
            )
            .map_err(row_err)?;
            self.mutations
                .push(ProjectionMutation::UserPreferenceUpsert(Box::new(row)));
        }
        Ok(self.mutations)
    }
}

/// Creates the 18 schema 52 canonical entity tables, adds `call_index`,
/// `answer_app_context_seq`, and `answer_app_context_json` to `questions`,
/// and idempotently migrates all remaining 31 entity kinds out of
/// `space_entities`.
async fn ensure_v52_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_questions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'questions'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_questions > 0 {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('questions')")
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        for (column, ddl) in [
            (
                "call_index",
                "ALTER TABLE questions ADD COLUMN call_index INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "answer_app_context_seq",
                "ALTER TABLE questions ADD COLUMN answer_app_context_seq BIGINT",
            ),
            (
                "answer_app_context_json",
                "ALTER TABLE questions ADD COLUMN answer_app_context_json TEXT",
            ),
        ] {
            if !columns.iter().any(|known| known == column) {
                sqlx::query(ddl)
                    .execute(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
            }
        }
        sqlx::query("CREATE INDEX IF NOT EXISTS questions_run ON questions(run_id)")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    let has_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_runs > 0 {
        for statement in V52_SQLITE_SCHEMA {
            sqlx::query(statement)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        let has_entities: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'space_entities'",
        )
        .fetch_one(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if has_entities > 0 {
            Box::pin(backfill_sqlite_v52_tables(connection)).await?;
        }
    }
    Ok(())
}

/// Drops the retired `space_entities` KV table once all v50/v51/v52 canonical
/// tables exist and any legacy rows have been migrated out of it.
async fn ensure_v53_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    sqlx::query("DROP TABLE IF EXISTS space_entities")
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Adds `messages.files_json` once the schema 54 clean table exists.
async fn ensure_v55_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_messages == 0 {
        return Ok(());
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "files_json") {
        sqlx::query("ALTER TABLE messages ADD COLUMN files_json TEXT")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 56 `page_public_links` projection once the `pages`
/// table exists.
///
/// The table is new in schema 56 and no earlier record can hold a public-link
/// event (an older reader refuses the Authority kind), so an upgraded Space
/// needs no rebuild: the empty table is already the correct projection.
async fn ensure_v56_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_pages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_pages == 0 {
        return Ok(());
    }
    for statement in VERSION_FIFTY_SIX_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds `runs.finished_at` (with one-time bounded backfill from unpruned
/// `events`) and installs the three schema 57 Bot/handoff/FileScope indexes.
async fn ensure_v57_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_runs > 0 {
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('runs')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
        if !columns.iter().any(|column| column == "finished_at") {
            sqlx::query("ALTER TABLE runs ADD COLUMN finished_at BIGINT")
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
            let has_events: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
            )
            .fetch_one(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
            if has_events > 0 {
                let event_columns: Vec<String> =
                    sqlx::query_scalar("SELECT name FROM pragma_table_info('events')")
                        .fetch_all(&mut *connection)
                        .await
                        .map_err(crate::schema::schema_database)?;
                if columns.iter().any(|column| column == "status")
                    && columns.iter().any(|column| column == "usage_seq")
                    && event_columns.iter().any(|column| column == "seq")
                    && event_columns.iter().any(|column| column == "at")
                {
                    // Inner JOIN against `events` skips terminal Runs whose
                    // finish event was already pruned (`floor_seq > 0`), so
                    // every updated row gets a non-NULL `finished_at` and the
                    // bounded loop always terminates.
                    loop {
                        let updated = sqlx::query(
                            "UPDATE runs \
                             SET finished_at = (SELECT e.at FROM events e WHERE e.seq = runs.usage_seq) \
                             WHERE run_id IN ( \
                                 SELECT r.run_id FROM runs r \
                                 JOIN events e ON e.seq = r.usage_seq \
                                 WHERE r.status IN ('succeeded', 'failed', 'cancelled') \
                                   AND r.finished_at IS NULL \
                                   AND e.at IS NOT NULL \
                                 LIMIT 5000 \
                             )",
                        )
                        .execute(&mut *connection)
                        .await
                        .map_err(crate::schema::schema_database)?
                        .rows_affected();
                        if updated == 0 {
                            break;
                        }
                    }
                }
            }
        }
    }

    let has_messages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_messages > 0 {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        if columns.iter().any(|column| column == "bot_id")
            && columns.iter().any(|column| column == "chat_id")
        {
            sqlx::query(V57_MESSAGES_BOT_CHAT_INDEX)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
        if columns.iter().any(|column| column == "chat_id")
            && columns.iter().any(|column| column == "handoff_json")
        {
            sqlx::query(V57_MESSAGES_HANDOFF_CHAT_INDEX)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }

    let has_file_scopes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'file_scopes'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_file_scopes > 0 {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('file_scopes')")
                .fetch_all(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        if columns.iter().any(|column| column == "author")
            && columns.iter().any(|column| column == "chat_id")
        {
            sqlx::query(V57_FILE_SCOPES_AUTHOR_CHAT_INDEX)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }

    Ok(())
}

/// Creates the schema 58 `library_pins` preference table once the `pages`
/// table exists.
///
/// Pins are written directly beside the record, never projected from events,
/// so an upgraded Space needs no rebuild: the empty table is already correct.
async fn ensure_v58_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_pages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_pages == 0 {
        return Ok(());
    }
    for statement in VERSION_FIFTY_EIGHT_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 59 `approval_exceptions` projection table once the base
/// record `events` table exists.
///
/// The table is a clean projection of the schema 59 approval-exception events;
/// no earlier record can carry one, so an upgraded Space needs no rebuild and
/// the empty table is already the correct projection.
async fn ensure_v59_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_events == 0 {
        return Ok(());
    }
    for statement in VERSION_FIFTY_NINE_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 60 `labs_overrides` projection table once the base
/// record `events` table exists.
///
/// The table is a clean projection of `neha.labs.set` Presentation events;
/// no earlier record can carry one, so an upgraded Space needs no rebuild and
/// the empty table is already the correct projection.
async fn ensure_v60_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_events == 0 {
        return Ok(());
    }
    for statement in VERSION_SIXTY_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 61 channel auxiliary and user-locale tables once the
/// base `events` table exists.
///
/// None of these tables is projected from events, so an upgraded Space needs
/// no rebuild and the empty tables are immediately ready.
async fn ensure_v61_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_events == 0 {
        return Ok(());
    }
    for statement in VERSION_SIXTY_ONE_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Creates the schema 63 `digest_watermarks` preference table once the base
/// record `events` table exists.
///
/// Watermarks are written directly beside the record, never projected from
/// events, so an upgraded Space needs no rebuild: the empty table is already
/// correct.
async fn ensure_v63_schema(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_events == 0 {
        return Ok(());
    }
    for statement in VERSION_SIXTY_THREE_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(*statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}
/// Migrates all remaining 31 entity kinds from `space_entities` into their
/// canonical schema 52 tables (and `proj_questions`), then deletes the retired
/// entity rows.
async fn backfill_sqlite_v52_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let legacy_count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM space_entities WHERE kind IN {V52_RETIRED_KINDS_SQL}"
    )))
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if legacy_count == 0 {
        return Ok(());
    }
    let mut acc = V52BackfillAccumulator::default();
    let mut cursor: Option<(String, String)> = None;
    loop {
        let rows: Vec<(String, String, i64, String, i64)> = match &cursor {
            None => sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT kind, entity_id, dto_version, data_json, updated_seq FROM space_entities \
                 WHERE kind IN {V52_RETIRED_KINDS_SQL} \
                 ORDER BY kind ASC, entity_id ASC LIMIT 500"
            )))
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
            Some((last_kind, last_id)) => sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT kind, entity_id, dto_version, data_json, updated_seq FROM space_entities \
                 WHERE kind IN {V52_RETIRED_KINDS_SQL} \
                   AND (kind > ? OR (kind = ? AND entity_id > ?)) \
                 ORDER BY kind ASC, entity_id ASC LIMIT 500"
            )))
            .bind(last_kind)
            .bind(last_kind)
            .bind(last_id)
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?,
        };
        if rows.is_empty() {
            break;
        }
        let mut next_cursor = None;
        for (kind, entity_id, dto_version, data_json, updated_seq) in rows {
            next_cursor = Some((kind.clone(), entity_id.clone()));
            acc.push_row(&kind, &entity_id, dto_version, &data_json, updated_seq)?;
        }
        cursor = next_cursor;
    }
    let mutations = acc.finish()?;
    if !mutations.is_empty() {
        let mut exec = crate::db::DbExec::Sqlite(connection);
        crate::projection::writer::write_projections(&mut exec, &mutations)
            .await
            .map_err(crate::schema::schema_sql_error)?;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM space_entities WHERE kind IN {V52_RETIRED_KINDS_SQL}"
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Builds the repair that drops a marker promising a schema 38 additive table.
///
/// A manifest from `first` through the current one promised the table, so its
/// marker cannot certify a database whose table was just created. The current
/// version comes from the one manifest constant: a bump must never leave this
/// repair behind.
fn delete_promised_projection_marker_sql(first: u16) -> String {
    let current: u16 = crate::projection::HOT_STATE_MANIFEST_VERSION
        .parse()
        .expect("the projection manifest version is a number");
    let promised = (first..=current)
        .map(|version| format!("'{version}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "DELETE FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version') \
         AND EXISTS (SELECT 1 FROM meta WHERE key = 'hot_state_manifest_version' \
                     AND value IN ({promised}))"
    )
}

/// Creates the schema 38 File-scope projection on an already expanded database.
///
/// A database created before this table existed keeps a projection marker that
/// cannot certify the missing rows. Creating the table also drops a marker that
/// already signed the new manifest, so the next open replays from seq0 instead
/// of trusting a marker over an incomplete projection. A version 2 marker is
/// left alone: it is already untrusted and forcing a rebuild would only stop a
/// still-running older writer for no benefit.
async fn ensure_v38_file_scopes(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'file_scopes'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present != 0 {
        return Ok(());
    }
    for statement in VERSION_THIRTY_EIGHT_FILE_SCOPE_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    // A brand-new or legacy-restored database has no marker to drop; an
    // expanded schema 38 database whose marker already claims a manifest that
    // promised this table must rebuild.
    sqlx::query(sqlx::AssertSqlSafe(delete_promised_projection_marker_sql(
        3,
    )))
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Adds the schema 38 billing and quota tables idempotently once v38 exists.
async fn ensure_v38_billing_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_v38: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'run_metadata'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_v38 == 0 {
        return Ok(());
    }
    for statement in VERSION_THIRTY_EIGHT_BILLING_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the schema 40 Hosted Compute usage ledger idempotently.
///
/// The ledger extends the schema 38 Model billing tables, so a database that
/// does not carry them is not one this build may extend: a restored pre-billing
/// backup is left for the normal migration path. Re-running the statements
/// repairs a database whose table or index was dropped after it reached 40.
async fn ensure_v40_billing_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_billing: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'usage_records'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_billing == 0 {
        return Ok(());
    }
    for statement in VERSION_FORTY_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the schema 42 external channel tables idempotently.
///
/// The channel tables extend a database that already reached the schema 40
/// Hosted Compute ledger; a restored pre-40 backup is left for the normal
/// migration path. Re-running the statements repairs a database whose table or
/// index was dropped after it reached 42.
async fn ensure_v42_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_v40: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'compute_usage_records'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_v40 == 0 {
        return Ok(());
    }
    for statement in VERSION_FORTY_TWO_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the schema 44 background-process table idempotently.
///
/// The table extends a database that already reached the schema 42 external
/// channel tables; a restored pre-42 backup is left for the normal migration
/// path. Re-running the statements repairs a database whose table or index was
/// dropped after it reached 44.
async fn ensure_v44_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_v42: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'channel_connections'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_v42 == 0 {
        return Ok(());
    }
    for statement in VERSION_FORTY_FOUR_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the schema 45 Workspace archive ledger idempotently.
///
/// The table extends a database that already reached the schema 44
/// background-process table; a restored pre-44 backup is left for the normal
/// migration path. Re-running the statement repairs a database whose table was
/// dropped after it reached 45.
async fn ensure_v45_tables(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let has_v44: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master \
         WHERE type = 'table' AND name = 'background_processes'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if has_v44 == 0 {
        return Ok(());
    }
    for statement in VERSION_FORTY_FIVE_STATEMENTS {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the Standing Work firing sequence once an expanded table exists.
async fn ensure_v38_standing_history_column(
    connection: &mut SqliteConnection,
) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'standing_firings'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        return Ok(());
    }
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('standing_firings')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "seq") {
        sqlx::query(V38_STANDING_HISTORY_COLUMN_STATEMENT)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the Automation attribution to a projection created before it.
async fn ensure_message_automation_column(
    connection: &mut SqliteConnection,
) -> Result<(), SchemaError> {
    let present: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
    )
    .fetch_one(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if present == 0 {
        return Ok(());
    }
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if !columns.iter().any(|column| column == "automation_json") {
        sqlx::query(MESSAGE_AUTOMATION_COLUMN_STATEMENT)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the ready Task index once an expanded legacy projection has its columns.
async fn ensure_v38_task_index(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('tasks')")
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if ["group_id", "task_id", "state", "active_run_id"]
        .iter()
        .all(|column| columns.iter().any(|known| known == column))
    {
        sqlx::query(V38_TASK_READY_INDEX)
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    Ok(())
}

/// Adds the partial File-carrier index once its columns exist. An index from
/// the earlier full shape is replaced so existing databases converge too.
async fn ensure_v37_search_index(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
    let message_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if !["chat_id", "file_id", "seq"]
        .iter()
        .all(|column| message_columns.iter().any(|known| known == column))
    {
        return Ok(());
    }
    let definition: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master \
         WHERE type = 'index' AND name = 'messages_chat_file_seq'",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    if definition.is_some_and(|sql| {
        !sql.to_ascii_uppercase()
            .contains("WHERE FILE_ID IS NOT NULL")
    }) {
        sqlx::query("DROP INDEX messages_chat_file_seq")
            .execute(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    }
    sqlx::query(V37_SEARCH_INDEX)
        .execute(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    Ok(())
}

/// Normalizes legacy SQLite NULs in folded search columns. The original text
/// stays untouched; only affected FTS rowids are reindexed.
async fn ensure_v37_search_normalization(
    connection: &mut SqliteConnection,
) -> Result<(), SchemaError> {
    let marker: Option<i64> = sqlx::query_scalar("SELECT 1 FROM meta WHERE key = ?")
        .bind(SEARCH_FOLD_NUL_BACKFILL_MARKER)
        .fetch_optional(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
    if marker.is_some() {
        return Ok(());
    }
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name IN ('messages', 'files', 'messages_fts')",
    )
    .fetch_all(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    let message_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('messages')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    let file_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('files')")
            .fetch_all(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    let messages_ready = tables.iter().any(|table| table == "messages")
        && ["message_id", "chat_id", "text_folded"]
            .iter()
            .all(|column| message_columns.iter().any(|known| known == column));
    let files_ready = tables.iter().any(|table| table == "files")
        && file_columns.iter().any(|column| column == "name_folded");
    if !messages_ready || !files_ready {
        return Ok(());
    }

    {
        let affected: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT rowid, message_id, chat_id, text_folded \
             FROM messages WHERE instr(text_folded, char(0)) > 0",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        if !affected.is_empty() {
            if tables.iter().any(|table| table == "messages_fts") {
                for (rowid, message, chat, folded) in affected {
                    let normalized = folded
                        .chars()
                        .map(normalize_search_character)
                        .collect::<String>();
                    sqlx::query("UPDATE messages SET text_folded = ? WHERE rowid = ?")
                        .bind(&normalized)
                        .bind(rowid)
                        .execute(&mut *connection)
                        .await
                        .map_err(crate::schema::schema_database)?;
                    sqlx::query("DELETE FROM messages_fts WHERE rowid = ?")
                        .bind(rowid)
                        .execute(&mut *connection)
                        .await
                        .map_err(crate::schema::schema_database)?;
                    sqlx::query(
                        "INSERT INTO messages_fts(rowid, message_id, chat_id, text_folded) \
                         VALUES (?, ?, ?, ?)",
                    )
                    .bind(rowid)
                    .bind(message)
                    .bind(chat)
                    .bind(normalized)
                    .execute(&mut *connection)
                    .await
                    .map_err(crate::schema::schema_database)?;
                }
            } else {
                for (rowid, _, _, folded) in affected {
                    let normalized = folded
                        .chars()
                        .map(normalize_search_character)
                        .collect::<String>();
                    sqlx::query("UPDATE messages SET text_folded = ? WHERE rowid = ?")
                        .bind(normalized)
                        .bind(rowid)
                        .execute(&mut *connection)
                        .await
                        .map_err(crate::schema::schema_database)?;
                }
            }
        }
    }
    {
        let files: Vec<(String, String)> = sqlx::query_as(
            "SELECT file_id, name_folded FROM files \
             WHERE instr(name_folded, char(0)) > 0",
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(crate::schema::schema_database)?;
        for (file, folded) in files {
            let normalized = folded
                .chars()
                .map(normalize_search_character)
                .collect::<String>();
            sqlx::query("UPDATE files SET name_folded = ? WHERE file_id = ?")
                .bind(normalized)
                .bind(file)
                .execute(&mut *connection)
                .await
                .map_err(crate::schema::schema_database)?;
        }
    }
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES (?, '1') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(SEARCH_FOLD_NUL_BACKFILL_MARKER)
    .execute(&mut *connection)
    .await
    .map_err(crate::schema::schema_database)?;
    Ok(())
}

async fn read_min_reader_version(
    connection: &mut SqliteConnection,
) -> Result<Option<i64>, SchemaError> {
    let has_meta: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    if has_meta.is_none() {
        return Ok(None);
    }
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
            .fetch_optional(&mut *connection)
            .await
            .map_err(crate::schema::schema_database)?;
    stored
        .map(|value| {
            value
                .parse::<i64>()
                .map_err(|_| SchemaError::InvalidMinReaderVersion)
        })
        .transpose()
}

#[cfg(test)]
mod standing_history_schema_tests {
    use super::{SCHEMA_VERSION, migrate};
    use sqlx::Connection as _;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::SqliteConnectOptions;

    async fn connection() -> SqliteConnection {
        SqliteConnection::connect_with(&SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap()
    }

    async fn seq_shape(connection: &mut SqliteConnection) -> (String, i64, Option<String>) {
        sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('standing_firings') \
             WHERE name = 'seq'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn standing_firing_seq_is_fresh_expanded_legacy_guarded_and_idempotent() {
        let mut connection = connection().await;
        migrate(&mut connection).await.unwrap();
        assert_eq!(
            seq_shape(&mut connection).await,
            ("BIGINT".to_owned(), 0, None)
        );
        sqlx::query(
            "INSERT INTO standing_firings \
             (work_id, scheduled_at, fired_at, outcome_json) \
             VALUES ('work', 1, 0, '{\"kind\":\"skipped\",\"reason\":\"paused\"}')",
        )
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE standing_firings DROP COLUMN seq")
            .execute(&mut connection)
            .await
            .unwrap();

        migrate(&mut connection).await.unwrap();
        migrate(&mut connection).await.unwrap();

        assert_eq!(
            seq_shape(&mut connection).await,
            ("BIGINT".to_owned(), 0, None)
        );
        let legacy_seq: Option<i64> = sqlx::query_scalar(
            "SELECT seq FROM standing_firings WHERE work_id = 'work' AND scheduled_at = 1",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(legacy_seq, None);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let minimum: String =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'min_reader_version'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(minimum, SCHEMA_VERSION.to_string());

        sqlx::query("DROP TABLE standing_firings")
            .execute(&mut connection)
            .await
            .unwrap();
        migrate(&mut connection).await.unwrap();
        migrate(&mut connection).await.unwrap();
        let present: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'table' AND name = 'standing_firings'",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        assert_eq!(present, 0, "a legacy partial schema stays partial");
    }
}

/// A pre-migrated, empty SQLite database shared by test processes.
///
/// `nextest` runs every test in its own process, so an in-memory cache cannot
/// skip the migration chain across tests. A template built once in `$TMPDIR`
/// and copied into each test's private home skips forty-six migration steps
/// per fixture. The template is built through the real [`migrate`] path into
/// a sibling temporary file and published with an atomic rename, so a reader
/// never sees a partial database; every test still runs on its own copy.
///
/// A failed copy or a damaged template falls back to the real cold migration
/// in the caller, so tests never depend on the cache being present.
#[cfg(any(test, feature = "test-support"))]
pub mod sqlite_template {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use sqlx::Connection as _;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};

    use super::{SCHEMA_VERSION, SchemaError, migrate, schema_database};

    const fn schema_fingerprint() -> u64 {
        // Hash the full schema module source so any change to MIGRATIONS,
        // ensure_v37_columns indexes/columns, or meta markers invalidates the
        // template file automatically without manual lists that can drift.
        let bytes = include_bytes!("schema.rs");
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut index = 0;
        while index < bytes.len() {
            hash ^= bytes[index] as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            index += 1;
        }
        hash
    }

    static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);
    static BYPASS: AtomicBool = AtomicBool::new(false);

    /// Restores template use when dropped.
    pub struct TemplateBypass(());

    impl Drop for TemplateBypass {
        fn drop(&mut self) {
            BYPASS.store(false, Ordering::SeqCst);
        }
    }

    /// Forces this test to build the database through the real migration
    /// chain instead of copying the template.
    ///
    /// A test that proves cold creation or a baseline upgrade keeps the
    /// migration code itself covered; other tests in the same process simply
    /// migrate normally while the bypass is active.
    #[must_use]
    pub fn bypass_for_test() -> TemplateBypass {
        BYPASS.store(true, Ordering::SeqCst);
        TemplateBypass(())
    }

    /// The name of the template for this build's schema version and SQL.
    #[must_use]
    pub fn path() -> PathBuf {
        const FINGERPRINT: u64 = schema_fingerprint();
        std::env::temp_dir().join(format!(
            "neha-test-sqlite-template-v{SCHEMA_VERSION}-{FINGERPRINT:016x}.sqlite3"
        ))
    }

    /// Confirms a copied template connection is readable at [`SCHEMA_VERSION`]
    /// so test fixtures can skip the redundant `ensure_v37_columns` write pass.
    pub async fn verify_copy(connection: &mut SqliteConnection) -> Result<(), SchemaError> {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await
            .map_err(schema_database)?;
        if version != SCHEMA_VERSION {
            return Err(SchemaError::Database(format!(
                "template user_version {version} did not match {SCHEMA_VERSION}"
            )));
        }
        Ok(())
    }

    fn temp_sibling(template: &Path) -> PathBuf {
        let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let name = template
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("neha-test-sqlite-template");
        template.with_file_name(format!(
            ".{name}.{}.{serial}.{nanos}.tmp",
            std::process::id()
        ))
    }

    fn remove_if_present(path: &Path) {
        let _ = std::fs::remove_file(path);
    }

    /// Removes a database and every SQLite sidecar file it may have left.
    pub fn remove_database_files(path: &Path) {
        remove_if_present(path);
        let base = path.as_os_str().to_string_lossy();
        for suffix in ["-wal", "-shm", "-journal"] {
            remove_if_present(Path::new(&format!("{base}{suffix}")));
        }
    }

    async fn build(path: &Path) -> bool {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Off);
        let Ok(mut connection) = SqliteConnection::connect_with(&options).await else {
            return false;
        };
        let migrated = migrate(&mut connection).await.is_ok();
        let checkpointed = migrated
            && sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(TRUNCATE)")
                .fetch_one(&mut connection)
                .await
                .is_ok_and(|(busy, _, _)| busy == 0);
        let closed = connection.close().await.is_ok();
        if !checkpointed || !closed {
            return false;
        }
        // Only publish a self-contained single-file template: a leftover
        // non-empty WAL sidecar would mean the checkpoint did not flush.
        let wal = PathBuf::from(format!("{}-wal", path.as_os_str().to_string_lossy()));
        !wal.exists()
    }

    async fn publish_template(template: &Path) -> bool {
        let temp = temp_sibling(template);
        if !build(&temp).await {
            remove_database_files(&temp);
            return false;
        }
        match std::fs::rename(&temp, template) {
            Ok(()) => true,
            Err(_) => {
                // Another process published a complete template first (on
                // Windows the rename fails when the destination exists).
                remove_database_files(&temp);
                std::fs::metadata(template)
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
            }
        }
    }

    fn copy_into(template: &Path, db_path: &Path) -> bool {
        if db_path.exists() {
            return false;
        }
        if let Some(parent) = db_path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return false;
        }
        let temp = temp_sibling(db_path);
        if std::fs::copy(template, &temp).is_err() {
            remove_if_present(&temp);
            return false;
        }
        // Never replace a database another opener created in the meantime.
        if db_path.exists() {
            remove_if_present(&temp);
            return false;
        }
        match std::fs::rename(&temp, db_path) {
            Ok(()) => true,
            Err(_) => {
                remove_if_present(&temp);
                false
            }
        }
    }

    /// Copies the prepared template to `db_path`, building it first if needed.
    ///
    /// Returns `false` when the caller must create the database itself; the
    /// template is an optimization, never a requirement.
    pub async fn copy_to(db_path: &Path) -> bool {
        if BYPASS.load(Ordering::SeqCst) {
            return false;
        }
        let template = path();
        if let Ok(metadata) = std::fs::metadata(&template)
            && metadata.is_file()
            && metadata.len() > 0
            && copy_into(&template, db_path)
        {
            return true;
        }
        if !publish_template(&template).await {
            return false;
        }
        copy_into(&template, db_path)
    }
}

#[cfg(test)]
mod tests;
