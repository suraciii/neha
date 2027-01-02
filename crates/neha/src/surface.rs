//! The command surface's wire vocabulary.
//!
//! A client opens one WebSocket, sends `hello`, then commands and
//! subscriptions. Each command is accepted, committed to the record, and
//! confirmed with its result. Events follow the cursor of the record.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::ErrorCode;
use crate::id::Id;
use crate::record::Event;
use crate::seq::Seq;

mod bots;
mod commands;
mod computers;
mod entity_ref;
mod extensions;
mod library;
mod messaging;
mod providers;
mod runs;
mod task_status;
mod usage;

pub use bots::{
    AutomationCreate, AutomationFire, AutomationWebhookSecretGenerate, AutomationWebhookTest,
    BotComputer, BotCreate, BotPicture, BotPictureColour, BotResponseMode, BotSharing,
    BotTempChatCreate, BotTempChatRevoke, BotTempChatStatus, BotTemplateExport, BotTemplateImport,
    BotTemplatePreview, BotTemplatePublish, BotTemplateRevoke, BotTemplateStatus, BotUpdate,
    CatCoatsId, CatEarsId, GrokbotGaze, GrokbotShape, GummyMaterial, PixelGuildCompanion,
    PixelGuildVariant,
};
pub use commands::{
    ArchiveFilter, ChatNextPrompt, ChatNextPromptCancel, CommandCall, QuestionAnswer,
    SpaceLimitPatch, SpaceLimitsUpdate,
};
pub use computers::{
    BackgroundProcessConversation, BackgroundProcessConversationTurn, BackgroundProcessInspect,
    BackgroundProcessItem, BackgroundProcessList, BackgroundProcessListResult,
    BackgroundProcessScreen, BackgroundProcessSnapshot, BackgroundProcessStatus,
    BackgroundProcessStop, BackgroundProcessStopResult, BackgroundProcessStream,
    BackgroundProcessView, ComputerCreate, ComputerSshCreate, ComputerSshProbe, ComputerSshUpdate,
    ComputerUpdate, DeferredWakeCancel, DeferredWakeCancelResult, DeferredWakeItem,
    DeferredWakeList, DeferredWakeListResult, SshAuthInput,
};
pub use entity_ref::{
    ContainerKind, EntityResolve, EntityResolveQuery, EntityResolveResult,
    MAX_ENTITY_RESOLVE_ITEMS, ResolvedEntity,
};
pub use extensions::{
    McpAdd, McpAppCall, McpAppResource, McpDisconnect, McpOAuthClientSource, McpOAuthClientView,
    McpSignInStart, SkillAdd, SkillAddScript, SkillDraftConfirm, SkillDraftDismiss, SkillDraftShow,
    SkillSaveUndo, SkillUpdate, VaultGrant, VaultSecret, VaultSet, VaultSubmission, VaultUpdate,
};
pub use library::{
    FileSummary, LibraryPageCursor, LibraryPinKey, LibraryPinKind, PageLibraryView,
    PagePublicLinkView, PageSummary, PageView,
};
pub use messaging::{
    DispatchTarget, GroupCreate, GroupUpdate, MessageSend, MessageSendResult, Search, SearchCursor,
    SearchGroup, SearchKind, SearchResult, SearchResults, SearchSeqCursor, SearchTimeCursor,
};
pub use providers::{
    CatalogSearch, ModelDeclaration, ModelFieldSources, ModelOverrideField, ModelOverrides,
    ModelSet, ModelSetEnabled, ModelSource, ProviderAdd, ProviderConnect, ProviderDiscoveryMode,
    ProviderEdit, ProviderPreview, ProviderProtocol, ProviderTest, ReviewEffortSupport,
    ReviewThinking, SpeechFieldSource, StoredWebSearchConfig, Thinking, ThinkingApi, ThinkingLevel,
    ThinkingLevelInput, ThinkingOption, ThinkingOverride, WebSearchConfigView, WebSearchMode,
    WebSearchProviderKind, WebSearchSettingsView, WebSearchTestResult, review_thinking,
};
pub use runs::{
    ActionDetail, BotActiveRuns, BotActiveRunsResult, BotConcurrency, RunContextBreakdown,
    RunContextResult, RunCreatedBot, RunItemDetail, RunItemDetailResult, RunItemTarget, RunList,
    RunListItem, RunListResult, RunQueueReason, RunStepKind, RunSummary, RunSummaryAction,
    RunSummaryActionCount, RunTrace, RunTraceResult, RunUsageResult, RunWaitingKind,
    StepReasoningDetail, TraceAction, TraceDirection, TraceReasoning, TraceStep, TraceText,
    WindowPreviewState, WindowPreviewView,
};
pub use task_status::{
    LiveActivity, MAX_TASK_STATUS_REFRESH_TARGETS, TaskStatusEntryHydration, TaskStatusHydration,
    TaskStatusRefreshResult, TaskStatusTargetKind, TaskStatusThreadTarget, TaskStatusWaitPointer,
    WaitingKind,
};
pub use usage::{
    AccountCreditSummary, BotUsageRow, DailyUsagePoint, MemberQuotaMode, MemberQuotaStatus,
    MemberUsageRow, ModelUsageRow, OriginUsageRow, QuotaStatusResult, SpaceQuotaDefaultSet,
    SpaceQuotaGetResult, SpaceQuotaMemberSet, UnpricedModelHint, UsagePeriod, UsageQueryScope,
    UsageSummaryRequest, UsageSummaryResult,
};

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u16 = 52;

/// The oldest protocol version this build still accepts.
///
/// It names the oldest reader whose decoder accepts everything this build
/// sends. Neha has not publicly released yet, so the window is closed:
/// pre-release readers are no longer maintained, and this build serves only
/// its own [`PROTOCOL_VERSION`]. A release advances the window when it removes
/// a field, changes one's meaning, or adds a closed-enum value an earlier
/// reader cannot decode.
pub const MIN_PROTOCOL_VERSION: u16 = PROTOCOL_VERSION;
const _: () = assert!(MIN_PROTOCOL_VERSION <= PROTOCOL_VERSION);

/// Whether `version` falls inside the inclusive protocol window `min..=max`.
///
/// The bounds are arguments, not the compiled-in window, so a test can prove
/// the mechanism accepts a wider or narrower window without claiming this
/// build serves a version it cannot decode. Production callers pass
/// [`MIN_PROTOCOL_VERSION`] and [`PROTOCOL_VERSION`].
#[must_use]
pub fn protocol_version_supported(version: u16, min: u16, max: u16) -> bool {
    (min..=max).contains(&version)
}

/// The largest frame a client or the Space accepts.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// The capability a caller names to receive update frames when live channel
/// observations change the Content it reads.
///
/// The connection names it once in `hello`; a short-lived command socket that
/// does not name it never receives unsolicited change frames it cannot
/// decode.
pub const COMPUTER_CHANGES_CAPABILITY: &str = "computer_changes";

/// The capability a caller names to receive the background-process projection
/// and {@link ServerFrame::BackgroundProcessesChanged}.
///
/// The change frame is only sent to a caller that names this capability, so a
/// client that never reads the projection never decodes an unsolicited frame
/// kind.
pub const BACKGROUND_PROCESSES_CAPABILITY: &str = "background_processes";

/// The capability a caller names to receive {@link ServerFrame::DeferredWakeChanged}
/// notifications when a Chat, Thread, or Board Task schedules, fires, or cancels
/// a deferred self-wake.
pub const DEFERRED_WAKES_CAPABILITY: &str = "deferred_wakes";

/// The capability the Space advertises for subscriptions that start at the
/// current end of the record.
pub const SUBSCRIBE_TAIL_CAPABILITY: &str = "subscribe_tail";

/// The capability a Space advertises when one Message may carry several Files.
pub const MESSAGE_FILES_CAPABILITY: &str = "message_files_v1";

/// The capability a Space advertises when an approval answer may carry edited
/// outgoing draft values.
pub const OUTGOING_DRAFT_CAPABILITY: &str = "outgoing_draft_v1";

/// The capability a Space advertises when an Automation trigger may name a
/// workday schedule.
pub const AUTOMATION_WORKDAYS_CAPABILITY: &str = "automation_workdays";

/// The capability a Space advertises when it serves voice dictation
/// (`GET /api/voice/config`, `POST /api/voice/transcribe`).
///
/// It is additive: a client that sees it offers the microphone and asks the
/// Space which speech-to-text Models are connected.
pub const VOICE_INPUT_CAPABILITY: &str = "voice_input";

/// The capability a Space advertises when it serves on-demand read-aloud
/// (`POST /api/voice/speech`).
///
/// It is additive: a client that sees it offers the read-aloud action and
/// reads the speech-synthesis Models from `GET /api/voice/config`.
pub const VOICE_SPEECH_CAPABILITY: &str = "voice_speech";

/// The capability a Space advertises when it serves a realtime voice
/// conversation over `GET /api/voice/session`.
///
/// It is additive: a client that sees it offers the voice entry on an empty
/// 1:1 Chat; an older Space never advertises it, so the entry stays hidden
/// and dictation keeps working as before.
pub const VOICE_SESSION_CAPABILITY: &str = "voice_session";

/// The capability a Space advertises in its hello answer to show that it
/// supports the authenticated `feature_flags` read command.
pub const FEATURE_FLAGS_CAPABILITY: &str = "feature_flags";

/// The capability a Space advertises when `CommandCall::LabsSet` is available.
pub const LABS_CAPABILITY: &str = "labs";

/// The capability a client names in `hello` to receive
/// `EventKind::SpaceLimitsUpdated` frames and the Space advertises when
/// `CommandCall::SpaceLimitsUpdate` and `space_settings.limits` are available.
///
/// Older readers fail decoding an unknown closed event kind, so live broadcast
/// of the new Authority event is gated on this capability.
pub const SPACE_LIMITS_CAPABILITY: &str = "space_limits";

/// The capability a Space advertises when persisted read watermarks
/// (`read_state_list`, `read_mark`, `read_mark_unread`, `read_mark_all_threads`)
/// and cross-device [`ServerFrame::ReadStateChanged`] sync frames are supported.
///
/// Only a client that also names this capability in `hello` receives
/// [`ServerFrame::ReadStateChanged`].
pub const READ_STATE_CAPABILITY: &str = "read_state_v1";

/// The capability a client names to receive process-local application window
/// previews and [`ServerFrame::WindowPreviewsChanged`].
pub const WINDOW_PREVIEWS_CAPABILITY: &str = "window_previews";

/// Default page size for paginated `chat_read` and `conversation_read`.
pub const DEFAULT_MESSAGE_PAGE_LIMIT: usize = 50;

/// Maximum page size for `chat_read` and `conversation_read`.
pub const MAX_MESSAGE_PAGE_LIMIT: usize = 200;

/// Default and maximum number of Files returned by one `file_list` call.
pub const DEFAULT_FILE_LIST_LIMIT: usize = 200;

/// Maximum number of Files returned by one `file_list` call.
pub const MAX_FILE_LIST_LIMIT: usize = 200;

/// Default number of Tasks returned by one `task_list` call.
pub const DEFAULT_TASK_LIST_LIMIT: usize = 500;

/// Maximum number of Tasks returned by one `task_list` call.
pub const MAX_TASK_LIST_LIMIT: usize = 500;

/// Default number of Threads returned by one `group_threads_list` call when the
/// caller names no page size.
///
/// A client that pages names its own smaller page. This bound keeps a caller
/// that asks for no size from receiving an unbounded Thread history.
pub const DEFAULT_GROUP_THREAD_LIST_LIMIT: usize = 200;

/// Maximum number of Threads returned by one `group_threads_list` call.
pub const MAX_GROUP_THREAD_LIST_LIMIT: usize = 200;

/// Maximum number of Thread ids one `group_threads_list` call may name to read
/// those Threads by id.
pub const MAX_GROUP_THREAD_IDS: usize = 200;

/// Maximum number of ended background processes returned beside the running
/// ones by one `background_process_list` call.
///
/// The client shows the newest few ended sessions beside every running one.
/// Older ended rows stay recorded under the process retention policy but are
/// not sent in the list.
pub const BACKGROUND_PROCESS_LIST_ENDED_LIMIT: usize = 8;

/// Default number of Subagent Runs scanned by one `subagent_list` call.
pub const DEFAULT_SUBAGENT_LIST_LIMIT: usize = 100;

/// Maximum number of Subagent Runs scanned by one `subagent_list` call.
pub const MAX_SUBAGENT_LIST_LIMIT: usize = 200;

/// Maximum number of Pages or Files returned by one Library listing.
pub const MAX_LIBRARY_ITEMS: usize = 200;

/// A frame a client sends.
///
/// The command payload is the largest variant by design: a frame is decoded
/// once per Message, so boxing it would add an indirection to every client
/// and server frame for no runtime benefit.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    /// Opens the session and states the protocol version.
    Hello {
        /// The protocol version the client speaks.
        version: u16,
        /// Optional capabilities the client understands.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// The session's IANA time zone; an unknown name is ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
        /// The client build identity, for diagnostics only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    /// Runs one command.
    Command {
        /// The client's identifier for the command.
        id: Id,
        /// The command.
        command: CommandCall,
    },
    /// Reads the record after a cursor.
    Subscribe {
        /// The client's identifier for the subscription.
        id: Id,
        /// The cursor to resume from; the beginning when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<Seq>,
        /// Start at the current end of the record without reading history.
        #[serde(default)]
        tail: bool,
        /// The page size the client asks for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
}

/// Decodes one client frame, keeping the version-41 no-arguments shapes of
/// the digest commands readable.
///
/// Protocol version 42 gave `DigestSnapshot` an optional `locale` and
/// `DigestAck` an optional `up_to_seq`. Both commands were unit variants in
/// version 41, so an older client sends `{"name":"digest_snapshot"}` without an
/// `args` object. The adjacent enum decoder requires `args` for a struct
/// variant, so the decoder retries with an empty object only for those two
/// legacy frames. Every other frame keeps the decoder's strict rejection.
#[must_use = "a client frame must be matched or reported"]
pub fn parse_client_frame(text: &str) -> Result<ClientFrame, serde_json::Error> {
    let error = match serde_json::from_str::<ClientFrame>(text) {
        Ok(frame) => return Ok(frame),
        Err(error) => error,
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Err(error);
    };
    let Some(command) = value
        .get_mut("command")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return Err(error);
    };
    let legacy = matches!(
        command.get("name").and_then(serde_json::Value::as_str),
        Some("digest_snapshot" | "digest_ack")
    );
    if !legacy || command.contains_key("args") {
        return Err(error);
    }
    command.insert(
        "args".to_owned(),
        serde_json::Value::Object(serde_json::Map::new()),
    );
    match serde_json::from_value::<ClientFrame>(value) {
        Ok(frame) => Ok(frame),
        Err(_) => Err(error),
    }
}

/// A frame the Space sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    /// A readable Computer's live view changed. Re-read it through an authorized command.
    ComputerChanged {
        /// The Computer whose channel or permission observations changed.
        computer: Id,
    },
    /// A background process on this Computer started, changed, or ended.
    ///
    /// Only a client that names `background_processes` receives it; re-read the
    /// list through the authorized command.
    BackgroundProcessesChanged {
        /// The Computer whose processes changed.
        computer: Id,
    },
    /// A deferred self-wake in this Conversation or Thread was scheduled,
    /// fired, or cancelled. Re-read the active list through
    /// `deferred_wake_list`.
    DeferredWakeChanged {
        /// The Conversation whose deferred wake changed.
        chat: Id,
        /// The Thread inside `chat`, when this wake is Thread-scoped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
    },
    /// A Run's process-local application window previews changed.
    ///
    /// Only the acting User who can still read the Run's Conversation receives
    /// this frame, and only after naming `window_previews` in `hello`.
    WindowPreviewsChanged {
        /// The Run whose current, complete preview list changed.
        run: Id,
        /// The current metadata, newest first.
        window_previews: Vec<WindowPreviewView>,
    },
    /// One of the caller's own Conversations or Threads changed read state on
    /// another session.
    ///
    /// Only a client that names `read_state_v1` receives it.
    ReadStateChanged {
        /// The Conversation whose read state changed.
        conversation: Id,
        /// The Thread inside `conversation`, when this change is Thread-scoped.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
        /// The stored read cursor for this scope.
        read_seq: Seq,
        /// Whether the User explicitly marked this scope unread.
        manual_unread: bool,
    },
    /// Answers `hello`.
    Hello {
        /// The protocol version the Space speaks.
        version: u16,
        /// Capabilities the Space offers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// The client build identity the Space serves, when its entry point
        /// names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    /// The Space accepted a command and will run it.
    Accepted {
        /// The client's command identifier.
        id: Id,
    },
    /// The record holds the command's events.
    Committed {
        /// The client's command identifier.
        id: Id,
        /// The cursor of the command's last event.
        seq: Seq,
    },
    /// The command's work is done.
    Confirmed {
        /// The client's command identifier.
        id: Id,
        /// The command's result.
        #[ts(type = "unknown")]
        result: serde_json::Value,
    },
    /// A command failed.
    Error {
        /// The client's command identifier, when the failure has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        /// The stable error code.
        code: ErrorCode,
        /// A message for the caller.
        message: String,
    },
    /// The record advanced.
    Event {
        /// The event.
        event: Event,
    },
    /// A page of the record for a subscription.
    Snapshot {
        /// The cursor after the page.
        cursor: Seq,
        /// The events in order.
        events: Vec<Event>,
    },
    /// The connection is alive; the cursor only moves.
    Heartbeat {
        /// The cursor the Space has reached.
        cursor: Seq,
    },
    /// The client's request was not understood.
    ProtocolError {
        /// What the client should do differently.
        message: String,
        /// The stable error code, when the failure names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<ErrorCode>,
        /// The client build identity the Space serves, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
}

/// The arguments of `labs_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct LabsSet {
    /// Canonical `snake_case` key of a registered `Labs` feature flag.
    pub key: String,
    /// `Some(true)` = enable, `Some(false)` = explicitly disable, `None` = reset
    /// to inherit the deployment base rule.
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[cfg(test)]
mod tests;
