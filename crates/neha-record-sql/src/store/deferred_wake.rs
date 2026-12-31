//! Unified SQLite + PostgreSQL storage for per-Conversation/Thread one-shot
//! deferred self-wakes (`schedule_wake`).

use neha::id::Id;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow};

use super::sql_error::SqlError as StoreError;
pub use neha_record::store::deferred_wake::*;

const COLUMNS: &str = "bot_id, chat_id, thread_key, thread_id, acting_user_id, \
    origin_run_id, origin_message_id, origin_automation_id, origin_attended, \
    externally_tainted, reason, due_at, consecutive_wakes, status, created_at, updated_at";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(required_id).transpose()
}

fn required_timestamp(us: i64, field: &str) -> Result<Timestamp, StoreError> {
    Timestamp::from_microseconds(us)
        .ok_or_else(|| corrupt(format!("deferred wake {field} is out of range")))
}

fn from_row(row: &DbRow) -> Result<DeferredWakeRow, StoreError> {
    Ok(DeferredWakeRow {
        bot_id: required_id(row.get_str("bot_id")?)?,
        chat_id: required_id(row.get_str("chat_id")?)?,
        thread_id: parse_id(row.get_opt_str("thread_id")?)?,
        acting_user_id: required_id(row.get_str("acting_user_id")?)?,
        origin_run_id: required_id(row.get_str("origin_run_id")?)?,
        origin_message_id: required_id(row.get_str("origin_message_id")?)?,
        origin_automation_id: parse_id(row.get_opt_str("origin_automation_id")?)?,
        origin_attended: row.get_int_flag("origin_attended")?,
        externally_tainted: row.get_int_flag("externally_tainted")?,
        reason: row.get_str("reason")?,
        due_at: row
            .get_opt_i64("due_at")?
            .map(|us| required_timestamp(us, "due_at"))
            .transpose()?,
        consecutive_wakes: u32::try_from(row.get_int("consecutive_wakes")?)
            .map_err(|_| corrupt("deferred wake consecutive_wakes is out of range"))?,
        status: row.get_str("status")?.parse()?,
        created_at: required_timestamp(row.get_i64("created_at")?, "created_at")?,
        updated_at: required_timestamp(row.get_i64("updated_at")?, "updated_at")?,
    })
}

/// Inserts or replaces the single deferred wake slot for
/// `(row.bot_id, row.chat_id, row.thread_id)`.
pub async fn upsert_deferred_wake(
    exec: &mut DbExec<'_>,
    row: &DeferredWakeRow,
) -> Result<(), StoreError> {
    let key = thread_key(row.thread_id);
    let mut q = exec.sql();
    q.push("INSERT INTO deferred_wakes (")
        .push_space_col()
        .push(COLUMNS)
        .push(") VALUES (")
        .bind_space_col()
        .bind(row.bot_id)
        .push(", ")
        .bind(row.chat_id)
        .push(", ")
        .bind(key.as_str())
        .push(", ")
        .bind(row.thread_id)
        .push(", ")
        .bind(row.acting_user_id)
        .push(", ")
        .bind(row.origin_run_id)
        .push(", ")
        .bind(row.origin_message_id)
        .push(", ")
        .bind(row.origin_automation_id)
        .push(", ")
        .bind_flag(row.origin_attended)
        .push(", ")
        .bind_flag(row.externally_tainted)
        .push(", ")
        .bind(row.reason.as_str())
        .push(", ")
        .bind(row.due_at.map(Timestamp::as_microseconds))
        .push(", ")
        .bind(i64::from(row.consecutive_wakes))
        .push(", ")
        .bind(row.status.as_str())
        .push(", ")
        .bind(row.created_at.as_microseconds())
        .push(", ")
        .bind(row.updated_at.as_microseconds())
        .push(") ON CONFLICT (")
        .push_space_col()
        .push(
            "bot_id, chat_id, thread_key) DO UPDATE SET \
               thread_id = excluded.thread_id, \
               acting_user_id = excluded.acting_user_id, \
               origin_run_id = excluded.origin_run_id, \
               origin_message_id = excluded.origin_message_id, \
               origin_automation_id = excluded.origin_automation_id, \
               origin_attended = excluded.origin_attended, \
               externally_tainted = excluded.externally_tainted, \
               reason = excluded.reason, \
               due_at = excluded.due_at, \
               consecutive_wakes = excluded.consecutive_wakes, \
               status = excluded.status, \
               created_at = excluded.created_at, \
               updated_at = excluded.updated_at",
        );
    exec.execute(q).await?;

    // On PostgreSQL, nudge `space_next_wakeups` earlier when this pending wake
    // precedes any currently scheduled Space wakeup so a passivated Cluster
    // Space wakes up in time.
    if exec.dialect().is_postgres()
        && row.status == DeferredWakeStatus::Pending
        && let Some(due_at) = row.due_at
    {
        nudge_postgres_space_wakeup(exec, due_at).await?;
    }
    Ok(())
}

async fn nudge_postgres_space_wakeup(
    exec: &mut DbExec<'_>,
    due_at: Timestamp,
) -> Result<(), StoreError> {
    let mut wake_q = exec.sql();
    wake_q
        .push("INSERT INTO space_next_wakeups (")
        .push_space_col()
        .push("next_due_at) VALUES (")
        .bind_space_col()
        .bind(due_at.as_microseconds())
        .push(
            ") ON CONFLICT (space_id) DO UPDATE SET \
               next_due_at = LEAST(space_next_wakeups.next_due_at, excluded.next_due_at)",
        );
    exec.execute(wake_q).await?;
    Ok(())
}

/// Reads one deferred wake slot by `(bot, chat, thread)`.
pub async fn deferred_wake(
    exec: &mut DbExec<'_>,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
) -> Result<Option<DeferredWakeRow>, StoreError> {
    let key = thread_key(thread);
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM deferred_wakes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" AND chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str());
    exec.fetch_optional(q)
        .await?
        .map(|r| from_row(&r))
        .transpose()
}

/// Lists all `Pending` deferred wakes in one `(chat, thread)` scope.
pub async fn pending_deferred_wakes_for_scope(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Option<Id>,
) -> Result<Vec<DeferredWakeRow>, StoreError> {
    let key = thread_key(thread);
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM deferred_wakes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str())
        .push(" AND status = 'pending' ORDER BY due_at ASC, bot_id ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|r| from_row(&r))
        .collect()
}

/// Lists all `Pending` deferred wakes across a Conversation (any Thread).
pub async fn pending_deferred_wakes_for_chat(
    exec: &mut DbExec<'_>,
    chat: Id,
) -> Result<Vec<DeferredWakeRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM deferred_wakes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND status = 'pending' ORDER BY due_at ASC, bot_id ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|r| from_row(&r))
        .collect()
}

/// Lists all `Pending` deferred wakes across this Space (indexed by
/// `deferred_wakes_due`).
pub async fn pending_deferred_wakes_all(
    exec: &mut DbExec<'_>,
) -> Result<Vec<DeferredWakeRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM deferred_wakes WHERE ")
        .where_space()
        .push("status = 'pending' ORDER BY due_at ASC, bot_id ASC, chat_id ASC, thread_key ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|r| from_row(&r))
        .collect()
}

/// Lists all `Pending` deferred wakes in this Space whose `due_at <= now`.
pub async fn due_deferred_wakes(
    exec: &mut DbExec<'_>,
    now: Timestamp,
) -> Result<Vec<DeferredWakeRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COLUMNS)
        .push(" FROM deferred_wakes WHERE ")
        .where_space()
        .push("status = 'pending' AND due_at IS NOT NULL AND due_at <= ")
        .bind(now.as_microseconds())
        .push(" ORDER BY due_at ASC, bot_id ASC, chat_id ASC, thread_key ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|r| from_row(&r))
        .collect()
}

/// Returns the earliest `due_at` across all `Pending` deferred wakes in this Space.
pub async fn earliest_deferred_wake_due_at(
    exec: &mut DbExec<'_>,
) -> Result<Option<Timestamp>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT due_at FROM deferred_wakes WHERE ")
        .where_space()
        .push("status = 'pending' AND due_at IS NOT NULL ORDER BY due_at ASC LIMIT 1");
    let min_us = exec.fetch_opt_i64(q).await?;
    min_us
        .map(|us| required_timestamp(us, "due_at"))
        .transpose()
}

/// Returns the earliest `due_at` strictly after `after` across all `Pending`
/// deferred wakes in this Space.
pub async fn earliest_deferred_wake_due_after(
    exec: &mut DbExec<'_>,
    after: Timestamp,
) -> Result<Option<Timestamp>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT due_at FROM deferred_wakes WHERE ")
        .where_space()
        .push("status = 'pending' AND due_at IS NOT NULL AND due_at > ")
        .bind(after.as_microseconds())
        .push(" ORDER BY due_at ASC LIMIT 1");
    let min_us = exec.fetch_opt_i64(q).await?;
    min_us
        .map(|us| required_timestamp(us, "due_at"))
        .transpose()
}

/// Atomically claims one `Pending` wake whose `due_at == expected_due_at` and
/// `due_at <= now`, transitioning it to `Fired`, clearing `due_at`, and
/// incrementing `consecutive_wakes`.
pub async fn claim_due_deferred_wake(
    exec: &mut DbExec<'_>,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
    expected_due_at: Timestamp,
    now: Timestamp,
) -> Result<Option<DeferredWakeRow>, StoreError> {
    let key = thread_key(thread);
    let mut q = exec.sql();
    q.push(
        "UPDATE deferred_wakes SET status = 'fired', due_at = NULL, \
            consecutive_wakes = consecutive_wakes + 1, updated_at = ",
    )
    .bind(now.as_microseconds())
    .push(" WHERE ")
    .where_space()
    .push("bot_id = ")
    .bind(bot)
    .push(" AND chat_id = ")
    .bind(chat)
    .push(" AND thread_key = ")
    .bind(key.as_str())
    .push(" AND status = 'pending' AND due_at = ")
    .bind(expected_due_at.as_microseconds())
    .push(" AND due_at <= ")
    .bind(now.as_microseconds());
    let updated = exec.execute(q).await?;
    if updated == 0 {
        return Ok(None);
    }
    deferred_wake(exec, bot, chat, thread).await
}

/// Conditionally restores one just-claimed deferred wake back to `Pending`
/// when `RunQueued` append fails. Matches only while the row is still `Fired`
/// at `claimed_at`, so a newer reschedule, cancel, or reset is never clobbered.
pub async fn restore_claimed_deferred_wake(
    exec: &mut DbExec<'_>,
    bot: Id,
    chat: Id,
    thread: Option<Id>,
    expected_due_at: Timestamp,
    claimed_at: Timestamp,
) -> Result<bool, StoreError> {
    let key = thread_key(thread);
    let mut q = exec.sql();
    q.push("UPDATE deferred_wakes SET status = 'pending', due_at = ")
        .bind(expected_due_at.as_microseconds())
        .push(
            ", consecutive_wakes = CASE WHEN consecutive_wakes > 0 THEN consecutive_wakes - 1 ELSE 0 END \
             WHERE ",
        )
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" AND chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str())
        .push(" AND status = 'fired' AND updated_at = ")
        .bind(claimed_at.as_microseconds());
    let updated = exec.execute(q).await?;
    if updated > 0 && exec.dialect().is_postgres() {
        nudge_postgres_space_wakeup(exec, expected_due_at).await?;
    }
    Ok(updated > 0)
}

/// Cancels `Pending` deferred wakes in `(chat, thread)` (optionally narrowed to
/// one Bot and/or excluding wakes scheduled by `exclude_origin_run`). Rows with
/// `consecutive_wakes == 0` are deleted; rows with a non-zero consecutive wake
/// count stay as `Cancelled` with `due_at = NULL` so the auto-wake budget
/// cannot be laundered by cancelling and rescheduling without human input.
pub async fn cancel_pending_deferred_wakes(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Option<Id>,
    bot: Option<Id>,
    exclude_origin_run: Option<Id>,
    now: Timestamp,
) -> Result<u64, StoreError> {
    let key = thread_key(thread);
    let mut delete_q = exec.sql();
    delete_q
        .push("DELETE FROM deferred_wakes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str())
        .push(" AND status = 'pending' AND consecutive_wakes = 0");
    if let Some(bot) = bot {
        delete_q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(origin_run) = exclude_origin_run {
        delete_q.push(" AND origin_run_id != ").bind(origin_run);
    }
    let deleted = exec.execute(delete_q).await?;

    let mut update_q = exec.sql();
    update_q
        .push("UPDATE deferred_wakes SET status = 'cancelled', due_at = NULL, updated_at = ")
        .bind(now.as_microseconds())
        .push(" WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str())
        .push(" AND status = 'pending' AND consecutive_wakes > 0");
    if let Some(bot) = bot {
        update_q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(origin_run) = exclude_origin_run {
        update_q.push(" AND origin_run_id != ").bind(origin_run);
    }
    let updated = exec.execute(update_q).await?;
    Ok(deleted + updated)
}

/// Deletes every deferred wake row (pending and wake-budget counters) for
/// `(chat, thread)`.
pub async fn reset_deferred_wakes_for_scope(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Option<Id>,
) -> Result<u64, StoreError> {
    let key = thread_key(thread);
    let mut q = exec.sql();
    q.push("DELETE FROM deferred_wakes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(key.as_str());
    Ok(exec.execute(q).await?)
}

/// Deletes every deferred wake row belonging to a Conversation.
pub async fn delete_deferred_wakes_for_chat(
    exec: &mut DbExec<'_>,
    chat: Id,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM deferred_wakes WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat);
    Ok(exec.execute(q).await?)
}

/// Deletes every deferred wake row belonging to a Bot.
pub async fn delete_deferred_wakes_for_bot(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM deferred_wakes WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot);
    Ok(exec.execute(q).await?)
}

/// Deletes every deferred wake row belonging to a removed User.
pub async fn delete_deferred_wakes_for_user(
    exec: &mut DbExec<'_>,
    user: Id,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM deferred_wakes WHERE ")
        .where_space()
        .push("acting_user_id = ")
        .bind(user);
    Ok(exec.execute(q).await?)
}

/// Returns whether any `Pending` deferred wake originated from `automation_id`.
pub async fn has_pending_deferred_wake_for_automation(
    exec: &mut DbExec<'_>,
    automation_id: Id,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT EXISTS(SELECT 1 FROM deferred_wakes WHERE ")
        .where_space()
        .push("origin_automation_id = ")
        .bind(automation_id)
        .push(" AND status = 'pending')");
    Ok(exec.fetch_bool(q).await?)
}
