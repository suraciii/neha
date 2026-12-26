//! Built-in Push Relay mailbox persistence on [`HostStore`].
//!
//! Every channel and bounded ciphertext message lives in the Host database so
//! a stateless Host Pod can serve the Push Relay on any replica. Only the
//! channel identifier and the SHA-256 digest of its stream token are stored;
//! the plaintext token is returned once at creation and never persisted.
//!
//! The relay never decrypts a payload: a message is stored byte-for-byte with
//! its `Content-Encoding` and TTL, and the bounded per-channel backlog drops
//! its oldest row past [`MAX_MESSAGES_PER_CHANNEL`]. A channel idle for
//! [`CHANNEL_INACTIVE_NANOS`] stops accepting pushes (`410 Gone`) and is
//! collected by maintenance; deleting a root Session, disabling an Account, or
//! removing a Member from a Space cascades through the same store helpers. A
//! channel created with a Space Session also records its Space and is removed
//! when that Space is deleted, restored, or purged.

use neha::id::Id;
use neha_sql::db::DbExec;

use super::sessions::sqlite_table_exists;
use super::{HostError, HostStore, hash_token, random_token};

/// The largest number of active channels one Account may hold.
pub const MAX_CHANNELS_PER_ACCOUNT: usize = 5;

/// The largest number of unacknowledged ciphertexts one channel retains.
pub const MAX_MESSAGES_PER_CHANNEL: usize = 50;

/// The largest body a Push Relay accepted: 16 KiB.
pub const MAX_PUSH_BODY_BYTES: usize = 16 * 1024;

/// The largest accepted RFC 8030 `TTL` in seconds: 24 hours.
pub const MAX_PUSH_TTL_SECS: u64 = 24 * 60 * 60;

/// How long a channel may stay idle before GC collects it and pushes answer 410.
pub const CHANNEL_INACTIVE_NANOS: i64 = 30 * 24 * 60 * 60 * 1_000_000;

/// The canonical Push Relay endpoint path suffix.
pub const PUSH_PATH_PREFIX: &str = "/push/";

/// The largest credential request body the stream, poll, ack, or delete route
/// reads.
pub const MAX_CREDENTIAL_BODY_BYTES: usize = 16 * 1024;

/// The largest number of channels one stream, poll, or ack may name at once.
pub const MAX_STREAM_CHANNELS: usize = 16;

/// The largest number of message identifiers one channel ack may carry.
pub const MAX_ACK_IDS: usize = 256;

/// Whether `value` has the exact shape of a Push Relay channel identifier.
#[must_use]
pub fn valid_channel_id(value: &str) -> bool {
    neha::routing::is_push_relay_channel_id(value)
}

/// The stored channel metadata a Push Relay route may read.
#[derive(Clone, Debug)]
pub struct PushRelayChannelRecord {
    /// The channel identifier.
    pub id: String,
    /// The Account that owns the channel.
    pub account_id: Id,
    /// The Host Session that created the channel, when one did.
    pub host_session_id: Option<Id>,
    /// The Space that registered the subscription, when one did.
    pub space_id: Option<Id>,
    /// When the channel was created, in Unix microseconds.
    pub created_at: i64,
    /// When the channel last registered activity, in Unix microseconds.
    pub last_seen: i64,
}

/// One stored ciphertext message as the push, stream, and poll routes return it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushRelayMessage {
    /// The message identifier, also the SSE event id.
    pub id: String,
    /// The channel the message belongs to.
    pub channel_id: String,
    /// The exact ciphertext bytes received.
    pub payload: Vec<u8>,
    /// The `Content-Encoding` the push carried.
    pub encoding: String,
    /// The RFC 8030 TTL the push carried, in seconds.
    pub ttl: i64,
    /// When the message was accepted, in Unix microseconds.
    pub created_at: i64,
    /// When the message expires, in Unix microseconds.
    pub expires_at: i64,
}

/// The result of accepting one Push Relay push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushAccepted {
    /// The ciphertext was stored under the channel's bounded backlog.
    Stored {
        /// The number of messages evicted to keep the channel bounded.
        evicted: usize,
    },
    /// The channel does not exist, was collected, or is inactive.
    Gone,
}

/// An authenticated channel credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushRelayAuth {
    /// The channel the token names.
    pub id: String,
    /// The Account that owns the channel.
    pub account_id: Id,
    /// The Space that registered it, when one did.
    pub space_id: Option<Id>,
}

/// The outcome of deleting one channel by identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushRelayDelete {
    /// The channel existed and was removed with its queued messages.
    Deleted,
    /// No such channel exists for that owner or credential.
    NotFound,
}

/// The outcome of creating one Push Relay channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreatePushRelayChannel {
    /// The channel was created; `stream_token` is returned once and never persisted.
    Created {
        /// The public channel identifier.
        channel_id: String,
        /// The plaintext stream token.
        stream_token: String,
    },
    /// The Account already holds the maximum number of active channels.
    QuotaExceeded,
    /// The Account, Session, Space, or Space Membership is no longer active.
    Unauthorized,
}

/// The state of one channel by identifier, before token authentication.
#[derive(Clone, Debug)]
pub enum PushRelayChannelStatus {
    /// The channel exists and its activity is within the retention window.
    Active(PushRelayChannelRecord),
    /// The channel exists but has been idle past the retention window.
    Inactive,
    /// No channel with this identifier exists.
    Missing,
}

fn channel_from_row(row: &neha_sql::db::DbRow) -> Result<PushRelayChannelRecord, HostError> {
    let account_id = row
        .get_str("account_id")?
        .parse()
        .map_err(|_| HostError::Invalid("bad push relay account id".to_owned()))?;
    let host_session_id = row
        .get_opt_str("host_session_id")?
        .map(|value| {
            value
                .parse()
                .map_err(|_| HostError::Invalid("bad push relay session id".to_owned()))
        })
        .transpose()?;
    let space_id = row
        .get_opt_str("space_id")?
        .map(|value| {
            value
                .parse()
                .map_err(|_| HostError::Invalid("bad push relay space id".to_owned()))
        })
        .transpose()?;
    Ok(PushRelayChannelRecord {
        id: row.get_str("id")?,
        account_id,
        host_session_id,
        space_id,
        created_at: row.get_i64("created_at")?,
        last_seen: row.get_i64("last_seen")?,
    })
}

fn message_from_row(row: &neha_sql::db::DbRow) -> Result<PushRelayMessage, HostError> {
    Ok(PushRelayMessage {
        id: row.get_str("id")?,
        channel_id: row.get_str("channel_id")?,
        payload: row.get_bytes("payload")?,
        encoding: row.get_str("encoding")?,
        ttl: row.get_i64("ttl")?,
        created_at: row.get_i64("created_at")?,
        expires_at: row.get_i64("expires_at")?,
    })
}

impl HostStore {
    /// Creates one Push Relay channel for an Account, enforcing the
    /// per-Account bound and re-verifying Account, Session, Space, and
    /// Membership liveness inside the write transaction.
    ///
    /// Returns the channel identifier and the plaintext stream token on
    /// success. The token is never persisted; only its SHA-256 digest is
    /// stored.
    pub async fn create_push_relay_channel(
        &self,
        account: Id,
        host_session_id: Option<Id>,
        space_id: Option<Id>,
        now: i64,
    ) -> Result<CreatePushRelayChannel, HostError> {
        let channel_id = random_token();
        let stream_token = random_token();
        let token_hash = hash_token(&stream_token);
        let mut tx = self.begin_write().await?;
        let outcome = {
            let mut exec = tx.exec();
            let mut lock_account = exec.sql();
            lock_account
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account)
                .push(" AND status = 'active'")
                .for_update();
            let account_active = exec.fetch_optional(lock_account).await?.is_some();

            let session_active = if !account_active {
                false
            } else if let Some(session_id) = host_session_id {
                let mut lock_session = exec.sql();
                lock_session
                    .push("SELECT 1 FROM host_sessions WHERE id = ")
                    .bind(session_id)
                    .push(" AND account_id = ")
                    .bind(account)
                    .for_update();
                exec.fetch_optional(lock_session).await?.is_some()
            } else {
                true
            };

            let space_active = if !session_active {
                false
            } else if let Some(space) = space_id {
                let mut lock_space = exec.sql();
                lock_space
                    .push("SELECT 1 FROM host_spaces WHERE id = ")
                    .bind(space)
                    .push(" AND status = 'active' AND deleted_at IS NULL")
                    .for_update();
                if exec.fetch_optional(lock_space).await?.is_none() {
                    false
                } else {
                    let mut lock_member = exec.sql();
                    lock_member
                        .push("SELECT 1 FROM space_members WHERE space_id = ")
                        .bind(space)
                        .push(" AND account_id = ")
                        .bind(account)
                        .push(" AND left_at IS NULL")
                        .for_update();
                    exec.fetch_optional(lock_member).await?.is_some()
                }
            } else {
                true
            };

            if !space_active {
                CreatePushRelayChannel::Unauthorized
            } else {
                let mut count = exec.sql();
                count
                    .push("SELECT COUNT(*) FROM push_relay_channels WHERE account_id = ")
                    .bind(account)
                    .push(" AND last_seen > ")
                    .bind(now.saturating_sub(CHANNEL_INACTIVE_NANOS));
                let active = exec.fetch_i64(count).await?;
                if usize::try_from(active).unwrap_or(usize::MAX) >= MAX_CHANNELS_PER_ACCOUNT {
                    CreatePushRelayChannel::QuotaExceeded
                } else {
                    let mut insert = exec.sql();
                    insert
                        .push(
                            "INSERT INTO push_relay_channels \
                             (id, account_id, host_session_id, space_id, stream_token_hash, \
                              created_at, last_seen) VALUES (",
                        )
                        .bind(channel_id.as_str())
                        .push(", ")
                        .bind(account)
                        .push(", ")
                        .bind(host_session_id)
                        .push(", ")
                        .bind(space_id)
                        .push(", ")
                        .bind(&token_hash)
                        .push(", ")
                        .bind(now)
                        .push(", ")
                        .bind(now)
                        .push(")");
                    exec.execute(insert).await?;
                    CreatePushRelayChannel::Created {
                        channel_id,
                        stream_token,
                    }
                }
            }
        };
        if matches!(outcome, CreatePushRelayChannel::Created { .. }) {
            tx.commit().await?;
        } else {
            let _ = tx.rollback().await;
        }
        Ok(outcome)
    }

    /// Resolves one channel by identifier and stream token.
    ///
    /// Returns `None` for a missing channel, a wrong token, or a channel whose
    /// `last_seen` is older than the inactivity window.
    pub async fn authenticate_push_relay_channel(
        &self,
        channel_id: &str,
        stream_token: &str,
        now: i64,
    ) -> Result<Option<PushRelayAuth>, HostError> {
        let token_hash = hash_token(stream_token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, space_id FROM push_relay_channels \
             WHERE id = ",
        )
        .bind(channel_id)
        .push(" AND stream_token_hash = ")
        .bind(&token_hash)
        .push(" AND last_seen > ")
        .bind(now.saturating_sub(CHANNEL_INACTIVE_NANOS));
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let space_id = row
            .col_str(2)
            .ok()
            .filter(|value| !value.is_empty())
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| HostError::Invalid("bad push relay space id".to_owned()))
            })
            .transpose()?;
        Ok(Some(PushRelayAuth {
            id: row.col_str(0)?,
            account_id: row
                .col_str(1)?
                .parse()
                .map_err(|_| HostError::Invalid("bad push relay account id".to_owned()))?,
            space_id,
        }))
    }

    /// Returns the state of one channel, distinguishing a collected or idle
    /// channel (`410 Gone`) from one that never existed (`404`).
    pub async fn push_relay_channel_status(
        &self,
        channel_id: &str,
        now: i64,
    ) -> Result<PushRelayChannelStatus, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, host_session_id, space_id, created_at, last_seen \
             FROM push_relay_channels WHERE id = ",
        )
        .bind(channel_id);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(PushRelayChannelStatus::Missing);
        };
        let record = channel_from_row(&row)?;
        if record.last_seen <= now.saturating_sub(CHANNEL_INACTIVE_NANOS) {
            Ok(PushRelayChannelStatus::Inactive)
        } else {
            Ok(PushRelayChannelStatus::Active(record))
        }
    }

    /// Lists one Account's active Push Relay channels, newest first.
    pub async fn list_push_relay_channels(
        &self,
        account: Id,
        now: i64,
    ) -> Result<Vec<PushRelayChannelRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, host_session_id, space_id, created_at, last_seen \
             FROM push_relay_channels WHERE account_id = ",
        )
        .bind(account)
        .push(" AND last_seen > ")
        .bind(now.saturating_sub(CHANNEL_INACTIVE_NANOS))
        .push(" ORDER BY created_at DESC, id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter().map(channel_from_row).collect()
    }

    /// Deletes one channel the named Account owns, with its queued messages.
    pub async fn delete_push_relay_channel_for_account(
        &self,
        channel_id: &str,
        account: Id,
    ) -> Result<PushRelayDelete, HostError> {
        let mut tx = self.begin_write().await?;
        let deleted = {
            let mut exec = tx.exec();
            let mut owned = exec.sql();
            owned
                .push("SELECT 1 FROM push_relay_channels WHERE id = ")
                .bind(channel_id)
                .push(" AND account_id = ")
                .bind(account)
                .for_update();
            if exec.fetch_optional(owned).await?.is_none() {
                false
            } else {
                delete_channel_rows(&mut exec, channel_id).await?;
                true
            }
        };
        if deleted {
            tx.commit().await?;
            Ok(PushRelayDelete::Deleted)
        } else {
            let _ = tx.rollback().await;
            Ok(PushRelayDelete::NotFound)
        }
    }

    /// Deletes one channel authenticated by its stream token.
    pub async fn delete_push_relay_channel_for_token(
        &self,
        channel_id: &str,
        stream_token: &str,
    ) -> Result<PushRelayDelete, HostError> {
        let token_hash = hash_token(stream_token);
        let mut tx = self.begin_write().await?;
        let deleted = {
            let mut exec = tx.exec();
            let mut owned = exec.sql();
            owned
                .push("SELECT 1 FROM push_relay_channels WHERE id = ")
                .bind(channel_id)
                .push(" AND stream_token_hash = ")
                .bind(&token_hash)
                .for_update();
            if exec.fetch_optional(owned).await?.is_none() {
                false
            } else {
                delete_channel_rows(&mut exec, channel_id).await?;
                true
            }
        };
        if deleted {
            tx.commit().await?;
            Ok(PushRelayDelete::Deleted)
        } else {
            let _ = tx.rollback().await;
            Ok(PushRelayDelete::NotFound)
        }
    }

    /// Stores one ciphertext for a channel without touching its activity.
    ///
    /// Only a phone stream or poll refreshes `last_seen`; a Space that keeps
    /// pushing to an abandoned device must not keep the channel alive forever.
    /// Returns [`PushAccepted::Gone`] when the channel is absent or idle past
    /// the inactivity window. Existing expired rows are pruned first, then the
    /// channel is trimmed to [`MAX_MESSAGES_PER_CHANNEL`] oldest-first.
    #[allow(clippy::too_many_arguments)]
    pub async fn enqueue_push_relay_message(
        &self,
        channel_id: &str,
        payload: &[u8],
        encoding: &str,
        ttl: i64,
        now: i64,
    ) -> Result<PushAccepted, HostError> {
        if payload.len() > MAX_PUSH_BODY_BYTES {
            return Err(HostError::Invalid("the push body is too large".to_owned()));
        }
        if !(1..=i64::try_from(MAX_PUSH_TTL_SECS).unwrap_or(i64::MAX)).contains(&ttl) {
            return Err(HostError::Invalid("the TTL is out of range".to_owned()));
        }
        let channel_expires_at = now.saturating_add(ttl.saturating_mul(1_000_000));
        let message_id = random_token();
        let mut tx = self.begin_write().await?;
        let stored = {
            let mut exec = tx.exec();
            let mut channel = exec.sql();
            channel
                .push("SELECT last_seen FROM push_relay_channels WHERE id = ")
                .bind(channel_id)
                .for_update();
            let row = exec.fetch_optional(channel).await?;
            let active = match row {
                Some(row) => row.col_i64(0)? > now.saturating_sub(CHANNEL_INACTIVE_NANOS),
                None => false,
            };
            if !active {
                None
            } else {
                let mut expired = exec.sql();
                expired
                    .push("DELETE FROM push_relay_messages WHERE channel_id = ")
                    .bind(channel_id)
                    .push(" AND expires_at <= ")
                    .bind(now);
                exec.execute(expired).await?;
                let mut insert = exec.sql();
                insert
                    .push(
                        "INSERT INTO push_relay_messages \
                         (id, channel_id, payload, encoding, ttl, created_at, expires_at) \
                         VALUES (",
                    )
                    .bind(message_id.as_str())
                    .push(", ")
                    .bind(channel_id)
                    .push(", ")
                    .bind(payload)
                    .push(", ")
                    .bind(encoding)
                    .push(", ")
                    .bind(ttl)
                    .push(", ")
                    .bind(now)
                    .push(", ")
                    .bind(channel_expires_at)
                    .push(")");
                exec.execute(insert).await?;
                let evicted =
                    prune_channel_messages(&mut exec, channel_id, MAX_MESSAGES_PER_CHANNEL).await?;
                Some(evicted)
            }
        };
        match stored {
            Some(evicted) => {
                tx.commit().await?;
                Ok(PushAccepted::Stored { evicted })
            }
            None => {
                let _ = tx.rollback().await;
                Ok(PushAccepted::Gone)
            }
        }
    }

    /// Returns unacknowledged messages for the given channels, oldest first.
    ///
    /// This is a pure read; stream and poll callers refresh each channel's
    /// `last_seen` through [`Self::touch_push_relay_channels`]. Expired
    /// messages are filtered out by `expires_at > now` on both backends.
    pub async fn push_relay_messages_for_channels(
        &self,
        channels: &[String],
        now: i64,
        limit_per_channel: usize,
    ) -> Result<Vec<PushRelayMessage>, HostError> {
        if channels.is_empty() {
            return Ok(Vec::new());
        }
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut messages = Vec::new();
        for channel in channels {
            let mut q = exec.sql();
            q.push(
                "SELECT id, channel_id, payload, encoding, ttl, created_at, expires_at \
                 FROM push_relay_messages WHERE channel_id = ",
            )
            .bind(channel)
            .push(" AND expires_at > ")
            .bind(now)
            .push(" ORDER BY created_at ASC, id ASC LIMIT ")
            .bind(i64::try_from(limit_per_channel).unwrap_or(i64::MAX));
            let rows = exec.fetch_all(q).await?;
            for row in &rows {
                messages.push(message_from_row(row)?);
            }
        }
        messages.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(messages)
    }

    /// Refreshes the activity stamp of the named live channels and returns how
    /// many channels were updated.
    ///
    /// A channel already past the inactivity window or deleted is not revived
    /// by a late touch; it keeps answering `410 Gone` until maintenance
    /// collects it.
    pub async fn touch_push_relay_channels(
        &self,
        channels: &[String],
        now: i64,
    ) -> Result<usize, HostError> {
        if channels.is_empty() {
            return Ok(0);
        }
        let cutoff = now.saturating_sub(CHANNEL_INACTIVE_NANOS);
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut updated = 0_usize;
            for channel in channels {
                let mut q = exec.sql();
                q.push("UPDATE push_relay_channels SET last_seen = ")
                    .bind(now)
                    .push(" WHERE id = ")
                    .bind(channel)
                    .push(" AND last_seen > ")
                    .bind(cutoff);
                updated += usize::try_from(exec.execute(q).await?).unwrap_or(usize::MAX);
            }
            updated
        };
        tx.commit().await?;
        Ok(updated)
    }

    /// Deletes the acknowledged messages across one or more channels in a single
    /// write transaction, returning how many rows were removed.
    pub async fn ack_push_relay_batch(
        &self,
        items: &[(String, Vec<String>)],
    ) -> Result<usize, HostError> {
        if items.iter().all(|(_, ids)| ids.is_empty()) {
            return Ok(0);
        }
        let mut tx = self.begin_write().await?;
        let removed = {
            let mut exec = tx.exec();
            let mut removed = 0_usize;
            for (channel_id, message_ids) in items {
                for id in message_ids {
                    let mut q = exec.sql();
                    q.push("DELETE FROM push_relay_messages WHERE id = ")
                        .bind(id.as_str())
                        .push(" AND channel_id = ")
                        .bind(channel_id.as_str());
                    removed += usize::try_from(exec.execute(q).await?).unwrap_or(usize::MAX);
                }
            }
            removed
        };
        tx.commit().await?;
        Ok(removed)
    }

    /// Deletes the acknowledged messages of one channel, returning how many
    /// rows were removed.
    pub async fn ack_push_relay_messages(
        &self,
        channel_id: &str,
        message_ids: &[String],
    ) -> Result<usize, HostError> {
        if message_ids.is_empty() {
            return Ok(0);
        }
        self.ack_push_relay_batch(&[(channel_id.to_owned(), message_ids.to_vec())])
            .await
    }

    /// Collects Push Relay channels idle past the window, expired messages,
    /// and messages of deleted channels.
    ///
    /// Returns `(removed_channels, removed_messages)`.
    pub async fn gc_push_relay(&self, now: i64) -> Result<(usize, usize), HostError> {
        let cutoff = now.saturating_sub(CHANNEL_INACTIVE_NANOS);
        let mut tx = self.begin_write().await?;
        let (table_exists, removed_channels, removed_messages) = {
            let mut exec = tx.exec();
            let table_exists = sqlite_table_exists(&mut exec, "push_relay_channels").await?;
            let counts = if !table_exists {
                (0, 0)
            } else {
                let mut stale = exec.sql();
                stale
                    .push("DELETE FROM push_relay_channels WHERE last_seen <= ")
                    .bind(cutoff)
                    .push(" RETURNING id");
                let removed_channels = exec.fetch_all(stale).await?.len();
                let mut orphan_messages = exec.sql();
                orphan_messages
                    .push("DELETE FROM push_relay_messages WHERE expires_at <= ")
                    .bind(now)
                    .push(" OR channel_id NOT IN (SELECT id FROM push_relay_channels)");
                let removed_messages =
                    usize::try_from(exec.execute(orphan_messages).await?).unwrap_or(usize::MAX);
                (removed_channels, removed_messages)
            };
            (table_exists, counts.0, counts.1)
        };
        if !table_exists {
            let _ = tx.rollback().await;
        } else {
            tx.commit().await?;
        }
        Ok((removed_channels, removed_messages))
    }

    /// Notifies other Host Pods that a channel has new ciphertext.
    ///
    /// PostgreSQL uses `NOTIFY neha_push_relay`; SQLite is single-process, so
    /// the local wake fanout is enough and this is a no-op.
    pub async fn notify_push_relay(&self, channel_id: &str) -> Result<(), HostError> {
        #[cfg(feature = "postgres")]
        if let Some(pool) = self.control_pool() {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(crate::control_plane::push_relay::PG_NOTIFY_CHANNEL)
                .bind(channel_id)
                .execute(&pool)
                .await
                .map_err(HostError::Database)?;
        }
        #[cfg(not(feature = "postgres"))]
        let _ = channel_id;
        Ok(())
    }

    /// Collects stale channels and expired messages and refreshes the queued
    /// message gauge.
    pub async fn maintain_push_relay(&self, now: i64) -> Result<(usize, usize), HostError> {
        let removed = self.gc_push_relay(now).await?;
        let queued = self.count_push_relay_queued(now).await?;
        neha_telemetry::metrics::install().push_relay_queued(queued);
        Ok(removed)
    }

    /// Moves one channel's activity stamp back so a test can exercise the
    /// thirty-day inactivity window without waiting.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn expire_push_relay_channel_for_test(
        &self,
        channel_id: &str,
        last_seen: i64,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE push_relay_channels SET last_seen = ")
                .bind(last_seen)
                .push(" WHERE id = ")
                .bind(channel_id);
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Returns the stored SHA-256 digest of one channel's stream token.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn push_relay_channel_token_hash_for_test(
        &self,
        channel_id: &str,
    ) -> Result<Option<Vec<u8>>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT stream_token_hash FROM push_relay_channels WHERE id = ")
            .bind(channel_id);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some(row.col_bytes(0)?))
    }

    /// Counts queued, unexpired Push Relay messages for the telemetry gauge.
    pub async fn count_push_relay_queued(&self, now: i64) -> Result<u64, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        if !sqlite_table_exists(&mut exec, "push_relay_messages").await? {
            return Ok(0);
        }
        let mut q = exec.sql();
        q.push("SELECT COUNT(*) FROM push_relay_messages WHERE expires_at > ")
            .bind(now);
        let count = exec.fetch_i64(q).await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

async fn delete_channel_rows(exec: &mut DbExec<'_>, channel_id: &str) -> Result<(), HostError> {
    let mut messages = exec.sql();
    messages
        .push("DELETE FROM push_relay_messages WHERE channel_id = ")
        .bind(channel_id);
    exec.execute(messages).await?;
    let mut channel = exec.sql();
    channel
        .push("DELETE FROM push_relay_channels WHERE id = ")
        .bind(channel_id);
    exec.execute(channel).await?;
    Ok(())
}

async fn prune_channel_messages(
    exec: &mut DbExec<'_>,
    channel_id: &str,
    limit: usize,
) -> Result<usize, HostError> {
    let mut count = exec.sql();
    count
        .push("SELECT COUNT(*) FROM push_relay_messages WHERE channel_id = ")
        .bind(channel_id);
    let total = usize::try_from(exec.fetch_i64(count).await?).unwrap_or(usize::MAX);
    if total <= limit {
        return Ok(0);
    }
    let excess = total - limit;
    let mut select = exec.sql();
    select
        .push("SELECT id FROM push_relay_messages WHERE channel_id = ")
        .bind(channel_id)
        .push(" ORDER BY created_at ASC, id ASC LIMIT ")
        .bind(i64::try_from(excess).unwrap_or(i64::MAX));
    let rows = exec.fetch_all(select).await?;
    let mut evicted = 0;
    for row in rows {
        let id = row.col_str(0)?;
        let mut delete = exec.sql();
        delete
            .push("DELETE FROM push_relay_messages WHERE id = ")
            .bind(id)
            .push(" AND channel_id = ")
            .bind(channel_id);
        evicted += usize::try_from(exec.execute(delete).await?).unwrap_or(usize::MAX);
    }
    Ok(evicted)
}

/// Deletes every Push Relay channel row an Account or Session set owned.
///
/// Shared by Session revocation, Account disable, and offline recovery so the
/// cascade stays in one place. On SQLite, a physical database from before
/// schema 21 is skipped without creating or migrating it.
async fn delete_push_relay_channels_where(
    exec: &mut DbExec<'_>,
    column: &'static str,
    value: &str,
    extra_column: Option<(&'static str, &str)>,
) -> Result<usize, HostError> {
    if !sqlite_table_exists(exec, "push_relay_channels").await? {
        return Ok(0);
    }
    let mut select = exec.sql();
    select
        .push("SELECT id FROM push_relay_channels WHERE ")
        .push(column)
        .push(" = ")
        .bind(value);
    if let Some((extra, extra_value)) = extra_column {
        select
            .push(" AND ")
            .push(extra)
            .push(" = ")
            .bind(extra_value);
    }
    let ids: Vec<String> = exec
        .fetch_all(select)
        .await?
        .into_iter()
        .map(|row| row.col_str(0))
        .collect::<Result<_, _>>()?;
    let mut removed = 0;
    for channel_id in &ids {
        let mut messages = exec.sql();
        messages
            .push("DELETE FROM push_relay_messages WHERE channel_id = ")
            .bind(channel_id.as_str());
        exec.execute(messages).await?;
        let mut channel = exec.sql();
        channel
            .push("DELETE FROM push_relay_channels WHERE id = ")
            .bind(channel_id.as_str());
        removed += usize::try_from(exec.execute(channel).await?).unwrap_or(usize::MAX);
    }
    Ok(removed)
}

/// Deletes Push Relay channels bound to any of the named root Host Sessions.
pub(crate) async fn delete_push_relay_channels_for_host_sessions<T: std::fmt::Display>(
    exec: &mut DbExec<'_>,
    host_session_ids: &[T],
) -> Result<usize, HostError> {
    if host_session_ids.is_empty() || !sqlite_table_exists(exec, "push_relay_channels").await? {
        return Ok(0);
    }
    let mut removed = 0;
    for session in host_session_ids {
        removed +=
            delete_push_relay_channels_where(exec, "host_session_id", &session.to_string(), None)
                .await?;
    }
    Ok(removed)
}

/// Deletes Push Relay channels owned by one Account.
pub(crate) async fn delete_push_relay_channels_for_account(
    exec: &mut DbExec<'_>,
    account: Id,
) -> Result<usize, HostError> {
    delete_push_relay_channels_where(exec, "account_id", &account.to_string(), None).await
}

/// Deletes Push Relay channels registered by one Space.
pub(crate) async fn delete_push_relay_channels_for_space(
    exec: &mut DbExec<'_>,
    space: Id,
) -> Result<usize, HostError> {
    delete_push_relay_channels_where(exec, "space_id", &space.to_string(), None).await
}

/// Deletes Push Relay channels one Member registered in one Space.
pub(crate) async fn delete_push_relay_channels_for_space_account(
    exec: &mut DbExec<'_>,
    space: Id,
    account: Id,
) -> Result<usize, HostError> {
    delete_push_relay_channels_where(
        exec,
        "space_id",
        &space.to_string(),
        Some(("account_id", &account.to_string())),
    )
    .await
}

/// Deletes Push Relay channels bound to one Host Session inside one Space.
pub(crate) async fn delete_push_relay_channels_for_space_session(
    exec: &mut DbExec<'_>,
    space: Id,
    host_session: Id,
) -> Result<usize, HostError> {
    delete_push_relay_channels_where(
        exec,
        "space_id",
        &space.to_string(),
        Some(("host_session_id", &host_session.to_string())),
    )
    .await
}
