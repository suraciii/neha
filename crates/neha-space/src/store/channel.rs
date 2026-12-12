//! Unified SQLite + PostgreSQL storage for external chat channel connections,
//! poller leases, inbound message deduplication, Run origins, Approval short
//! tags, and atomic `space_secrets` coordination.

use neha::id::Id;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow};

use super::{StoreError, StoredChannelConnection};

/// The portable column list of `channel_connections`.
pub(crate) const CONNECTION_COLUMNS: &str = "id, user_id, channel_kind, target_bot_id, \
    external_bot_id, external_user_id, base_url, sync_cursor, last_context_token, \
    last_inbound_at, sync_mode, status, token_generation, paused_until, last_error, \
    poller_pod_id, poller_lease_until, created_at, updated_at";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn required_id(text: String) -> Result<Id, StoreError> {
    text.parse().map_err(|_| corrupt("id is not a UUID"))
}

fn parse_id(text: Option<String>) -> Result<Option<Id>, StoreError> {
    text.map(required_id).transpose()
}

/// Decodes one `channel_connections` row from either SQLite or PostgreSQL.
pub(crate) fn channel_connection_from_row(
    row: &DbRow,
) -> Result<StoredChannelConnection, StoreError> {
    Ok(StoredChannelConnection {
        id: required_id(row.get_str("id")?)?,
        user_id: required_id(row.get_str("user_id")?)?,
        channel_kind: row.get_str("channel_kind")?,
        target_bot_id: parse_id(row.get_opt_str("target_bot_id")?)?,
        external_bot_id: row.get_str("external_bot_id")?,
        external_user_id: row.get_str("external_user_id")?,
        base_url: row.get_str("base_url")?,
        sync_cursor: row.get_str("sync_cursor")?,
        last_context_token: row.get_str("last_context_token")?,
        last_inbound_at: row.get_opt_i64("last_inbound_at")?,
        sync_mode: row.get_str("sync_mode")?,
        status: row.get_str("status")?,
        token_generation: row.get_i64("token_generation")?,
        paused_until: row.get_opt_i64("paused_until")?,
        last_error: row.get_opt_str("last_error")?,
        poller_pod_id: row.get_opt_str("poller_pod_id")?,
        poller_lease_until: row.get_opt_i64("poller_lease_until")?,
        created_at: row.get_i64("created_at")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

async fn delete_channel_connection_aux_rows(
    exec: &mut DbExec<'_>,
    connection: Id,
) -> Result<(), StoreError> {
    for table in [
        "channel_run_origins",
        "channel_inbound_messages",
        "channel_approval_tags",
    ] {
        let mut q = exec.sql();
        q.push("DELETE FROM ")
            .push(table)
            .push(" WHERE ")
            .where_space()
            .push("connection_id = ")
            .bind(connection);
        exec.execute(q).await?;
    }
    Ok(())
}

/// Returns every external channel connection of this Space.
pub(crate) async fn channel_connections(
    exec: &mut DbExec<'_>,
) -> Result<Vec<StoredChannelConnection>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(CONNECTION_COLUMNS)
        .push(" FROM channel_connections")
        .where_space_only()
        .push(" ORDER BY created_at, id");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(channel_connection_from_row).collect()
}

/// Returns one external channel connection.
pub(crate) async fn channel_connection(
    exec: &mut DbExec<'_>,
    id: Id,
) -> Result<Option<StoredChannelConnection>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(CONNECTION_COLUMNS)
        .push(" FROM channel_connections WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    let row = exec.fetch_optional(q).await?;
    row.as_ref().map(channel_connection_from_row).transpose()
}

/// Inserts or replaces one external channel connection.
pub(crate) async fn save_channel_connection(
    exec: &mut DbExec<'_>,
    row: &StoredChannelConnection,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("channel_connections")
        .col("id", row.id)
        .col("user_id", row.user_id)
        .col("channel_kind", row.channel_kind.as_str())
        .col("target_bot_id", row.target_bot_id)
        .col("external_bot_id", row.external_bot_id.as_str())
        .col("external_user_id", row.external_user_id.as_str())
        .col("base_url", row.base_url.as_str())
        .col("sync_cursor", row.sync_cursor.as_str())
        .col("last_context_token", row.last_context_token.as_str())
        .col("last_inbound_at", row.last_inbound_at)
        .col("sync_mode", row.sync_mode.as_str())
        .col("status", row.status.as_str())
        .col("token_generation", row.token_generation)
        .col("paused_until", row.paused_until)
        .col("last_error", row.last_error.as_deref())
        .col("poller_pod_id", row.poller_pod_id.as_deref())
        .col("poller_lease_until", row.poller_lease_until)
        .col("created_at", row.created_at)
        .col("updated_at", row.updated_at)
        .finish()
        .on_conflict(&["id"])
        .push(
            " DO UPDATE SET \
             user_id = EXCLUDED.user_id, \
             channel_kind = EXCLUDED.channel_kind, \
             target_bot_id = EXCLUDED.target_bot_id, \
             external_bot_id = EXCLUDED.external_bot_id, \
             external_user_id = EXCLUDED.external_user_id, \
             base_url = EXCLUDED.base_url, \
             sync_cursor = EXCLUDED.sync_cursor, \
             last_context_token = EXCLUDED.last_context_token, \
             last_inbound_at = EXCLUDED.last_inbound_at, \
             sync_mode = EXCLUDED.sync_mode, \
             status = EXCLUDED.status, \
             token_generation = EXCLUDED.token_generation, \
             paused_until = EXCLUDED.paused_until, \
             last_error = EXCLUDED.last_error, \
             poller_pod_id = EXCLUDED.poller_pod_id, \
             poller_lease_until = EXCLUDED.poller_lease_until, \
             created_at = EXCLUDED.created_at, \
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Removes one connection and every auxiliary row that points at it.
pub(crate) async fn delete_channel_connection(
    exec: &mut DbExec<'_>,
    id: Id,
) -> Result<(), StoreError> {
    delete_channel_connection_aux_rows(exec, id).await?;
    let mut q = exec.sql();
    q.push("DELETE FROM channel_connections WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

/// Claims the poller lease for one active connection.
///
/// PostgreSQL decides expiry with the database clock and fences live leases
/// held by another Pod; a single-process SQLite Space owns all its active rows.
pub(crate) async fn claim_channel_connection(
    exec: &mut DbExec<'_>,
    id: Id,
    pod_id: &str,
    lease_us: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("UPDATE channel_connections SET poller_pod_id = ")
            .bind(pod_id)
            .push(", poller_lease_until = ")
            .now_micros()
            .push(" + ")
            .bind(lease_us)
            .push(", updated_at = ")
            .now_micros()
            .push(" WHERE ")
            .where_space()
            .push("id = ")
            .bind(id)
            .push(" AND status = 'active' AND (poller_pod_id IS NULL OR poller_pod_id = ")
            .bind(pod_id)
            .push(" OR poller_lease_until IS NULL OR poller_lease_until < ")
            .now_micros()
            .push(")");
    } else {
        let now = Timestamp::now().as_microseconds();
        q.push("UPDATE channel_connections SET poller_pod_id = ")
            .bind(pod_id)
            .push(", poller_lease_until = ")
            .bind(now.saturating_add(lease_us))
            .push(", updated_at = ")
            .bind(now)
            .push(" WHERE ")
            .where_space()
            .push("id = ")
            .bind(id)
            .push(" AND status = 'active'");
    }
    Ok(exec.execute(q).await? > 0)
}

/// Writes one connection's poll cursor only while its token generation and
/// poller lease owner are current.
pub(crate) async fn update_channel_cursor(
    exec: &mut DbExec<'_>,
    id: Id,
    generation: i64,
    pod_id: &str,
    cursor: &str,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET sync_cursor = ")
        .bind(cursor)
        .push(", updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id)
        .push(" AND token_generation = ")
        .bind(generation)
        .push(" AND poller_pod_id = ")
        .bind(pod_id);
    Ok(exec.execute(q).await? > 0)
}

/// Resumes one connection only when its pause has expired.
pub(crate) async fn resume_channel_inbound(
    exec: &mut DbExec<'_>,
    id: Id,
    generation: i64,
    now: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE channel_connections SET status = 'active', last_error = NULL, \
         paused_until = NULL, updated_at = ",
    )
    .now_micros()
    .push(" WHERE ")
    .where_space()
    .push("id = ")
    .bind(id)
    .push(" AND token_generation = ")
    .bind(generation)
    .push(" AND status = 'paused' AND (paused_until IS NULL OR paused_until <= ")
    .bind(now)
    .push(")");
    Ok(exec.execute(q).await? > 0)
}

/// Writes one connection's status only while its token generation is current.
pub(crate) async fn update_channel_status(
    exec: &mut DbExec<'_>,
    id: Id,
    generation: i64,
    status: &str,
    last_error: Option<&str>,
    paused_until: Option<i64>,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET status = ")
        .bind(status)
        .push(", last_error = ")
        .bind(last_error)
        .push(", paused_until = ")
        .bind(paused_until)
        .push(", updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id)
        .push(" AND token_generation = ")
        .bind(generation);
    Ok(exec.execute(q).await? > 0)
}

/// Changes one connection's target without touching poll state.
pub(crate) async fn update_channel_target(
    exec: &mut DbExec<'_>,
    id: Id,
    target: Option<Id>,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET target_bot_id = ")
        .bind(target)
        .push(", updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

/// Changes one connection's sync mode without touching poll state.
pub(crate) async fn update_channel_sync_mode(
    exec: &mut DbExec<'_>,
    id: Id,
    mode: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET sync_mode = ")
        .bind(mode)
        .push(", updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

/// Records one inbound message's reply context without touching the cursor.
pub(crate) async fn record_channel_inbound(
    exec: &mut DbExec<'_>,
    id: Id,
    context_token: &str,
    last_inbound_at: i64,
    updated_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET last_context_token = ")
        .bind(context_token)
        .push(", last_inbound_at = ")
        .bind(last_inbound_at)
        .push(", updated_at = ")
        .bind(updated_at)
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

/// Reports whether one external message was already routed.
pub(crate) async fn channel_inbound_seen(
    exec: &mut DbExec<'_>,
    connection: Id,
    message_id: &str,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM channel_inbound_messages WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND message_id = ")
        .bind(message_id);
    Ok(exec.fetch_i64(q).await? > 0)
}

/// Claims one external message for delivery; false means it was already claimed.
pub(crate) async fn begin_channel_inbound(
    exec: &mut DbExec<'_>,
    connection: Id,
    message_id: &str,
    created_at: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.insert("channel_inbound_messages")
        .col("connection_id", connection)
        .col("message_id", message_id)
        .col("action", "inflight")
        .col("created_at", created_at)
        .finish()
        .on_conflict(&["connection_id", "message_id"])
        .push(" DO NOTHING");
    Ok(exec.execute(q).await? > 0)
}

/// Records that one external message was routed.
pub(crate) async fn mark_channel_inbound(
    exec: &mut DbExec<'_>,
    connection: Id,
    message_id: &str,
    action: &str,
    created_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("channel_inbound_messages")
        .col("connection_id", connection)
        .col("message_id", message_id)
        .col("action", action)
        .col("created_at", created_at)
        .finish()
        .on_conflict(&["connection_id", "message_id"])
        .push(" DO UPDATE SET action = EXCLUDED.action");
    exec.execute(q).await?;
    Ok(())
}

/// Forgets one routed-message receipt so a failed delivery retries.
pub(crate) async fn unmark_channel_inbound(
    exec: &mut DbExec<'_>,
    connection: Id,
    message_id: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_inbound_messages WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND message_id = ")
        .bind(message_id);
    exec.execute(q).await?;
    Ok(())
}

/// Removes the routed-message records of one connection.
pub(crate) async fn delete_channel_inbound(
    exec: &mut DbExec<'_>,
    connection: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_inbound_messages WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection);
    exec.execute(q).await?;
    Ok(())
}

/// Stores one connection and its sealed token in the caller's open transaction.
pub(crate) async fn save_channel_connection_with_secret(
    exec: &mut DbExec<'_>,
    row: &StoredChannelConnection,
    secret_name: &str,
    sealed: &[u8],
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("space_secrets")
        .col("name", secret_name)
        .col("ciphertext", sealed)
        .col("updated_at", Timestamp::now().as_microseconds())
        .finish()
        .on_conflict(&["name"])
        .push(
            " DO UPDATE SET \
             ciphertext = EXCLUDED.ciphertext, \
             updated_at = EXCLUDED.updated_at",
        );
    exec.execute(q).await?;
    save_channel_connection(exec, row).await
}

/// Removes one connection, its origins, markers, approval tags, and sealed
/// token together inside the caller's open transaction.
pub(crate) async fn delete_channel_connection_with_secret(
    exec: &mut DbExec<'_>,
    id: Id,
    secret_name: &str,
) -> Result<(), StoreError> {
    delete_channel_connection(exec, id).await?;
    let mut q = exec.sql();
    q.push("DELETE FROM space_secrets WHERE ")
        .where_space()
        .push("name = ")
        .bind(secret_name);
    exec.execute(q).await?;
    Ok(())
}

/// Disables one connection and removes its token and associated rows together
/// inside the caller's open transaction.
pub(crate) async fn disable_channel_connection_with_secret(
    exec: &mut DbExec<'_>,
    id: Id,
    secret_name: &str,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM space_secrets WHERE ")
        .where_space()
        .push("name = ")
        .bind(secret_name);
    exec.execute(q).await?;

    let mut q = exec.sql();
    q.push(
        "UPDATE channel_connections SET status = 'disabled', last_error = NULL, \
         paused_until = NULL, updated_at = ",
    )
    .now_micros()
    .push(" WHERE ")
    .where_space()
    .push("id = ")
    .bind(id);
    let updated = exec.execute(q).await?;

    delete_channel_connection_aux_rows(exec, id).await?;
    Ok(updated > 0)
}

/// Returns the persisted short tag of one Approval.
pub(crate) async fn channel_approval_tag(
    exec: &mut DbExec<'_>,
    connection: Id,
    approval: Id,
) -> Result<Option<String>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT tag FROM channel_approval_tags WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND approval_id = ")
        .bind(approval);
    exec.fetch_opt_str(q).await.map_err(StoreError::from)
}

/// Persists one Approval's final short tag; an existing row or colliding tag wins.
pub(crate) async fn record_channel_approval_tag(
    exec: &mut DbExec<'_>,
    connection: Id,
    approval: Id,
    tag: &str,
    created_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("channel_approval_tags")
        .col("connection_id", connection)
        .col("approval_id", approval)
        .col("tag", tag)
        .col("created_at", created_at)
        .finish()
        .on_conflict_do_nothing();
    exec.execute(q).await?;
    Ok(())
}

/// Resolves one persisted short tag to its Approval.
pub(crate) async fn channel_approval_for_tag(
    exec: &mut DbExec<'_>,
    connection: Id,
    tag: &str,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT approval_id FROM channel_approval_tags WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND tag = ")
        .bind(tag);
    let approval = exec.fetch_opt_str(q).await?;
    parse_id(approval)
}

/// Returns the connection that started one Run, when a channel did.
pub(crate) async fn channel_run_origin(
    exec: &mut DbExec<'_>,
    run: Id,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT connection_id FROM channel_run_origins WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    let text = exec.fetch_opt_str(q).await?;
    parse_id(text)
}

/// Records the connection that started one Run, idempotently.
pub(crate) async fn record_channel_run_origin(
    exec: &mut DbExec<'_>,
    run: Id,
    connection: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("channel_run_origins")
        .col("run_id", run)
        .col("connection_id", connection)
        .col("created_at", Timestamp::now().as_microseconds())
        .finish()
        .on_conflict(&["run_id"])
        .push(" DO NOTHING");
    exec.execute(q).await?;
    Ok(())
}

/// Removes every Run origin of one connection.
pub(crate) async fn delete_channel_run_origins(
    exec: &mut DbExec<'_>,
    connection: Id,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_run_origins WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection);
    exec.execute(q).await.map_err(StoreError::from)
}

/// Disables every connection of one User and returns their identifiers.
pub(crate) async fn disable_channel_connections_for_user(
    exec: &mut DbExec<'_>,
    user: Id,
) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET status = 'disabled', updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user)
        .push(" AND status <> 'disabled' RETURNING id");
    let rows = exec.fetch_all(q).await?;
    rows.iter()
        .map(|row| required_id(row.get_str("id")?))
        .collect()
}
