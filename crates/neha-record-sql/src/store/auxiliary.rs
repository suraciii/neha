//! Unified SQLite + PostgreSQL auxiliary store operations.
//!
//! Keeps every cursor, secret, master key, Push subscription, command, Vault,
//! continuation, reasoning, Run metadata, reader version, and restored
//! credential cleanup query in one authoritative backend-neutral module.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{Author, BotAccess, PageAccess};
use neha::seq::Seq;
use neha::surface::LibraryPinKind;
use neha::time::Timestamp;

use crate::db::{DbExec, DbRow, DbVal, Dialect, Sql, batch_chunks};

use super::sql_error::SqlError as StoreError;
use super::{
    CommandRecord, ContinuationWrite, DigestWatermark, MAX_REASONING_BYTES,
    MAX_REASONING_PREVIEW_CHARS, P2pPeer, P2pPeerKind, ReasoningRow, ReasoningSummary,
    RunMetadataWrite, StoredPushSubscription, StoredReasoning, StoredRunMetadata, StoredVaultValue,
    thinking_level_from_text, thinking_level_to_text,
};
use neha_record::store::ReadWatermark;

const _: () = assert!(MAX_REASONING_BYTES <= i32::MAX as usize);
const _: () = assert!(MAX_REASONING_PREVIEW_CHARS * 4 <= i32::MAX as usize);

const MAX_REASONING_BYTES_I32: i32 = MAX_REASONING_BYTES as i32;
const MAX_REASONING_PREVIEW_CHARS_I32: i32 = MAX_REASONING_PREVIEW_CHARS as i32;
const MAX_REASONING_PREVIEW_BYTES_I32: i32 = (MAX_REASONING_PREVIEW_CHARS * 4) as i32;

/// Live credential tables cleared whenever a Space is restored offline.
const LIVE_CREDENTIAL_TABLES: [(&str, &str); 3] = [
    ("computer_tokens", "DELETE FROM computer_tokens"),
    ("computer_codes", "DELETE FROM computer_codes"),
    ("computer_tickets", "DELETE FROM computer_tickets"),
];

/// Retired pre-v39 credential tables still cleared when present on an older
/// or `--expand`-phase database.
const RETIRED_CREDENTIAL_TABLES: [(&str, &str); 5] = [
    ("sessions", "DELETE FROM sessions"),
    ("device_logins", "DELETE FROM device_logins"),
    ("invitations", "DELETE FROM invitations"),
    ("invitation_notices", "DELETE FROM invitation_notices"),
    ("tokens", "DELETE FROM tokens"),
];

/// Paired P2P peer rows cleared whenever a Space is restored offline: every
/// pre-restore direct-access grant must stop authorizing after the restore.
const RESTORED_PAIRING_TABLES: [(&str, &str); 1] = [("p2p_peers", "DELETE FROM p2p_peers")];

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn step_to_i32(step: u32) -> Result<i32, StoreError> {
    i32::try_from(step).map_err(|_| corrupt("reasoning step exceeds database range"))
}

/// Returns the subset of `names` that currently exist as tables in the active
/// schema.
async fn existing_tables(
    exec: &mut DbExec<'_>,
    names: &[&str],
) -> Result<HashSet<String>, StoreError> {
    if names.is_empty() {
        return Ok(HashSet::new());
    }
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT c.relname::text \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname ",
        )
        .in_strings(names)
        .push(
            " AND c.relkind IN ('r', 'p', 'v', 'f') \
              AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                   OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                   OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
        );
    } else {
        q.push("SELECT name FROM sqlite_master WHERE type = 'table' AND name ")
            .in_strings(names);
    }
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| row.col_str(0).map_err(StoreError::from))
        .collect()
}

// ---------------------------------------------------------------------------
// Cursor (`last_seq`)
// ---------------------------------------------------------------------------

/// Reads the Space's committed event cursor (`meta.last_seq` on SQLite,
/// `space_cursors.last_seq` on PostgreSQL).
pub async fn read_last_seq(exec: &mut DbExec<'_>) -> Result<Seq, StoreError> {
    if exec.dialect().is_postgres() {
        let mut q = exec.sql();
        q.push("SELECT last_seq FROM space_cursors")
            .where_space_only();
        let last = exec.fetch_i64(q).await?;
        Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))
    } else {
        let mut q = exec.sql();
        q.push("SELECT value FROM meta WHERE key = 'last_seq'");
        let text = exec.fetch_str(q).await?;
        text.parse::<i64>()
            .ok()
            .and_then(Seq::from_i64)
            .ok_or_else(|| corrupt("last_seq is not a cursor"))
    }
}

/// Reads and locks the Space's committed event cursor inside an active write
/// transaction (`FOR UPDATE` on PostgreSQL; SQLite serializes via `BEGIN IMMEDIATE`).
pub async fn read_last_seq_for_update(exec: &mut DbExec<'_>) -> Result<Seq, StoreError> {
    if exec.dialect().is_postgres() {
        let mut q = exec.sql();
        q.push("SELECT last_seq FROM space_cursors")
            .where_space_only()
            .for_update();
        let last = exec.fetch_i64(q).await?;
        Seq::from_i64(last).ok_or_else(|| corrupt("last_seq is not a cursor"))
    } else {
        read_last_seq(exec).await
    }
}

/// Updates the Space's event cursor inside an active write transaction.
pub async fn write_last_seq(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("UPDATE space_cursors SET last_seq = ")
            .bind(seq.as_i64())
            .where_space_only();
    } else {
        q.push("UPDATE meta SET value = ")
            .bind(seq.as_i64().to_string())
            .push(" WHERE key = 'last_seq'");
    }
    exec.execute(q).await?;
    Ok(())
}

/// Reads the Space's pruned event floor (`meta.floor_seq`), defaulting to
/// `Seq::ZERO` when no pruning has occurred. Fails closed if corrupt.
pub async fn read_floor_seq(exec: &mut DbExec<'_>) -> Result<Seq, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = 'floor_seq'");
    let Some(text) = exec.fetch_opt_str(q).await? else {
        return Ok(Seq::ZERO);
    };
    parse_meta_seq(&text, "floor_seq")
}

/// Persists `meta.floor_seq` inside an active write transaction.
pub async fn write_floor_seq(exec: &mut DbExec<'_>, floor_seq: Seq) -> Result<(), StoreError> {
    let seq_text = floor_seq.as_i64().to_string();
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'floor_seq', ")
        .bind(seq_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Maximum sequence window scanned read-only per `floor_seq` advancement step
/// (matching `RETENTION_DELETE_BATCH_SIZE`) so neither read scans nor write
/// transactions hold locks over unbounded ranges.
pub const PRUNE_FLOOR_STEP: i64 = 5_000;

/// Read-only plan for advancing `meta.floor_seq` during bounded `events`
/// retention.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PruneFloorPlan {
    pub current_floor: Seq,
    pub target_floor: Seq,
    pub cutoff_at: i64,
}

/// Computes the candidate upper `floor_seq` for bounded `events` retention
/// using O(log N) read-only index seeks (no exclusive write lock).
///
/// Retains the wider of `retention_days` and `min_keep_events` events behind
/// `last_seq`, never advances past `last_seq`, and never lowers an existing
/// `floor_seq`. Callers must validate each bounded step with
/// [`scan_prune_floor_step`] before committing via [`commit_event_prune_floor`].
pub async fn plan_event_prune_floor(
    exec: &mut DbExec<'_>,
    retention_days: u32,
    min_keep_events: i64,
    now: Timestamp,
) -> Result<PruneFloorPlan, StoreError> {
    let last_seq = read_last_seq(exec).await?;
    let current_floor = read_floor_seq(exec).await?;
    let retention_us = i64::from(retention_days).saturating_mul(86_400_000_000);
    let cutoff_at = now.as_microseconds().saturating_sub(retention_us);
    let noop = PruneFloorPlan {
        current_floor,
        target_floor: current_floor,
        cutoff_at,
    };
    if retention_days == 0 {
        return Ok(noop);
    }
    let floor_by_count = last_seq.as_i64().saturating_sub(min_keep_events.max(0));
    let upper_bound = floor_by_count.min(last_seq.as_i64());
    if upper_bound <= current_floor.as_i64() {
        return Ok(noop);
    }

    // Two O(log N) seeks on `events_at` (`events(at)` / `events(space_id, at)`):
    // 1. Find the latest event timestamp strictly older than `cutoff_at`.
    let mut old_at_q = exec.sql();
    old_at_q
        .push("SELECT at FROM events WHERE ")
        .where_space()
        .push("at < ")
        .bind(cutoff_at)
        .push(" ORDER BY at DESC LIMIT 1");
    let Some(max_old_at) = exec.fetch_opt_i64(old_at_q).await? else {
        return Ok(noop);
    };
    // 2. Find the highest `seq` sharing that timestamp (handles multi-event batches).
    let mut old_seq_q = exec.sql();
    old_seq_q
        .push("SELECT MAX(seq) AS max_seq FROM events WHERE ")
        .where_space()
        .push("at = ")
        .bind(max_old_at);
    let Some(floor_by_age) = exec.fetch_one(old_seq_q).await?.get_opt_i64("max_seq")? else {
        return Ok(noop);
    };
    let candidate = upper_bound.min(floor_by_age);
    if candidate <= current_floor.as_i64() {
        return Ok(noop);
    }
    let target_floor = Seq::from_i64(candidate).ok_or_else(|| corrupt("computed floor_seq"))?;
    Ok(PruneFloorPlan {
        current_floor,
        target_floor,
        cutoff_at,
    })
}

/// Scans one bounded read-only window `(current_floor, step_upper]` along the
/// primary key `(space_id, seq)` to guard against non-monotonic `events.at`
/// (clock skew or explicit timestamps).
///
/// Returns `(safe_floor, hit_barrier)`: if any event in the window has
/// `at >= cutoff_at`, `safe_floor` stops strictly before the earliest such
/// `seq` (`first_recent_seq - 1`) and `hit_barrier = true`.
pub async fn scan_prune_floor_step(
    exec: &mut DbExec<'_>,
    current_floor: Seq,
    step_upper: Seq,
    cutoff_at: i64,
) -> Result<(Seq, bool), StoreError> {
    if step_upper <= current_floor {
        return Ok((current_floor, false));
    }
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("SELECT seq FROM events WHERE ")
            .where_space()
            .push("seq > ")
            .bind(current_floor.as_i64())
            .push(" AND seq <= ")
            .bind(step_upper.as_i64())
            .push(" AND at >= ")
            .bind(cutoff_at)
            .push(" ORDER BY seq ASC LIMIT 1");
    } else {
        // Force SQLite to walk the `(seq)` PK range over the bounded window
        // instead of scanning `events_at` when `at >= cutoff_at` looks selective.
        q.push("SELECT seq FROM events NOT INDEXED WHERE seq > ")
            .bind(current_floor.as_i64())
            .push(" AND seq <= ")
            .bind(step_upper.as_i64())
            .push(" AND at >= ")
            .bind(cutoff_at)
            .push(" ORDER BY seq ASC LIMIT 1");
    }
    if let Some(first_recent_seq) = exec.fetch_opt_i64(q).await? {
        let clamped = first_recent_seq
            .saturating_sub(1)
            .max(current_floor.as_i64());
        let safe_floor = Seq::from_i64(clamped).ok_or_else(|| corrupt("computed floor_seq"))?;
        Ok((safe_floor, true))
    } else {
        Ok((step_upper, false))
    }
}

/// Persists a validated `meta.floor_seq` advance inside a short O(1) write
/// transaction, re-checking `last_seq` and existing `floor_seq` under lock so
/// `floor_seq` never regresses or overtakes the live cursor.
pub async fn commit_event_prune_floor(
    exec: &mut DbExec<'_>,
    candidate: Seq,
) -> Result<Seq, StoreError> {
    let last_seq = read_last_seq_for_update(exec).await?;
    let existing = read_floor_seq(exec).await?;
    let bounded = candidate.as_i64().min(last_seq.as_i64());
    if bounded <= existing.as_i64() {
        return Ok(existing);
    }
    let next_floor = Seq::from_i64(bounded).ok_or_else(|| corrupt("computed floor_seq"))?;
    write_floor_seq(exec, next_floor).await?;
    Ok(next_floor)
}

/// Reads an interrupted projection rebuild checkpoint (`meta.rebuild_cursor`).
pub async fn read_rebuild_cursor(exec: &mut DbExec<'_>) -> Result<Option<Seq>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = 'rebuild_cursor'");
    let Some(text) = exec.fetch_opt_str(q).await? else {
        return Ok(None);
    };
    parse_meta_seq(&text, "rebuild_cursor").map(Some)
}

/// Persists the resumable projection rebuild progress checkpoint inside an
/// active write transaction.
pub async fn write_rebuild_cursor(exec: &mut DbExec<'_>, seq: Seq) -> Result<(), StoreError> {
    let seq_text = seq.as_i64().to_string();
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .push("'rebuild_cursor', ")
        .bind(seq_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Removes the resumable projection rebuild checkpoint inside an active write
/// transaction.
pub async fn clear_rebuild_cursor(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM meta WHERE ")
        .where_space()
        .push("key = 'rebuild_cursor'");
    exec.execute(q).await?;
    Ok(())
}

/// Returns the `meta` key holding one named outbound follower's cursor.
fn follower_cursor_key(name: &str) -> String {
    format!("follower_cursor:{name}")
}

/// Reads one named outbound follower's persisted cursor (`meta` key
/// `follower_cursor:<name>`), or `None` when it has never persisted one.
pub async fn read_follower_cursor(
    exec: &mut DbExec<'_>,
    name: &str,
) -> Result<Option<Seq>, StoreError> {
    let key = follower_cursor_key(name);
    let mut q = exec.sql();
    q.push("SELECT value FROM meta WHERE ")
        .where_space()
        .push("key = ")
        .bind(key.as_str());
    let Some(text) = exec.fetch_opt_str(q).await? else {
        return Ok(None);
    };
    parse_meta_seq(&text, &key).map(Some)
}

/// Persists one named outbound follower's cursor inside an active write
/// transaction. The stored cursor is forward-only: a stale writer can never
/// rewind it and make the next restart replay already consumed events.
pub async fn write_follower_cursor(
    exec: &mut DbExec<'_>,
    name: &str,
    seq: Seq,
) -> Result<(), StoreError> {
    if let Some(existing) = read_follower_cursor(exec, name).await?
        && existing >= seq
    {
        return Ok(());
    }
    let key = follower_cursor_key(name);
    let seq_text = seq.as_i64().to_string();
    let mut q = exec.sql();
    q.push("INSERT INTO meta (")
        .push_space_col()
        .push("key, value) VALUES (")
        .bind_space_col()
        .bind(key.as_str())
        .push(", ")
        .bind(seq_text.as_str())
        .push(")")
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value WHERE ");
    // Tier A runs without the append write lock on PostgreSQL, so a concurrent
    // writer may advance the cursor between the read above and this upsert.
    // The numeric guard keeps the persisted cursor forward-only even then.
    if exec.dialect().is_postgres() {
        q.push("CAST(meta.value AS BIGINT) < ");
    } else {
        q.push("CAST(meta.value AS INTEGER) < ");
    }
    q.bind(seq.as_i64());
    exec.execute(q).await?;
    Ok(())
}

fn parse_meta_seq(text: &str, key: &str) -> Result<Seq, StoreError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(corrupt(format!("{key} is not a valid cursor")));
    }
    text.parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| corrupt(format!("{key} is not a valid cursor")))
}

// ---------------------------------------------------------------------------
// Auxiliary secrets & master key
// ---------------------------------------------------------------------------

/// Stores or replaces one sealed auxiliary secret with an explicit timestamp.
pub async fn put_secret_at(
    exec: &mut DbExec<'_>,
    name: &str,
    ciphertext: &[u8],
    updated_at: i64,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("space_secrets")
        .col("name", name)
        .col("ciphertext", ciphertext)
        .col("updated_at", updated_at)
        .finish()
        .on_conflict(&["name"])
        .push(" DO UPDATE SET ciphertext = excluded.ciphertext, updated_at = excluded.updated_at");
    exec.execute(q).await?;
    Ok(())
}

/// Replaces one sealed secret only while it still holds `expected`.
pub async fn replace_secret(
    exec: &mut DbExec<'_>,
    name: &str,
    expected: &[u8],
    ciphertext: &[u8],
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE space_secrets SET ciphertext = ")
        .bind(ciphertext)
        .push(", updated_at = ")
        .bind(Timestamp::now().as_microseconds())
        .push(" WHERE ")
        .where_space()
        .push("name = ")
        .bind(name)
        .push(" AND ciphertext = ")
        .bind(expected);
    let affected = exec.execute(q).await?;
    Ok(affected == 1)
}

/// Returns the stored ciphertext for one auxiliary secret.
pub async fn secret(exec: &mut DbExec<'_>, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ciphertext FROM space_secrets WHERE ")
        .where_space()
        .push("name = ")
        .bind(name);
    Ok(exec.fetch_opt_bytes(q).await?)
}

/// Returns the stored ciphertexts for a batch of auxiliary secret names.
pub async fn secrets_for(
    exec: &mut DbExec<'_>,
    names: &[String],
) -> Result<HashMap<String, Vec<u8>>, StoreError> {
    let mut secrets = HashMap::new();
    for batch in batch_chunks(exec.dialect(), names) {
        let mut q = exec.sql();
        q.push("SELECT name, ciphertext FROM space_secrets WHERE ")
            .where_space()
            .push("name ")
            .in_strings(batch);
        for row in exec.fetch_all(q).await? {
            let name = row.get_str("name")?;
            let ciphertext = row.get_bytes("ciphertext")?;
            secrets.insert(name, ciphertext);
        }
    }
    Ok(secrets)
}

/// Inserts a sealed secret only when its name is absent, then returns the
/// winning ciphertext.
pub async fn get_or_create_secret(
    exec: &mut DbExec<'_>,
    name: &str,
    ciphertext: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let mut insert = exec.sql();
    insert
        .insert("space_secrets")
        .col("name", name)
        .col("ciphertext", ciphertext)
        .col("updated_at", Timestamp::now().as_microseconds())
        .finish()
        .on_conflict(&["name"])
        .push(" DO NOTHING");
    exec.execute(insert).await?;

    let mut select = exec.sql();
    select
        .push("SELECT ciphertext FROM space_secrets WHERE ")
        .where_space()
        .push("name = ")
        .bind(name);
    Ok(exec.fetch_bytes(select).await?)
}

/// Removes one auxiliary secret; an absent row is already clean.
pub async fn delete_secret(exec: &mut DbExec<'_>, name: &str) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM space_secrets WHERE ")
        .where_space()
        .push("name = ")
        .bind(name);
    exec.execute(q).await?;
    Ok(())
}

/// Removes every auxiliary secret whose name starts with `prefix`.
pub async fn delete_secrets(exec: &mut DbExec<'_>, prefix: &str) -> Result<(), StoreError> {
    // PostgreSQL `substr(text, int4, int4)` requires an INT4 length binding.
    let prefix_chars = i32::try_from(prefix.chars().count())
        .map_err(|_| corrupt("secret prefix exceeds database range"))?;
    let mut q = exec.sql();
    q.push("DELETE FROM space_secrets WHERE ")
        .where_space()
        .push("substr(name, 1, ")
        .bind(DbVal::I32(Some(prefix_chars)))
        .push(") = ")
        .bind(prefix);
    exec.execute(q).await?;
    Ok(())
}

/// Returns whether any master-key-encrypted table holds a row.
pub async fn has_encrypted_rows(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    const ENCRYPTED_TABLES: [(&str, &str); 2] = [
        ("space_secrets", "SELECT EXISTS(SELECT 1 FROM space_secrets"),
        ("vault_values", "SELECT EXISTS(SELECT 1 FROM vault_values"),
    ];
    let existing_sqlite = if !exec.dialect().is_postgres() {
        let names = ENCRYPTED_TABLES.map(|(name, _)| name);
        Some(existing_tables(exec, &names).await?)
    } else {
        None
    };
    for (table, prefix_sql) in ENCRYPTED_TABLES {
        if let Some(tables) = &existing_sqlite
            && !tables.contains(table)
        {
            continue;
        }
        let mut q = exec.sql();
        q.push(prefix_sql).where_space_only().push(")");
        if exec.fetch_bool(q).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns the stored KEK-sealed master-key ciphertext for this Space.
///
/// SQLite keys `space_master_keys` by explicit `space_id TEXT` bound to
/// `space_scope`; PostgreSQL keys it by scoped `space_id UUID` via
/// [`Sql::where_space_only`].
pub async fn master_key(
    exec: &mut DbExec<'_>,
    space_scope: &str,
) -> Result<Option<Vec<u8>>, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("SELECT ciphertext FROM space_master_keys")
            .where_space_only();
    } else {
        q.push("SELECT ciphertext FROM space_master_keys WHERE space_id = ")
            .bind(space_scope);
    }
    Ok(exec.fetch_opt_bytes(q).await?)
}

/// Inserts a sealed master key only when this Space has none, then returns the
/// winning ciphertext.
pub async fn get_or_create_master_key(
    exec: &mut DbExec<'_>,
    space_scope: &str,
    ciphertext: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let now = Timestamp::now().as_microseconds();
    let mut insert = exec.sql();
    if exec.dialect().is_postgres() {
        insert
            .insert("space_master_keys")
            .col("ciphertext", ciphertext)
            .col("created_at", now)
            .col("kek_version", 1_i64)
            .finish()
            .on_conflict(&[])
            .push(" DO NOTHING");
    } else {
        insert
            .insert("space_master_keys")
            .col("space_id", space_scope)
            .col("ciphertext", ciphertext)
            .col("created_at", now)
            .col("kek_version", 1_i64)
            .finish()
            .on_conflict(&["space_id"])
            .push(" DO NOTHING");
    }
    exec.execute(insert).await?;

    let mut select = exec.sql();
    if exec.dialect().is_postgres() {
        select
            .push("SELECT ciphertext FROM space_master_keys")
            .where_space_only();
    } else {
        select
            .push("SELECT ciphertext FROM space_master_keys WHERE space_id = ")
            .bind(space_scope);
    }
    Ok(exec.fetch_bytes(select).await?)
}

// ---------------------------------------------------------------------------
// Web Push subscriptions
// ---------------------------------------------------------------------------

/// Returns every stored Web Push subscription ordered by `(created_at, endpoint)`.
pub async fn push_subscriptions(
    exec: &mut DbExec<'_>,
) -> Result<Vec<StoredPushSubscription>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT endpoint, account_id, session_id, p256dh, auth, created_at \
         FROM push_subscriptions",
    )
    .where_space_only()
    .push(" ORDER BY created_at, endpoint");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredPushSubscription {
                endpoint: row.get_str("endpoint")?,
                account_id: row.get_str("account_id")?,
                session_id: row.get_opt_str("session_id")?,
                p256dh: row.get_str("p256dh")?,
                auth: row.get_str("auth")?,
                created_at: row.get_i64("created_at")?,
            })
        })
        .collect()
}

/// Replaces the complete Web Push subscription set inside the caller's active
/// write transaction, preserving original `created_at` timestamps for retained
/// endpoints.
pub async fn save_push_subscriptions(
    exec: &mut DbExec<'_>,
    subscriptions: &[StoredPushSubscription],
) -> Result<(), StoreError> {
    let mut select = exec.sql();
    select
        .push("SELECT endpoint, created_at FROM push_subscriptions")
        .where_space_only();
    let existing = exec
        .fetch_all(select)
        .await?
        .into_iter()
        .map(|row| Ok((row.get_str("endpoint")?, row.get_i64("created_at")?)))
        .collect::<Result<HashMap<_, _>, sqlx::Error>>()?;
    let endpoints: HashSet<&str> = subscriptions
        .iter()
        .map(|row| row.endpoint.as_str())
        .collect();
    for endpoint in existing.keys() {
        if !endpoints.contains(endpoint.as_str()) {
            let mut del = exec.sql();
            del.push("DELETE FROM push_subscriptions WHERE ")
                .where_space()
                .push("endpoint = ")
                .bind(endpoint.as_str());
            exec.execute(del).await?;
        }
    }
    for subscription in subscriptions {
        let created_at = existing
            .get(&subscription.endpoint)
            .copied()
            .unwrap_or(subscription.created_at);
        let mut upsert = exec.sql();
        upsert
            .insert("push_subscriptions")
            .col("endpoint", subscription.endpoint.as_str())
            .col("account_id", subscription.account_id.as_str())
            .col("session_id", subscription.session_id.as_deref())
            .col("p256dh", subscription.p256dh.as_str())
            .col("auth", subscription.auth.as_str())
            .col("created_at", created_at)
            .finish()
            .on_conflict(&["endpoint"])
            .push(
                " DO UPDATE SET account_id = excluded.account_id, \
                 session_id = excluded.session_id, p256dh = excluded.p256dh, \
                 auth = excluded.auth",
            );
        exec.execute(upsert).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Commands, Vault, & Continuations
// ---------------------------------------------------------------------------

/// Returns a recorded command, if the record holds it.
pub async fn command(
    exec: &mut DbExec<'_>,
    command_id: Id,
) -> Result<Option<CommandRecord>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT fingerprint, actor_id, last_seq, result FROM commands WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(command_id);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let fingerprint = row.get_str("fingerprint")?;
    let actor_id = row
        .get_opt_str("actor_id")?
        .map(|actor| actor.parse::<Id>().map_err(|_| corrupt("command actor")))
        .transpose()?;
    let last = row.get_i64("last_seq")?;
    let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
    let stored = row.get_opt_str("result")?;
    let result = stored
        .map(|text| serde_json::from_str(&text).map_err(|_| corrupt("command result is not JSON")))
        .transpose()?;
    Ok(Some(CommandRecord {
        fingerprint,
        actor_id,
        last_seq,
        result,
    }))
}

/// Returns whether this Space no longer admits pre-78 readers that authorize
/// command replays solely from the legacy `commands.result["user"]` JSON field.
pub(crate) const fn legacy_command_actor_retired(min_reader_version: Option<i64>) -> bool {
    matches!(
        min_reader_version,
        Some(version) if version >= crate::schema::COMMAND_ACTOR_SCHEMA_VERSION
    )
}

/// Serializes one stored `commands.result` payload, injecting the legacy
/// `"user"` JSON marker while this Space still admits pre-78 readers
/// (`meta.min_reader_version < 78`).
///
/// The live wire response returned to the caller is untouched; only the stored
/// database receipt carries `"user"` during a rolling `--expand` window so an
/// N-1 (schema 77) Pod handling an idempotent retry or rollback authorizes the
/// replay instead of returning 403. Existing `"user"` fields (such as target
/// user ids or response-owned `user` fields) are never overwritten.
pub(crate) fn encode_command_result_for_storage_with_min_reader(
    min_reader_version: Option<i64>,
    actor: Option<Id>,
    result: &serde_json::Value,
) -> Result<String, StoreError> {
    if !legacy_command_actor_retired(min_reader_version)
        && let Some(actor) = actor
        && let serde_json::Value::Object(map) = result
        && !map.contains_key("user")
    {
        let mut with_user = map.clone();
        with_user.insert(
            "user".to_owned(),
            serde_json::Value::String(actor.to_string()),
        );
        return serde_json::to_string(&serde_json::Value::Object(with_user))
            .map_err(|_| corrupt("command result"));
    }
    serde_json::to_string(result).map_err(|_| corrupt("command result"))
}

/// Reads this Space's `meta.min_reader_version` and encodes one stored
/// `commands.result` payload via
/// [`encode_command_result_for_storage_with_min_reader`].
pub(crate) async fn encode_command_result_for_storage(
    exec: &mut DbExec<'_>,
    actor: Option<Id>,
    result: &serde_json::Value,
) -> Result<String, StoreError> {
    let min_reader = crate::projection::writer::read_min_reader_version(exec).await?;
    encode_command_result_for_storage_with_min_reader(min_reader, actor, result)
}

/// Reads the acting User of one existing command row, checking `actor_id`
/// first and falling back to a pre-78 row's legacy `result["user"]` marker so
/// updating `commands.result` during a rolling upgrade never drops ownership.
pub(crate) async fn command_actor_or_legacy(
    exec: &mut DbExec<'_>,
    command_id: Id,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT actor_id, result FROM commands WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(command_id);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    if let Some(text) = row.get_opt_str("actor_id")? {
        return text
            .parse::<Id>()
            .map(Some)
            .map_err(|_| corrupt("command actor id"));
    }
    Ok(row
        .get_opt_str("result")?
        .as_deref()
        .and_then(legacy_result_actor))
}

/// Names a legacy receipt's actor when its pre-78 `result["user"]` marker
/// already proves the same caller owns the row.
///
/// A value another writer already stored is never replaced, and callers must
/// verify [`legacy_result_actor_value`] matches `actor` before calling this so
/// another User cannot hijack an unbackfilled or unowned row.
async fn heal_command_actor(
    exec: &mut DbExec<'_>,
    command_id: Id,
    actor: Id,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE commands SET actor_id = ")
        .bind(actor)
        .push(" WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(command_id)
        .push(" AND actor_id IS NULL");
    exec.execute(q).await?;
    Ok(())
}

/// Seeds each pre-78 command receipt's `actor_id` from its legacy
/// `result["user"]` marker.
///
/// A pre-78 writer recorded the acting User only inside the result JSON. This
/// copies that marker into the schema 78 column so a reader authorizes the
/// replay from the column alone. A row whose marker is absent or is not a
/// valid `Id` keeps `NULL` (its replay stays refused, as it was before), and
/// the update is guarded by `actor_id IS NULL` so it never overwrites a value
/// a newer writer stored. SQLite calls this inside its schema 78 upgrade
/// transaction; PostgreSQL calls it at contract and offline migration, after
/// the old writers drained. It is idempotent.
pub async fn backfill_command_actor_ids(exec: &mut DbExec<'_>) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT command_id, result FROM commands WHERE ")
        .where_space()
        .push("actor_id IS NULL AND result IS NOT NULL");
    let rows = exec.fetch_all(q).await?;
    let mut backfilled = 0_u64;
    for row in rows {
        let command_id = row.get_str("command_id")?;
        let Some(stored) = row.get_opt_str("result")? else {
            continue;
        };
        let Some(actor) = legacy_result_actor(&stored) else {
            continue;
        };
        let mut update = exec.sql();
        update
            .push("UPDATE commands SET actor_id = ")
            .bind(actor)
            .push(" WHERE ")
            .where_space()
            .push("command_id = ")
            .bind(command_id)
            .push(" AND actor_id IS NULL");
        exec.execute(update).await?;
        backfilled += 1;
    }
    Ok(backfilled)
}

/// Reads the pre-78 `result["user"]` marker of one decoded command result.
fn legacy_result_actor_value(result: &serde_json::Value) -> Option<Id> {
    result
        .get("user")
        .and_then(serde_json::Value::as_str)
        .and_then(|user| user.parse::<Id>().ok())
}

/// Reads the pre-78 `result["user"]` marker of one stored command result.
///
/// Only that one field is read: the result is never deserialized into a
/// response type, and a malformed document yields `None` instead of failing
/// the migration.
pub(crate) fn legacy_result_actor(stored: &str) -> Option<Id> {
    let result: serde_json::Value = serde_json::from_str(stored).ok()?;
    legacy_result_actor_value(&result)
}

/// Verifies that an existing command receipt belongs to `caller`.
///
/// Resolves ownership from the schema 78 `actor_id` column, falling back to
/// the pre-78 `result["user"]` marker when `actor_id` is absent. Callers must
/// invoke this before comparing `fingerprint` so another User cannot use
/// `IdempotencyConflict` as a parameter-guessing oracle.
pub(crate) fn verify_existing_command_actor(
    command_id: Id,
    existing_actor: Option<Id>,
    existing_result: Option<&serde_json::Value>,
    caller: Id,
) -> Result<(), StoreError> {
    let owner = existing_actor.or_else(|| existing_result.and_then(legacy_result_actor_value));
    if owner != Some(caller) {
        return Err(StoreError::CommandActorMismatch(command_id));
    }
    Ok(())
}

/// Records a command's result without appending events.
///
/// `actor` is the User who ran the command; it is written with the receipt so
/// an idempotent replay is authorized from the column alone. An existing
/// receipt owned by `actor` with a matching fingerprint keeps its result and
/// heals `actor_id` when a pre-78 row's legacy `result["user"]` marker proved
/// ownership; any other caller is refused before fingerprint comparison.
pub async fn record_command_result(
    exec: &mut DbExec<'_>,
    command_id: Id,
    fingerprint: &str,
    actor: Id,
    result: &serde_json::Value,
) -> Result<(), StoreError> {
    if let Some(existing) = command(exec, command_id).await? {
        verify_existing_command_actor(
            command_id,
            existing.actor_id,
            existing.result.as_ref(),
            actor,
        )?;
        if existing.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command_id));
        }
        if existing.actor_id.is_none() {
            heal_command_actor(exec, command_id, actor).await?;
        }
        return Ok(());
    }
    let stored = encode_command_result_for_storage(exec, Some(actor), result).await?;
    let mut q = exec.sql();
    q.insert("commands")
        .col("command_id", command_id)
        .col("actor_id", actor)
        .col("fingerprint", fingerprint)
        .col("first_seq", 0_i64)
        .col("last_seq", 0_i64)
        .col("result", stored)
        .col("created_at", Timestamp::now().as_microseconds())
        .finish();
    exec.execute(q).await?;
    Ok(())
}

/// Pins or unpins one File or Page in a User's Library scope.
///
/// Returns `false` only when `pinned` would add a new key past
/// [`neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE`] for that User and scope,
/// in which case nothing is written. Unpinning a key the User never pinned, pinning a key
/// that is already pinned (which refreshes `pinned_at`), and every unpin
/// return `true`. The caller's transaction holds the Space's write lock, so
/// the count and the write cannot interleave with another pin.
pub async fn set_library_pin(
    exec: &mut DbExec<'_>,
    user: Id,
    scope: Id,
    item_kind: neha::surface::LibraryPinKind,
    item_id: Id,
    pinned: bool,
    pinned_at: Timestamp,
) -> Result<bool, StoreError> {
    let kind = item_kind.as_str();
    if !pinned {
        let mut q = exec.sql();
        q.push("DELETE FROM library_pins WHERE ")
            .where_space()
            .push("user_id = ")
            .bind(user)
            .push(" AND scope_id = ")
            .bind(scope)
            .push(" AND item_kind = ")
            .bind(kind)
            .push(" AND item_id = ")
            .bind(item_id);
        exec.execute(q).await?;
        return Ok(true);
    }
    let mut present = exec.sql();
    present
        .push("SELECT EXISTS(SELECT 1 FROM library_pins WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user)
        .push(" AND scope_id = ")
        .bind(scope)
        .push(" AND item_kind = ")
        .bind(kind)
        .push(" AND item_id = ")
        .bind(item_id)
        .push(")");
    if !exec.fetch_bool(present).await? {
        let mut pinned_count = library_pin_count(exec, user, scope).await?;
        if pinned_count >= neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE as i64 {
            // Pins left behind before revocation cleanup must not hold the
            // fixed budget forever. Rows naming absent items stay with the
            // projection-independent store contract: item cascades delete
            // those themselves.
            prune_dead_library_pins_for_scope(exec, user, scope).await?;
            pinned_count = library_pin_count(exec, user, scope).await?;
        }
        if pinned_count >= neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE as i64 {
            return Ok(false);
        }
    }
    let mut q = exec.sql();
    q.insert("library_pins")
        .col("user_id", user)
        .col("scope_id", scope)
        .col("item_kind", kind)
        .col("item_id", item_id)
        .col("pinned_at", pinned_at.as_microseconds())
        .finish()
        .on_conflict(&["user_id", "scope_id", "item_kind", "item_id"])
        .push(" DO UPDATE SET pinned_at = excluded.pinned_at");
    exec.execute(q).await?;
    Ok(true)
}

async fn library_pin_count(exec: &mut DbExec<'_>, user: Id, scope: Id) -> Result<i64, StoreError> {
    let mut count = exec.sql();
    count
        .push("SELECT COUNT(*) FROM library_pins WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user)
        .push(" AND scope_id = ")
        .bind(scope);
    Ok(exec.fetch_one(count).await?.col_i64(0)?)
}

/// Reads one User's persisted Attention Digest watermark.
pub async fn digest_watermark(
    exec: &mut DbExec<'_>,
    user: Id,
) -> Result<Option<DigestWatermark>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT seen_seq, seen_at FROM digest_watermarks WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let seq = Seq::from_i64(row.get_i64("seen_seq")?)
        .ok_or_else(|| corrupt("a digest watermark holds an invalid cursor"))?;
    let at = Timestamp::from_microseconds(row.get_i64("seen_at")?)
        .ok_or_else(|| corrupt("a digest watermark holds an invalid time"))?;
    Ok(Some(DigestWatermark { seq, at }))
}

/// Records a User's Attention Digest watermark, never moving it backwards.
///
/// A stale cursor keeps the newer cursor and an earlier wall time keeps the
/// newer time, matching the digest acknowledgement contract. Returns the
/// watermark now stored.
pub async fn set_digest_watermark(
    exec: &mut DbExec<'_>,
    user: Id,
    seq: Seq,
    at: Timestamp,
) -> Result<DigestWatermark, StoreError> {
    let next = match digest_watermark(exec, user).await? {
        Some(current) if current.seq > seq => current,
        Some(current) => DigestWatermark {
            seq,
            at: current.at.max(at),
        },
        None => DigestWatermark { seq, at },
    };
    let mut q = exec.sql();
    q.insert("digest_watermarks")
        .col("user_id", user)
        .col("seen_seq", next.seq.as_i64())
        .col("seen_at", next.at.as_microseconds())
        .finish()
        .on_conflict(&["user_id"])
        .push(" DO UPDATE SET seen_seq = excluded.seen_seq, seen_at = excluded.seen_at");
    exec.execute(q).await?;
    Ok(next)
}

// ---------------------------------------------------------------------------
// Read watermarks
// ---------------------------------------------------------------------------

fn parse_optional_watermark_id(raw: String, field: &str) -> Result<Option<Id>, StoreError> {
    if raw.is_empty() {
        Ok(None)
    } else {
        raw.parse::<Id>()
            .map(Some)
            .map_err(|_| corrupt(format!("a read watermark holds an invalid {field}")))
    }
}

pub(super) fn read_watermark_from_row(row: &DbRow) -> Result<ReadWatermark, StoreError> {
    let conversation =
        parse_optional_watermark_id(row.get_str("conversation_id")?, "conversation_id")?;
    let thread = parse_optional_watermark_id(row.get_str("thread_id")?, "thread_id")?;
    let read_seq = Seq::from_i64(row.get_i64("read_seq")?)
        .ok_or_else(|| corrupt("a read watermark holds an invalid cursor"))?;
    let manual_unread = row.get_int_flag("manual_unread")?;
    let updated_at = Timestamp::from_microseconds(row.get_i64("updated_at")?)
        .ok_or_else(|| corrupt("a read watermark holds an invalid time"))?;
    Ok(ReadWatermark {
        conversation,
        thread,
        read_seq,
        manual_unread,
        updated_at,
    })
}

async fn read_watermark_one(
    exec: &mut DbExec<'_>,
    user: Id,
    conversation_key: &str,
    thread_key: &str,
) -> Result<Option<ReadWatermark>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT conversation_id, thread_id, read_seq, manual_unread, updated_at \
         FROM read_watermarks WHERE ",
    )
    .where_space()
    .push("user_id = ")
    .bind(user)
    .push(" AND conversation_id = ")
    .bind(conversation_key)
    .push(" AND thread_id = ")
    .bind(thread_key);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    read_watermark_from_row(&row).map(Some)
}

/// Lazily initializes a User's cold-start read baseline (`conversation_id = ''`,
/// `thread_id = ''`) if absent, returning the stored baseline cursor.
pub async fn ensure_read_baseline(
    exec: &mut DbExec<'_>,
    user: Id,
    baseline_seq: Seq,
    at: Timestamp,
) -> Result<Seq, StoreError> {
    let mut q = exec.sql();
    q.insert("read_watermarks")
        .col("user_id", user)
        .col("conversation_id", "")
        .col("thread_id", "")
        .col("read_seq", baseline_seq.as_i64())
        .col("manual_unread", 0_i32)
        .col("updated_at", at.as_microseconds())
        .finish()
        .on_conflict(&["user_id", "conversation_id", "thread_id"])
        .push(" DO NOTHING");
    exec.execute(q).await?;
    let stored = read_watermark_one(exec, user, "", "")
        .await?
        .ok_or_else(|| corrupt("read baseline row missing after insert"))?;
    Ok(stored.read_seq)
}

/// Advances a User's read watermark for one Conversation or Thread, clearing
/// `manual_unread` and never moving `read_seq` backwards.
pub async fn set_read_watermark(
    exec: &mut DbExec<'_>,
    user: Id,
    conversation: Id,
    thread: Option<Id>,
    seq: Seq,
    at: Timestamp,
) -> Result<ReadWatermark, StoreError> {
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let mut rows =
        upsert_read_marks(exec, user, conversation, &[(thread_key, seq.as_i64())], at).await?;
    rows.pop()
        .ok_or_else(|| corrupt("read watermark missing after upsert"))
}

/// Use the database's post-conflict cursor, not the incoming value: a stale
/// device must not prune a newer mark. All writes share the fenced transaction.
async fn upsert_read_marks(
    exec: &mut DbExec<'_>,
    user: Id,
    conversation: Id,
    marks: &[(String, i64)],
    at: Timestamp,
) -> Result<Vec<ReadWatermark>, StoreError> {
    let mut updated = Vec::with_capacity(marks.len());
    for chunk in batch_chunks(exec.dialect(), marks) {
        let mut q = exec.sql();
        q.push("INSERT INTO read_watermarks (")
            .push_space_col()
            .push("user_id, conversation_id, thread_id, read_seq, manual_unread, updated_at) ");
        match exec.dialect() {
            Dialect::Sqlite => {
                q.push("VALUES ");
                for (i, (thread, seq)) in chunk.iter().enumerate() {
                    if i > 0 {
                        q.push(", ");
                    }
                    q.push("(")
                        .bind(user)
                        .push(", ")
                        .bind(conversation)
                        .push(", ")
                        .bind(thread.as_str())
                        .push(", ")
                        .bind(*seq)
                        .push(", 0, ")
                        .bind(at.as_microseconds())
                        .push(")");
                }
            }
            Dialect::Postgres => {
                let (ids, seqs) = chunk.iter().cloned().unzip();
                q.push("SELECT ")
                    .bind_space_col()
                    .bind(user)
                    .push(", ")
                    .bind(conversation)
                    .push(", thread_id, read_seq, 0, ")
                    .bind(at.as_microseconds())
                    .push(" FROM unnest(")
                    .bind(DbVal::TextArray(ids))
                    .push("::text[], ")
                    .bind(DbVal::I64Array(seqs))
                    .push("::bigint[]) AS marks(thread_id, read_seq)");
            }
        }
        q.on_conflict(&["user_id", "conversation_id", "thread_id"])
            .push(
                " DO UPDATE SET \
              read_seq = CASE \
                WHEN read_watermarks.read_seq >= excluded.read_seq \
                THEN read_watermarks.read_seq \
                ELSE excluded.read_seq \
              END, \
              manual_unread = 0, \
              updated_at = CASE \
                WHEN read_watermarks.updated_at >= excluded.updated_at \
                THEN read_watermarks.updated_at \
                ELSE excluded.updated_at \
              END \
             RETURNING conversation_id, thread_id, read_seq, manual_unread, updated_at",
            );
        for row in exec.fetch_all(q).await? {
            updated.push(read_watermark_from_row(&row)?);
        }
    }
    if updated.first().is_some_and(|row| row.thread.is_some())
        && let Some(baseline) = read_watermark_one(exec, user, "", "").await?
    {
        let mut redundant = Vec::new();
        for row in &mut updated {
            if let Some(thread) = row.thread
                && !row.manual_unread
                && row.read_seq <= baseline.read_seq
            {
                row.read_seq = baseline.read_seq;
                redundant.push(thread.to_string());
            }
        }
        if !redundant.is_empty() {
            let mut q = exec.sql();
            q.push("DELETE FROM read_watermarks WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(user)
                .push(" AND conversation_id = ")
                .bind(conversation)
                .push(" AND thread_id ")
                .in_json_or_array(&redundant);
            exec.execute(q).await?;
        }
    }
    // RETURNING does not guarantee input order on either backend.
    updated.sort_unstable_by_key(|row| row.thread);
    Ok(updated)
}

/// Sets or clears a User's manual-unread marker on one Conversation or Thread
/// without moving `read_seq` backwards.
pub async fn set_manual_unread(
    exec: &mut DbExec<'_>,
    user: Id,
    conversation: Id,
    thread: Option<Id>,
    manual_unread: bool,
    at: Timestamp,
) -> Result<ReadWatermark, StoreError> {
    let conv_key = conversation.to_string();
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let flag: i32 = if manual_unread { 1 } else { 0 };
    let mut q = exec.sql();
    q.insert("read_watermarks")
        .col("user_id", user)
        .col("conversation_id", conv_key.as_str())
        .col("thread_id", thread_key.as_str())
        .col("read_seq", 0_i64)
        .col("manual_unread", flag)
        .col("updated_at", at.as_microseconds())
        .finish()
        .on_conflict(&["user_id", "conversation_id", "thread_id"])
        .push(
            " DO UPDATE SET \
              manual_unread = excluded.manual_unread, \
              updated_at = CASE \
                WHEN read_watermarks.updated_at >= excluded.updated_at \
                THEN read_watermarks.updated_at \
                ELSE excluded.updated_at \
              END \
             RETURNING conversation_id, thread_id, read_seq, manual_unread, updated_at",
        );
    let row = exec.fetch_one(q).await?;
    read_watermark_from_row(&row)
}

/// Atomically advances a batch of Thread read watermarks inside one
/// Conversation.
pub async fn set_read_watermarks_batch(
    exec: &mut DbExec<'_>,
    user: Id,
    conversation: Id,
    threads: &[(Id, Seq)],
    at: Timestamp,
) -> Result<Vec<ReadWatermark>, StoreError> {
    // PostgreSQL cannot update the same conflict key twice in one statement.
    let mut marks: Vec<_> = threads
        .iter()
        .map(|(id, seq)| (id.to_string(), seq.as_i64()))
        .collect();
    marks.sort_unstable_by(|(a, x), (b, y)| a.cmp(b).then_with(|| y.cmp(x)));
    marks.dedup_by(|a, b| a.0 == b.0);
    upsert_read_marks(exec, user, conversation, &marks, at).await
}

/// Advances every Space User's read mark for one Thread to `read_seq` and
/// clears its manual-unread flag, in the caller's append transaction.
pub async fn mark_thread_read_for_space(
    exec: &mut DbExec<'_>,
    conversation: Id,
    thread: Id,
    read_seq: Seq,
    at: Timestamp,
) -> Result<(), StoreError> {
    let thread_key = thread.to_string();
    let seq = read_seq.as_i64();
    let at = at.as_microseconds();
    let mut q = exec.sql();
    q.push("INSERT INTO read_watermarks (")
        .push_space_col()
        .push("user_id, conversation_id, thread_id, read_seq, manual_unread, updated_at) ")
        .push("SELECT ")
        .push_space_col()
        .push("user_id, ")
        .bind(conversation)
        .push(", ")
        .bind(thread_key.as_str())
        .push(", ")
        .bind(seq)
        .push(", 0, ")
        .bind(at)
        .push(" FROM space_users");
    if exec.dialect() == Dialect::Sqlite {
        // SQLite parses a bare `FROM space_users ON CONFLICT` as a join
        // constraint; an explicit WHERE keeps the upsert clause unambiguous.
        q.push(" WHERE 1=1");
    } else {
        q.where_space_only();
    }
    q.on_conflict(&["user_id", "conversation_id", "thread_id"])
        .push(
            " DO UPDATE SET \
              read_seq = CASE \
                WHEN read_watermarks.read_seq >= excluded.read_seq \
                THEN read_watermarks.read_seq \
                ELSE excluded.read_seq \
              END, \
              manual_unread = 0, \
              updated_at = CASE \
                WHEN read_watermarks.updated_at >= excluded.updated_at \
                THEN read_watermarks.updated_at \
                ELSE excluded.updated_at \
              END",
        );
    exec.execute(q).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Paired P2P peers
// ---------------------------------------------------------------------------

const P2P_PEER_COLUMNS: &str = "peer_endpoint_id, kind, owner_user_id, session_id, \
    computer_id, device_name, created_at, revoked_at";

fn p2p_peer_from_row(row: &DbRow) -> Result<P2pPeer, StoreError> {
    let kind = P2pPeerKind::parse(&row.get_str("kind")?)
        .ok_or_else(|| corrupt("a paired P2P peer holds an unknown kind"))?;
    let created_at = Timestamp::from_microseconds(row.get_i64("created_at")?)
        .ok_or_else(|| corrupt("a paired P2P peer holds an invalid creation time"))?;
    let revoked_at = row
        .get_opt_i64("revoked_at")?
        .map(|micros| {
            Timestamp::from_microseconds(micros)
                .ok_or_else(|| corrupt("a paired P2P peer holds an invalid revocation time"))
        })
        .transpose()?;
    Ok(P2pPeer {
        peer_endpoint_id: row.get_str("peer_endpoint_id")?,
        kind,
        owner_user_id: row.get_id("owner_user_id")?,
        session_id: row.get_opt_id("session_id")?,
        computer_id: row.get_opt_id("computer_id")?,
        device_name: row.get_str("device_name")?,
        created_at,
        revoked_at,
    })
}

/// Reads every paired P2P peer, including revoked rows, ordered by creation
/// time then endpoint identifier.
pub async fn p2p_peers(exec: &mut DbExec<'_>) -> Result<Vec<P2pPeer>, StoreError> {
    p2p_peers_matching(exec, false).await
}

/// Reads every active (unrevoked) paired P2P peer, ordered by creation time
/// then endpoint identifier.
pub async fn active_p2p_peers(exec: &mut DbExec<'_>) -> Result<Vec<P2pPeer>, StoreError> {
    p2p_peers_matching(exec, true).await
}

async fn p2p_peers_matching(
    exec: &mut DbExec<'_>,
    active_only: bool,
) -> Result<Vec<P2pPeer>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(P2P_PEER_COLUMNS)
        .push(" FROM p2p_peers WHERE ")
        .where_space()
        .push("1 = 1");
    if active_only {
        q.push(" AND revoked_at IS NULL");
    }
    q.push(" ORDER BY created_at ASC, peer_endpoint_id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(p2p_peer_from_row).collect()
}

/// Inserts or replaces one paired P2P peer endpoint; every column is written
/// from `peer`, so a caller may clear or keep `revoked_at` by its own choice.
pub async fn upsert_p2p_peer(exec: &mut DbExec<'_>, peer: &P2pPeer) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("p2p_peers")
        .col("peer_endpoint_id", peer.peer_endpoint_id.as_str())
        .col("kind", peer.kind.as_str())
        .col("owner_user_id", peer.owner_user_id)
        .col("session_id", peer.session_id)
        .col("computer_id", peer.computer_id)
        .col("device_name", peer.device_name.as_str())
        .col("created_at", peer.created_at)
        .col("revoked_at", peer.revoked_at)
        .finish()
        .on_conflict(&["peer_endpoint_id"])
        .push(
            " DO UPDATE SET kind = excluded.kind, owner_user_id = excluded.owner_user_id, \
             session_id = excluded.session_id, computer_id = excluded.computer_id, \
             device_name = excluded.device_name, created_at = excluded.created_at, \
             revoked_at = excluded.revoked_at",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Revokes every active peer bound to `session`, returning the revoked
/// endpoint identifiers sorted by identifier.
///
/// Already-revoked rows keep their original `revoked_at` and are not returned,
/// so repeated calls are idempotent and never bump the revocation time.
pub async fn revoke_p2p_peers_for_session(
    exec: &mut DbExec<'_>,
    session: Id,
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    revoke_p2p_peers_by(exec, "session_id", session, now).await
}

/// Revokes every active peer bound to `computer`, returning the revoked
/// endpoint identifiers sorted by identifier.
pub async fn revoke_p2p_peers_for_computer(
    exec: &mut DbExec<'_>,
    computer: Id,
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    revoke_p2p_peers_by(exec, "computer_id", computer, now).await
}

/// Revokes every active peer owned by `owner`, returning the revoked endpoint
/// identifiers sorted by identifier.
pub async fn revoke_p2p_peers_for_owner(
    exec: &mut DbExec<'_>,
    owner: Id,
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    revoke_p2p_peers_by(exec, "owner_user_id", owner, now).await
}

async fn revoke_p2p_peers_by(
    exec: &mut DbExec<'_>,
    column: &'static str,
    value: Id,
    now: Timestamp,
) -> Result<Vec<String>, StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE p2p_peers SET revoked_at = ")
        .bind(now)
        .push(" WHERE ")
        .where_space()
        .push(column)
        .push(" = ")
        .bind(value)
        .push(" AND revoked_at IS NULL RETURNING peer_endpoint_id");
    let mut revoked: Vec<String> = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| row.get_str("peer_endpoint_id").map_err(StoreError::from))
        .collect::<Result<_, _>>()?;
    revoked.sort();
    Ok(revoked)
}

/// One stored `library_pins` row a cleanup pass evaluates.
struct LibraryPinRow {
    user: Id,
    scope: Id,
    kind: LibraryPinKind,
    item: Id,
}

fn pin_id(value: &str) -> Result<Id, StoreError> {
    value
        .parse()
        .map_err(|_| corrupt("a library pin holds an invalid identifier"))
}

fn pin_kind(value: &str) -> Result<LibraryPinKind, StoreError> {
    match value {
        "file" => Ok(LibraryPinKind::File),
        "page" => Ok(LibraryPinKind::Page),
        _ => Err(corrupt("a library pin holds an unknown item kind")),
    }
}

async fn fetch_pin_rows(
    exec: &mut DbExec<'_>,
    query: Sql<'_>,
) -> Result<Vec<LibraryPinRow>, StoreError> {
    let rows = exec.fetch_all(query).await?;
    rows.iter()
        .map(|row| {
            Ok(LibraryPinRow {
                user: pin_id(&row.get_str("user_id")?)?,
                scope: pin_id(&row.get_str("scope_id")?)?,
                kind: pin_kind(&row.get_str("item_kind")?)?,
                item: pin_id(&row.get_str("item_id")?)?,
            })
        })
        .collect()
}

/// Whether a Group exists and gives `user` its read role.
async fn group_reads(exec: &mut DbExec<'_>, group: Id, user: Id) -> Result<bool, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT group_id, owner_id, everyone_role FROM groups WHERE ")
        .where_space()
        .push("group_id = ")
        .bind(group);
    let Some(row) = exec.fetch_optional(query).await? else {
        return Ok(false);
    };
    group_row_reads(exec, &row, user).await
}

async fn group_row_reads(exec: &mut DbExec<'_>, row: &DbRow, user: Id) -> Result<bool, StoreError> {
    if row.get_id("owner_id")? == user || row.get_opt_str("everyone_role")?.is_some() {
        return Ok(true);
    }
    let group = row.get_id("group_id")?;
    let mut query = exec.sql();
    query
        .push("SELECT EXISTS(SELECT 1 FROM group_members WHERE ")
        .where_space()
        .push("group_id = ")
        .bind(group)
        .push(" AND member_kind = 'user' AND member_id = ")
        .bind(user)
        .push(" AND role IN ('read', 'post', 'manage'))");
    Ok(exec.fetch_bool(query).await?)
}

/// Whether a standalone Board exists and gives `user` its read role.
async fn board_reads(exec: &mut DbExec<'_>, board: Id, user: Id) -> Result<bool, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT board_id, owner_id, standalone, everyone_role FROM boards WHERE ")
        .where_space()
        .push("board_id = ")
        .bind(board);
    let Some(row) = exec.fetch_optional(query).await? else {
        return Ok(false);
    };
    board_row_reads(exec, &row, user).await
}

async fn board_row_reads(exec: &mut DbExec<'_>, row: &DbRow, user: Id) -> Result<bool, StoreError> {
    if row.get_int("standalone")? == 0 {
        return Ok(false);
    }
    if row.get_id("owner_id")? == user || row.get_opt_str("everyone_role")?.is_some() {
        return Ok(true);
    }
    let board = row.get_id("board_id")?;
    let mut query = exec.sql();
    query
        .push("SELECT EXISTS(SELECT 1 FROM board_grants WHERE ")
        .where_space()
        .push("board_id = ")
        .bind(board)
        .push(" AND principal_kind = 'user' AND principal_id = ")
        .bind(user)
        .push(" AND role IN ('read', 'post', 'manage'))");
    Ok(exec.fetch_bool(query).await?)
}

/// Matches `State::reads_container`: a Chat, a Group, then a standalone Board.
async fn container_reads(exec: &mut DbExec<'_>, chat: Id, user: Id) -> Result<bool, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT owner_id FROM chats WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat);
    if let Some(row) = exec.fetch_optional(query).await? {
        return Ok(row.get_id("owner_id")? == user);
    }
    let mut query = exec.sql();
    query
        .push("SELECT group_id, owner_id, everyone_role FROM groups WHERE ")
        .where_space()
        .push("group_id = ")
        .bind(chat);
    if let Some(row) = exec.fetch_optional(query).await? {
        return group_row_reads(exec, &row, user).await;
    }
    let mut query = exec.sql();
    query
        .push("SELECT board_id, owner_id, standalone, everyone_role FROM boards WHERE ")
        .where_space()
        .push("board_id = ")
        .bind(chat);
    if let Some(row) = exec.fetch_optional(query).await? {
        return board_row_reads(exec, &row, user).await;
    }
    Ok(false)
}

/// Matches `bot_library_usable`: the Bot's own access, a standalone Board that
/// grants it to the User, or a Group the User reads holding the Bot.
async fn bot_library_usable(exec: &mut DbExec<'_>, bot: Id, user: Id) -> Result<bool, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT owner_id, access_json FROM bots WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot);
    let Some(row) = exec.fetch_optional(query).await? else {
        return Ok(false);
    };
    let access: BotAccess = serde_json::from_str(&row.get_str("access_json")?)
        .map_err(|_| corrupt("a Bot's access is not valid JSON"))?;
    if access.allows(row.get_id("owner_id")?, user) {
        return Ok(true);
    }
    let mut query = exec.sql();
    query
        .push("SELECT EXISTS(SELECT 1 FROM boards b WHERE ")
        .where_space_of("b")
        .push("b.standalone <> 0 AND (b.owner_id = ")
        .bind(user)
        .push(" OR b.everyone_role IS NOT NULL OR EXISTS (SELECT 1 FROM board_grants g WHERE ")
        .where_space_of("g")
        .push("g.board_id = b.board_id AND g.principal_kind = 'user' AND g.principal_id = ")
        .bind(user)
        .push(" AND g.role IN ('read', 'post', 'manage'))) AND EXISTS (SELECT 1 FROM board_grants bg WHERE ")
        .where_space_of("bg")
        .push("bg.board_id = b.board_id AND bg.principal_kind = 'bot' AND bg.principal_id = ")
        .bind(bot)
        .push("))");
    if exec.fetch_bool(query).await? {
        return Ok(true);
    }
    let mut query = exec.sql();
    query
        .push("SELECT EXISTS(SELECT 1 FROM groups gr WHERE ")
        .where_space_of("gr")
        .push("(gr.owner_id = ")
        .bind(user)
        .push(" OR gr.everyone_role IS NOT NULL OR EXISTS (SELECT 1 FROM group_members gu WHERE ")
        .where_space_of("gu")
        .push("gu.group_id = gr.group_id AND gu.member_kind = 'user' AND gu.member_id = ")
        .bind(user)
        .push(" AND gu.role IN ('read', 'post', 'manage'))) AND EXISTS (SELECT 1 FROM group_members gb WHERE ")
        .where_space_of("gb")
        .push("gb.group_id = gr.group_id AND gb.member_kind = 'bot' AND gb.member_id = ")
        .bind(bot)
        .push("))");
    Ok(exec.fetch_bool(query).await?)
}

#[derive(Clone)]
struct PageLibraryItem {
    chat: Id,
    owner: Id,
    bot: Id,
    access: PageAccess,
}

async fn page_item(exec: &mut DbExec<'_>, page: Id) -> Result<Option<PageLibraryItem>, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT chat_id, owner_id, bot_id, access FROM pages WHERE ")
        .where_space()
        .push("page_id = ")
        .bind(page);
    let Some(row) = exec.fetch_optional(query).await? else {
        return Ok(None);
    };
    let access: PageAccess = serde_json::from_str(&row.get_str("access")?)
        .map_err(|_| corrupt("a Page's access is not valid JSON"))?;
    Ok(Some(PageLibraryItem {
        chat: row.get_id("chat_id")?,
        owner: row.get_id("owner_id")?,
        bot: row.get_id("bot_id")?,
        access,
    }))
}

#[derive(Clone)]
struct FileLibraryItem {
    chat: Id,
    author: Author,
}

async fn file_item(exec: &mut DbExec<'_>, file: Id) -> Result<Option<FileLibraryItem>, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT chat_id, author FROM files WHERE ")
        .where_space()
        .push("file_id = ")
        .bind(file);
    let Some(row) = exec.fetch_optional(query).await? else {
        return Ok(None);
    };
    let author: Author = serde_json::from_str(&row.get_str("author")?)
        .map_err(|_| corrupt("a File's author is not valid JSON"))?;
    Ok(Some(FileLibraryItem {
        chat: row.get_id("chat_id")?,
        author,
    }))
}

#[derive(Clone, Copy)]
enum PinScope {
    Board,
    Bot,
}

/// Resolves a Library scope the way `check_pinnable` and the two Library
/// commands do: a Board row names the Board's Library, any other scope is a
/// Bot's.
async fn pin_scope(
    exec: &mut DbExec<'_>,
    scope: Id,
    user: Id,
) -> Result<Option<PinScope>, StoreError> {
    let mut board_query = exec.sql();
    board_query
        .push("SELECT board_id, owner_id, standalone, everyone_role FROM boards WHERE ")
        .where_space()
        .push("board_id = ")
        .bind(scope);
    if let Some(board) = exec.fetch_optional(board_query).await? {
        if !board_row_reads(exec, &board, user).await? {
            return Ok(None);
        }
        return Ok(Some(PinScope::Board));
    }
    if !bot_library_usable(exec, scope, user).await? {
        return Ok(None);
    }
    Ok(Some(PinScope::Bot))
}

/// Per-cleanup memo shared across one `prune_pin_rows` pass.
///
/// A cleanup pass usually evaluates many pins that name the same scope, User,
/// Page, File, or container. Memoizing those reads here turns the old per-pin
/// lookup storm into one lookup per distinct key, while keeping the
/// authoritative visibility rules in the helpers below.
#[derive(Default)]
struct PinVisibilityCache {
    scopes: HashMap<(Id, Id), Option<PinScope>>,
    pages: HashMap<Id, Option<PageLibraryItem>>,
    files: HashMap<Id, Option<FileLibraryItem>>,
    groups: HashMap<(Id, Id), bool>,
    boards: HashMap<(Id, Id), bool>,
    containers: HashMap<(Id, Id), bool>,
}

impl PinVisibilityCache {
    async fn scope(
        &mut self,
        exec: &mut DbExec<'_>,
        scope: Id,
        user: Id,
    ) -> Result<Option<PinScope>, StoreError> {
        let key = (scope, user);
        if let Some(cached) = self.scopes.get(&key) {
            return Ok(*cached);
        }
        let resolved = pin_scope(exec, scope, user).await?;
        self.scopes.insert(key, resolved);
        Ok(resolved)
    }

    async fn page_item(
        &mut self,
        exec: &mut DbExec<'_>,
        page: Id,
    ) -> Result<Option<PageLibraryItem>, StoreError> {
        if let Some(cached) = self.pages.get(&page) {
            return Ok(cached.clone());
        }
        let item = page_item(exec, page).await?;
        self.pages.insert(page, item.clone());
        Ok(item)
    }

    async fn file_item(
        &mut self,
        exec: &mut DbExec<'_>,
        file: Id,
    ) -> Result<Option<FileLibraryItem>, StoreError> {
        if let Some(cached) = self.files.get(&file) {
            return Ok(cached.clone());
        }
        let item = file_item(exec, file).await?;
        self.files.insert(file, item.clone());
        Ok(item)
    }

    async fn group_reads(
        &mut self,
        exec: &mut DbExec<'_>,
        group: Id,
        user: Id,
    ) -> Result<bool, StoreError> {
        let key = (group, user);
        if let Some(cached) = self.groups.get(&key) {
            return Ok(*cached);
        }
        let readable = super::auxiliary::group_reads(exec, group, user).await?;
        self.groups.insert(key, readable);
        Ok(readable)
    }

    async fn board_reads(
        &mut self,
        exec: &mut DbExec<'_>,
        board: Id,
        user: Id,
    ) -> Result<bool, StoreError> {
        let key = (board, user);
        if let Some(cached) = self.boards.get(&key) {
            return Ok(*cached);
        }
        let readable = super::auxiliary::board_reads(exec, board, user).await?;
        self.boards.insert(key, readable);
        Ok(readable)
    }

    async fn container_reads(
        &mut self,
        exec: &mut DbExec<'_>,
        chat: Id,
        user: Id,
    ) -> Result<bool, StoreError> {
        let key = (chat, user);
        if let Some(cached) = self.containers.get(&key) {
            return Ok(*cached);
        }
        let readable = super::auxiliary::container_reads(exec, chat, user).await?;
        self.containers.insert(key, readable);
        Ok(readable)
    }

    async fn page_readable(
        &mut self,
        exec: &mut DbExec<'_>,
        page: &PageLibraryItem,
        user: Id,
    ) -> Result<bool, StoreError> {
        if page.owner == user {
            return Ok(true);
        }
        match &page.access {
            PageAccess::OwnerOnly => Ok(false),
            PageAccess::People { users } => Ok(users.contains(&user)),
            PageAccess::Space => Ok(true),
            PageAccess::Group => self.group_reads(exec, page.chat, user).await,
            PageAccess::Board => self.board_reads(exec, page.chat, user).await,
        }
    }

    async fn visible_in(
        &mut self,
        exec: &mut DbExec<'_>,
        pin: &LibraryPinRow,
        scope: PinScope,
    ) -> Result<bool, StoreError> {
        match scope {
            PinScope::Board => match pin.kind {
                LibraryPinKind::Page => {
                    let Some(page) = self.page_item(exec, pin.item).await? else {
                        return Ok(false);
                    };
                    if page.chat != pin.scope {
                        return Ok(false);
                    }
                    self.page_readable(exec, &page, pin.user).await
                }
                LibraryPinKind::File => {
                    let Some(file) = self.file_item(exec, pin.item).await? else {
                        return Ok(false);
                    };
                    if file.chat != pin.scope {
                        return Ok(false);
                    }
                    self.container_reads(exec, file.chat, pin.user).await
                }
            },
            PinScope::Bot => match pin.kind {
                LibraryPinKind::Page => {
                    let Some(page) = self.page_item(exec, pin.item).await? else {
                        return Ok(false);
                    };
                    if page.bot != pin.scope {
                        return Ok(false);
                    }
                    self.page_readable(exec, &page, pin.user).await
                }
                LibraryPinKind::File => {
                    let Some(file) = self.file_item(exec, pin.item).await? else {
                        return Ok(false);
                    };
                    if file.author != Author::Bot(pin.scope) {
                        return Ok(false);
                    }
                    self.container_reads(exec, file.chat, pin.user).await
                }
            },
        }
    }

    async fn visible(
        &mut self,
        exec: &mut DbExec<'_>,
        pin: &LibraryPinRow,
    ) -> Result<bool, StoreError> {
        let Some(scope) = self.scope(exec, pin.scope, pin.user).await? else {
            return Ok(false);
        };
        self.visible_in(exec, pin, scope).await
    }
}

/// Deletes stored pins in bounded tuple batches.
async fn delete_pin_rows(exec: &mut DbExec<'_>, pins: &[LibraryPinRow]) -> Result<u64, StoreError> {
    const DELETE_BATCH: usize = 128;
    let mut deleted = 0;
    for chunk in pins.chunks(DELETE_BATCH) {
        let mut query = exec.sql();
        query
            .push("DELETE FROM library_pins WHERE ")
            .where_space()
            .push("(user_id, scope_id, item_kind, item_id) IN (");
        for (index, pin) in chunk.iter().enumerate() {
            if index > 0 {
                query.push(", ");
            }
            query
                .push("(")
                .bind(pin.user)
                .push(", ")
                .bind(pin.scope)
                .push(", ")
                .bind(pin.kind.as_str())
                .push(", ")
                .bind(pin.item)
                .push(")");
        }
        query.push(")");
        deleted += exec.execute(query).await?;
    }
    Ok(deleted)
}

/// Deletes the stored pins whose item or scope is no longer visible.
async fn prune_pin_rows(
    exec: &mut DbExec<'_>,
    rows: Vec<LibraryPinRow>,
) -> Result<u64, StoreError> {
    let mut cache = PinVisibilityCache::default();
    let mut doomed = Vec::new();
    for pin in rows {
        if !cache.visible(exec, &pin).await? {
            doomed.push(pin);
        }
    }
    delete_pin_rows(exec, &doomed).await
}

/// Releases a User's pins in one Library scope whose item still exists but is
/// no longer visible to them. This is the cap-time backstop for pins written
/// before the revocation cleanup existed.
async fn prune_dead_library_pins_for_scope(
    exec: &mut DbExec<'_>,
    user: Id,
    scope: Id,
) -> Result<u64, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT p.user_id, p.scope_id, p.item_kind, p.item_id FROM library_pins p WHERE ")
        .where_space_of("p")
        .push("p.user_id = ")
        .bind(user)
        .push(" AND p.scope_id = ")
        .bind(scope)
        .push(" AND ((p.item_kind = 'page' AND EXISTS (SELECT 1 FROM pages pg WHERE ")
        .where_space_of("pg")
        .push("pg.page_id = p.item_id)) OR (p.item_kind = 'file' AND EXISTS (SELECT 1 FROM files f WHERE ")
        .where_space_of("f")
        .push("f.file_id = p.item_id)))");
    let rows = fetch_pin_rows(exec, query).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let scope = pin_scope(exec, scope, user).await?;
    let mut cache = PinVisibilityCache::default();
    let mut doomed = Vec::new();
    for pin in rows {
        let visible = match scope {
            Some(scope) => cache.visible_in(exec, &pin, scope).await?,
            None => false,
        };
        if !visible {
            doomed.push(pin);
        }
    }
    delete_pin_rows(exec, &doomed).await
}

/// Cleans pins referencing a Page after its ACL moved away from someone.
pub(crate) async fn prune_invisible_library_pins_for_page(
    exec: &mut DbExec<'_>,
    page: Id,
) -> Result<u64, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT user_id, scope_id, item_kind, item_id FROM library_pins WHERE ")
        .where_space()
        .push("item_kind = 'page' AND item_id = ")
        .bind(page);
    let rows = fetch_pin_rows(exec, query).await?;
    prune_pin_rows(exec, rows).await
}

/// Cleans pins whose item lived in a deleted or changed Group, and pins in the
/// scopes of Bots that belonged to it (`bot_scopes`).
pub(crate) async fn prune_invisible_library_pins_for_group(
    exec: &mut DbExec<'_>,
    group: Id,
    bot_scopes: &[Id],
) -> Result<u64, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT user_id, scope_id, item_kind, item_id FROM library_pins WHERE ")
        .where_space()
        .push("((item_kind = 'page' AND item_id IN (SELECT page_id FROM pages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(group)
        .push(")) OR (item_kind = 'file' AND item_id IN (SELECT file_id FROM files WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(group)
        .push("))");
    if !bot_scopes.is_empty() {
        let scopes: Vec<String> = bot_scopes.iter().map(Id::to_string).collect();
        query.push(" OR scope_id ").in_strings(&scopes);
    }
    query.push(")");
    let rows = fetch_pin_rows(exec, query).await?;
    prune_pin_rows(exec, rows).await
}

/// Cleans pins in a Board's scope or items, and pins in the scopes of Bots that
/// Board granted (`bot_scopes`), after its Grants or existence changed.
pub(crate) async fn prune_invisible_library_pins_for_board(
    exec: &mut DbExec<'_>,
    board: Id,
    bot_scopes: &[Id],
) -> Result<u64, StoreError> {
    let mut query = exec.sql();
    query
        .push("SELECT user_id, scope_id, item_kind, item_id FROM library_pins WHERE ")
        .where_space()
        .push("(scope_id = ")
        .bind(board)
        .push(" OR (item_kind = 'page' AND item_id IN (SELECT page_id FROM pages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(board)
        .push(")) OR (item_kind = 'file' AND item_id IN (SELECT file_id FROM files WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(board)
        .push("))");
    if !bot_scopes.is_empty() {
        let scopes: Vec<String> = bot_scopes.iter().map(Id::to_string).collect();
        query.push(" OR scope_id ").in_strings(&scopes);
    }
    query.push(")");
    let rows = fetch_pin_rows(exec, query).await?;
    prune_pin_rows(exec, rows).await
}

/// Claims a command identifier before an idempotent effect runs.
///
/// Returns `Ok(None)` when this call inserted the claim, or `Ok(Some(record))`
/// when the command was already recorded with a matching fingerprint.
///
/// `actor` is the User who ran the command; the claim writes it with the
/// receipt, and a pre-78 row without one gains it only when its legacy
/// `result["user"]` marker proves the same owner.
pub async fn claim_command(
    exec: &mut DbExec<'_>,
    command_id: Id,
    fingerprint: &str,
    actor: Id,
) -> Result<Option<CommandRecord>, StoreError> {
    if let Some(record) = command(exec, command_id).await? {
        verify_existing_command_actor(command_id, record.actor_id, record.result.as_ref(), actor)?;
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command_id));
        }
        if record.actor_id.is_none() {
            heal_command_actor(exec, command_id, actor).await?;
            return command(exec, command_id).await;
        }
        return Ok(Some(record));
    }
    let mut q = exec.sql();
    q.insert("commands")
        .col("command_id", command_id)
        .col("actor_id", actor)
        .col("fingerprint", fingerprint)
        .col("first_seq", 0_i64)
        .col("last_seq", 0_i64)
        .col("result", None::<&str>)
        .col("created_at", Timestamp::now().as_microseconds())
        .finish();
    exec.execute(q).await?;
    Ok(None)
}

/// Deletes one bounded batch of expired, settled `commands` idempotency
/// receipts.
///
/// Always preserves:
/// - In-flight `claim_command` rows (`result IS NULL AND last_seq = 0`).
/// - Unsettled `running` / `queued` placeholders (`settled != true`).
/// - Receipts referenced by an active (`queued`/`running`/`waiting`) `runs` row.
/// - Legacy pre-v48 `created_at = 0` rows until their `last_seq <= floor_seq`.
pub async fn prune_expired_commands_batch(
    exec: &mut DbExec<'_>,
    cutoff_us: i64,
    floor_seq: Seq,
    limit: i64,
) -> Result<u64, StoreError> {
    if limit <= 0 {
        return Ok(0);
    }
    let floor = floor_seq.as_i64();
    if floor <= 0 && cutoff_us <= 0 {
        return Ok(0);
    }
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "WITH doomed AS ( \
               SELECT c.command_id FROM commands c \
               WHERE ",
        )
        .where_space_of("c");
        push_command_expiry_predicate(&mut q, cutoff_us, floor);
        q.push(
            " AND (c.result IS NOT NULL OR c.last_seq > 0) \
              AND NOT ( \
                CASE WHEN c.result IS NOT NULL AND pg_input_is_valid(c.result, 'jsonb') THEN ( \
                  COALESCE(c.result::jsonb ->> 'status', '') IN ('running', 'queued') \
                  AND NOT COALESCE((c.result::jsonb -> 'settled') = 'true'::jsonb, false) \
                ) ELSE false END \
              ) \
              AND NOT EXISTS ( \
                SELECT 1 FROM runs r \
                WHERE ",
        )
        .where_space_of("r")
        .push(
            "r.status IN ('queued', 'running', 'waiting') \
                  AND r.command_id = c.command_id \
              ) \
              ORDER BY c.created_at ASC, c.command_id ASC \
              LIMIT ",
        )
        .bind(limit)
        .push(
            ") \
             DELETE FROM commands \
             WHERE ",
        )
        .where_space()
        .push("command_id IN (SELECT command_id FROM doomed)");
    } else {
        q.push(
            "WITH doomed AS ( \
               SELECT c.command_id FROM commands c \
               WHERE ",
        );
        push_command_expiry_predicate(&mut q, cutoff_us, floor);
        q.push(
            " AND (c.result IS NOT NULL OR c.last_seq > 0) \
              AND NOT ( \
                CASE WHEN c.result IS NOT NULL AND json_valid(c.result) THEN ( \
                  COALESCE(json_extract(c.result, '$.status'), '') IN ('running', 'queued') \
                  AND COALESCE(json_type(c.result, '$.settled') = 'true', 0) = 0 \
                ) ELSE 0 END \
              ) \
              AND NOT EXISTS ( \
                SELECT 1 FROM runs r \
                WHERE r.status IN ('queued', 'running', 'waiting') \
                  AND r.command_id = c.command_id \
              ) \
              ORDER BY c.created_at ASC, c.command_id ASC \
              LIMIT ",
        )
        .bind(limit)
        .push(
            ") \
             DELETE FROM commands \
             WHERE command_id IN (SELECT command_id FROM doomed)",
        );
    }
    Ok(exec.execute(q).await?)
}

/// Appends the index-friendly `commands_created_at` range predicate for
/// [`prune_expired_commands_batch`].
fn push_command_expiry_predicate(q: &mut crate::db::Sql<'_>, cutoff_us: i64, floor: i64) {
    if floor <= 0 {
        q.push("c.created_at > 0 AND c.created_at < ")
            .bind(cutoff_us);
    } else if cutoff_us > 0 {
        q.push("c.created_at >= 0 AND c.created_at < ")
            .bind(cutoff_us)
            .push(" AND (c.created_at > 0 OR (c.last_seq > 0 AND c.last_seq <= ")
            .bind(floor)
            .push("))");
    } else {
        q.push("c.created_at = 0 AND c.last_seq > 0 AND c.last_seq <= ")
            .bind(floor);
    }
}

/// Settles a command claimed before its effect ran.
pub async fn settle_command(
    exec: &mut DbExec<'_>,
    command_id: Id,
    result: &serde_json::Value,
) -> Result<(), StoreError> {
    let min_reader = crate::projection::writer::read_min_reader_version(exec).await?;
    let actor = if legacy_command_actor_retired(min_reader) {
        None
    } else {
        command_actor_or_legacy(exec, command_id).await?
    };
    let stored = encode_command_result_for_storage_with_min_reader(min_reader, actor, result)?;
    let mut q = exec.sql();
    q.push("UPDATE commands SET result = ")
        .bind(stored)
        .push(" WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(command_id)
        .push(" AND result IS NULL");
    let updated = exec.execute(q).await?;
    if updated == 0 {
        let mut check = exec.sql();
        check
            .push("SELECT 1 FROM commands WHERE ")
            .where_space()
            .push("command_id = ")
            .bind(command_id);
        if exec.fetch_optional(check).await?.is_none() {
            return Err(StoreError::UnclaimedCommand(command_id));
        }
        // Already settled: a repeated settle is harmless.
    }
    Ok(())
}

/// Reads the current sealed values of the named Vault entries.
pub async fn vault_values_for(
    exec: &mut DbExec<'_>,
    entries: &[Id],
) -> Result<HashMap<Id, StoredVaultValue>, StoreError> {
    let entry_ids: Vec<String> = entries.iter().map(Id::to_string).collect();
    let mut values = HashMap::new();
    for batch in batch_chunks(exec.dialect(), &entry_ids) {
        let mut q = exec.sql();
        q.push("SELECT entry, owner, sealed, ciphertext FROM vault_values WHERE ")
            .where_space()
            .push("entry ")
            .in_strings(batch);
        for row in exec.fetch_all(q).await? {
            // One malformed row must not fail the whole batch: the entries
            // that decode still reach the action, and the malformed one is
            // left out as unreadable.
            let parsed = (|| {
                let entry = row.get_str("entry").ok()?.parse::<Id>().ok()?;
                let owner = row.get_str("owner").ok()?.parse::<Id>().ok()?;
                let sealed = row.get_str("sealed").ok()?.parse::<Id>().ok()?;
                let ciphertext = row.get_bytes("ciphertext").ok()?;
                Some((
                    entry,
                    StoredVaultValue {
                        owner,
                        sealed,
                        ciphertext,
                    },
                ))
            })();
            match parsed {
                Some((entry, value)) => {
                    values.insert(entry, value);
                }
                None => tracing::warn!(
                    target: "neha::vault",
                    event = "vault.row.malformed",
                    "skipping a malformed Vault row"
                ),
            }
        }
    }
    Ok(values)
}

/// Returns the provider-native continuation state recorded for one Run step.
pub async fn continuation(
    exec: &mut DbExec<'_>,
    run: Id,
    step: u32,
) -> Result<Option<neha::Continuation>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT protocol, provider, model, state FROM run_continuations WHERE ")
        .where_space()
        .push("run = ")
        .bind(run)
        .push(" AND step = ")
        .bind(i64::from(step));
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let protocol = row.get_str("protocol")?;
    let provider = row.get_str("provider")?;
    let model = row.get_str("model")?;
    let stored = row.get_str("state")?;
    let state =
        serde_json::from_str(&stored).map_err(|_| corrupt("continuation state is not JSON"))?;
    Ok(Some(neha::Continuation {
        protocol,
        provider,
        model,
        state,
    }))
}

/// Upserts or deletes one Run step's continuation state.
pub async fn write_continuation(
    exec: &mut DbExec<'_>,
    write: &ContinuationWrite,
) -> Result<(), StoreError> {
    match &write.continuation {
        Some(state) => {
            let stored =
                serde_json::to_string(&state.state).map_err(|_| corrupt("continuation"))?;
            let mut q = exec.sql();
            q.insert("run_continuations")
                .col("run", write.run)
                .col("step", i64::from(write.step))
                .col("protocol", state.protocol.as_str())
                .col("provider", state.provider.as_str())
                .col("model", state.model.as_str())
                .col("state", stored)
                .finish()
                .on_conflict(&["run", "step"])
                .push(
                    " DO UPDATE SET protocol = excluded.protocol, \
                     provider = excluded.provider, model = excluded.model, state = excluded.state",
                );
            exec.execute(q).await?;
            Ok(())
        }
        None => delete_continuation(exec, write.run, write.step).await,
    }
}

/// Deletes one Run step's continuation state.
pub async fn delete_continuation(
    exec: &mut DbExec<'_>,
    run: Id,
    step: u32,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM run_continuations WHERE ")
        .where_space()
        .push("run = ")
        .bind(run)
        .push(" AND step = ")
        .bind(i64::from(step));
    exec.execute(q).await?;
    Ok(())
}

/// Deletes every continuation row belonging to a finished Run.
pub async fn delete_continuations_for_run(
    exec: &mut DbExec<'_>,
    run: &str,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM run_continuations WHERE ")
        .where_space()
        .push("run = ")
        .bind(run);
    exec.execute(q).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Reasoning & Run metadata
// ---------------------------------------------------------------------------

fn push_bounded_text_expr(q: &mut Sql<'_>) {
    if q.dialect().is_postgres() {
        q.push("CASE WHEN octet_length(text) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_BYTES_I32)))
            .push(" THEN text END AS text");
    } else {
        q.push("CASE WHEN length(CAST(text AS BLOB)) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_BYTES_I32)))
            .push(" THEN text END AS text");
    }
}

fn push_provided_expr(q: &mut Sql<'_>) {
    if q.dialect().is_postgres() {
        q.push("(text IS NOT NULL AND octet_length(text) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_BYTES_I32)))
            .push(") AS provided");
    } else {
        q.push("(text IS NOT NULL AND length(CAST(text AS BLOB)) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_BYTES_I32)))
            .push(") AS provided");
    }
}

fn push_bounded_preview_expr(q: &mut Sql<'_>) {
    if q.dialect().is_postgres() {
        q.push("CASE WHEN char_length(preview) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_PREVIEW_CHARS_I32)))
            .push(" THEN preview ELSE '' END AS preview");
    } else {
        q.push("CASE WHEN length(CAST(preview AS BLOB)) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_PREVIEW_BYTES_I32)))
            .push(" AND instr(preview, char(0)) = 0 AND length(preview) <= ")
            .bind(DbVal::I32(Some(MAX_REASONING_PREVIEW_CHARS_I32)))
            .push(" THEN preview ELSE '' END AS preview");
    }
}

fn push_bounded_text_bytes_expr(q: &mut Sql<'_>) {
    q.push("CASE WHEN text_bytes <= ")
        .bind(DbVal::I32(Some(MAX_REASONING_BYTES_I32)))
        .push(" THEN text_bytes ELSE 0 END AS text_bytes");
}

/// Returns one Run step's stored reasoning text, enforcing byte and preview
/// limits in SQL before decoding.
pub async fn reasoning(
    exec: &mut DbExec<'_>,
    run: Id,
    step: u32,
) -> Result<Option<StoredReasoning>, StoreError> {
    let Ok(step_db) = i32::try_from(step) else {
        return Ok(None);
    };
    let mut q = exec.sql();
    q.push("SELECT ");
    push_bounded_text_expr(&mut q);
    q.push(", ");
    push_bounded_preview_expr(&mut q);
    q.push(", ");
    push_bounded_text_bytes_expr(&mut q);
    q.push(", omitted_bytes, redacted FROM run_reasoning WHERE ")
        .where_space()
        .push("run = ")
        .bind(run)
        .push(" AND step = ")
        .bind(DbVal::I32(Some(step_db)));
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    Ok(Some(StoredReasoning {
        run,
        step,
        row: ReasoningRow::from_stored(
            row.get_opt_str("text")?,
            row.get_str("preview")?,
            row.get_int("text_bytes")?,
            row.get_i64("omitted_bytes")?,
            i64::from(row.get_int_flag("redacted")?),
        )?,
    }))
}

/// Returns reasoning display metadata for the requested steps without selecting
/// the full text column.
pub async fn reasoning_summaries(
    exec: &mut DbExec<'_>,
    run: Id,
    steps: &[u32],
) -> Result<HashMap<u32, ReasoningSummary>, StoreError> {
    let step_vals: Vec<i32> = steps
        .iter()
        .filter_map(|&s| i32::try_from(s).ok())
        .collect();
    let mut summaries = HashMap::new();
    for batch in batch_chunks(exec.dialect(), &step_vals) {
        let mut q = exec.sql();
        q.push("SELECT step, ");
        push_provided_expr(&mut q);
        q.push(", redacted, ");
        push_bounded_preview_expr(&mut q);
        q.push(", ");
        push_bounded_text_bytes_expr(&mut q);
        q.push(", omitted_bytes FROM run_reasoning WHERE ")
            .where_space()
            .push("run = ")
            .bind(run)
            .push(" AND step ")
            .in_i32s(batch);
        for row in exec.fetch_all(q).await? {
            let summary = ReasoningSummary::from_stored(
                row.get_int("step")?,
                row.get_bool("provided")?,
                i64::from(row.get_int_flag("redacted")?),
                row.get_str("preview")?,
                row.get_int("text_bytes")?,
                row.get_i64("omitted_bytes")?,
            )?;
            summaries.insert(summary.step, summary);
        }
    }
    Ok(summaries)
}

/// Returns bounded reasoning text for the requested steps in batches.
pub async fn reasoning_texts(
    exec: &mut DbExec<'_>,
    run: Id,
    steps: &[u32],
) -> Result<HashMap<u32, String>, StoreError> {
    let step_vals: Vec<i32> = steps
        .iter()
        .filter_map(|&s| i32::try_from(s).ok())
        .collect();
    let mut texts = HashMap::new();
    for batch in batch_chunks(exec.dialect(), &step_vals) {
        let mut q = exec.sql();
        q.push("SELECT step, ");
        push_bounded_text_expr(&mut q);
        q.push(" FROM run_reasoning WHERE ")
            .where_space()
            .push("run = ")
            .bind(run)
            .push(" AND step ")
            .in_i32s(batch);
        for row in exec.fetch_all(q).await? {
            let step = u32::try_from(row.get_int("step")?)
                .map_err(|_| corrupt("reasoning step is out of range"))?;
            if let Some(text) = row.get_opt_str("text")? {
                texts.insert(step, text);
            }
        }
    }
    Ok(texts)
}

/// Returns Model metadata and reasoning presence for the requested Runs.
pub async fn run_metadata(
    exec: &mut DbExec<'_>,
    runs: &[Id],
) -> Result<HashMap<Id, StoredRunMetadata>, StoreError> {
    let run_ids: Vec<String> = runs.iter().map(Id::to_string).collect();
    let mut metadata = HashMap::new();
    for batch in batch_chunks(exec.dialect(), &run_ids) {
        let mut q = exec.sql();
        q.push(
            "SELECT run, model_name, thinking_level, \
             EXISTS(SELECT 1 FROM run_reasoning WHERE ",
        )
        .join_space("run_reasoning", "run_metadata")
        .push(
            "run_reasoning.run = run_metadata.run) AS has_reasoning \
             FROM run_metadata WHERE ",
        )
        .where_space()
        .push("run ")
        .in_strings(batch);
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run")?
                .parse::<Id>()
                .map_err(|_| corrupt("run metadata Run id"))?;
            metadata.insert(
                run,
                StoredRunMetadata {
                    run,
                    model_name: row.get_str("model_name")?,
                    thinking_level: thinking_level_from_text(row.get_opt_str("thinking_level")?)?,
                    has_reasoning: row.get_bool("has_reasoning")?,
                },
            );
        }
    }
    Ok(metadata)
}

/// Inserts or replaces one Run step's reasoning row.
pub async fn upsert_reasoning(
    exec: &mut DbExec<'_>,
    run: Id,
    step: u32,
    row: &ReasoningRow,
) -> Result<(), StoreError> {
    let step_db = step_to_i32(step)?;
    let (text_bytes, omitted_bytes) = row.database_counts()?;
    let text_bytes_db = i32::try_from(text_bytes)
        .map_err(|_| corrupt("reasoning text_bytes exceeds the database range"))?;
    let pg = exec.dialect().is_postgres();
    let text = match row.text.as_deref() {
        Some(value) if pg && value.contains('\0') => {
            // 1-byte replacement preserves `text_bytes` and `MAX_REASONING_BYTES`
            // matching `normalize_reasoning_text`.
            DbVal::OwnedText(Some(value.replace('\0', " ")))
        }
        other => DbVal::Text(other),
    };
    let preview = if pg && row.preview.contains('\0') {
        DbVal::OwnedText(Some(row.preview.replace('\0', " ")))
    } else {
        DbVal::Text(Some(row.preview.as_str()))
    };
    let mut q = exec.sql();
    q.insert("run_reasoning")
        .col("run", run)
        .col("step", DbVal::I32(Some(step_db)))
        .col("text", text)
        .col("preview", preview)
        .col("text_bytes", DbVal::I32(Some(text_bytes_db)))
        .col("omitted_bytes", omitted_bytes)
        .col("redacted", DbVal::I32(Some(i32::from(row.redacted))))
        .finish()
        .on_conflict(&["run", "step"])
        .push(
            " DO UPDATE SET text = excluded.text, \
             preview = excluded.preview, text_bytes = excluded.text_bytes, \
             omitted_bytes = excluded.omitted_bytes, redacted = excluded.redacted",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Deletes one Run step's reasoning row.
pub async fn delete_reasoning(exec: &mut DbExec<'_>, run: Id, step: u32) -> Result<(), StoreError> {
    let Ok(step_db) = i32::try_from(step) else {
        return Ok(());
    };
    let mut q = exec.sql();
    q.push("DELETE FROM run_reasoning WHERE ")
        .where_space()
        .push("run = ")
        .bind(run)
        .push(" AND step = ")
        .bind(DbVal::I32(Some(step_db)));
    exec.execute(q).await?;
    Ok(())
}

/// Inserts or replaces one Run's Model metadata row.
pub async fn upsert_run_metadata(
    exec: &mut DbExec<'_>,
    metadata: &RunMetadataWrite,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("run_metadata")
        .col("run", metadata.run)
        .col("model_name", metadata.model_name.as_str())
        .col(
            "thinking_level",
            thinking_level_to_text(metadata.thinking_level)?,
        )
        .finish()
        .on_conflict(&["run"])
        .push(
            " DO UPDATE SET model_name = excluded.model_name, \
             thinking_level = excluded.thinking_level",
        );
    exec.execute(q).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Schema compatibility & restored credential cleanup
// ---------------------------------------------------------------------------

/// Records the oldest reader version the writer declares in `meta`.
#[cfg(any(test, feature = "test-support"))]
pub async fn set_min_reader_version(exec: &mut DbExec<'_>, version: i64) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("meta")
        .col("key", "min_reader_version")
        .col("value", version.to_string())
        .finish()
        .on_conflict(&["key"])
        .push(" DO UPDATE SET value = excluded.value");
    exec.execute(q).await?;
    Ok(())
}

/// Clears every credential that must not survive an offline restore inside the
/// caller's active transaction.
///
/// Clears the 3 live Computer credential tables (`computer_tokens`,
/// `computer_codes`, `computer_tickets`), any of the 5 retired pre-v39
/// identity tables still present in the database, every `p2p_peers` pairing
/// row, every `worker:` secret, and every `automation-webhook:` secret in
/// `space_secrets`.
pub async fn invalidate_restored_credentials_in(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    if exec.dialect().is_postgres() {
        for (_, delete_sql) in LIVE_CREDENTIAL_TABLES {
            let mut q = exec.sql();
            q.push(delete_sql).where_space_only();
            exec.execute(q).await?;
        }
        let retired_names = RETIRED_CREDENTIAL_TABLES.map(|(name, _)| name);
        let existing_retired = existing_tables(exec, &retired_names).await?;
        for (table, delete_sql) in RETIRED_CREDENTIAL_TABLES {
            if existing_retired.contains(table) {
                let mut q = exec.sql();
                q.push(delete_sql).where_space_only();
                exec.execute(q).await?;
            }
        }
    } else {
        let all_names: Vec<&str> = LIVE_CREDENTIAL_TABLES
            .iter()
            .chain(RETIRED_CREDENTIAL_TABLES.iter())
            .map(|(name, _)| *name)
            .collect();
        let existing = existing_tables(exec, &all_names).await?;
        for &(table, delete_sql) in LIVE_CREDENTIAL_TABLES
            .iter()
            .chain(RETIRED_CREDENTIAL_TABLES.iter())
        {
            if existing.contains(table) {
                let mut q = exec.sql();
                q.push(delete_sql);
                exec.execute(q).await?;
            }
        }
    }
    let pairing_names = RESTORED_PAIRING_TABLES.map(|(name, _)| name);
    let existing_pairing = existing_tables(exec, &pairing_names).await?;
    for (table, delete_sql) in RESTORED_PAIRING_TABLES {
        if existing_pairing.contains(table) {
            let mut q = exec.sql();
            q.push(delete_sql).where_space_only();
            exec.execute(q).await?;
        }
    }
    delete_secrets(exec, "worker:").await?;
    delete_secrets(exec, "automation-webhook:").await?;
    Ok(())
}

#[cfg(test)]
mod restore_secret_cleanup_tests {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection as _, SqliteConnection};

    use crate::db::DbExec;

    #[tokio::test]
    async fn restore_drops_automation_webhook_secrets_but_keeps_provider_keys() {
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().in_memory(true))
                .await
                .unwrap();
        crate::schema::migrate(&mut connection).await.unwrap();
        for name in [
            "worker:ephemeral",
            "automation-webhook:space",
            "automation-webhook:work:credential",
            "provider:keep",
        ] {
            sqlx::query(
                "INSERT INTO space_secrets (name, ciphertext, updated_at) VALUES (?, ?, 0)",
            )
            .bind(name)
            .bind(&b"sealed"[..])
            .execute(&mut connection)
            .await
            .unwrap();
        }

        {
            let mut exec = DbExec::Sqlite(&mut connection);
            super::invalidate_restored_credentials_in(&mut exec)
                .await
                .unwrap();
        }

        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT name FROM space_secrets ORDER BY name")
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(remaining, vec!["provider:keep".to_owned()]);
    }
}

#[cfg(test)]
mod pin_prune_tests {
    use neha::id::Id;
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection as _, SqliteConnection};

    use crate::db::DbExec;

    #[tokio::test]
    async fn pruning_invisible_pins_deletes_every_doomed_row_and_keeps_visible_ones() {
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().in_memory(true))
                .await
                .unwrap();
        crate::schema::migrate(&mut connection).await.unwrap();
        let board = Id::new();
        let owner = Id::new();
        let member = Id::new();
        let other_member = Id::new();
        let page = Id::new();
        let bot = Id::new();
        sqlx::query(
            "INSERT INTO boards \
             (board_id, owner_id, name, description, claimants_json, tags_json, created, \
              standalone, everyone_role, archived, canvas_json, deleted_bots_json, failed) \
             VALUES (?, ?, 'Board', NULL, '[]', '[]', 0, 1, NULL, 0, NULL, '[]', 0)",
        )
        .bind(board.to_string())
        .bind(owner.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pages \
             (page_id, chat_id, owner_id, bot_id, title, access, read_only, current_version, \
              media_type, size, sha256, created, updated, seq) \
             VALUES (?, ?, ?, ?, 'Private', '{\"kind\":\"owner_only\"}', 0, 1, \
                     'text/markdown', 0, 'sha', 0, 0, 1)",
        )
        .bind(page.to_string())
        .bind(board.to_string())
        .bind(owner.to_string())
        .bind(bot.to_string())
        .execute(&mut connection)
        .await
        .unwrap();
        for (user, pinned_at) in [(owner, 1), (member, 2), (other_member, 3)] {
            sqlx::query(
                "INSERT INTO library_pins \
                 (user_id, scope_id, item_kind, item_id, pinned_at) VALUES (?, ?, 'page', ?, ?)",
            )
            .bind(user.to_string())
            .bind(board.to_string())
            .bind(page.to_string())
            .bind(pinned_at)
            .execute(&mut connection)
            .await
            .unwrap();
        }

        let deleted = {
            let mut exec = DbExec::Sqlite(&mut connection);
            super::prune_invisible_library_pins_for_page(&mut exec, page)
                .await
                .unwrap()
        };
        assert_eq!(deleted, 2, "both members lose their pin in one batch");
        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT user_id FROM library_pins ORDER BY pinned_at")
                .fetch_all(&mut connection)
                .await
                .unwrap();
        assert_eq!(remaining, vec![owner.to_string()]);
    }
}
