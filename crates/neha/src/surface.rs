//! The command surface's wire vocabulary.
//!
//! A client opens one WebSocket, sends `hello`, then commands and
//! subscriptions. Each command is accepted, committed to the record, and
//! confirmed with its result. Events follow the cursor of the record.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::computer::ComputerMcpServerConfigInput;
use crate::error::ErrorCode;
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope};
use crate::record::{
    ActionStatus, AppContextEntry, ApprovalMode, Author, BotAccess, ComputerSharing, Event,
    GroupBotSubscription, GroupMemberRef, GroupPrincipal, GroupRole, InFlightMode,
    LocalExecutionPolicy, OAuthTokenAuthMethod, OutgoingDraftValues, PageAccess, QuestionDecision,
    RuleEffect, RunOrigin, RunStatus, ScreenGeometry, SkillLibrary,
};
use crate::seq::Seq;
use crate::time::Timestamp;
use crate::usage::Usage;
use std::collections::BTreeMap;

use crate::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate};
use zeroize::Zeroize;

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u16 = 44;

/// The oldest protocol version this build still accepts.
///
/// It names the oldest reader whose decoder accepts everything this build
/// sends. A release advances it when it removes a field, changes one's
/// meaning, or adds a closed-enum value an earlier reader cannot decode;
/// version 33 removes the retired coding-agent CLI login bridge fields from
/// Bot updates and Computer views; version 34 adds the `process_event` Run
/// origin, which a client that does not declare
/// [`PROCESS_EVENTS_CAPABILITY`] reads as `subagent_delivery`; version 35 adds
/// the background-process commands and {@link BACKGROUND_PROCESSES_CAPABILITY}
/// change notification; version 36 adds the per-Computer execution policy
/// command; version 37 adds the Space review Model command and
/// `neha.space.review_model`; version 38 adds the Local Computer
/// permission-guide command; version 39 adds paginated message reads behind
/// [`MESSAGE_PAGINATION_CAPABILITY`] while keeping older callers on bounded
/// array responses; version 40 adds the read-only `chat_suggestions` command
/// for an empty Bot Chat, and version 41 adds the digest snapshot and
/// acknowledgement commands, so a client sends them only to a Space that
/// serves that version. Version 42 gives `digest_snapshot` an optional `locale`
/// and `digest_ack` an optional `up_to_seq` cursor; the server still decodes
/// the version-41 frames that carry no `args` object, and a new client sends
/// the argument frames only to a Space that serves version 42. A client gates
/// a new command on the version: an older Space refuses the hello before the
/// request leaves, so it never sees an unknown command. This build serves
/// `33..=42`.
/// Version 43 adds the editable `outgoing_draft` values an approval answer may
/// carry behind [`OUTGOING_DRAFT_CAPABILITY`]; an older client never sends
/// them, and the server strips them from events for a client that does not
/// name the capability. This build serves `33..=43`.
/// The window widens in a later release once the previous reader is proven to
/// read the current payloads. An additive server-to-client field does not move
/// it.
pub const MIN_PROTOCOL_VERSION: u16 = 33;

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

/// The capability a caller names to receive the memory event kinds.
pub const MEMORY_CAPABILITY: &str = "memory";

/// The capability a caller names to receive the compaction event kind.
pub const COMPACTION_CAPABILITY: &str = "compaction";

/// The capability a caller names to receive the plan event kind.
pub const PLAN_CAPABILITY: &str = "plan";

/// The capability a caller names to receive a package install's report.
pub const PACKAGE_REPORT_CAPABILITY: &str = "package_report";

/// The capability a caller names to read a Model's thinking mapping in
/// Provider event payloads and the `off` thinking level.
///
/// A caller that does not name it receives the shape written before those
/// existed: a Provider event carries no mapping on its Model entries, and a
/// Bot set to `off` arrives as the level clear an older vocabulary knows.
pub const THINKING_CAPABILITY: &str = "thinking";

/// The capability a caller names to read the Model metadata added with the
/// catalog-first configuration: a Model's source, sparse overrides, display
/// name, lifecycle status, and release date.
///
/// A caller that does not name it receives the Provider event shape written
/// before those fields existed. The recorded event keeps them either way.
pub const MODEL_METADATA_CAPABILITY: &str = "model_metadata";

/// The capability a caller names to read the fallback and per-field provenance
/// added after the first Model metadata shape.
pub const MODEL_METADATA_FIELDS_CAPABILITY: &str = "model_metadata_fields";

/// The capability a caller names to read Model pricing and Personal Provider
/// ownership fields in Provider event payloads.
pub const MODEL_PRICING_CAPABILITY: &str = "model_pricing";

/// The capability a caller names to read a Provider's name and enabled state,
/// and a Model's enabled override.
///
/// A caller that does not name it receives the Provider event shape written
/// before those fields existed: `neha.provider.updated` is not delivered and
/// the `enabled` key is removed from Model overrides for that reader alone.
pub const PROVIDER_MANAGEMENT_CAPABILITY: &str = "provider_management";

/// The capability a caller names to read the picture a Bot was created with.
///
/// A caller that does not name it receives the create shape written before the
/// field existed: the event's `picture` key is removed for that reader alone.
/// The recorded event keeps it either way.
pub const BOT_PICTURE_CAPABILITY: &str = "bot_picture";

/// The capability a caller names to read a Bot's changed picture in an update
/// event. A caller that does not name it receives the update shape written
/// before the field existed: the event's `picture` key is removed for that
/// reader alone. The recorded event keeps it either way.
pub const BOT_PICTURE_UPDATE_CAPABILITY: &str = "bot_picture_update";

/// The capability a caller names to decode the `gummy` variant of [`BotPicture`].
///
/// A caller that does not name it receives a compatible `dice` picture on wire
/// responses and Bot events instead of the closed `gummy` variant. The record
/// keeps the true gummy material either way.
pub const BOT_PICTURE_GUMMY_CAPABILITY: &str = "bot_picture_gummy";

pub const BOT_RESPONSE_CAPABILITY: &str = "bot_response";
/// The capability a caller names to read a Bot's Space management flag in
/// Bot event payloads.
pub const BOT_MANAGEMENT_CAPABILITY: &str = "bot_management";
/// The capability a caller names to read a Bot's instructions in Bot event
/// payloads.
///
/// A caller that does not name it receives the shape written before the field
/// existed: the event's `instructions` and `clear_instructions` keys are
/// removed for that reader alone. The recorded event keeps them either way.
pub const BOT_INSTRUCTIONS_CAPABILITY: &str = "bot_instructions";
/// The capability a caller names to read the folder a Bot locked inside its
/// Computer's Workspace in Bot event payloads.
///
/// A caller that does not name it receives the create shape written before
/// names were locked: the event's `workspace_dir` key is removed for that
/// reader alone. The recorded event keeps it either way.
pub const BOT_WORKSPACE_DIR_CAPABILITY: &str = "bot_workspace_dir";
/// The capability a caller names to read a Local Computer's working directory
/// in Computer update events.
///
/// A caller that does not name it receives the shape written before a Local
/// Computer could change its root: `workspace` is removed from a version 2 or
/// newer `ComputerUpdated` for that reader alone, while a version 1 SSH
/// default directory keeps the shape older readers already knew. The recorded
/// event keeps the field either way.
pub const COMPUTER_WORKSPACE_CAPABILITY: &str = "computer_workspace";
/// The capability a caller names to read whether a Run's working directory
/// came from configuration in `RunContext` event payloads.
///
/// A caller that does not name it receives the version 1 shape it published:
/// the `configured` key is removed and the event version is returned to 1 for
/// that reader alone. The recorded event keeps both either way.
pub const RUN_WORKING_DIR_CAPABILITY: &str = "run_working_dir";
/// The capability a caller names to receive the Vault event kinds.
pub const VAULT_CAPABILITY: &str = "vault";

/// The capability a caller names to receive the Vault update event kind.
///
/// A capability admits only the kinds it was published with, so the update kind
/// has its own: a client written before an entry could be edited keeps reading
/// the six `vault` kinds and skips an update it does not know.
pub const VAULT_UPDATE_CAPABILITY: &str = "vault_update";

/// The capability a caller names to read a schema-shaped Vault entry.
///
/// A caller that does not name it receives the shape written before schemas
/// existed: the schema fields are removed from a request, a save, and an edit,
/// and the grant event is not delivered at all. The recorded event keeps them.
pub const VAULT_STRUCTURED_CAPABILITY: &str = "vault_structured";

/// The capability a caller names to read one-off secure-form metadata
/// (`ephemeral_only` on `VaultRequested`) and `one_time_code` schema fields.
///
/// A caller that does not name it has `ephemeral_only` removed and any
/// `one_time_code` field format degraded to a plain single-line secret string
/// on events and command listings so older strict decoders keep working during
/// a rolling upgrade. The recorded event keeps them.
pub const VAULT_SECURE_FORMS_CAPABILITY: &str = "vault_secure_forms";

/// The capability a caller names to receive the screen control event kinds:
/// who holds a screen, why a run stands aside for it, and when it works again.
pub const SCREEN_CAPABILITY: &str = "screen";

/// A client that reloads Computer views when live channel observations change.
pub const COMPUTER_CHANGES_CAPABILITY: &str = "computer_changes";

/// The capability a caller names to receive the Page event kinds.
pub const PAGE_CAPABILITY: &str = "page";

/// The capability a caller names to receive Question event kinds.
pub const QUESTION_CAPABILITY: &str = "question";

/// The capability a caller names to receive Approval and credential expiry.
pub const EXPIRY_CAPABILITY: &str = "expiry";

/// The capability a caller names to change its notification mutes.
pub const NOTIFICATION_MUTE_CAPABILITY: &str = "notification_mute";

/// The capability a caller names to receive the in-flight-mode preference
/// event.
pub const IN_FLIGHT_MODE_CAPABILITY: &str = "in_flight_mode";

/// The capability a caller names to receive the approval-mode preference
/// event.
pub const APPROVAL_MODE_CAPABILITY: &str = "approval_mode";

/// The capability a caller names to receive approval-exception events.
pub const APPROVAL_EXCEPTIONS_CAPABILITY: &str = "approval_exceptions";

/// The capability a caller names to receive the Primary Bot event.
pub const PRIMARY_BOT_CAPABILITY: &str = "primary_bot";

/// The capability a caller names to report its active desktop lease.
pub const PRESENCE_CAPABILITY: &str = "presence";

/// The capability a caller names to read Standing Work events.
pub const STANDING_WORK_CAPABILITY: &str = "standing_work";

/// The capability a caller names to read a Standing Work's `workdays`
/// schedule and change its trigger.
///
/// A caller that does not name it reads the shape written before workday
/// schedules existed: a `workdays` trigger arrives as the same local `daily`
/// time and the event version falls back to 1, while a `StandingWorkUpdate`
/// carrying `trigger` is refused so an older client never replaces a workday
/// schedule with a weekday one. The recorded event keeps the workdays trigger
/// at version 2 either way.
pub const STANDING_WORK_WORKDAYS_CAPABILITY: &str = "standing_work_workdays";

/// The capability a caller names to read a Run a background process woke.
///
/// Such a Run's origin is `process_event`. A caller that does not name the
/// capability reads it as `subagent_delivery`: that value is an ordinary
/// unattended Run in the older vocabulary, so an older client lists it and
/// renders its steps without failing on a value it does not know. A client
/// that names it reads the real origin.
pub const PROCESS_EVENTS_CAPABILITY: &str = "process_events";

/// The capability a caller names to read the background-process projection and
/// receive {@link ServerFrame::BackgroundProcessesChanged}.
///
/// The commands are additive and fail with a clear error on an older Space; the
/// change frame is only sent to a caller that names this capability, so an older
/// client never decodes a frame kind it does not know.
pub const BACKGROUND_PROCESSES_CAPABILITY: &str = "background_processes";

/// The capability a caller names to receive preconfigured MCP OAuth clients.
///
/// The kinds are Presentation events: an older reader that never names the
/// capability reads on without them, and its record replay never stops on a
/// kind it cannot decode.
pub const MCP_OAUTH_CLIENT_CAPABILITY: &str = "mcp_oauth_client";

/// The capability a caller names to receive a package's lazy-auth declaration.
///
/// The kind is a Presentation event, but an older client's closed `EventKind`
/// cannot decode it, so only a caller that names this capability receives it.
pub const MCP_SERVER_AUTH_REQUIRED_CAPABILITY: &str = "mcp_server_auth_required";

/// The capability the Space advertises for subscriptions that start at the
/// current end of the record.
pub const SUBSCRIBE_TAIL_CAPABILITY: &str = "subscribe_tail";

/// The capability a caller names to receive an expired-cursor error and
/// resubscribe from the current end of the record.
pub const CURSOR_EXPIRY_CAPABILITY: &str = "cursor_expiry";

/// The capability a caller names to read entity discovery descriptions.
///
/// The field was added to the Bot, Board, and Group events after the base
/// vocabulary, and `GroupUpdated` is a kind a client without this capability
/// cannot decode: only a caller that names it receives either.
pub const ENTITY_DESCRIPTION_CAPABILITY: &str = "entity_description";

/// The capability a caller names to receive paginated `MessagePage` answers
/// from `chat_read` and `conversation_read`.
///
/// A caller that does not declare this capability receives the legacy bare
/// `MessageView` array capped to the newest [`MAX_MESSAGE_PAGE_LIMIT`] entries.
pub const MESSAGE_PAGINATION_CAPABILITY: &str = "message_pagination_v1";

/// The capability a caller names to send several Files in one Message.
///
/// A Space advertises it in its hello answer; a client that sees it may send
/// `MessageSend.files` with more than one File. Without it, a multi-File send
/// is refused instead of being silently narrowed to its first File.
pub const MESSAGE_FILES_CAPABILITY: &str = "message_files_v1";

/// The capability a Space advertises when it serves voice dictation
/// (`GET /api/voice/config`, `POST /api/voice/transcribe`).
///
/// It is additive: a client that sees it offers the microphone and asks the
/// Space which speech-to-text Models are connected; an older Space never
/// advertises it, so the microphone stays hidden.
pub const VOICE_INPUT_CAPABILITY: &str = "voice_input";

/// The capability a Space advertises when it serves on-demand read-aloud
/// (`POST /api/voice/speech`).
///
/// It is additive: a client that sees it offers the read-aloud action and
/// reads the speech-synthesis Models from `GET /api/voice/config`; an older
/// Space never advertises it, so the action stays hidden. A client that does
/// not name it reads the `speech` usage call kind as the Auto review kind its
/// closed vocabulary knows.
pub const VOICE_SPEECH_CAPABILITY: &str = "voice_speech";

/// The capability a Space advertises when it serves a realtime voice
/// conversation over `GET /api/voice/session`.
///
/// It is additive: a client that sees it offers the voice entry on an empty
/// 1:1 Chat; an older Space never advertises it, so the entry stays hidden
/// and dictation keeps working as before.
pub const VOICE_SESSION_CAPABILITY: &str = "voice_session";

/// The capability a caller names to read an approval's editable outgoing
/// draft and send edited values back.
///
/// A caller that does not name it reads the approval shape before the field
/// existed: `outgoing_draft` is removed and the event version falls back to 1.
pub const OUTGOING_DRAFT_CAPABILITY: &str = "outgoing_draft_v1";

/// The capability a Space advertises in its hello answer to show that it
/// supports the authenticated `feature_flags` read command.
///
/// Clients gate calling `feature_flags` on seeing this capability so an older
/// N-1 Space never receives an unknown command frame.
pub const FEATURE_FLAGS_CAPABILITY: &str = "feature_flags";

/// The capability a caller names to receive `neha.labs.set` Presentation
/// events and that the Space advertises when `CommandCall::LabsSet` is available.
pub const LABS_CAPABILITY: &str = "labs";

/// Default page size for paginated `chat_read` and `conversation_read`.
pub const DEFAULT_MESSAGE_PAGE_LIMIT: usize = 50;

/// Maximum page size for `chat_read` and `conversation_read`, and the tail cap
/// enforced for legacy clients without [`MESSAGE_PAGINATION_CAPABILITY`].
pub const MAX_MESSAGE_PAGE_LIMIT: usize = 200;

/// Default and maximum number of Files returned by one `file_list` call.
pub const DEFAULT_FILE_LIST_LIMIT: usize = 200;

/// Maximum number of Files returned by one `file_list` call.
pub const MAX_FILE_LIST_LIMIT: usize = 200;

/// Default number of Tasks returned by one `task_list` call.
pub const DEFAULT_TASK_LIST_LIMIT: usize = 500;

/// Maximum number of Tasks returned by one `task_list` call.
pub const MAX_TASK_LIST_LIMIT: usize = 500;

/// Default number of Subagent Runs scanned by one `subagent_list` call.
pub const DEFAULT_SUBAGENT_LIST_LIMIT: usize = 100;

/// Maximum number of Subagent Runs scanned by one `subagent_list` call.
pub const MAX_SUBAGENT_LIST_LIMIT: usize = 200;

/// Maximum number of Pages or Files returned by one Library listing.
pub const MAX_LIBRARY_ITEMS: usize = 200;

/// Returns the capability a caller must name to read one event kind the
/// protocol version does not already carry.
///
/// A kind this function does not name is one every caller of the current
/// protocol version reads; the memory, compaction, plan, package-report, vault,
/// vault-update, screen, page, Question, expiry, Standing Work, and Group-update
/// kinds are the later kinds a capability admits.
#[must_use]
pub const fn event_capability(kind: crate::record::EventKind) -> Option<&'static str> {
    match kind {
        crate::record::EventKind::MemoryAdded
        | crate::record::EventKind::MemoryRemoved
        | crate::record::EventKind::MemoryAnswered => Some(MEMORY_CAPABILITY),
        crate::record::EventKind::ChatCompacted => Some(COMPACTION_CAPABILITY),
        crate::record::EventKind::RunPlanned => Some(PLAN_CAPABILITY),
        crate::record::EventKind::PluginReported => Some(PACKAGE_REPORT_CAPABILITY),
        crate::record::EventKind::VaultRequested
        | crate::record::EventKind::VaultSaved
        | crate::record::EventKind::VaultAnswered
        | crate::record::EventKind::VaultDeclined
        | crate::record::EventKind::VaultRemoved
        | crate::record::EventKind::VaultUsed => Some(VAULT_CAPABILITY),
        crate::record::EventKind::VaultUpdated => Some(VAULT_UPDATE_CAPABILITY),
        crate::record::EventKind::VaultRequestGranted => Some(VAULT_STRUCTURED_CAPABILITY),
        crate::record::EventKind::ScreenControl
        | crate::record::EventKind::RunWaiting
        | crate::record::EventKind::RunResumed => Some(SCREEN_CAPABILITY),
        crate::record::EventKind::PageCreated
        | crate::record::EventKind::PageSaved
        | crate::record::EventKind::PageRenamed
        | crate::record::EventKind::PageAccessChanged
        | crate::record::EventKind::PageDeleted
        | crate::record::EventKind::PagePublicLinkEnabled
        | crate::record::EventKind::PagePublicLinkRevoked => Some(PAGE_CAPABILITY),
        crate::record::EventKind::QuestionRequested
        | crate::record::EventKind::QuestionDecided
        | crate::record::EventKind::QuestionExpired => Some(QUESTION_CAPABILITY),
        crate::record::EventKind::NotificationMuted => Some(NOTIFICATION_MUTE_CAPABILITY),
        crate::record::EventKind::UserInFlightMode => Some(IN_FLIGHT_MODE_CAPABILITY),
        crate::record::EventKind::UserApprovalMode => Some(APPROVAL_MODE_CAPABILITY),
        crate::record::EventKind::ApprovalExceptionAdded
        | crate::record::EventKind::ApprovalExceptionRemoved
        | crate::record::EventKind::ApprovalExceptionToggled => {
            Some(APPROVAL_EXCEPTIONS_CAPABILITY)
        }
        crate::record::EventKind::LabsFlagSet => Some(LABS_CAPABILITY),
        crate::record::EventKind::UserPrimaryBotSet => Some(PRIMARY_BOT_CAPABILITY),
        crate::record::EventKind::ProviderUpdated => Some(PROVIDER_MANAGEMENT_CAPABILITY),
        crate::record::EventKind::ApprovalExpired | crate::record::EventKind::CredentialExpired => {
            Some(EXPIRY_CAPABILITY)
        }
        crate::record::EventKind::McpOAuthClientSet
        | crate::record::EventKind::McpOAuthClientCleared => Some(MCP_OAUTH_CLIENT_CAPABILITY),
        crate::record::EventKind::McpServerAuthRequired => {
            Some(MCP_SERVER_AUTH_REQUIRED_CAPABILITY)
        }
        crate::record::EventKind::StandingWorkAdded
        | crate::record::EventKind::StandingWorkUpdated
        | crate::record::EventKind::StandingWorkRemoved
        | crate::record::EventKind::StandingWorkFired
        | crate::record::EventKind::StandingWorkFingerprint
        | crate::record::EventKind::StandingWorkAutoPaused => Some(STANDING_WORK_CAPABILITY),
        crate::record::EventKind::GroupUpdated => Some(ENTITY_DESCRIPTION_CAPABILITY),
        _ => None,
    }
}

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

/// A command and its parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "name", content = "args", rename_all = "snake_case")]
pub enum CommandCall {
    /// Lists the caller's current notification mute projection.
    NotificationList,
    /// Changes one of the caller's recorded notification mutes.
    NotificationMute {
        /// The Space, Group, or Bot to mute or unmute.
        scope: crate::record::NotificationScope,
        /// Whether notifications for this scope are muted.
        muted: bool,
    },
    /// Lists the caller's recorded sending preferences.
    PreferenceList,
    /// Changes how the caller's next Message behaves while its Bot works.
    PreferenceSet {
        /// The mode a send uses unless that send names one.
        in_flight_mode: InFlightMode,
    },
    /// Changes how often the caller's Bots ask before acting.
    PreferenceApprovalModeSet {
        /// The mode the caller's Bots use unless a later change replaces it.
        approval_mode: ApprovalMode,
    },
    /// Adds a plain-language approval exception for every Bot of the caller.
    ApprovalExceptionAdd {
        /// Whether matching actions ask first or need not ask in Auto review.
        effect: RuleEffect,
        /// The User's plain-language rule.
        text: String,
    },
    /// Removes one of the caller's stored approval exceptions.
    ApprovalExceptionRemove {
        /// The stored exception identifier, or the built-in payment exception.
        id: String,
    },
    /// Turns one of the caller's approval exceptions on or off.
    ApprovalExceptionToggle {
        /// The stored exception identifier, or the built-in payment exception.
        id: String,
        /// Whether the exception is enabled.
        enabled: bool,
    },
    /// Chooses the Model Auto review calls for the Space, or clears it.
    SpaceReviewModelSet {
        /// The Space or Deployment Model to review with, or `None` to follow
        /// the Space's default resolution.
        model: Option<Id>,
    },
    /// Confirms the caller's built-in Primary Bot.
    ///
    /// Kept for older clients: naming the current Primary Bot answers
    /// idempotently, while any other Bot or a clear is refused.
    UserPrimaryBotSet {
        /// The Bot the caller names, which must be the current Primary Bot.
        bot: Option<Id>,
    },
    /// Reports this desktop session's active conversation lease.
    PresenceReport {
        /// Whether the client is visible and focused.
        active: bool,
        /// The Conversation currently in view, when active.
        conversation: Option<Id>,
    },
    /// Lists the Standing Work the caller may manage.
    StandingWorkList {
        /// The Bot whose Standing Work to list; absent lists every Automation
        /// of the Bots the caller may use.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        bot: Option<Id>,
    },
    /// Creates a Standing Work (Automation) for a Bot the caller may use.
    StandingWorkCreate(StandingWorkCreate),
    /// Changes a Standing Work. Only its creator or the Bot owner may.
    StandingWorkUpdate(crate::record::StandingWorkUpdate),
    /// Removes a Standing Work. Only its creator or the Bot owner may.
    StandingWorkRemove {
        /// The Standing Work to remove.
        work: Id,
    },
    /// Runs a Standing Work once now, under the usual firing limits.
    StandingWorkRun {
        /// The Standing Work to run.
        work: Id,
    },
    /// Lists a Standing Work's recent firings, newest first.
    StandingWorkHistory {
        /// The Standing Work whose history to read.
        work: Id,
        /// The maximum number of firings; absent means 20 and the cap is 20.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Connects a Provider to the Space.
    ProviderAdd(ProviderAdd),
    /// Connects a known vendor whose preset comes from the catalog.
    ProviderConnect(ProviderConnect),
    /// Discovers the Models a Provider offers now.
    ProviderRefresh {
        /// The Provider to refresh.
        provider: Id,
    },
    /// Replaces a Provider's API key.
    ProviderUpdate(ProviderUpdate),
    /// Changes a Provider's own fields.
    ProviderEdit(ProviderEdit),
    /// Removes a Provider and the Models it offers.
    ProviderRemove {
        /// The Provider to remove.
        provider: Id,
    },
    /// Lists every Provider the catalog knows.
    CatalogList,
    /// Shows the Models a catalog vendor would resolve to, without writing.
    CatalogShow {
        /// The catalog vendor id, such as `deepseek`.
        vendor: String,
        /// The protocol to resolve the Models for; absent uses the vendor's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<ProviderProtocol>,
    },
    /// Searches deduplicated catalog Model specs for filling in custom Models.
    CatalogSearch(CatalogSearch),
    /// Shows the catalog's cache state.
    CatalogStatus,
    /// Fetches the catalog again.
    CatalogRefresh,
    /// Lists the Space's Providers.
    ProviderList,
    /// Lists the Space's Models.
    ModelList,
    /// Makes a Model the Space's default.
    ModelDefault {
        /// The Model the Space uses by default from now on.
        model: Id,
    },
    /// Replaces the values a manual Model sends for its thinking levels.
    ///
    /// Only an Admin changes one, and only for a Model of a manual Provider: a
    /// catalog vendor's Models keep the values their catalog entry derives.
    ModelThinkingSet {
        /// The Model to change.
        model: Id,
        /// One entry per accepted level, or absent to reset the Model.
        ///
        /// A reset restores the defaults of the Model's protocol for a Model
        /// that has a mapping, and leaves a Model that has none untouched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        levels: Option<Vec<ThinkingLevelInput>>,
    },
    /// States fields of one Model, leaving every other field inherited.
    ModelSet(ModelSet),
    /// Enables or disables several Models of one Provider in one write.
    ModelSetEnabled(ModelSetEnabled),
    /// Clears stated fields of one Model, restoring what it inherits.
    ModelReset {
        /// The Model to reset.
        model: Id,
        /// The fields to clear; empty clears every field.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<ModelOverrideField>,
    },
    /// Resolves a Provider's Models without writing a Provider or a key.
    ProviderPreview(ProviderPreview),
    /// Probes a saved Provider or an unsaved draft without writing anything.
    ProviderTest(ProviderTest),
    /// Reads aggregated Usage, cost, and cache savings for the caller or Space.
    UsageSummary(UsageSummaryRequest),
    /// Reads the caller's monthly quota status and the Space's Deployment credit.
    QuotaStatus,
    /// Reads Space Member monthly quota configuration and current-month spend.
    SpaceQuotaGet,
    /// Sets or clears the Space's default monthly Member spending limit.
    SpaceQuotaDefaultSet(SpaceQuotaDefaultSet),
    /// Sets or clears one User's monthly spending limit override.
    SpaceQuotaMemberSet(SpaceQuotaMemberSet),
    /// Adds a real Computer the User just paired.
    ComputerAdd {
        /// The pairing code the machine showed.
        code: String,
    },
    /// Lists the caller's Computers.
    ComputerList,
    /// Lists the background processes the caller may see.
    ProcessSessionList(ProcessSessionList),
    /// Reads one background process's terminal or stream.
    ProcessSessionInspect(ProcessSessionInspect),
    /// Stops one background process.
    ProcessSessionStop(ProcessSessionStop),
    /// Creates a Hosted Computer.
    ComputerCreate(ComputerCreate),
    /// Changes who may use a Computer.
    ComputerUpdate(ComputerUpdate),
    /// Chooses how much the caller's Bots may do natively on one of their
    /// Local Computers.
    ComputerExecutionPolicySet {
        /// The Local Computer whose policy changes.
        computer: Id,
        /// The policy the owner chose.
        policy: LocalExecutionPolicy,
    },
    /// Asks one of the caller's Local Computers to show its permission guide
    /// or open the operating system's permission settings for a permission
    /// the Computer reported as missing.
    ComputerPermissionRequest {
        /// The Local Computer.
        computer: Id,
        /// The permission kind the Computer reported, such as `accessibility`
        /// or `screen_recording`.
        permission: String,
        /// Whether to open the operating system's settings directly instead
        /// of showing the guided prompt.
        open_settings: bool,
    },
    /// Reads the Computer-local MCP servers one of the caller's Computers
    /// has configured.
    ///
    /// Only the Computer's owner may read its local configuration; another
    /// Member, including an Admin, is refused as if the Computer did not
    /// exist. The configuration never enters the Space's Record.
    ComputerMcpConfigGet {
        /// The Computer whose local MCP servers to read.
        computer: Id,
    },
    /// Replaces the Computer-local MCP servers one of the caller's Computers
    /// has configured.
    ///
    /// Only the Computer's owner may change its local configuration. The
    /// complete table travels, so a field the editing form does not change
    /// (such as a working directory or a timeout override) survives a round
    /// trip. The daemon validates, saves, and hot-reloads the configuration;
    /// nothing is written to the Space's Record.
    ComputerMcpConfigSet {
        /// The Computer whose local MCP servers change.
        computer: Id,
        /// The complete server table the owner chose.
        servers: Vec<ComputerMcpServerConfigInput>,
    },
    /// Renames a Desktop.
    ComputerRename {
        /// The Desktop.
        computer: Id,
        /// Its new name.
        name: String,
    },
    /// Clears a Hosted Computer's Workspace.
    ComputerReset {
        /// The Hosted Computer to reset.
        computer: Id,
    },
    /// Revokes a Local Computer's credential and disconnects its daemon.
    ComputerRevoke {
        /// The Local Computer to revoke.
        computer: Id,
    },
    /// Lets one of the caller's Bots use one of their Computers beside its
    /// Home Computer.
    ComputerGrantAdd {
        /// The Computer the Bot may use.
        computer: Id,
        /// The Bot that may use it.
        bot: Id,
    },
    /// Revokes a Bot's use of one of the caller's Computers.
    ComputerGrantRemove {
        /// The Computer the Bot may no longer use.
        computer: Id,
        /// The Bot that may no longer use it.
        bot: Id,
    },
    /// Reads whether this Space runs managed Desktops and how many it allows.
    ComputerCapabilities,
    /// Wakes a worker-backed Desktop.
    ComputerWake {
        /// The Desktop.
        computer: Id,
    },
    /// Stops a worker-backed Desktop.
    ComputerStop {
        /// The Desktop.
        computer: Id,
    },
    /// Lists every Hosted Computer in the Space for its Owner or an Admin.
    ComputerAdminInventory,
    /// Stops any Hosted Computer's worker for the Space Owner or an Admin.
    ComputerAdminStop {
        /// The Computer.
        computer: Id,
    },
    /// Deletes an empty worker-backed Desktop.
    ComputerDelete {
        /// The Desktop.
        computer: Id,
    },
    /// Dials an SSH host once to report its host key and offered sign-in
    /// methods.
    ComputerSshProbe(ComputerSshProbe),
    /// Creates an SSH Computer.
    ComputerSshCreate(ComputerSshCreate),
    /// Changes an SSH Computer's connection settings.
    ComputerSshUpdate(ComputerSshUpdate),
    /// Creates a Bot with its Computer and Chat.
    BotCreate(BotCreate),
    /// Changes a Bot's file access.
    BotUpdate(BotUpdate),
    /// Changes who else may use a Bot.
    BotSharing(BotSharing),
    /// Deletes a Bot the caller owns.
    BotDelete {
        /// The Bot to delete.
        bot: Id,
    },
    /// Moves a Bot to another Computer its owner owns.
    BotMove {
        /// The Bot.
        bot: Id,
        /// The Computer it should work on.
        computer: Id,
    },
    /// Lists the caller's Bots.
    BotList,
    /// Shows one Bot.
    BotShow {
        /// The Bot.
        bot: Id,
    },
    /// Lists the caller's Chats.
    ChatList,
    /// Lists the caller's Chats and Groups.
    ConversationList,
    /// Creates a Group.
    GroupCreate(GroupCreate),
    /// Changes a Group's name or discovery description.
    GroupUpdate(GroupUpdate),
    /// Lists the caller's Groups.
    GroupList,
    /// Shows one Group.
    GroupShow {
        /// The Group.
        group: Id,
    },
    /// Sets one principal's role in a Group.
    GroupGrantSet {
        /// The Group.
        group: Id,
        /// The User, Bot, or everyone the role applies to.
        principal: GroupPrincipal,
        /// The role it holds.
        role: GroupRole,
    },
    /// Revokes one principal's role in a Group.
    GroupGrantRevoke {
        /// The Group.
        group: Id,
        /// The User, Bot, or everyone whose role is revoked.
        principal: GroupPrincipal,
    },
    /// Sets how one Bot answers new Messages in a Group.
    GroupBotSubscribe {
        /// The Group.
        group: Id,
        /// The Bot whose subscription changes.
        bot: Id,
        /// How it answers new Messages.
        subscription: GroupBotSubscription,
    },
    /// Lists a container's Threads, most recently active first.
    GroupThreadsList {
        /// The Group or standalone Board.
        group: Id,
    },
    /// Adds a User or Bot to a Group.
    GroupMemberAdd {
        /// The Group.
        group: Id,
        /// The member to add.
        member: GroupMemberRef,
    },
    /// Removes a User or Bot from a Group.
    GroupMemberRemove {
        /// The Group.
        group: Id,
        /// The member to remove.
        member: GroupMemberRef,
    },
    /// Leaves a Group the caller does not own.
    GroupLeave {
        /// The Group.
        group: Id,
    },
    /// Deletes a Group the caller owns.
    GroupDelete {
        /// The Group.
        group: Id,
    },
    /// Creates a Task in a threaded container, with a new root Message.
    TaskCreate {
        /// The Group or standalone Board.
        group: Id,
        /// The Task's first Message.
        text: String,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
    },
    /// Promotes a root Message into a Task in place or on another Board.
    TaskPromote {
        /// The root Message.
        message: Id,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
        /// The destination Board. Omit to keep the Task in the original Group.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
    },
    /// Changes a Task's assignee, labels, or dependencies.
    TaskUpdate {
        /// The Task.
        task: Id,
        /// Whether to remove the current assignee.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clear_assignee: Option<bool>,
        /// A named Bot, when the change names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The new labels, when the change replaces them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
        /// The new dependencies, when the change replaces them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        needs: Option<Vec<Id>>,
    },
    /// Lists Tasks in a Group or Board.
    TaskList {
        /// A threaded container, when listing its own Tasks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Id>,
        /// The Board, when a Board owns the list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
        /// Keyset cursor returning Tasks strictly after this Task ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        after_task: Option<Id>,
        /// Maximum number of Tasks to return (clamped to [`MAX_TASK_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Shows one Task.
    TaskShow {
        /// The Task.
        task: Id,
    },
    /// Cancels one Task.
    TaskCancel {
        /// The Task.
        task: Id,
    },
    /// Reopens one completed, failed, or canceled Task.
    TaskReopen {
        /// The Task.
        task: Id,
    },
    /// Creates a Board.
    BoardCreate {
        /// Its name.
        name: String,
        /// A one-line description of what it is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Users who may post.
        #[serde(default)]
        users: Vec<Id>,
        /// Bots granted access to the Board.
        #[serde(default)]
        bots: Vec<Id>,
        /// The Bots that may claim its Tasks.
        #[serde(default)]
        claimants: Vec<Id>,
        /// The labels its Tasks match.
        #[serde(default)]
        tags: Vec<String>,
        /// Whether every User in the Space may read the Board.
        #[serde(default)]
        public: bool,
    },
    /// Sets one principal's Board Grant.
    BoardGrantSet {
        /// The Board.
        board: Id,
        /// The recipient.
        principal: GroupPrincipal,
        /// The granted role.
        role: GroupRole,
    },
    /// Removes one Board Grant.
    BoardGrantRevoke {
        /// The Board.
        board: Id,
        /// The recipient.
        principal: GroupPrincipal,
    },
    /// Archives or restores a Board.
    BoardArchive {
        /// The Board.
        board: Id,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Saves a Board's shared Markdown Canvas.
    ///
    /// `expected_revision` is the caller's optimistic lock: it names the
    /// revision the caller read, `0` when no Canvas exists. A save that lost
    /// the race is refused, so concurrent writers never overwrite each other.
    BoardCanvasSave {
        /// The Board.
        board: Id,
        /// The revision the caller read, or zero when no Canvas exists.
        expected_revision: u64,
        /// The new Markdown.
        content: String,
    },
    /// Lists readable Pages and Files in a Board's Library.
    ///
    /// Pinned items are always returned whole; the regular lists page with
    /// `pages_cursor` and `files_cursor`.
    BoardLibrary {
        /// The Board.
        board: Id,
        /// Continues the regular Page list after this Page cursor, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pages_cursor: Option<LibraryPageCursor>,
        /// Continues the regular File list older than this record cursor, when
        /// named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        files_cursor: Option<Seq>,
        /// Maximum number of regular Pages and Files to return (clamped to
        /// [`MAX_LIBRARY_ITEMS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Removes a File from a Board's Library.
    BoardFileDelete {
        /// The Board.
        board: Id,
        /// The File to remove.
        file: Id,
    },
    /// Changes a Board.
    BoardUpdate {
        /// The Board.
        board: Id,
        /// Its new name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Its new claimants.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claimants: Option<Vec<Id>>,
        /// Its new labels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
        /// Its new one-line description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Whether the description goes back to none.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear_description: bool,
    },
    /// Deletes a Board.
    BoardDelete {
        /// The Board.
        board: Id,
    },
    /// Lists the caller's Boards.
    BoardList {
        /// Select archived Boards instead of active Boards.
        #[serde(default)]
        archived: bool,
    },
    /// Shows one Board.
    BoardShow {
        /// The Board.
        board: Id,
    },
    /// Saves a Group's shared Markdown Canvas.
    ///
    /// `expected_revision` is the caller's optimistic lock: it names the
    /// revision the caller read, `0` when no Canvas exists. A save that lost
    /// the race is refused, so concurrent writers never overwrite each other.
    GroupCanvasSave {
        /// The Group.
        group: Id,
        /// The revision the caller read; `0` writes the first Canvas.
        expected_revision: u64,
        /// The whole Canvas, as Markdown; an empty string clears it.
        content: String,
    },
    /// Opens the caller's Chat with a Bot, creating it on first open.
    ChatOpen {
        /// The Bot.
        bot: Id,
    },
    /// Lists a Chat's Files.
    FileList {
        /// The Chat.
        chat: Id,
        /// Keyset cursor returning Files strictly older than this sequence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Files to return (clamped to [`MAX_FILE_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Shows one Page the caller may read.
    PageShow {
        /// The Page.
        page: Id,
    },
    /// Lists a Bot's Pages and delivered Files that the caller may read.
    PageLibrary {
        /// The Bot.
        bot: Id,
    },
    /// Pins or unpins one File or Page in the caller's Library scope.
    LibraryPinSet {
        /// The Bot or Board whose Library holds the item.
        scope: Id,
        /// Whether the item is a File or a Page.
        item_kind: LibraryPinKind,
        /// The pinned File or Page.
        item_id: Id,
        /// Whether the item is pinned or unpinned.
        pinned: bool,
    },
    /// Changes who may read a Page. Only its owner may call this.
    PageSharing {
        /// The Page.
        page: Id,
        /// Who may read it besides the owner.
        access: PageAccess,
    },
    /// Renames a Page. Only its owner may call this.
    PageRename {
        /// The Page.
        page: Id,
        /// Its new title.
        title: String,
    },
    /// Deletes a Page. Only its owner may call this.
    PageDelete {
        /// The Page.
        page: Id,
    },
    /// Enables one revocable public read-only link for a Page. Only its owner
    /// may call this, and only when the deployment configures a public-pages
    /// origin and allows public Page links.
    PagePublicLinkEnable {
        /// The Page.
        page: Id,
    },
    /// Revokes a Page's active public read-only link. Only its owner may call
    /// this.
    PagePublicLinkRevoke {
        /// The Page.
        page: Id,
    },
    /// Reads a Chat's Messages.
    ChatRead {
        /// The Chat.
        chat: Id,
        /// Starts after this cursor (forward catch-up; mutually exclusive with `before_seq`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from: Option<Seq>,
        /// Reads older Messages strictly before this sequence (mutually exclusive with `from`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Messages to return (default 50, max 200).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Reads one specific Message in this Chat by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message: Option<Id>,
    },
    /// Reads a Chat's or Group's Messages.
    ConversationRead {
        /// The Conversation.
        conversation: Id,
        /// Starts after this cursor (forward catch-up; mutually exclusive with `before_seq`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from: Option<Seq>,
        /// Only this Thread's root and replies, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
        /// Reads older Messages strictly before this sequence (mutually exclusive with `from`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Messages to return (default 50, max 200).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Reads only root Messages (omitting Thread replies; mutually exclusive with `thread`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        roots_only: bool,
        /// Reads one specific Message in this Conversation by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message: Option<Id>,
    },
    /// Searches the record the caller can read.
    ///
    /// The answer groups the newest matches by kind; `older` widens each
    /// group to older matches, and `before` continues from the `next_cursor`
    /// a previous answer named.
    Search(Search),
    /// Sends a Message to a Chat.
    MessageSend(MessageSend),
    /// Shows one run.
    RunShow {
        /// The run.
        run: Id,
    },
    /// Stops a run the caller is acting for.
    ///
    /// A stopped run records `neha.run.finished` with status `cancelled`: no
    /// further step, action, or approval runs for it, and its Chat reads idle.
    RunStop {
        /// The run.
        run: Id,
    },
    /// Lists the Runs the caller acts for.
    RunList(RunList),
    /// Reads one Run's steps and merged tool calls, one page at a time.
    RunTrace(RunTrace),
    /// Reads one step's reasoning or one action's full input and output.
    RunItemDetail(RunItemDetail),
    /// Lists the Subagents in one Conversation.
    SubagentList {
        /// The Chat or Group.
        chat: Id,
        /// Maximum number of recent Subagent Runs to aggregate (clamped to [`MAX_SUBAGENT_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Shows one Subagent in detail.
    SubagentShow {
        /// The Subagent.
        subagent: Id,
    },
    /// Stops one Subagent's active Run.
    SubagentStop {
        /// The Subagent.
        subagent: Id,
    },
    /// Lists every request that waits for the caller across Chats and Groups.
    ///
    /// The answer is derived from live state: an Approval, Question, Credential
    /// request, or screen takeover request leaves the list as soon as the
    /// record settles it.
    AttentionList,
    /// Suggests three starting prompts for an empty Chat with one Bot.
    ///
    /// The answer is read-only: it records no Event, and when no Model can
    /// answer it returns the static fallback suggestions. The command arrived
    /// with protocol version 40, and a client sends it only after a hello at
    /// that version: a Space from before it refuses the handshake, so no
    /// unknown command reaches it and the client keeps its own static copy.
    /// A refusal for any other reason is read as no dynamic suggestions too.
    ChatSuggestions {
        /// The Bot whose empty Chat asks for suggestions.
        bot: Id,
        /// The reader's language, `zh` or `en`; absent reads as `en`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        locale: Option<String>,
    },
    /// Reads the caller's Primary Bot digest: the count of waiting requests and
    /// recent unread Board Task results, and one short summary when at least two
    /// of them wait.
    ///
    /// A result whose Task last changed before this Space process started
    /// counts as seen; only results that finish while this process runs appear
    /// until the caller acknowledges them.
    ///
    /// The summary is generated by the shared read-only assist helper. Without
    /// a usable Model, or after a timeout, the answer carries a deterministic
    /// summary instead. A call with fewer than two items reads no Model.
    ///
    /// The command arrived with protocol version 41, and version 42 added the
    /// optional `locale`. A client sends the argument frame only after a hello
    /// at that version: an older Space refuses the handshake, so no unknown
    /// command reaches it. The Space still decodes the version-41 frame with
    /// no `args` object.
    DigestSnapshot {
        /// The reader's language, `zh` or `en`; absent reads as `en`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        locale: Option<String>,
    },
    /// Marks every recent Board Task result the caller's digest lists as seen.
    ///
    /// The watermark lives in this Space process's memory: it records no event
    /// and is forgotten when the Space restarts, while the next process's start
    /// cursor keeps older results hidden. Repeating the call with no newer
    /// result only advances the reported time.
    ///
    /// The watermark advances to `up_to_seq`, or to the record's current end
    /// when absent, and never moves backwards. Version 42 added the optional
    /// cursor while the Space still decodes the version-41 frame with no
    /// `args` object.
    DigestAck {
        /// The newest outcome sequence the caller saw; absent marks the
        /// record's current end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        up_to_seq: Option<Seq>,
    },
    /// Lists the approvals the caller can answer.
    ApprovalList {
        /// Only this Chat's approvals, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<Id>,
    },
    /// Answers an approval.
    ApprovalDecide {
        /// The approval.
        approval: Id,
        /// Whether the action may run.
        allow: bool,
        /// Whether the answer also makes a lasting rule.
        lasting: bool,
        /// The User's edited outgoing draft values, when this card carries one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        outgoing_draft: Option<OutgoingDraftValues>,
    },
    /// Answers or skips a Question.
    QuestionDecide {
        /// The Question.
        question: Id,
        /// The acting User's answer.
        decision: QuestionDecision,
    },
    /// Lists the Questions of one Conversation the caller can read, with their state.
    QuestionList {
        /// The Chat or Group.
        conversation: Id,
    },
    /// Answers a run's takeover request.
    TakeoverDecide {
        /// The run that asked.
        run: Id,
        /// The request the answer is for.
        ///
        /// A run may ask more than once, so an answer names the request it
        /// answers: a delayed answer to an earlier request changes nothing.
        request: Id,
        /// Whether the User takes control of the Bot's screen. A false answer
        /// continues the run without them; after an acceptance it withdraws
        /// the request and continues the run the same way.
        take_control: bool,
    },
    /// Gives back control of one Bot's screen.
    ///
    /// A terminal client releases the screen its account holds without a
    /// viewer's connection; the run that stood aside for the screen resumes.
    ControlRelease {
        /// The Bot whose screen the caller controls.
        bot: Id,
    },
    /// Lists lasting rules the caller made or can manage.
    RuleList {
        /// Only this Bot's rules, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<Id>,
    },
    /// Adds a lasting rule.
    RuleAdd {
        /// The Bot it constrains.
        bot: Id,
        /// The Computer whose actions the rule covers.
        ///
        /// Absent covers the Bot's Home Computer only. A Computer tool rule
        /// never crosses to another Computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<Id>,
        /// Whether matching actions ask or run without asking.
        effect: RuleEffect,
        /// The tool name.
        tool: String,
        /// The shell command prefix a matching shell action starts with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_prefix: Option<String>,
        /// The path prefix a matching file action's path starts with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_prefix: Option<String>,
        /// The skill whose script a `run_skill_script` rule matches, by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill: Option<String>,
        /// The script a `run_skill_script` rule matches, within that skill.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
        /// The MCP server whose tool the rule matches, by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server: Option<String>,
    },
    /// Removes a lasting rule.
    RuleRemove {
        /// The rule.
        rule: Id,
    },
    /// Adds a skill to the Space's library or to a Bot's.
    SkillAdd(SkillAdd),
    /// Lists skills: the Space's and the caller's Bots', or one Bot's when named.
    SkillList {
        /// Only this Bot's enabled skills, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<Id>,
    },
    /// Shows one visible skill's document, scripts, and supplementary file names.
    SkillDetail {
        /// The skill to read.
        skill: Id,
        /// One exact script name to read instead of the skill summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
    },
    /// Updates a custom skill's description, body, and optionally its scripts.
    SkillUpdate(SkillUpdate),
    /// Removes a skill from its library.
    SkillRemove {
        /// The skill.
        skill: Id,
    },
    /// Lets a Bot use a skill.
    BotSkillEnable {
        /// The Bot.
        bot: Id,
        /// The skill.
        skill: Id,
    },
    /// Stops a Bot using a skill.
    BotSkillDisable {
        /// The Bot.
        bot: Id,
        /// The skill.
        skill: Id,
    },
    /// Connects an MCP server.
    McpAdd(McpAdd),
    /// Lists the MCP servers the caller may see.
    McpList,
    /// Lists the tools one visible MCP server offers with the caller's credential.
    McpTools {
        /// The server whose tools to read.
        server: Id,
    },
    /// Calls one tool an app Card's server offers the app.
    McpAppCall(McpAppCall),
    /// Reads one `ui://` resource an app Card's server offers the app.
    McpAppResource(McpAppResource),
    /// Disconnects an MCP server.
    McpRemove {
        /// The server.
        server: Id,
    },
    /// Connects the signed-in User to an existing server with their own
    /// credential.
    McpConnect {
        /// The server.
        server: Id,
        /// The credential to attach for the caller.
        credential: Option<String>,
    },
    /// Starts an MCP sign-in; the answer carries a browser URL to open.
    McpSignInStart(McpSignInStart),
    /// Reports what became of a sign-in.
    McpSignInStatus {
        /// The sign-in the start answered with.
        sign_in: Id,
    },
    /// Finishes a sign-in a command line started with a loopback redirect.
    McpSignInFinish {
        /// The sign-in the start answered with.
        sign_in: Id,
        /// The authorization code the loopback receiver received.
        code: String,
        /// The state token the authorization server returned unchanged.
        state: String,
        /// The path the loopback receiver received the callback at.
        ///
        /// The Space's plan names an issuer-keyed callback path, so a code
        /// that arrived on another issuer's path belongs to another flow: the
        /// finish compares the path the command line received with the path of
        /// the registered redirect and refuses a mismatch before exchanging
        /// the code. The receiver strips the query it got with the callback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// The issuer the authorization server named, when it named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        iss: Option<String>,
    },
    /// Configures the OAuth client a remote MCP server signs in with.
    ///
    /// Only the Admin configures a Space server's client; the owner of a
    /// personal server configures its own. The secret travels to the Vault and
    /// never enters the record or an answer.
    #[serde(rename = "mcp_oauth_client_set")]
    McpOAuthClientSet {
        /// The HTTP server the client belongs to.
        server: Id,
        /// The client identifier the authorization server issued.
        client_id: String,
        /// The client secret, when the client is confidential.
        ///
        /// An empty value removes a stored secret, leaving a public client that
        /// authenticates with its identifier alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        client_secret: Option<VaultSecret>,
        /// The scope the client asks for; absent asks for what discovery names.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scopes: Option<String>,
        /// How the client authenticates at the token endpoint; absent defaults
        /// to `client_secret_basic` when a secret is given, else `none`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_method: Option<OAuthTokenAuthMethod>,
        /// Whether the client sends the RFC 8707 `resource`; absent stays on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_resource: Option<bool>,
    },
    /// Removes a server's preconfigured OAuth client and its secret.
    #[serde(rename = "mcp_oauth_client_clear")]
    McpOAuthClientClear {
        /// The server.
        server: Id,
    },
    /// Reports the OAuth client a server would sign in with, and the redirect
    /// URI an Admin registers at the authorization server.
    #[serde(rename = "mcp_oauth_info")]
    McpOAuthInfo {
        /// The server.
        server: Id,
    },
    /// Lets a Bot call an MCP server's tools.
    BotMcpEnable {
        /// The Bot.
        bot: Id,
        /// The server.
        server: Id,
    },
    /// Stops a Bot calling an MCP server's tools.
    BotMcpDisable {
        /// The Bot.
        bot: Id,
        /// The server.
        server: Id,
    },
    /// Installs an Agent Plugins package from an allowed source.
    PluginInstall {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
    },
    /// Installs a package whose bytes were already read and shown.
    ///
    /// The digest is a precondition: a directory source can change between the
    /// read that showed it and this command, and the bytes the Space records
    /// must be the bytes the caller showed.
    PluginInstallPinned {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
        /// The digest of the package the caller read.
        digest: String,
    },
    /// Reads one installed package and what it brought.
    PluginDetail {
        /// The package.
        plugin: Id,
    },
    /// Reads a package from a source without installing it.
    PluginPreview {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
    },
    /// Lists the configured package indexes and the packages they offer.
    PluginBrowse {
        /// Ignore a cached index and read each configured index again.
        refresh: bool,
    },
    /// Reads a package from an index without installing it.
    PluginPreviewIndex {
        /// The configured index base URL.
        index: String,
        /// The package name in the index.
        name: String,
    },
    /// Installs a package from an index.
    ///
    /// The answer the Admin confirmed must still be what the index offers: a
    /// changed entry or archive is refused rather than installed.
    PluginInstallIndex {
        /// The configured index base URL.
        index: String,
        /// The package name in the index.
        name: String,
        /// The package content digest the preview stated.
        expected_digest: String,
        /// The package source the preview stated.
        expected_source: String,
        /// The installed package digest the update started from, when replacing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_installed_digest: Option<String>,
    },
    /// Reads one inline MCP server URL without installing it.
    ///
    /// The URL's server is probed for a name, description, homepage, icon, and
    /// public tools, then synthesized into the package an install would add.
    /// The answer names the content digest and the exact inputs the install
    /// must send back. Only the Admin may preview.
    PluginPreviewUrl(crate::plugin::UrlPreviewRequest),
    /// Installs one inline MCP server whose preview was already read.
    ///
    /// The inputs and digest the preview answered are the precondition: a
    /// changed URL, name, version, description, homepage, header, sign-in
    /// flag, or icon produces another digest and is refused rather than
    /// installed. Only the Admin may install.
    PluginInstallUrl(crate::plugin::UrlInstallRequest),
    /// Searches the Deployment's enabled public MCP directory on demand.
    ///
    /// The search runs only when the caller asks; nothing is fetched while a
    /// page opens. Every signed-in member may search, and only the Admin may
    /// install a result.
    PublicDirectorySearch {
        /// The words to search for; at least three characters are needed.
        query: String,
    },
    /// Lists the installed packages.
    PluginList,
    /// Removes an installed package and what it brought.
    PluginRemove {
        /// The package.
        plugin: Id,
    },
    /// Lets the Space offer a package.
    PluginEnable {
        /// The package.
        plugin: Id,
    },
    /// Stops the Space offering a package.
    PluginDisable {
        /// The package.
        plugin: Id,
    },
    /// Lists a Bot's memory entries and the room each kind has left.
    MemoryList {
        /// The Bot.
        bot: Id,
    },
    /// Saves one memory entry of a Bot from the client.
    MemorySave {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// Its kind.
        kind: MemoryKind,
        /// Where it applies.
        scope: MemoryScope,
        /// The Chat or Group it applies in; absent for an owner entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope_id: Option<Id>,
        /// Its text.
        text: String,
        /// The entry this write replaces.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Id>,
    },
    /// Removes one memory entry of a Bot.
    MemoryRemove {
        /// The Bot the entry must belong to; the removal is refused when the
        /// entry belongs to another Bot.
        bot: Id,
        /// The entry.
        memory: Id,
    },
    /// Lists the caller's Vault entries and credential requests.
    VaultList {
        /// The Chat whose requests to list, answered or not. Without one, only
        /// the requests still waiting on the caller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<Id>,
    },
    /// Saves a Vault entry for the caller.
    VaultSet(VaultSet),
    /// Removes one of the caller's Vault entries.
    VaultRemove {
        /// The entry.
        entry: Id,
    },
    /// Answers a pending credential request with one value for the Vault.
    ///
    /// This is the answer every client wrote before schemas existed: one value,
    /// saved for good. A structured field set, a reuse grant, or a one-off
    /// entry uses [`Self::VaultSubmitScoped`] instead, which a Space from
    /// before schemas refuses outright rather than ignoring its scope.
    VaultSubmit {
        /// The request.
        request: Id,
        /// The value; the Space seals it and never records it.
        #[ts(type = "string")]
        value: VaultSecret,
    },
    /// Answers a pending credential request with a schema-shaped, granted, or
    /// one-off entry.
    ///
    /// The answer carries the secret fields of a schema-shaped entry, the
    /// non-secret values a card filled, an entry the User already holds, or a
    /// one-off save. A Space from before schemas does not know the command, so
    /// it refuses the answer instead of saving a one-off value for good.
    VaultSubmitScoped(VaultSubmission),
    /// Declines a pending credential request.
    VaultDecline {
        /// The request.
        request: Id,
    },
    /// Changes one of the caller's Vault entries' label, hint, or Bots.
    VaultUpdate(VaultUpdate),
    /// Replaces one of the caller's Vault entries' value.
    ///
    /// A structured entry names only the secret fields the User changed; an
    /// absent field keeps its stored value and an empty field clears an
    /// optional one.
    VaultReplace {
        /// The entry.
        entry: Id,
        /// The single value, for an entry written before schemas existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        value: Option<VaultSecret>,
        /// The secret fields, keyed by schema field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "Record<string, string> | null")]
        secrets: Option<BTreeMap<String, VaultSecret>>,
    },
    /// Lists the Space's Users and their roles.
    UserList,
    /// Reads the Space's settings.
    SpaceSettings,
    /// Reads the Space's name, authoritative origin, and Computer support.
    SpaceInfo,
    /// Reads the caller's resolved feature flags and experimental feature list.
    FeatureFlags,
    /// Toggles or resets an experimental (`Labs`) feature flag.
    LabsSet(LabsSet),
    /// Changes the Space's settings. Only the Space Owner or an Admin may.
    ///
    /// Each setting is a patch: an absent field keeps the current value.
    SpaceUpdate {
        /// Retired: ignored, because a joining User always receives a Primary
        /// Bot. Old clients still send the boolean.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        welcome_bot: Option<bool>,
        /// Whether all Standing Work is paused; absent keeps the current value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        standing_work_paused: Option<bool>,
        /// Whether Members may configure Personal Providers; absent keeps current value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_personal_providers: Option<bool>,
    },
    /// Changes the Space's Desktop quotas. Only the Space Owner or an Admin
    /// may.
    SpaceQuotasUpdate {
        /// How many Desktops one User may hold.
        desktops_per_user: u32,
        /// How many Desktops the whole Space may hold.
        desktops_per_space: u32,
    },
    /// Changes a User's role.
    UserSetRole {
        /// The User.
        user: Id,
        /// The role it takes: an Admin or a Member.
        role: crate::role::Role,
    },
    /// Transfers the Space to another User.
    UserTransfer {
        /// The User who becomes the Owner.
        user: Id,
    },
}

/// A Vault value a command carries.
///
/// The bytes are the User's secret, and a command is formatted for logs, panic
/// messages, and error traces, so [`Debug`] never prints them. The wire shape
/// stays the plain string: a Space reads the bytes through [`as_str`] and
/// consumes them through [`into_inner`]. The wrapper also clears its string
/// when dropped.
///
/// [`Debug`]: std::fmt::Debug
/// [`as_str`]: VaultSecret::as_str
/// [`into_inner`]: VaultSecret::into_inner
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VaultSecret(String);

impl VaultSecret {
    /// Returns the value's bytes.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the value, consuming the wrapper.
    #[must_use]
    pub fn into_inner(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl Drop for VaultSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl From<String> for VaultSecret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Debug for VaultSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("VaultSecret(..)")
    }
}

/// The parameters of `vault_set`.
///
/// The value is sealed in the Space's store and never recorded; the metadata is
/// what the record keeps and what the client presents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSet {
    /// The kind of entry to save; only `secret` has an exit in this build.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The single value, which the Space seals and never records; absent for a
    /// schema-shaped entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "string | null")]
    pub value: Option<VaultSecret>,
    /// The built-in shape the entry takes; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Box<VaultSchema>>,
    /// The non-secret values, keyed by schema field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// The secret values, keyed by schema field; the Space seals them and never
    /// records them. An empty value clears an optional field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, string> | null")]
    pub secrets: Option<BTreeMap<String, VaultSecret>>,
    /// The Bots that may use it; absent shares it with every Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<VaultBots>,
}

/// The parameters of `vault_submit_scoped`.
///
/// It is the newer answer shape: a schema-shaped field set, an existing entry,
/// or a one-off save. The older `vault_submit` keeps its single value so a
/// client and a Space on adjacent versions still speak a shape both know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSubmission {
    /// The request.
    pub request: Id,
    /// The single value, when the request names only one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "string | null")]
    pub value: Option<VaultSecret>,
    /// The secret fields, keyed by schema field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, string> | null")]
    pub secrets: Option<BTreeMap<String, VaultSecret>>,
    /// The non-secret values, keyed by schema field. A field the card leaves at
    /// its default may be absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// An entry the User already holds, instead of a new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<VaultGrant>,
    /// Whether a newly saved entry lives only for the request's run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
}

/// The parameters of `vault_update`.
///
/// Only the named fields change; an absent field keeps the recorded value. The
/// Space refuses a request that names none of them, so the command either makes
/// a change or fails. The entry's kind and name never change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUpdate {
    /// The entry to change.
    pub entry: Id,
    /// The new label; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The new hint; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The Bots that may use it; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<VaultBots>,
    /// The non-secret values to change, keyed by schema field; absent keeps
    /// them, and a null value clears an optional one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// The Bots the caller last read; a write based on another list is
    /// refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bots: Option<VaultBots>,
}

/// The entry a credential request is answered with when the User already holds
/// one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultGrant {
    /// The entry to grant.
    pub entry: Id,
    /// Whether the grant outlives the Run that asked.
    #[serde(default)]
    pub persistent: bool,
}

/// The parameters of `mcp_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAdd {
    /// The name the tool names and a User's commands use.
    pub name: String,
    /// The address the server speaks Streamable HTTP at.
    ///
    /// An empty address is refused: Space reaches every MCP server over
    /// Streamable HTTP and no longer launches a `stdio` server.
    #[serde(default)]
    pub url: String,
    /// Where the credential touches the record.
    pub scope: crate::record::McpScope,
    /// The credential, which the Space stores encrypted. Absent connects the
    /// server without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Probe the server without registering it or storing a credential.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe_only: bool,
}

/// Where one MCP server's OAuth client configuration came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpOAuthClientSource {
    /// The Space Admin configured it.
    Space,
    /// The Deployment Operator configured it in `config.toml`.
    Deployment,
}

/// The public half of one MCP server's OAuth client.
///
/// The secret is never part of it: every member may read the identifier, the
/// scope, and whether a secret exists. The same type travels in the projection,
/// a command answer, and a `mcp_list` row so one value cannot disagree with
/// itself across those surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct McpOAuthClientView {
    /// The client identifier the authorization server issued.
    pub client_id: String,
    /// Whether the Vault holds this client's secret.
    pub has_secret: bool,
    /// How the client authenticates at the token endpoint.
    pub auth_method: crate::record::OAuthTokenAuthMethod,
    /// Whether the client sends the RFC 8707 `resource`.
    ///
    /// Absent in an answer from a reader that predates the switch, which kept
    /// the standard exchange.
    #[serde(default = "default_send_resource")]
    pub send_resource: bool,
    /// The scope the client asks for; absent asks for what discovery names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<String>,
    /// Where the configuration came from.
    pub source: McpOAuthClientSource,
    /// One identifier for the configuration write that set it.
    ///
    /// A browser sign-in that started under an earlier write compares this
    /// value before it commits a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub generation: Option<Id>,
}

/// The default of [`McpOAuthClientView::send_resource`]: the RFC 8707
/// parameter travels unless a configuration turns it off.
const fn default_send_resource() -> bool {
    true
}

/// The parameters of `mcp_app_call`.
///
/// The Message names the Card that recorded the server and the tool; the
/// command surface never trusts a server the client names directly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAppCall {
    /// The Message whose `app` Card names the server and the tool.
    pub message: Id,
    /// The tool's original name, as the server declared it.
    pub tool: String,
    /// The tool's arguments.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// Whether the reader confirmed a tool the server marks destructive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed: bool,
}

/// The parameters of `mcp_app_resource`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAppResource {
    /// The Message whose `app` Card names the server.
    pub message: Id,
    /// The `ui://` resource the app reads.
    pub uri: String,
}

/// The parameters of `mcp_sign_in_start`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpSignInStart {
    /// An existing server to attach a credential to; `None` registers
    /// `name`/`url` after the sign-in finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The name a new server takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The address a new server speaks Streamable HTTP at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where the credential belongs when the server is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<crate::record::McpScope>,
    /// The loopback redirect base a command line owns, when the flow should
    /// finish there rather than in the Space's browser callback.
    ///
    /// The Space appends the discovered issuer's key and `/callback` to this
    /// base, so the command line's receiver must accept any callback path. The
    /// base is plain HTTP on a loopback address with an explicit port, such as
    /// `http://127.0.0.1:4711`; any path the caller writes is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
}

/// The parameters of `skill_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAdd {
    /// The library that holds the skill.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// The text of its `SKILL.md`, frontmatter included.
    pub document: String,
    /// The scripts it carries, each under its file name.
    #[serde(default)]
    pub scripts: Vec<SkillAddScript>,
}

/// A script a `skill_add` command carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAddScript {
    /// The script's file name within the skill, one path component.
    pub name: String,
    /// The script's bytes.
    pub content: String,
}

/// The parameters of `skill_update`.
///
/// The skill keeps its identity, name, library, Bot, package, references, and
/// assets. An absent script list keeps the recorded scripts; an empty list
/// removes them; a non-empty list replaces them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillUpdate {
    /// The custom skill to change.
    pub skill: Id,
    /// The description that replaces the recorded one.
    pub description: String,
    /// The body that replaces the recorded one, without frontmatter.
    pub body: String,
    /// The replacement scripts; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<SkillAddScript>>,
}

/// The parameters of `provider_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderAdd {
    /// A friendly name shown beside the endpoint; absent uses the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The provider protocol spoken.
    pub protocol: ProviderProtocol,
    /// The base address of the provider.
    pub base_url: String,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// The Models this Provider offers, empty only when discovery is asked.
    ///
    /// A client written before sparse declarations existed sends this list and
    /// every value in it is read as the Admin's explicit choice.
    #[serde(default)]
    pub models: Vec<ModelSpec>,
    /// The Models a current client declares, with only the fields the Admin
    /// states. It is mutually exclusive with `models` and `discover`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<ModelDeclaration>,
    /// The Model the Space uses by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// A catalog vendor, when the Models should come from the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// A catalog vendor whose metadata a custom endpoint's Models inherit.
    ///
    /// The Provider stays custom: its Models come from the endpoint, but each
    /// Model name is looked up in this vendor's catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// Ask the Provider for its Models instead of naming them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
    /// The discovered Models to add, by name; empty adds every discovered one.
    ///
    /// Only meaningful with `discover`; a name the endpoint does not offer is
    /// refused rather than silently dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_models: Vec<String>,
    /// The discovered Models to keep enabled; empty enables every discovered one.
    ///
    /// Unlike `selected_models`, unselected Models remain recorded as disabled
    /// (`overrides.enabled = Some(false)`) so a later refresh preserves them and
    /// an Admin can enable them in place. Mutually exclusive with `selected_models`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_models: Vec<String>,
    /// Connect this Provider as a Personal Provider owned by the caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

/// The parameters of `provider_connect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderConnect {
    /// The catalog vendor id, such as `openai`.
    pub vendor: String,
    /// A friendly name shown beside the vendor; absent uses the vendor's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// A base address that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// A protocol that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Ask the vendor's `/models` endpoint for its live Model list, falling back
    /// to the catalog only when the endpoint does not expose a readable listing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
    /// The Models to keep enabled; empty enables every resolved Model.
    ///
    /// Any other resolved Model is recorded as disabled (`overrides.enabled = Some(false)`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_models: Vec<String>,
    /// The Model the Space uses by default; absent chooses automatically from enabled Models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Connect this Provider as a Personal Provider owned by the caller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
}

/// The parameters of `standing_work_create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct StandingWorkCreate {
    /// The Bot that performs the Automation.
    pub bot: Id,
    /// The Chat or Group its results return to; absent uses or opens the
    /// caller's direct Chat with the Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation: Option<Id>,
    /// Its short display name.
    pub name: String,
    /// Its schedule or Watcher.
    pub trigger: crate::record::StandingTrigger,
    /// The instruction a normal run receives.
    pub prompt: String,
    /// The IANA time zone for schedule evaluation; absent defaults to `UTC`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub time_zone: Option<String>,
}

/// The parameters of `provider_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderUpdate {
    /// The Provider whose key is replaced.
    pub provider: Id,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
}

/// The parameters of `provider_edit`.
///
/// Every absent field stays as it was. An empty name or metadata vendor
/// clears it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderEdit {
    /// The Provider to change.
    pub provider: Id,
    /// A friendly name; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the Provider is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The base address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The protocol it speaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// A catalog vendor whose metadata its Models inherit; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// A replacement API key; absent keeps the saved one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Models to add to a custom Provider, keeping every Model it already has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_models: Vec<ModelDeclaration>,
    /// Model names to remove from a custom Provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_models: Vec<String>,
}

/// The parameters of `provider_preview`.
///
/// The command resolves what a connection would write and stores nothing, not
/// even the API key. A discovery preview uses the key for the one `/models`
/// request only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderPreview {
    /// A catalog vendor preset to preview; optional overrides still apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// The endpoint's base address; optional when `vendor` names a preset.
    #[serde(default)]
    pub base_url: String,
    /// The protocol the endpoint speaks; optional when `vendor` names a preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The API key, used only when `discover` asks the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// A catalog vendor whose metadata the Models inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// The Models the Admin names, when discovery is not asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelDeclaration>,
    /// Ask the endpoint for its Model list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
}

/// The parameters of `provider_test`.
///
/// The command probes one saved Provider, named by `provider`, or an unsaved
/// draft named by `base_url` (or a catalog `vendor`). It stores nothing and
/// reads only the one `/models` answer, so a failed probe never clears a key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderTest {
    /// The saved Provider to test; absent tests the draft fields below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Id>,
    /// A catalog vendor whose preset address and protocol the draft uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// The draft endpoint; absent uses the vendor's preset or the saved Provider's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The draft protocol; absent uses the saved one or the vendor's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The draft key; a saved Provider reads its sealed key unless this states
    /// a replacement.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    /// A Model name to look for in the listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The parameters of `model_set`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelSet {
    /// The Model to change.
    pub model: Id,
    /// The fields the Admin states. An absent field keeps inheriting.
    pub overrides: ModelOverrides,
}

/// The parameters of `catalog_search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct CatalogSearch {
    /// Free-text search query over Model ids, display names, and vendors.
    #[serde(default)]
    pub query: String,
    /// The protocol to resolve thinking levels for.
    pub protocol: ProviderProtocol,
    /// Maximum number of matches to return (server-capped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// The parameters of `model_set_enabled`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelSetEnabled {
    /// The Provider whose Models change.
    pub provider: Id,
    /// The Models to enable or disable.
    pub models: Vec<Id>,
    /// Whether they become enabled or disabled.
    pub enabled: bool,
}

/// A provider protocol the Space can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    /// OpenAI Chat Completions.
    ChatCompletions,
    /// OpenAI Responses.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    /// Anthropic Messages.
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

impl ProviderProtocol {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
        }
    }
}

/// How much thought a Model should give a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    /// The Bot asks for no reasoning control; the Provider decides.
    Off,
    /// Fastest and cheapest.
    Minimal,
    /// A little more thought.
    Low,
    /// The usual balance.
    Medium,
    /// More thought, more time, more cost.
    High,
    /// The most thought the Model offers.
    Max,
}

impl ThinkingLevel {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

impl ThinkingLevel {
    /// Every level, cheapest first.
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Max,
    ];
}

/// The value one thinking level sends to the Provider API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(untagged)]
pub enum ThinkingApi {
    /// A textual reasoning-effort value, such as `xhigh`.
    Text(String),
    /// An extended-thinking budget in tokens, for Anthropic Messages.
    Tokens(u32),
}

/// One thinking level a Model offers and the value its Provider API receives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ThinkingOption {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives for it.
    ///
    /// `null` sends no reasoning control at all.
    #[serde(default)]
    pub api: Option<ThinkingApi>,
}

/// The thinking levels a Model offers, each with the value it sends.
///
/// A level that is absent from the list is one the Model does not accept. The
/// list always serializes its `api` field, so an accepted level with a `null`
/// value reads differently from a missing level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Thinking {
    /// One entry per thinking level the Model accepts.
    pub levels: Vec<ThinkingOption>,
}

impl Thinking {
    /// The default mapping of every built-in protocol.
    ///
    /// This is the one table a built-in adapter reads: a Bot's level resolves
    /// to the value beside it, and `null` sends no reasoning control.
    #[must_use]
    pub fn defaults(protocol: ProviderProtocol) -> Self {
        let levels = match protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Text("minimal".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Text("low".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Text("medium".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Text("high".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Text("max".to_owned())),
                },
            ],
            ProviderProtocol::AnthropicMessages => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Tokens(1024)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Tokens(2048)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Tokens(4096)),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Tokens(8192)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Tokens(16384)),
                },
            ],
        };

        Self { levels }
    }

    /// Returns the mapping restricted to the levels named, in this order.
    ///
    /// A level this mapping does not offer is dropped; a duplicated level
    /// appears once.
    #[must_use]
    pub fn restrict(&self, levels: &[ThinkingLevel]) -> Self {
        Self {
            levels: self
                .levels
                .iter()
                .filter(|option| levels.contains(&option.level))
                .cloned()
                .collect(),
        }
    }

    /// Returns the entry this mapping holds for a level.
    #[must_use]
    pub fn option(&self, level: ThinkingLevel) -> Option<&ThinkingOption> {
        self.levels.iter().find(|option| option.level == level)
    }

    /// Returns the value the Provider API receives for a level.
    ///
    /// The outer `None` means this mapping does not offer the level. The inner
    /// `None` means it offers the level and sends no reasoning control.
    #[must_use]
    pub fn api_for(&self, level: ThinkingLevel) -> Option<Option<&ThinkingApi>> {
        self.option(level).map(|option| option.api.as_ref())
    }

    /// Returns the levels this mapping offers, cheapest first.
    ///
    /// The levels a Bot may choose are exactly these: a level the mapping does
    /// not offer is one the Model does not accept.
    #[must_use]
    pub fn levels(&self) -> Vec<ThinkingLevel> {
        let mut levels: Vec<ThinkingLevel> =
            self.levels.iter().map(|option| option.level).collect();
        levels.sort_unstable();
        levels.dedup();
        levels
    }

    /// Returns whether the mapping offers a level.
    #[must_use]
    pub fn accepts(&self, level: ThinkingLevel) -> bool {
        self.option(level).is_some()
    }

    /// Returns whether the mapping makes the Model a thinking Model.
    #[must_use]
    pub fn is_thinking(&self) -> bool {
        self.levels
            .iter()
            .any(|option| option.level != ThinkingLevel::Off)
    }
}

/// A Model as the Admin declares it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelSpec {
    /// The model name the provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether the Model reads images.
    pub reads_images: bool,
    /// Whether the Model can think before it answers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thinks: bool,
    /// Whether the Model can call tools.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub tools: bool,
    /// The value each thinking level sends to the Provider API.
    ///
    /// An absent mapping keeps the legacy `thinking_levels` reading below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    /// The thinking levels the Model supports; empty means every level.
    ///
    /// This is the field a client written before `thinking` sends; the Space
    /// materializes it against its protocol's default values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_levels: Vec<ThinkingLevel>,
}

/// One Model's sparse override of the values it otherwise inherits.
///
/// An absent field inherits the catalog, the endpoint's discovery answer, or
/// the conservative default, in that order. An explicit value is the Admin's
/// decision and survives a Provider refresh.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelOverrides {
    /// The context window in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    /// The largest reply in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    /// Whether the Model reads images, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_images: Option<bool>,
    /// Whether the Model calls tools, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// The Model's thinking levels, when the Admin states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingOverride>,
    /// The Model's per-million-token pricing override in micro-USD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<crate::usage::ModelPricing>,
    /// Whether the Model is offered to readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

impl ModelOverrides {
    /// Returns whether the Admin stated no resolved field, ignoring the pause
    /// switch the row owns.
    #[must_use]
    pub fn is_empty_except_enabled(&self) -> bool {
        self.context_limit.is_none()
            && self.max_output.is_none()
            && self.reads_images.is_none()
            && self.tools.is_none()
            && self.thinking.is_none()
            && self.pricing.is_none()
    }

    /// Returns whether the Admin stated no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.context_limit.is_none()
            && self.max_output.is_none()
            && self.reads_images.is_none()
            && self.tools.is_none()
            && self.thinking.is_none()
            && self.pricing.is_none()
            && self.enabled.is_none()
    }
}

/// Where each resolved Model field came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelFieldSources {
    /// `custom`, `catalog`, `discovered`, `fallback`, or `legacy`.
    pub context_limit: String,
    /// See `context_limit`.
    pub max_output: String,
    /// See `context_limit`.
    pub reads_images: String,
    /// See `context_limit`.
    pub tools: String,
    /// See `context_limit`.
    pub thinking: String,
    /// `custom`, `catalog`, or `unpriced`, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pricing: Option<String>,
}

/// What an Admin states about a Model's thinking levels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ThinkingOverride {
    /// The Model does not think.
    Disabled,
    /// The complete mapping the Provider API receives for each level.
    Mapping(Thinking),
}

/// The fields one Model reset may clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ModelOverrideField {
    /// The context window.
    ContextLimit,
    /// The largest reply.
    MaxOutput,
    /// Whether the Model reads images.
    ReadsImages,
    /// Whether the Model calls tools.
    Tools,
    /// The thinking levels.
    Thinking,
    /// The per-million-token pricing.
    Pricing,
    /// Whether the Model is offered to readers.
    Enabled,
}

/// Where the values of one Model came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    /// The catalog entry the Model was resolved from.
    Catalog {
        /// The catalog vendor.
        vendor: String,
        /// The catalog Model id.
        model: String,
    },
    /// The endpoint's `/models` answer.
    Discovered,
    /// The conservative values of a Model no metadata names.
    Fallback,
    /// A record written before sources existed. Its values stay custom until
    /// an Admin resets a field.
    Legacy,
}

impl ModelSource {
    /// Returns the wire name of the source kind.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Catalog { .. } => "catalog",
            Self::Discovered => "discovered",
            Self::Fallback => "fallback",
            Self::Legacy => "legacy",
        }
    }
}

/// How a Provider learns its Model list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderDiscoveryMode {
    /// The catalog vendor's Models.
    Catalog,
    /// The endpoint's `/models` answer.
    Discover,
    /// The Models the Admin named.
    Named,
}

impl ProviderDiscoveryMode {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Discover => "discover",
            Self::Named => "named",
        }
    }
}

/// One Model a new client declares when it connects a Provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelDeclaration {
    /// The model name the Provider expects.
    pub name: String,
    /// The fields the Admin states; the rest inherit.
    #[serde(default, skip_serializing_if = "ModelOverrides::is_empty")]
    pub overrides: ModelOverrides,
}

/// The default for capabilities every Model had before they were recorded.
fn default_true() -> bool {
    true
}

/// Whether a capability keeps its broad default on the wire.
fn is_true(value: &bool) -> bool {
    *value
}

/// One thinking level an Admin sets for a manual Model.
///
/// The API value stays a string on the wire, so a client needs no knowledge of
/// the Provider's protocol: the Space reads it as a textual effort value on an
/// OpenAI protocol and as a token budget on Anthropic Messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ThinkingLevelInput {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives; empty sends no reasoning control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
}

/// The parameters of `bot_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotCreate {
    /// The Bot's name.
    pub name: String,
    /// Where the Bot works.
    ///
    /// An absent value means the owner's Space Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<BotComputer>,
    /// The Bot's thinking level; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// The Bot's Model; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The picture the User chose, if any.
    ///
    /// An absent picture gets a persisted default from the Space (currently
    /// the gummy d20 engine). A picture set here is validated and kept with the
    /// Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
    /// The lasting instructions its owner gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// A one-line description of what it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The inclusive bounds of a d20 dice engine result.
pub const DICE_MIN_VALUE: u8 = 1;
pub const DICE_MAX_VALUE: u8 = 20;

/// A Bot's picture: selects one built-in avatar engine and its parameters.
///
/// Each variant names one avatar series on the wire under `"engine"`. Adding a
/// new built-in engine is a new variant here, which keeps server validation,
/// generated wire types, and the client engine registry exhaustively aligned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "engine", rename_all = "snake_case")]
pub enum BotPicture {
    /// Neha's gummy d20 engine: one of six translucent gummy materials.
    Gummy {
        /// Which gummy material.
        material: GummyMaterial,
    },
    /// Neha's d20 dice engine: a die colour and a 1 through 20 roll result.
    Dice {
        /// The die colour.
        colour: BotPictureColour,
        /// The d20 result, 1 through 20.
        value: u8,
    },
    /// The Grok Bot silhouette engine: a body shape, a gaze direction, and a coat colour.
    Grokbot {
        /// One of the eight flat silhouettes.
        shape: GrokbotShape,
        /// Which way the Bot looks.
        gaze: GrokbotGaze,
        /// The coat colour.
        colour: BotPictureColour,
    },
    /// Neha Cats Series A: one of eight silhouette cats paired with a coat colour.
    CatEars {
        /// Which silhouette cat (A1 through A8).
        cat: CatEarsId,
        /// The coat colour.
        colour: BotPictureColour,
    },
    /// Neha Cats Series B: one of eight bespoke multi-colour illustrated cats.
    CatCoats {
        /// Which illustrated cat (B1 through B8).
        cat: CatCoatsId,
    },
    /// Neha Pixel Guild: one of sixteen 32×32 pixel companions in outfit variant A or B.
    PixelGuild {
        /// Which of the sixteen Guild companions (C1 through C16).
        companion: PixelGuildCompanion,
        /// Which of the two outfits (`a` or `b`).
        variant: PixelGuildVariant,
    },
}

impl BotPicture {
    /// Checks engine-specific invariants that the wire types alone cannot
    /// express (such as the d20 face range).
    pub fn validate(&self) -> Result<(), &'static str> {
        match *self {
            Self::Dice { value, .. } => {
                if (DICE_MIN_VALUE..=DICE_MAX_VALUE).contains(&value) {
                    Ok(())
                } else {
                    Err("a Bot picture's d20 result is 1 through 20")
                }
            }
            Self::Gummy { .. }
            | Self::Grokbot { .. }
            | Self::CatEars { .. }
            | Self::CatCoats { .. }
            | Self::PixelGuild { .. } => Ok(()),
        }
    }
}

/// The six translucent materials of Neha's gummy d20 engine (`gummy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum GummyMaterial {
    Raspberry,
    SeaSalt,
    Galaxy,
    Lime,
    Amber,
    Peach,
}

impl GummyMaterial {
    /// All six materials in catalogue order.
    pub const ALL: [Self; 6] = [
        Self::Raspberry,
        Self::SeaSalt,
        Self::Galaxy,
        Self::Lime,
        Self::Amber,
        Self::Peach,
    ];
}

/// The sixteen companions of the Neha Pixel Guild engine (`pixel_guild`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum PixelGuildCompanion {
    Die,
    Cat,
    Kingfisher,
    Mage,
    Botanist,
    Tinker,
    Ghost,
    Rabbit,
    Crafter,
    Bear,
    Owl,
    Dragon,
    Penguin,
    Jelly,
    Fox,
    Shroom,
}

impl PixelGuildCompanion {
    /// All sixteen companions in catalogue order (C1 through C16).
    pub const ALL: [Self; 16] = [
        Self::Die,
        Self::Cat,
        Self::Kingfisher,
        Self::Mage,
        Self::Botanist,
        Self::Tinker,
        Self::Ghost,
        Self::Rabbit,
        Self::Crafter,
        Self::Bear,
        Self::Owl,
        Self::Dragon,
        Self::Penguin,
        Self::Jelly,
        Self::Fox,
        Self::Shroom,
    ];
}

/// The two outfit variants of each Pixel Guild companion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum PixelGuildVariant {
    A,
    B,
}

impl PixelGuildVariant {
    /// Both variants in catalogue order.
    pub const ALL: [Self; 2] = [Self::A, Self::B];
}

/// The eight silhouette cats of Neha Cats Series A (`cat_ears`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum CatEarsId {
    Listen,
    Side,
    Grin,
    Wink,
    Perch,
    Hello,
    Nap,
    Wonder,
}

impl CatEarsId {
    /// All eight Series A cats in catalogue order (A1 through A8).
    pub const ALL: [Self; 8] = [
        Self::Listen,
        Self::Side,
        Self::Grin,
        Self::Wink,
        Self::Perch,
        Self::Hello,
        Self::Nap,
        Self::Wonder,
    ];
}

/// The eight illustrated cats of Neha Cats Series B (`cat_coats`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum CatCoatsId {
    Calico,
    Tuxedo,
    Marmalade,
    Siamese,
    Silver,
    Peach,
    Butter,
    Snow,
}

impl CatCoatsId {
    /// All eight Series B cats in catalogue order (B1 through B8).
    pub const ALL: [Self; 8] = [
        Self::Calico,
        Self::Tuxedo,
        Self::Marmalade,
        Self::Siamese,
        Self::Silver,
        Self::Peach,
        Self::Butter,
        Self::Snow,
    ];
}

/// The eight silhouettes of the Grok Bot avatar engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum GrokbotShape {
    Blob,
    Pebble,
    Squircle,
    Tablet,
    Wedge,
    Hex,
    Cloud,
    Teardrop,
}

impl GrokbotShape {
    /// All eight silhouettes in catalogue order.
    pub const ALL: [Self; 8] = [
        Self::Blob,
        Self::Pebble,
        Self::Squircle,
        Self::Tablet,
        Self::Wedge,
        Self::Hex,
        Self::Cloud,
        Self::Teardrop,
    ];
}

/// The gaze direction of the Grok Bot avatar engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum GrokbotGaze {
    Up,
    Left,
}

impl GrokbotGaze {
    /// Both gaze directions in catalogue order.
    pub const ALL: [Self; 2] = [Self::Up, Self::Left];
}

/// The colours a Bot's picture may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum BotPictureColour {
    Black,
    Blue,
    Brown,
    Cyan,
    Gray,
    Green,
    Magenta,
    Orange,
    Red,
    Violet,
    Yellow,
}

impl BotPictureColour {
    /// All eleven colours in catalogue order.
    pub const ALL: [Self; 11] = [
        Self::Black,
        Self::Blue,
        Self::Brown,
        Self::Cyan,
        Self::Gray,
        Self::Green,
        Self::Magenta,
        Self::Orange,
        Self::Red,
        Self::Violet,
        Self::Yellow,
    ];
}

/// The parameters of `computer_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerCreate {
    /// The Computer's name for its owner.
    pub name: String,
    /// Who may use it.
    pub sharing: ComputerSharing,
}

/// The parameters of `computer_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerUpdate {
    /// The Computer to change.
    pub computer: Id,
    /// Who may use it now; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<ComputerSharing>,
    /// A Local Computer's working directory or an SSH Computer's default
    /// remote directory; absent leaves it unchanged.
    ///
    /// A Local Computer's change is applied by its daemon on the machine, so
    /// the Space refuses it while the Computer is offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The Hosted Computer's desktop resolution after the change; absent
    /// changes only who may use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_geometry: Option<ScreenGeometry>,
}

/// A credential a create, update, or probe command carries. The Record never
/// keeps it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum SshAuthInput {
    /// A private key, with an optional passphrase.
    PrivateKey {
        /// The private key in OpenSSH or PEM form.
        private_key: String,
        /// The passphrase that decrypts the key, when it is encrypted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    /// A password.
    Password {
        /// The password that signs in.
        password: String,
    },
}

// A credential must never reach a log through a derived form, so the Debug
// output names the variant and nothing it carries.
impl std::fmt::Debug for SshAuthInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::PrivateKey { .. } => "PrivateKey",
            Self::Password { .. } => "Password",
        };
        write!(formatter, "{variant}(<redacted>)")
    }
}

impl Drop for SshAuthInput {
    fn drop(&mut self) {
        match self {
            Self::PrivateKey {
                private_key,
                passphrase,
            } => {
                private_key.zeroize();
                if let Some(passphrase) = passphrase {
                    passphrase.zeroize();
                }
            }
            Self::Password { password } => password.zeroize(),
        }
    }
}

/// The parameters of `computer_ssh_probe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshProbe {
    /// An existing SSH Computer to re-test; absent tests a new host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The host to dial.
    pub host: String,
    /// The TCP port to dial.
    pub port: u16,
    /// The account that signs in.
    pub username: String,
    /// The credential to test; absent stops after the host key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<SshAuthInput>,
    /// The host key fingerprint the caller confirmed; absent stops before
    /// credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key_fingerprint: Option<String>,
}

/// The parameters of `computer_ssh_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshCreate {
    /// The Computer's name for its owner.
    pub name: String,
    /// The host to dial.
    pub host: String,
    /// The TCP port to dial.
    pub port: u16,
    /// The account that signs in.
    pub username: String,
    /// The credential to store, sealed beside the Record.
    pub auth: SshAuthInput,
    /// The host key fingerprint the owner confirmed.
    pub host_key_fingerprint: String,
    /// The default remote directory; absent or empty uses the login directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Who may use it.
    pub sharing: ComputerSharing,
    /// Whether the Space refuses every action that runs or writes there.
    #[serde(default)]
    pub read_only: bool,
}

/// The parameters of `computer_ssh_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerSshUpdate {
    /// The Computer to change.
    pub computer: Id,
    /// Its new name; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its new host; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Its new TCP port; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Its new sign-in account; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Its new credential; absent keeps the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<SshAuthInput>,
    /// Its new host key fingerprint; absent keeps the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key_fingerprint: Option<String>,
    /// Its new default remote directory; an empty value clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Who may use it now; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharing: Option<ComputerSharing>,
    /// Whether every action that runs or writes there is refused; absent
    /// leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

/// The parameters of `bot_update`.
///
/// An update changes access one way: it replaces the grant list, or adds one
/// grant, or removes one grant, and may set full access alongside. The Space
/// applies a grant change to its current projection, so two owners' commands
/// that arrive together cannot lose one another's change. An update may also
/// rename the Bot; the Space records a rename as its own event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotUpdate {
    /// The Bot to change.
    pub bot: Id,
    /// The Computer whose file access this update changes.
    ///
    /// Absent names the Bot's Home Computer. The Bot's owner may name a
    /// Computer the Bot has a Computer Grant for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// Its new name.
    ///
    /// The Space trims it and refuses an empty name; absent leaves the name
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Bot's new picture; absent leaves it unchanged. Only the owner changes
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
    /// Whether it may write outside its Workspace fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
    /// The version of the owner's answer that allows full access.
    ///
    /// A request that turns full access on must carry the version this build
    /// states: a client written before the answer was versioned never sends
    /// it, so it cannot widen a Bot's access by asking for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access_consent: Option<u16>,
    /// The complete list of extra folders it may write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<String>>,
    /// The complete list of extra folders it may read but not write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grants: Option<Vec<String>>,
    /// One folder to add to the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_add: Option<String>,
    /// One folder to take away from the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_remove: Option<String>,
    /// One folder to add to the read-only grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grant_add: Option<String>,
    /// One folder to take away from the read-only grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grant_remove: Option<String>,
    /// The Model the Bot uses; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The Bot's thinking level; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Whether it goes back to the Space's default Model.
    ///
    /// The Space refuses a reset together with a Model: a request either
    /// chooses one or restores the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_model: bool,
    /// Whether it goes back to the Space's default thinking level.
    ///
    /// The Space refuses a reset together with a level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_thinking: bool,
    /// The Group response mode; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_mode: Option<BotResponseMode>,
    /// The retired per-Bot management flag.
    ///
    /// Space management belongs to the User's Primary Bot now; the Space
    /// refuses an update that names this field. It stays on the wire so an old
    /// client's request still deserializes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_bots: Option<bool>,
    /// Its new instructions; absent leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Whether it goes back to having no instructions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_instructions: bool,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether it goes back to having no description.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

/// How a Bot answers unaddressed Group Messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotResponseMode {
    /// Only an explicit Bot address or Bot request starts a Run.
    #[default]
    Mentions,
    /// Every unaddressed Group Message also starts a Run.
    All,
}

/// The parameters of `bot_sharing`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotSharing {
    /// The Bot to share.
    pub bot: Id,
    /// Who else may use it.
    pub access: BotAccess,
}

/// The Computer a `bot_create` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotComputer {
    /// The owner's paired Local Computer.
    Local,
    /// A new exclusive Hosted Computer.
    Hosted,
    /// One Computer the caller already owns.
    Id(Id),
}

impl Serialize for BotComputer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Local => serializer.serialize_str("local"),
            Self::Hosted => serializer.serialize_str("hosted"),
            Self::Id(id) => id.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BotComputer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "local" => Ok(Self::Local),
            "hosted" => Ok(Self::Hosted),
            _ => value
                .parse::<Id>()
                .map(Self::Id)
                .map_err(serde::de::Error::custom),
        }
    }
}

/// The parameters of `message_send`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct MessageSend {
    /// The Chat to post in.
    pub chat: Id,
    /// The Message text, empty only when the Message carries no File.
    pub text: String,
    /// The first File the Message carries, for Clients written before `files`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// Every File the Message carries, in order.
    ///
    /// The Space accepts this list and the legacy `file`; when both are given
    /// they are merged into one canonical list with `file` first. A send that
    /// names only `file` carries that single File.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Id>,
    /// The directory this run works in; absent means the Bot's Workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether the User authorizes writing in that directory for this run
    /// alone.
    ///
    /// A request that names a directory must carry `true`: a Client written
    /// before the marker existed never sends it, so the Space refuses the
    /// request instead of recording a directory as a write root the User did
    /// not name for writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_writable: Option<bool>,
    /// The User or Bot members this Message explicitly addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_bots: bool,
    /// The Message this one replies to, within the same Conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// How this Message behaves while its Bot's Run is working.
    ///
    /// Absent reads the caller's recorded preference, which is `steer` until
    /// the caller changes it. The override applies to this send alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_mode: Option<InFlightMode>,
    /// The interactive apps' latest state to carry into the Runs this send
    /// starts. It is Model context, never a visible Chat Message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_context: Vec<AppContextEntry>,
    /// The UI locale the User reads, such as `zh-CN` or `en-US`.
    ///
    /// Absent when a Client written before the field existed sends. The Space
    /// records only the locales the UI ships and ignores every other value, so
    /// the raw tag never reaches a Run or its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// The parameters of `group_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCreate {
    /// The Group's name.
    pub name: String,
    /// A one-line description of what the Group is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The initial User members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Id>,
    /// The initial Bot members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bots: Vec<Id>,
    /// Whether every User in the Space may read it.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub public: bool,
}

/// The parameters of `group_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupUpdate {
    /// The Group to change.
    pub group: Id,
    /// Its new name; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

/// One Run a Message queued or resumed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchTarget {
    /// A new Run queued behind the Bot's active Run in this Conversation.
    Queued {
        /// The Bot that works the Run.
        bot: Id,
        /// The Run.
        run: Id,
        /// The Run's place in this Conversation's queue for the Bot.
        position: u32,
        /// The normalized working directory, when the Run named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Whether this Run is queued at place 1 of its Conversation because
        /// the Bot already executes `max_concurrent_runs_per_bot` Runs in
        /// other Conversations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        busy_elsewhere: Option<bool>,
    },
    /// A Message steered a Run that was already active.
    Steered {
        /// The Bot that works the Run.
        bot: Id,
        /// The steered Run.
        run: Id,
    },
    /// A Message answered the Bot's open Question and resumed its Run.
    Answered {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The answered Question.
        question: Id,
    },
    /// A Message arrived after the Bot's Question expired and resumed its Run.
    Expired {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The expired Question.
        question: Id,
    },
}

impl DispatchTarget {
    /// The Bot that works the target Run.
    #[must_use]
    pub fn bot(&self) -> Id {
        match self {
            Self::Queued { bot, .. }
            | Self::Steered { bot, .. }
            | Self::Answered { bot, .. }
            | Self::Expired { bot, .. } => *bot,
        }
    }

    /// The target Run.
    #[must_use]
    pub fn run(&self) -> Id {
        match self {
            Self::Queued { run, .. }
            | Self::Steered { run, .. }
            | Self::Answered { run, .. }
            | Self::Expired { run, .. } => *run,
        }
    }
}

/// The immutable result of a Message send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct MessageSendResult {
    /// The recorded Message.
    pub message: Id,
    /// The Account that sent the Message.
    pub sender: Id,
    /// Every Run the Message queued or resumed.
    pub targets: Vec<DispatchTarget>,
}

/// The parameters of `search`.
///
/// A search reads only what the caller can read: the caller's own Chats, the
/// Groups the caller belongs to, and the Bots the caller may use. Another
/// User's Chats, the Vault, and a Bot's memory are never read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Search {
    /// The words to look for.
    pub query: String,
    /// Only this Chat's or Group's Messages and Files, or this Group's Canvas,
    /// when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    /// Only this Bot's Chat, and the Bot itself, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// Only Messages that carry a File.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
    /// Only what the record holds at or after this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Only what the record holds at or before this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    /// Widens each kind to older matches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub older: bool,
    /// Reads only matches older than this cursor, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<SearchCursor>,
}

/// One search kind's position in the record-cursor order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchSeqCursor {
    /// The last returned item's record cursor.
    pub seq: Seq,
    /// The last returned item's identifier.
    pub id: Id,
}

/// One search kind's position in the time order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchTimeCursor {
    /// The last returned item's time.
    pub at: Timestamp,
    /// The last returned item's identifier.
    pub id: Id,
}

/// Where one search page ended for each kind it returned.
///
/// A client passes the `next_cursor` of one answer back as `before` to read
/// older matches: each kind continues strictly after the position its group
/// ended at, so no result repeats and a crowded kind cannot starve another.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchCursor {
    /// The last Message shown, ordered by `(seq, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<SearchSeqCursor>,
    /// The last File shown, ordered by `(seq, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<SearchSeqCursor>,
    /// The last Page shown, ordered by `(updated, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub page: Option<SearchTimeCursor>,
    /// The last Bot shown, ordered by `(created, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<SearchTimeCursor>,
    /// The last Group shown, ordered by `(created, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group: Option<SearchTimeCursor>,
    /// The last Board or Board Canvas result, ordered by time then id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board: Option<SearchTimeCursor>,
    /// The last Group Canvas result, ordered by time then id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<SearchTimeCursor>,
}

/// The kind of thing a search matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    /// A Message, matched by its text.
    Message,
    /// A File, matched by its name.
    File,
    /// A Page, matched by its title.
    Page,
    /// A Bot, matched by its name.
    Bot,
    /// A Group, matched by its name.
    Group,
    /// A Board, matched by its name.
    Board,
    /// A Group or Board Canvas, matched by its content.
    Canvas,
}

/// One match, and the place to open it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResult {
    /// The Message, File, Bot, or Group that matched.
    pub id: Id,
    /// The Chat or Group the result opens in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Id>,
    /// The Message to open at, when the result is a Message or a File.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Id>,
    /// The name of a File, Bot, or Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the record says around the words that matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Who wrote it, when a User or a Bot did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// The User a Bot acted for, when a Bot wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
}

/// The matches of one kind, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchGroup {
    /// What the group holds.
    pub kind: SearchKind,
    /// The matches of this kind, newest first.
    pub results: Vec<SearchResult>,
    /// Whether older matches of this kind exist beyond `results`.
    pub more: bool,
}

/// The answer to `search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResults {
    /// The matches the search found, one group per kind, newest first.
    ///
    /// A kind the search matched nothing of has no group.
    pub groups: Vec<SearchGroup>,
    /// The cursor to pass as `before` for the next (older) page, when some
    /// group has older matches left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<SearchCursor>,
}

/// The parameters of `run_list`.
///
/// A Run is listed only when the caller acts for it and still reads its
/// Conversation. At most one of `bot`, `chat`, and `thread` narrows the list;
/// naming none lists every Run the caller acts for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunList {
    /// Only this Bot's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
    /// Only this Chat's or Group's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// Only this Thread's Runs, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Only Runs whose cursor is older than this one, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before_seq: Option<Seq>,
    /// How many Runs the page holds; 20 by default and at most 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// The answer to `run_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunListResult {
    /// The Runs, newest first.
    pub runs: Vec<RunListItem>,
    /// The cursor to pass as `before_seq` for the next page, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<Seq>,
}

/// One Run as a list or a details header reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunListItem {
    /// The Run.
    pub run: Id,
    /// The Chat or Group it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The Message that started it.
    pub message: Id,
    /// The Bot's reply Message, when it succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reply: Option<Id>,
    /// The Subagent's title, when this Run belongs to a Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// Where it came from.
    pub origin: RunOrigin,
    /// Its status.
    pub status: RunStatus,
    /// When it started, when it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// When it ended, when it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub finished_at: Option<Timestamp>,
    /// How long it worked, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u64>,
    /// The Model it used, when the Space recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// The thinking level it ran at, when the Space recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thinking: Option<ThinkingLevel>,
    /// How many external tool calls it made.
    pub action_count: u32,
    /// Whether the Provider returned reasoning for it.
    pub has_reasoning: bool,
    /// Whether its details have anything to read: a call or reasoning.
    pub has_details: bool,
    /// The tokens it used.
    pub total_tokens: u64,
    /// Recorded cost in micro-USD for this Run, when tracked in the usage ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_micro_usd: Option<u64>,
    /// Number of unpriced Model calls in this Run, when nonzero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unpriced_calls: Option<u64>,
    /// Which Provider scope served this Run, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider_scope: Option<crate::usage::ProviderScope>,
    /// Why it failed, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The parameters of `process_session_list`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionList {
    /// Only this Chat's or Group's processes, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// Only this Group Thread's processes, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// Only processes on this Computer, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
}

/// The parameters of `process_session_inspect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionInspect {
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Computer's session id.
    pub session_id: String,
    /// The stream view, or the rendered terminal screen.
    #[serde(default)]
    pub view: ProcessSessionView,
}

/// The parameters of `process_session_stop`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionStop {
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Computer's session id.
    pub session_id: String,
}

/// Whether one background process still runs or has ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSessionStatus {
    /// The process is running.
    #[default]
    Running,
    /// The process ended.
    Exited,
}

/// Which answer an inspection asks the Computer for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSessionView {
    /// The raw stdout and stderr streams.
    #[default]
    Stream,
    /// The rendered terminal screen.
    Screen,
}

/// One background process as the list reports it.
///
/// A process the caller may inspect carries its Conversation, label, command,
/// and working directory. A Computer's owner sees only the resource line for
/// another User's process: those fields are absent, never empty strings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionItem {
    /// The Computer's session id.
    pub session_id: String,
    /// The Computer that runs the session.
    pub computer: Id,
    /// The Bot whose access authorized it.
    pub bot: Id,
    /// Whether it still runs.
    pub status: ProcessSessionStatus,
    /// When it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Its exit code, when it ended normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the caller may read the terminal.
    pub can_inspect: bool,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The Chat or Group it belongs to, when the caller may inspect it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chat: Option<Id>,
    /// The Group Thread it belongs to, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The label its starter gave, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// The scrubbed command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// Its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// Whether it runs a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pty: Option<bool>,
    /// Whether a silence watch is armed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub watch_armed: Option<bool>,
}

/// The list answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionListResult {
    /// The processes the caller may see.
    pub sessions: Vec<ProcessSessionItem>,
}

/// One rendered terminal screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionScreen {
    /// The screen's width in cells.
    pub columns: u16,
    /// The screen's height in rows.
    pub rows: u16,
    /// The zero-based row the cursor sits on.
    pub cursor_row: u16,
    /// The zero-based column the cursor sits on.
    pub cursor_col: u16,
    /// The rendered logical lines.
    pub content: String,
}

/// One raw stream page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionStream {
    /// The text the Computer answered.
    pub text: String,
    /// The first stdout byte this page starts at.
    pub stdout_cursor: u64,
    /// The first stdout byte the next read starts at.
    pub next_stdout_cursor: u64,
    /// Bytes the Computer dropped before this page.
    pub lost_bytes: u64,
    /// Whether the retained output ended here.
    pub at_end: bool,
}

/// The stop answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionStopResult {
    /// The Computer's session id.
    pub session_id: String,
    /// Whether the caller may treat it as stopping.
    pub stopped: bool,
}

/// The inspect answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProcessSessionSnapshot {
    /// The Computer's session id.
    pub session_id: String,
    /// The Computer that runs it.
    pub computer: Id,
    /// The Bot whose access authorized it.
    pub bot: Id,
    /// Whether it still runs.
    pub status: ProcessSessionStatus,
    /// Whether it runs a terminal.
    pub pty: bool,
    /// Whether the caller may stop it.
    pub can_stop: bool,
    /// The label its starter gave, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
    /// The scrubbed command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// Its working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// When it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Its exit code, when it ended normally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// The rendered screen, when the caller asked for it and the session has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen: Option<ProcessSessionScreen>,
    /// The raw stream page, when the caller asked for the streams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stream: Option<ProcessSessionStream>,
}

/// The parameters of `run_trace`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunTrace {
    /// The Run.
    pub run: Id,
    /// The step a page starts at, or ends at when reading backward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step_cursor: Option<u32>,
    /// The call of `step_cursor`'s Step that bounds the page, when the Step is
    /// too large for one page. A forward page starts at this call; a backward
    /// page lists the calls before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action_cursor: Option<u32>,
    /// Which way the page reads from `step_cursor`; forward by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub direction: Option<TraceDirection>,
    /// How many steps the page holds; 20 by default and at most 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// Whether the page includes the tools a reader does not act with.
    ///
    /// It is for the CLI's raw view; a client reads an external call's trace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_internal: bool,
}

/// Which way `run_trace` reads steps from its cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum TraceDirection {
    /// Reads the steps at and after the cursor, oldest first.
    Forward,
    /// Reads the steps at and before the cursor, oldest first.
    Backward,
}

/// The answer to `run_trace`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunTraceResult {
    /// The Run's header.
    pub run: RunListItem,
    /// The Run's whole token usage, when it reported any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<Usage>,
    /// Its queue position, while it waits for the Bot to finish earlier work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position: Option<u32>,
    /// The approval it waits on, while that approval is undecided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approval: Option<Id>,
    /// The Question it waits on, while that Question is undecided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub question: Option<Id>,
    /// The directory the Run works in, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// The steps the page holds, oldest first.
    pub steps: Vec<TraceStep>,
    /// Whether steps older than the page exist.
    pub has_earlier: bool,
    /// Whether steps newer than the page exist.
    pub has_later: bool,
    /// The call to continue from when the page cut a Step.
    ///
    /// A forward page continues at this call; a backward page continues before
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_action_cursor: Option<u32>,
    /// The Subagent Runs this Run spawned, when it is a main Run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<RunListItem>,
}

/// One step of a Run's trace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceStep {
    /// The step number, starting at one.
    pub step: u32,
    /// How many of the Step's external calls this page omits.
    pub omitted_actions: u32,
    /// The usage the Model reported, when it reported any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<Usage>,
    /// The reasoning the Provider returned, when it returned any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<TraceReasoning>,
    /// The external tool calls the step requested.
    pub actions: Vec<TraceAction>,
}

/// The reasoning one step carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceReasoning {
    /// Whether the Provider returned normalized text.
    pub provided: bool,
    /// Whether the Provider returned the reasoning redacted.
    pub redacted: bool,
    /// The first non-empty words, for the folded row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preview: Option<String>,
    /// The text, when it fits the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// Whether `text` carries the whole stored text.
    pub inlined: bool,
    /// How many bytes the stored text holds.
    pub bytes: u64,
    /// How many bytes the Space dropped when it stored the text.
    pub omitted_bytes: u64,
}

/// One merged tool call of a step.
///
/// A call's start and its result are one entry; an unfinished call reports
/// `unknown` until its result arrives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceAction {
    /// The action.
    pub action: Id,
    /// The Computer the action ran on, when it is a Computer action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// The tool's name.
    pub tool: String,
    /// The MCP server that owns the tool, when one does. A client names an
    /// external tool by its own name and a built-in one in its own language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// How it ended; unknown until it finishes.
    pub status: ActionStatus,
    /// Whether this action is still executing (no `ActionFinished` recorded yet
    /// while its Run is active). Omitted once the action or Run ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub in_progress: Option<bool>,
    /// The one-line summary of the call: a scrubbed intent phrase when the
    /// Model supplied one, otherwise a deterministic rule or the tool name.
    pub summary: String,
    /// A short deterministic result cue, such as a non-zero shell exit code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// The call's input.
    pub arguments: TraceText,
    /// The call's result.
    pub output: TraceText,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// The process exit code a `shell` call returned, when it returned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the stored output dropped bytes.
    pub truncated: bool,
    /// How many bytes the stored output dropped.
    pub omitted_bytes: u64,
    /// The SHA-256 of the picture the call made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
}

/// One text field of a trace entry, inlined only when it fits the page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct TraceText {
    /// The text, when it fits the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// Whether `text` carries the whole stored text.
    pub inlined: bool,
    /// How many bytes the stored text holds.
    pub bytes: u64,
}

/// The parameters of `run_item_detail`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunItemDetail {
    /// The Run.
    pub run: Id,
    /// The step or action to read.
    pub target: RunItemTarget,
}

/// One entry of a Run's trace to read in full.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunItemTarget {
    /// One step's reasoning.
    Step {
        /// The step number.
        step: u32,
    },
    /// One action's full input and result.
    Action {
        /// The action.
        action: Id,
    },
}

/// The answer to `run_item_detail`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunItemDetailResult {
    /// The Run.
    pub run: Id,
    /// The reasoning, when the target names a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reasoning: Option<StepReasoningDetail>,
    /// The action, when the target names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action: Option<ActionDetail>,
}

/// One step's full reasoning text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct StepReasoningDetail {
    /// The step number.
    pub step: u32,
    /// Whether the Provider returned normalized text.
    pub provided: bool,
    /// Whether the Provider returned the reasoning redacted.
    pub redacted: bool,
    /// The text, when the Provider returned any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// How many bytes the Space dropped when it stored the text.
    pub omitted_bytes: u64,
}

/// One action's full input and result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ActionDetail {
    /// The action.
    pub action: Id,
    /// The tool's name.
    pub tool: String,
    /// The call's input.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The call's result.
    pub output: String,
    /// The failure, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// The process exit code a `shell` call returned, when it returned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i32>,
    /// Whether the stored output dropped bytes.
    pub truncated: bool,
    /// How many bytes the stored output dropped.
    pub omitted_bytes: u64,
    /// The SHA-256 of the picture the call made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<String>,
}

/// The detail one Bot reply holds, for the entry that opens it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummary {
    /// The Run.
    pub run: Id,
    /// How many external tool calls it made.
    pub action_count: u32,
    /// Whether the Provider returned reasoning for it.
    pub has_reasoning: bool,
    /// Whether its details have anything to read: a call or reasoning.
    pub has_details: bool,
    /// A bounded sample of the calls of a finished Run, oldest first, so the
    /// reply can list what it did without a trace read. An unfinished Run
    /// carries none, and a record from before this field carries none either.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<RunSummaryAction>,
    /// Every call of a finished Run, grouped by tool and path, so the folded
    /// line's counts describe all of them even when `actions` is a sample.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action_counts: Vec<RunSummaryActionCount>,
    /// Bots this reply created for its reader. These are results, not a sample
    /// of external calls; their names and pictures come from the current roster.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_bots: Vec<RunCreatedBot>,
    /// How long a finished Run with visible calls took, in milliseconds, when
    /// both endpoints are recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u64>,
    /// How many visible calls of a finished Run failed or timed out, when any
    /// did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed_count: Option<u32>,
}

/// A successful creation can be followed by a separate instructions write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunCreatedBot {
    /// The new Bot, never a name guessed from the Model's text.
    pub bot: Id,
    /// The Run tried to set working instructions but did not save them.
    pub instructions_failed: bool,
}

/// One tool-and-path group of the calls a finished Run made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummaryActionCount {
    /// The tool identifier the Space recorded.
    pub tool: String,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The path a file tool reached, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// How many calls the Run made to this tool and path.
    pub count: u32,
}

/// One external call a finished Run made, as the reply's folded line names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct RunSummaryAction {
    /// The tool identifier the Space recorded.
    pub tool: String,
    /// The MCP server that owns the tool, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The path a file tool reached, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    /// How the call ended, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<ActionStatus>,
    /// A concise one-line summary of the call, from its scrubbed intent
    /// phrase or a deterministic rule; never raw JSON arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    /// A short deterministic result cue, such as a non-zero shell exit code
    /// or a built-in count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub result_hint: Option<String>,
    /// A concise one-line error message when the call failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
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

#[cfg(test)]
mod tests;

/// One File as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct FileSummary {
    /// The File.
    pub id: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Its name.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its lowercase hex SHA-256.
    pub sha256: String,
    /// Who sent it.
    pub author: Author,
    /// The User a Bot acted for, when a Bot sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    pub at: Timestamp,
    /// The cursor of the event that recorded it.
    pub seq: Seq,
}

/// One Page as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageView {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// The User who owns it and controls its sharing.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Its current title.
    pub title: String,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether ownership moved here after the previous owner left the Space.
    #[serde(default)]
    pub read_only: bool,
    /// Its current content version.
    pub current_version: u32,
    /// The current version's media type.
    pub media_type: String,
    /// The current version's size in bytes.
    pub size: u64,
    /// The current version's lowercase hex SHA-256.
    pub sha256: String,
    /// When the record first held it.
    pub created: Timestamp,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
    /// The cursor of the latest event that changed it.
    pub seq: Seq,
    /// The owner's active public read-only link, when one exists.
    ///
    /// Only the owner's `page_show` fills this; every other reader sees it
    /// omitted. The URL is derived from the origin the deployment configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public_link: Option<PagePublicLinkView>,
}

/// One Page's active public read-only link as its owner reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PagePublicLinkView {
    /// The complete public URL the owner can copy or encode as a QR code.
    pub url: String,
    /// When the link was enabled.
    pub enabled_at: Timestamp,
}

/// One Page as a Library row reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageSummary {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// Its current title.
    pub title: String,
    /// Its current content version.
    pub current_version: u32,
    /// The User who owns it.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether the viewer is not its owner.
    pub shared: bool,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
}

/// One Bot's Library: the Pages it hosts and the Files it delivered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageLibraryView {
    /// The Bot whose Library this is.
    pub bot: Id,
    /// The Pages the caller may read.
    pub pages: Vec<PageSummary>,
    /// The Files the Bot delivered in Chats the caller may read.
    pub files: Vec<FileSummary>,
    /// The caller's pins among the currently readable Pages and Files.
    #[serde(default)]
    pub pins: Vec<LibraryPinKey>,
}

/// The position of one Page in a Board Library's regular Page list.
///
/// The cursor names the last Page the previous page returned, in the
/// `updated DESC, page_id DESC` order the Board Library reads, so the next
/// page continues with older Pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct LibraryPageCursor {
    /// The last returned Page's update time.
    pub updated: Timestamp,
    /// The last returned Page's identifier.
    pub page: Id,
}

/// What kind of Library item a pin names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum LibraryPinKind {
    /// A File.
    File,
    /// A Page.
    Page,
}

impl LibraryPinKind {
    /// Returns the wire and stored slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Page => "page",
        }
    }
}

/// One pinned File or Page in a Library scope.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct LibraryPinKey {
    /// Whether the item is a File or a Page.
    pub item_kind: LibraryPinKind,
    /// The pinned File or Page.
    pub item_id: Id,
}

/// Which audience a `usage_summary` query aggregates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsageQueryScope {
    /// The signed-in User's own calls across Personal, Space, and Deployment Models.
    #[default]
    Me,
    /// All Space-provided calls (Space and Deployment Models; excludes Personal).
    Space,
}

/// Preset time window for usage reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum UsagePeriod {
    /// Current UTC calendar day.
    Today,
    /// Trailing 7 days (168 hours).
    Days7,
    /// Current UTC calendar month.
    #[default]
    Month,
    /// Trailing 30 days.
    Days30,
    /// Every retained ledger row.
    All,
}

/// The parameters of `usage_summary`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct UsageSummaryRequest {
    /// Whether to aggregate the caller's own usage or Space-provided usage.
    #[serde(default)]
    pub scope: UsageQueryScope,
    /// The time window to aggregate.
    #[serde(default)]
    pub period: UsagePeriod,
    /// Which usage families to aggregate.
    #[serde(default, skip_serializing_if = "crate::usage::UsageKindFilter::is_all")]
    pub kind: crate::usage::UsageKindFilter,
    /// Optional Bot filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<Id>,
}

/// How one Member's monthly Space-provided spending limit is configured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(rename_all = "snake_case")]
pub enum MemberQuotaMode {
    /// Inherits the Space's default monthly limit.
    #[default]
    Default,
    /// Explicitly exempt from monthly Space-provided spending limits.
    Unlimited,
    /// Uses an explicit per-Member monthly limit (including `$0` to disallow).
    Custom,
}

/// One User's current-month Space-provided quota status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct MemberQuotaStatus {
    /// Active UTC billing month (`YYYY-MM`).
    pub month_key: String,
    /// Current-month spend on Space-provided Models in micro-USD.
    pub spent_micro_usd: u64,
    /// Effective monthly limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit_micro_usd: Option<u64>,
    /// How this limit was resolved.
    pub mode: MemberQuotaMode,
    /// Next UTC monthly reset timestamp.
    pub resets_at: Timestamp,
    /// True when a finite positive limit has less than 20% remaining.
    pub low_quota: bool,
    /// True when `limit_micro_usd` is finite and `spent_micro_usd >= limit`.
    pub exhausted: bool,
}

/// One Space's Deployment hosted credit balance summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct SpaceCreditSummary {
    /// Total granted Deployment credit in micro-USD.
    pub granted_micro_usd: u64,
    /// Total consumed Deployment spend in micro-USD.
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute in micro-USD.
    #[serde(default)]
    pub compute_spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Models in micro-USD.
    #[serde(default)]
    pub model_spent_micro_usd: u64,
    /// Remaining Deployment credit in micro-USD (`granted.saturating_sub(spent)`).
    pub remaining_micro_usd: u64,
    /// True when the Operator suspended this Space's hosted access.
    pub suspended: bool,
    /// True when the Operator globally paused hosted Models.
    pub global_paused: bool,
    /// True when granted > 0 and remaining is below 20% of granted.
    pub low_credit: bool,
    /// True when remaining is zero, suspended, or globally paused.
    pub exhausted: bool,
}

/// The answer to `quota_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct QuotaStatusResult {
    /// The caller's current-month Space quota status.
    pub member: MemberQuotaStatus,
    /// The Space's Deployment hosted credit balance, when Deployment hosting is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<SpaceCreditSummary>,
    /// Whether the Space allows Members to configure Personal Providers.
    #[serde(default)]
    pub allow_personal_providers: bool,
    /// Whether the Operator paused Hosted Compute deployment-wide.
    #[serde(default)]
    pub hosted_compute_paused: bool,
}

/// Daily aggregated spend and token point for trend charts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct DailyUsagePoint {
    /// UTC calendar day (`YYYY-MM-DD`).
    pub day: String,
    /// Total cost on this day in micro-USD.
    pub cost_micro_usd: u64,
    /// Personal Provider cost on this day in micro-USD.
    pub personal_cost_micro_usd: u64,
    /// Space Provider cost on this day in micro-USD.
    pub space_cost_micro_usd: u64,
    /// Deployment Provider cost on this day in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Hosted Compute cost on this day in micro-USD.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Billed Hosted Compute seconds on this day.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Total budgeted tokens on this day.
    pub tokens: u64,
    /// Number of recorded Model calls on this day.
    pub calls: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Usage aggregated by Provider scope and Model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct ModelUsageRow {
    /// Which Provider scope served these calls.
    pub provider_scope: crate::usage::ProviderScope,
    /// Provider identifier captured with the calls, when the caller may see it.
    ///
    /// A deleted Provider keeps its snapshot label here without exposing the
    /// identifier, and a Personal Provider is only named to its owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider_id: Option<Id>,
    /// Provider display label captured with the calls.
    pub provider_name: String,
    /// Model identifier captured with the calls.
    pub model_name: String,
    /// Number of recorded Model calls.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Count of calls lacking pricing.
    pub unpriced_calls: u64,
}

/// Usage aggregated by Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct BotUsageRow {
    /// Bot identifier, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot_id: Option<Id>,
    /// Current Bot name, or snapshotted name when deleted.
    pub bot_name: String,
    /// Whether the Bot no longer exists in the Space.
    pub deleted: bool,
    /// Distinct Run count.
    pub runs: u64,
    /// Total Model call count.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Usage aggregated by call kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct OriginUsageRow {
    /// Call kind (`chat`, `group`, `automation`, `board_task`, `subagent`, `compaction`).
    pub kind: crate::usage::UsageCallKind,
    /// Total Model call count.
    pub calls: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
}

/// Space-provided usage and quota state for one Space Member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct MemberUsageRow {
    /// Member identifier.
    pub user_id: Id,
    /// Member display name.
    pub display_name: String,
    /// Member Space role.
    pub role: crate::role::Role,
    /// Whether this User is no longer a Space Member (`Some(true)`).
    ///
    /// Absent for a current Member and when an older server answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub former: Option<bool>,
    /// Current-month Space-provided spend in micro-USD (used for quota enforcement).
    pub month_spent_micro_usd: u64,
    /// Selected-period Space-provided spend in micro-USD.
    pub period_spent_micro_usd: u64,
    /// Selected-period Space-owned Provider spend in micro-USD.
    pub space_cost_micro_usd: u64,
    /// Selected-period Deployment hosted Provider spend in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Selected-period Hosted Compute spend charged to this Member in micro-USD.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Selected-period Hosted Compute billed seconds owned by this Member.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Selected-period Hosted Compute sessions owned by this Member.
    #[serde(default)]
    pub compute_sessions: u64,
    /// Selected-period normalized token totals on Space-provided Models.
    pub usage: crate::usage::Usage,
    /// Selected-period call count on Space-provided Models.
    pub calls: u64,
    /// Selected-period calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
    /// Quota override mode (`default`, `unlimited`, `custom`).
    pub mode: MemberQuotaMode,
    /// Effective monthly limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effective_limit_micro_usd: Option<u64>,
    /// Whether this Member has reached their effective monthly limit.
    pub exhausted: bool,
}

/// One Space Model that lacks pricing while Member quotas are active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct UnpricedModelHint {
    /// Model identifier.
    pub model_id: Id,
    /// Provider identifier.
    pub provider_id: Id,
    /// Provider display label.
    pub provider_name: String,
    /// Model identifier string.
    pub model_name: String,
}

/// The answer to `usage_summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct UsageSummaryResult {
    /// Query scope (`me` or `space`).
    pub scope: UsageQueryScope,
    /// Selected time period.
    pub period: UsagePeriod,
    /// Total cost in micro-USD for this query scope and period.
    pub total_cost_micro_usd: u64,
    /// Model cost in micro-USD for this query scope and period.
    #[serde(default)]
    pub model_cost_micro_usd: u64,
    /// Hosted Compute cost in micro-USD for this query scope and period.
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    /// Billed Hosted Compute seconds for this query scope and period.
    #[serde(default)]
    pub compute_seconds: u64,
    /// Distinct Hosted Compute sessions for this query scope and period.
    #[serde(default)]
    pub compute_sessions: u64,
    /// The Space's effective Hosted Compute hourly rate in micro-USD (`0` = Free).
    #[serde(default)]
    pub compute_rate_micro_usd_per_hour: u64,
    /// Whether the Operator paused Hosted Compute deployment-wide.
    #[serde(default)]
    pub hosted_compute_paused: bool,
    /// Total prompt cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Normalized token totals.
    pub usage: crate::usage::Usage,
    /// Distinct Run count.
    pub run_count: u64,
    /// Total recorded Model call count.
    pub call_count: u64,
    /// Calls that lacked pricing and contributed zero cost.
    pub unpriced_calls: u64,
    /// Cost from Space-provided Models (Space + Deployment) in micro-USD.
    pub space_provided_cost_micro_usd: u64,
    /// Cost from Space-owned Providers in micro-USD.
    pub space_owned_cost_micro_usd: u64,
    /// Cost from Deployment hosted Providers in micro-USD.
    pub deployment_cost_micro_usd: u64,
    /// Cost from Personal Providers in micro-USD (always 0 for `space` scope).
    pub personal_cost_micro_usd: u64,
    /// Daily trend points, oldest first.
    pub daily: Vec<DailyUsagePoint>,
    /// Breakdown by Provider scope and Model, highest cost first.
    pub by_model: Vec<ModelUsageRow>,
    /// Breakdown by Bot, highest cost first.
    pub by_bot: Vec<BotUsageRow>,
    /// Breakdown by call kind.
    pub by_origin: Vec<OriginUsageRow>,
    /// Breakdown by Computer, highest cost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_computer: Vec<crate::usage::ComputerUsageRow>,
    /// Breakdown by Member (populated for `space` scope).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_member: Vec<MemberUsageRow>,
    /// Space Models lacking pricing (populated for `space` scope).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_space_models: Vec<UnpricedModelHint>,
    /// Caller's current-month Space quota status (populated for `me` scope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub my_quota: Option<MemberQuotaStatus>,
    /// Space Deployment credit balance, when active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<SpaceCreditSummary>,
}

/// The answer to `space_quota_get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
pub struct SpaceQuotaGetResult {
    /// Active UTC billing month (`YYYY-MM`).
    pub month_key: String,
    /// Next UTC monthly reset timestamp.
    pub resets_at: Timestamp,
    /// Space default monthly Member limit in micro-USD, or `None` when unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_monthly_limit_micro_usd: Option<u64>,
    /// Every current Space Member with their current-month spend and effective limit.
    pub members: Vec<MemberUsageRow>,
    /// Space Models lacking pricing (warning when a quota is configured).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_space_models: Vec<UnpricedModelHint>,
    /// Space Deployment credit balance, when active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_credit: Option<SpaceCreditSummary>,
}

/// The parameters of `space_quota_default_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotaDefaultSet {
    /// Default monthly limit in micro-USD, or `None` to remove the default cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub monthly_limit_micro_usd: Option<u64>,
}

/// The parameters of `space_quota_member_set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "usage.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotaMemberSet {
    /// The Member whose override to update.
    pub user: Id,
    /// Target mode: `default` (clear override), `unlimited`, or `custom`.
    pub mode: MemberQuotaMode,
    /// Monthly limit in micro-USD; required when `mode == custom`, absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub monthly_limit_micro_usd: Option<u64>,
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
mod protocol_version_tests {
    use super::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, protocol_version_supported};

    #[test]
    fn this_build_speaks_protocol_forty_two_and_still_serves_thirty_three() {
        // Bumping the window is a deliberate release step: pin both ends so a
        // new command or closed-enum value cannot ship without the handshake
        // gate that protects older Spaces and older clients.
        assert_eq!(PROTOCOL_VERSION, 44);
        assert_eq!(MIN_PROTOCOL_VERSION, 33);
    }

    #[test]
    fn a_protocol_window_accepts_its_bounds_and_refuses_what_surrounds_them() {
        // The bounds are arguments, so the mechanism stays proven for the
        // wider window a later release ships once the previous reader can
        // read its payloads.
        assert!(protocol_version_supported(27, 27, 28));
        assert!(protocol_version_supported(28, 27, 28));
        assert!(!protocol_version_supported(26, 27, 28));
        assert!(!protocol_version_supported(29, 27, 28));

        // This build ships a closed window: version 30 added the closed
        // `SshAction` approval reason, so 29 must not be accepted.
        assert!(protocol_version_supported(
            MIN_PROTOCOL_VERSION,
            MIN_PROTOCOL_VERSION,
            PROTOCOL_VERSION
        ));
        assert!(protocol_version_supported(
            PROTOCOL_VERSION,
            MIN_PROTOCOL_VERSION,
            PROTOCOL_VERSION
        ));
        assert!(!protocol_version_supported(
            MIN_PROTOCOL_VERSION - 1,
            MIN_PROTOCOL_VERSION,
            PROTOCOL_VERSION
        ));
    }
}
