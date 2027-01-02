//! Backend-neutral write DTOs: append requests, the side-table writes and
//! reasoning rows that commit with them, and command receipts.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Event, EventDraft};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;

use super::StoreError;
use super::rows::StoredMemberQuota;
use crate::commit::CommitPlan;

/// A request to append the events of one command.
#[derive(Clone, Debug)]
pub struct AppendRequest {
    /// The command that writes the events.
    pub command: Id,
    /// The User who ran the command, recorded on the receipt so an idempotent
    /// replay is authorized from the column alone. `None` for a system append
    /// (a Run pump, a scheduler) that no User retries.
    pub actor_id: Option<Id>,
    /// A digest of the command's parameters.
    pub fingerprint: String,
    /// The events to append in order.
    pub events: Vec<EventDraft>,
    /// The command's result, once known.
    pub result: Option<serde_json::Value>,
    /// Other commands whose results this append confirms in the same
    /// transaction.
    pub confirmations: Vec<Confirmation>,
    /// Provider-native state to write in the same transaction, when this
    /// append records a Model reply.
    pub continuation: Option<ContinuationWrite>,
    /// Reasoning text to write or remove in the same transaction.
    pub reasoning: Option<ReasoningWrite>,
    /// The Model metadata captured for a Run in the same transaction.
    pub run_metadata: Option<RunMetadataWrite>,
    /// Vault values to write with the events that name them.
    pub vault_writes: Vec<VaultValueWrite>,
    /// Auxiliary secrets to upsert or delete with the events that name them.
    pub secret_writes: Vec<SecretWrite>,
    /// Space quota-policy update to commit with the command's events.
    pub quota_policy_write: Option<QuotaPolicyWrite>,
    /// Thread read marks to advance and clear in the same transaction, used
    /// when archiving a Thread so no old unread reappears on restore.
    pub thread_read_clears: Vec<ThreadReadClear>,
    /// A due deferred wake to claim in the same transaction as its
    /// `RunQueued` event, so the claim and the queued Run commit or roll back
    /// together.
    pub deferred_wake_claim: Option<DeferredWakeClaim>,
    /// An injected event time for schedulers; absent uses the wall clock.
    pub at: Option<neha::time::Timestamp>,
}

/// One Thread read-mark clear that commits with a command's events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadReadClear {
    /// The Group or standalone Board that holds the Thread.
    pub conversation: Id,
    /// The Thread whose read marks advance.
    pub thread: Id,
    /// The cursor every User's read mark reaches.
    pub read_seq: Seq,
}

/// One due deferred wake claimed in the same transaction as its firing event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredWakeClaim {
    /// The Bot that scheduled the wake.
    pub bot: Id,
    /// The Conversation (Chat, Group, or Board) the wake belongs to.
    pub chat: Id,
    /// The Thread inside `chat`, or `None` for a 1:1 Chat.
    pub thread: Option<Id>,
    /// The `due_at` the caller observed when it selected the wake.
    pub expected_due_at: neha::time::Timestamp,
    /// The claim timestamp written as `updated_at`.
    pub now: neha::time::Timestamp,
}

/// One auxiliary secret change that commits with a command's events.
#[derive(Clone, Debug)]
pub enum SecretWrite {
    /// Saves or replaces one sealed auxiliary secret row.
    Upsert {
        /// The stable secret name.
        name: String,
        /// AES-256-GCM `nonce || ciphertext || tag`.
        ciphertext: Vec<u8>,
    },
    /// Removes one auxiliary secret row; an absent row is already clean.
    Delete {
        /// The stable secret name.
        name: String,
    },
    /// Removes every auxiliary secret row whose name starts with `prefix`.
    DeletePrefix {
        /// The exact secret-name prefix.
        prefix: String,
    },
}

/// One targeted update to `space_quota_policy` that commits atomically with
/// a command's events or recorded result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuotaPolicyWrite {
    /// Clears `default_deployment_model` when set, preserving the monthly limit.
    ClearDefaultDeploymentModel {
        /// The update timestamp, in Unix microseconds.
        updated_at: i64,
        /// The User who authored the change.
        updated_by: Option<Id>,
    },
    /// Sets `default_deployment_model`, preserving the monthly limit.
    SetDefaultDeploymentModel {
        /// The selected published Deployment Model.
        model: Id,
        /// The update timestamp, in Unix microseconds.
        updated_at: i64,
        /// The User who authored the change.
        updated_by: Option<Id>,
    },
    /// Sets or clears `default_monthly_limit_micro_usd`, preserving any Deployment default.
    SetDefaultMonthlyLimit {
        /// The monthly limit in micro-USD, or `None` for unlimited.
        monthly_limit_micro_usd: Option<u64>,
        /// The update timestamp, in Unix microseconds.
        updated_at: i64,
        /// The User who authored the change.
        updated_by: Option<Id>,
    },
}

/// One per-Member monthly quota change that commits atomically with a command result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberQuotaWrite {
    /// Upserts one Member's monthly quota override.
    Upsert(StoredMemberQuota),
    /// Removes one Member's override so they inherit the Space default.
    Delete {
        /// The Member whose override is removed.
        user: Id,
    },
}

/// One Vault value change that commits with a command's events.
#[derive(Clone, Debug)]
pub enum VaultValueWrite {
    /// Saves or replaces one entry's current value.
    Upsert {
        /// The entry whose value changes.
        entry: Id,
        /// The User whose Vault owns it.
        owner: Id,
        /// The value generation the record event names.
        sealed: Id,
        /// The AES-256-GCM sealed value.
        ciphertext: Vec<u8>,
    },
    /// Removes one entry's current value; an absent row is already clean.
    Delete {
        /// The entry whose value is removed.
        entry: Id,
    },
}

/// One current Vault value read from SQLite.
#[derive(Clone, Debug)]
pub struct StoredVaultValue {
    /// The User whose Vault owns the entry.
    pub owner: Id,
    /// The generation the stored value belongs to.
    pub sealed: Id,
    /// The AES-256-GCM sealed value.
    pub ciphertext: Vec<u8>,
}

/// Provider-native state recorded beside the Model reply that produced it.
#[derive(Clone, Debug)]
pub struct ContinuationWrite {
    /// The run.
    pub run: Id,
    /// The step.
    pub step: u32,
    /// The state; `None` removes a failed step's stale state.
    pub continuation: Option<neha::Continuation>,
}

/// The most reasoning text stored for one Model reply.
pub const MAX_REASONING_BYTES: usize = 64 * 1024;
/// The most characters a folded reasoning preview carries.
pub const MAX_REASONING_PREVIEW_CHARS: usize = 160;
/// The most items one User may pin in one Library scope.
///
/// [`crate::store::RecordBackend::set_library_pin`] refuses a new pin past this limit and
/// leaves the stored pins unchanged.
pub const MAX_LIBRARY_PINS_PER_SCOPE: usize = 50;

/// One Run step's normalized reasoning text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningRow {
    /// The redacted text; `None` means no plaintext is stored.
    pub text: Option<String>,
    /// A deterministic one-line preview of the first nonempty paragraph.
    pub preview: String,
    /// The stored text's UTF-8 byte length.
    pub text_bytes: u64,
    /// Bytes omitted by the head-and-tail truncation policy.
    pub omitted_bytes: u64,
    /// Whether the Provider explicitly hid the reasoning text.
    pub redacted: bool,
}

impl ReasoningRow {
    pub fn from_stored(
        text: Option<String>,
        preview: String,
        text_bytes: i64,
        omitted_bytes: i64,
        redacted: i64,
    ) -> Result<Self, StoreError> {
        let text_bytes = u64::try_from(text_bytes)
            .map_err(|_| StoreError::Corrupt("reasoning text_bytes is negative".to_owned()))?;
        let omitted_bytes = u64::try_from(omitted_bytes)
            .map_err(|_| StoreError::Corrupt("reasoning omitted_bytes is negative".to_owned()))?;
        validate_reasoning_lengths(text.as_deref(), &preview, text_bytes)?;
        Ok(Self {
            text,
            preview,
            text_bytes,
            omitted_bytes,
            redacted: redacted != 0,
        })
    }

    pub fn database_counts(&self) -> Result<(i64, i64), StoreError> {
        Ok((
            i64::try_from(self.text_bytes).map_err(|_| {
                StoreError::Corrupt("reasoning text_bytes exceeds the database range".to_owned())
            })?,
            i64::try_from(self.omitted_bytes).map_err(|_| {
                StoreError::Corrupt("reasoning omitted_bytes exceeds the database range".to_owned())
            })?,
        ))
    }
}

/// One reasoning write; `None` removes the Run step's previous row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningWrite {
    /// The Run.
    pub run: Id,
    /// The Model reply's step.
    pub step: u32,
    /// The row to upsert, or `None` to delete it.
    pub row: Option<ReasoningRow>,
}

/// The Model metadata captured for one Run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMetadataWrite {
    /// The Run.
    pub run: Id,
    /// The resolved Model name used for the reply.
    pub model_name: String,
    /// The thinking level used for the reply, when one was selected.
    pub thinking_level: Option<ThinkingLevel>,
}

/// One stored reasoning row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredReasoning {
    /// The Run.
    pub run: Id,
    /// The Model reply's step.
    pub step: u32,
    /// The stored row.
    pub row: ReasoningRow,
}

/// A reasoning row's display metadata, without its full text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningSummary {
    /// The Model reply's step.
    pub step: u32,
    /// Whether stored plaintext reasoning is available.
    pub provided: bool,
    /// Whether the Provider explicitly hid the reasoning text.
    pub redacted: bool,
    /// A deterministic one-line preview.
    pub preview: String,
    /// The stored text's UTF-8 byte length.
    pub text_bytes: u64,
    /// Bytes omitted by truncation.
    pub omitted_bytes: u64,
}

impl ReasoningSummary {
    pub fn from_stored(
        step: i64,
        provided: bool,
        redacted: i64,
        preview: String,
        text_bytes: i64,
        omitted_bytes: i64,
    ) -> Result<Self, StoreError> {
        let text_bytes = u64::try_from(text_bytes)
            .map_err(|_| StoreError::Corrupt("reasoning text_bytes is negative".to_owned()))?;
        let omitted_bytes = u64::try_from(omitted_bytes)
            .map_err(|_| StoreError::Corrupt("reasoning omitted_bytes is negative".to_owned()))?;
        validate_reasoning_lengths(None, &preview, text_bytes)?;
        Ok(Self {
            step: u32::try_from(step).map_err(|_| {
                StoreError::Corrupt("reasoning step is outside the u32 range".to_owned())
            })?,
            provided,
            redacted: redacted != 0,
            preview,
            text_bytes,
            omitted_bytes,
        })
    }
}

fn validate_reasoning_lengths(
    text: Option<&str>,
    preview: &str,
    text_bytes: u64,
) -> Result<(), StoreError> {
    if preview.chars().count() > MAX_REASONING_PREVIEW_CHARS {
        return Err(StoreError::Corrupt(
            "reasoning preview exceeds the character limit".to_owned(),
        ));
    }
    if text_bytes > MAX_REASONING_BYTES as u64 {
        return Err(StoreError::Corrupt(
            "reasoning text exceeds the byte limit".to_owned(),
        ));
    }
    if let Some(text) = text {
        let actual = u64::try_from(text.len()).unwrap_or(u64::MAX);
        if actual > MAX_REASONING_BYTES as u64 {
            return Err(StoreError::Corrupt(
                "reasoning text exceeds the byte limit".to_owned(),
            ));
        }
        if actual != text_bytes {
            return Err(StoreError::Corrupt(
                "reasoning text_bytes does not match the stored text".to_owned(),
            ));
        }
    }
    Ok(())
}

/// One Run's stored Model metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRunMetadata {
    /// The Run.
    pub run: Id,
    /// The resolved Model name used for the reply.
    pub model_name: String,
    /// The thinking level used for the reply, when one was selected.
    pub thinking_level: Option<ThinkingLevel>,
    /// Whether any reasoning row exists for the Run.
    pub has_reasoning: bool,
}

pub fn thinking_level_to_text(level: Option<ThinkingLevel>) -> Result<Option<String>, StoreError> {
    level
        .map(|level| {
            let value = serde_json::to_value(level).map_err(|error| {
                StoreError::Corrupt(format!("thinking level cannot be encoded: {error}"))
            })?;
            value.as_str().map(str::to_owned).ok_or_else(|| {
                StoreError::Corrupt("thinking level did not encode as text".to_owned())
            })
        })
        .transpose()
}

pub fn thinking_level_from_text(text: Option<String>) -> Result<Option<ThinkingLevel>, StoreError> {
    // Metadata written by a newer version must not make older Runs unreadable.
    // The unknown level is absent; the Model name and every other row survive.
    Ok(text.and_then(|text| serde_json::from_value(serde_json::Value::String(text)).ok()))
}

/// A result written for another command in the same transaction.
#[derive(Clone, Debug)]
pub struct Confirmation {
    /// The command to confirm.
    pub command: Id,
    /// The result to store.
    pub result: serde_json::Value,
}

/// One Web Push device as the database stores it.
#[derive(Clone, Debug)]
pub struct StoredPushSubscription {
    /// The push service's device endpoint.
    pub endpoint: String,
    /// The Account that registered the device.
    pub account_id: String,
    /// The Session that registered the device, when it has one.
    pub session_id: Option<String>,
    /// The browser's P-256 public key.
    pub p256dh: String,
    /// The browser's authentication secret.
    pub auth: String,
    /// When the device was first registered, in Unix microseconds.
    pub created_at: i64,
}

/// One external chat channel connection as the database stores it.
///
/// This is auxiliary state: the connection is not a Record event, and replay
/// never recreates it. The bot token is not here; it lives in `space_secrets`
/// under a name derived from this row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredChannelConnection {
    /// The connection identifier.
    pub id: Id,
    /// The User who owns the connection.
    pub user_id: Id,
    /// The channel kind, such as `weixin`.
    pub channel_kind: String,
    /// The Bot the connection posts to, when one is chosen.
    pub target_bot_id: Option<Id>,
    /// The external account's bot identity.
    pub external_bot_id: String,
    /// The one external user allowed to write through the connection.
    pub external_user_id: String,
    /// The external API base the login returned.
    pub base_url: String,
    /// The long-poll cursor.
    pub sync_cursor: String,
    /// The last inbound conversation context token.
    pub last_context_token: String,
    /// When the external user last wrote, in Unix microseconds.
    pub last_inbound_at: Option<i64>,
    /// `smart` or `wechat_only`.
    pub sync_mode: String,
    /// `active`, `paused`, `reauth_required`, or `disabled`.
    pub status: String,
    /// Incremented by each login or rebind so a poller reloads its token.
    pub token_generation: i64,
    /// When a paused connection may resume, in Unix microseconds.
    pub paused_until: Option<i64>,
    /// The last failure, as a bounded diagnostic.
    pub last_error: Option<String>,
    /// The Pod that currently long-polls this connection.
    pub poller_pod_id: Option<String>,
    /// The Pod lease expiry, in Unix microseconds.
    pub poller_lease_until: Option<i64>,
    /// When the connection was created, in Unix microseconds.
    pub created_at: i64,
    /// When the row last changed, in Unix microseconds.
    pub updated_at: i64,
}

/// One delivered external channel waiting card, persisted so bare replies
/// survive Space restarts/passivations and Telegram Inline Keyboards can be
/// cleared in place when a card settles on another client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredChannelDeliveredCard {
    /// The connection that received the card.
    pub connection_id: Id,
    /// `approval`, `question`, `credential`, or `takeover`.
    pub card_kind: String,
    /// The card's stable identifier.
    pub card_id: Id,
    /// The Conversation (Chat, Group, or Board) the card belongs to.
    pub chat_id: Id,
    /// Platform message identifier (e.g., Telegram `message_id`) when editable.
    pub external_message_id: Option<String>,
    /// When the card was delivered, in Unix microseconds.
    pub created_at: i64,
}

/// One bounded, desensitized notice skipped while a WeChat 24-hour proactive
/// window was closed, delivered as a single digest when the window reopens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredChannelMissedNotice {
    /// Unique row identifier.
    pub id: Id,
    /// The WeChat connection that skipped delivery.
    pub connection_id: Id,
    /// `result`, `error`, `approval`, `question`, `credential`, `takeover`, or `task`.
    pub kind: String,
    /// Short, desensitized plain-text summary.
    pub summary: String,
    /// When delivery was skipped, in Unix microseconds.
    pub created_at: i64,
}

/// The result of claiming one external channel message for delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboundClaim {
    /// This poller claimed the message and may deliver it now.
    Claimed,
    /// Another delivery still owns an unexpired `inflight` receipt: the
    /// message is neither claimed nor finalized, so the caller must retry
    /// without advancing its page cursor.
    InflightPending,
    /// The receipt is finalized (`routed`/`dropped`), so the message is
    /// skipped and the page may advance.
    Finalized,
}

impl AppendRequest {
    /// Builds a request.
    #[must_use]
    pub fn new(command: Id, fingerprint: impl Into<String>, events: Vec<EventDraft>) -> Self {
        Self {
            command,
            actor_id: None,
            fingerprint: fingerprint.into(),
            events,
            result: None,
            confirmations: Vec::new(),
            continuation: None,
            reasoning: None,
            run_metadata: None,
            vault_writes: Vec::new(),
            secret_writes: Vec::new(),
            quota_policy_write: None,
            thread_read_clears: Vec::new(),
            deferred_wake_claim: None,
            at: None,
        }
    }

    /// Uses an injected timestamp for every event in this append.
    #[must_use]
    pub fn with_at(mut self, at: neha::time::Timestamp) -> Self {
        self.at = Some(at);
        self
    }

    /// Records the User who ran the command on its receipt.
    #[must_use]
    pub fn with_actor(mut self, actor: Id) -> Self {
        self.actor_id = Some(actor);
        self
    }

    /// Attaches the command's result.
    #[must_use]
    pub fn with_result(mut self, result: serde_json::Value) -> Self {
        self.result = Some(result);
        self
    }

    /// Confirms another command's result in the same transaction.
    #[must_use]
    pub fn with_confirmation(mut self, command: Id, result: serde_json::Value) -> Self {
        self.confirmations.push(Confirmation { command, result });
        self
    }

    /// Records provider-native state with the reply.
    #[must_use]
    pub fn with_continuation(mut self, continuation: ContinuationWrite) -> Self {
        self.continuation = Some(continuation);
        self
    }

    /// Writes or removes one Run step's reasoning text.
    #[must_use]
    pub fn with_reasoning(mut self, reasoning: ReasoningWrite) -> Self {
        self.reasoning = Some(reasoning);
        self
    }

    /// Writes the Model metadata captured for one Run.
    #[must_use]
    pub fn with_run_metadata(mut self, metadata: RunMetadataWrite) -> Self {
        self.run_metadata = Some(metadata);
        self
    }

    /// Writes Vault values in the same transaction as the command's events.
    #[must_use]
    pub fn with_vault_writes(mut self, writes: Vec<VaultValueWrite>) -> Self {
        self.vault_writes = writes;
        self
    }

    /// Writes auxiliary secrets in the same transaction as the command's events.
    #[must_use]
    pub fn with_secret_writes(mut self, writes: Vec<SecretWrite>) -> Self {
        self.secret_writes = writes;
        self
    }

    /// Applies one `space_quota_policy` update in the same transaction as the command's events.
    #[must_use]
    pub fn with_quota_policy_write(mut self, write: QuotaPolicyWrite) -> Self {
        self.quota_policy_write = Some(write);
        self
    }

    /// Advances and clears Thread read marks in the same transaction.
    #[must_use]
    pub fn with_thread_read_clear(mut self, clear: ThreadReadClear) -> Self {
        self.thread_read_clears.push(clear);
        self
    }

    /// Claims one due deferred wake in the same transaction as this append.
    #[must_use]
    pub fn with_deferred_wake_claim(mut self, claim: DeferredWakeClaim) -> Self {
        self.deferred_wake_claim = Some(claim);
        self
    }
}

/// The outcome of appending a command to the Space record.
///
/// For a fresh append (`existing == false`), `events` contains the newly
/// written events and `last_seq` is the final sequence allocated to them.
/// For an idempotent hit (`existing == true`), `events` is empty (so duplicate
/// commands never depend on physical retention of old `events` rows) and
/// `last_seq` is the cursor recorded on the command receipt.
#[derive(Clone, Debug)]
pub struct AppendResult {
    /// The newly written events (`Vec::new()` on an idempotent hit).
    pub events: Vec<Event>,
    /// The final sequence written by this command (`Seq::ZERO` for zero-seq commands).
    pub last_seq: Seq,
    /// Whether this call found the command already recorded.
    pub existing: bool,
    /// The command's result, when the record holds it.
    pub result: Option<serde_json::Value>,
}

/// Summary of one bounded `events` retention pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PruneEventsReport {
    /// The durable `meta.floor_seq` after the pass.
    pub floor_seq: Seq,
    /// Total physical `events` rows deleted across bounded batches.
    pub deleted_events: u64,
}

/// A backend append that also returns the plan validated before COMMIT.
pub struct PlannedAppend {
    /// The recorded events for a fresh append, or the recorded receipt
    /// (`existing = true`, `events = []`, `last_seq`, `result`) for a repeated
    /// command.
    pub result: AppendResult,
    /// The validated plan for a new append; idempotent hits have none.
    pub plan: Option<CommitPlan>,
}

/// Builds or hands back a commit plan after the backend allocates the batch's
/// sequences.
///
/// The live projection precomputes its plan before opening the backend write
/// transaction and uses this hook only to verify the record cursor and return
/// the prebuilt plan; other callers (tests and raw fixtures) may still build a
/// plan inside the transaction.
pub type AppendPlanner =
    Box<dyn FnOnce(Seq, &[Event], neha::time::Timestamp) -> Result<CommitPlan, StoreError> + Send>;

/// Computes the projection's own next wakeup deadline at `now`.
///
/// `None` means no live projection is attached (a bare `Store` in tests or an
/// offline migration); `Some(base)` is the authoritative answer, including
/// `Some(None)` for a Space with no projection deadline. A ledger mutation
/// uses this to refresh `space_next_wakeups` through the same
/// `effective_wakeup` entry point as every event append.
pub type WakeupBaseProvider =
    Arc<dyn Fn(neha::time::Timestamp) -> Option<Option<neha::time::Timestamp>> + Send + Sync>;

/// The live projection context a backend uses to refresh the wakeup index
/// after a Workspace archive ledger mutation.
///
/// `write_lock` is the projection's commit lock. Ledger mutations take it
/// before their own backend write lock, the same order an event append uses,
/// so the provider observes the State after every committed event and cannot
/// overwrite a newer append's deadline with a stale projection base.
#[derive(Clone)]
pub struct WakeupContext {
    /// The projection's serialized write lock.
    pub write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Reads the projection's own wakeup deadline at one instant.
    pub base: WakeupBaseProvider,
}

/// A recorded command.
#[derive(Clone, Debug)]
pub struct CommandRecord {
    /// A digest of the command's parameters.
    pub fingerprint: String,
    /// The User who ran the command, from the schema 78 `actor_id` column.
    /// `None` for a pre-78 row the backfill could not name; readers then fall
    /// back to the legacy `result["user"]` marker.
    pub actor_id: Option<Id>,
    /// The cursor of the command's last event.
    pub last_seq: Seq,
    /// The command's result, once known.
    pub result: Option<serde_json::Value>,
}
