use crate::state::{BotUsage, BotView, ChatView, ComputerView};
use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use neha::record::BotAccess;
use neha::surface::{BotPicture, BotResponseMode, ThinkingLevel};
use neha::template::{BotTemplateSummary, TemplateSecretHit};
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One Bot as `bot_list` and `bot_show` answer it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotListEntry {
    /// The projected Bot.
    #[serde(flatten)]
    pub bot: BotView,
    /// The caller's Chat with the Bot, or null when they have not opened one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub viewer_chat: Option<Id>,
    /// Whether the Bot is the caller's Primary Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub primary: Option<bool>,
}

/// The Bot, its Computer, and the caller's Chat with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotShowResult {
    /// The Bot as the caller reads it.
    pub bot: BotListEntry,
    /// Its Computer.
    pub computer: ComputerView,
    /// The caller's Chat, or null when they have not opened one.
    pub chat: Option<ChatView>,
}

/// The identity of the Chat a new Bot answers in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatIdentity {
    /// The Chat.
    pub id: Id,
    /// Its owner.
    pub owner: Id,
    /// Its Bot.
    pub bot: Id,
}

/// The Bot a `bot_create` made, as the create answer carries it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCreatedView {
    /// The Bot identifier.
    pub id: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Who else may use it.
    pub access: BotAccess,
    /// Whether its owner lets it manage their Bots and Groups.
    pub manage_bots: bool,
    /// Its name.
    pub name: String,
    /// A one-line description of what it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    /// The lasting instructions its owner gave it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub instructions: Option<String>,
    /// The folder name it locks inside its Computer's Workspace; absent for a
    /// Bot recorded before names were locked, which keeps using its own id.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "workspace_dir"
    )]
    #[ts(optional = nullable)]
    pub working_dir: Option<String>,
    /// Its Computer.
    pub computer: Id,
    /// Its Chat with the owner.
    pub chat: Id,
    /// The Chat the command's creator reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub viewer_chat: Option<Id>,
    /// Whether it may write outside its Workspace fence.
    pub full_access: bool,
    /// Extra folders outside its Workspace it may write.
    pub grants: Vec<String>,
    /// Extra folders it may read. A create answer may omit the field; the
    /// projection that names the Bot supplies it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_grants: Option<Vec<String>>,
    /// Its thinking level.
    pub thinking: Option<ThinkingLevel>,
    /// Its Model.
    pub model: Option<Id>,
    /// The name of the Model it chose, when one was named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub model_name: Option<String>,
    /// The picture it shows.
    pub picture: BotPicture,
    /// How it answers unaddressed Group Messages.
    pub response_mode: BotResponseMode,
    /// Its Model usage.
    pub usage: BotUsage,
}

/// The Bot, Computer, and Chat a `bot_create` made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotCreateResult {
    /// The new Bot.
    pub bot: BotCreatedView,
    /// Its Computer.
    pub computer: ComputerView,
    /// Its Chat's identity.
    pub chat: ChatIdentity,
    /// The User whose command it was, when the recorded answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user: Option<Id>,
}

/// The Bot a `bot_update` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotUpdateResult {
    /// The changed Bot.
    #[serde(flatten)]
    pub bot: BotView,
    /// The User whose command it was.
    pub user: Id,
}

/// The Bot and access a `bot_sharing` recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotSharingResult {
    /// The Bot as the caller reads it.
    #[serde(flatten)]
    pub bot: BotListEntry,
    /// The User who answered.
    pub user: Id,
}

/// The Bot's move between Computers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotMoveResult {
    /// The moved Bot.
    pub bot: BotView,
    /// The Computer it left.
    pub from: ComputerView,
    /// The Computer it works on now.
    pub to: ComputerView,
}

/// The Bot a `bot_delete` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotDeleteResult {
    /// The removed Bot.
    pub bot: Id,
    /// Always true.
    pub deleted: bool,
    /// The User whose command it was.
    pub user: Id,
    /// The standalone Boards whose scheduling the deletion repeated.
    ///
    /// A retry replays this recorded set instead of scanning every Board. The
    /// field is additive and clients may ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub boards: Option<Vec<Id>>,
    /// The Computer whose Workspace the deletion cleans up, when the removed
    /// Bot had a folder to remove.
    ///
    /// A retry reads the recorded pair with `workspace_dir` to remove the same
    /// empty folder instead of looking the Bot up after its removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace_computer: Option<Id>,
    /// The folder name inside `workspace_computer` the deletion removes when it
    /// is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace_dir: Option<String>,
}

/// One memory entry as a listing names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryEntry {
    /// The entry.
    pub memory: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; null for an owner entry.
    pub scope_id: Option<Id>,
    /// The entry's author.
    pub author: Id,
    /// Whether the author is the Bot.
    pub author_bot: bool,
    /// The Message, run, or command that wrote it.
    pub source: Id,
    /// What kind of thing wrote it.
    pub source_kind: MemorySourceKind,
    /// The entry's text in UTF-8 bytes.
    pub size: usize,
    /// Whether the User reads the entry's text.
    pub readable: bool,
    /// Whether the User may remove the entry.
    pub removable: bool,
    /// The entry's text, present only when the User reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// The answer of `memory_list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryListResult {
    /// One Bot's memory.
    pub entries: Vec<MemoryEntry>,
    /// How many bytes each kind holds.
    pub used: std::collections::HashMap<MemoryKind, usize>,
    /// How many bytes each kind may hold.
    pub limits: std::collections::HashMap<MemoryKind, usize>,
}

/// The entry a memory save recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemorySaveResult {
    /// The entry.
    pub memory: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; null for an owner entry.
    pub scope_id: Option<Id>,
    /// The entries it replaced.
    pub replaced: Vec<Id>,
    /// How many bytes each kind has left.
    pub remaining: std::collections::HashMap<MemoryKind, usize>,
    /// The User whose command it was.
    pub user: Id,
}

/// The entry a memory removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct MemoryRemoveResult {
    /// The entry.
    pub memory: Id,
    /// The User whose command it was.
    pub user: Id,
}

/// How one recommended plugin of a template stands in this Space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotTemplatePluginState {
    /// The plugin is installed in the Space and enabled.
    Installed,
    /// The plugin is installable but not enabled for the Space.
    Available,
    /// The plugin identifier names no plugin this Space knows.
    Unknown,
}

/// One recommended plugin of a template as `bot_template_preview` matches it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePluginStatus {
    /// The plugin identifier the template recommends.
    pub plugin_id: String,
    /// The plugin's display name from the template.
    pub name: String,
    /// Why the template recommends the plugin.
    pub reason: String,
    /// Whether the Space has the plugin installed, can install it, or cannot
    /// resolve it.
    pub state: BotTemplatePluginState,
    /// The installed plugin a matching enabled or disabled plugin names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub installed_plugin: Option<Id>,
    /// Whether the caller may enable or install the plugin now.
    pub can_install: bool,
}

/// The answer of `bot_template_preview`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePreviewResult {
    /// The template file's lowercase hex SHA-256 digest.
    pub file: String,
    /// The template file's size in bytes.
    pub size: u64,
    /// The template's bounded summary and counts.
    pub template: BotTemplateSummary,
    /// Each recommended plugin's standing in this Space.
    pub plugins: Vec<BotTemplatePluginStatus>,
    /// Whether the caller may install recommended plugins into the Space.
    pub can_install_plugins: bool,
    /// Whether this Space keeps skills as instructions only and never runs
    /// their scripts.
    pub skills_instructions_only: bool,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
    /// Whether a hard-blocked credential keeps the template from importing.
    pub hard_blocked: bool,
}

/// The answer of `bot_template_export`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateExportResult {
    /// The stored `.neha-bot` file's lowercase hex SHA-256 digest.
    pub file: String,
    /// A safe file name ending in `.neha-bot`.
    pub file_name: String,
    /// The template's name.
    pub name: String,
    /// The stored template's size in bytes.
    pub size: u64,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
}

/// The answer of `bot_template_import`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateImportResult {
    /// The new Bot.
    pub bot: Id,
    /// The new Bot's Chat with its owner.
    pub chat: Id,
    /// The Computer the new Bot works on.
    pub computer: Id,
    /// The name the new Bot was created with.
    pub name: String,
    /// Every scan hit, both blocking and soft.
    pub warnings: Vec<TemplateSecretHit>,
    /// The recommended plugins the import enabled for the new Bot.
    pub enabled_plugins: Vec<String>,
    /// The recommended plugins the import skipped.
    pub skipped_plugins: Vec<String>,
}

/// The answer of `bot_template_publish`.
///
/// The raw bearer token and the public URL stay out of the command result and
/// its recorded copy; the owner reads the link through `bot_template_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplatePublishResult {
    /// The Bot whose public template link was published.
    pub bot: Id,
}

/// The answer of `bot_template_status`.
///
/// Only the Bot's owner may read it. Every field but `bot` is absent when the
/// Bot never published a link; a revoked link keeps its timestamps but no URL
/// or snapshot digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateStatusResult {
    /// The Bot whose public template link was read.
    pub bot: Id,
    /// The public link URL while the link is active and the deployment serves
    /// public template links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// When the Bot first published its link, kept across updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub published_at: Option<Timestamp>,
    /// When the link last changed, or `None` when it was never published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_at: Option<Timestamp>,
    /// When the owner revoked the link, or `None` while it is active or was
    /// never published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revoked_at: Option<Timestamp>,
    /// The lowercase hex SHA-256 of the published snapshot bytes, when one is
    /// stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot: Option<String>,
}

/// The answer of `bot_template_revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTemplateRevokeResult {
    /// The Bot whose public template link was revoked.
    pub bot: Id,
    /// Whether an active link was revoked; `false` when none was active.
    pub revoked: bool,
}

/// The answer of `bot_temp_chat_create` and `bot_temp_chat_status`.
///
/// Only the Bot's owner may read it. When no temporary link is active (or the
/// link has expired), `active` is `false` and the URL and timestamps are
/// omitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTempChatStatusResult {
    /// The Bot whose temporary chat link was read or created.
    pub bot: Id,
    /// Whether an unexpired temporary chat link is currently active.
    pub active: bool,
    /// The public temporary chat URL while the link is active and the
    /// deployment serves public links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// When the active temporary chat link was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub created_at: Option<Timestamp>,
    /// When the active temporary chat link expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_at: Option<Timestamp>,
    /// How many visitor messages have been sent through the active link.
    pub used_messages: u32,
    /// The maximum visitor messages allowed over the link's lifetime.
    pub max_messages: u32,
}

/// The answer of `bot_temp_chat_revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotTempChatRevokeResult {
    /// The Bot whose temporary chat link was revoked.
    pub bot: Id,
    /// Whether an active link was revoked; `false` when none was active.
    pub revoked: bool,
}
