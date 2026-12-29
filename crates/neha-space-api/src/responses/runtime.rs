use crate::state::ComputerView;
use neha::id::Id;
use neha::record::{SkillLibrary, SkillSaveReason};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate, VaultVariable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

/// What a Space's Hosted Computers can serve.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerCapability {
    /// Whether this Space runs worker-backed Hosted Computers.
    #[serde(alias = "desktops")]
    pub hosted_computers: bool,
    /// How many Hosted Computers the caller may create.
    pub limit: u32,
    /// How many the caller has.
    pub used: u32,
    /// How many Hosted Computers the Space may create.
    pub space_limit: u32,
    /// How many the Space has.
    pub space_used: u32,
    /// The deployment's maximum per-User Hosted Computer quota, when configured.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "max_desktops_per_user"
    )]
    #[ts(optional)]
    pub max_hosted_computers_per_user: Option<u32>,
    /// The deployment's maximum per-Space Hosted Computer quota, when configured.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "max_desktops_per_space"
    )]
    #[ts(optional)]
    pub max_hosted_computers_per_space: Option<u32>,
    /// Whether Hosted Computers stay awake.
    pub always_on: bool,
    /// Whether Compute applies to this Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_supported: Option<bool>,
    /// The effective Hosted Compute rate in micro-USD per hour (or milli-credits
    /// per hour when `compute_billed_in_credits` is true); `0` is Free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_rate_micro_usd_per_hour: Option<u64>,
    /// Whether Hosted Compute on this Space bills Account Credits (multi-Space Hosted)
    /// instead of USD against the Space Member monthly limit (single-Space Hosted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_billed_in_credits: Option<bool>,
    /// Whether the Operator paused Hosted Computers deployment-wide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub compute_paused: Option<bool>,
}

/// What a `computer_permission_request` opened on a Local Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerPermissionRequestResult {
    /// The readable outcome the Local Computer returned.
    pub message: String,
}

/// What one `computer_mcp_config_get` or `computer_mcp_config_set` answered.
///
/// The Computer's local server table travels only in this owner-only answer:
/// the Space never records it, and a non-owner is refused the command itself.
/// `error` carries the daemon's readable refusal (for example an unusable
/// configuration file or a validation failure) while `servers` keeps the
/// configuration the machine currently serves, so Settings can show the
/// reason beside the existing server list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMcpConfigResult {
    /// The servers the Computer currently serves; empty when none is
    /// configured or when the configuration could not be read.
    pub servers: Vec<neha::computer::ComputerMcpServerConfig>,
    /// Why the Computer refused to read or save its configuration; absent on
    /// success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// One tool returned by `computer_mcp_test`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMcpTestTool {
    /// The tool's name on the server.
    pub name: String,
    /// What the tool does, when the server described it.
    #[serde(default)]
    pub description: String,
}

/// What one `computer_mcp_test` answered for a configured Computer-local MCP
/// server.
///
/// A test starts the saved server on the owner's Computer (or reuses its live
/// process) and asks for its tool list. Failure reasons are scrubbed of Vault
/// values exposed to the Computer before reaching the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMcpTestResult {
    /// The tested server's configured name.
    pub server: String,
    /// Whether the server completed its MCP handshake and answered `tools/list`.
    pub connected: bool,
    /// How many tools the server reported when connected.
    pub tool_count: u32,
    /// The tools reported by the server, capped for display.
    #[serde(default)]
    pub tools: Vec<ComputerMcpTestTool>,
    /// Why the server could not start or list its tools; absent on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// The Desktop a reset cleared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerResetResult {
    /// The Desktop.
    pub computer: Id,
    /// The Bots that stayed on it.
    pub bots: Vec<Id>,
    /// Its kind; always `hosted`.
    pub kind: String,
    /// The User who asked.
    pub user: Id,
}

/// A Machine command's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerMachineResult {
    /// The Computer as the caller reads it.
    pub computer: ComputerView,
}

/// One managed Computer in the Operator's inventory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminRow {
    /// The Computer.
    pub id: Id,
    /// Its owner.
    pub owner: Id,
    /// Its owner's display name.
    pub owner_name: String,
    /// Its name.
    pub name: String,
    /// Whether it is the Space Computer.
    pub space: bool,
    /// Whether its channel is up.
    pub online: bool,
    /// Whether it has a screen backend.
    pub screen: bool,
    /// Whether a worker-backed Desktop is asleep.
    pub asleep: bool,
    /// Whether a worker-backed Desktop is starting.
    pub starting: bool,
    /// Whether a worker-backed Desktop is restoring its archived Workspace.
    ///
    /// `Some(true)` only while the Workspace restore is in flight; every other
    /// state omits the field so an older reader keeps showing the ordinary
    /// starting state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restoring: Option<bool>,
    /// Whether the most recent Worker start attempt for this Hosted Computer
    /// failed; cleared when a new start begins or the Worker comes online.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_failed: Option<bool>,
    /// The Bots that work on it.
    pub bots: Vec<ComputerAdminBot>,
}

/// One Bot row of a managed Computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminBot {
    /// The Bot.
    pub id: Id,
    /// Its name.
    pub name: String,
}

/// The managed Computers an Admin may stop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerAdminInventory {
    /// The Computers.
    pub computers: Vec<ComputerAdminRow>,
}

/// The Computer a delete removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerDeleteResult {
    /// The removed Computer.
    pub computer: Id,
    /// Its owner.
    pub owner: Id,
}

/// One Computer Grant and the Computer it now covers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ComputerGrantResult {
    /// The Computer as its owner reads it, with its Bot roster.
    pub computer: ComputerView,
    /// The Bot the grant names.
    pub bot: Id,
    /// The Computer's owner, which a replayed command reads.
    pub owner: Id,
}

/// One skill a library holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct Skill {
    /// The Skill identifier.
    pub id: Id,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The body of its `SKILL.md`.
    pub body: String,
    /// The scripts it carries.
    pub scripts: Vec<neha::record::SkillScript>,
    /// The reference documents it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub references: Option<Vec<neha::record::SkillFile>>,
    /// The assets it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assets: Option<Vec<neha::record::SkillFile>>,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default)]
    pub bot: Option<Id>,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub plugin: Option<Id>,
}

/// One script of one Skill, with its content when it is readable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDetailScript {
    /// The script's file name.
    pub name: String,
    /// The digest of its bytes.
    pub sha256: String,
    /// Its text, when the answer carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content: Option<String>,
}

/// The authorized contents of one Skill.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDetail {
    /// The Skill.
    pub skill: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    pub bot: Option<Id>,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The body of its `SKILL.md`.
    pub body: String,
    /// The scripts it carries.
    pub scripts: Vec<SkillDetailScript>,
    /// The reference documents it carries.
    pub references: Vec<neha::record::SkillFile>,
    /// The assets it carries.
    pub assets: Vec<neha::record::SkillFile>,
    /// The User who added it.
    pub by: Id,
    /// The package that brought it, when one did.
    pub plugin: Option<Id>,
    /// Whether the answer dropped script content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// The write answer of one Skill change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillUpdateSummary {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The names of its scripts.
    pub scripts: Vec<String>,
    /// The User who changed it.
    pub user: Id,
}

/// The Skill a `skill_add` created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillAddResult {
    /// The Skill.
    pub skill: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    pub bot: Option<Id>,
    /// Its name.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The names of its scripts.
    pub scripts: Vec<String>,
}

/// The Skill a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillRemoveResult {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// The Skill a Bot enabled or disabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotSkillResult {
    /// The Bot.
    pub bot: Id,
    /// The Skill.
    pub skill: Id,
    /// The Skill's name.
    pub name: String,
    /// Whether the Bot has it enabled now.
    pub enabled: bool,
}

/// The Skill a confirmed `skill_save` draft saved or updated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDraftConfirmResult {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
    /// The title the owner reads.
    pub title: String,
    /// Whether the save replaced an existing Skill's document.
    pub updated: bool,
    /// The library that holds it.
    pub library: SkillLibrary,
}

/// The draft a `skill_draft_dismiss` closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDraftDismissResult {
    /// The draft digest the Card named.
    pub draft: String,
    /// Whether the draft is now dismissed.
    pub dismissed: bool,
}

/// One script of a pending Skill draft, with its source for review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDraftScriptView {
    /// The script's file name.
    pub name: String,
    /// The script's source text.
    pub content: String,
}

/// The full content of one pending `skill_save` draft, for review.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillDraftView {
    /// The draft digest the Card names.
    pub draft: String,
    /// The Skill's stable name.
    pub name: String,
    /// The title the Card shows.
    pub title: String,
    /// The one-line purpose the Card shows.
    pub description: String,
    /// The full procedure the save would store.
    pub body: String,
    /// The bounded steps the Card previews.
    pub summary_steps: Vec<String>,
    /// Where the Skill would live.
    pub scope: SkillLibrary,
    /// The scripts the save would store.
    pub scripts: Vec<SkillDraftScriptView>,
    /// Whether the save would replace an existing Skill.
    pub updated: bool,
    /// Why the Card asked the owner to confirm.
    pub reasons: Vec<SkillSaveReason>,
}

/// The Skill a `skill_save_undo` restored or removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SkillSaveUndoResult {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
    /// Whether the undo removed a Skill the save created.
    pub removed: bool,
}

/// One package an Admin installed, and what it brought.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPlugin {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// Its version, when it names one.
    pub version: Option<String>,
    /// The commit it was fetched at, when it came from a repository.
    pub commit: Option<String>,
    /// The digest of its installed content.
    pub digest: String,
    /// The source its installation record names.
    pub source: String,
    /// The exact index, repository, or directory identity its record names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub source_identity: Option<String>,
    /// Whether the Space offers it.
    pub enabled: bool,
    /// What one server row of the package says.
    pub servers: Vec<InstalledPluginServer>,
    /// The skills it brought.
    pub skills: Vec<InstalledPluginSkill>,
    /// The package's icon as a data URL, when its stored archive declares a
    /// readable one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
}

/// One server a package brought.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPluginServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// How the Space reaches it, when the row names its components.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
    /// Its address, for an HTTP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    /// The executable it launches, for a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub command: Option<String>,
}

/// One skill a package brought.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct InstalledPluginSkill {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// One server an install registered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// Its address, for an HTTP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The executable it launches, for a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command: Option<String>,
    /// How the Space reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
}

/// One skill an install added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallSkill {
    /// The Skill.
    pub skill: Id,
    /// Its name.
    pub name: String,
}

/// The answer of one package install.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginInstallResult {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// Its version, when it names one.
    pub version: Option<String>,
    /// The digest of its installed content.
    pub digest: String,
    /// The commit it was fetched at.
    pub commit: Option<String>,
    /// The source it came from.
    pub source: String,
    /// The servers it registered.
    pub servers: Vec<PluginInstallServer>,
    /// The skills it added.
    pub skills: Vec<PluginInstallSkill>,
    /// The components the Space skipped and why.
    pub skipped: Vec<String>,
    /// The cleanup an older Space still owed, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cleanup: Option<String>,
    /// The User whose command it was.
    pub user: Id,
}

/// The package a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginRemoveResult {
    /// The package.
    pub plugin: Id,
    /// Its name.
    pub name: String,
    /// The cleanup an older Space still owed, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cleanup: Option<String>,
    /// The User whose command it was.
    pub user: Id,
}

/// The package an enable or pause changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PluginEnabledResult {
    /// The package.
    pub plugin: Id,
    /// Whether the Space offers it now.
    pub enabled: bool,
    /// The User whose command it was.
    pub user: Id,
}

/// One delivery of a Vault entry to a Bot's action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultUse {
    /// When the delivery happened.
    pub at: Timestamp,
    /// The Bot that received the entry.
    pub bot: Id,
    /// The Bot's name now, or null once it no longer exists.
    pub bot_name: Option<String>,
}

/// One Vault entry as a listing names it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultEntry {
    /// The entry.
    pub entry: Id,
    /// Its kind.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// Which Bots may use it.
    pub bots: VaultBots,
    /// The built-in shape the entry takes; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub schema: Option<VaultSchema>,
    /// The non-secret values the entry holds.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub values: BTreeMap<String, serde_json::Value>,
    /// The environment variables the entry's secrets reach an action under.
    #[serde(default)]
    pub variables: Vec<VaultVariable>,
    /// The Run a one-off entry belongs to; absent for a persistent entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub ephemeral_run: Option<Id>,
    /// Whether the sealed value opens.
    pub readable: bool,
    /// The last delivery to a Bot, or null when no Bot has used it.
    pub last_used: Option<VaultUse>,
    /// The User whose Vault holds it.
    pub owner: Id,
}

/// One credential request a Bot waits on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultRequest {
    /// The request.
    pub request: Id,
    /// The Run that waits.
    pub run: Id,
    /// The Chat its Card appears in.
    pub chat: Id,
    /// The Thread the asking Run belongs to in a Group or Board; absent in a 1:1 Chat or when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thread: Option<Id>,
    /// The Bot that asks.
    pub bot: Id,
    /// The kind of entry it asks for.
    pub kind: VaultKind,
    /// The name the entry takes.
    pub name: String,
    /// The text the Card reads.
    pub label: String,
    /// Why the Bot asks.
    pub purpose: String,
    /// The entry the saved value replaces, when the name is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub replace: Option<Id>,
    /// The built-in shape the request starts from; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub template: Option<VaultTemplate>,
    /// The fields a custom request declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub schema: Option<VaultSchema>,
    /// The non-secret values the card starts with; absent for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    #[ts(type = "Record<string, unknown> | null")]
    pub defaults: Option<BTreeMap<String, serde_json::Value>>,
    /// The entry the User granted instead of saving a new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub granted_entry: Option<Id>,
    /// Whether the User saved the entry.
    pub saved: bool,
    /// Whether the User declined it.
    pub declined: bool,
    /// Whether the request expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expired: Option<bool>,
    /// When it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// Whether this request collects a one-off answer that cannot be saved to
    /// the Vault or reuse an existing entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ephemeral_only: Option<bool>,
    /// The cursor of the request or outcome event the page last applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The answer of `vault_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultList {
    /// The caller's entries.
    pub entries: Vec<VaultEntry>,
    /// The credential requests the read named.
    pub requests: Vec<VaultRequest>,
}

/// The entry a Vault write changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct VaultEntryResult {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub user: Id,
}

/// The answer of one successful Vault submit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum VaultSubmitResult {
    /// The value was saved.
    Saved {
        /// The request.
        request: Id,
        /// The entry it saved.
        entry: Id,
        /// The Run that waited.
        run: Id,
        /// The User who saved it.
        user: Id,
        /// Whether the answer reused an entry the User already held.
        #[serde(default)]
        #[ts(optional = nullable)]
        granted: bool,
        /// Whether the saved entry lives only for the request's Run.
        #[serde(default)]
        #[ts(optional = nullable)]
        ephemeral: bool,
        /// The expiry marker, absent when the value was saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        status: Option<VaultExpiredStatus>,
        /// Whether the granted entry's sharing became permanent, when a reuse
        /// answered.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        persistent: Option<bool>,
    },
    /// The request expired before the value arrived.
    Expired {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User whose command it was.
        user: Id,
        /// Always `expired`.
        status: VaultExpiredStatus,
    },
}

/// The answer of one Vault decline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum VaultDeclineResult {
    /// The request expired before the answer.
    ///
    /// This variant comes first because Serde's untagged decoding takes the
    /// first shape that fits: the expired answer and the declined answer share
    /// every field, and only the required `status` tells them apart. A
    /// declined answer omits it, so it can never fit this narrower shape.
    Expired {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User whose command it was.
        user: Id,
        /// Always `expired`.
        status: VaultExpiredStatus,
    },
    /// The request was declined.
    Declined {
        /// The request.
        request: Id,
        /// The Run that waited.
        run: Id,
        /// The User who declined it.
        user: Id,
        /// The expiry marker, absent when the request was declined.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        status: Option<VaultExpiredStatus>,
    },
}

/// The expiry marker of a Vault answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum VaultExpiredStatus {
    /// The request expired.
    Expired,
}
