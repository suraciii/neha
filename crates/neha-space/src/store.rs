//! The Record storage seam and its backend-neutral types.
//!
//! SQLite is the default backend. A Record implementation owns transaction
//! boundaries, including command idempotency, sequence allocation, Vault
//! atomicity, auxiliary secrets, and Push subscriptions.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::{OnceLock, Weak};

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::record::{Event, EventDraft, EventKind, PageAccess};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;

use crate::commit::CommitPlan;
use crate::config::WorkspaceArchivePolicy;
use crate::home::Home;
#[cfg(feature = "postgres")]
use crate::ownership::OwnershipGuard;
#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;
use crate::projection::ProjectionMetadata;
use crate::state::{BotUsage, FileView, MessageView, PageView, RunView, State};
use archive::WorkspaceArchiveRow;
use background::BackgroundProcessRow;
use rows::{
    ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy, UsageRecordRow,
};

mod append;
pub(crate) mod append_rules;
pub(crate) mod archive;
pub(crate) mod auxiliary;
pub(crate) mod background;
pub(crate) mod billing;
pub(crate) mod channel;
#[cfg(feature = "postgres")]
pub(crate) mod postgres;
pub(crate) mod preload;
pub(crate) mod projected;
mod projection_metadata;
pub(crate) mod read;
mod reads;
pub(crate) mod rows;
pub(crate) mod sqlite;

pub use projected::ProjectedStore;
pub(crate) use projected::{CommitReactor, EventPublisher};
pub use read::FileSearchMatch;
pub use read::PageLibraryRows;
pub use read::ThreadSnapshot;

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
    pub continuation: Option<neha_loop::Continuation>,
}

/// The most reasoning text stored for one Model reply.
pub(crate) const MAX_REASONING_BYTES: usize = 64 * 1024;
/// The most characters a folded reasoning preview carries.
pub(crate) const MAX_REASONING_PREVIEW_CHARS: usize = 160;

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
    pub(crate) fn from_stored(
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

    pub(crate) fn database_counts(&self) -> Result<(i64, i64), StoreError> {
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
    pub(crate) fn from_stored(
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

pub(crate) fn thinking_level_to_text(
    level: Option<ThinkingLevel>,
) -> Result<Option<String>, StoreError> {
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

pub(crate) fn thinking_level_from_text(
    text: Option<String>,
) -> Result<Option<ThinkingLevel>, StoreError> {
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

/// One sealed auxiliary secret as the database stores it.
#[derive(Clone, Debug)]
pub struct StoredSecret {
    /// The stable secret name.
    pub name: String,
    /// AES-256-GCM `nonce || ciphertext || tag`.
    pub ciphertext: Vec<u8>,
    /// When the row was last written, in Unix microseconds.
    pub updated_at: i64,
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

/// The events one append wrote, or the ones the same command wrote before.
#[derive(Clone, Debug)]
pub struct AppendResult {
    /// The recorded events.
    pub events: Vec<Event>,
    /// Whether this call found the command already recorded.
    pub existing: bool,
    /// The command's result, when the record holds it.
    pub result: Option<serde_json::Value>,
}

/// A backend append that also returns the plan validated before COMMIT.
pub(crate) struct PlannedAppend {
    /// The recorded events, or the events a repeated command already wrote.
    pub(crate) result: AppendResult,
    /// The validated plan for a new append; idempotent hits have none.
    pub(crate) plan: Option<CommitPlan>,
}

/// Builds a commit plan after the backend allocates the batch's sequences.
pub(crate) type AppendPlanner =
    Box<dyn FnOnce(Seq, &[Event], neha::time::Timestamp) -> Result<CommitPlan, StoreError> + Send>;

/// Computes the projection's own next wakeup deadline at `now`.
///
/// `None` means no live projection is attached (a bare `Store` in tests or an
/// offline migration); `Some(base)` is the authoritative answer, including
/// `Some(None)` for a Space with no projection deadline. A ledger mutation
/// uses this to refresh `space_next_wakeups` through the same
/// `effective_wakeup` entry point as every event append.
pub(crate) type WakeupBaseProvider =
    Arc<dyn Fn(neha::time::Timestamp) -> Option<Option<neha::time::Timestamp>> + Send + Sync>;

/// The live projection context a backend uses to refresh the wakeup index
/// after a Workspace archive ledger mutation.
///
/// `write_lock` is the projection's commit lock. Ledger mutations take it
/// before their own backend write lock, the same order an event append uses,
/// so the provider observes the State after every committed event and cannot
/// overwrite a newer append's deadline with a stale projection base.
#[derive(Clone)]
pub(crate) struct WakeupContext {
    /// The projection's serialized write lock.
    pub(crate) write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Reads the projection's own wakeup deadline at one instant.
    pub(crate) base: WakeupBaseProvider,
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
pub(crate) struct RawEvent {
    pub(crate) seq: Seq,
    pub(crate) event: Option<Event>,
}

/// A page that includes physical rows skipped by the normal event reader.
#[derive(Clone, Debug)]
pub(crate) struct RawEventPage {
    pub(crate) events: Vec<RawEvent>,
    pub(crate) next: Seq,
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
}

impl RawEventPage {
    /// Validates physical sequence continuity and returns only events this
    /// build can decode. A missing authority row is therefore indistinguishable
    /// from a corrupt record gap and is rejected before projection replay.
    pub(crate) fn into_events(self, cursor: Seq) -> Result<Vec<Event>, StoreError> {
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
    pub(crate) fn into_events_until(
        self,
        cursor: Seq,
        last: Seq,
    ) -> Result<Vec<Event>, StoreError> {
        if self.next > last {
            return Err(StoreError::Corrupt(format!(
                "the record contains events beyond last_seq {last:?}: found {}",
                self.next
            )));
        }
        self.into_events(cursor)
    }
}

pub(crate) trait ReadBackend: Send + Sync {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>>;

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
    #[allow(dead_code)]
    fn preload(
        &self,
        _request: preload::PreloadRequest,
    ) -> BoxFuture<'_, Result<preload::PreloadBatch, preload::PreloadError>> {
        Box::pin(async { Err(preload::PreloadError::Unsupported) })
    }
}

pub(crate) trait RecordBackend: ReadBackend + Send + Sync {
    fn reader(&self) -> Arc<dyn ReadBackend>;
    fn space_scope(&self) -> &str;
    /// Returns the PostgreSQL ownership proof, when this backend has one.
    #[cfg(feature = "postgres")]
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        None
    }
    /// Returns the Pod membership shared by this PostgreSQL Space.
    #[cfg(feature = "postgres")]
    fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>> {
        None
    }
    /// Returns the exact lease shared with this Space's Identity backend.
    #[cfg(feature = "postgres")]
    fn space_lease(&self) -> Option<SpaceLease> {
        None
    }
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
    fn legacy_import_done(&self) -> BoxFuture<'_, Result<bool, StoreError>>;
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>>;
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>>;
    #[cfg(any(test, feature = "test-support"))]
    fn delete_secrets(&self, prefix: String) -> BoxFuture<'_, Result<(), StoreError>>;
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

    /// Claims one external message for delivery; false means it was claimed.
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;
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

    /// Reports whether this backend may persist background processes yet.
    ///
    /// SQLite is always ready because one process owns its database. A
    /// PostgreSQL Space becomes ready only after `--contract` raised
    /// `min_reader_version`, so an N-1 Pod never sees a wake event it cannot
    /// project; the answer latches for the process lifetime.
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

    /// Reports whether this backend may use the Workspace archive ledger yet.
    ///
    /// SQLite is always ready because one process owns its database. A
    /// PostgreSQL Space becomes ready once `neha_schema.min_reader_version`
    /// reaches the fixed [`crate::schema::WORKSPACE_ARCHIVES_SCHEMA_VERSION`]
    /// baseline (schema 45; an expanded 45/45 target already qualifies), so a
    /// schema-45 reader never has an archive row or wakeup it cannot
    /// understand; the answer latches for the process lifetime. Until then
    /// every archive read and write below is a silent no-op, which is what
    /// keeps an expanded but not yet contracted schema safe for N-1 readers.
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
    #[cfg(all(test, feature = "test-support"))]
    fn fail_next_push_subscription_save_for_test(&self);
    fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
    #[cfg(feature = "test-support")]
    fn refuse_next_append_matching_for_test(&self, prefix: String);
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>>;
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>>;
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>>;
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>>;
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>>;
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
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha_loop::Continuation>, StoreError>>;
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
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;
    fn all_members_month_space_spend(
        &self,
        month_key: String,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>>;
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>>;
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>>;
    #[cfg(any(test, feature = "test-support"))]
    fn set_quota_policy(&self, policy: StoredQuotaPolicy) -> BoxFuture<'_, Result<(), StoreError>>;
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>>;
    #[cfg(any(test, feature = "test-support"))]
    fn set_member_quota(&self, quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>>;
    #[cfg(any(test, feature = "test-support"))]
    fn delete_member_quota(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>>;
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
    #[cfg(feature = "test-support")]
    fn refuse_next_append_before_commit_for_test(&self, prefix: String);
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    fn enforce_projection_marker_guard_for_test(&self) {}
    #[cfg(test)]
    fn set_min_reader_version(&self, version: i64) -> BoxFuture<'_, Result<(), StoreError>>;
    /// Returns the backend's durable byte gauge, when it has one.
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(async { Ok(None) })
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>>;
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
    #[cfg(feature = "test-support")]
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
    /// Writes a wakeup deadline through the normal fenced transaction path.
    #[cfg(feature = "test-support")]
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
    #[cfg(feature = "test-support")]
    fn simulate_crash_for_test(&self) {}
}

#[cfg(feature = "test-support")]
static FAIL_LEGACY_MARKER: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<PathBuf>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(feature = "test-support")]
pub(crate) fn legacy_marker_fails_for_test(path: &std::path::Path) -> bool {
    FAIL_LEGACY_MARKER.lock().unwrap().contains(path)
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

    /// Reads only the projection rows needed to route one record page.
    pub async fn routing_for(&self, ids: &RoutingIds) -> Result<Routing, StoreError> {
        self.backend.routing_for(ids).await
    }

    /// Reads the Files one commit batch may point-read from one snapshot.
    #[allow(dead_code)]
    pub(crate) async fn preload(
        &self,
        request: preload::PreloadRequest,
    ) -> Result<preload::PreloadBatch, preload::PreloadError> {
        self.backend.preload(request).await
    }

    /// Reads the projection rows one notification batch needs in one snapshot.
    pub(crate) async fn push_notifications(
        &self,
        request: read::PushNotificationRequest,
    ) -> Result<read::PushNotifications, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PushNotifications(request))
            .await?
            .push_notifications()
    }

    /// Reads Run status counts, recent Runs, and pending Approval count.
    pub(crate) async fn projection_metrics(&self) -> Result<read::ProjectionMetrics, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Metrics)
            .await?
            .metrics()
    }

    /// Reads only the active Run status counts exported by `/metrics`.
    pub(crate) async fn run_status_counts(&self) -> Result<read::RunStatusCounts, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunStatusCounts)
            .await?
            .run_status_counts()
    }

    /// Reads the latest projected quiet check that owns a Standing Work firing.
    pub(crate) async fn standing_baseline(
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

    /// Reads every Thread of a Group, most recently active first.
    pub async fn threads_for_group(&self, group: Id) -> Result<Vec<ThreadSnapshot>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Threads { group })
            .await?
            .threads()
    }

    /// Reads a Conversation's Files after a cursor, oldest first.
    pub async fn files_after(&self, chat: Id, after: Seq) -> Result<Vec<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Files { chat, after })
            .await?
            .files()
    }

    /// Reads the Tasks of the named Groups in one projection snapshot.
    pub(crate) async fn tasks_for_groups(
        &self,
        groups: &[Id],
        ready_only: bool,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                ready_only,
            })
            .await?
            .tasks()
    }

    /// Reads one Task from its projection row.
    pub(crate) async fn task_by_id(
        &self,
        task: Id,
    ) -> Result<Option<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Task { task })
            .await?
            .task()
    }

    /// Reads one Message from its projection row.
    pub(crate) async fn message_by_id(
        &self,
        message: Id,
    ) -> Result<Option<MessageView>, StoreError> {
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
    pub(crate) async fn run_identity(
        &self,
        run: Id,
    ) -> Result<Option<read::RunIdentity>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunIdentity { run })
            .await?
            .run_identity()
    }

    /// Reads one Run of any status with its projected actions and auxiliary
    /// history fields from one SQL snapshot.
    pub(crate) async fn run_snapshot(
        &self,
        run: Id,
    ) -> Result<Option<read::RunSnapshot>, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::One(run)))
            .await?
            .runs()?
            .runs
            .pop())
    }

    /// Reads the terminal page and active markers for one Run list scope.
    pub(crate) async fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::List(query)))
            .await?
            .runs()
    }

    /// Reads the child Runs one trace header lists.
    pub(crate) async fn run_children(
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
    pub(crate) async fn runs_by_ids(
        &self,
        runs: &[Id],
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Ids(
                runs.to_vec(),
            )))
            .await?
            .runs()
    }

    /// Reads Subagent history without scanning Hot Runs or Messages.
    pub(crate) async fn subagent_runs(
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

    /// Reads one File's immutable projection row.
    pub async fn file_by_id(&self, file: Id) -> Result<Option<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::File { file })
            .await?
            .file()
    }

    /// Reads one Run action's picture digest with the Run identity and cursor
    /// the route uses to choose between this snapshot and a later Hot read.
    pub(crate) async fn action_image(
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
        self.backend
            .projection_read(read::ReadRequest::SearchMessages(read::MessageSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                files_only,
                since,
                until,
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
        self.backend
            .projection_read(read::ReadRequest::SearchFiles(read::FileSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                since,
                until,
                limit,
            }))
            .await?
            .search_files()
    }

    /// Wraps a backend for in-module contract tests.
    #[cfg(test)]
    pub(crate) fn from_backend(backend: Arc<dyn ReadBackend>) -> Self {
        Self { backend }
    }
}

/// A Space's record.
#[derive(Clone)]
pub struct Store {
    backend: Arc<dyn RecordBackend>,
    database_path: Option<PathBuf>,
    #[cfg(any(test, feature = "test-support"))]
    projected: OnceLock<Weak<ProjectedStore>>,
}

/// Set by a test to make the next background-row write fail.
#[cfg(any(test, feature = "test-support"))]
static REFUSE_BACKGROUND_INSERT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Makes the next background-row insert fail once, for a test.
#[cfg(test)]
pub(crate) fn refuse_next_background_insert_for_test() {
    REFUSE_BACKGROUND_INSERT.store(true, std::sync::atomic::Ordering::SeqCst);
}

impl Store {
    /// Opens the record in a home, creating or migrating it as needed.
    pub async fn open(home: &Home) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(sqlite::SqliteStore::open(home).await?),
            Some(home.db_path()),
        ))
    }

    /// Opens the record, using a known hosted Space identity on first open.
    pub async fn open_with_space(home: &Home, space_id: Option<&str>) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(sqlite::SqliteStore::open_with_space(home, space_id).await?),
            Some(home.db_path()),
        ))
    }

    /// Opens a Space in the process-wide PostgreSQL pool.
    #[cfg(feature = "postgres")]
    #[cfg(test)]
    pub(crate) async fn open_postgres(
        pool: sqlx::PgPool,
        space_id: Id,
    ) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(postgres::PostgresStore::open(pool, space_id).await?),
            None,
        ))
    }

    /// Opens a Space under an existing Pod membership row.
    #[cfg(feature = "postgres")]
    pub(crate) async fn open_postgres_with_node(
        pool: sqlx::PgPool,
        control_pool: sqlx::PgPool,
        space_id: Id,
        node: Option<Arc<crate::postgres::cluster::ClusterNode>>,
    ) -> Result<Self, StoreError> {
        Ok(Self::from_backend(
            Arc::new(
                postgres::PostgresStore::open_postgres_with_control(
                    pool,
                    control_pool,
                    space_id,
                    node,
                )
                .await?,
            ),
            None,
        ))
    }

    /// Wraps an already opened backend.
    pub(crate) fn from_backend(
        backend: Arc<dyn RecordBackend>,
        database_path: Option<PathBuf>,
    ) -> Self {
        Self {
            backend,
            database_path,
            #[cfg(any(test, feature = "test-support"))]
            projected: OnceLock::new(),
        }
    }

    /// Returns the database file the metrics gauge measures, when the backend
    /// keeps one on local disk.
    pub(crate) fn database_file(&self) -> Option<&Path> {
        self.database_path.as_deref()
    }

    /// Returns the durable byte gauge for the selected backend.
    pub(crate) async fn record_bytes(&self) -> Result<Option<u64>, StoreError> {
        self.backend.record_bytes().await
    }

    /// Returns a reader that can read the record without the writer.
    #[must_use]
    pub fn reader(&self) -> StoreReader {
        StoreReader {
            backend: self.backend.reader(),
        }
    }

    /// Returns the stable scope bound into auxiliary-secret ciphertext.
    #[must_use]
    pub fn space_scope(&self) -> &str {
        self.backend.space_scope()
    }

    /// Returns the active single-writer proof for teardown and Worker epochs.
    #[cfg(feature = "postgres")]
    pub(crate) fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        self.backend.ownership_guard()
    }

    /// Returns the Pod membership for heartbeat-driven self-fencing.
    #[cfg(feature = "postgres")]
    pub(crate) fn cluster_node(&self) -> Option<Arc<crate::postgres::cluster::ClusterNode>> {
        self.backend.cluster_node()
    }

    /// Returns the exact PostgreSQL lease shared with this Space's Identity backend.
    #[cfg(feature = "postgres")]
    pub(crate) fn space_lease(&self) -> Option<SpaceLease> {
        self.backend.space_lease()
    }

    /// Appends the events of one command, or returns the ones it wrote before.
    pub async fn append(&self, request: AppendRequest) -> Result<AppendResult, StoreError> {
        let appended = self.backend.append(request).await?;
        #[cfg(any(test, feature = "test-support"))]
        if !appended.existing
            && let Some(projected) = self.projected_for_test()
        {
            projected.advance_raw_append_for_test(&appended.events);
        }
        Ok(appended)
    }

    /// Attaches the live projection for test-support callers that hold a Record.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn attach_projected_for_test(&self, projected: &Arc<ProjectedStore>) {
        let _ = self.projected.set(Arc::downgrade(projected));
    }

    /// Returns the live projection for test-support callers that hold a Record.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn projected_for_test(&self) -> Option<Arc<ProjectedStore>> {
        self.projected.get().and_then(Weak::upgrade)
    }

    /// Appends through a backend transaction after validating a commit plan.
    pub(crate) async fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> Result<PlannedAppend, StoreError> {
        self.backend.append_planned(request, planner).await
    }

    /// Reads up to `limit` events after a cursor.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        self.backend.events_from(cursor, limit).await
    }

    /// Returns the cursor of the last recorded event.
    pub async fn last_seq(&self) -> Result<Seq, StoreError> {
        self.backend.last_seq().await
    }

    /// Reads the trust markers and required entity DTOs in one snapshot.
    pub(crate) async fn projection_metadata(&self) -> Result<ProjectionMetadata, StoreError> {
        self.backend.projection_metadata().await
    }

    /// Rebuilds entities and all projection tables from seq0 under the
    /// backend's normal writer fence.
    pub(crate) async fn rebuild_projections(&self) -> Result<(State, Seq), StoreError> {
        self.backend.rebuild_projections().await
    }

    /// Replays the whole record into a projection.
    pub async fn replay(&self, projection: &mut impl Projection) -> Result<Seq, StoreError> {
        self.backend.replay(projection).await
    }

    /// Returns a recorded command, if the record holds it.
    pub async fn command(&self, command: Id) -> Result<Option<CommandRecord>, StoreError> {
        self.backend.command(command).await
    }

    /// Reads the current values of the named Vault entries.
    pub async fn vault_values_for(
        &self,
        entries: &[Id],
    ) -> Result<HashMap<Id, StoredVaultValue>, StoreError> {
        self.backend.vault_values_for(entries).await
    }

    /// Records a command's result without appending events.
    pub async fn record_command_result(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.backend
            .record_command_result(command, fingerprint.into(), result)
            .await
    }

    /// Claims a command identifier before an idempotent effect runs.
    pub async fn claim_command(
        &self,
        command: Id,
        fingerprint: impl Into<String>,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .claim_command(command, fingerprint.into())
            .await
    }

    /// Returns the provider-native state recorded for one run step.
    pub async fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<neha_loop::Continuation>, StoreError> {
        self.backend.continuation(run, step).await
    }

    /// Returns one Run step's stored reasoning text.
    pub async fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> Result<Option<StoredReasoning>, StoreError> {
        self.backend.reasoning(run, step).await
    }

    /// Returns reasoning display metadata for the requested steps without text.
    pub async fn reasoning_summaries(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, ReasoningSummary>, StoreError> {
        self.backend.reasoning_summaries(run, steps).await
    }

    /// Returns the bounded stored reasoning text for several Steps in one
    /// batch, without one query per inline field.
    pub async fn reasoning_texts(
        &self,
        run: Id,
        steps: &[u32],
    ) -> Result<HashMap<u32, String>, StoreError> {
        self.backend.reasoning_texts(run, steps).await
    }

    /// Returns Model metadata and reasoning presence for the requested Runs.
    pub async fn run_metadata(
        &self,
        runs: &[Id],
    ) -> Result<HashMap<Id, StoredRunMetadata>, StoreError> {
        self.backend.run_metadata(runs).await
    }

    /// Reads only the identity, Thread anchor, and status used by Hot gates.
    pub(crate) async fn run_identity(
        &self,
        run: Id,
    ) -> Result<Option<read::RunIdentity>, StoreError> {
        self.reader().run_identity(run).await
    }

    /// Reads one Run of any status with its projected actions.
    pub(crate) async fn run_snapshot(
        &self,
        run: Id,
    ) -> Result<Option<read::RunSnapshot>, StoreError> {
        self.reader().run_snapshot(run).await
    }

    /// Reads one terminal Run page and its active markers.
    pub(crate) async fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().run_page(query).await
    }

    /// Reads the child Runs one trace header lists.
    pub(crate) async fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader()
            .run_children(parent, acting, chat, limit)
            .await
    }

    /// Reads the named Runs needed to fill Message summaries.
    pub(crate) async fn runs_by_ids(
        &self,
        runs: &[Id],
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.reader().runs_by_ids(runs).await
    }

    /// Reads Subagent history without scanning Hot Runs or Messages.
    pub(crate) async fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> Result<read::SubagentBatch, StoreError> {
        self.reader().subagent_runs(query).await
    }

    /// Settles a command claimed before its effect ran.
    pub async fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.backend.settle_command(command, result).await
    }

    /// Stores one sealed auxiliary secret, replacing its previous value.
    pub(crate) async fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.backend.put_secret(name, ciphertext).await
    }

    /// Replaces one sealed auxiliary secret only while it still holds
    /// `expected`.
    ///
    /// The compare and the write are one statement, so a caller that read the
    /// row earlier cannot overwrite a concurrent rotation, sign-in, or delete
    /// that landed in between.
    pub(crate) async fn replace_secret(
        &self,
        name: &str,
        expected: &[u8],
        ciphertext: Vec<u8>,
    ) -> Result<bool, StoreError> {
        self.backend
            .replace_secret(name, expected, ciphertext)
            .await
    }

    /// Returns the stored ciphertext for one auxiliary secret.
    pub(crate) async fn secret(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend.secret(name).await
    }

    /// Returns the stored ciphertexts for a batch of auxiliary secret names.
    pub(crate) async fn secrets_for(
        &self,
        names: &[String],
    ) -> Result<HashMap<String, Vec<u8>>, StoreError> {
        if names.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend.secrets_for(names).await
    }

    /// Returns the KEK-sealed master key, when this Space already has one.
    pub(crate) async fn master_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.backend.master_key(self.space_scope()).await
    }

    /// Inserts a sealed master key only when this Space has none, then returns
    /// the winning ciphertext.
    pub(crate) async fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        if space_scope != self.space_scope() {
            return Err(StoreError::Corrupt(
                "the master-key scope does not belong to this Space".to_owned(),
            ));
        }
        self.backend
            .get_or_create_master_key(space_scope, ciphertext)
            .await
    }

    /// Returns whether any master-key-encrypted table holds a row.
    pub(crate) async fn has_encrypted_rows(&self) -> Result<bool, StoreError> {
        self.backend.has_encrypted_rows().await
    }

    /// Returns whether the one-time legacy auxiliary import committed.
    pub(crate) async fn legacy_import_done(&self) -> Result<bool, StoreError> {
        self.backend.legacy_import_done().await
    }

    /// Inserts a sealed secret only when its name is absent.
    pub(crate) async fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, StoreError> {
        self.backend.get_or_create_secret(name, ciphertext).await
    }

    /// Removes one auxiliary secret.
    pub(crate) async fn delete_secret(&self, name: String) -> Result<(), StoreError> {
        self.backend.delete_secret(name).await
    }

    /// Removes every auxiliary secret whose name starts with `prefix`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn delete_secrets(&self, prefix: String) -> Result<(), StoreError> {
        self.backend.delete_secrets(prefix).await
    }

    /// Returns every external channel connection of this Space.
    pub(crate) async fn channel_connections(
        &self,
    ) -> Result<Vec<StoredChannelConnection>, StoreError> {
        self.backend.channel_connections().await
    }

    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    pub(crate) async fn channel_connection(
        &self,
        id: Id,
    ) -> Result<Option<StoredChannelConnection>, StoreError> {
        self.backend.channel_connection(id).await
    }

    /// Inserts or replaces one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    pub(crate) async fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> Result<(), StoreError> {
        self.backend.save_channel_connection(connection).await
    }

    /// Removes one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    pub(crate) async fn delete_channel_connection(&self, id: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_connection(id).await
    }

    /// Claims the poller lease for one connection.
    pub(crate) async fn claim_channel_connection(
        &self,
        id: Id,
        generation: i64,
        pod_id: &str,
        lease_us: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .claim_channel_connection(id, generation, pod_id, lease_us)
            .await
    }

    /// Releases one connection's poller lease while this Pod still owns it.
    pub(crate) async fn release_channel_poll(
        &self,
        id: Id,
        pod_id: &str,
        generation: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .release_channel_poll(id, pod_id, generation)
            .await
    }

    /// Writes one connection's poll cursor only while its token generation is current.
    pub(crate) async fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_cursor(id, generation, pod_id, cursor)
            .await
    }

    /// Resumes one connection only when its pause has expired.
    pub(crate) async fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .resume_channel_inbound(id, generation, now)
            .await
    }

    /// Writes one connection's status only while its token generation is current.
    pub(crate) async fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_status(id, generation, status, last_error, paused_until)
            .await
    }

    /// Changes one connection's target and/or sync mode without touching poll
    /// state.
    pub(crate) async fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> Result<bool, StoreError> {
        self.backend
            .update_channel_settings(id, target, sync_mode)
            .await
    }

    /// Records one inbound message's reply context without touching the cursor.
    pub(crate) async fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .record_channel_inbound(id, context_token, last_inbound_at, updated_at)
            .await
    }

    /// Reports whether one external message was already routed.
    pub(crate) async fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<bool, StoreError> {
        self.backend
            .channel_inbound_seen(connection, message_id)
            .await
    }

    /// Stores one connection and its sealed token in one transaction.
    pub(crate) async fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> Result<(), StoreError> {
        self.backend
            .save_channel_connection_with_secret(row, secret_name, sealed)
            .await
    }

    /// Removes one connection, its origins, markers, and sealed token together.
    pub(crate) async fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_channel_connection_with_secret(id, secret_name)
            .await
    }

    /// Returns the persisted short tag of one Approval.
    pub(crate) async fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> Result<Option<String>, StoreError> {
        self.backend
            .channel_approval_tag(connection, approval)
            .await
    }

    /// Persists one Approval's final short tag; an existing row wins.
    pub(crate) async fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .record_channel_approval_tag(connection, approval, tag, created_at)
            .await
    }

    /// Resolves one persisted short tag to its Approval.
    pub(crate) async fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> Result<Option<Id>, StoreError> {
        self.backend.channel_approval_for_tag(connection, tag).await
    }

    /// Claims one external message for delivery; false means it was claimed.
    pub(crate) async fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .begin_channel_inbound(connection, message_id, created_at)
            .await
    }

    /// Records that one external message was routed.
    pub(crate) async fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .mark_channel_inbound(connection, message_id, action, created_at)
            .await
    }

    /// Forgets one routed-message receipt so a failed delivery retries.
    pub(crate) async fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> Result<(), StoreError> {
        self.backend
            .unmark_channel_inbound(connection, message_id)
            .await
    }

    /// Removes the routed-message records of one connection.
    pub(crate) async fn delete_channel_inbound(&self, connection: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_inbound(connection).await
    }

    /// Returns the connection that started one Run, when a channel did.
    pub(crate) async fn channel_run_origin(&self, run: Id) -> Result<Option<Id>, StoreError> {
        self.backend.channel_run_origin(run).await
    }

    /// Records the connection that started one Run, idempotently.
    pub(crate) async fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> Result<(), StoreError> {
        self.backend
            .record_channel_run_origin(run, connection)
            .await
    }

    /// Removes every Run origin of one connection.
    pub(crate) async fn delete_channel_run_origins(
        &self,
        connection: Id,
    ) -> Result<u64, StoreError> {
        self.backend.delete_channel_run_origins(connection).await
    }

    /// Removes the Run origin of one terminal Run.
    pub(crate) async fn delete_channel_run_origin(&self, run: Id) -> Result<(), StoreError> {
        self.backend.delete_channel_run_origin(run).await
    }

    /// Removes every connection of one User and returns their identifiers.
    pub(crate) async fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> Result<Vec<Id>, StoreError> {
        self.backend.delete_channel_connections_for_user(user).await
    }

    // The background-process methods are called by the persistent-terminal
    // runtime slice. Until that slice lands, the store contract tests are their
    // only callers, so the crate would otherwise flag them as dead code.

    /// Reports whether this backend may persist background processes yet.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_ready(&self) -> Result<bool, StoreError> {
        self.backend.background_processes_ready().await
    }

    /// Inserts or replaces one background process.
    #[allow(dead_code)]
    pub(crate) async fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> Result<(), StoreError> {
        // A test can make the next durable write fail to prove that a start
        // which cannot be recorded is stopped again instead of running as an
        // orphan no read, cascade, or wake can reach.
        #[cfg(any(test, feature = "test-support"))]
        if REFUSE_BACKGROUND_INSERT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::Corrupt(
                "a test refused this background row".to_owned(),
            ));
        }
        self.backend.insert_background_process(row).await
    }

    /// Returns one background process, when this Space records it.
    #[allow(dead_code)]
    pub(crate) async fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> Result<Option<BackgroundProcessRow>, StoreError> {
        self.backend.background_process(computer, session).await
    }

    /// Returns every background process one owner holds in one Bot.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend
            .background_processes_for_owner(bot, owner_key)
            .await
    }

    /// Returns every background process one Bot started.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend.background_processes_for_bot(bot).await
    }

    /// Returns every background process one Computer holds.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend
            .background_processes_for_computer(computer)
            .await
    }

    /// Returns every background process this Space records.
    #[allow(dead_code)]
    pub(crate) async fn background_processes_all(
        &self,
    ) -> Result<Vec<BackgroundProcessRow>, StoreError> {
        self.backend.background_processes_all().await
    }

    /// Records that one background process exited.
    #[allow(dead_code)]
    pub(crate) async fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> Result<(), StoreError> {
        self.backend
            .mark_background_process_exited(computer, session, exit_code, exited_at)
            .await
    }

    /// Replaces one background process's armed silence watch.
    #[allow(dead_code)]
    pub(crate) async fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> Result<(), StoreError> {
        self.backend
            .update_background_process_watch(
                computer,
                session,
                watch_id,
                watch_idle_secs,
                watch_max_secs,
            )
            .await
    }

    /// Increments one process's automatic-wake count and returns the new value.
    #[allow(dead_code)]
    pub(crate) async fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> Result<u32, StoreError> {
        self.backend
            .bump_background_process_auto_wakes(computer, session)
            .await
    }

    /// Clears one armed silence watch when it is still `watch_id`.
    #[allow(dead_code)]
    pub(crate) async fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> Result<u64, StoreError> {
        self.backend
            .clear_background_process_watch(computer, session, watch_id)
            .await
    }

    /// Clears the automatic-wake budget of every running process one owner
    /// holds.
    #[allow(dead_code)]
    pub(crate) async fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> Result<u64, StoreError> {
        self.backend
            .reset_background_process_auto_wakes(owner_key)
            .await
    }

    /// Removes one background process.
    #[allow(dead_code)]
    pub(crate) async fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_background_process(computer, session)
            .await
    }

    /// Reports whether this backend may use the Workspace archive ledger.
    #[allow(dead_code)]
    pub(crate) async fn workspace_archives_ready(&self) -> Result<bool, StoreError> {
        self.backend.workspace_archives_ready().await
    }

    /// Sets the number of silent days before an eligible Workspace is
    /// archived. Zero disables archiving.
    #[allow(dead_code)]
    pub(crate) fn set_workspace_archive_idle_days(&self, idle_days: u32) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.idle_days = idle_days;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Enables or disables archiving. An `NEHA_WORKER_ALWAYS_ON=1` deployment
    /// disables it so no archive deadline is ever scheduled or acted on.
    #[allow(dead_code)]
    pub(crate) fn set_workspace_archive_enabled(&self, enabled: bool) {
        let mut policy = self.backend.workspace_archive_policy();
        policy.enabled = enabled;
        self.backend.set_workspace_archive_policy(policy);
    }

    /// Returns the installed Workspace archive policy.
    #[allow(dead_code)]
    pub(crate) fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        self.backend.workspace_archive_policy()
    }

    /// Inserts or replaces one Workspace archive row.
    #[allow(dead_code)]
    pub(crate) async fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> Result<(), StoreError> {
        self.backend.upsert_workspace_archive(row).await
    }

    /// Returns one Hosted Computer's archive row.
    #[allow(dead_code)]
    pub(crate) async fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
        self.backend.computer_workspace_archive(computer).await
    }

    /// Returns every Workspace archive row this Space records.
    #[allow(dead_code)]
    pub(crate) async fn computer_workspace_archives(
        &self,
    ) -> Result<Vec<WorkspaceArchiveRow>, StoreError> {
        self.backend.computer_workspace_archives().await
    }

    /// Records a wake or activity of one Hosted Computer.
    ///
    /// A deployment with archiving disabled (`idle_days == 0` or an
    /// always-on Worker policy) skips this tracking write entirely: no ledger
    /// row is created and no transaction runs. Once archiving is enabled, the
    /// first wake or Bot removal creates the row that tracking would have
    /// kept. State-machine transitions (`begin`/`complete`/`fail`/`delete`)
    /// still operate on rows written before the switch was turned off.
    #[allow(dead_code)]
    pub(crate) async fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.record_workspace_awake(computer, now).await
    }

    /// Records that the last Bot was removed from one Hosted Computer.
    ///
    /// Skipped while archiving is disabled, like `record_workspace_awake`.
    #[allow(dead_code)]
    pub(crate) async fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.record_computer_unassigned(computer, now).await
    }

    /// Clears `unassigned_since` when a Bot is assigned to one Computer.
    ///
    /// Skipped while archiving is disabled, like `record_workspace_awake`.
    #[allow(dead_code)]
    pub(crate) async fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<(), StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(());
        }
        self.backend.clear_computer_unassigned(computer, now).await
    }

    /// Refreshes one existing archive row's activity time atomically.
    ///
    /// Only `last_awake_at` and `updated_at` move; `unassigned_since`,
    /// `state`, generation, and object metadata are preserved, so a stop
    /// cannot overwrite a concurrent Bot removal's `unassigned_since` with a
    /// stale full-row snapshot. A missing row returns `false` without
    /// creating anything. A deployment with archiving disabled is a no-op
    /// (`false`), matching the tracking writers.
    #[allow(dead_code)]
    pub(crate) async fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(false);
        }
        self.backend.record_workspace_activity(computer, now).await
    }

    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation, or `None` when no active row exists.
    ///
    /// `object_key` is the nonce-bearing object the transfer will upload. It
    /// is persisted on the `active -> archiving` CAS before any Job starts, so
    /// a crash leaves the exact pending object addressable. An empty key is
    /// refused before any write.
    #[allow(dead_code)]
    pub(crate) async fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: &str,
    ) -> Result<Option<i64>, StoreError> {
        if object_key.is_empty() {
            return Err(StoreError::Corrupt(
                "a Workspace archive object key must not be empty".to_owned(),
            ));
        }
        self.backend
            .begin_workspace_archive(computer, now, object_key.to_owned())
            .await
    }

    /// Moves one active Workspace's archive deadline to the next idle window.
    ///
    /// Only `active` rows are updated (`last_awake_at = now`,
    /// `unassigned_since = NULL`, `updated_at = now`); state, generation, and
    /// object metadata are preserved. A missing row or a policy-off deployment
    /// is a no-op returning `false`. The PostgreSQL backend refreshes
    /// `space_next_wakeups` in the same fenced transaction.
    #[allow(dead_code)]
    pub(crate) async fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        if !self.backend.workspace_archive_policy().is_active() {
            return Ok(false);
        }
        self.backend.defer_workspace_archive(computer, now).await
    }

    /// Records a verified archive object and moves `archiving -> archived`.
    #[allow(dead_code)]
    pub(crate) async fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
            .await
    }

    /// Rolls a failed archive attempt back from `archiving -> active`.
    #[allow(dead_code)]
    pub(crate) async fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend
            .fail_workspace_archive(computer, generation, now)
            .await
    }

    /// Moves one verified archived Workspace into `restoring`.
    #[allow(dead_code)]
    pub(crate) async fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend.begin_workspace_restore(computer, now).await
    }

    /// Completes a restore: `restoring -> active`, awake now.
    #[allow(dead_code)]
    pub(crate) async fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> Result<bool, StoreError> {
        self.backend.complete_workspace_restore(computer, now).await
    }

    /// Rolls a failed restore back to `archived`, optionally advancing the
    /// restore generation.
    #[allow(dead_code)]
    pub(crate) async fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> Result<Option<WorkspaceArchiveRow>, StoreError> {
        self.backend
            .fail_workspace_restore(computer, bump_generation, now)
            .await
    }

    /// Removes one Computer's archive row.
    #[allow(dead_code)]
    pub(crate) async fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> Result<(), StoreError> {
        self.backend
            .delete_computer_workspace_archive(computer)
            .await?;
        Ok(())
    }

    /// Removes an archived Computer's ledger row and settles the reset command
    /// in one transaction.
    ///
    /// The PostgreSQL backend also refreshes `space_next_wakeups` in that
    /// transaction (when the archive gate is open). A missing command follows
    /// the ordinary `settle_command` semantics (`UnclaimedCommand`), rolling
    /// the whole transaction back so the ledger row remains for a retry. An
    /// already-settled command is idempotent. Returns whether the ledger row
    /// was removed.
    #[allow(dead_code)]
    pub(crate) async fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> Result<bool, StoreError> {
        self.backend
            .settle_archived_reset(computer, command, result)
            .await
    }

    /// Returns the earliest archive deadline across this Space's active rows.
    #[allow(dead_code)]
    pub(crate) async fn earliest_archive_due_at(
        &self,
    ) -> Result<Option<neha::time::Timestamp>, StoreError> {
        self.backend.earliest_archive_due_at().await
    }

    /// Attaches or clears the live projection context used to refresh the
    /// wakeup index after a Workspace archive ledger mutation.
    pub(crate) fn set_wakeup_context(&self, context: Option<WakeupContext>) {
        self.backend.set_wakeup_context(context);
    }

    /// Recomputes `space_next_wakeups` from the live projection base and the
    /// archive ledger through the one authoritative wakeup calculation.
    #[allow(dead_code)]
    pub(crate) async fn refresh_wakeup(&self) -> Result<(), StoreError> {
        self.backend.refresh_wakeup().await
    }

    /// Returns every stored Web Push subscription.
    pub(crate) async fn push_subscriptions(
        &self,
    ) -> Result<Vec<StoredPushSubscription>, StoreError> {
        self.backend.push_subscriptions().await
    }

    /// Replaces the complete Web Push subscription set in one transaction.
    pub(crate) async fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        self.backend.save_push_subscriptions(subscriptions).await
    }

    /// Makes the next Push subscription save fail before commit, once.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn fail_next_push_subscription_save_for_test(&self) {
        self.backend.fail_next_push_subscription_save_for_test();
    }

    /// Imports legacy files without replacing rows the database already owns.
    pub(crate) async fn import_legacy_state(
        &self,
        secrets: Vec<StoredSecret>,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> Result<(), StoreError> {
        self.backend
            .import_legacy_state(secrets, subscriptions)
            .await
    }

    /// Clears credentials that must not survive an offline deployment restore.
    pub(crate) async fn invalidate_restored_credentials(&self) -> Result<(), StoreError> {
        self.backend.invalidate_restored_credentials().await
    }

    /// Records the oldest reader version the writer declares.
    #[cfg(test)]
    pub(crate) async fn set_min_reader_version(&self, version: i64) -> Result<(), StoreError> {
        self.backend.set_min_reader_version(version).await
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail,
    /// once, before the record transaction starts.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_matching_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_matching_for_test(prefix.into());
    }

    /// Makes the next append whose fingerprint starts with `prefix` fail just
    /// before commit, once.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_append_before_commit_for_test(&self, prefix: impl Into<String>) {
        self.backend
            .refuse_next_append_before_commit_for_test(prefix.into());
    }

    /// Makes the legacy import marker read fail for one test database.
    #[cfg(feature = "test-support")]
    pub fn fail_legacy_import_done_for_test(path: &std::path::Path) {
        FAIL_LEGACY_MARKER
            .lock()
            .unwrap()
            .insert(path.to_path_buf());
    }

    /// Restores legacy import marker reads after a test failure injection.
    #[cfg(feature = "test-support")]
    pub fn reset_legacy_import_done_for_test(path: &std::path::Path) {
        FAIL_LEGACY_MARKER.lock().unwrap().remove(path);
    }

    /// Stops the writer and closes the record.
    pub async fn close(self) -> Result<(), StoreError> {
        self.backend.close().await
    }

    /// Closes the backend without writing a caller-owned projection snapshot.
    pub(crate) async fn close_without_checkpoint(&self) -> Result<(), StoreError> {
        self.backend.close().await
    }

    /// Updates the wakeup index, verifies projection continuity, and closes.
    pub(crate) async fn close_projected(
        &self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend.close_projected(seq, next_wakeup_at).await
    }

    /// Checkpoints the wakeup index and releases the writer lease atomically.
    pub(crate) async fn close_projected_releasing_lease(
        &self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend
            .close_projected_releasing_lease(seq, next_wakeup_at)
            .await
    }

    /// Writes a due-now handoff wakeup and releases the writer lease atomically.
    pub(crate) async fn settle_handoff(
        &self,
        now: neha::time::Timestamp,
    ) -> Result<(), StoreError> {
        self.backend.settle_handoff(now).await
    }

    /// Persists one immutable usage billing row idempotently.
    pub async fn record_usage(&self, row: &UsageRecordRow) -> Result<(), StoreError> {
        self.backend.record_usage(row.clone()).await
    }

    /// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
    pub async fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> Result<Vec<UsageRecordRow>, StoreError> {
        self.backend
            .usage_records(acting_user, since_micros, exclude_personal)
            .await
    }

    /// Sums one Member's Space-provided (Space + Deployment) spend in `month_key`.
    pub async fn member_month_space_spend(
        &self,
        user: Id,
        month_key: &str,
    ) -> Result<u64, StoreError> {
        self.backend
            .member_month_space_spend(user, month_key.to_owned())
            .await
    }

    /// Sums every Member's Space-provided spend in `month_key`.
    pub async fn all_members_month_space_spend(
        &self,
        month_key: &str,
    ) -> Result<HashMap<Id, u64>, StoreError> {
        self.backend
            .all_members_month_space_spend(month_key.to_owned())
            .await
    }

    /// Sums recorded ledger cost and scope for each requested Run id.
    pub async fn run_costs(&self, runs: &[Id]) -> Result<HashMap<Id, RunCostTotals>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend.run_costs(runs.to_vec()).await
    }

    /// Reads the Space's monthly Member quota policy and optional Deployment default.
    pub async fn quota_policy(&self) -> Result<StoredQuotaPolicy, StoreError> {
        self.backend.quota_policy().await
    }

    /// Saves the Space's monthly Member quota policy and optional Deployment default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_quota_policy(&self, policy: &StoredQuotaPolicy) -> Result<(), StoreError> {
        self.backend.set_quota_policy(policy.clone()).await
    }

    /// Applies one targeted `space_quota_policy` update and records its command
    /// result in one atomic transaction.
    ///
    /// Returns `Ok(Some(record))` when `command` was already recorded with a
    /// matching fingerprint, leaving `space_quota_policy` untouched.
    pub async fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .set_quota_policy_with_command(write, command, fingerprint.into(), result)
            .await
    }

    /// Lists all per-Member monthly quota overrides.
    pub async fn member_quotas(&self) -> Result<Vec<StoredMemberQuota>, StoreError> {
        self.backend.member_quotas().await
    }

    /// Upserts one Member's monthly quota override.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_member_quota(&self, quota: &StoredMemberQuota) -> Result<(), StoreError> {
        self.backend.set_member_quota(quota.clone()).await
    }

    /// Removes one Member's override so they inherit the Space default.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn delete_member_quota(&self, user: Id) -> Result<(), StoreError> {
        self.backend.delete_member_quota(user).await
    }

    /// Applies one per-Member quota mutation and records its command result in
    /// one atomic transaction.
    ///
    /// Returns `Ok(Some(record))` when `command` was already recorded with a
    /// matching fingerprint, leaving `space_member_quotas` untouched.
    pub async fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: impl Into<String>,
        result: serde_json::Value,
    ) -> Result<Option<CommandRecord>, StoreError> {
        self.backend
            .set_member_quota_with_command(write, command, fingerprint.into(), result)
            .await
    }

    /// Lists Deployment ledger rows whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_deployment_usage(&self) -> Result<Vec<UsageRecordRow>, StoreError> {
        self.backend.unsynced_deployment_usage().await
    }

    /// Returns whether any Model or Hosted Compute ledger row still awaits its
    /// Control Plane debit.
    pub async fn unsynced_deployment_pending(&self) -> Result<bool, StoreError> {
        self.backend.unsynced_deployment_pending().await
    }

    /// Sums local Deployment ledger costs whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_deployment_spend_micro_usd(&self) -> Result<u64, StoreError> {
        self.backend.unsynced_deployment_spend_micro_usd().await
    }

    /// Marks one Deployment ledger row synced after the Control Plane confirms its debit.
    pub async fn mark_deployment_usage_synced(&self, id: Id) -> Result<(), StoreError> {
        self.backend.mark_deployment_usage_synced(id).await
    }

    /// Records one immutable Hosted Compute ledger row.
    pub async fn record_compute_usage(&self, row: ComputeUsageRecordRow) -> Result<(), StoreError> {
        self.backend.record_compute_usage(row).await
    }

    /// Lists Hosted Compute ledger rows since a bound, optionally for one owner.
    pub async fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
        self.backend.compute_usage_records(since, owner).await
    }

    /// Lists Hosted Compute ledger rows whose Control Plane debit has not yet confirmed.
    pub async fn unsynced_compute_usage(&self) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
        self.backend.unsynced_compute_usage().await
    }

    /// Marks one Hosted Compute ledger row synced after the Control Plane confirms its debit.
    pub async fn mark_compute_usage_synced(&self, id: Id) -> Result<(), StoreError> {
        self.backend.mark_compute_usage_synced(id).await
    }

    /// Releases this Store's ownership proof after its runtime unloaded.
    #[cfg(feature = "test-support")]
    pub(crate) async fn release(&self) -> Result<(), StoreError> {
        self.backend.release().await
    }

    /// Writes a wakeup deadline through the normal fenced transaction path.
    #[cfg(feature = "test-support")]
    pub(crate) async fn set_next_wakeup_for_test(
        &self,
        at: Option<neha::time::Timestamp>,
    ) -> Result<(), StoreError> {
        self.backend.set_next_wakeup_for_test(at).await
    }

    /// Simulates process death without running the Drop release safety net.
    #[cfg(feature = "test-support")]
    pub(crate) fn simulate_crash_for_test(&self) {
        self.backend.simulate_crash_for_test();
    }

    /// Makes the next planned append use the production marker gate even in a
    /// test-support build, whose raw fixtures otherwise bypass that gate.
    #[cfg(feature = "test-support")]
    #[allow(dead_code)]
    pub(crate) fn enforce_projection_marker_guard_for_test(&self) {
        self.backend.enforce_projection_marker_guard_for_test();
    }
}

#[cfg(test)]
mod projection_recovery;
#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "test-support"))]
mod contract;
