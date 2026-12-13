//! Unified SQLite + PostgreSQL storage for a Bot's durable background
//! processes.
//!
//! A background process outlives the Run that started it, so its metadata is
//! kept outside the record: the record only carries the wake events that refer
//! to it. The row names the process's owner, its conversation, and its
//! notification/watch state; the launch secrets themselves stay sealed in
//! `space_secrets` under the same master key. Every statement is scoped by the
//! active Space on PostgreSQL and by the single-Space database on SQLite.

use std::str::FromStr;

use neha::id::Id;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow};

use super::StoreError;

/// The portable column list of `background_processes`.
const COLUMNS: &str = "computer_id, session_id, bot_id, chat_id, thread_id, \
    origin_message_id, acting_user_id, owner_key, label, command_summary, cwd, \
    pty, notify_on_exit, watch_id, watch_idle_secs, watch_max_secs, \
    consecutive_auto_wakes, status, exit_code, created_at, updated_at, \
    exited_at, expires_at";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(required_id).transpose()
}

/// Whether a recorded process is still running or has already exited.
///
/// The tombstone row stays after the exit so a reconnect can still report the
/// final exit code and a cascade cleanup can still find it by owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BackgroundProcessStatus {
    /// The Computer still holds the session.
    Running,
    /// The Computer reported the session's end.
    Exited,
}

impl BackgroundProcessStatus {
    /// Stable lowercase database and wire name.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Exited => "exited",
        }
    }
}

impl FromStr for BackgroundProcessStatus {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "running" => Ok(Self::Running),
            "exited" => Ok(Self::Exited),
            other => Err(corrupt(format!(
                "background process status {other} is not running or exited"
            ))),
        }
    }
}

/// One durable background process, decoded from either backend.
///
/// Time fields are Unix milliseconds. `owner_key` is computed by the Space from
/// the Conversation, Thread, and acting User; the model cannot choose it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BackgroundProcessRow {
    /// The Computer that holds the session.
    pub computer_id: Id,
    /// The Computer-issued session identifier.
    pub session_id: String,
    /// The Bot that started the process.
    pub bot_id: Id,
    /// The Conversation the process belongs to.
    pub chat_id: Id,
    /// The Group Thread the process belongs to, when its Conversation is a Group.
    pub thread_id: Option<Id>,
    /// The Message whose Run started the process.
    pub origin_message_id: Id,
    /// The User whose access authorized the start.
    pub acting_user_id: Id,
    /// The deterministic ownership key the Space computed.
    pub owner_key: String,
    /// A short label shown in listings, with control characters stripped.
    pub label: String,
    /// The command line with secrets scrubbed before it was written.
    pub command_summary: String,
    /// The working directory the process runs in.
    pub cwd: String,
    /// Whether the session is a pseudo-terminal.
    pub pty: bool,
    /// Whether the Space is woken when the process exits.
    pub notify_on_exit: bool,
    /// The generation of the armed one-shot silence watch, when one is armed.
    pub watch_id: Option<u64>,
    /// How long the session must stay quiet before the watch fires.
    pub watch_idle_secs: Option<u32>,
    /// The longest the armed watch may stay armed.
    pub watch_max_secs: Option<u32>,
    /// Automatic wakes this process has already caused.
    pub consecutive_auto_wakes: u32,
    /// Whether the process is running or has exited.
    pub status: BackgroundProcessStatus,
    /// The exit code, when the Computer reported one.
    pub exit_code: Option<i32>,
    /// When the process was started.
    pub created_at: i64,
    /// When this row last changed.
    pub updated_at: i64,
    /// When the process was first observed to have exited.
    pub exited_at: Option<i64>,
    /// The Hosted Computer lifetime deadline, when the process has one.
    pub expires_at: Option<i64>,
}

/// Decodes one `background_processes` row from either backend.
pub(crate) fn background_process_from_row(row: &DbRow) -> Result<BackgroundProcessRow, StoreError> {
    Ok(BackgroundProcessRow {
        computer_id: required_id(row.get_str("computer_id")?)?,
        session_id: row.get_str("session_id")?,
        bot_id: required_id(row.get_str("bot_id")?)?,
        chat_id: required_id(row.get_str("chat_id")?)?,
        thread_id: parse_id(row.get_opt_str("thread_id")?)?,
        origin_message_id: required_id(row.get_str("origin_message_id")?)?,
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
pub(crate) async fn insert_background_process(
    exec: &mut DbExec<'_>,
    row: &BackgroundProcessRow,
) -> Result<(), StoreError> {
    let watch_id = row
        .watch_id
        .map(|value| {
            i64::try_from(value)
                .map_err(|_| corrupt("background process watch id exceeds the stored range"))
        })
        .transpose()?;
    let mut q = exec.sql();
    q.insert("background_processes")
        .col("computer_id", row.computer_id)
        .col("session_id", row.session_id.as_str())
        .col("bot_id", row.bot_id)
        .col("chat_id", row.chat_id)
        .col("thread_id", row.thread_id)
        .col("origin_message_id", row.origin_message_id)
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
        .finish()
        .on_conflict(&["computer_id", "session_id"])
        .push(
            " DO UPDATE SET \
             bot_id = EXCLUDED.bot_id, \
             chat_id = EXCLUDED.chat_id, \
             thread_id = EXCLUDED.thread_id, \
             origin_message_id = EXCLUDED.origin_message_id, \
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
             expires_at = EXCLUDED.expires_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Returns one background process, when this Space records it.
pub(crate) async fn background_process(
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
pub(crate) async fn background_processes_for_owner(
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
pub(crate) async fn background_processes_for_bot(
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
pub(crate) async fn background_processes_for_computer(
    exec: &mut DbExec<'_>,
    computer: Id,
) -> Result<Vec<BackgroundProcessRow>, StoreError> {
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

/// Returns every background process this Space records.
///
/// Startup reconciliation and the Hosted Computer accounting scan read the
/// whole table; it holds at most the documented per-User and per-Bot quotas.
pub(crate) async fn background_processes_all(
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

/// Records that one background process exited.
///
/// A repeated report keeps the first observed exit instant, so a reconnect
/// replay cannot move the tombstone later; a report without a code keeps the
/// previously recorded one instead of erasing it.
pub(crate) async fn mark_background_process_exited(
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

/// Replaces one background process's armed silence watch.
///
/// Passing `None` for the watch disarms it; the caller re-arms with the
/// generation the Computer assigned and the bounds the session allows.
pub(crate) async fn update_background_process_watch(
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
        .push(", watch_max_secs = ")
        .bind(watch_max_secs.map(i64::from))
        .push(", updated_at = ")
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
pub(crate) async fn bump_background_process_auto_wakes(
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
pub(crate) async fn clear_background_process_watch(
    exec: &mut DbExec<'_>,
    computer: Id,
    session: &str,
    watch_id: u64,
) -> Result<u64, StoreError> {
    let watch_id = i64::try_from(watch_id)
        .map_err(|_| corrupt("background process watch id exceeds the stored range"))?;
    let mut q = exec.sql();
    q.push(
        "UPDATE background_processes SET watch_id = NULL, watch_idle_secs = NULL,          watch_max_secs = NULL, updated_at = ",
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
pub(crate) async fn reset_background_process_auto_wakes(
    exec: &mut DbExec<'_>,
    bot: Id,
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
    .push("bot_id = ")
    .bind(bot)
    .push(" AND owner_key = ")
    .bind(owner_key)
    .push(" AND status = 'running'");
    exec.execute(q).await.map_err(StoreError::from)
}

/// Removes one background process.
pub(crate) async fn delete_background_process(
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

/// Removes every background process one owner holds in one Bot.
pub(crate) async fn delete_background_processes_for_owner(
    exec: &mut DbExec<'_>,
    bot: Id,
    owner_key: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM background_processes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" AND owner_key = ")
        .bind(owner_key);
    exec.execute(q).await?;
    Ok(())
}

/// Removes every background process one Bot started.
///
/// Bot deletion, a move to another Computer, or a narrowing update must stop
/// them all; a cascade that only stopped the live sessions would leave the
/// rows to be rebound by the next hydration.
pub(crate) async fn delete_background_processes_for_bot(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM background_processes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot);
    exec.execute(q).await?;
    Ok(())
}

/// Removes every background process of one Conversation.
pub(crate) async fn delete_background_processes_for_chat(
    exec: &mut DbExec<'_>,
    chat: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM background_processes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat);
    exec.execute(q).await?;
    Ok(())
}

/// Removes every background process of one Group Thread.
pub(crate) async fn delete_background_processes_for_thread(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM background_processes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_id = ")
        .bind(thread);
    exec.execute(q).await?;
    Ok(())
}
