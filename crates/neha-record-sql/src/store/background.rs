//! Unified SQLite + PostgreSQL storage for a Bot's durable background
//! processes.

use neha::id::Id;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow, batch_chunks};

use super::sql_error::SqlError as StoreError;
pub use neha_record::store::background::*;

/// The portable column list of `background_processes`.
const COLUMNS: &str = "computer_id, session_id, bot_id, chat_id, thread_id, \
    origin_message_id, origin_run_id, externally_tainted, acting_user_id, owner_key, label, command_summary, cwd, \
    pty, notify_on_exit, watch_id, watch_idle_secs, watch_max_secs, \
    consecutive_auto_wakes, status, exit_code, created_at, updated_at, \
    exited_at, expires_at, agent_tool, agent_session_id, conversation_snapshot";

/// Same column layout as [`COLUMNS`] without fetching potentially large
/// `conversation_snapshot` JSON blobs on cascade/cleanup paths that never
/// inspect conversation history.
const COLUMNS_WITHOUT_SNAPSHOT: &str = "computer_id, session_id, bot_id, chat_id, thread_id, \
    origin_message_id, origin_run_id, externally_tainted, acting_user_id, owner_key, label, command_summary, cwd, \
    pty, notify_on_exit, watch_id, watch_idle_secs, watch_max_secs, \
    consecutive_auto_wakes, status, exit_code, created_at, updated_at, \
    exited_at, expires_at, agent_tool, agent_session_id, \
    CAST(NULL AS TEXT) AS conversation_snapshot";

/// Same column layout as [`COLUMNS_WITHOUT_SNAPSHOT`], plus a lightweight flag
/// reporting whether a scrubbed `conversation_snapshot` is stored.
const COLUMNS_SUMMARY: &str = "computer_id, session_id, bot_id, chat_id, thread_id, \
    origin_message_id, origin_run_id, externally_tainted, acting_user_id, owner_key, label, command_summary, cwd, \
    pty, notify_on_exit, watch_id, watch_idle_secs, watch_max_secs, \
    consecutive_auto_wakes, status, exit_code, created_at, updated_at, \
    exited_at, expires_at, agent_tool, agent_session_id, \
    CAST(NULL AS TEXT) AS conversation_snapshot, \
    (conversation_snapshot IS NOT NULL) AS has_conversation_snapshot";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(required_id).transpose()
}

/// Decodes one `background_processes` row from either backend.
pub fn background_process_from_row(row: &DbRow) -> Result<BackgroundProcessRow, StoreError> {
    Ok(BackgroundProcessRow {
        computer_id: required_id(row.get_str("computer_id")?)?,
        session_id: row.get_str("session_id")?,
        bot_id: required_id(row.get_str("bot_id")?)?,
        chat_id: required_id(row.get_str("chat_id")?)?,
        thread_id: parse_id(row.get_opt_str("thread_id")?)?,
        origin_message_id: required_id(row.get_str("origin_message_id")?)?,
        origin_run_id: parse_id(row.get_opt_str("origin_run_id")?)?,
        externally_tainted: row.get_flag("externally_tainted")?,
        acting_user_id: required_id(row.get_str("acting_user_id")?)?,
        owner_key: row.get_str("owner_key")?,
        label: row.get_str("label")?,
        command_summary: row.get_str("command_summary")?,
        cwd: row.get_str("cwd")?,
        pty: row.get_flag("pty")?,
        notify_on_exit: row.get_flag("notify_on_exit")?,
        watch_id: row
            .get_opt_i64("watch_id")?
            .map(|value| {
                u64::try_from(value).map_err(|_| corrupt("background process watch id is negative"))
            })
            .transpose()?,
        watch_idle_secs: row
            .get_opt_i64("watch_idle_secs")?
            .map(|value| {
                u32::try_from(value)
                    .map_err(|_| corrupt("background process watch idle seconds are out of range"))
            })
            .transpose()?,
        watch_max_secs: row
            .get_opt_i64("watch_max_secs")?
            .map(|value| {
                u32::try_from(value)
                    .map_err(|_| corrupt("background process watch max seconds are out of range"))
            })
            .transpose()?,
        consecutive_auto_wakes: u32::try_from(row.get_i64("consecutive_auto_wakes")?)
            .map_err(|_| corrupt("background process auto-wake count is out of range"))?,
        status: row.get_str("status")?.parse()?,
        exit_code: row
            .get_opt_i64("exit_code")?
            .map(|value| {
                i32::try_from(value)
                    .map_err(|_| corrupt("background process exit code is out of range"))
            })
            .transpose()?,
        created_at: row.get_i64("created_at")?,
        updated_at: row.get_i64("updated_at")?,
        exited_at: row.get_opt_i64("exited_at")?,
        expires_at: row.get_opt_i64("expires_at")?,
        agent_tool: row.get_opt_str("agent_tool")?,
        agent_session_id: row.get_opt_str("agent_session_id")?,
        conversation_snapshot: row.get_opt_str("conversation_snapshot")?,
    })
}

/// Returns the current Unix time in milliseconds.
///
/// The background-process columns are millisecond timestamps so their values
/// cross the wire and the UI unchanged; the rest of the Space record keeps
/// microsecond timestamps.
fn now_millis() -> i64 {
    Timestamp::now().as_microseconds() / 1_000
}

/// Inserts or replaces one background process.
///
/// The primary key is `(computer_id, session_id)`. A reconnect or a restart
/// rehydrates the authoritative metadata from the Computer's answer, so the
/// newest insert wins: keeping a stale row would strand a session that the
/// Computer still holds. The update never touches another row because the pair
/// is the whole key.
pub async fn insert_background_process(
    exec: &mut DbExec<'_>,
    row: &BackgroundProcessRow,
) -> Result<(), StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if super::take_refuse_background_insert_for_test(row.computer_id, &row.session_id) {
        return Err(StoreError::Corrupt(
            "a test refused this background row".to_owned(),
        ));
    }
    let watch_id = row
        .watch_id
        .map(|value| {
            i64::try_from(value)
                .map_err(|_| corrupt("background process watch id exceeds the stored range"))
        })
        .transpose()?;
    let agent_tool = safe_agent_tool(row.agent_tool.as_deref());
    let agent_session_id = safe_agent_session_id(row.agent_session_id.as_deref());
    let mut q = exec.sql();
    q.insert("background_processes")
        .col("computer_id", row.computer_id)
        .col("session_id", row.session_id.as_str())
        .col("bot_id", row.bot_id)
        .col("chat_id", row.chat_id)
        .col("thread_id", row.thread_id)
        .col("origin_message_id", row.origin_message_id)
        .col("origin_run_id", row.origin_run_id)
        .col_flag("externally_tainted", row.externally_tainted)
        .col("acting_user_id", row.acting_user_id)
        .col("owner_key", row.owner_key.as_str())
        .col("label", row.label.as_str())
        .col("command_summary", row.command_summary.as_str())
        .col("cwd", row.cwd.as_str())
        .col_flag("pty", row.pty)
        .col_flag("notify_on_exit", row.notify_on_exit)
        .col("watch_id", watch_id)
        .col("watch_idle_secs", row.watch_idle_secs.map(i64::from))
        .col("watch_max_secs", row.watch_max_secs.map(i64::from))
        .col(
            "consecutive_auto_wakes",
            i64::from(row.consecutive_auto_wakes),
        )
        .col("status", row.status.as_str())
        .col("exit_code", row.exit_code.map(i64::from))
        .col("created_at", row.created_at)
        .col("updated_at", row.updated_at)
        .col("exited_at", row.exited_at)
        .col("expires_at", row.expires_at)
        .col("agent_tool", agent_tool)
        .col("agent_session_id", agent_session_id)
        .col("conversation_snapshot", row.conversation_snapshot.as_deref())
        .finish()
        .on_conflict(&["computer_id", "session_id"])
        .push(
            " DO UPDATE SET \
             bot_id = EXCLUDED.bot_id, \
             chat_id = EXCLUDED.chat_id, \
             thread_id = EXCLUDED.thread_id, \
             origin_message_id = EXCLUDED.origin_message_id, \
             origin_run_id = COALESCE(EXCLUDED.origin_run_id, background_processes.origin_run_id), \
             externally_tainted = CASE WHEN background_processes.externally_tainted != 0 OR EXCLUDED.externally_tainted != 0 THEN 1 ELSE 0 END, \
             acting_user_id = EXCLUDED.acting_user_id, \
             owner_key = EXCLUDED.owner_key, \
             label = EXCLUDED.label, \
             command_summary = EXCLUDED.command_summary, \
             cwd = EXCLUDED.cwd, \
             pty = EXCLUDED.pty, \
             notify_on_exit = EXCLUDED.notify_on_exit, \
             watch_id = EXCLUDED.watch_id, \
             watch_idle_secs = EXCLUDED.watch_idle_secs, \
             watch_max_secs = EXCLUDED.watch_max_secs, \
             consecutive_auto_wakes = EXCLUDED.consecutive_auto_wakes, \
             status = EXCLUDED.status, \
             exit_code = EXCLUDED.exit_code, \
             created_at = EXCLUDED.created_at, \
             updated_at = EXCLUDED.updated_at, \
             exited_at = EXCLUDED.exited_at, \
             expires_at = EXCLUDED.expires_at, \
             agent_tool = COALESCE(EXCLUDED.agent_tool, background_processes.agent_tool), \
             agent_session_id = COALESCE(EXCLUDED.agent_session_id, background_processes.agent_session_id), \
             conversation_snapshot = COALESCE(EXCLUDED.conversation_snapshot, background_processes.conversation_snapshot)",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Returns one background process, when this Space records it.
pub async fn background_process(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
) -> Result<Option<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND session_id = ")
        .bind(session);
    let row = exec.fetch_optional(q).await?;
    row.as_ref().map(background_process_from_row).transpose()
}

/// Returns every background process an owner holds in one Bot.
pub async fn background_processes_for_owner(
    exec: &mut DbExec<'_>,
    bot: Id,
    owner_key: &str,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" AND owner_key = ")
        .bind(owner_key)
        .push(" ORDER BY created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process one Bot started.
pub async fn background_processes_for_bot(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" ORDER BY created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process one Computer holds.
pub async fn background_processes_for_computer(
    exec: &mut DbExec<'_>,
    computer: Id,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    #[cfg(any(test, feature = "test-support"))]
    if super::take_refuse_background_computer_list_for_test(computer) {
        return Err(StoreError::Corrupt(
            "a test refused this background listing".to_owned(),
        ));
    }
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" ORDER BY created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process in one Conversation, omitting
/// `conversation_snapshot` payloads.
pub async fn background_processes_for_chat(
    exec: &mut DbExec<'_>,
    chat: Id,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS_WITHOUT_SNAPSHOT)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" ORDER BY created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process in any of `chats`, omitting
/// `conversation_snapshot` payloads.
pub async fn background_processes_for_chats(
    exec: &mut DbExec<'_>,
    chats: &[Id],
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    if chats.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    for chunk in batch_chunks(exec.dialect(), chats) {
        let ids: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(COLUMNS_WITHOUT_SNAPSHOT)
            .push(" FROM background_processes WHERE ")
            .where_space()
            .push("chat_id ")
            .in_strings(&ids)
            .push(" ORDER BY chat_id, created_at, session_id");
        rows.extend(exec.fetch_all(q).await?);
    }
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process one acting User started, omitting
/// `conversation_snapshot` payloads.
pub async fn background_processes_for_acting_user(
    exec: &mut DbExec<'_>,
    acting_user: Id,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS_WITHOUT_SNAPSHOT)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("acting_user_id = ")
        .bind(acting_user)
        .push(" ORDER BY computer_id, created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process this Space records.
///
/// Startup reconciliation and the Hosted Computer accounting scan read the
/// whole table; it holds at most the documented per-User and per-Bot quotas.
pub async fn background_processes_all(
    exec: &mut DbExec<'_>,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes")
        .where_space_only()
        .push(" ORDER BY computer_id, created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(background_process_from_row).collect()
}

/// Returns every background process this Space records without fetching
/// `conversation_snapshot` JSON payloads, paired with whether each row stores
/// a snapshot.
pub async fn background_processes_all_summaries(
    exec: &mut DbExec<'_>,
) -> Result<Vec<BackgroundProcessSummary>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS_SUMMARY)
        .push(" FROM background_processes")
        .where_space_only()
        .push(" ORDER BY computer_id, created_at, session_id");
    let rows = exec.fetch_all(q).await?;
    rows.iter()
        .map(|row| {
            Ok(BackgroundProcessSummary {
                has_conversation_snapshot: row.get_bool("has_conversation_snapshot")?,
                row: background_process_from_row(row)?,
            })
        })
        .collect()
}

/// Applies the optional Chat, Thread, Computer, and session predicates of one
/// process list read.
fn push_list_window_filters(q: &mut crate::db::Sql<'_>, query: &BackgroundProcessListQuery) {
    if let Some(chat) = query.chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(thread) = query.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    if let Some(computer) = query.computer {
        q.push(" AND computer_id = ").bind(computer);
    }
    if let Some(session) = &query.session {
        q.push(" AND session_id = ").bind(session.clone());
    }
}

/// Applies the visibility predicate of one process list read: the acting
/// User's own rows, plus rows on the Computers whose owner also reads other
/// Users' resource lines.
///
/// The command still drops the acting User's rows whose Conversation they no
/// longer read (membership is Hot state, not SQL), so a window can hold fewer
/// visible rows than its limit when such rows take slots.
fn push_list_window_visibility(q: &mut crate::db::Sql<'_>, query: &BackgroundProcessListQuery) {
    q.push(" AND (acting_user_id = ").bind(query.acting_user);
    if !query.resource_computers.is_empty() {
        let ids: Vec<String> = query
            .resource_computers
            .iter()
            .map(ToString::to_string)
            .collect();
        q.push(" OR computer_id ").in_strings(&ids);
    }
    q.push(")");
}

/// Returns the bounded list window one `background_process_list` call sends:
/// every running process plus the newest `ended_limit` ended processes that
/// match the query's filters and the caller's visibility predicate.
///
/// The running count is bounded by the Computer's own background limit; the
/// ended window is fixed, so a Conversation that has run many processes over a
/// long life never returns its whole history in one answer. A `before` cursor
/// walks older ended rows for a history consumer.
pub async fn background_processes_list_window(
    exec: &mut DbExec<'_>,
    query: &BackgroundProcessListQuery,
) -> Result<BackgroundProcessListWindow, StoreError> {
    let mut summaries = Vec::new();
    let mut running = exec.sql();
    running
        .push("SELECT ")
        .push(COLUMNS_SUMMARY)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("status = 'running'");
    push_list_window_filters(&mut running, query);
    push_list_window_visibility(&mut running, query);
    running.push(" ORDER BY created_at DESC, session_id DESC");
    for row in &exec.fetch_all(running).await? {
        summaries.push(BackgroundProcessSummary {
            has_conversation_snapshot: row.get_bool("has_conversation_snapshot")?,
            row: background_process_from_row(row)?,
        });
    }
    if query.ended_limit == 0 {
        return Ok(BackgroundProcessListWindow {
            summaries,
            has_more_ended: false,
        });
    }
    // One extra row proves whether an older ended page exists without a second
    // query.
    let fetch = query
        .ended_limit
        .checked_add(1)
        .ok_or_else(|| corrupt("background process list limit is too large"))?;
    let limit =
        i64::try_from(fetch).map_err(|_| corrupt("background process list limit is too large"))?;
    let mut ended = exec.sql();
    ended
        .push("SELECT ")
        .push(COLUMNS_SUMMARY)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("status = 'exited'");
    push_list_window_filters(&mut ended, query);
    push_list_window_visibility(&mut ended, query);
    if let Some((before_created_at, before_session)) = &query.before {
        ended
            .push(" AND (created_at < ")
            .bind(*before_created_at)
            .push(" OR (created_at = ")
            .bind(*before_created_at)
            .push(" AND session_id < ")
            .bind(before_session.clone())
            .push("))");
    }
    ended
        .push(" ORDER BY created_at DESC, session_id DESC LIMIT ")
        .bind(limit);
    let mut rows = exec.fetch_all(ended).await?;
    let has_more_ended = rows.len() > query.ended_limit;
    rows.truncate(query.ended_limit);
    for row in &rows {
        summaries.push(BackgroundProcessSummary {
            has_conversation_snapshot: row.get_bool("has_conversation_snapshot")?,
            row: background_process_from_row(row)?,
        });
    }
    Ok(BackgroundProcessListWindow {
        summaries,
        has_more_ended,
    })
}

/// Returns the recent recorded turns of one coding-agent session inside one
/// permission domain, oldest first.
///
/// The Computer, acting User, Conversation, Bot, and Thread predicates keep a
/// stitch inside one permission domain: a matching session id from another
/// User, Conversation, Bot, or Thread never leaves this query, and a `None`
/// Thread matches only rows whose `thread_id` is NULL. The inner order takes
/// the newest turns (ties broken by the session id) and the caller reverses the
/// answer so the conversation reads in start order.
#[allow(clippy::too_many_arguments)]
pub async fn background_processes_for_conversation(
    exec: &mut DbExec<'_>,
    computer: Id,
    acting_user_id: Id,
    chat_id: Id,
    bot_id: Id,
    thread_id: Option<Id>,
    agent_tool: &str,
    agent_session_id: &str,
    limit: usize,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM background_processes WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND acting_user_id = ")
        .bind(acting_user_id)
        .push(" AND chat_id = ")
        .bind(chat_id)
        .push(" AND bot_id = ")
        .bind(bot_id);
    if let Some(thread_id) = thread_id {
        q.push(" AND thread_id = ").bind(thread_id);
    } else {
        q.push(" AND thread_id IS NULL");
    }
    q.push(" AND agent_session_id = ")
        .bind(agent_session_id)
        // Two agents can hand out the same session id. Narrowing by tool
        // keeps another tool's turns from filling the window, while a row
        // recorded before the tool was stored still answers.
        .push(" AND (agent_tool = ")
        .bind(agent_tool)
        .push(" OR agent_tool IS NULL)")
        .push(" AND conversation_snapshot IS NOT NULL")
        .push(" ORDER BY created_at DESC, session_id DESC LIMIT ")
        .bind(limit);
    let rows = exec.fetch_all(q).await?;
    let mut rows: Vec<BackgroundProcessRow> = rows
        .iter()
        .map(background_process_from_row)
        .collect::<Result<_, _>>()?;
    rows.reverse();
    Ok(rows)
}

/// Records the scrubbed conversation captured for one background process.
///
/// The session id and snapshot keep an already recorded value when the caller
/// has nothing new to write, and a row that has already been deleted is a
/// silent no-op.
pub async fn set_background_conversation(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
    agent_session_id: Option<&str>,
    snapshot: Option<&str>,
) -> Result<(), StoreError> {
    let agent_session_id = safe_agent_session_id(agent_session_id);
    let mut q = exec.sql();
    q.push("UPDATE background_processes SET agent_session_id = COALESCE(")
        .bind(agent_session_id)
        .push(", agent_session_id), conversation_snapshot = COALESCE(")
        .bind(snapshot)
        .push(", conversation_snapshot), updated_at = ")
        .bind(now_millis())
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND session_id = ")
        .bind(session);
    exec.execute(q).await?;
    Ok(())
}

/// Records that one background process exited.
///
/// A repeated report keeps the first observed exit instant, so a reconnect
/// replay cannot move the tombstone later; a report without a code keeps the
/// previously recorded one instead of erasing it.
pub async fn mark_background_process_exited(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
    exit_code: Option<i32>,
    exited_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE background_processes SET status = 'exited', \
         exit_code = COALESCE(",
    )
    .bind(exit_code.map(i64::from))
    .push(", exit_code), exited_at = COALESCE(exited_at, ")
    .bind(exited_at)
    .push("), updated_at = ")
    .bind(now_millis())
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND session_id = ")
    .bind(session);
    exec.execute(q).await?;
    Ok(())
}

/// Monotonically marks one background process as externally tainted after an
/// externally tainted Run writes into it (`process_write`).
pub async fn mark_background_process_externally_tainted(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE background_processes SET externally_tainted = 1, updated_at = ")
        .bind(now_millis())
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND session_id = ")
        .bind(session);
    exec.execute(q).await?;
    Ok(())
}

/// Replaces one background process's armed silence watch.
///
/// Passing `None` for `watch_id` and `watch_idle_secs` disarms the watch; the
/// caller re-arms with the generation the Computer assigned and the bounds the
/// session allows. Passing `None` for `watch_max_secs` preserves any existing
/// ceiling so an explicit disarm or renewal without a ceiling does not erase
/// the configured `watch_max_secs`.
pub async fn update_background_process_watch(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
    watch_id: Option<u64>,
    watch_idle_secs: Option<u32>,
    watch_max_secs: Option<u32>,
) -> Result<(), StoreError> {
    let watch_id = watch_id
        .map(|value| {
            i64::try_from(value)
                .map_err(|_| corrupt("background process watch id exceeds the stored range"))
        })
        .transpose()?;
    let mut q = exec.sql();
    q.push("UPDATE background_processes SET watch_id = ")
        .bind(watch_id)
        .push(", watch_idle_secs = ")
        .bind(watch_idle_secs.map(i64::from))
        .push(", watch_max_secs = COALESCE(")
        .bind(watch_max_secs.map(i64::from))
        .push(", watch_max_secs), updated_at = ")
        .bind(now_millis())
        .push(" WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND session_id = ")
        .bind(session);
    exec.execute(q).await?;
    Ok(())
}

/// Increments one process's automatic-wake count and returns the new value.
///
/// The increment is one statement so two wake workers cannot read the same
/// count and both admit the wake past the budget.
pub async fn bump_background_process_auto_wakes(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
) -> Result<u32, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE background_processes \
         SET consecutive_auto_wakes = consecutive_auto_wakes + 1, updated_at = ",
    )
    .bind(now_millis())
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND session_id = ")
    .bind(session)
    .push(" RETURNING consecutive_auto_wakes");
    let row = exec.fetch_optional(q).await?;
    let row = row.ok_or_else(|| corrupt("the background process to wake is not recorded"))?;
    u32::try_from(row.get_i64("consecutive_auto_wakes")?)
        .map_err(|_| corrupt("background process auto-wake count is out of range"))
}

/// Clears one armed silence watch, but only while it is still the same
/// generation.
///
/// A fired frame can arrive after the Run re-armed the session; clearing by
/// session alone would silently disarm the new watch. The `watch_id` predicate
/// makes the late frame a no-op (zero rows) and keeps the newer generation.
/// `watch_max_secs` is retained so a silence-wake turn renewing the watch with
/// only `watch_idle_secs` preserves the previously configured ceiling.
pub async fn clear_background_process_watch(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
    watch_id: u64,
) -> Result<u64, StoreError> {
    let watch_id = i64::try_from(watch_id)
        .map_err(|_| corrupt("background process watch id exceeds the stored range"))?;
    let mut q = exec.sql();
    q.push(
        "UPDATE background_processes SET watch_id = NULL, watch_idle_secs = NULL, updated_at = ",
    )
    .bind(now_millis())
    .push(" WHERE ")
    .where_space()
    .push("computer_id = ")
    .bind(computer)
    .push(" AND session_id = ")
    .bind(session)
    .push(" AND watch_id = ")
    .bind(watch_id);
    exec.execute(q).await.map_err(StoreError::from)
}

/// Clears the automatic-wake budget of every running process one owner holds.
///
/// This is one targeted statement rather than a read-modify-write of a whole
/// row: a concurrent exit or cascade must never be overwritten by a stale
/// snapshot, and an UPDATE against a row that is already gone changes zero
/// rows instead of recreating a live process from a tombstone.
///
/// The ownership key already names the Conversation, its Thread, and the
/// acting User, so every Bot's processes in that domain reset together: one
/// human Message answers them whether or not its Group named the Bot.
pub async fn reset_background_process_auto_wakes(
    exec: &mut DbExec<'_>,
    owner_key: &str,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE background_processes \
         SET consecutive_auto_wakes = 0, updated_at = ",
    )
    .bind(now_millis())
    .push(" WHERE ")
    .where_space()
    .push("owner_key = ")
    .bind(owner_key)
    .push(" AND status = 'running'");
    exec.execute(q).await.map_err(StoreError::from)
}

/// Removes one background process.
pub async fn delete_background_process(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM background_processes WHERE ")
        .where_space()
        .push("computer_id = ")
        .bind(computer)
        .push(" AND session_id = ")
        .bind(session);
    exec.execute(q).await?;
    Ok(())
}
