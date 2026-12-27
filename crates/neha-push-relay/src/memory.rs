//! Pure in-memory bounded mailbox used by the standalone `neha-relay` server.
//!
//! Channels and ciphertexts exist only in process memory: a restart drops any
//! unacknowledged backlog (documented in `docs/relay.md`). Quota, inactivity,
//! expiry, and bounded-backlog rules mirror the Host SQL store.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use neha::id::Id;
use subtle::ConstantTimeEq as _;

use crate::protocol::{
    CHANNEL_INACTIVE_NANOS, CreatePushRelayChannel, MAX_CHANNELS_PER_ACCOUNT,
    MAX_MESSAGES_PER_CHANNEL, PushAccepted, PushRelayAuth, PushRelayChannelRecord,
    PushRelayChannelStatus, PushRelayDelete, PushRelayMessage, hash_token, random_token,
    valid_channel_id,
};

struct MemoryChannel {
    owner: String,
    account_id: Id,
    token_hash: [u8; 32],
    created_at: i64,
    last_seen: i64,
    messages: VecDeque<PushRelayMessage>,
}

impl MemoryChannel {
    fn active(&self, now: i64) -> bool {
        self.last_seen > now.saturating_sub(CHANNEL_INACTIVE_NANOS)
    }

    fn record(&self, id: &str) -> PushRelayChannelRecord {
        PushRelayChannelRecord {
            id: id.to_owned(),
            account_id: self.account_id,
            host_session_id: None,
            space_id: None,
            created_at: self.created_at,
            last_seen: self.last_seen,
        }
    }
}

#[derive(Default)]
struct MemoryState {
    channels: HashMap<String, MemoryChannel>,
}

/// A thread-safe in-memory Push Relay mailbox.
#[derive(Default)]
pub struct MemoryPushRelay {
    state: Mutex<MemoryState>,
}

impl MemoryPushRelay {
    /// Creates an empty mailbox.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates one channel for `owner` while enforcing the per-owner quota.
    pub fn create_channel(&self, owner: &str, now: i64) -> CreatePushRelayChannel {
        let cutoff = now.saturating_sub(CHANNEL_INACTIVE_NANOS);
        let mut state = self.lock();
        // Drop channels that have crossed the inactivity window so they free
        // quota and memory, mirroring Host maintenance.
        state
            .channels
            .retain(|_, channel| channel.last_seen > cutoff);
        let active = state
            .channels
            .values()
            .filter(|channel| channel.owner == owner)
            .count();
        if active >= MAX_CHANNELS_PER_ACCOUNT {
            return CreatePushRelayChannel::QuotaExceeded;
        }
        let channel_id = random_token();
        let stream_token = random_token();
        let channel = MemoryChannel {
            owner: owner.to_owned(),
            account_id: Id::new(),
            token_hash: hash_token(&stream_token),
            created_at: now,
            last_seen: now,
            messages: VecDeque::new(),
        };
        state.channels.insert(channel_id.clone(), channel);
        CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        }
    }

    /// Resolves one channel by id and stream token, ignoring idle channels.
    pub fn authenticate_channel(
        &self,
        channel_id: &str,
        stream_token: &str,
        now: i64,
    ) -> Option<PushRelayAuth> {
        if !valid_channel_id(channel_id) || stream_token.is_empty() {
            return None;
        }
        let token_hash = hash_token(stream_token);
        let state = self.lock();
        let channel = state.channels.get(channel_id)?;
        if !channel.active(now) || !bool::from(channel.token_hash.ct_eq(&token_hash)) {
            return None;
        }
        Some(PushRelayAuth {
            id: channel_id.to_owned(),
            account_id: channel.account_id,
            space_id: None,
        })
    }

    /// Returns the channel state, distinguishing missing from inactive.
    pub fn channel_status(&self, channel_id: &str, now: i64) -> PushRelayChannelStatus {
        let state = self.lock();
        let Some(channel) = state.channels.get(channel_id) else {
            return PushRelayChannelStatus::Missing;
        };
        if !channel.active(now) {
            return PushRelayChannelStatus::Inactive;
        }
        PushRelayChannelStatus::Active(channel.record(channel_id))
    }

    /// Stores one ciphertext in a bounded backlog without refreshing activity.
    pub fn enqueue_message(
        &self,
        channel_id: &str,
        payload: &[u8],
        encoding: &str,
        ttl: i64,
        now: i64,
    ) -> PushAccepted {
        let mut state = self.lock();
        let Some(channel) = state.channels.get_mut(channel_id) else {
            return PushAccepted::Gone;
        };
        if !channel.active(now) {
            return PushAccepted::Gone;
        }
        channel.messages.retain(|message| message.expires_at > now);
        let message_id = random_token();
        let expires_at = now.saturating_add(ttl.saturating_mul(1_000_000));
        channel.messages.push_back(PushRelayMessage {
            id: message_id,
            channel_id: channel_id.to_owned(),
            payload: payload.to_vec(),
            encoding: encoding.to_owned(),
            ttl,
            created_at: now,
            expires_at,
        });
        let mut evicted = 0_usize;
        while channel.messages.len() > MAX_MESSAGES_PER_CHANNEL {
            channel.messages.pop_front();
            evicted += 1;
        }
        PushAccepted::Stored { evicted }
    }

    /// Refreshes the activity stamp of live channels and returns how many changed.
    pub fn touch_channels(&self, channel_ids: &[String], now: i64) -> usize {
        let mut state = self.lock();
        let mut updated = 0_usize;
        for channel_id in channel_ids {
            if let Some(channel) = state.channels.get_mut(channel_id)
                && channel.active(now)
            {
                channel.last_seen = now;
                updated += 1;
            }
        }
        updated
    }

    /// Returns unacknowledged, unexpired messages for the named channels,
    /// oldest first, bounded by `limit_per_channel`.
    pub fn messages_for_channels(
        &self,
        channel_ids: &[String],
        now: i64,
        limit_per_channel: usize,
    ) -> Vec<PushRelayMessage> {
        let state = self.lock();
        let mut result = Vec::new();
        for channel_id in channel_ids {
            let Some(channel) = state.channels.get(channel_id) else {
                continue;
            };
            if !channel.active(now) {
                continue;
            }
            let mut messages: Vec<&PushRelayMessage> = channel
                .messages
                .iter()
                .filter(|message| message.expires_at > now)
                .collect();
            messages.sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            for message in messages.into_iter().take(limit_per_channel) {
                result.push(message.clone());
            }
        }
        result.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        result
    }

    /// Removes acknowledged message identifiers across channels; returns the
    /// number of messages removed.
    pub fn ack_batch(&self, batch: &[(String, Vec<String>)]) -> usize {
        let mut state = self.lock();
        let mut removed = 0_usize;
        for (channel_id, message_ids) in batch {
            let Some(channel) = state.channels.get_mut(channel_id) else {
                continue;
            };
            let before = channel.messages.len();
            channel
                .messages
                .retain(|message| !message_ids.iter().any(|id| id == &message.id));
            removed += before.saturating_sub(channel.messages.len());
        }
        removed
    }

    /// Deletes one channel when the capability stream token matches.
    pub fn delete_channel_for_token(
        &self,
        channel_id: &str,
        stream_token: &str,
    ) -> PushRelayDelete {
        let token_hash = hash_token(stream_token);
        let mut state = self.lock();
        let matches = state
            .channels
            .get(channel_id)
            .is_some_and(|channel| bool::from(channel.token_hash.ct_eq(&token_hash)));
        if !matches {
            return PushRelayDelete::NotFound;
        }
        state.channels.remove(channel_id);
        PushRelayDelete::Deleted
    }

    /// Deletes one channel owned by `owner`.
    pub fn delete_channel_for_owner(&self, channel_id: &str, owner: &str) -> PushRelayDelete {
        let mut state = self.lock();
        let matches = state
            .channels
            .get(channel_id)
            .is_some_and(|channel| channel.owner == owner);
        if !matches {
            return PushRelayDelete::NotFound;
        }
        state.channels.remove(channel_id);
        PushRelayDelete::Deleted
    }

    /// Drops channels whose owner is not in `active_owners` and returns the
    /// removed channel identifiers so live streams can be woken and closed.
    pub fn retain_owners(&self, active_owners: &HashSet<String>) -> Vec<String> {
        let mut state = self.lock();
        let mut removed = Vec::new();
        state.channels.retain(|id, channel| {
            if active_owners.contains(&channel.owner) {
                true
            } else {
                removed.push(id.clone());
                false
            }
        });
        removed
    }

    /// Drops inactive channels and expired ciphertexts on remaining channels.
    /// Returns `(removed_channels, removed_messages)`.
    pub fn prune_expired(&self, now: i64) -> (usize, usize) {
        let cutoff = now.saturating_sub(CHANNEL_INACTIVE_NANOS);
        let mut state = self.lock();
        let before_channels = state.channels.len();
        state
            .channels
            .retain(|_, channel| channel.last_seen > cutoff);
        let removed_channels = before_channels.saturating_sub(state.channels.len());
        let mut removed_messages = 0_usize;
        for channel in state.channels.values_mut() {
            let before_messages = channel.messages.len();
            channel.messages.retain(|message| message.expires_at > now);
            removed_messages += before_messages.saturating_sub(channel.messages.len());
        }
        (removed_channels, removed_messages)
    }

    /// Current number of channels held in memory (including inactive ones not
    /// yet pruned), for tests and diagnostics.
    #[must_use]
    pub fn channel_count(&self) -> usize {
        self.lock().channels.len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MemoryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MAX_CHANNELS_PER_ACCOUNT, MAX_MESSAGES_PER_CHANNEL};

    #[test]
    fn channel_quota_is_per_owner_and_ignores_inactive_channels() {
        let store = MemoryPushRelay::new();
        let now = 1_000_000_000_000_i64;
        for _ in 0..MAX_CHANNELS_PER_ACCOUNT {
            assert!(matches!(
                store.create_channel("alice", now),
                CreatePushRelayChannel::Created { .. }
            ));
        }
        assert_eq!(
            store.create_channel("alice", now),
            CreatePushRelayChannel::QuotaExceeded
        );
        assert!(matches!(
            store.create_channel("bob", now),
            CreatePushRelayChannel::Created { .. }
        ));
        // Advance past the inactivity window: old channels no longer count.
        let later = now + CHANNEL_INACTIVE_NANOS + 1;
        assert!(matches!(
            store.create_channel("alice", later),
            CreatePushRelayChannel::Created { .. }
        ));
        assert_eq!(store.channel_count(), 1, "inactive channels were pruned");
    }

    #[test]
    fn push_does_not_refresh_activity_but_stream_touch_does() {
        let store = MemoryPushRelay::new();
        let now = 1_000_000_000_000_i64;
        let CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } = store.create_channel("alice", now)
        else {
            panic!("channel creation must succeed");
        };
        let later = now + CHANNEL_INACTIVE_NANOS / 2;
        assert!(matches!(
            store.enqueue_message(&channel_id, b"ciphertext", "aes128gcm", 60, later),
            PushAccepted::Stored { .. }
        ));
        assert!(matches!(
            store.channel_status(&channel_id, now + CHANNEL_INACTIVE_NANOS + 1),
            PushRelayChannelStatus::Inactive
        ));
        assert_eq!(
            store.authenticate_channel(
                &channel_id,
                &stream_token,
                now + CHANNEL_INACTIVE_NANOS + 1
            ),
            None
        );
        assert_eq!(
            store.touch_channels(std::slice::from_ref(&channel_id), later),
            1,
            "a stream/poll touch refreshes activity"
        );
        assert!(matches!(
            store.channel_status(&channel_id, now + CHANNEL_INACTIVE_NANOS + 1),
            PushRelayChannelStatus::Active(_)
        ));
        assert!(matches!(
            store.enqueue_message(
                &channel_id,
                b"x",
                "aes128gcm",
                60,
                later + CHANNEL_INACTIVE_NANOS + 1
            ),
            PushAccepted::Gone
        ));
    }

    #[test]
    fn backlog_is_bounded_and_ack_and_expiry_remove_only_matching_messages() {
        let store = MemoryPushRelay::new();
        let now = 1_000_000_000_000_i64;
        let CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } = store.create_channel("alice", now)
        else {
            panic!("channel creation must succeed");
        };
        for index in 0..(MAX_MESSAGES_PER_CHANNEL + 3) {
            let payload = format!("m{index}");
            assert!(matches!(
                store.enqueue_message(&channel_id, payload.as_bytes(), "aes128gcm", 60, now),
                PushAccepted::Stored { .. }
            ));
        }
        let messages = store.messages_for_channels(
            std::slice::from_ref(&channel_id),
            now,
            MAX_MESSAGES_PER_CHANNEL,
        );
        assert_eq!(messages.len(), MAX_MESSAGES_PER_CHANNEL);
        let payloads: std::collections::HashSet<String> = messages
            .iter()
            .map(|message| String::from_utf8(message.payload.clone()).expect("utf-8 payload"))
            .collect();
        assert!(!payloads.contains("m0"));
        assert!(!payloads.contains("m2"));
        for index in 3..=(MAX_MESSAGES_PER_CHANNEL + 2) {
            assert!(payloads.contains(&format!("m{index}")));
        }

        let removed = store.ack_batch(&[(channel_id.clone(), vec![messages[0].id.clone()])]);
        assert_eq!(removed, 1);
        let after = store.messages_for_channels(
            std::slice::from_ref(&channel_id),
            now,
            MAX_MESSAGES_PER_CHANNEL,
        );
        assert_eq!(after.len(), MAX_MESSAGES_PER_CHANNEL - 1);
        assert_eq!(
            store
                .messages_for_channels(std::slice::from_ref(&channel_id), now + 60_000_001, 50)
                .len(),
            0,
            "expired messages are filtered"
        );
        assert_eq!(
            store.delete_channel_for_token(&channel_id, "wrong-token"),
            PushRelayDelete::NotFound
        );
        assert_eq!(
            store.delete_channel_for_token(&channel_id, &stream_token),
            PushRelayDelete::Deleted
        );
        assert_eq!(
            store.authenticate_channel(&channel_id, &stream_token, now),
            None
        );
    }

    #[test]
    fn retain_owners_removes_revoked_owners_and_returns_their_channel_ids() {
        let store = MemoryPushRelay::new();
        let now = 1_000_000_000_000_i64;
        let CreatePushRelayChannel::Created {
            channel_id: alice_a,
            ..
        } = store.create_channel("alice", now)
        else {
            panic!("alice channel A");
        };
        let CreatePushRelayChannel::Created {
            channel_id: alice_b,
            ..
        } = store.create_channel("alice", now)
        else {
            panic!("alice channel B");
        };
        let CreatePushRelayChannel::Created {
            channel_id: bob_a,
            stream_token: bob_token,
        } = store.create_channel("bob", now)
        else {
            panic!("bob channel");
        };

        let active: HashSet<String> = ["bob".to_owned()].into_iter().collect();
        let removed: HashSet<String> = store.retain_owners(&active).into_iter().collect();
        assert_eq!(
            removed,
            [alice_a.clone(), alice_b.clone()].into_iter().collect()
        );
        assert_eq!(store.channel_count(), 1);
        assert!(matches!(
            store.channel_status(&alice_a, now),
            PushRelayChannelStatus::Missing
        ));
        assert!(matches!(
            store.channel_status(&alice_b, now),
            PushRelayChannelStatus::Missing
        ));
        assert!(
            store
                .authenticate_channel(&bob_a, &bob_token, now)
                .is_some()
        );
    }

    #[test]
    fn prune_expired_drops_idle_channels_and_expired_ciphertexts() {
        let store = MemoryPushRelay::new();
        let now = 1_000_000_000_000_i64;
        let CreatePushRelayChannel::Created {
            channel_id: idle_id,
            ..
        } = store.create_channel("alice", now)
        else {
            panic!("idle channel");
        };
        let CreatePushRelayChannel::Created {
            channel_id: active_id,
            ..
        } = store.create_channel("bob", now)
        else {
            panic!("active channel");
        };
        assert!(matches!(
            store.enqueue_message(&active_id, b"short", "aes128gcm", 10, now),
            PushAccepted::Stored { .. }
        ));
        assert!(matches!(
            store.enqueue_message(&active_id, b"long", "aes128gcm", 120, now),
            PushAccepted::Stored { .. }
        ));

        // 20s later: both channels still active, only the 10s message expired.
        let after_short = now + 20_000_000;
        assert_eq!(store.prune_expired(after_short), (0, 1));
        assert_eq!(store.channel_count(), 2);
        let remaining = store.messages_for_channels(
            std::slice::from_ref(&active_id),
            after_short,
            MAX_MESSAGES_PER_CHANNEL,
        );
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].payload, b"long");

        // Refresh only active_id before crossing the inactivity window.
        let half = now + CHANNEL_INACTIVE_NANOS / 2;
        assert_eq!(
            store.touch_channels(std::slice::from_ref(&active_id), half),
            1
        );
        let past_inactive = now + CHANNEL_INACTIVE_NANOS + 1;
        assert_eq!(store.prune_expired(past_inactive), (1, 1));
        assert_eq!(store.channel_count(), 1);
        assert!(matches!(
            store.channel_status(&idle_id, past_inactive),
            PushRelayChannelStatus::Missing
        ));
        assert!(matches!(
            store.channel_status(&active_id, past_inactive),
            PushRelayChannelStatus::Active(_)
        ));
    }
}
