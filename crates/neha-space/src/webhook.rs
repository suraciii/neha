//! Credentials and bounded transient state for Webhook Automations.
//!
//! A Webhook Automation is triggered by an external authenticated HTTP request
//! or a local command. Its credential and the small amount of state admission
//! needs (24-hour deduplication, the five-entry FIFO short queue, sliding rate
//! windows, and the monotonic scheduled-at allocator) live beside the Record in
//! the Space's sealed secret store under the `automation-webhook:` prefix, so
//! they inherit the existing master key, KEK rotation, and backup restore
//! cleanup. No secret ever enters the Record, an Event, a Command result, or a
//! Bot's context except for the one plaintext returned when it is issued.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac as _};
use neha::id::Id;
use neha::record::WebhookAuthMode;
use neha::time::Timestamp;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::secrets::{Secrets, SecretsError};

/// Every key this module stores in the Space's sealed secret table starts here.
pub(crate) const WEBHOOK_SECRET_PREFIX: &str = "automation-webhook:";
/// The largest inbound request body the Webhook endpoint accepts, in bytes.
pub(crate) const WEBHOOK_BODY_LIMIT: usize = 64 * 1024;
/// The largest number of deliveries one Automation's short queue holds.
pub(crate) const WEBHOOK_QUEUE_CAPACITY: usize = 5;
/// How long one deduplication entry stays live, in seconds.
///
/// Callers set each entry's `expires_at` from this value; the storage module
/// itself only compares the stored deadline.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const WEBHOOK_DEDUP_TTL_SECS: i64 = 24 * 3600;
/// How long one queued delivery stays deliverable, in seconds.
pub(crate) const WEBHOOK_QUEUE_TTL_SECS: i64 = 24 * 3600;
/// The per-Automation sliding-minute attempt limit.
pub(crate) const WEBHOOK_RATE_PER_MINUTE: usize = 5;
/// The per-Automation sliding-hour attempt limit.
pub(crate) const WEBHOOK_RATE_PER_HOUR: usize = 30;
/// The Space-wide sliding-minute attempt limit.
pub(crate) const WEBHOOK_SPACE_RATE_PER_MINUTE: usize = 60;
/// The longest idempotency key or `webhook-id` the endpoint accepts, in bytes.
pub(crate) const WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN: usize = 128;

/// The largest allowed difference between `webhook-timestamp` and the Space's
/// clock, in seconds.
const WEBHOOK_TIMESTAMP_TOLERANCE_SECS: i64 = 300;
/// The plaintext prefix of a Bearer Webhook token.
const BEARER_TOKEN_PREFIX: &str = "nht_";
/// The prefix of a Standard Webhooks signing secret.
const STANDARD_WEBHOOKS_SECRET_PREFIX: &str = "whsec_";
/// Microseconds in one second.
const MICROS_PER_SECOND: i64 = 1_000_000;
/// Microseconds in one minute.
const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
/// Microseconds in one hour.
const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;

/// The sealed name of one Automation's credential.
pub(crate) fn credential_name(work: Id) -> String {
    format!("{WEBHOOK_SECRET_PREFIX}{work}:credential")
}

/// The sealed name of one Automation's dedup, queue, and rate state.
pub(crate) fn state_name(work: Id) -> String {
    format!("{WEBHOOK_SECRET_PREFIX}{work}:state")
}

/// The sealed name of the Space-wide Webhook rate and queued-work index.
pub(crate) fn space_name() -> String {
    format!("{WEBHOOK_SECRET_PREFIX}space")
}

/// One Automation's sealed Webhook credential.
///
/// A Bearer credential keeps only the lowercase hexadecimal SHA-256 of the
/// `nht_` token; a Standard Webhooks credential keeps the `whsec_` secret
/// itself so it can compute the HMAC. Neither plaintext is ever stored in the
/// Record.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum StoredWebhookCredential {
    /// `Authorization: Bearer nht_<base64url(32 random bytes)>`.
    Bearer {
        /// Lowercase hexadecimal SHA-256 of the full `nht_` token.
        sha256: String,
        /// When this credential was issued or rotated.
        created_at: Timestamp,
    },
    /// Standard Webhooks HMAC-SHA256 signing secret.
    StandardWebhooks {
        /// The full `whsec_<standard base64(32 random bytes)>` secret.
        secret: String,
        /// When this credential was issued or rotated.
        created_at: Timestamp,
    },
}

/// Issues one fresh credential and returns the single plaintext copy.
///
/// The plaintext is the caller's only chance to show the secret; only the
/// returned [`StoredWebhookCredential`] is persisted.
pub(crate) fn issue_credential(
    mode: WebhookAuthMode,
    now: Timestamp,
) -> (StoredWebhookCredential, String) {
    let mut random = [0_u8; 32];
    rand::rng().fill_bytes(&mut random);
    match mode {
        WebhookAuthMode::Bearer => {
            let token = format!("{BEARER_TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(random));
            let credential = StoredWebhookCredential::Bearer {
                sha256: sha256_hex(token.as_bytes()),
                created_at: now,
            };
            (credential, token)
        }
        WebhookAuthMode::StandardWebhooks => {
            let secret = format!(
                "{STANDARD_WEBHOOKS_SECRET_PREFIX}{}",
                STANDARD.encode(random)
            );
            let credential = StoredWebhookCredential::StandardWebhooks {
                secret: secret.clone(),
                created_at: now,
            };
            (credential, secret)
        }
    }
}

impl StoredWebhookCredential {
    /// Returns the authentication mode this credential was issued for.
    pub(crate) fn credential_auth_mode(&self) -> WebhookAuthMode {
        match self {
            Self::Bearer { .. } => WebhookAuthMode::Bearer,
            Self::StandardWebhooks { .. } => WebhookAuthMode::StandardWebhooks,
        }
    }

    /// Checks `Authorization: Bearer <token>` against a Bearer credential.
    ///
    /// The scheme is case-insensitive and the token must not carry extra
    /// whitespace. The presented token is hashed and compared in constant time
    /// with the stored digest.
    pub(crate) fn verify_bearer(&self, authorization: Option<&str>) -> bool {
        let Self::Bearer { sha256, .. } = self else {
            return false;
        };
        let Some(token) = bearer_token(authorization) else {
            return false;
        };
        let presented = sha256_hex(token.as_bytes());
        bool::from(presented.as_bytes().ct_eq(sha256.as_bytes()))
    }

    /// Verifies a Standard Webhooks request's headers and raw body.
    ///
    /// Requires `webhook-id` (non-empty, at most 128 printable ASCII bytes),
    /// `webhook-timestamp` (Unix seconds within 300 seconds of `now`), and
    /// `webhook-signature` (space-separated `v1,<base64>` items). The
    /// HMAC-SHA256 covers `"{id}.{timestamp}.{raw_body}"` and any matching
    /// `v1` item authenticates the request.
    pub(crate) fn verify_standard_webhooks(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        now: Timestamp,
    ) -> Result<(), WebhookAuthError> {
        let Self::StandardWebhooks { secret, .. } = self else {
            return Err(WebhookAuthError::WrongMode);
        };
        let Some(encoded_secret) = secret.strip_prefix(STANDARD_WEBHOOKS_SECRET_PREFIX) else {
            return Err(WebhookAuthError::InvalidSecret);
        };
        let key = STANDARD
            .decode(encoded_secret)
            .map_err(|_| WebhookAuthError::InvalidSecret)?;
        if key.is_empty() {
            return Err(WebhookAuthError::InvalidSecret);
        }

        let id = header_value(headers, "webhook-id").ok_or(WebhookAuthError::MissingHeader)?;
        if id.is_empty()
            || id.len() > WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN
            || !id.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        {
            return Err(WebhookAuthError::InvalidHeader);
        }
        let timestamp =
            header_value(headers, "webhook-timestamp").ok_or(WebhookAuthError::MissingHeader)?;
        let timestamp_secs = timestamp
            .parse::<i64>()
            .map_err(|_| WebhookAuthError::InvalidHeader)?;
        let Some(signed_micros) = timestamp_secs.checked_mul(MICROS_PER_SECOND) else {
            return Err(WebhookAuthError::TimestampOutOfRange);
        };
        let skew = now
            .as_microseconds()
            .saturating_sub(signed_micros)
            .saturating_abs();
        if skew > WEBHOOK_TIMESTAMP_TOLERANCE_SECS * MICROS_PER_SECOND {
            return Err(WebhookAuthError::TimestampOutOfRange);
        }
        let signatures =
            header_value(headers, "webhook-signature").ok_or(WebhookAuthError::MissingHeader)?;
        if signatures.trim().is_empty() {
            return Err(WebhookAuthError::InvalidHeader);
        }

        let mut engine = <Hmac<Sha256> as KeyInit>::new_from_slice(&key)
            .map_err(|_| WebhookAuthError::InvalidSecret)?;
        engine.update(id.as_bytes());
        engine.update(b".");
        engine.update(timestamp.as_bytes());
        engine.update(b".");
        engine.update(body);
        let expected = engine.finalize().into_bytes();

        let mut matched = subtle::Choice::from(0_u8);
        for item in signatures.split_whitespace() {
            // Standard Webhooks allows several signature items and future
            // versions beside `v1`; an item this receiver cannot read is
            // skipped, and the request passes only when some `v1` matches.
            let Some((version, encoded)) = item.split_once(',') else {
                continue;
            };
            if version != "v1" {
                continue;
            }
            let Ok(presented) = STANDARD.decode(encoded) else {
                continue;
            };
            matched |= presented.as_slice().ct_eq(expected.as_slice());
        }
        if bool::from(matched) {
            Ok(())
        } else {
            Err(WebhookAuthError::SignatureMismatch)
        }
    }
}

/// Why a Webhook request did not authenticate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebhookAuthError {
    /// The stored credential belongs to another authentication mode.
    WrongMode,
    /// A required Standard Webhooks header is absent.
    MissingHeader,
    /// A Standard Webhooks header or signature item is malformed.
    InvalidHeader,
    /// `webhook-timestamp` is not an integer or is more than 300 seconds away.
    TimestampOutOfRange,
    /// The stored Standard Webhooks secret cannot be decoded.
    InvalidSecret,
    /// No `v1` signature item matched.
    SignatureMismatch,
}

/// One live Webhook deduplication entry.
///
/// The default entry is already expired, so a partially written entry never
/// deduplicates a delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DedupEntry {
    /// The firing started by the first delivery of this key.
    pub(crate) firing_id: Id,
    /// When that first firing was scheduled.
    pub(crate) scheduled_at: Timestamp,
    /// When this entry stops deduplicating.
    pub(crate) expires_at: Timestamp,
}

impl Default for DedupEntry {
    fn default() -> Self {
        Self {
            firing_id: Id::default(),
            scheduled_at: Timestamp::UNIX_EPOCH,
            expires_at: Timestamp::UNIX_EPOCH,
        }
    }
}

/// One payload waiting in an Automation's short FIFO queue.
///
/// The default delivery is already expired, so a partially written entry is
/// evicted by the next prune instead of being fired.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct QueuedDelivery {
    /// The scheduled time the delivery will fire at.
    pub(crate) scheduled_at: Timestamp,
    /// The firing the delivery will start once admitted.
    pub(crate) firing_id: Id,
    /// The raw UTF-8 payload held until the firing starts.
    pub(crate) payload: Option<String>,
    /// The payload's media type, when it has one.
    pub(crate) content_type: Option<String>,
    /// The delivery's idempotency key, when it has one.
    pub(crate) delivery_id: Option<String>,
    /// When the delivery entered the queue.
    pub(crate) accepted_at: Timestamp,
}

impl Default for QueuedDelivery {
    fn default() -> Self {
        Self {
            scheduled_at: Timestamp::UNIX_EPOCH,
            firing_id: Id::default(),
            payload: None,
            content_type: None,
            delivery_id: None,
            accepted_at: Timestamp::UNIX_EPOCH,
        }
    }
}

/// One Automation's transient Webhook state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WebhookState {
    /// Live deduplication entries keyed by idempotency key.
    pub(crate) dedup: BTreeMap<String, DedupEntry>,
    /// Deliveries waiting behind the active Run, oldest first.
    pub(crate) queue: VecDeque<QueuedDelivery>,
    /// Recent admission attempts for the per-Automation rate windows.
    pub(crate) requests: Vec<Timestamp>,
    /// The last scheduled time handed out, so times stay strictly increasing.
    pub(crate) last_scheduled_at: Option<Timestamp>,
}

impl WebhookState {
    /// Drops stale dedup entries, expired queue items, and attempts older than
    /// one hour, returning the evicted queue items in FIFO order.
    pub(crate) fn prune(&mut self, now: Timestamp) -> Vec<QueuedDelivery> {
        self.dedup.retain(|_, entry| entry.expires_at > now);

        let now_micros = now.as_microseconds();
        let mut evicted = Vec::new();
        let mut kept = VecDeque::with_capacity(self.queue.len());
        while let Some(delivery) = self.queue.pop_front() {
            let expires_at = delivery
                .accepted_at
                .as_microseconds()
                .saturating_add(WEBHOOK_QUEUE_TTL_SECS * MICROS_PER_SECOND);
            if expires_at <= now_micros {
                evicted.push(delivery);
            } else {
                kept.push_back(delivery);
            }
        }
        self.queue = kept;

        prune_attempts(&mut self.requests, now, MICROS_PER_HOUR);
        evicted
    }

    /// Returns the live deduplication entry for `key`, if one is stored.
    pub(crate) fn dedup_for(&self, key: &str) -> Option<&DedupEntry> {
        self.dedup.get(key)
    }

    /// Records one deduplication entry.
    pub(crate) fn insert_dedup(&mut self, key: String, entry: DedupEntry) {
        self.dedup.insert(key, entry);
    }

    /// Drops one deduplication entry.
    pub(crate) fn remove_dedup(&mut self, key: &str) {
        self.dedup.remove(key);
    }

    /// Drops every deduplication entry whose first firing was scheduled for
    /// `scheduled_at`.
    pub(crate) fn remove_dedup_scheduled(&mut self, scheduled_at: Timestamp) {
        self.dedup
            .retain(|_, entry| entry.scheduled_at != scheduled_at);
    }

    /// Returns a scheduled time greater than both `now` and the last one
    /// allocated, and records it.
    ///
    /// A `last_scheduled_at` in the future still advances by one microsecond.
    /// A time that cannot be represented saturates at the last valid value
    /// instead of failing or wrapping.
    pub(crate) fn allocate_scheduled_at(&mut self, now: Timestamp) -> Timestamp {
        let next = match self.last_scheduled_at {
            Some(last) => {
                let stepped = last
                    .as_microseconds()
                    .checked_add(1)
                    .and_then(Timestamp::from_microseconds);
                match stepped {
                    Some(stepped) => now.max(stepped),
                    None => now.max(last),
                }
            }
            None => now,
        };
        self.last_scheduled_at = Some(next);
        next
    }

    /// Counts and records one admission attempt against the sliding windows.
    ///
    /// Refuses with the seconds to wait until a slot frees up when the past
    /// minute already holds five attempts or the past hour already holds
    /// thirty. A refused attempt is not recorded.
    pub(crate) fn check_rate(&mut self, now: Timestamp) -> Result<(), u64> {
        prune_attempts(&mut self.requests, now, MICROS_PER_HOUR);
        let now_micros = now.as_microseconds();
        let minute_retry = window_retry_after(
            &self.requests,
            now_micros,
            MICROS_PER_MINUTE,
            WEBHOOK_RATE_PER_MINUTE,
        );
        let hour_retry = window_retry_after(
            &self.requests,
            now_micros,
            MICROS_PER_HOUR,
            WEBHOOK_RATE_PER_HOUR,
        );
        if let Some(retry_after) = minute_retry.max(hour_retry) {
            return Err(retry_after);
        }
        self.requests.push(now);
        Ok(())
    }

    /// Returns how many deliveries are queued.
    pub(crate) fn queued_count(&self) -> u32 {
        u32::try_from(self.queue.len()).unwrap_or(u32::MAX)
    }

    /// Appends one delivery when the queue still has room.
    pub(crate) fn enqueue(&mut self, delivery: QueuedDelivery) -> bool {
        if self.queue.len() >= WEBHOOK_QUEUE_CAPACITY {
            return false;
        }
        self.queue.push_back(delivery);
        true
    }

    /// Removes and returns the oldest queued delivery.
    pub(crate) fn pop_front(&mut self) -> Option<QueuedDelivery> {
        self.queue.pop_front()
    }

    /// Returns the oldest queued delivery without removing it.
    pub(crate) fn front(&self) -> Option<&QueuedDelivery> {
        self.queue.front()
    }

    /// Removes the first queued delivery scheduled for `scheduled_at`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn remove_scheduled(&mut self, scheduled_at: Timestamp) -> bool {
        let Some(position) = self
            .queue
            .iter()
            .position(|delivery| delivery.scheduled_at == scheduled_at)
        else {
            return false;
        };
        self.queue.remove(position);
        true
    }

    /// Returns whether a queued delivery is scheduled for `scheduled_at`.
    pub(crate) fn queued_scheduled_at(&self, scheduled_at: Timestamp) -> bool {
        self.queue
            .iter()
            .any(|delivery| delivery.scheduled_at == scheduled_at)
    }

    /// Returns whether the queue holds no deliveries.
    pub(crate) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// The Space-wide Webhook rate window and queued-work index.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WebhookSpaceState {
    /// Recent Space-wide attempts for the sliding-minute rate window.
    pub(crate) requests: Vec<Timestamp>,
    /// Automations with at least one queued delivery.
    pub(crate) queued: BTreeSet<Id>,
}

impl WebhookSpaceState {
    /// Counts and records one Space-wide admission attempt.
    ///
    /// Refuses with the seconds to wait when the past minute already holds
    /// sixty attempts. A refused attempt is not recorded.
    pub(crate) fn check_rate(&mut self, now: Timestamp) -> Result<(), u64> {
        prune_attempts(&mut self.requests, now, MICROS_PER_HOUR);
        if let Some(retry_after) = window_retry_after(
            &self.requests,
            now.as_microseconds(),
            MICROS_PER_MINUTE,
            WEBHOOK_SPACE_RATE_PER_MINUTE,
        ) {
            return Err(retry_after);
        }
        self.requests.push(now);
        Ok(())
    }

    /// Records that one Automation currently has queued deliveries.
    pub(crate) fn mark_queued(&mut self, work: Id) {
        self.queued.insert(work);
    }

    /// Clears one Automation from the queued-work index.
    pub(crate) fn clear_queued(&mut self, work: Id) {
        self.queued.remove(&work);
    }

    /// Returns the Automations with queued deliveries in id order.
    pub(crate) fn queued_works(&self) -> Vec<Id> {
        self.queued.iter().copied().collect()
    }
}

/// Loads one Automation's credential, or `None` when it was never issued.
pub(crate) async fn load_credential(
    secrets: &Secrets,
    work: Id,
) -> Result<Option<StoredWebhookCredential>, SecretsError> {
    let Some(text) = secrets.get_named_secret(&credential_name(work)).await? else {
        return Ok(None);
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|_| SecretsError::Corrupt)
}

/// Stores one Automation's credential.
pub(crate) async fn save_credential(
    secrets: &Secrets,
    work: Id,
    credential: &StoredWebhookCredential,
) -> Result<(), SecretsError> {
    let encoded = serde_json::to_string(credential).map_err(|_| SecretsError::Corrupt)?;
    secrets
        .put_named_secret(&credential_name(work), encoded.as_bytes())
        .await
}

/// Loads one Automation's Webhook state, defaulting an absent row.
pub(crate) async fn load_state(secrets: &Secrets, work: Id) -> Result<WebhookState, SecretsError> {
    let Some(text) = secrets.get_named_secret(&state_name(work)).await? else {
        return Ok(WebhookState::default());
    };
    serde_json::from_str(&text).map_err(|_| SecretsError::Corrupt)
}

/// Stores one Automation's Webhook state.
pub(crate) async fn save_state(
    secrets: &Secrets,
    work: Id,
    state: &WebhookState,
) -> Result<(), SecretsError> {
    let encoded = serde_json::to_string(state).map_err(|_| SecretsError::Corrupt)?;
    secrets
        .put_named_secret(&state_name(work), encoded.as_bytes())
        .await
}

/// Loads the Space-wide Webhook state, defaulting an absent row.
pub(crate) async fn load_space_state(secrets: &Secrets) -> Result<WebhookSpaceState, SecretsError> {
    let Some(text) = secrets.get_named_secret(&space_name()).await? else {
        return Ok(WebhookSpaceState::default());
    };
    serde_json::from_str(&text).map_err(|_| SecretsError::Corrupt)
}

/// Stores the Space-wide Webhook state.
pub(crate) async fn save_space_state(
    secrets: &Secrets,
    state: &WebhookSpaceState,
) -> Result<(), SecretsError> {
    let encoded = serde_json::to_string(state).map_err(|_| SecretsError::Corrupt)?;
    secrets
        .put_named_secret(&space_name(), encoded.as_bytes())
        .await
}

/// Removes one Automation's credential, state, and queued-work index entry.
///
/// An unreadable Space state is reported rather than swallowed so a cleanup
/// that could not update the index is visible to its caller.
pub(crate) async fn clear_automation(secrets: &Secrets, work: Id) -> Result<(), SecretsError> {
    secrets.delete_named_secret(&credential_name(work)).await?;
    secrets.delete_named_secret(&state_name(work)).await?;
    let mut space = load_space_state(secrets).await?;
    if space.queued.remove(&work) {
        save_space_state(secrets, &space).await?;
    }
    Ok(())
}

/// Returns whether one Automation has an issued credential, without opening it.
#[cfg(test)]
pub(crate) async fn has_credential(secrets: &Secrets, work: Id) -> Result<bool, SecretsError> {
    secrets.has_named_secret(&credential_name(work)).await
}

/// Parses the token out of `Authorization: Bearer <token>`.
fn bearer_token(authorization: Option<&str>) -> Option<&str> {
    let (scheme, token) = authorization?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || token.trim() != token
        || token.contains(' ')
    {
        return None;
    }
    Some(token)
}

/// Returns one non-empty textual header value.
fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// Returns the lowercase hexadecimal SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

/// Drops recorded attempts that are at least `window_micros` old.
fn prune_attempts(requests: &mut Vec<Timestamp>, now: Timestamp, window_micros: i64) {
    let now_micros = now.as_microseconds();
    requests.retain(|at| now_micros.saturating_sub(at.as_microseconds()) < window_micros);
}

/// Returns the seconds until one slot opens in a sliding window, if it is full.
fn window_retry_after(
    requests: &[Timestamp],
    now_micros: i64,
    window_micros: i64,
    limit: usize,
) -> Option<u64> {
    let mut recent: Vec<i64> = requests
        .iter()
        .map(|at| at.as_microseconds())
        .filter(|at| now_micros.saturating_sub(*at) < window_micros)
        .collect();
    if recent.len() < limit {
        return None;
    }
    recent.sort_unstable();
    // Enough entries must age out to leave `limit - 1`; the last of them is
    // at index `len - limit`.
    let oldest_to_expire = recent[recent.len() - limit];
    let wait_micros = oldest_to_expire
        .saturating_add(window_micros)
        .saturating_sub(now_micros)
        .max(0);
    let wait_seconds = ((wait_micros + MICROS_PER_SECOND - 1) / MICROS_PER_SECOND).max(1);
    Some(u64::try_from(wait_seconds).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use hmac::{Hmac, KeyInit};
    use sha2::Sha256;

    use super::*;
    use crate::home::Home;
    use crate::secrets::{Secrets, SecretsError};

    const NOW_SECS: i64 = 1_735_000_000;

    fn micros(value: i64) -> Timestamp {
        Timestamp::from_microseconds(value).expect("valid timestamp")
    }

    fn secs(value: i64) -> Timestamp {
        micros(value * MICROS_PER_SECOND)
    }

    fn standard_signature(secret: &str, id: &str, timestamp: &str, body: &[u8]) -> String {
        let key = STANDARD
            .decode(
                secret
                    .strip_prefix(STANDARD_WEBHOOKS_SECRET_PREFIX)
                    .expect("whsec_ secret"),
            )
            .expect("base64 key");
        let mut engine = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).unwrap();
        engine.update(id.as_bytes());
        engine.update(b".");
        engine.update(timestamp.as_bytes());
        engine.update(b".");
        engine.update(body);
        format!("v1,{}", STANDARD.encode(engine.finalize().into_bytes()))
    }

    fn signed_headers(id: &str, timestamp: &str, signature: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("webhook-id", HeaderValue::from_str(id).unwrap());
        headers.insert(
            "webhook-timestamp",
            HeaderValue::from_str(timestamp).unwrap(),
        );
        headers.insert(
            "webhook-signature",
            HeaderValue::from_str(signature).unwrap(),
        );
        headers
    }

    fn queued(
        scheduled_at: i64,
        firing_id: Id,
        accepted_at: Timestamp,
        label: &str,
    ) -> QueuedDelivery {
        QueuedDelivery {
            scheduled_at: micros(scheduled_at),
            firing_id,
            payload: Some(format!("payload-{label}")),
            content_type: Some("text/plain".to_owned()),
            delivery_id: Some(format!("delivery-{label}")),
            accepted_at,
        }
    }

    #[test]
    fn protocol_constants_and_names_match_the_contract() {
        assert_eq!(WEBHOOK_SECRET_PREFIX, "automation-webhook:");
        assert_eq!(WEBHOOK_BODY_LIMIT, 64 * 1024);
        assert_eq!(WEBHOOK_QUEUE_CAPACITY, 5);
        assert_eq!(WEBHOOK_DEDUP_TTL_SECS, 24 * 3600);
        assert_eq!(WEBHOOK_QUEUE_TTL_SECS, 24 * 3600);
        assert_eq!(WEBHOOK_RATE_PER_MINUTE, 5);
        assert_eq!(WEBHOOK_RATE_PER_HOUR, 30);
        assert_eq!(WEBHOOK_SPACE_RATE_PER_MINUTE, 60);
        assert_eq!(WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN, 128);

        let work = Id::new();
        assert_eq!(
            credential_name(work),
            format!("{WEBHOOK_SECRET_PREFIX}{work}:credential")
        );
        assert_eq!(
            state_name(work),
            format!("{WEBHOOK_SECRET_PREFIX}{work}:state")
        );
        assert_eq!(space_name(), "automation-webhook:space");
    }

    #[test]
    fn bearer_credentials_verify_only_the_issued_token() {
        let now = secs(NOW_SECS);
        let (credential, token) = issue_credential(WebhookAuthMode::Bearer, now);
        assert!(token.starts_with(BEARER_TOKEN_PREFIX));
        assert_eq!(credential.credential_auth_mode(), WebhookAuthMode::Bearer);
        let StoredWebhookCredential::Bearer { sha256, created_at } = &credential else {
            panic!("a Bearer issue must produce a Bearer credential");
        };
        assert_eq!(created_at, &now);
        assert_eq!(sha256.len(), 64);
        assert!(
            sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_eq!(sha256, &sha256_hex(token.as_bytes()));
        assert!(
            !serde_json::to_string(&credential).unwrap().contains(&token),
            "the plaintext token must never be stored"
        );

        assert!(credential.verify_bearer(Some(&format!("Bearer {token}"))));
        assert!(credential.verify_bearer(Some(&format!("bearer {token}"))));
        assert!(credential.verify_bearer(Some(&format!("BEARER {token}"))));
        assert!(!credential.verify_bearer(None));
        assert!(!credential.verify_bearer(Some(&format!("Bearer {token}x"))));
        assert!(!credential.verify_bearer(Some(&format!("Basic {token}"))));
        assert!(!credential.verify_bearer(Some("Bearer")));
        assert!(!credential.verify_bearer(Some("Bearer ")));
        assert!(!credential.verify_bearer(Some(&format!("Bearer  {token}"))));
        assert!(!credential.verify_bearer(Some(&format!("Bearer {token} "))));
        assert!(!credential.verify_bearer(Some(&format!("Bearer {token} extra"))));
        assert!(!credential.verify_bearer(Some(&token)));

        let (_, second) = issue_credential(WebhookAuthMode::Bearer, now);
        assert_ne!(token, second);
    }

    #[test]
    fn credential_modes_reject_each_other() {
        let now = secs(NOW_SECS);
        let (bearer, _) = issue_credential(WebhookAuthMode::Bearer, now);
        let (standard, secret) = issue_credential(WebhookAuthMode::StandardWebhooks, now);
        assert_eq!(
            standard.credential_auth_mode(),
            WebhookAuthMode::StandardWebhooks
        );

        let headers = HeaderMap::new();
        assert_eq!(
            bearer.verify_standard_webhooks(&headers, b"", now),
            Err(WebhookAuthError::WrongMode)
        );
        assert!(!standard.verify_bearer(Some(&format!("Bearer {secret}"))));
    }

    #[test]
    fn standard_webhooks_accepts_valid_v1_signatures_and_rejects_tampering() {
        let now = secs(NOW_SECS);
        let (credential, secret) = issue_credential(WebhookAuthMode::StandardWebhooks, now);
        assert!(secret.starts_with(STANDARD_WEBHOOKS_SECRET_PREFIX));
        let StoredWebhookCredential::StandardWebhooks {
            secret: stored,
            created_at,
        } = &credential
        else {
            panic!("a Standard Webhooks issue must produce a Standard Webhooks credential");
        };
        assert_eq!(stored, &secret);
        assert_eq!(created_at, &now);

        let id = "msg_123";
        let timestamp = NOW_SECS.to_string();
        let body = br#"{"hello":"world"}"#;
        let signature = standard_signature(&secret, id, &timestamp, body);
        let headers = signed_headers(id, &timestamp, &signature);
        assert_eq!(
            credential.verify_standard_webhooks(&headers, body, now),
            Ok(())
        );

        // A rotated signature list may carry several v1 items; any match passes.
        let other = standard_signature(&secret, id, &timestamp, b"other body");
        let multi = signed_headers(id, &timestamp, &format!("{other} {signature}"));
        assert_eq!(
            credential.verify_standard_webhooks(&multi, body, now),
            Ok(())
        );

        assert_eq!(
            credential.verify_standard_webhooks(&headers, br#"{"hello":"there"}"#, now),
            Err(WebhookAuthError::SignatureMismatch)
        );

        // ±300 seconds is allowed; one second beyond is not.
        for drift in [-300_i64, 300] {
            let drifted = (NOW_SECS + drift).to_string();
            let signature = standard_signature(&secret, id, &drifted, body);
            let headers = signed_headers(id, &drifted, &signature);
            assert_eq!(
                credential.verify_standard_webhooks(&headers, body, now),
                Ok(()),
                "drift {drift} seconds is within tolerance"
            );
        }
        for drift in [-301_i64, 301] {
            let drifted = (NOW_SECS + drift).to_string();
            let signature = standard_signature(&secret, id, &drifted, body);
            let headers = signed_headers(id, &drifted, &signature);
            assert_eq!(
                credential.verify_standard_webhooks(&headers, body, now),
                Err(WebhookAuthError::TimestampOutOfRange),
                "drift {drift} seconds is outside tolerance"
            );
        }
    }

    #[test]
    fn standard_webhooks_rejects_missing_and_malformed_headers() {
        let now = secs(NOW_SECS);
        let (credential, secret) = issue_credential(WebhookAuthMode::StandardWebhooks, now);
        let id = "msg_123";
        let timestamp = NOW_SECS.to_string();
        let body = b"payload";
        let signature = standard_signature(&secret, id, &timestamp, body);
        let headers = signed_headers(id, &timestamp, &signature);
        assert_eq!(
            credential.verify_standard_webhooks(&headers, body, now),
            Ok(())
        );

        for missing in ["webhook-id", "webhook-timestamp", "webhook-signature"] {
            let mut partial = headers.clone();
            partial.remove(missing);
            assert_eq!(
                credential.verify_standard_webhooks(&partial, body, now),
                Err(WebhookAuthError::MissingHeader),
                "missing {missing}"
            );
        }

        let empty_id = signed_headers("", &timestamp, &signature);
        assert_eq!(
            credential.verify_standard_webhooks(&empty_id, body, now),
            Err(WebhookAuthError::InvalidHeader)
        );
        let oversized_id = "a".repeat(WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN + 1);
        let oversized_signature = standard_signature(&secret, &oversized_id, &timestamp, body);
        let oversized = signed_headers(&oversized_id, &timestamp, &oversized_signature);
        assert_eq!(
            credential.verify_standard_webhooks(&oversized, body, now),
            Err(WebhookAuthError::InvalidHeader)
        );
        let latest_id = "a".repeat(WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN);
        let latest_signature = standard_signature(&secret, &latest_id, &timestamp, body);
        let latest = signed_headers(&latest_id, &timestamp, &latest_signature);
        assert_eq!(
            credential.verify_standard_webhooks(&latest, body, now),
            Ok(())
        );

        let bad_timestamp = signed_headers(id, "not-a-timestamp", &signature);
        assert_eq!(
            credential.verify_standard_webhooks(&bad_timestamp, body, now),
            Err(WebhookAuthError::InvalidHeader)
        );
        let empty_signature = signed_headers(id, &timestamp, "");
        assert_eq!(
            credential.verify_standard_webhooks(&empty_signature, body, now),
            Err(WebhookAuthError::InvalidHeader)
        );
        let unknown_version = signed_headers(id, &timestamp, &signature.replacen("v1,", "v2,", 1));
        assert_eq!(
            credential.verify_standard_webhooks(&unknown_version, body, now),
            Err(WebhookAuthError::SignatureMismatch)
        );
        let mixed_versions = signed_headers(id, &timestamp, &format!("v2,ignored {}", signature));
        assert_eq!(
            credential.verify_standard_webhooks(&mixed_versions, body, now),
            Ok(())
        );
        let malformed = signed_headers(id, &timestamp, "v1,not-base64!!");
        assert_eq!(
            credential.verify_standard_webhooks(&malformed, body, now),
            Err(WebhookAuthError::SignatureMismatch)
        );
        let without_comma = signed_headers(id, &timestamp, "v1");
        assert_eq!(
            credential.verify_standard_webhooks(&without_comma, body, now),
            Err(WebhookAuthError::SignatureMismatch)
        );
    }

    #[test]
    fn prune_drops_expired_dedup_entries_and_keeps_live_ones() {
        let now = secs(1_000);
        let mut state = WebhookState::default();
        let live = DedupEntry {
            firing_id: Id::new(),
            scheduled_at: now,
            expires_at: micros(now.as_microseconds() + 1),
        };
        let expired = DedupEntry {
            firing_id: Id::new(),
            scheduled_at: now,
            expires_at: now,
        };
        state.insert_dedup("live".to_owned(), live.clone());
        state.insert_dedup("expired".to_owned(), expired);

        assert!(state.prune(now).is_empty());
        assert!(state.dedup_for("expired").is_none());
        assert_eq!(state.dedup_for("live"), Some(&live));

        state.remove_dedup("live");
        assert!(state.dedup_for("live").is_none());
        assert!(state.prune(micros(now.as_microseconds() + 1)).is_empty());
        assert!(state.dedup_for("live").is_none());
    }

    #[test]
    fn dedup_entries_and_queued_deliveries_are_found_by_scheduled_time() {
        let now = secs(2_000);
        let mut state = WebhookState::default();
        let first = now;
        let second = micros(now.as_microseconds() + 1);
        for (key, scheduled_at) in [("a", first), ("b", second), ("c", first)] {
            state.insert_dedup(
                key.to_owned(),
                DedupEntry {
                    firing_id: Id::new(),
                    scheduled_at,
                    expires_at: micros(now.as_microseconds() + 60 * MICROS_PER_SECOND),
                },
            );
        }
        state.remove_dedup_scheduled(first);
        assert!(state.dedup_for("a").is_none());
        assert!(state.dedup_for("c").is_none());
        assert!(state.dedup_for("b").is_some());

        assert!(!state.queued_scheduled_at(first));
        assert!(state.enqueue(queued(second.as_microseconds(), Id::new(), now, "second")));
        assert!(state.queued_scheduled_at(second));
        assert!(!state.queued_scheduled_at(first));
        assert!(state.remove_scheduled(second));
        assert!(!state.queued_scheduled_at(second));
    }

    #[test]
    fn queue_holds_five_deliveries_in_fifo_order() {
        let accepted = secs(10_000);
        let mut state = WebhookState::default();
        let mut firings = Vec::new();
        for index in 0..WEBHOOK_QUEUE_CAPACITY {
            let firing_id = Id::new();
            firings.push(firing_id);
            let item = queued(
                accepted.as_microseconds() + index as i64,
                firing_id,
                accepted,
                &index.to_string(),
            );
            assert!(state.enqueue(item));
        }
        assert_eq!(state.queued_count(), 5);
        assert_eq!(
            state.front().map(|delivery| delivery.firing_id),
            Some(firings[0])
        );

        let overflow = queued(
            accepted.as_microseconds() + 100,
            Id::new(),
            accepted,
            "overflow",
        );
        assert!(!state.enqueue(overflow));
        assert_eq!(state.queued_count(), 5);

        for firing_id in &firings {
            let popped = state.pop_front().expect("queued delivery");
            assert_eq!(popped.firing_id, *firing_id);
        }
        assert!(state.pop_front().is_none());
        assert!(state.is_empty());
        assert_eq!(state.queued_count(), 0);
    }

    #[test]
    fn prune_evicts_queued_deliveries_accepted_at_least_a_day_ago() {
        let start = secs(20_000);
        let ttl_micros = WEBHOOK_QUEUE_TTL_SECS * MICROS_PER_SECOND;
        let mut state = WebhookState::default();
        let early_one = Id::new();
        let early_two = Id::new();
        let late = Id::new();
        assert!(state.enqueue(queued(1, early_one, start, "early-one")));
        assert!(state.enqueue(queued(2, early_two, start, "early-two")));
        assert!(state.enqueue(queued(
            3,
            late,
            micros(start.as_microseconds() + 3_600 * MICROS_PER_SECOND),
            "late"
        )));

        let just_before = micros(start.as_microseconds() + ttl_micros - 1);
        assert!(state.prune(just_before).is_empty());
        assert_eq!(state.queued_count(), 3);

        let expiry = micros(start.as_microseconds() + ttl_micros);
        let evicted = state.prune(expiry);
        assert_eq!(
            evicted
                .iter()
                .map(|delivery| delivery.firing_id)
                .collect::<Vec<_>>(),
            vec![early_one, early_two]
        );
        assert_eq!(state.queued_count(), 1);
        assert_eq!(state.front().map(|delivery| delivery.firing_id), Some(late));

        // Eviction preserves order, and a scheduled time can be removed early.
        assert!(state.remove_scheduled(micros(3)));
        assert!(!state.remove_scheduled(micros(3)));
        assert!(state.is_empty());
    }

    #[test]
    fn prune_keeps_only_attempts_within_the_past_hour() {
        let now = secs(30_000);
        let mut state = WebhookState {
            requests: vec![
                secs(30_000 - 3_600),
                secs(30_000 - 3_599),
                secs(30_000 - 60),
            ],
            ..WebhookState::default()
        };
        state.prune(now);
        assert_eq!(
            state.requests,
            vec![secs(30_000 - 3_599), secs(30_000 - 60)]
        );
    }

    #[test]
    fn automation_rate_limit_allows_five_per_minute_with_a_sliding_retry() {
        let base = 40_000_i64;
        let mut state = WebhookState::default();
        for _ in 0..WEBHOOK_RATE_PER_MINUTE {
            assert_eq!(state.check_rate(secs(base)), Ok(()));
        }
        // The full minute window is consumed; the oldest attempt leaves at
        // `base + 60`.
        assert_eq!(state.check_rate(secs(base)), Err(60));
        assert_eq!(state.check_rate(secs(base + 59)), Err(1));
        assert_eq!(state.check_rate(secs(base + 60)), Ok(()));

        let mut state = WebhookState::default();
        for offset in [0, 10, 20, 30, 40] {
            assert_eq!(state.check_rate(secs(base + offset)), Ok(()));
        }
        assert_eq!(state.check_rate(secs(base + 50)), Err(10));
        assert_eq!(state.check_rate(secs(base + 59)), Err(1));
        assert_eq!(state.check_rate(secs(base + 60)), Ok(()));
        // The attempt at base + 60 is now the sixth recent one only after the
        // oldest at base + 10 leaves at base + 70.
        assert_eq!(state.check_rate(secs(base + 61)), Err(9));
    }

    #[test]
    fn automation_rate_limit_allows_thirty_per_hour() {
        let start = 100_000_i64;
        let mut state = WebhookState::default();
        for batch in 0..6 {
            for _ in 0..WEBHOOK_RATE_PER_MINUTE {
                assert_eq!(
                    state.check_rate(secs(start + batch * 60)),
                    Ok(()),
                    "batch {batch}"
                );
            }
        }
        // Both windows are full one second later: wait for the hour slot.
        assert_eq!(state.check_rate(secs(start + 301)), Err(3_600 - 301));
        // Once the last minute has also rolled past, the hour window alone
        // decides the wait.
        assert_eq!(state.check_rate(secs(start + 361)), Err(3_600 - 361));
        // When the oldest hour attempt ages out a slot is free again.
        assert_eq!(state.check_rate(secs(start + 3_600)), Ok(()));
    }

    #[test]
    fn allocate_scheduled_at_is_strictly_increasing_and_never_earlier_than_now() {
        let now = secs(50_000);
        let mut state = WebhookState::default();
        assert_eq!(state.allocate_scheduled_at(now), now);
        assert_eq!(
            state.allocate_scheduled_at(now),
            micros(now.as_microseconds() + 1)
        );
        assert_eq!(
            state.allocate_scheduled_at(secs(49_999)),
            micros(now.as_microseconds() + 2)
        );
        let later = micros(now.as_microseconds() + 100);
        assert_eq!(state.allocate_scheduled_at(later), later);
        assert_eq!(
            state.allocate_scheduled_at(later),
            micros(later.as_microseconds() + 1)
        );
        assert_eq!(
            state.last_scheduled_at,
            Some(micros(later.as_microseconds() + 1))
        );
    }

    #[test]
    fn space_rate_limit_allows_sixty_per_minute() {
        let base = 200_000_i64;
        let mut space = WebhookSpaceState::default();
        for _ in 0..WEBHOOK_SPACE_RATE_PER_MINUTE {
            assert_eq!(space.check_rate(secs(base)), Ok(()));
        }
        assert_eq!(space.check_rate(secs(base)), Err(60));
        assert_eq!(space.check_rate(secs(base + 59)), Err(1));
        assert_eq!(space.check_rate(secs(base + 60)), Ok(()));

        let mut space = WebhookSpaceState::default();
        for _ in 0..30 {
            assert_eq!(space.check_rate(secs(base)), Ok(()));
        }
        for _ in 0..30 {
            assert_eq!(space.check_rate(secs(base + 30)), Ok(()));
        }
        assert_eq!(space.check_rate(secs(base + 30)), Err(30));
        assert_eq!(space.check_rate(secs(base + 60)), Ok(()));
    }

    #[test]
    fn space_state_tracks_queued_works_in_order() {
        let mut space = WebhookSpaceState::default();
        let works: Vec<Id> = (0..3).map(|_| Id::new()).collect();
        space.mark_queued(works[2]);
        space.mark_queued(works[0]);
        space.mark_queued(works[1]);
        space.mark_queued(works[0]);

        let mut expected = works.clone();
        expected.sort();
        assert_eq!(space.queued_works(), expected);

        space.clear_queued(works[1]);
        space.clear_queued(works[1]);
        let remaining = space.queued_works();
        assert_eq!(remaining.len(), 2);
        assert!(!remaining.contains(&works[1]));
        assert!(remaining.contains(&works[0]));
        assert!(remaining.contains(&works[2]));
        assert!(remaining.windows(2).all(|pair| pair[0] < pair[1]));

        space.clear_queued(works[0]);
        space.clear_queued(works[2]);
        assert!(space.queued_works().is_empty());
    }

    #[test]
    fn state_deserialization_defaults_missing_fields() {
        let state: WebhookState = serde_json::from_str("{}").unwrap();
        assert_eq!(state, WebhookState::default());
        let space: WebhookSpaceState = serde_json::from_str("{}").unwrap();
        assert_eq!(space, WebhookSpaceState::default());

        let delivery = QueuedDelivery {
            scheduled_at: secs(1),
            firing_id: Id::new(),
            payload: None,
            content_type: None,
            delivery_id: None,
            accepted_at: secs(2),
        };
        let mut encoded = serde_json::to_value(&delivery).unwrap();
        let object = encoded.as_object_mut().unwrap();
        object.remove("payload");
        object.remove("content_type");
        object.remove("delivery_id");
        let decoded: QueuedDelivery = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, delivery);

        // Partially written entries default to an already-expired record so
        // they can never deduplicate or start a firing.
        let empty_entry: DedupEntry = serde_json::from_str("{}").unwrap();
        assert_eq!(empty_entry.scheduled_at, Timestamp::UNIX_EPOCH);
        assert_eq!(empty_entry.expires_at, Timestamp::UNIX_EPOCH);
        let empty_delivery: QueuedDelivery = serde_json::from_str("{}").unwrap();
        assert_eq!(empty_delivery.scheduled_at, Timestamp::UNIX_EPOCH);
        assert_eq!(empty_delivery.accepted_at, Timestamp::UNIX_EPOCH);
        assert!(empty_delivery.payload.is_none());
    }

    #[tokio::test]
    async fn persistence_helpers_round_trip_and_clear_one_automation() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let work = Id::new();
        let other = Id::new();
        let now = secs(NOW_SECS);

        assert!(load_credential(&secrets, work).await.unwrap().is_none());
        assert!(!has_credential(&secrets, work).await.unwrap());
        let empty_state = load_state(&secrets, work).await.unwrap();
        assert_eq!(empty_state, WebhookState::default());
        assert!(
            load_space_state(&secrets)
                .await
                .unwrap()
                .queued_works()
                .is_empty()
        );

        let (credential, token) = issue_credential(WebhookAuthMode::Bearer, now);
        save_credential(&secrets, work, &credential).await.unwrap();
        assert!(has_credential(&secrets, work).await.unwrap());
        assert!(!has_credential(&secrets, other).await.unwrap());
        let loaded = load_credential(&secrets, work).await.unwrap().unwrap();
        assert_eq!(loaded.credential_auth_mode(), WebhookAuthMode::Bearer);
        assert!(loaded.verify_bearer(Some(&format!("Bearer {token}"))));
        assert!(
            !serde_json::to_string(
                &secrets
                    .get_named_secret(&credential_name(work))
                    .await
                    .unwrap()
                    .unwrap()
            )
            .unwrap()
            .contains(&token)
        );

        let mut state = WebhookState::default();
        let scheduled = state.allocate_scheduled_at(now);
        let firing_id = Id::new();
        state.insert_dedup(
            "idem-key".to_owned(),
            DedupEntry {
                firing_id,
                scheduled_at: scheduled,
                expires_at: micros(
                    now.as_microseconds() + WEBHOOK_DEDUP_TTL_SECS * MICROS_PER_SECOND,
                ),
            },
        );
        assert!(state.enqueue(QueuedDelivery {
            scheduled_at: scheduled,
            firing_id,
            payload: Some("payload".to_owned()),
            content_type: Some("application/json".to_owned()),
            delivery_id: Some("idem-key".to_owned()),
            accepted_at: now,
        }));
        save_state(&secrets, work, &state).await.unwrap();
        let loaded_state = load_state(&secrets, work).await.unwrap();
        assert_eq!(
            loaded_state
                .dedup_for("idem-key")
                .map(|entry| entry.firing_id),
            Some(firing_id)
        );
        assert_eq!(loaded_state.queued_count(), 1);
        assert_eq!(loaded_state.last_scheduled_at, Some(scheduled));
        assert_eq!(
            loaded_state
                .front()
                .and_then(|delivery| delivery.payload.as_deref()),
            Some("payload")
        );

        let mut space = WebhookSpaceState::default();
        space.mark_queued(work);
        space.mark_queued(other);
        save_space_state(&secrets, &space).await.unwrap();
        assert_eq!(
            load_space_state(&secrets)
                .await
                .unwrap()
                .queued_works()
                .len(),
            2
        );

        clear_automation(&secrets, work).await.unwrap();
        assert!(!has_credential(&secrets, work).await.unwrap());
        assert!(load_credential(&secrets, work).await.unwrap().is_none());
        assert!(
            secrets
                .get_named_secret(&state_name(work))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            load_state(&secrets, work).await.unwrap(),
            WebhookState::default()
        );
        assert_eq!(
            load_space_state(&secrets).await.unwrap().queued_works(),
            vec![other]
        );
        // Repeating the cleanup is safe and leaves other Automations alone.
        clear_automation(&secrets, work).await.unwrap();
        assert_eq!(
            load_space_state(&secrets).await.unwrap().queued_works(),
            vec![other]
        );
        assert!(!has_credential(&secrets, other).await.unwrap());
    }

    #[tokio::test]
    async fn persisted_corruption_is_reported_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let work = Id::new();

        secrets
            .put_named_secret(&credential_name(work), b"not json")
            .await
            .unwrap();
        assert!(matches!(
            load_credential(&secrets, work).await,
            Err(SecretsError::Corrupt)
        ));

        secrets
            .put_named_secret(&state_name(work), b"{} trailing")
            .await
            .unwrap();
        assert!(matches!(
            load_state(&secrets, work).await,
            Err(SecretsError::Corrupt)
        ));

        secrets
            .put_named_secret(&space_name(), b"not json")
            .await
            .unwrap();
        assert!(matches!(
            load_space_state(&secrets).await,
            Err(SecretsError::Corrupt)
        ));
        // Cleanup reports an unreadable space state instead of swallowing it.
        assert!(matches!(
            clear_automation(&secrets, work).await,
            Err(SecretsError::Corrupt)
        ));
    }
}
