//! The Record storage seam and its backend-neutral contracts.
//!
//! The SQL backends live outside the domain crate; this module owns the
//! backend traits, the request/result DTOs, and the cloneable reader.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Event, EventDraft, EventKind, PageAccess};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;

use crate::commit::CommitPlan;
use crate::config::WorkspaceArchivePolicy;
use crate::ownership::OwnershipGuard;
use crate::projection::ProjectionMetadata;
use crate::state::{BotUsage, FileView, MessageView, PageView, RunView, State, cold_read};
use archive::WorkspaceArchiveRow;
use background::BackgroundProcessRow;
use rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};

pub mod append_rules;
pub mod archive;
pub mod background;
pub mod p2p;
pub mod projected;
pub mod read;
pub mod rows;

pub use p2p::{P2pPeer, P2pPeerKind};
pub use projected::{CommitReactor, EventPublisher, ProjectedStore};
pub use read::{
    BotTemplateLinkRow, DigestWatermark, FileSearchMatch, PageLibraryRows, PagePublicLinkRow,
    ThreadSnapshot,
};

pub use crate::state::Projection;
pub use crate::store_error::StoreError;

/// A request to append the events of one command.
#[derive(Clone, Debug)]
pub struct AppendRequest {
    /// The command that writes the events.
    pub command: Id,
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
    /// An injected event time for schedulers; absent uses the wall clock.
    pub at: Option<neha::time::Timestamp>,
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
/// [`RecordBackend::set_library_pin`] refuses a new pin past this limit and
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
            at: None,
        }
    }

    /// Uses an injected timestamp for every event in this append.
    #[must_use]
    pub fn with_at(mut self, at: neha::time::Timestamp) -> Self {
        self.at = Some(at);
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

/// The origin facts one `TaskCreated` event recorded for a Task.
///
/// The Task projection keeps no column for either field, so the event's JSON
/// payload stays the durable source across restarts. A record written before
/// the fields existed has no origin Message and no taint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskCreatedOrigin {
    /// The verified User Message the Task was created from, when it came from
    /// one.
    pub origin_message: Option<Id>,
    /// Whether the creating Run had read external content.
    pub external_taint: bool,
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

/// Builds a commit plan after the backend allocates the batch's sequences.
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
    /// The cursor of the command's last event.
    pub last_seq: Seq,
    /// The command's result, once known.
    pub result: Option<serde_json::Value>,
}

/// A page of the record and the cursor to continue from.
#[derive(Clone, Debug)]
pub struct EventPage {
    /// The events this version can apply, in order.
    pub events: Vec<Event>,
    /// The cursor after the page.
    pub next: Seq,
}

/// One physical record row. Unknown presentation kinds decode to `None` but
/// retain their sequence so recovery can still prove the record is contiguous.
#[derive(Clone, Debug)]
pub struct RawEvent {
    pub seq: Seq,
    pub event: Option<Event>,
}

/// A page that includes physical rows skipped by the normal event reader.
#[derive(Clone, Debug)]
pub struct RawEventPage {
    pub events: Vec<RawEvent>,
    pub next: Seq,
}

/// The resource identifiers one record page needs to route its events.
#[derive(Clone, Debug, Default)]
pub struct RoutingIds {
    /// Runs named by the page.
    pub runs: Vec<Id>,
    /// Approvals named by the page.
    pub approvals: Vec<Id>,
    /// Tasks named by the page.
    pub tasks: Vec<Id>,
    /// Pages named by the page.
    pub pages: Vec<Id>,
    /// Vault credential requests named by the page.
    pub vault_requests: Vec<Id>,
}

/// The small projection row needed to place one Run in its Conversation.
#[derive(Clone, Debug)]
pub struct RunRouting {
    /// The Chat or Group that holds the Run.
    pub chat: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The Run's recorded Home Computer, when it named one.
    pub computer: Option<Id>,
    /// The Message that anchors the Run.
    pub message: Id,
    /// The title of the Subagent, when the Run is one.
    pub subagent_title: Option<String>,
    /// The Thread of the anchoring Message, when it has one.
    pub thread_id: Option<Id>,
}

/// The small projection row needed to place one Approval.
#[derive(Clone, Debug)]
pub struct ApprovalRouting {
    /// The Chat or Group that holds the Approval.
    pub chat: Id,
    /// The Run that waits for the Approval.
    pub run: Id,
}

/// The small projection row needed to place one Task.
#[derive(Clone, Debug)]
pub struct TaskRouting {
    /// The Group that holds the Task.
    pub group: Id,
}

/// The small projection row needed to judge one Page's current ACL.
#[derive(Clone, Debug)]
pub struct PageRouting {
    /// The User who owns the Page.
    pub owner: Id,
    /// The Page's current sharing rule.
    pub access: PageAccess,
    /// The Chat or Group the Page came from.
    pub chat: Id,
    /// Whether the Page is a read-only archive.
    pub read_only: bool,
}

/// The small projection row needed to route one Vault credential request.
#[derive(Clone, Debug)]
pub struct VaultRequestRouting {
    /// The Chat or Group that holds the request.
    pub chat: Id,
    /// The Run that waits for the request.
    pub run: Id,
    /// The User the Bot acts for.
    pub acting: Id,
}

/// The projection routing rows for one record page.
///
/// A missing identifier is absent from its map. Deleted resources therefore
/// remain readable as historical deletion notifications without inventing a
/// current ACL for them.
#[derive(Clone, Debug, Default)]
pub struct Routing {
    /// The requested Runs that still exist.
    pub runs: HashMap<Id, RunRouting>,
    /// The requested Approvals that still exist.
    pub approvals: HashMap<Id, ApprovalRouting>,
    /// The requested Tasks that still exist.
    pub tasks: HashMap<Id, TaskRouting>,
    /// The requested Pages that still exist.
    pub pages: HashMap<Id, PageRouting>,
    /// The requested Vault credential requests that still exist.
    pub vault_requests: HashMap<Id, VaultRequestRouting>,
}

impl RawEventPage {
    /// Validates physical sequence continuity and returns only events this
    /// build can decode. A missing authority row is therefore indistinguishable
    /// from a corrupt record gap and is rejected before projection replay.
    pub fn into_events(self, cursor: Seq) -> Result<Vec<Event>, StoreError> {
        let mut expected = Some(cursor.next().ok_or_else(|| {
            StoreError::Corrupt("the record sequence space is exhausted".to_owned())
        })?);
        let mut events = Vec::new();
        let mut last = None;
        for raw in self.events {
            let required = expected.ok_or_else(|| {
                StoreError::Corrupt("the record sequence space is exhausted".to_owned())
            })?;
            if raw.seq != required {
                return Err(StoreError::Corrupt(format!(
                    "the record has a sequence gap after {required:?}: found {}",
                    raw.seq
                )));
            }
            last = Some(raw.seq);
            expected = raw.seq.next();
            if let Some(event) = raw.event {
                events.push(event);
            }
        }
        if let Some(last) = last
            && self.next != last
        {
            return Err(StoreError::Corrupt(
                "the record page cursor does not match its last physical row".to_owned(),
            ));
        }
        Ok(events)
    }

    /// Validates a bounded replay page. Rows beyond the authoritative cursor
    /// are rejected before their events can reach State or projection writers.
    pub fn into_events_until(self, cursor: Seq, last: Seq) -> Result<Vec<Event>, StoreError> {
        if self.next > last {
            return Err(StoreError::Corrupt(format!(
                "the record contains events beyond last_seq {last:?}: found {}",
                self.next
            )));
        }
        self.into_events(cursor)
    }
}

pub trait ReadBackend: Send + Sync {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>>;

    /// Sums the distinct File bytes retained by this Space.
    ///
    /// Repeated records of one SHA-256 count once, at that digest's greatest
    /// recorded size. An empty File table returns zero.
    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Reads only the projection rows needed to route one record page.
    fn routing_for<'a>(&'a self, ids: &'a RoutingIds)
    -> BoxFuture<'a, Result<Routing, StoreError>>;

    /// Returns the current prompt and its author for one Standing Work.
    fn standing_prompt_source(
        &self,
        _work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the origin facts one `TaskCreated` event recorded for a Task.
    fn task_created_origin(
        &self,
        _task: Id,
    ) -> BoxFuture<'_, Result<Option<TaskCreatedOrigin>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the UI locale recorded on the most recent `RunQueued` event for
    /// `(chat, acting)`, if any.
    fn last_run_locale(
        &self,
        _chat: Id,
        _acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Reads one typed projection snapshot from the SQL read pool.
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record reader does not support projection reads".to_owned(),
            ))
        })
    }

    /// Reads the Files one commit batch may point-read from one projection
    /// snapshot and reports the snapshot's cursor. A snapshot that cannot
    /// prove a requested `(file, chat)` attachment fails closed rather than
    /// reading it as absent.
    fn read_cold(
        &self,
        _request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        Box::pin(async { Err(cold_read::ColdReadError::Unsupported) })
    }
}

pub trait RecordBackend: ReadBackend + Send + Sync {
    fn reader(&self) -> StoreReader;
    fn space_scope(&self) -> &str;
    /// Returns this backend as `Any` so the hosting shell can recover
    /// backend-specific handles such as the PostgreSQL lease and cluster node.
    fn as_any(&self) -> &dyn std::any::Any;
    /// Returns the PostgreSQL ownership proof, when this backend has one.
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        None
    }
    /// Returns the database file the metrics gauge measures, when the backend
    /// keeps one on local disk.
    fn database_file(&self) -> Option<&std::path::Path> {
        None
    }
    /// Returns the schema version this build understands.
    fn build_schema_version(&self) -> i64 {
        crate::projection::MAX_AUTHORITY_KIND_VERSION
    }
    /// Reads only the identity, Thread anchor, and status used by Hot gates.
    fn run_identity(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunIdentity>, StoreError>> {
        Box::pin(async move { self.reader().run_identity(run).await })
    }
    /// Reads one Run of any status with its projected actions.
    fn run_snapshot(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunSnapshot>, StoreError>> {
        Box::pin(async move { self.reader().run_snapshot(run).await })
    }
    /// Reads one terminal Run page and its active markers.
    fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        Box::pin(async move { self.reader().run_page(query).await })
    }
    /// Reads the child Runs one trace header lists.
    fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        Box::pin(async move {
            self.reader()
                .run_children(parent, acting, chat, limit)
                .await
        })
    }
    /// Reads the named Runs needed to fill Message summaries.
    fn runs_by_ids(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        Box::pin(async move { self.reader().runs_by_ids(&runs).await })
    }
    /// Reads Subagent history without scanning Hot Runs or Messages.
    fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> BoxFuture<'_, Result<read::SubagentBatch, StoreError>> {
        Box::pin(async move { self.reader().subagent_runs(query).await })
    }
    /// Attaches the live projection for test-support callers that hold a record.
    fn attach_projected_for_test(&self, _projected: &Arc<projected::ProjectedStore>) {}
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Replaces one sealed secret only while it still holds `expected`.
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>>;
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>>;
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>>;
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>>;
    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support bulk secret deletion".to_owned(),
            ))
        })
    }
    /// Returns every external channel connection of this Space.
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>>;
    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>>;
    /// Inserts or replaces one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Claims the poller lease for one connection.
    ///
    /// The PostgreSQL adapter decides expiry with the database clock; a
    /// single-process SQLite Space claims its own rows.
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;
    /// Releases one connection's poller lease while this Pod still owns it.
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;
    /// Writes one connection's poll cursor only while its token generation is current.
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Resumes one connection only when its pause has expired.
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Writes one connection's status only while its token generation is current.
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Changes one connection's target and/or sync mode without touching poll
    /// state.
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Records one inbound message's reply context without touching the cursor.
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Reports whether one external message was already routed.
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Stores one connection and its sealed token in one transaction.
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes one connection, its origins, markers, and sealed token together.
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Returns the persisted short tag of one Approval.
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>>;
    /// Persists one Approval's final short tag; an existing row wins.
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Resolves one persisted short tag to its Approval.
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>>;

    /// Claims one external message for delivery.
    ///
    /// A receipt left `inflight` for at least three minutes before
    /// `created_at` is stale and is taken over, refreshing its `created_at`
    /// and answering [`InboundClaim::Claimed`]. An unexpired `inflight`
    /// receipt answers [`InboundClaim::InflightPending`]. A `routed` or
    /// `dropped` receipt is never replaced and answers
    /// [`InboundClaim::Finalized`], so a completed delivery stays deduplicated
    /// while a poller that died before finalizing its claim does not lose the
    /// message.
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<InboundClaim, StoreError>>;
    /// Records that one external message was routed.
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Forgets one routed-message receipt so a failed delivery retries.
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes the routed-message records of one connection.
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Returns the connection that started one Run, when a channel did.
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>>;
    /// Records the connection that started one Run, idempotently.
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes every Run origin of one connection.
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>>;
    /// Removes the Run origin of one terminal Run.
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes every connection of one User and returns their identifiers.
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>>;
    /// Upserts delivered waiting cards for one or more connections.
    fn save_channel_delivered_cards(
        &self,
        cards: Vec<StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Lists persisted delivered waiting cards for one connection, newest first.
    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>>;
    /// Lists persisted delivered cards across connections matching one `(card_kind, card_id)`.
    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>>;
    /// Deletes every persisted delivered-card row matching `(card_kind, card_id)`.
    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Deletes one persisted delivered-card row for one connection.
    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Appends one missed WeChat notice, pruning oldest rows past `max_per_connection`.
    fn append_channel_missed_notice(
        &self,
        notice: StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Atomically reads (oldest first) and clears all missed notices for one connection.
    fn take_channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelMissedNotice>, StoreError>>;
    /// Reads one User's persisted UI locale (`en-US` / `zh-CN`), if synced.
    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>>;
    /// Persists one User's UI locale (`en-US` / `zh-CN`).
    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Removes one User's persisted UI locale (called on member leave).
    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Reports whether this backend may persist background processes.
    ///
    /// Every supported schema carries the background-process projection, so
    /// both backends report ready; the method stays on the store seam for the
    /// shared background-process writers and readers.
    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Inserts or replaces one background process.
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Returns one background process, when this Space records it.
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>>;
    /// Returns every background process one owner holds in one Bot.
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;
    /// Returns every background process one Bot started.
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;
    /// Returns every background process one Computer holds.
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;
    /// Returns every background process this Space records.
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;
    /// Records that one background process exited.
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Replaces one background process's armed silence watch.
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Increments one process's automatic-wake count and returns the new value.
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>>;
    /// Clears one armed silence watch when it is still `watch_id`, and
    /// returns how many rows changed.
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;
    /// Clears the automatic-wake budget of every running process one owner
    /// holds, and returns how many rows changed.
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;
    /// Removes one background process.
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Reports whether this backend may use the Workspace archive ledger.
    ///
    /// Every supported schema carries the archive table and a reader that
    /// preserves its wakeup, so both backends report ready; the method stays on
    /// the store seam for the shared archive readers and writers.
    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Installs the Workspace archive idle-days and always-on policy.
    ///
    /// The default policy disables archiving (`idle_days == 0`), so a backend
    /// that never receives a policy behaves exactly like the previous build.
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy);
    /// Returns the installed Workspace archive policy.
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy;
    /// Inserts or replaces one Workspace archive row.
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Returns one Hosted Computer's archive row, when this Space records one.
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>>;
    /// Returns every Workspace archive row this Space records.
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>>;
    /// Records a wake or activity of one Hosted Computer.
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Records that the last Bot was removed from one Hosted Computer.
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Clears `unassigned_since` when a Bot is assigned to one Computer.
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Atomically refreshes only one existing row's activity time.
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation.
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>>;
    /// Defers one active Workspace's archive clock to `now`.
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Records a verified archive object and moves `archiving -> archived`.
    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Rolls a failed archive attempt back from `archiving -> active`.
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Moves one verified archived Workspace into `restoring`.
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Completes a restore: `restoring -> active`, awake now.
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Rolls a failed restore back to `archived`, optionally advancing the
    /// restore generation, and returns the updated row.
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>>;
    /// Removes one Computer's archive row.
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Atomically removes one Computer's archive row, settles one command,
    /// and refreshes the wakeup index.
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Returns the earliest archive deadline across this Space's active and
    /// in-flight archive rows.
    ///
    /// Active rows contribute only while the policy is enabled; `archiving`
    /// and `restoring` rows always return a resume deadline about 60 seconds
    /// from now, even when archiving is disabled or always-on blocks new
    /// archives, so an in-flight transfer is never abandoned.
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>>;
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>>;
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    fn fail_next_push_subscription_save_for_test(&self) {}
    fn refuse_next_append_matching_for_test(&self, _prefix: String) {}
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>>;
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>>;
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>>;
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>>;
    /// Whether runtime open may rebuild projections from `seq0` when the
    /// projection trust markers are untrusted.
    ///
    /// SQLite rebuilds its local cache on open; PostgreSQL treats canonical
    /// tables as authoritative and fails closed instead. Offline `migrate-db`
    /// rebuilds are separate from this runtime gate.
    fn runtime_projection_rebuild_supported(&self) -> bool {
        true
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>>;
    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>>;
    /// Advances `meta.floor_seq` (when eligible) and prunes physical `events`
    /// rows `<= floor_seq` in bounded 5,000-row transactions.
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<PruneEventsReport, StoreError>>;
    /// Prunes settled `commands` idempotency receipts older than `ttl_days` in
    /// bounded 5,000-row transactions, preserving in-flight/unsettled rows and
    /// active Run receipts.
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>>;
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>>;
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Pins or unpins one File or Page in a User's Library scope without
    /// appending events.
    ///
    /// Returns `false` only when pinning a new item would push the User past
    /// the per-scope pin limit; unpinning and re-pinning an existing key always
    /// return `true`. The write is transaction-atomic on the backend.
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
    /// Records a User's Attention Digest watermark without appending events.
    ///
    /// The watermark never moves backwards: a stale cursor or an older wall
    /// time keeps the stored value. Returns the watermark now held.
    fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<DigestWatermark, StoreError>>;
    /// Inserts or replaces one paired P2P peer endpoint without appending
    /// events.
    ///
    /// Every column is written, so a caller that re-pairs an endpoint decides
    /// whether to clear its `revoked_at`.
    fn upsert_p2p_peer(&self, peer: P2pPeer) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Reads every paired P2P peer, including revoked ones, ordered by
    /// creation time then endpoint identifier.
    fn p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>>;
    /// Reads every active (unrevoked) paired P2P peer, ordered by creation
    /// time then endpoint identifier.
    fn active_p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>>;
    /// Revokes every active peer bound to `session`, stamping `revoked_at`
    /// with `now`.
    ///
    /// Returns the revoked endpoint identifiers, sorted; a second call returns
    /// an empty list because already-revoked rows are left untouched. Peers of
    /// the same owner bound to another session stay active.
    fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;
    /// Revokes every active peer bound to `computer`, stamping `revoked_at`
    /// with `now` and returning the revoked endpoint identifiers (idempotent).
    fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;
    /// Revokes every active peer owned by `owner`, stamping `revoked_at` with
    /// `now` and returning the revoked endpoint identifiers (idempotent).
    fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>>;
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>>;
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>>;
    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>>;
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>>;
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>>;
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>>;
    /// Aggregates the filtered `usage_summary` ledgers directly in SQL.
    fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<crate::billing::UsageSummaryAggregates, StoreError>>;
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>>;
    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::billing::MemberComputeTotals>, StoreError>>;
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>>;
    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>>;
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>>;
    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support quota policy updates".to_owned(),
            ))
        })
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>>;
    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support member quota updates".to_owned(),
            ))
        })
    }
    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support member quota updates".to_owned(),
            ))
        })
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;
    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>>;
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>>;
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;
    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>>;
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>>;
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>>;
    fn refuse_next_append_before_commit_for_test(&self, _prefix: String) {}
    #[allow(dead_code)]
    fn enforce_projection_marker_guard_for_test(&self) {}
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
    /// Returns the backend's durable byte gauge, when it has one.
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(async { Ok(None) })
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Closes the backend without checkpointing a projection.
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.close()
    }
    /// Checkpoints the wakeup index for a caller-owned projection and closes the backend.
    fn close_projected<'a>(
        &'a self,
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close())
    }
    /// Checkpoints the wakeup index and releases the writer lease atomically.
    ///
    /// A backend with a lease overrides this with one transaction; the default
    /// has no lease to release, so the checkpoint alone is atomic.
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close_projected(seq, next_wakeup_at))
    }
    /// Settles a handoff whose checkpoint failed: writes a due-now wakeup and
    /// releases the writer lease atomically, without a projection check.
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close())
    }
    /// Releases the writer lease without deleting its monotonic row.
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
    /// Writes a wakeup deadline through the normal fenced transaction path.
    fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
    /// Attaches or clears the live projection context used to refresh the
    /// wakeup index after a Workspace archive ledger mutation.
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {}
    /// Recomputes `space_next_wakeups` from the live projection base and the
    /// archive ledger through the one authoritative wakeup calculation.
    ///
    /// Both the archive gate and the archive policy must be enabled; active
    /// and in-flight rows then merge through the same authoritative
    /// calculation. `ProjectedStore::open` calls this once to recover a
    /// deadline written offline while the target was pre-contract or archiving
    /// was disabled. With the policy off it is a no-op, keeping the default
    /// deployment free of extra startup writes.
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
    /// Simulates process death without running the Drop release safety net.
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// A cloneable reader over the record.
#[derive(Clone)]
pub struct StoreReader {
    backend: Arc<dyn ReadBackend>,
}

impl StoreReader {
    /// Reads a bounded page after a cursor.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        self.backend.events_from(cursor, limit).await
    }

    /// Sums the distinct File bytes retained by this Space.
    pub async fn total_file_bytes(&self) -> Result<u64, StoreError> {
        self.backend.total_file_bytes().await
    }

    /// Returns the current prompt and its author for one Standing Work.
    ///
    /// The Hot projection keeps both, so Auto review reads them there. This is
    /// the fallback for a record written before the projection kept the author:
    /// one bounded query that returns the latest creation or prompt-edit event.
    pub async fn standing_prompt_source(
        &self,
        work: Id,
    ) -> Result<Option<(String, Id)>, StoreError> {
        self.backend.standing_prompt_source(work).await
    }

    /// Returns the origin facts one `TaskCreated` event recorded for a Task.
    ///
    /// The projection keeps only the Task row, without an origin Message or a
    /// taint mark, so this reads the creating event's JSON payload once.
    pub async fn task_created_origin(
        &self,
        task: Id,
    ) -> Result<Option<TaskCreatedOrigin>, StoreError> {
        self.backend.task_created_origin(task).await
    }

    /// Returns the UI locale recorded on the most recent `RunQueued` event for
    /// `(chat, acting)`, if any.
    ///
    /// Terminal Runs leave Hot state and the `runs` projection keeps no locale
    /// column, so this reads the durable `RunQueued` event payload once.
    pub async fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> Result<Option<String>, StoreError> {
        self.backend.last_run_locale(chat, acting).await
    }

    /// Reads only the projection rows needed to route one record page.
    pub async fn routing_for(&self, ids: &RoutingIds) -> Result<Routing, StoreError> {
        self.backend.routing_for(ids).await
    }

    /// Reads the Files one commit batch may point-read from one snapshot.
    pub async fn read_cold(
        &self,
        request: cold_read::ColdReadRequest,
    ) -> Result<cold_read::ColdReadBatch, cold_read::ColdReadError> {
        self.backend.read_cold(request).await
    }

    /// Reads the projection rows one notification batch needs in one snapshot.
    pub async fn push_notifications(
        &self,
        request: read::PushNotificationRequest,
    ) -> Result<read::PushNotifications, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PushNotifications(request))
            .await?
            .push_notifications()
    }

    /// Reads Run status counts, recent Runs, and pending Approval count.
    pub async fn projection_metrics(&self) -> Result<read::ProjectionMetrics, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Metrics)
            .await?
            .metrics()
    }

    /// Reads only the active Run status counts exported by `/metrics`.
    pub async fn run_status_counts(&self) -> Result<read::RunStatusCounts, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunStatusCounts)
            .await?
            .run_status_counts()
    }

    /// Reads the latest projected quiet check that owns a Standing Work firing.
    pub async fn standing_baseline(
        &self,
        request: read::StandingBaselineRequest,
    ) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::StandingBaseline(request))
            .await?
            .standing_baseline()
    }

    /// Reads a Conversation's Messages after a cursor, oldest first.
    ///
    /// `None` preserves the command contract's unbounded history read. The
    /// optional bound is for internal callers that explicitly want a page.
    pub async fn messages_after(
        &self,
        chat: Id,
        thread: Option<Id>,
        after: Seq,
        limit: Option<usize>,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Messages {
                chat,
                thread,
                after,
                limit,
            })
            .await?
            .messages()
    }

    /// Reads a bounded page or single targeted Message for a Conversation.
    pub async fn message_page(
        &self,
        query: read::MessagePageQuery,
    ) -> Result<read::MessagePageRows, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::MessagePage(query))
            .await?
            .message_page()
    }

    /// Reads the latest Message preview for each named Conversation in one batched query.
    pub async fn last_message_previews(
        &self,
        chats: &[Id],
    ) -> Result<std::collections::BTreeMap<Id, crate::state::LastMessagePreview>, StoreError> {
        if chats.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::LastMessagePreviews {
                chats: chats.to_vec(),
            })
            .await?
            .last_message_previews()
    }

    /// Reads every Thread of a Group, most recently active first.
    ///
    /// The SQL read pages through every Thread in bounded keyset batches and
    /// never truncates the result.
    pub async fn threads_for_group(&self, group: Id) -> Result<Vec<ThreadSnapshot>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Threads { group })
            .await?
            .threads()
    }

    /// Reads up to `limit` newest Files in a Conversation (strictly before `before` when set),
    /// returned in chronological ascending `seq` order.
    pub async fn files_page(
        &self,
        chat: Id,
        before: Option<Seq>,
        limit: usize,
    ) -> Result<Vec<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::FilesPage {
                chat,
                before,
                limit,
            })
            .await?
            .files()
    }

    /// Reads the earliest File in one Conversation matching `(sha256, name, media_type)`.
    pub async fn file_by_sha256(
        &self,
        chat: Id,
        sha256: String,
        name: String,
        media_type: String,
    ) -> Result<Option<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::FileBySha256 {
                chat,
                sha256,
                name,
                media_type,
            })
            .await?
            .file()
    }
    /// Reads the Tasks of the named Groups in one projection snapshot.
    pub async fn tasks_for_groups(
        &self,
        groups: &[Id],
        ready_only: bool,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                ready_only,
                after_task: None,
                limit: None,
            })
            .await?
            .tasks()
    }

    /// Reads a keyset-bounded page of Tasks for the named Groups.
    pub async fn tasks_page(
        &self,
        groups: &[Id],
        after_task: Option<Id>,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                ready_only: false,
                after_task,
                limit,
            })
            .await?
            .tasks()
    }

    /// Reads Pages by ID in a single batched query, sorted newest updated first.
    pub async fn pages_by_ids(
        &self,
        ids: &[Id],
        limit: Option<usize>,
    ) -> Result<Vec<neha::surface::PageView>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::PagesByIds {
                ids: ids.to_vec(),
                limit,
            })
            .await?
            .pages()
    }

    /// Reads Files by ID in one batched query, sorted newest record cursor
    /// first (`seq DESC, file_id DESC`).
    pub async fn files_by_ids(
        &self,
        ids: &[Id],
        limit: Option<usize>,
    ) -> Result<Vec<FileView>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::FilesByIds {
                ids: ids.to_vec(),
                limit,
            })
            .await?
            .files()
    }

    /// Reads one Task from its projection row.
    pub async fn task_by_id(&self, task: Id) -> Result<Option<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Task { task })
            .await?
            .task()
    }

    /// Reads one Message from its projection row.
    pub async fn message_by_id(&self, message: Id) -> Result<Option<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Message { message })
            .await?
            .message()
    }

    /// Reads one terminal Run from its projection row.
    ///
    /// Active Runs must come from Hot state: the projection cannot represent
    /// their queue position or other process-local execution state.
    pub async fn run_by_id(&self, run: Id) -> Result<Option<RunView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Run { run })
            .await?
            .run()
    }

    /// Reads only the identity, Thread anchor, and status used by Hot gates.
    pub async fn run_identity(&self, run: Id) -> Result<Option<read::RunIdentity>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunIdentity { run })
            .await?
            .run_identity()
    }

    /// Reads one Run of any status with its projected actions and auxiliary
    /// history fields from one SQL snapshot.
    pub async fn run_snapshot(&self, run: Id) -> Result<Option<read::RunSnapshot>, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::One(run)))
            .await?
            .runs()?
            .runs
            .pop())
    }

    /// Reads the terminal page and active markers for one Run list scope.
    pub async fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::List(query)))
            .await?
            .runs()
    }

    /// Reads the child Runs one trace header lists.
    pub async fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Children(
                read::RunChildrenQuery {
                    parent,
                    acting,
                    chat,
                    limit,
                },
            )))
            .await?
            .runs()
    }

    /// Reads the named Runs needed to fill Message summaries in one batch.
    pub async fn runs_by_ids(&self, runs: &[Id]) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Ids(
                runs.to_vec(),
            )))
            .await?
            .runs()
    }

    /// Reads Subagent history without scanning Hot Runs or Messages.
    pub async fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> Result<read::SubagentBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Subagents(query))
            .await?
            .subagents()
    }

    /// Aggregates every Bot's usage from projected Runs.
    pub async fn bot_usages(
        &self,
        now: neha::time::Timestamp,
    ) -> Result<HashMap<Id, BotUsage>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::BotUsages { bot: None, now })
            .await?
            .bot_usages()
    }

    /// Aggregates one Bot's usage from projected Runs.
    pub async fn bot_usage(
        &self,
        bot: Id,
        now: neha::time::Timestamp,
    ) -> Result<BotUsage, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::BotUsages {
                bot: Some(bot),
                now,
            })
            .await?
            .bot_usages()?
            .remove(&bot)
            .unwrap_or_default())
    }

    /// Counts admitted Standing Work firings and unfired quiet checks in `(since, until]`,
    /// optionally excluding one Run ID (used when a quiet check transfers its slot).
    pub async fn standing_admissions_in_window(
        &self,
        since: neha::time::Timestamp,
        until: neha::time::Timestamp,
        excluded: Option<Id>,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::StandingAdmissionsInWindow {
                since,
                until,
                excluded,
            })
            .await?
            .standing_admissions()
    }

    /// Reads one File's immutable projection row.
    pub async fn file_by_id(&self, file: Id) -> Result<Option<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::File { file })
            .await?
            .file()
    }

    /// Reads one Run action's picture digest with the Run identity and cursor
    /// the route uses to choose between this snapshot and a later Hot read.
    pub async fn action_image(
        &self,
        run: Id,
        action: Id,
    ) -> Result<Option<read::ActionImageSnapshot>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::ActionImage { run, action })
            .await?
            .action_image()
    }

    /// Reads one Page's current projection row.
    pub async fn page_by_id(&self, page: Id) -> Result<Option<PageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Page { page })
            .await?
            .page()
    }

    /// Reads one Page's active public link, or `None` when it has none.
    ///
    /// The caller checks the Page's ownership before using the digest: the
    /// row itself names no reader.
    pub async fn page_public_link(
        &self,
        page: Id,
    ) -> Result<Option<read::PagePublicLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PagePublicLink { page })
            .await?
            .page_public_link()
    }

    /// Reads every active public link of the Space, by Page identifier.
    pub async fn page_public_links(&self) -> Result<Vec<read::PagePublicLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PagePublicLinks)
            .await?
            .page_public_links()
    }

    /// Reads one Bot's public template link, active or tombstoned.
    ///
    /// The caller checks the Bot's ownership before using the digest: the row
    /// itself names no reader.
    pub async fn bot_template_link(
        &self,
        bot: Id,
    ) -> Result<Option<read::BotTemplateLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::BotTemplateLink { bot })
            .await?
            .bot_template_link()
    }

    /// Reads one User's pins in one Library scope, most recently pinned first,
    /// then by item kind and identifier.
    ///
    /// A pin outlives the item it names: the caller filters the keys against
    /// the Library items it can read right now.
    pub async fn library_pins(
        &self,
        user: Id,
        scope: Id,
    ) -> Result<Vec<neha::surface::LibraryPinKey>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::LibraryPins { user, scope })
            .await?
            .library_pins()
    }

    /// Reads one User's persisted Attention Digest watermark, if they ever
    /// marked the digest seen.
    pub async fn digest_watermark(&self, user: Id) -> Result<Option<DigestWatermark>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::DigestWatermark { user })
            .await?
            .digest_watermark()
    }

    /// Reads up to `limit` Pages whose title holds `needle_folded`,
    /// case-insensitively, newest update first (`updated DESC, page_id ASC`).
    ///
    /// `chat` narrows the read to one Conversation and `bot` narrows the read
    /// to one authoring Bot. The caller applies the search fold and the Page
    /// ACL to every row before showing it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn search_pages(
        &self,
        needle_folded: &str,
        chat: Option<Id>,
        bot: Option<Id>,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<PageView>, StoreError> {
        self.search_pages_after(needle_folded, chat, bot, since, until, None, limit)
            .await
    }

    /// Reads up to `limit` Pages after `after` in the Page search order
    /// (`updated DESC, page_id ASC`).
    ///
    /// `after` is the `(updated, page_id)` of the previous page's last row, so
    /// a caller can walk every matching row without gaps or duplicates. The
    /// cursor comparison matches the read's ordering in both store backends.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_pages_after(
        &self,
        needle_folded: &str,
        chat: Option<Id>,
        bot: Option<Id>,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        after: Option<(neha::time::Timestamp, Id)>,
        limit: usize,
    ) -> Result<Vec<PageView>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::SearchPages {
                needle_folded: needle_folded.to_owned(),
                chat,
                bot,
                since,
                until,
                after,
                limit,
            })
            .await?
            .pages()
    }

    /// Reads a Bot's Pages and delivered Files in their established order.
    pub async fn page_library(&self, bot: Id) -> Result<PageLibraryRows, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PageLibrary { bot })
            .await?
            .page_library()
    }

    /// Reads only the named record-event kinds, in sequence order.
    pub async fn plugin_events(
        &self,
        kinds: &[EventKind],
        after: Seq,
        limit: Option<usize>,
    ) -> Result<Vec<Event>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PluginEvents {
                kinds: kinds.to_vec(),
                after,
                limit,
            })
            .await?
            .plugin_events()
    }

    /// Searches Message projections inside the caller-authorized Conversations.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    pub async fn search_messages(
        &self,
        query: &str,
        chats: &[Id],
        files_only: bool,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.search_messages_before(query, chats, files_only, since, until, None, limit)
            .await
    }

    /// Searches Message projections inside the caller-authorized Conversations,
    /// reading only matches strictly older than `before` in `(seq, id)` order.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_messages_before(
        &self,
        query: &str,
        chats: &[Id],
        files_only: bool,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        before: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::SearchMessages(read::MessageSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                files_only,
                since,
                until,
                before,
                limit,
            }))
            .await?
            .search_messages()
    }

    /// Searches File projections and resolves each File's first carrier Message.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    pub async fn search_files(
        &self,
        query: &str,
        chats: &[Id],
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<FileSearchMatch>, StoreError> {
        self.search_files_before(query, chats, since, until, None, limit)
            .await
    }

    /// Searches File projections and resolves each File's first carrier
    /// Message, reading only matches strictly older than `before` in
    /// `(seq, id)` order.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_files_before(
        &self,
        query: &str,
        chats: &[Id],
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        before: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<FileSearchMatch>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::SearchFiles(read::FileSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                since,
                until,
                before,
                limit,
            }))
            .await?
            .search_files()
    }

    /// Wraps a read backend in the cloneable reader handle.
    #[must_use]
    pub fn from_backend(backend: Arc<dyn ReadBackend>) -> Self {
        Self { backend }
    }
}

impl ReadBackend for Arc<dyn RecordBackend> {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        (**self).events_from(cursor, limit)
    }
    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).total_file_bytes()
    }
    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        (**self).routing_for(ids)
    }
    fn standing_prompt_source(
        &self,
        _work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        (**self).standing_prompt_source(_work)
    }
    fn task_created_origin(
        &self,
        _task: Id,
    ) -> BoxFuture<'_, Result<Option<TaskCreatedOrigin>, StoreError>> {
        (**self).task_created_origin(_task)
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).last_run_locale(chat, acting)
    }
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        (**self).projection_read(_request)
    }
    fn read_cold(
        &self,
        _request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        (**self).read_cold(_request)
    }
}
impl RecordBackend for Arc<dyn RecordBackend> {
    fn reader(&self) -> StoreReader {
        (**self).reader()
    }
    fn space_scope(&self) -> &str {
        (**self).space_scope()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        (**self).as_any()
    }
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        (**self).ownership_guard()
    }
    fn database_file(&self) -> Option<&std::path::Path> {
        (**self).database_file()
    }
    fn build_schema_version(&self) -> i64 {
        (**self).build_schema_version()
    }
    fn run_identity(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunIdentity>, StoreError>> {
        (**self).run_identity(run)
    }
    fn run_snapshot(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunSnapshot>, StoreError>> {
        (**self).run_snapshot(run)
    }
    fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).run_page(query)
    }
    fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).run_children(parent, acting, chat, limit)
    }
    fn runs_by_ids(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).runs_by_ids(runs)
    }
    fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> BoxFuture<'_, Result<read::SubagentBatch, StoreError>> {
        (**self).subagent_runs(query)
    }
    fn attach_projected_for_test(&self, _projected: &Arc<projected::ProjectedStore>) {
        (**self).attach_projected_for_test(_projected)
    }
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).put_secret(name, ciphertext)
    }
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).replace_secret(name, expected, ciphertext)
    }
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        (**self).secret(name)
    }
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        (**self).secrets_for(names)
    }
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        (**self).master_key(space_scope)
    }
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        (**self).get_or_create_master_key(space_scope, ciphertext)
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).has_encrypted_rows()
    }
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        (**self).get_or_create_secret(name, ciphertext)
    }
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_secret(name)
    }
    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_secrets(_prefix)
    }
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        (**self).channel_connections()
    }
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        (**self).channel_connection(id)
    }
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_connection(connection)
    }
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_connection(id)
    }
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).claim_channel_connection(id, generation, pod_id, lease_us)
    }
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).release_channel_poll(id, pod_id, generation)
    }
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_cursor(id, generation, pod_id, cursor)
    }
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).resume_channel_inbound(id, generation, now)
    }
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_status(id, generation, status, last_error, paused_until)
    }
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_settings(id, target, sync_mode)
    }
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).record_channel_inbound(id, context_token, last_inbound_at, updated_at)
    }
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).channel_inbound_seen(connection, message_id)
    }
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_connection_with_secret(row, secret_name, sealed)
    }
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_connection_with_secret(id, secret_name)
    }
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).channel_approval_tag(connection, approval)
    }
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_channel_approval_tag(connection, approval, tag, created_at)
    }
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        (**self).channel_approval_for_tag(connection, tag)
    }
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<InboundClaim, StoreError>> {
        (**self).begin_channel_inbound(connection, message_id, created_at)
    }
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_channel_inbound(connection, message_id, action, created_at)
    }
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).unmark_channel_inbound(connection, message_id)
    }
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_inbound(connection)
    }
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        (**self).channel_run_origin(run)
    }
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_channel_run_origin(run, connection)
    }
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).delete_channel_run_origins(connection)
    }
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_run_origin(run)
    }
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        (**self).delete_channel_connections_for_user(user)
    }
    fn save_channel_delivered_cards(
        &self,
        cards: Vec<StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_delivered_cards(cards)
    }
    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        (**self).channel_delivered_cards_for_connection(connection)
    }
    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        (**self).channel_delivered_cards_for_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_delivered_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_delivered_card_for_connection(connection, card_kind, card_id)
    }
    fn append_channel_missed_notice(
        &self,
        notice: StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).append_channel_missed_notice(notice, max_per_connection)
    }
    fn take_channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelMissedNotice>, StoreError>> {
        (**self).take_channel_missed_notices(connection)
    }
    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).user_locale(user)
    }
    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_user_locale(user, locale, updated_at)
    }
    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_user_locale(user)
    }
    fn background_processes_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).background_processes_ready()
    }
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).insert_background_process(row)
    }
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>> {
        (**self).background_process(computer, session)
    }
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_owner(bot, owner_key)
    }
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_bot(bot)
    }
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_computer(computer)
    }
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_all()
    }
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_background_process_exited(computer, session, exit_code, exited_at)
    }
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).update_background_process_watch(
            computer,
            session,
            watch_id,
            watch_idle_secs,
            watch_max_secs,
        )
    }
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        (**self).bump_background_process_auto_wakes(computer, session)
    }
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).clear_background_process_watch(computer, session, watch_id)
    }
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).reset_background_process_auto_wakes(owner_key)
    }
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_background_process(computer, session)
    }
    fn workspace_archives_ready(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).workspace_archives_ready()
    }
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        (**self).set_workspace_archive_policy(policy)
    }
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        (**self).workspace_archive_policy()
    }
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).upsert_workspace_archive(row)
    }
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        (**self).computer_workspace_archive(computer)
    }
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        (**self).computer_workspace_archives()
    }
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_workspace_awake(computer, now)
    }
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_computer_unassigned(computer, now)
    }
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).clear_computer_unassigned(computer, now)
    }
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).record_workspace_activity(computer, now)
    }
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        (**self).begin_workspace_archive(computer, now, object_key)
    }
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).defer_workspace_archive(computer, now)
    }
    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
    }
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).fail_workspace_archive(computer, generation, now)
    }
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).begin_workspace_restore(computer, now)
    }
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).complete_workspace_restore(computer, now)
    }
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        (**self).fail_workspace_restore(computer, bump_generation, now)
    }
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).delete_computer_workspace_archive(computer)
    }
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).settle_archived_reset(computer, command, result)
    }
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        (**self).earliest_archive_due_at()
    }
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        (**self).push_subscriptions()
    }
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_push_subscriptions(subscriptions)
    }
    fn fail_next_push_subscription_save_for_test(&self) {
        (**self).fail_next_push_subscription_save_for_test()
    }
    fn refuse_next_append_matching_for_test(&self, _prefix: String) {
        (**self).refuse_next_append_matching_for_test(_prefix)
    }
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        (**self).append(request)
    }
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        (**self).append_planned(request, planner)
    }
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        (**self).last_seq()
    }
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        (**self).projection_metadata()
    }
    fn runtime_projection_rebuild_supported(&self) -> bool {
        (**self).runtime_projection_rebuild_supported()
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        (**self).rebuild_projections()
    }
    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        (**self).catch_up_projections(state, from_seq)
    }
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<PruneEventsReport, StoreError>> {
        (**self).prune_events(retention_days, min_keep_events, now)
    }
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).prune_expired_commands(ttl_days, now)
    }
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        (**self).replay(projection)
    }
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).command(command)
    }
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        (**self).vault_values_for(entries)
    }
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_command_result(command, fingerprint, result)
    }
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
    }
    fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<DigestWatermark, StoreError>> {
        (**self).set_digest_watermark(user, seq, at)
    }
    fn upsert_p2p_peer(&self, peer: P2pPeer) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).upsert_p2p_peer(peer)
    }
    fn p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>> {
        (**self).p2p_peers()
    }
    fn active_p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>> {
        (**self).active_p2p_peers()
    }
    fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_session(session, now)
    }
    fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_computer(computer, now)
    }
    fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_owner(owner, now)
    }
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        (**self).continuation(run, step)
    }
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        (**self).reasoning(run, step)
    }
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        (**self).reasoning_summaries(run, steps)
    }
    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        (**self).reasoning_texts(run, steps)
    }
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        (**self).run_metadata(runs)
    }
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_usage(row)
    }
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        (**self).usage_records(acting_user, since_micros, exclude_personal)
    }
    fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<crate::billing::UsageSummaryAggregates, StoreError>> {
        (**self).usage_summary_aggregates(query)
    }
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).member_month_space_spend(user, month_key)
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        (**self).all_members_month_space_spend(month_key)
    }
    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::billing::MemberComputeTotals>, StoreError>> {
        (**self).compute_totals_by_member(since)
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        (**self).run_costs(runs)
    }
    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        (**self).bot_usage_costs(acting_user, bot, now_micros)
    }
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        (**self).quota_policy()
    }
    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_quota_policy(_policy)
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).set_quota_policy_with_command(write, command, fingerprint, result)
    }
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        (**self).member_quotas()
    }
    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_member_quota(_quota)
    }
    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_member_quota(_user)
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).set_member_quota_with_command(write, command, fingerprint, result)
    }
    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        (**self).unsynced_deployment_usage()
    }
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).unsynced_deployment_pending()
    }
    fn unsynced_deployment_spend_micro_usd(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).unsynced_deployment_spend_micro_usd()
    }
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_deployment_usage_synced(id)
    }
    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_compute_usage(row)
    }
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        (**self).compute_usage_records(since, owner)
    }
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        (**self).unsynced_compute_usage()
    }
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_compute_usage_synced(id)
    }
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).claim_command(command, fingerprint)
    }
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).settle_command(command, result)
    }
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).invalidate_restored_credentials()
    }
    fn refuse_next_append_before_commit_for_test(&self, _prefix: String) {
        (**self).refuse_next_append_before_commit_for_test(_prefix)
    }
    fn enforce_projection_marker_guard_for_test(&self) {
        (**self).enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_min_reader_version(_version)
    }
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        (**self).record_bytes()
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).close()
    }
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).close_without_checkpoint()
    }
    fn close_projected<'a>(
        &'a self,
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        (**self).close_projected(_seq, _next_wakeup_at)
    }
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        (**self).close_projected_releasing_lease(seq, next_wakeup_at)
    }
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).settle_handoff(_now)
    }
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).release()
    }
    fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_next_wakeup_for_test(_at)
    }
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {
        (**self).set_wakeup_context(_context)
    }
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).refresh_wakeup()
    }
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        (**self).simulate_crash_for_test()
    }
}
