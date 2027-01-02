//! Unified SQLite + PostgreSQL storage for external chat channel connections,
//! poller leases, inbound message deduplication, Run origins, Approval short
//! tags, and atomic `space_secrets` coordination.

use neha::id::Id;
use neha::time::Timestamp;
use neha_record::store::InboundClaim;

use super::sql_error::SqlError as StoreError;
use super::{StoredChannelConnection, StoredChannelDeliveredCard, StoredChannelMissedNotice};
use crate::db::{DbExec, DbRow};

/// The portable column list of `channel_connections`.
pub const CONNECTION_COLUMNS: &str = "id, user_id, channel_kind, target_bot_id, \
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
pub fn channel_connection_from_row(row: &DbRow) -> Result<StoredChannelConnection, StoreError> {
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
        "channel_delivered_cards",
        "channel_missed_notices",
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

/// Removes every other connection of the same `(Space, User, kind)` key.
///
/// The unique key permits one connection per `(space_id, user_id,
/// channel_kind)`; a re-scan reuses the row's identifier, but a row written by
/// an older build (or left by a lifecycle end before it deleted rows) may
/// carry a stale one. The auxiliary rows and the sealed token go with it, so
/// the upsert that follows can never collide with a half-removed connection.
async fn clear_other_connections_for_key(
    exec: &mut DbExec<'_>,
    row: &StoredChannelConnection,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("SELECT id, channel_kind FROM channel_connections WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(row.user_id)
        .push(" AND channel_kind = ")
        .bind(row.channel_kind.as_str())
        .push(" AND id <> ")
        .bind(row.id);
    let rows = exec.fetch_all(q).await?;
    for other in rows {
        let id = required_id(other.get_str("id")?)?;
        let kind = other.get_str("channel_kind")?;
        delete_channel_connection_with_secret(
            exec,
            id,
            &neha_record::channel::secret_name_for(&kind, id),
        )
        .await?;
    }
    Ok(())
}

/// Returns every external channel connection of this Space.
pub async fn channel_connections(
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
pub async fn channel_connection(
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
pub async fn save_channel_connection(
    exec: &mut DbExec<'_>,
    row: &StoredChannelConnection,
) -> Result<(), StoreError> {
    // A reconnect must always succeed. The unique key allows one row per
    // `(Space, User, kind)`, so any other row holding that key is retired
    // before its replacement is written.
    clear_other_connections_for_key(exec, row).await?;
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
pub async fn delete_channel_connection(exec: &mut DbExec<'_>, id: Id) -> Result<(), StoreError> {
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
pub async fn claim_channel_connection(
    exec: &mut DbExec<'_>,
    id: Id,
    generation: i64,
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
            .push(" AND token_generation = ")
            .bind(generation)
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
            .push(" AND token_generation = ")
            .bind(generation)
            .push(" AND status = 'active'");
    }
    Ok(exec.execute(q).await? > 0)
}

/// Writes one connection's poll cursor only while its token generation and
/// poller lease owner are current.
pub async fn update_channel_cursor(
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

/// Releases one connection's poller lease while this Pod and token generation
/// still own it.
///
/// A draining Pod calls this so the next elected Pod claims the connection at
/// once instead of waiting for the lease to lapse.
pub async fn release_channel_poll(
    exec: &mut DbExec<'_>,
    id: Id,
    pod_id: &str,
    generation: i64,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push(
        "UPDATE channel_connections SET poller_pod_id = NULL, \
         poller_lease_until = NULL, updated_at = ",
    )
    .now_micros()
    .push(" WHERE ")
    .where_space()
    .push("id = ")
    .bind(id)
    .push(" AND poller_pod_id = ")
    .bind(pod_id)
    .push(" AND token_generation = ")
    .bind(generation);
    Ok(exec.execute(q).await? > 0)
}

/// Resumes one connection only when its pause has expired.
pub async fn resume_channel_inbound(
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

/// Writes one connection's status only while its token generation is current
/// and the transition from its existing status is permitted.
pub async fn update_channel_status(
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
    match status {
        "paused" => {
            q.push(" AND status IN ('active', 'paused')");
        }
        "reauth_required" => {
            q.push(" AND status != 'disabled'");
        }
        "active" => {
            q.push(" AND status = 'paused'");
        }
        _ => {}
    }
    Ok(exec.execute(q).await? > 0)
}

/// Writes or clears `last_error` for an active connection of `generation`
/// while `pod_id` still owns its poller lease, without altering its status or
/// poller lease.
pub async fn update_channel_last_error(
    exec: &mut DbExec<'_>,
    id: Id,
    generation: i64,
    pod_id: &str,
    last_error: Option<&str>,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET last_error = ")
        .bind(last_error)
        .push(", updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id)
        .push(" AND token_generation = ")
        .bind(generation)
        .push(" AND poller_pod_id = ")
        .bind(pod_id)
        .push(" AND status = 'active'");
    Ok(exec.execute(q).await? > 0)
}

/// Changes one connection's target and/or sync mode without touching poll
/// state.
pub async fn update_channel_settings(
    exec: &mut DbExec<'_>,
    id: Id,
    target: Option<Option<Id>>,
    sync_mode: Option<&str>,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE channel_connections SET ");
    if let Some(target) = target {
        q.push("target_bot_id = ").bind(target).push(", ");
    }
    if let Some(mode) = sync_mode {
        q.push("sync_mode = ").bind(mode).push(", ");
    }
    q.push("updated_at = ")
        .now_micros()
        .push(" WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    Ok(exec.execute(q).await? > 0)
}

/// Records one inbound message's reply context without touching the cursor.
pub async fn record_channel_inbound(
    exec: &mut DbExec<'_>,
    id: Id,
    context_token: &str,
    last_inbound_at: i64,
    updated_at: i64,
) -> Result<bool, StoreError> {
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
    Ok(exec.execute(q).await? > 0)
}

/// Reports whether one external message was already routed.
pub async fn channel_inbound_seen(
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

/// How long an `inflight` inbound claim may stay unsettled before another
/// poller may take it over.
///
/// A poller records the receipt before delivering and finalizes it afterwards.
/// A process that dies between the two leaves the row `inflight`; the stale
/// window lets a later poller deliver the message at least once instead of
/// losing it forever. Finalized (`routed`/`dropped`) receipts stay for the
/// retention TTL so redelivery stays idempotent, then retention prunes them.
pub const CHANNEL_INBOUND_STALE_US: i64 = 3 * 60 * 1_000_000;

/// Claims one external message for delivery.
///
/// A claim left `inflight` for at least [`CHANNEL_INBOUND_STALE_US`] before
/// `created_at` is stale and is taken over, refreshing `created_at` to the new
/// claim time. An unexpired `inflight` claim answers
/// [`InboundClaim::InflightPending`], while a `routed` or `dropped` receipt is
/// never replaced and answers [`InboundClaim::Finalized`].
pub async fn begin_channel_inbound(
    exec: &mut DbExec<'_>,
    connection: Id,
    message_id: &str,
    created_at: i64,
) -> Result<InboundClaim, StoreError> {
    let stale_cutoff = created_at.saturating_sub(CHANNEL_INBOUND_STALE_US);
    let mut q = exec.sql();
    q.insert("channel_inbound_messages")
        .col("connection_id", connection)
        .col("message_id", message_id)
        .col("action", "inflight")
        .col("created_at", created_at)
        .finish()
        .on_conflict(&["connection_id", "message_id"])
        .push(
            " DO UPDATE SET created_at = EXCLUDED.created_at \
             WHERE channel_inbound_messages.action = 'inflight' \
             AND channel_inbound_messages.created_at <= ",
        )
        .bind(stale_cutoff);
    if exec.execute(q).await? > 0 {
        return Ok(InboundClaim::Claimed);
    }
    // The upsert changed nothing: the receipt already existed during the upsert
    // and is either a live `inflight` claim, finalized, or deleted by a
    // concurrent `unmark_channel_inbound` rollback under `READ COMMITTED`.
    // Only an observed non-`inflight` receipt is finalized; a missing row must
    // be retried instead of treated as already delivered.
    let mut q = exec.sql();
    q.push("SELECT action FROM channel_inbound_messages WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND message_id = ")
        .bind(message_id);
    let action = exec.fetch_opt_str(q).await.map_err(StoreError::from)?;
    Ok(classify_unclaimed_inbound(action.as_deref()))
}

/// Maps the follow-up `SELECT action` after a zero-row inbound claim upsert.
///
/// A missing row means the competing `inflight` claim was rolled back between
/// statements, so the message was not delivered and must be retried rather
/// than skipped.
fn classify_unclaimed_inbound(action: Option<&str>) -> InboundClaim {
    match action {
        None | Some("inflight") => InboundClaim::InflightPending,
        Some(_) => InboundClaim::Finalized,
    }
}

/// Records that one external message was routed.
pub async fn mark_channel_inbound(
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
pub async fn unmark_channel_inbound(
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
pub async fn delete_channel_inbound(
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
///
/// Mutates `channel_connections` before `space_secrets` to match the lock order
/// of [`delete_channel_connection_with_secret`].
pub async fn save_channel_connection_with_secret(
    exec: &mut DbExec<'_>,
    row: &StoredChannelConnection,
    secret_name: &str,
    sealed: &[u8],
) -> Result<(), StoreError> {
    save_channel_connection(exec, row).await?;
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
    Ok(())
}

/// Removes one connection, its origins, markers, approval tags, and sealed
/// token together inside the caller's open transaction.
pub async fn delete_channel_connection_with_secret(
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

/// Returns the persisted short tag of one Approval.
pub async fn channel_approval_tag(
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
pub async fn record_channel_approval_tag(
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
pub async fn channel_approval_for_tag(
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
pub async fn channel_run_origin(exec: &mut DbExec<'_>, run: Id) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT connection_id FROM channel_run_origins WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    let text = exec.fetch_opt_str(q).await?;
    parse_id(text)
}

/// Records the connection that started one Run, idempotently.
pub async fn record_channel_run_origin(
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
pub async fn delete_channel_run_origins(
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

/// Removes the Run origin of one terminal Run.
pub async fn delete_channel_run_origin(exec: &mut DbExec<'_>, run: Id) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_run_origins WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    exec.execute(q).await?;
    Ok(())
}

/// Removes every connection of one User with its token and auxiliary rows,
/// returning the identifiers it removed.
pub async fn delete_channel_connections_for_user(
    exec: &mut DbExec<'_>,
    user: Id,
) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT id, channel_kind FROM channel_connections WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user);
    let rows = exec.fetch_all(q).await?;
    let mut removed = Vec::with_capacity(rows.len());
    for row in rows {
        let id = required_id(row.get_str("id")?)?;
        let kind = row.get_str("channel_kind")?;
        delete_channel_connection_with_secret(
            exec,
            id,
            &neha_record::channel::secret_name_for(&kind, id),
        )
        .await?;
        removed.push(id);
    }
    Ok(removed)
}

/// Maximum delivered-card rows retained per connection in `channel_delivered_cards`.
const MAX_DELIVERED_CARDS_PER_CONNECTION: usize = 200;

fn delivered_card_from_row(row: &DbRow) -> Result<StoredChannelDeliveredCard, StoreError> {
    Ok(StoredChannelDeliveredCard {
        connection_id: required_id(row.get_str("connection_id")?)?,
        card_kind: row.get_str("card_kind")?,
        card_id: required_id(row.get_str("card_id")?)?,
        chat_id: required_id(row.get_str("chat_id")?)?,
        external_message_id: row.get_opt_str("external_message_id")?,
        created_at: row.get_i64("created_at")?,
    })
}

fn missed_notice_from_row(row: &DbRow) -> Result<StoredChannelMissedNotice, StoreError> {
    Ok(StoredChannelMissedNotice {
        id: required_id(row.get_str("id")?)?,
        connection_id: required_id(row.get_str("connection_id")?)?,
        kind: row.get_str("kind")?,
        summary: row.get_str("summary")?,
        created_at: row.get_i64("created_at")?,
    })
}

/// Upserts delivered waiting cards and prunes each touched connection to a
/// bounded cap of `MAX_DELIVERED_CARDS_PER_CONNECTION` newest rows.
pub async fn save_channel_delivered_cards(
    exec: &mut DbExec<'_>,
    cards: &[StoredChannelDeliveredCard],
) -> Result<(), StoreError> {
    if cards.is_empty() {
        return Ok(());
    }
    let mut connections = Vec::new();
    for card in cards {
        if !connections.contains(&card.connection_id) {
            connections.push(card.connection_id);
        }
        let mut q = exec.sql();
        q.insert("channel_delivered_cards")
            .col("connection_id", card.connection_id)
            .col("card_kind", card.card_kind.as_str())
            .col("card_id", card.card_id)
            .col("chat_id", card.chat_id)
            .col("external_message_id", card.external_message_id.as_deref())
            .col("created_at", card.created_at)
            .finish()
            .on_conflict(&["connection_id", "card_kind", "card_id"])
            .push(
                " DO UPDATE SET \
                 chat_id = EXCLUDED.chat_id, \
                 external_message_id = COALESCE(EXCLUDED.external_message_id, channel_delivered_cards.external_message_id), \
                 created_at = EXCLUDED.created_at",
            );
        exec.execute(q).await?;
    }
    for connection in connections {
        let mut list = exec.sql();
        list.push("SELECT card_kind, card_id FROM channel_delivered_cards WHERE ")
            .where_space()
            .push("connection_id = ")
            .bind(connection)
            .push(" ORDER BY created_at DESC, card_id DESC");
        let rows = exec.fetch_all(list).await?;
        for stale in rows.into_iter().skip(MAX_DELIVERED_CARDS_PER_CONNECTION) {
            let kind = stale.get_str("card_kind")?;
            let id = required_id(stale.get_str("card_id")?)?;
            delete_channel_delivered_card_for_connection(exec, connection, &kind, id).await?;
        }
    }
    Ok(())
}

/// Lists persisted delivered waiting cards for one connection, newest first.
pub async fn channel_delivered_cards_for_connection(
    exec: &mut DbExec<'_>,
    connection: Id,
) -> Result<Vec<StoredChannelDeliveredCard>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT connection_id, card_kind, card_id, chat_id, external_message_id, created_at \
         FROM channel_delivered_cards WHERE ",
    )
    .where_space()
    .push("connection_id = ")
    .bind(connection)
    .push(" ORDER BY created_at DESC, card_id DESC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(delivered_card_from_row).collect()
}

/// Lists persisted delivered waiting cards across connections for one `(card_kind, card_id)`.
pub async fn channel_delivered_cards_for_card(
    exec: &mut DbExec<'_>,
    card_kind: &str,
    card_id: Id,
) -> Result<Vec<StoredChannelDeliveredCard>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT connection_id, card_kind, card_id, chat_id, external_message_id, created_at \
         FROM channel_delivered_cards WHERE ",
    )
    .where_space()
    .push("card_kind = ")
    .bind(card_kind)
    .push(" AND card_id = ")
    .bind(card_id)
    .push(" ORDER BY created_at DESC, connection_id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(delivered_card_from_row).collect()
}

/// Deletes every persisted delivered-card row matching `(card_kind, card_id)`.
pub async fn delete_channel_delivered_card(
    exec: &mut DbExec<'_>,
    card_kind: &str,
    card_id: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_delivered_cards WHERE ")
        .where_space()
        .push("card_kind = ")
        .bind(card_kind)
        .push(" AND card_id = ")
        .bind(card_id);
    exec.execute(q).await?;
    Ok(())
}

/// Deletes one persisted delivered-card row for one connection.
pub async fn delete_channel_delivered_card_for_connection(
    exec: &mut DbExec<'_>,
    connection: Id,
    card_kind: &str,
    card_id: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_delivered_cards WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(connection)
        .push(" AND card_kind = ")
        .bind(card_kind)
        .push(" AND card_id = ")
        .bind(card_id);
    exec.execute(q).await?;
    Ok(())
}

/// Appends one missed WeChat notice and trims oldest rows beyond
/// `max_per_connection` inside the caller's transaction.
pub async fn append_channel_missed_notice(
    exec: &mut DbExec<'_>,
    notice: &StoredChannelMissedNotice,
    max_per_connection: usize,
) -> Result<(), StoreError> {
    if max_per_connection == 0 {
        return Ok(());
    }
    let mut q = exec.sql();
    q.insert("channel_missed_notices")
        .col("id", notice.id)
        .col("connection_id", notice.connection_id)
        .col("kind", notice.kind.as_str())
        .col("summary", notice.summary.as_str())
        .col("created_at", notice.created_at)
        .finish()
        .on_conflict(&["connection_id", "id"])
        .push(
            " DO UPDATE SET \
             kind = EXCLUDED.kind, \
             summary = EXCLUDED.summary, \
             created_at = EXCLUDED.created_at",
        );
    exec.execute(q).await?;

    let mut list = exec.sql();
    list.push("SELECT id FROM channel_missed_notices WHERE ")
        .where_space()
        .push("connection_id = ")
        .bind(notice.connection_id)
        .push(" ORDER BY created_at DESC, id DESC");
    let rows = exec.fetch_all(list).await?;
    for stale in rows.into_iter().skip(max_per_connection) {
        let stale_id = required_id(stale.get_str("id")?)?;
        let mut del = exec.sql();
        del.push("DELETE FROM channel_missed_notices WHERE ")
            .where_space()
            .push("connection_id = ")
            .bind(notice.connection_id)
            .push(" AND id = ")
            .bind(stale_id);
        exec.execute(del).await?;
    }
    Ok(())
}

/// Reads all missed notices for one connection (oldest first) without removing
/// them, so a failed digest send can retry on the next inbound message.
pub async fn channel_missed_notices(
    exec: &mut DbExec<'_>,
    connection: Id,
) -> Result<Vec<StoredChannelMissedNotice>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT id, connection_id, kind, summary, created_at \
         FROM channel_missed_notices WHERE ",
    )
    .where_space()
    .push("connection_id = ")
    .bind(connection)
    .push(" ORDER BY created_at ASC, id ASC");
    let rows = exec.fetch_all(q).await?;
    let notices: Vec<StoredChannelMissedNotice> = rows
        .iter()
        .map(missed_notice_from_row)
        .collect::<Result<_, _>>()?;
    Ok(notices)
}

/// Removes the named missed notices of one connection after a successful
/// digest send, leaving notices appended concurrently untouched.
pub async fn delete_channel_missed_notices(
    exec: &mut DbExec<'_>,
    connection: Id,
    ids: &[Id],
) -> Result<(), StoreError> {
    for id in ids {
        let mut del = exec.sql();
        del.push("DELETE FROM channel_missed_notices WHERE ")
            .where_space()
            .push("connection_id = ")
            .bind(connection)
            .push(" AND id = ")
            .bind(*id);
        exec.execute(del).await?;
    }
    Ok(())
}

/// Deletes external-channel inbound receipts older than the TTL cutoff.
pub async fn prune_expired_channel_inbound(
    exec: &mut DbExec<'_>,
    cutoff_us: i64,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM channel_inbound_messages WHERE ")
        .where_space()
        .push("created_at < ")
        .bind(cutoff_us);
    exec.execute(q).await.map_err(StoreError::from)
}

/// Reads one User's persisted UI locale (`en-US` / `zh-CN`), if present.
pub async fn user_locale(exec: &mut DbExec<'_>, user: Id) -> Result<Option<String>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT locale FROM user_locales WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user);
    let row = exec.fetch_optional(q).await?;
    Ok(row.map(|r| r.get_str("locale")).transpose()?)
}

/// Upserts one User's persisted UI locale (`en-US` / `zh-CN`).
pub async fn set_user_locale(
    exec: &mut DbExec<'_>,
    user: Id,
    locale: &str,
    updated_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("user_locales")
        .col("user_id", user)
        .col("locale", locale)
        .col("updated_at", updated_at)
        .finish()
        .on_conflict(&["user_id"])
        .push(" DO UPDATE SET locale = EXCLUDED.locale, updated_at = EXCLUDED.updated_at");
    exec.execute(q).await?;
    Ok(())
}

/// Removes one User's persisted UI locale.
pub async fn delete_user_locale(exec: &mut DbExec<'_>, user: Id) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM user_locales WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user);
    exec.execute(q).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use neha_record::store::InboundClaim;

    use super::classify_unclaimed_inbound;

    #[test]
    fn a_missing_inbound_receipt_after_conflict_is_pending_not_finalized() {
        assert_eq!(
            classify_unclaimed_inbound(None),
            InboundClaim::InflightPending
        );
        assert_eq!(
            classify_unclaimed_inbound(Some("inflight")),
            InboundClaim::InflightPending
        );
        assert_eq!(
            classify_unclaimed_inbound(Some("routed")),
            InboundClaim::Finalized
        );
        assert_eq!(
            classify_unclaimed_inbound(Some("dropped")),
            InboundClaim::Finalized
        );
    }
}
