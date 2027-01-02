//! Projected Space views exported on the command surface and WebSocket stream.
//!
//! These read models are the wire contract the record projection produces;
//! `neha-space-api` re-exports them on its state module.

use std::collections::HashMap;

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::{
    ActionStatus, ApprovalReason, ApprovalScope, Author, AutomationOutcome, AutomationTrigger,
    BotAccess, CardData, Caution, ComputerSharing, ControlAnswer, GroupBotSubscription,
    GroupMemberRef, GroupRole, PlanEntry, QuestionDecision, QuestionInput, RuleEffect,
    RunWaitReason, ScreenGeometry,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::Usage;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use neha::record::{PlatformPermission, RunStatus};
pub use neha::ssh::SshStatus;

/// The speech role a Model serves, when its name and its Provider's protocol
/// both say voice works.
///
/// This is the single rule the projections share: a replay reads the recorded
/// protocol, and a hydrated Hot table reads the projected one, so the two can
/// never disagree. A Model named like a transcriber under a protocol that
/// serves no speech endpoint reports no role — a Settings page must not offer
/// voice the routes would refuse.
#[must_use]
pub fn speech_role_of(
    name: &str,
    protocol: Option<neha::surface::ProviderProtocol>,
) -> Option<neha::model::SpeechRole> {
    let role = neha::model::speech_role_for_name(name)?;
    protocol
        .is_some_and(neha::surface::ProviderProtocol::serves_speech)
        .then_some(role)
}

/// The speech role a recorded Model serves, preferring an explicit role over
/// the name classifier.
///
/// `overrides.speech` is the sparse Admin choice; `field_sources.speech` keeps
/// the resolved role and its layer for records written before or without the
/// override. Older records omit both and fall back to the name and protocol.
/// A voice role is always gated by the Provider's current protocol, so replay
/// and hydration agree after a protocol change.
#[must_use]
pub fn speech_role_of_recorded(
    name: &str,
    protocol: Option<neha::surface::ProviderProtocol>,
    overrides: Option<&neha::surface::ModelOverrides>,
    field_sources: Option<&neha::surface::ModelFieldSources>,
) -> Option<neha::model::SpeechRole> {
    let protocol = protocol.filter(|protocol| protocol.serves_speech())?;
    if neha::model::realtime_dialog_kind_for_name(name).is_some() {
        return None;
    }
    if let Some(role) = overrides.and_then(|overrides| overrides.speech) {
        return Some(role);
    }
    if let Some(source) = field_sources.and_then(|sources| sources.speech.as_ref()) {
        match source.source.as_str() {
            "name" | "legacy" => return speech_role_of(name, Some(protocol)),
            "custom" | "catalog" | "discovered" => {
                if let Some(role) = source.role {
                    return Some(role);
                }
            }
            _ => {}
        }
    }
    speech_role_of(name, Some(protocol))
}

/// The native realtime dialog dialect a recorded Model names under its
/// Provider's current protocol.
///
/// Like the speech role, this is derived rather than persisted: an old record
/// gains the capability when the name and protocol imply it, and a protocol
/// without speech endpoints carries none.
#[must_use]
pub fn realtime_dialog_of(
    name: &str,
    protocol: Option<neha::surface::ProviderProtocol>,
) -> Option<neha::model::RealtimeDialogKind> {
    let kind = neha::model::realtime_dialog_kind_for_name(name)?;
    protocol
        .is_some_and(neha::surface::ProviderProtocol::serves_speech)
        .then_some(kind)
}
/// A File, as the projection holds it and a client reads it.
pub use neha::surface::FileSummary as FileView;
/// A Page, as the projection holds it and a client reads it.
pub use neha::surface::{PageSummary as PageSummaryView, PageView};

/// A person in the Space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct UserView {
    /// The account identifier.
    pub id: Id,
    /// The display name.
    pub display_name: String,
    /// The role the User holds in this Space.
    pub role: neha::role::Role,
    /// Whether the User turned on an Authenticator, which a sign-in asks
    /// for after the password.
    #[serde(default)]
    pub authenticator: bool,
}

impl UserView {
    /// Whether this User administers the Space.
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        self.role.administers()
    }
}

/// A Provider connected to the Space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ProviderView {
    /// The Provider identifier.
    pub id: Id,
    /// The protocol it speaks.
    pub protocol: String,
    /// Its base address.
    pub base_url: String,
    /// The catalog vendor it came from, when it had a preset.
    #[serde(default)]
    pub vendor: Option<String>,
    /// A catalog vendor whose metadata its custom Models inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// The friendly name an Admin gave it, when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the Provider is paused. Absent means enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// How it learned its Models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_mode: Option<neha::surface::ProviderDiscoveryMode>,
    /// The User who owns this Provider when it is a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
    /// Who owns and pays for this Provider (`personal`, `space`, or `deployment`).
    #[serde(default)]
    pub scope: neha::usage::ProviderScope,
}

/// A Model the Space offers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ModelView {
    /// The Model identifier.
    pub id: Id,
    /// The Provider that offers it.
    pub provider: Id,
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think before it answers.
    pub thinks: bool,
    /// Whether it can call tools.
    #[serde(default = "true_capability")]
    pub tools: bool,
    /// The value each thinking level sends to the Provider API, when the
    /// record holds a mapping.
    ///
    /// A legacy record is resolved on replay, so this is filled whenever the
    /// Model can think. A reader that does not know the field still reads
    /// `thinking_levels` below.
    #[serde(default)]
    pub thinking: Option<neha::surface::Thinking>,
    /// The accepted thinking levels for a reader written before `thinking`.
    ///
    /// Empty means every level to such a reader, so it is filled only when the
    /// mapping does not accept every one of the old levels.
    #[serde(default)]
    pub thinking_levels: Vec<neha::surface::ThinkingLevel>,
    /// Where the values came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<neha::surface::ModelSource>,
    /// The fields an Admin stated instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<neha::surface::ModelOverrides>,
    /// The metadata's human-readable name, when it differs from `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The metadata's lifecycle status, such as `deprecated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The metadata's release date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    /// The speech role this Model serves, when it is a speech-to-text or
    /// text-to-speech Model rather than a conversational one.
    ///
    /// The projection prefers an explicit role from the Model's override or
    /// its persisted field sources, then falls back to the name classifier,
    /// always gated by the Provider's protocol. `None` means the Model is not
    /// a speech Model, which is also how a reader written before the field
    /// reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub speech: Option<neha::model::SpeechRole>,
    /// The native realtime dialog dialect this Model serves under its
    /// Provider's protocol, when it is a full-duplex realtime Model.
    ///
    /// Derived from the Model name and protocol, never persisted; old records
    /// and readers without the field read `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub realtime: Option<neha::model::RealtimeDialogKind>,
    /// Whether at least one capability uses the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from, when the record knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_sources: Option<neha::surface::ModelFieldSources>,
    /// Resolved per-million-token pricing in micro-USD, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<neha::usage::ModelPricing>,
    /// Who owns and pays for the Provider supplying this Model.
    #[serde(default)]
    pub scope: neha::usage::ProviderScope,
    /// Whether it is the Space's default.
    pub is_default: bool,
}

impl ModelView {
    /// Whether this Model is voice-only and must stay out of chat defaults and
    /// STT/TTS candidate lists.
    #[must_use]
    pub fn is_voice_only(&self) -> bool {
        neha::model::is_voice_only_model(self.speech, self.realtime)
    }

    /// Whether `max_output` came from an authoritative source (an explicit
    /// override, catalog metadata, endpoint discovery, or a legacy record)
    /// rather than the conservative fallback.
    ///
    /// When `false`, protocols where the output cap parameter is optional omit
    /// it on the wire so unknown Models keep their native ceiling instead of
    /// being cut at a guessed default.
    #[must_use]
    pub fn max_output_stated(&self) -> bool {
        if self
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.max_output)
            .is_some()
        {
            return true;
        }
        if let Some(sources) = &self.field_sources {
            return sources.max_output != "fallback";
        }
        !matches!(self.source, Some(neha::surface::ModelSource::Fallback))
    }
}

/// Models recorded before tools were a capability could call them.
const fn true_capability() -> bool {
    true
}

/// Records written before a Bot carried its creation time read as old.
fn unix_epoch() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

/// Records written before Run usage carried a cursor read as unchanged.
const fn seq_zero() -> Seq {
    Seq::ZERO
}

/// The thinking levels a record written before `off` existed knows.
///
/// Such a record accepts only these five; replaying it must never add `off`,
/// which that record never named.
pub const LEGACY_THINKING_LEVELS: [neha::surface::ThinkingLevel; 5] = [
    neha::surface::ThinkingLevel::Minimal,
    neha::surface::ThinkingLevel::Low,
    neha::surface::ThinkingLevel::Medium,
    neha::surface::ThinkingLevel::High,
    neha::surface::ThinkingLevel::Max,
];

impl ModelView {
    /// The thinking levels this Model accepts, cheapest first.
    ///
    /// A Model that cannot think accepts none. A Model with a mapping accepts
    /// exactly the levels it lists; a record written before mappings existed
    /// falls back to its legacy list, or to the five levels of its time when it
    /// lists none.
    #[must_use]
    pub fn accepted_thinking(&self) -> Vec<neha::surface::ThinkingLevel> {
        if !self.thinks {
            return Vec::new();
        }
        let mut levels = if let Some(thinking) = &self.thinking {
            thinking.levels()
        } else if self.thinking_levels.is_empty() {
            LEGACY_THINKING_LEVELS.to_vec()
        } else {
            self.thinking_levels.clone()
        };
        // The old levels keep their order; sorting keeps the cheapest first and
        // makes the closest-level choice prefer the cheaper of two ties.
        levels.sort_unstable();
        levels.dedup();
        levels
    }
}

/// Keeps a field optional in the client type while it always serializes.
///
/// `granted_computers` is optional for readers written before it existed, but
/// the command surface has always answered `[]` for a Bot with no grants.
fn never_skip_serializing<T>(_: &T) -> bool {
    false
}

/// A Bot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotView {
    /// The Bot identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Who else may use it.
    ///
    /// A reader that predates the field reads a Bot as its owner's alone.
    #[serde(default)]
    pub access: BotAccess,
    /// The retired per-Bot management flag, kept for historical records.
    ///
    /// It never grants Space management: that follows the owner's Primary Bot.
    #[serde(default)]
    pub manage_bots: bool,
    /// Its name.
    pub name: String,
    /// A one-line description of what it does; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The starter prompts shown on its empty Chat; absent means none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starter_prompts: Vec<String>,
    /// The lasting instructions its owner gave it; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// The folder name it locks inside its Computer's Workspace; absent for a
    /// Bot recorded before names were locked, which keeps using its own id.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "workspace_dir"
    )]
    pub working_dir: Option<String>,
    /// Its Computer.
    pub computer: Id,
    /// Its Chat with the owner.
    pub chat: Id,
    /// When the record created it.
    ///
    /// A reader that predates the field ignores it; a search names it as the
    /// time a Bot matched.
    #[serde(default = "unix_epoch")]
    pub created: Timestamp,
    /// Whether it may write outside its Workspace fence.
    #[serde(default)]
    pub full_access: bool,
    /// Extra folders outside its Workspace it may write.
    #[serde(default)]
    pub grants: Vec<String>,
    /// Extra folders outside its Workspace it may read but not write.
    #[serde(default)]
    pub read_grants: Vec<String>,
    /// The file access its owner granted on each Computer it may use.
    ///
    /// The Home Computer's entry mirrors the three fields above. A Bot that
    /// may use only its Home Computer has one entry, and a reader written
    /// before this map existed reads the top-level fields.
    #[serde(default)]
    pub computer_access: HashMap<Id, ComputerAccess>,
    /// The Computers a Computer Grant lets this Bot use beside its Home.
    ///
    /// The projection leaves it empty; a command fills it for the Bot's owner,
    /// because a non-owner must never learn the owner's other machines.
    #[serde(default, skip_serializing_if = "never_skip_serializing")]
    pub granted_computers: Vec<Id>,
    /// Its thinking level; absent uses the Space's default.
    #[serde(default)]
    pub thinking: Option<neha::surface::ThinkingLevel>,
    /// Its Model; absent uses the Space's default.
    #[serde(default)]
    pub model: Option<Id>,
    /// The name of the Model it chose, kept when that Model goes away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// The skills its owner enabled for it.
    #[serde(default)]
    pub skills: Vec<Id>,
    /// The MCP servers its owner enabled for it.
    #[serde(default)]
    pub mcps: Vec<Id>,
    /// The enabled MCP servers that hold a Bot-specific credential, filled at
    /// read time for the owner and shared readers alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional = nullable)]
    pub mcp_bot_credentials: Vec<Id>,
    /// The picture the User chose, if any; absent leaves it to the client.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "neha::surface::BotPicture::deserialize_persisted_option"
    )]
    pub picture: Option<neha::surface::BotPicture>,
    /// How it answers unaddressed Group Messages.
    #[serde(default)]
    pub response_mode: neha::surface::BotResponseMode,
    /// How many saved Owner Memory entries the Bot holds, filled for its owner
    /// only so a share prompt can tell the owner what stays with the Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner_memory_count: Option<u32>,
    /// Whether the Bot answers with its owner's Personal Model, filled for its
    /// owner only so a share prompt can offer switching its Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub uses_personal_model: Option<bool>,
    /// Model usage aggregated from the Runs the record still retains.
    #[serde(default)]
    pub usage: BotUsage,
}

impl BotView {
    /// The single folder name this Bot works in inside its Computer's
    /// Workspace.
    ///
    /// A Bot recorded before folder names were locked keeps using its own id
    /// as the folder name, so its existing files stay where they are.
    #[must_use]
    pub fn effective_workspace_dir(&self) -> std::borrow::Cow<'_, str> {
        match &self.working_dir {
            Some(directory) => std::borrow::Cow::Borrowed(directory),
            None => std::borrow::Cow::Owned(self.id.to_string()),
        }
    }
}

/// The file access a Bot's owner granted on one Computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerAccess {
    /// Whether it may write outside its Workspace fence there.
    #[serde(default)]
    pub full_access: bool,
    /// Extra folders outside its Workspace it may write there.
    #[serde(default)]
    pub grants: Vec<String>,
    /// Extra folders outside its Workspace it may read but not write there.
    #[serde(default)]
    pub read_grants: Vec<String>,
}

/// A Bot's Model usage across retained Runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotUsage {
    /// Usage from every retained Run that has started.
    pub total: Usage,
    /// Usage from Runs that started in the last seven days.
    pub last_7_days: Usage,
    /// Usage from Runs that started in the last thirty days.
    pub last_30_days: Usage,
    /// The earliest retained Run start for this Bot, when it has one.
    #[serde(default)]
    pub since: Option<Timestamp>,
    /// Total recorded cost in micro-USD for this Bot.
    #[serde(default)]
    pub total_cost_micro_usd: u64,
    /// Last-7-days recorded cost in micro-USD.
    #[serde(default)]
    pub last_7_days_cost_micro_usd: u64,
    /// Last-30-days recorded cost in micro-USD.
    #[serde(default)]
    pub last_30_days_cost_micro_usd: u64,
    /// Total recorded Deployment hosted Model cost in milli-credits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total_deployment_cost_micro_usd: Option<u64>,
    /// Last-7-days recorded Deployment hosted Model cost in milli-credits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_7_days_deployment_cost_micro_usd: Option<u64>,
    /// Last-30-days recorded Deployment hosted Model cost in milli-credits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_30_days_deployment_cost_micro_usd: Option<u64>,
    /// Total recorded cache savings in micro-USD.
    #[serde(default)]
    pub cache_savings_micro_usd: u64,
}

/// One application a Local Computer's owner allowed its Bots to observe and
/// operate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerAppGrantView {
    /// The application's canonical id.
    pub app_id: String,
    /// The application's name for its owner.
    pub app_name: String,
    /// Whether the grant also allows bringing the application to the
    /// foreground.
    pub allow_foreground: bool,
    /// When the owner first allowed the application.
    pub granted_at: Timestamp,
}

/// A Computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ComputerView {
    /// The Computer identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// `local`, `hosted`, or `ssh`.
    pub kind: String,
    /// Whether its channel is up.
    pub online: bool,
    /// The Computer's working directory.
    #[serde(alias = "workspace")]
    pub working_dir: String,
    /// Its name for its owner.
    pub name: String,
    /// Who may use it.
    pub sharing: ComputerSharing,
    /// The resolution its Hosted Bot desktops run at; absent reads as the
    /// standard 1280×800 tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen_geometry: Option<ScreenGeometry>,
    /// Whether it is its owner's Space Computer.
    pub space: bool,
    /// Whether this Local Computer has a finalized pairing credential in
    /// this Space.
    ///
    /// `Some(false)` means the record exists but no credential does, as for
    /// the default Local Computer before its daemon pairs. `Some(true)` means
    /// a machine can authenticate as it. `None` means this answer has no
    /// ground for either: the Computer is not Local, or a reserved credential
    /// is not final yet. A client must not read `None` as either answer. Only
    /// a command that owns the credential facts fills it; the record itself
    /// never does, and `online` is not evidence of pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub paired: Option<bool>,
    /// Whether this Computer has a screen backend.
    #[serde(default)]
    pub screen: bool,
    /// Whether this connected Local daemon accepts a read-only watch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_local_viewing: bool,
    /// Whether the connected Local daemon accepts verified viewer input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_local_control: bool,
    /// Number of active remote Local screen watches, when the viewer owns the Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_viewers: Option<u32>,
    /// Whether the Local Computer currently offers owner-only application control.
    #[serde(default)]
    pub app_control: bool,
    /// The connected machine's latest platform permission observations.
    #[serde(default)]
    pub permissions: Vec<PlatformPermission>,
    /// Computer-local MCP servers this Computer last reported.
    ///
    /// Only names, state, and known tool counts travel; each server's command,
    /// arguments, and environment stay on the owner's machine. `None` means
    /// unknown: an SSH Computer, a process-local Hosted Computer, an offline
    /// machine, a daemon older than the Computer MCP version, or a reader who
    /// is not the Computer's owner. `Some(vec![])` means the owner's connected
    /// Computer reported no configured servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_servers: Option<Vec<neha::computer::McpServerInfo>>,
    /// Why the connected Local Computer's `mcp.json` was refused, when its
    /// greeting reported the configuration unusable.
    ///
    /// `None` when the file loaded, the Computer is offline or older, or the
    /// viewer is not its owner. Settings shows the reason instead of an empty
    /// server list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_error: Option<String>,
    /// Whether a worker-backed Desktop is asleep.
    #[serde(default)]
    pub asleep: bool,
    /// Whether a worker-backed Desktop is starting.
    #[serde(default)]
    pub starting: bool,
    /// Whether a worker-backed Desktop is waiting for an active Hosted Worker
    /// slot before it can start.
    ///
    /// `Some(true)` only while the Supervisor answered `Queued`; every other
    /// state omits the field so an older client keeps showing the ordinary
    /// starting state without any change to its wire contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub queued: Option<bool>,
    /// Whether the most recent Worker start attempt for this Hosted Computer
    /// failed; cleared when a new start begins or the Worker comes online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_failed: Option<bool>,
    /// Whether a worker-backed Desktop is restoring its archived Workspace.
    ///
    /// `Some(true)` only while the Workspace restore is in flight. Every other
    /// state omits the field so an older client keeps showing the ordinary
    /// starting state without any change to its wire contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restoring: Option<bool>,
    /// When the current Hosted Compute billing session opened, while a
    /// worker-backed Desktop is awake and billed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_since: Option<neha::time::Timestamp>,
    /// Why a worker-backed Desktop is draining its Worker, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draining_reason: Option<String>,
    /// Whether its owner may grant it folders and name a run's directory.
    ///
    /// A real Computer declares this in its channel greeting; the projection
    /// keeps the broad default and command handlers overlay what the
    /// machine said.
    #[serde(default = "true_capability")]
    pub supports_grants: bool,
    /// Whether its owner may turn a Bot's full access on.
    #[serde(default = "true_capability")]
    pub supports_full_access: bool,
    /// Whether its owner may name a run's working directory.
    #[serde(default = "true_capability")]
    pub supports_cwd: bool,
    /// How much this Local Computer's owner lets their Bots do natively on it.
    ///
    /// The projection records the owner's explicit choice. A record written
    /// before the choice existed reads `None`, which resolves to `Allow` when
    /// the owner already allowed the machine for all their Bots and to
    /// `AskFirst` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub execution_policy: Option<neha::record::LocalExecutionPolicy>,
    /// The applications this Local Computer's owner allowed its Bots to
    /// observe and operate.
    ///
    /// The projection records the owner's grants. A non-Local Computer, and a
    /// reader who is not the owner, read it empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_grants: Vec<ComputerAppGrantView>,
    /// Whether bringing an application to the foreground asks first.
    ///
    /// The projection records the owner's explicit choice. A record written
    /// before the choice existed reads `None`, which means asking first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub require_foreground_consent: Option<bool>,
    /// Whether the Space may update this Local Computer without asking.
    ///
    /// The projection records the owner's explicit choice. A record written
    /// before the choice existed, a non-Local Computer, and a reader who is
    /// not the owner read `None`, which the owner's client shows as `Ask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_policy: Option<neha::record::ComputerUpdatePolicy>,
    /// The path language this Computer's folders and actions use.
    #[serde(default)]
    pub path_style: neha::folder::PathStyle,
    /// Whether its machine sandboxes runs; absent until it greets the Space.
    ///
    /// `Some(false)` marks a runtime with no OS fence, which every current
    /// Local Computer is; `None` means this Space process has not seen the
    /// machine's handshake yet, so a client must not assume either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandboxed: Option<bool>,
    /// The Bots that live on this Computer.
    ///
    /// The projection leaves it empty; a command fills it for the Computer's
    /// owner when it answers, because only the owner knows its Bots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub home_bots: Vec<Id>,
    /// The Bots a Computer Grant lets use this Computer.
    ///
    /// The projection leaves it empty; a command fills it for the Computer's
    /// owner, and a reader who is not the owner never sees it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub granted_bots: Vec<Id>,
    /// An SSH Computer's recorded connection settings; absent for other kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<neha::record::SshComputerConfig>,
    /// An SSH Computer's last connection state in this Space process; absent
    /// for other kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_status: Option<SshStatus>,
    /// How this Local Computer's Neha compares with the Space's target.
    ///
    /// The record never holds this: commands overlay what the live channel,
    /// maintenance connection, or last rejection reported. Hosted and SSH
    /// Computers never report it, and a reader who is not the owner sees
    /// only the blocking states `update_required` and `space_outdated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_status: Option<neha::computer::ComputerUpdateStatus>,
    /// The version the Space wants this Local Computer to run, when it is
    /// behind. Absent for other kinds or when the Space knows no target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_target_version: Option<String>,
    /// The Space build id that target names, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_target_build_id: Option<String>,
    /// How this Local Computer can receive an update, when the Space knows.
    ///
    /// Only the owner sees this: a reader who is not the owner has the
    /// update path and target details cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_capability: Option<neha::computer::ComputerUpdateCapability>,
    /// Capabilities this Local Computer's version lacks.
    ///
    /// Absent when none are missing or the channel facts are unknown. Only
    /// the owner sees this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub missing_capabilities: Option<Vec<neha::computer::ComputerFeature>>,
    /// The most background processes this Computer may run at once.
    ///
    /// The record never holds this: commands overlay what the live channel or
    /// the process-local Hosted default reported. Absent for SSH Computers and
    /// for an older Local daemon that does not report a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_background_processes: Option<u32>,
    /// Whether that limit is pinned by the daemon's launch option or
    /// `NEHA_MAX_BACKGROUND_PROCESSES`.
    ///
    /// The record never holds this: commands overlay what the channel reported
    /// and clear it for a reader who does not own the Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_background_processes_pinned: Option<bool>,
    /// Whether this Desktop installs updates automatically when idle.
    ///
    /// The record never holds this: commands overlay what the live channel
    /// reported. Only the owner sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub desktop_auto_install: Option<bool>,
    /// The device-local desktop power tiers this Desktop currently reports.
    ///
    /// The record never holds this: commands overlay what the live channel
    /// reported. Only the owner sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub desktop_power: Option<neha::computer::DesktopPowerState>,
    /// The latest stage of the update this Local Computer is applying or
    /// last applied, when its owner may see it.
    ///
    /// The record never holds this: commands overlay what the live channel
    /// or maintenance connection last reported. A Computer that never
    /// reported one, a non-Local Computer, and a reader who is not the
    /// owner read `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub update_progress: Option<neha::computer::ComputerUpdateProgress>,
}

/// The live state of a Chat, projected from its runs.
///
/// The state is not recorded. A replay of the same events projects the same
/// state again, so a snapshot and a client that followed the events agree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum ChatStatus {
    /// The Chat has no run to follow.
    #[default]
    Idle,
    /// A run is queued or running.
    Working,
    /// A run waits on a User response (Approval, Question, or Credential
    /// request) or screen control.
    Waiting,
    /// The Chat's latest run failed.
    Failed,
}

/// How far one Run's plan has come.
///
/// The Chat list carries it for the Run a Chat works on, so a page that opens
/// after the plan was written shows the progress its list row names without
/// reading the Run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct PlanProgress {
    /// How many entries are done.
    pub done: usize,
    /// How many entries the plan holds.
    pub total: usize,
}

/// The authoritative work progress of one work surface `(chat, thread?)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct WorkPlan {
    /// The whole list of steps, oldest first.
    pub entries: Vec<PlanEntry>,
    /// When the list was last written.
    pub updated_at: Timestamp,
    /// The Bot or User that last wrote it, when the surface records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_by: Option<Id>,
}

/// The compact progress summary a list or card carries for one work surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct WorkPlanSummary {
    /// How many entries are done.
    pub done: usize,
    /// How many entries the list holds.
    pub total: usize,
    /// How many entries are doing now.
    pub doing_count: usize,
    /// The title of the first doing entry, when one is doing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_title: Option<String>,
    /// The title of the first pending entry, when one is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_title: Option<String>,
    /// When the list was last written.
    pub updated_at: Timestamp,
}

impl From<&WorkPlan> for WorkPlanSummary {
    fn from(plan: &WorkPlan) -> Self {
        Self {
            done: plan
                .entries
                .iter()
                .filter(|entry| entry.state == neha::record::PlanState::Done)
                .count(),
            total: plan.entries.len(),
            doing_count: plan
                .entries
                .iter()
                .filter(|entry| entry.state == neha::record::PlanState::Doing)
                .count(),
            current_title: plan
                .entries
                .iter()
                .find(|entry| entry.state == neha::record::PlanState::Doing)
                .map(|entry| entry.title.clone()),
            next_title: plan
                .entries
                .iter()
                .find(|entry| entry.state == neha::record::PlanState::Pending)
                .map(|entry| entry.title.clone()),
            updated_at: plan.updated_at,
        }
    }
}

impl WorkPlanSummary {
    /// Returns the legacy progress pair, when the list holds at least one entry.
    #[must_use]
    pub fn progress(&self) -> Option<PlanProgress> {
        (self.total > 0).then_some(PlanProgress {
            done: self.done,
            total: self.total,
        })
    }
}

/// One Subagent working in a Conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct SubagentView {
    /// The Subagent.
    pub subagent: Id,
    /// The title its parent gave it.
    pub title: String,
    /// Its current Run's state.
    pub status: RunStatus,
    /// Its current Run.
    pub run: Id,
    /// When that Run started, when it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// Whether the caller may stop this Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_stop: Option<bool>,
}

/// Compact preview of a Conversation's latest Message for list rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct LastMessagePreview {
    /// Bounded preview text (empty when the latest Message is only a File or Card).
    pub text: String,
    /// True when the latest Message carries a File attachment.
    pub file: bool,
    /// True when the latest Message carries a Card.
    pub card: bool,
    /// Timestamp of the latest Message.
    pub at: Timestamp,
}

/// A Chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ChatView {
    /// The Chat identifier.
    pub id: Id,
    /// The User who owns the Chat.
    pub owner: Id,
    /// The Bot the Chat is with.
    pub bot: Id,
    /// The Chat's live state, projected from its runs.
    ///
    /// A record written before the state existed reads as [`ChatStatus::Idle`]
    /// until a run event projects it.
    #[serde(default)]
    pub status: ChatStatus,
    /// The run the state follows: the oldest waiting run while the Chat waits,
    /// or the oldest queued or running run while it works.
    ///
    /// An idle or failed Chat follows no run.
    #[serde(default)]
    pub active_run: Option<Id>,
    /// How far the plan of the followed run has come, when it holds one.
    ///
    /// A ChatView from an older Space has no plan, and the Chat list shows
    /// only the run's state.
    #[serde(default)]
    pub plan: Option<PlanProgress>,
    /// The current work progress summary of this Chat's work surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan_summary: Option<WorkPlanSummary>,
    /// The complete work progress of this Chat, kept in Hot state.
    ///
    /// The persistent columns are `chats.work_plan_json` and
    /// `chats.work_plan_updated_at`; detail reads carry it explicitly.
    #[serde(skip)]
    pub work_plan: Option<WorkPlan>,
    /// Why the followed run stands aside, when it does: its screen is held by
    /// a User, or it asked the User to take control.
    ///
    /// A run waiting on an Approval, Question, or Credential request names
    /// none: those requests carry their own Cards. A ChatView from an older
    /// Space has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<RunWaitView>,
    /// Subagents working in this Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub background: Option<Vec<SubagentView>>,
    /// Compact preview of this Chat's latest Message, when populated by list reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_message_preview: Option<LastMessagePreview>,
}

/// A Chat in the caller's roster, with the Bot identity needed to read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ChatListEntry {
    /// The Chat identifier.
    pub id: Id,
    /// The User who owns the Chat.
    pub owner: Id,
    /// The Bot the Chat is with.
    pub bot: Id,
    /// The Chat's live state, projected from its runs.
    pub status: ChatStatus,
    /// The run the state follows.
    pub active_run: Option<Id>,
    /// How far the followed run's plan has come.
    pub plan: Option<PlanProgress>,
    /// The current work progress summary of this Chat's work surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan_summary: Option<WorkPlanSummary>,
    /// Why the followed run stands aside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<RunWaitView>,
    /// The Bot's current name.
    pub bot_name: String,
    /// The Bot's current picture; null uses the client's name-derived default.
    #[serde(
        default,
        deserialize_with = "neha::surface::BotPicture::deserialize_persisted_option"
    )]
    pub bot_picture: Option<neha::surface::BotPicture>,
    /// Whether the caller may use the Bot now.
    pub bot_usable: bool,
    /// Subagents working in this Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub background: Option<Vec<SubagentView>>,
    /// Compact preview of this Chat's latest Message, when populated by list reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_message_preview: Option<LastMessagePreview>,
}

/// A User or Bot member of a Group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupMemberView {
    /// The member.
    pub member: GroupMemberRef,
    /// The User who added a Bot; absent for the Group Owner and User members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<Id>,
    /// The role the member holds in the Group.
    #[serde(default = "default_group_role")]
    #[ts(as = "Option<GroupRole>")]
    #[ts(optional)]
    pub role: GroupRole,
    /// How a Bot answers new Messages; absent for a User.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subscription: Option<GroupBotSubscription>,
}

fn default_group_role() -> GroupRole {
    GroupRole::Read
}

/// One Run a Group displays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupRunSummary {
    /// The Run.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Thread the Run works in, when it belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Run's state.
    pub status: RunStatus,
    /// The Run's plan progress, when it holds a plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanProgress>,
    /// The current work progress summary of the Thread the Run works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan_summary: Option<WorkPlanSummary>,
    /// Whether the requesting User may stop this Run.
    ///
    /// Filled by viewer-scoped read commands from [`super::State::may_stop_run`]
    /// and omitted in the shared record projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_stop: Option<bool>,
}

/// A Group.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct GroupView {
    /// The Group identifier.
    pub id: Id,
    /// The Group Owner.
    pub owner: Id,
    /// The Group's name.
    pub name: String,
    /// A one-line description of what the Group is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// When the record created it.
    #[serde(default = "unix_epoch")]
    pub created: Timestamp,
    /// The Group's members in record order.
    pub members: Vec<GroupMemberView>,
    /// The role every User in the Space holds; absent for a private Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub everyone: Option<GroupRole>,
    /// The Group's projected state.
    #[serde(default)]
    pub status: ChatStatus,
    /// The Runs the Group currently follows.
    #[serde(default)]
    pub active_runs: Vec<GroupRunSummary>,
    /// Bots that were deleted after writing in this Group.
    #[serde(default)]
    pub deleted_bots: Vec<BotTombstone>,
    /// The Board this Group's Tasks use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board_id: Option<Id>,
    /// Whether the Group is archived (read-only, scheduling paused).
    #[serde(default)]
    pub archived: bool,
    /// Whether any Task in this Group is archived, for keeping the Board tab
    /// reachable after every active Task has been archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_archived_tasks: Option<bool>,
    /// Subagents working in any Thread of this Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub background: Option<Vec<SubagentView>>,
    /// The Group's shared Markdown Canvas, once one was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<CanvasView>,
    /// Whether a non-empty Canvas exists, for a list that carries no body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas_present: Option<bool>,
    /// Compact preview of this Group's latest Message, when populated by list reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_message_preview: Option<LastMessagePreview>,
}

/// A Group's shared Markdown Canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct CanvasView {
    /// The revision the Canvas was saved as; it starts at 1.
    pub revision: u64,
    /// The Markdown content; an empty string is a cleared Canvas.
    pub content: String,
    /// When the save was recorded.
    pub updated_at: Timestamp,
    /// Who saved it.
    pub updated_by: Author,
}

impl GroupView {
    /// Whether every User in the Space may read the Group.
    #[must_use]
    pub fn public(&self) -> bool {
        self.everyone
            .is_some_and(|role| role.includes(GroupRole::Read))
    }

    /// Returns this Group as a list entry, without its Canvas body.
    ///
    /// A list may carry many Groups, and a 64 KiB Canvas body in each would
    /// overflow one response frame. The entry carries only `canvas_present`;
    /// the Canvas object, revision, writer, and time belong to `group_show`
    /// and to live save events. An empty Canvas reads as absent here, as it
    /// has nothing to open.
    #[must_use]
    pub fn listed(&self) -> Self {
        Self {
            id: self.id,
            owner: self.owner,
            name: self.name.clone(),
            description: self.description.clone(),
            created: self.created,
            members: self.members.clone(),
            everyone: self.everyone,
            status: self.status,
            active_runs: self.active_runs.clone(),
            deleted_bots: self.deleted_bots.clone(),
            board_id: self.board_id,
            archived: self.archived,
            has_archived_tasks: self.has_archived_tasks,
            background: self.background.clone(),
            canvas: None,
            canvas_present: Some(
                self.canvas
                    .as_ref()
                    .is_some_and(|canvas| !canvas.content.trim().is_empty()),
            ),
            last_message_preview: self.last_message_preview.clone(),
        }
    }
}

/// One Task's projected state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub struct TaskView {
    /// The Task.
    pub task: Id,
    /// The Group.
    pub group: Id,
    /// The Message that heads its Thread.
    pub root_message: Id,
    /// The verified User Message the Task came from, when it came from one.
    ///
    /// Read from the creating `TaskCreated` event into the projection's
    /// runtime view; a record written before the field existed has none.
    #[serde(skip)]
    pub origin_message: Option<Id>,
    /// Whether the Task was created by a Run that had read external content.
    ///
    /// Read from the creating `TaskCreated` event into the projection's
    /// runtime view; a record written before the field existed has none.
    #[serde(skip)]
    pub external_taint: Option<bool>,
    /// When the Task entered its current state, for later quiet archival.
    ///
    /// Read from the projection's runtime row; a record written before the
    /// column existed falls back to the Task's Thread activity or creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state_changed_at: Option<Timestamp>,
    /// The Thread it belongs to.
    pub thread: Id,
    /// An optional short human-readable title; absent falls back to Thread preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// The User it belongs to.
    pub owner: Id,
    /// A named Bot, when it names one.
    pub assignee: Option<Id>,
    /// The labels a Board matches.
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    pub needs: Vec<Id>,
    /// Its lifecycle state.
    pub state: neha::record::TaskState,
    /// The Run working it.
    pub active_run: Option<Id>,
    /// The Bot working it.
    pub claimed_by: Option<Id>,
    /// When it was created.
    pub created: Timestamp,
    /// The record position that last changed it.
    pub changed_seq: Seq,
    /// Why the Task is in its current state, when the transition gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state_reason: Option<String>,
    /// The Task's bounded state-change timeline, hydrated by `task_show` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state_history: Option<Vec<TaskStateTransition>>,
    /// When the Thread and its bound Task were archived; absent while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub archived_at: Option<Timestamp>,
    /// The current work progress summary of the Task's Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan_summary: Option<WorkPlanSummary>,
}

/// One entry in a Task's state-change timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub struct TaskStateTransition {
    /// The record position of the transition.
    pub seq: Seq,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// The state before the transition, absent for creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<neha::record::TaskState>,
    /// The state after the transition.
    pub to: neha::record::TaskState,
    /// Who initiated it.
    pub source: neha::record::TaskTransitionSource,
    /// The Bot or User that acted, when the record names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub actor: Option<Id>,
    /// Why it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// One Board's projected state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub struct BoardView {
    /// The Board.
    pub board: Id,
    /// Its owner.
    pub owner: Id,
    /// Its name.
    pub name: String,
    /// A one-line description of what the Board is for; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The Bots that may claim its Tasks.
    pub claimants: Vec<Id>,
    /// The labels its Tasks match.
    pub tags: Vec<String>,
    /// When it was created.
    pub created: Timestamp,
    /// Whether this Board is a container. Legacy attached Boards are not.
    #[serde(default)]
    pub standalone: bool,
    /// User and Bot Grants, without subscriptions. Legacy Boards have none.
    #[serde(default)]
    pub members: Vec<GroupMemberView>,
    /// The role every User holds, absent on private and legacy Boards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub everyone: Option<GroupRole>,
    /// Whether the Board is archived. Legacy Boards are never archived.
    #[serde(default)]
    pub archived: bool,
    /// Whether any Task in this Board is archived, for keeping the Board tab
    /// reachable after every active Task has been archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub has_archived_tasks: Option<bool>,
    /// The Board's shared Markdown Canvas, once one was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<CanvasView>,
    /// Whether the Board has a Canvas. List views omit the body and set this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas_present: Option<bool>,
    /// Bots that were deleted after writing in this Board.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_bots: Vec<BotTombstone>,
}

impl BoardView {
    /// Returns this Board as a list entry, without its Canvas body.
    ///
    /// A standalone Board reports whether a non-empty Canvas exists through
    /// `canvas_present`. A legacy attached Board keeps the answer it already
    /// carries, as only standalone Boards own a Canvas.
    #[must_use]
    pub fn listed(&self) -> Self {
        Self {
            board: self.board,
            owner: self.owner,
            name: self.name.clone(),
            description: self.description.clone(),
            claimants: self.claimants.clone(),
            tags: self.tags.clone(),
            created: self.created,
            standalone: self.standalone,
            members: self.members.clone(),
            everyone: self.everyone,
            archived: self.archived,
            has_archived_tasks: self.has_archived_tasks,
            canvas: None,
            canvas_present: if self.standalone {
                Some(
                    self.canvas
                        .as_ref()
                        .is_some_and(|canvas| !canvas.content.trim().is_empty()),
                )
            } else {
                self.canvas_present
            },
            deleted_bots: self.deleted_bots.clone(),
        }
    }
}

/// The latest reply a Thread shows in its list row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadReplyView {
    /// Who wrote it.
    pub author: Author,
    /// Its first line, bounded for the list.
    pub preview: String,
    /// The Card kind it carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The File it carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// Its cursor.
    pub seq: Seq,
}

/// One Thread of a Group: its Root Message and the replies under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadView {
    /// The Root Message, which is the Thread's identifier.
    pub id: Id,
    /// The Group it belongs to.
    pub chat: Id,
    /// Who wrote the Root Message.
    pub author: Author,
    /// The Root Message's first line, bounded for the list.
    pub preview: String,
    /// The Card kind the Root Message carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// The File the Root Message carries, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// When the Space recorded the Root Message.
    pub created: Timestamp,
    /// The Root Message's cursor.
    pub created_seq: Seq,
    /// How many replies the Thread holds.
    pub reply_count: u32,
    /// The latest reply, when the Thread has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<ThreadReplyView>,
    /// Everyone who wrote in the Thread, in first-speech order.
    pub participants: Vec<Author>,
    /// When the Thread last received a Message.
    pub last_activity: Timestamp,
    /// The cursor of the Thread's last Message.
    pub last_activity_seq: Seq,
    /// When the Thread was archived; absent while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub archived_at: Option<Timestamp>,
    /// The current work progress summary of this Thread's work surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan_summary: Option<WorkPlanSummary>,
    /// The complete work progress of this Thread, kept in Cold state.
    ///
    /// The persistent columns are `threads.plan_json`,
    /// `threads.plan_updated_at`, and `threads.plan_updated_by`.
    #[serde(skip)]
    pub work_plan: Option<WorkPlan>,
}

/// A Thread with the state its Runs project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ThreadSummary {
    /// The Thread.
    pub thread: ThreadView,
    /// Waiting, Working, Failed, or Idle as the Thread's Runs stand.
    pub status: ChatStatus,
    /// Subagents working in this Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub background: Option<Vec<SubagentView>>,
    /// The earliest `due_at` of this Thread's pending deferred wakes; absent
    /// when none is scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_wake_at: Option<Timestamp>,
    /// The complete work progress of this Thread, populated by a named detail read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_plan: Option<WorkPlan>,
}

/// A deleted Bot whose Group Messages remain readable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct BotTombstone {
    /// The deleted Bot.
    pub bot: Id,
    /// The name the Bot had when it was deleted.
    pub name: String,
}

/// A Conversation a client can open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationView {
    /// A one-to-one Chat.
    Chat(ChatView),
    /// A Group.
    Group(GroupView),
    /// A standalone Board.
    Board(BoardView),
}

impl ConversationView {
    /// Both Group and Board Runs use Thread history and tools.
    #[must_use]
    pub const fn is_threaded(&self) -> bool {
        match self {
            Self::Chat(_) => false,
            Self::Group(_) | Self::Board(_) => true,
        }
    }

    /// Returns the container identifier.
    #[must_use]
    pub const fn id(&self) -> Id {
        match self {
            Self::Chat(chat) => chat.id,
            Self::Group(group) => group.id,
            Self::Board(board) => board.board,
        }
    }
}

/// A Message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct MessageView {
    /// The Message identifier.
    pub id: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Who wrote it.
    pub author: Author,
    /// The User a Bot acts for.
    pub acting: Option<Id>,
    /// Its text.
    pub text: String,
    /// The first File it carries, when any.
    pub file: Option<Id>,
    /// Every File it carries, in order; the first is [`Self::file`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Id>,
    /// The Card it shows after its text, when a tool's answer carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardData>,
    /// Live Task Status hydration for embedded `task_ref`, `task_list`, and
    /// `task_detail` Cards; read-time only and never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_status: Option<neha::surface::TaskStatusHydration>,
    /// The interactive apps' latest state this Message carries for its Run.
    ///
    /// It is Model context only; a client renders the Message's text and Card,
    /// not this field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_context: Vec<neha::record::AppContextEntry>,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// Its cursor.
    pub seq: Seq,
    /// The run it belongs to, when it is part of one.
    pub run: Option<Id>,
    /// Every run this Message started.
    #[serde(default)]
    pub runs: Vec<Id>,
    /// The members this Message explicitly addresses.
    #[serde(default)]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default)]
    pub all_bots: bool,
    /// The Thread's Root Message; absent in a Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread_id: Option<Id>,
    /// The Message this one replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// The handoff chain, when this Bot Message requests another Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<neha::record::Handoff>,
    /// Whether this is the Message the Chat's current compaction ends at.
    ///
    /// A Chat reads every Message; only the one at the boundary is marked, so
    /// a client can show where the summary starts. It is optional in the
    /// generated client type so an older client's fixture reads it as absent,
    /// which means false.
    #[serde(default)]
    #[ts(optional)]
    pub compacted: Option<bool>,
    /// The summary that stands in for the compacted span this Message ends.
    ///
    /// Only the boundary Message carries it. A reader that knows the field
    /// can show the summary; one that does not ignores it and still reads
    /// every original Message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compacted_summary: Option<String>,
    /// The Run details this Bot reply carries, when the caller acts for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_summary: Option<neha::surface::RunSummary>,
    /// The Automation that produced this Message, when one did. The event
    /// recorded it, so it survives a rename or deletion of the Automation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub automation: Option<neha::record::AutomationRef>,
    /// The external chat channel that delivered this User Message, when one
    /// did. Bot Messages and native client Messages carry none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_channel: Option<neha::record::MessageSourceChannel>,
}

impl MessageView {
    /// Returns every File this Message carries, in order.
    ///
    /// A row read from an older event or projection carries only the legacy
    /// `file`; merging it with `files` keeps such a Message whole.
    #[must_use]
    pub fn file_ids(&self) -> Vec<Id> {
        neha::record::canonical_message_files(self.file, &self.files)
    }
}

/// One completed step of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct StepView {
    /// The step number, starting at one.
    pub index: u32,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// How many tool calls the step requested.
    pub tool_calls: u32,
    /// The web searches and page reads the Provider ran inside this step.
    ///
    /// The same records ride the step's reply, so a reader sees web activity
    /// before the step's actions run; this copy keeps it after a finished Run
    /// releases its reply history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_activities: Vec<neha::model::WebActivityRecord>,
    /// The calls the step did not run, with what the Model read in place of
    /// their results.
    ///
    /// A resumed step records a call it no longer runs this way, so a replay
    /// keeps the same conversation. It is not part of the wire view.
    #[serde(skip)]
    pub skipped: Vec<neha::record::SkippedCall>,
}

/// One action of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ActionView {
    /// The action identifier.
    pub id: Id,
    /// The step that requested it.
    pub step: u32,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments. A refused call keeps them malformed, so the value
    /// is not always an object.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The Computer the action ran on, when it is a Computer action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The skill a `run_skill_script` action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// Whether an `ActionFinished` event recorded this action.
    #[serde(skip)]
    pub finished: bool,
    /// How the action ended; unknown until it finishes.
    pub status: ActionStatus,
    /// The text the Model reads.
    pub output: String,
    /// Structured shell output, used by Automation fingerprints.
    #[serde(skip)]
    pub shell: Option<Box<neha::record::ShellOutput>>,
    /// Whether the output dropped bytes.
    pub truncated: bool,
    /// How many bytes the output dropped.
    pub omitted_bytes: u64,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Why the action was refused before it ran, when that refusal is a
    /// structured fact a client may act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_reason: Option<neha::record::ActionRefusalReason>,
    /// The Computer whose locked desktop caused the refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_computer: Option<Id>,
}

/// The access a run's actions carry, fixed when it starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccessView {
    /// Whether full access was on when the run started.
    pub full_access: bool,
    /// The folders the owner had granted for writing when the run started.
    pub grants: Vec<String>,
    /// The folders the owner had granted for reading only when the run
    /// started.
    #[serde(default)]
    pub read_grants: Vec<String>,
    /// Whether the run's directory was recorded as a write root for it.
    ///
    /// A record written before the marker existed has it false: the directory
    /// is not widened into a write root on restore, and the run is refused
    /// with a message that asks for the message to be sent again.
    #[serde(default)]
    pub cwd_writable: bool,
    /// The access each Computer of the Run carries, the Home Computer first.
    ///
    /// A record written before a Bot could use a second Computer has none,
    /// and every action reads the top-level fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<neha::record::RunComputerAccess>,
}

impl AccessView {
    /// Returns the access one Computer's actions carry.
    ///
    /// A Computer the run recorded no access for falls back to the top-level
    /// fields, which is the whole answer for an older record.
    #[must_use]
    pub fn access_for(&self, home: Id, computer: Id) -> neha::record::RunComputerAccess {
        if let Some(access) = self
            .computers
            .iter()
            .find(|access| access.computer == computer)
        {
            return access.clone();
        }
        // Only a record written before the list existed may fall back to the
        // top-level fields: they are the Home Computer's access, never a
        // granted Computer's. A Run whose snapshot lacks this target reaches it
        // with no grants and no full access.
        if self.computers.is_empty() && computer == home {
            neha::record::RunComputerAccess {
                computer,
                full_access: self.full_access,
                grants: self.grants.clone(),
                read_grants: self.read_grants.clone(),
                cwd_writable: self.cwd_writable,
            }
        } else {
            neha::record::RunComputerAccess {
                computer,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
            }
        }
    }

    /// Returns the access fields one Computer's actions carry.
    ///
    /// The returned value keeps the top-level shape every older reader knows,
    /// with the fields scoped to `computer` and its entry beside them.
    #[must_use]
    pub fn scoped(&self, home: Id, computer: Id) -> Self {
        let entry = self.access_for(home, computer);
        Self {
            full_access: entry.full_access,
            grants: entry.grants.clone(),
            read_grants: entry.read_grants.clone(),
            cwd_writable: entry.cwd_writable,
            computers: vec![entry],
        }
    }
}

/// Why a run stands aside, as a client reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RunWaitView {
    /// Why it stands aside.
    pub reason: RunWaitReason,
    /// For a takeover request: what the User should do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// What the User answered a takeover request, when they answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<ControlAnswer>,
    /// For a takeover request: its identity, which an answer names.
    ///
    /// A request keeps one identity until it is answered or the Space
    /// restarts the wait; a record written before requests had one has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
    /// The Computer whose screen the Run stands aside for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
}

/// A run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RunView {
    /// The run identifier.
    pub id: Id,
    /// The Chat it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The command that started it.
    pub command: Id,
    /// Whether this Run settles the command that queued it.
    #[serde(skip)]
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    #[serde(skip)]
    pub allow_silent: bool,
    /// Where the run came from.
    #[serde(default)]
    pub origin: neha::record::RunOrigin,
    /// Whether this Run continues an owner-watched conversation (a watched
    /// 1:1 Chat or solo Board Task, or a Subagent/Delivery derived from one).
    ///
    /// Captured when the Run is queued so an evicted parent cannot demote its
    /// child. It is not part of the wire view.
    #[serde(skip)]
    pub origin_attended: bool,
    /// The Schedule Automation this Run derives from, when it does.
    ///
    /// Captured when the Run is queued and inherited across the Subagent and
    /// Delivery chain, so the owner's own Schedule keeps its trust after the
    /// starting Run leaves Hot state. It is not part of the wire view.
    #[serde(skip)]
    pub origin_automation: Option<Id>,
    /// The Automation that owns this run, when it has one.
    #[serde(skip)]
    pub automation: Option<Id>,
    /// Whether this is a quiet Watcher check, absent from Chat state and roster.
    #[serde(default)]
    pub quiet: bool,
    /// The exact Watcher command captured when this quiet check was queued.
    #[serde(skip)]
    pub automation_command: Option<String>,
    /// The Watcher interval captured with that command.
    #[serde(skip)]
    pub automation_interval: Option<u64>,
    /// The configuration generation that dispatched this check.
    #[serde(skip)]
    pub automation_generation: Option<u64>,
    /// The original Automation occurrence this run serves.
    #[serde(skip)]
    pub automation_scheduled_at: Option<Timestamp>,
    /// Whether Run now requested this run.
    #[serde(skip)]
    pub automation_manual: bool,
    /// The Space-assembled Automation context, kept for replay.
    #[serde(skip)]
    pub automation_instruction: Option<String>,
    /// The creating session's IANA time zone.
    #[serde(skip)]
    pub session_time_zone: Option<String>,
    /// The UI locale the User reads, when the Run was queued from a Client.
    ///
    /// Only a supported locale is recorded. It configures the prompt's tool
    /// label language and is not part of the wire view.
    #[serde(skip)]
    pub locale: Option<String>,
    /// The wall-clock deadline chosen for this run's origin.
    #[serde(skip)]
    pub budget_deadline: Option<Timestamp>,
    /// When the Run was queued.
    ///
    /// Captured from the `RunQueued` event so automation admission windows
    /// and cold reads keep the enqueue time after the event leaves Hot state.
    /// It is not part of the wire view.
    #[serde(skip)]
    pub queued_at: Option<Timestamp>,
    /// The Message that started it.
    pub message: Id,
    /// The Group Thread of that Message when the Run was queued.
    ///
    /// The Thread is captured at queue time: a later Message under the same
    /// identifier must not move a queued Run into another Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<Id>,
    /// The Subagent this Run works for, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Id>,
    /// The title the parent Bot gave the Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_title: Option<String>,
    /// The parent Run that spawned the Subagent. Not part of the wire view.
    #[serde(skip)]
    pub subagent_parent: Option<Id>,
    /// The delegated input this Run's Model reads.
    ///
    /// It is serialized so a snapshot restore keeps a Subagent's request; the
    /// acting User may already read the parent's tool call that names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// The last answer a Subagent Run produced, kept after its reply history
    /// is pruned so the parent can still read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Whether a main Run has read this Subagent Run's result.
    #[serde(default)]
    pub delivered: bool,
    /// The cursor of the event that queued it.
    pub seq: Seq,
    /// The cursor of the event that started it, when it started.
    #[serde(skip)]
    pub started: Option<Seq>,
    /// The event time of the Run's `RunStarted` event; absent while queued.
    ///
    /// A Run resumed after a wait keeps its original start time: the record
    /// carries no resume timestamp or accumulated active time. A client that
    /// reopens a running Run uses it as the start clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<Timestamp>,
    /// The event time of the end, when it ended. Not part of the wire view.
    #[serde(skip)]
    pub finished_at: Option<Timestamp>,
    /// Its status.
    pub status: RunStatus,
    /// The Bot's reply Message, when it succeeded.
    pub reply: Option<Id>,
    /// The usage the Model reported.
    pub usage: Option<Usage>,
    /// The last event that changed this Run's authoritative usage total.
    #[serde(default = "seq_zero")]
    pub usage_seq: Seq,
    /// The failure, when it failed.
    pub error: Option<String>,
    /// The stable class of the failure, when it is known.
    ///
    /// It is the slug `RunFinished::error_code` recorded. A record written
    /// before the field existed carries none, unless its failure text is one
    /// of the fixed sentences an older version wrote: a cold read recognizes
    /// those and fills the class in. A successful Run carries none, and a
    /// client that reads none explains the failure text alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// The approval the run waits on, while it is undecided.
    pub approval: Option<Id>,
    /// The Credential request the run is waiting on while pending, and then
    /// holding after `VaultSaved` until `VaultAnswered` records the tool
    /// result.
    pub vault_request: Option<Id>,
    /// The Question the run waits on, while it is undecided.
    #[serde(default)]
    pub question: Option<Id>,
    /// The directory the run works in: the directory the User named, or the
    /// folder configuration pinned when the run started; absent uses the Bot's
    /// own folder.
    pub cwd: Option<String>,
    /// Whether the User named that directory for this run, which makes it a
    /// write root for this run alone.
    ///
    /// A record written before the marker existed cannot tell, so it is false
    /// and a restore refuses the run instead of widening its directory into a
    /// write root. It is not part of the wire view.
    #[serde(skip)]
    pub cwd_writable: bool,
    /// Whether `cwd` came from the Bot's or Computer's configuration when the
    /// Run started instead of naming a directory the User chose.
    ///
    /// A started Run keeps the recorded folder when configuration changes or
    /// the Bot moves; a record written before the marker existed reads false,
    /// and a Run that never recorded a context stays on the Bot's folder. It is
    /// not part of the wire view.
    #[serde(skip)]
    pub cwd_configured: bool,
    /// A write folder allowed for the next action: the action an answered
    /// grant approval resumed, whether or not the answer also lasts.
    pub once_grant: Option<String>,
    /// A read-only folder allowed for the next action: the action an answered
    /// read approval resumed. It never becomes a write root.
    #[serde(skip)]
    pub once_read_grant: Option<String>,
    /// The Computer the run started on, from the projection's replay.
    ///
    /// A move after the start does not change it: the run keeps the Computer
    /// it began on. It is not part of the wire view.
    #[serde(skip)]
    pub computer: Option<Id>,
    /// The access the run's actions carry, fixed when it started.
    ///
    /// A change to the Bot's access after the start applies to the next run,
    /// not this one. A record written before the event existed has none, and
    /// the Bot's current access answers for it. It is not part of the wire
    /// view.
    #[serde(skip)]
    pub access: Option<AccessView>,
    /// The completed steps, in order.
    pub steps: Vec<StepView>,
    /// The actions, in order.
    pub actions: Vec<ActionView>,
    /// The plan the Run holds now, oldest line first; empty when it wrote none
    /// or cleared it.
    #[serde(default)]
    pub plan: Vec<PlanEntry>,
    /// Whether the Run read text it did not write (the aggregate level).
    ///
    /// It covers its own Computer's shell, file, screen, and Computer MCP
    /// reads as well as content from outside the Space's own machines. It is
    /// rebuilt from the record, so a restart cannot launder a tainted Run:
    /// `false` is clean, and a missing value (a Run that has not finished, or
    /// a record written before the field existed) is treated as tainted. The
    /// narrower [`Self::external_taint`] drives Auto review and the Standard
    /// Automation and routine Space management gates.
    #[serde(default)]
    pub tainted: Option<bool>,
    /// Whether the Run read content from outside the Space's own machines.
    ///
    /// It is the narrower level Auto review and the Standard Automation and
    /// routine Space management gates read: `true` means a Space MCP answer,
    /// an open-web read, a Library Page, an `externalRead` script, an SSH
    /// Computer, a Watcher or ProcessEvent input, or a Subagent that read one
    /// reached the Run. Hosted and Local Computers in the same Space never
    /// count as external to each other. It is rebuilt from the record, so a
    /// restart cannot launder a Run: `false` is clean, and a missing value (a
    /// Run that has not finished, or a record written before the field
    /// existed) is treated as external.
    #[serde(default)]
    pub external_taint: Option<bool>,
    /// Why the run stands aside, when it does.
    ///
    /// It is a wait of the live state rather than authority: a run with no
    /// wait reads as absent, and a later wait replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<RunWaitView>,
}

/// An action a run waits to run until its acting User answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ApprovalView {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on.
    pub computer: Id,
    /// The Computer a `transfer_file` action copies from, when its card was
    /// written; absent on every other card and in a record written before the
    /// field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transfer_from: Option<Id>,
    /// The application this card asks about, when it asks to observe or
    /// operate one; absent on every other card and in a record written before
    /// application approvals existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app: Option<neha::record::ApprovalApp>,
    /// The Chat.
    pub chat: Id,
    /// The Thread that holds the waiting Run, when its request came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Subagent whose Run asks, when its Run is a Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent_title: Option<String>,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action runs with.
    #[ts(type = "Record<string, unknown>")]
    pub arguments: serde_json::Value,
    /// A short text a User reads.
    pub summary: String,
    /// Why the run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask.
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    pub lasting_scope: Option<ApprovalScope>,
    /// The sanitized scope shown to a reader; the raw scope above stays exact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lasting_scope_display: Option<ApprovalScope>,
    /// The MCP server the action calls, when its tool belongs to one.
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    pub grant_folder: Option<String>,
    /// The folder a read-only grant answer covers, when the reason is a read
    /// grant. Absent in a record written before read cards existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_grant_folder: Option<String>,
    /// The directory the run works in, when it named one.
    pub cwd: Option<String>,
    /// The target Computer's path style when the card was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path_style: Option<neha::folder::PathStyle>,
    /// The digest of the target SSH Computer's settings when the card was
    /// written; absent on every other card and in a record written before an
    /// SSH card recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_settings: Option<String>,
    /// The digest of the source SSH Computer's settings when a
    /// `transfer_file` card was written; absent on every other card and in a
    /// record written before a copy card recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transfer_from_settings: Option<String>,
    /// The host key fingerprint the Primary Bot probed for an SSH Computer it
    /// is about to create, pinned when the card was written.
    ///
    /// Dispatch passes it to the create command and refuses to create the
    /// Computer if the server no longer presents it. Every other card, and a
    /// record written before the field existed, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ssh_host_key_fingerprint: Option<String>,
    /// The remote MCP URL install plan a Space management card pins.
    ///
    /// Every other card, and a record written before the field existed,
    /// carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mcp_url_plan: Option<neha::record::PinnedMcpUrlApproval>,
    /// The cautions the User reads before allowing the action.
    pub cautions: Vec<Caution>,
    /// The answer, once the acting User gave one.
    pub decided: Option<bool>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// The sentence Auto review gave for asking, when it raised the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_reason: Option<String>,
    /// Why a `Review` card asked for confirmation, derived from the Run's
    /// origin and external taint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_context: Option<ApprovalReviewContext>,
    /// Whether Auto review was selected but no review Model was available, so
    /// the card fell back to the User's confirmation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_unavailable: bool,
    /// Whether Auto review was selected but the reviewer did not finish, so
    /// the card asks the User.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_failed: bool,
    /// The exact `http://` page origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_fill_origin: Option<String>,
    /// The editable outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outgoing_draft: Option<neha::record::OutgoingDraft>,
    /// The final edited draft values the User sent, once answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decided_outgoing_draft: Option<neha::record::OutgoingDraftValues>,
    /// Whether the request expired without an answer.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub expired: bool,
    /// Whether the waiting reply was made before a User held the screen.
    ///
    /// The resumed step does not run the Computer calls such a reply asked
    /// for; this is live state rebuilt from the card's event.
    #[serde(skip)]
    pub handoff: bool,
    /// The cursor of `approval.requested`.
    pub seq: Seq,
}

/// Why a `Review` approval card asked for confirmation, derived from the Run's
/// origin and external taint so clients show an honest reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "state.ts")]
pub enum ApprovalReviewContext {
    /// A background process wake (`ProcessEvent`) without known external taint.
    ProcessWake,
    /// A background process wake whose upstream lineage referenced external content.
    ProcessWakeExternal,
    /// An Automation Run without known external taint.
    Automation,
    /// An Automation Run that referenced external content.
    AutomationExternal,
    /// A Subagent or Subagent delivery Run.
    Subagent,
    /// An owner Run that referenced external content.
    ExternalContent,
}

/// The Approval fields a Group member may read without answering it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ApprovalAudienceView {
    /// The Approval.
    pub approval: Id,
    /// The Conversation that holds it.
    pub conversation: Id,
    /// The Thread that holds the waiting Run, when its request came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Bot that asked.
    pub bot: Id,
    /// The Computer the run works on.
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub computer: Id,
    /// The application this card asks about, when it asks to observe or
    /// operate one; absent on every other card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app: Option<neha::record::ApprovalApp>,
    /// The Subagent whose Run asks, when its Run is a Subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subagent_title: Option<String>,
    /// The action that waits.
    #[ts(as = "Option<Id>")]
    #[ts(optional)]
    pub action: Id,
    /// The tool the Bot would call.
    pub tool: String,
    /// The MCP server the action calls, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<Id>,
    /// The arguments the action runs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>")]
    #[ts(optional)]
    pub arguments: Option<serde_json::Value>,
    /// A short text a User reads.
    #[ts(as = "Option<String>")]
    #[ts(optional)]
    pub summary: String,
    /// Why the run asks.
    #[ts(as = "Option<ApprovalReason>")]
    #[ts(optional)]
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask, so a
    /// reader keeps the real command open as the Acting User's card does.
    /// Absent only in a projection written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ambiguous: Option<bool>,
    /// The reviewer's one-sentence reason, when Auto review asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_reason: Option<String>,
    /// Why a `Review` card asked for confirmation, derived from the Run's
    /// origin and external taint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review_context: Option<ApprovalReviewContext>,
    /// Whether Auto review was selected but no review Model was available, so
    /// the card fell back to the User's confirmation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_unavailable: bool,
    /// Whether Auto review was selected but the reviewer did not finish, so
    /// the card asks the User.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_failed: bool,
    /// The exact `http://` page origin pinned by a one-time approval for a
    /// non-card Vault fill on an unencrypted page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub http_fill_origin: Option<String>,
    /// The outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outgoing_draft: Option<neha::record::OutgoingDraft>,
    /// The final edited draft values the User sent, once answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decided_outgoing_draft: Option<neha::record::OutgoingDraftValues>,
    /// The cautions the Space recorded.
    pub cautions: Vec<Caution>,
    /// What an "Always allow" would allow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lasting_scope: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cwd: Option<String>,
    /// The User whose answer the Approval waits for.
    pub waiting_on: Id,
    /// The answer, once it was given.
    pub decided: Option<bool>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_at: Option<Timestamp>,
    /// Whether the request expired without an answer.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub expired: bool,
    /// Whether this viewer may answer the waiting Approval.
    pub can_answer: bool,
    /// Whether this viewer is the direct (L1) responder for the Approval.
    ///
    /// A direct responder is the Acting User, the Local Computer's owner, a
    /// Space management approver, or a Group/Board writer who inherits an
    /// orphaned Approval after its Acting User lost the right to answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
    /// Whether only the owner of the Local Computer the action touches may
    /// answer it. Derived for the reader-safe L3 notice.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_only: bool,
    /// Whether this reader may give a lasting answer to this card: the
    /// machine's owner, on an application card that offers a lasting grant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_last: bool,
}

/// A lasting rule a User gave a Bot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct RuleView {
    /// The rule.
    pub rule: Id,
    /// The Bot it constrains.
    pub bot: Id,
    /// The User who made it.
    pub user: Id,
    /// Whether matching actions ask or run without asking.
    pub effect: RuleEffect,
    /// The tool name.
    pub tool: String,
    /// The shell command prefix a matching shell action starts with.
    pub command_prefix: Option<String>,
    /// The path prefix a matching file action's path starts with.
    pub path_prefix: Option<String>,
    /// The MCP server whose tool a matching call names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill whose script a matching `run_skill_script` action runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script a matching `run_skill_script` action runs, within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Whether the answer to a first screen use wrote this rule.
    ///
    /// Only such a rule covers a screen action, and the record rebuilds it on
    /// every start, so a rule from before the tag asks again.
    #[serde(default)]
    pub screen: bool,
    /// The specific Local Computer an app-control consent covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_computer: Option<Id>,
    /// The Computer whose actions this rule covers.
    ///
    /// Absent covers the Bot's Home Computer only, so a rule written before a
    /// Bot could use a second Computer never reaches a granted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The cursor of `rule.added`.
    pub seq: Seq,
}

/// One effective approval exception for a User.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct ApprovalExceptionView {
    /// The stored identifier, or `builtin:payments` for the built-in exception.
    pub id: String,
    /// Whether matching actions ask first or need not ask in Auto review.
    pub effect: RuleEffect,
    /// The User's plain-language rule; empty for the built-in exception.
    pub text: String,
    /// Whether the exception is active.
    pub enabled: bool,
    /// When the User added it, in microseconds since the Unix epoch.
    pub created_at: i64,
}

/// One persisted experimental (`Labs`) override row in Space state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabsOverrideRecord {
    /// Whether the override explicitly enables (`true`) or disables (`false`)
    /// the flag. Resets delete the row instead of storing a tombstone.
    pub enabled: bool,
    /// Record sequence number of the last `neha.labs.set` event that wrote this row.
    pub updated_seq: i64,
}

/// One entry of a Bot's memory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct MemoryView {
    /// The entry.
    pub memory: Id,
    /// The Bot whose memory holds it.
    pub bot: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; absent for an owner entry.
    pub scope_id: Option<Id>,
    /// The entry's author: the User for a rule, the Bot for a note.
    pub author: Id,
    /// Whether the author is the Bot.
    pub author_bot: bool,
    /// The User the Bot acted for when it wrote the entry.
    pub acting: Id,
    /// The Message, run, or command that wrote it.
    pub source: Id,
    /// What kind of thing wrote it.
    pub source_kind: MemorySourceKind,
    /// Its text.
    pub text: String,
    /// When the record wrote it.
    pub at: Timestamp,
    /// The cursor of `memory.added`.
    pub seq: Seq,
    /// Whether a later entry replaced it; a replaced entry applies to nothing.
    pub superseded: bool,
    /// The entry that replaced it, when one did.
    pub superseded_by: Option<Id>,
}

impl MemoryView {
    /// Returns whether a User may remove this entry.
    ///
    /// The owner removes any entry; another User removes the entries their
    /// words gave and the notes the Bot wrote while acting for them.
    #[must_use]
    pub fn removable_by(&self, acting: Id, owner: Id) -> bool {
        acting == owner || self.author == acting || (self.author_bot && self.acting == acting)
    }
}

/// One Question a Bot asked the acting User.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct QuestionView {
    /// The Question.
    pub question: Id,
    /// The Bot Message that carries its Card.
    pub message: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// What the User reads and may answer.
    pub input: QuestionInput,
    /// The answer, once the acting User gave one.
    pub decision: Option<QuestionDecision>,
    /// The User Message that carries the answer; absent when skipped or unanswered.
    pub answer: Option<Id>,
    /// Whether the Question expired without an answer.
    pub expired: bool,
    /// Whether the Run ended before the Question was answered.
    #[serde(default)]
    pub closed: bool,
    /// When an unattended run's Question expires; absent for an attended run.
    pub expires_at: Option<Timestamp>,
    /// The cursor of `neha.question.requested`.
    pub seq: Seq,
}

impl QuestionView {
    /// Returns whether the User still has to answer the Question.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.decision.is_none() && !self.expired && !self.closed
    }

    /// Returns the exact text the Model reads for this Question.
    #[must_use]
    pub fn output(&self) -> Option<&str> {
        if self.expired {
            Some("expired")
        } else {
            self.decision.as_ref().and_then(QuestionDecision::output)
        }
    }
}

/// An Automation as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct AutomationView {
    /// The Automation identifier.
    pub work: Id,
    /// The Bot that performs it.
    pub bot: Id,
    /// The Chat or Group its results return to.
    pub conversation: Id,
    /// The User who created it and receives its results.
    pub creator: Id,
    /// Its short display name.
    pub name: String,
    /// Its schedule or Watcher.
    pub trigger: AutomationTrigger,
    /// The instruction a normal run receives.
    pub prompt: String,
    /// The User who last wrote its prompt.
    ///
    /// Auto review reads it to prove the prompt that authorizes an Automation
    /// write is still its creator's: a Bot owner's edit moves authority to that
    /// owner and fails the review closed. A record written before the
    /// projection kept the author reads as `None`.
    #[serde(skip)]
    pub prompt_author: Option<Id>,
    /// The creator's IANA time zone at creation.
    pub time_zone: String,
    /// Whether the work is paused.
    pub paused: bool,
    /// Whether a one-time work has fired and is kept until removal.
    pub done: bool,
    /// The next due instant; absent while paused or done.
    pub next_due: Option<Timestamp>,
    /// Consecutive failed normal runs.
    pub failures: u32,
    /// The cursor of the event that created or last changed it.
    pub seq: Seq,
    /// Monotonic Watcher/Schedule configuration generation.
    #[serde(skip)]
    pub trigger_generation: u64,
    /// The last failed normal run, used only for auto-pause idempotency.
    #[serde(skip)]
    pub last_failed_run: Option<Id>,
    /// The last Watcher fingerprint. It is implementation detail, not wire data.
    #[serde(skip)]
    pub fingerprint: Option<String>,
    /// Whether the caller may change this Automation: its creator or the Bot's
    /// owner. It is filled per read, so the stored entity never carries it.
    /// Absent means the reader may not manage it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub can_manage: Option<bool>,
    /// Whether the active workday calendar knows the local year of `next_due`.
    ///
    /// It is filled per read, so the stored entity never carries it. Absent
    /// when the work is not on a workday calendar or has no next due instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workday_calendar_known: Option<bool>,
    /// Whether this Webhook Automation has a sealed access secret configured.
    ///
    /// Filled per read for a Webhook Automation; an absent field and any other
    /// trigger read as false. The secret itself never enters the record.
    #[serde(default)]
    pub webhook_secret_configured: bool,
    /// How many admitted external deliveries wait for this Webhook Automation
    /// to finish its active Run. Filled per read; zero for other triggers.
    #[serde(default)]
    pub webhook_queued_count: u32,
}

/// One Automation occurrence in history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct AutomationFireView {
    /// The original scheduled instant.
    pub scheduled_at: Timestamp,
    /// When the Space recorded the outcome.
    pub fired_at: Timestamp,
    /// What the occurrence did.
    pub outcome: AutomationOutcome,
    /// The normal or quiet run's current status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_status: Option<RunStatus>,
    /// The run's failure or stale explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_error: Option<String>,
}
