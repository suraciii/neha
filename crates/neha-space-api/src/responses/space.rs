use crate::state::{ApprovalExceptionView, AutomationView, UserView};
use neha::deployment::DeploymentMode;
use neha::flags::{FlagReason, FlagStage, LabsScope};
use neha::id::Id;
use neha::record::{Author, AutomationOutcome, InFlightMode, NotificationScope, WebhookAuthMode};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

/// One notification mute row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationMuteEntry {
    /// The Space, Group, or Bot the mute covers.
    pub scope: NotificationScope,
    /// Whether notifications for the scope are muted.
    pub muted: bool,
}

/// The caller's notification mutes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationListResult {
    /// Every mute the caller recorded.
    pub mutes: Vec<NotificationMuteEntry>,
}

/// The mute a `notification_mute` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct NotificationMuteResult {
    /// The Space, Group, or Bot the mute covers.
    pub scope: NotificationScope,
    /// Whether notifications for the scope are now muted.
    pub muted: bool,
}

/// Preview of the latest direct-relevance unread Message for a Group row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RelevantPreview {
    /// Who wrote the Message.
    pub author: Author,
    /// Bounded preview text (empty when only a File or Card).
    pub text: String,
    /// Whether the Message carries a File.
    pub file: bool,
    /// Whether the Message carries a Card.
    pub card: bool,
    /// When the Message was recorded.
    pub at: Timestamp,
    /// The Message's record cursor.
    pub seq: Seq,
}

/// One relevant Thread inside a Group or Board that has unread replies for the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct UnreadThreadSummary {
    /// The Thread identifier (its Root Message).
    pub thread: Id,
    /// Bounded preview of the Root Message.
    pub root_preview: String,
    /// How many replies the Thread holds.
    pub reply_count: u32,
    /// The caller's effective read cursor for this Thread.
    pub read_seq: Seq,
    /// The cursor of the latest non-self visible Message in this Thread.
    pub latest_seq: Seq,
    /// When that latest Message was recorded.
    pub latest_at: Timestamp,
    /// Who wrote that latest Message.
    pub latest_author: Author,
    /// Bounded preview of that latest Message.
    pub latest_preview: String,
    /// Whether that latest Message carries a File.
    pub latest_file: bool,
    /// Whether that latest Message carries a Card.
    pub latest_card: bool,
    /// Whether any unread Message in this Thread mentioned the caller.
    pub has_mention: bool,
}

/// Persisted read state and authoritative direct-unread projection for one Conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ConversationReadState {
    /// The Chat, Group, or Board identifier.
    pub conversation: Id,
    /// The caller's effective read cursor for the main stream.
    pub read_seq: Seq,
    /// Whether the caller explicitly marked this Conversation unread.
    pub manual_unread: bool,
    /// Whether this Conversation has direct (L2) unread activity or is manually marked unread.
    pub has_unread: bool,
    /// Whether this Conversation's main stream has direct (L2) unread activity
    /// (distinct from unread Threads and manual-unread toggles).
    #[serde(default)]
    pub has_main_unread: bool,
    /// Cursor of the latest unread main-stream Message contributing to
    /// `has_main_unread`, kept separate from Thread reply previews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_main_unread_seq: Option<Seq>,
    /// Whether any unread Message in this Conversation or its relevant Threads mentioned the caller.
    pub has_mention: bool,
    /// Preview of the latest relevant unread Message (such as a Thread reply or `@mention`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_relevant_preview: Option<RelevantPreview>,
    /// Relevant Threads inside this Group or Board that currently have unread replies, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread_threads: Vec<UnreadThreadSummary>,
    /// Threads inside this Group or Board that the caller participates in
    /// (authored, replied, or owns a bound Task), bounded across the response.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participated_threads: Vec<Id>,
}

/// One persisted Thread-level read watermark row for the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ThreadReadWatermark {
    /// The Group or Board identifier.
    pub conversation: Id,
    /// The Thread identifier.
    pub thread: Id,
    /// The caller's stored read cursor for this Thread.
    pub read_seq: Seq,
    /// Whether the caller explicitly marked this Thread unread.
    pub manual_unread: bool,
}

/// The caller's persisted read state across readable Conversations and Threads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ReadStateListResult {
    /// The caller's cold-start baseline cursor; Messages at or below it predate read tracking.
    pub baseline_seq: Seq,
    /// Per-Conversation read state and direct-unread projections.
    pub conversations: Vec<ConversationReadState>,
    /// Every explicit Thread-level watermark row stored for the caller.
    pub threads: Vec<ThreadReadWatermark>,
    /// Whether `participated_threads` across `conversations` is complete (not
    /// truncated by the response cap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub participated_threads_complete: Option<bool>,
}

/// The result of `read_mark` or `read_mark_unread`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ReadMarkResult {
    /// The Conversation updated.
    pub conversation: Id,
    /// The Thread updated, when Thread-scoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The stored read cursor.
    pub read_seq: Seq,
    /// Whether the scope is now manually marked unread.
    pub manual_unread: bool,
}

/// The result of `read_mark_all_threads`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ReadMarkAllThreadsResult {
    /// The Group or Board whose Threads were marked read.
    pub conversation: Id,
    /// Each Thread watermark advanced.
    pub marked: Vec<ReadMarkResult>,
}

/// The caller's recorded sending preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceListResult {
    /// How the caller's next Message behaves while its Bot works.
    pub in_flight_mode: InFlightMode,
    /// How often the caller's Bots ask before acting.
    pub approval_mode: neha::record::ApprovalMode,
    /// Whether Auto review has an effective Model whose key or runtime it can call.
    pub auto_review_available: bool,
    /// The Space's explicit review Model choice, when one was recorded.
    ///
    /// A choice whose Model no longer resolves is still reported here.
    #[serde(default)]
    pub review_model_configured: Option<Id>,
    /// The Model Auto review selects and where that choice came from.
    ///
    /// It can be present while `auto_review_available` is false, when the
    /// selected Model's Provider key or runtime is unavailable.
    #[serde(default)]
    pub review_model_effective: Option<EffectiveReviewModel>,
    /// The caller's effective approval exceptions, the built-in payment
    /// exception first.
    #[serde(default)]
    pub approval_exceptions: Vec<ApprovalExceptionView>,
}

/// The Model Auto review uses and where that choice came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct EffectiveReviewModel {
    /// The Model.
    pub id: Id,
    /// The Model's name.
    pub name: String,
    /// Where the choice came from.
    pub source: ReviewModelSource,
}

/// Where Auto review's effective Model came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ReviewModelSource {
    /// The Space's explicit recorded choice.
    Space,
    /// The deployment's configured review Model.
    Config,
    /// The Space's or Deployment's default Model.
    Default,
    /// The acting User's own Personal Model.
    Personal,
}

/// What a `space_review_model_set` chose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceReviewModelSetResult {
    /// The recorded choice, or null when the Space follows the automatic
    /// resolution again.
    pub model: Option<Id>,
}

/// The preference a `preference_set` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceSetResult {
    /// The User whose preference changed.
    pub user: Id,
    /// The new mode.
    pub in_flight_mode: InFlightMode,
}

/// The approval preference a `preference_approval_mode_set` changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PreferenceApprovalModeSetResult {
    /// The User whose preference changed.
    pub user: Id,
    /// The new mode.
    pub approval_mode: neha::record::ApprovalMode,
}

/// The caller's effective approval exceptions after a change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalExceptionsResult {
    /// The caller's effective approval exceptions, the built-in payment
    /// exception first.
    pub approval_exceptions: Vec<ApprovalExceptionView>,
}

/// The empty answer of a presence report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct PresenceReportResult {}

/// The Automation a creation added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AutomationCreateResult {
    /// The User who created the Automation.
    pub user: Id,
    /// The created Automation identifier.
    pub work: Id,
    /// When the Automation is next due, or null when none is scheduled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub next_due: Option<Timestamp>,
    /// Present and true when the Space currently has all Automations paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_paused: Option<bool>,
    /// Optional Hosted Compute billing notice for a Watcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notice: Option<String>,
    /// The created Webhook Automation's display name. Absent for every other
    /// trigger so an existing result keeps its exact wire shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// The created Webhook Automation's authentication mode. Absent for every
    /// other trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_mode: Option<WebhookAuthMode>,
    /// Whether a Webhook access secret is configured. A creation never issues
    /// one, so a Webhook creation answers `false`; the secret itself never
    /// enters a result or the Record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub secret_configured: Option<bool>,
}

/// The Automation an update changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AutomationUpdateResult {
    /// The User whose Automation changed.
    pub user: Id,
    /// The changed Automation.
    pub work: AutomationView,
}

/// The Automation a removal ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AutomationRemoveResult {
    /// The User whose Automation was removed.
    pub user: Id,
    /// The removed Automation.
    pub work: Id,
    /// Always true; present so the answer states what happened.
    pub removed: bool,
}

/// What a `automation_run` did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum AutomationRunResult {
    /// The occurrence fired or was skipped.
    Fired {
        /// The User who asked.
        user: Id,
        /// The Automation that ran.
        work: Id,
        /// What the occurrence did.
        outcome: AutomationOutcome,
    },
    /// A Watcher queued its quiet check.
    Checking {
        /// The User who asked.
        user: Id,
        /// The Automation that ran.
        work: Id,
        /// The quiet check Run.
        run: Id,
        /// Always `checking`.
        status: String,
    },
}

/// The one-time answer of issuing or rotating a Webhook access secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AutomationWebhookSecretResult {
    /// The plaintext secret, shown once and never stored in the Record.
    pub secret: String,
    /// The authentication mode the secret was issued for.
    pub auth_mode: WebhookAuthMode,
    /// The Space's external webhook origin plus the Automation path, when the
    /// Space is reachable from outside; absent for a pure Local Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub endpoint_url: Option<String>,
}

/// What a local `automation_fire` or `automation_webhook_test` did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum AutomationFireResult {
    /// The occurrence fired or was skipped.
    Fired {
        /// The User who asked.
        user: Id,
        /// The Automation that was triggered.
        work: Id,
        /// What the occurrence did.
        outcome: AutomationOutcome,
    },
    /// The delivery waits in the Automation's bounded queue behind its active
    /// Run.
    Queued {
        /// The User who asked.
        user: Id,
        /// The Automation that accepted the delivery.
        work: Id,
        /// The Run that the queued delivery will become.
        firing_id: Id,
        /// Always `queued`.
        status: String,
    },
    /// The same idempotency key already named a firing within 24 hours.
    Deduplicated {
        /// The User who asked.
        user: Id,
        /// The Automation that accepted the delivery.
        work: Id,
        /// The Run of the first delivery.
        firing_id: Id,
        /// Always `deduplicated`.
        status: String,
    },
}

/// The Space settings a client may see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceSettings {
    /// Whether a Bot answers a new Space's first Message.
    pub welcome_bot: bool,
    /// Whether Automation is paused.
    pub automations_paused: bool,
    /// Whether Members may connect Personal Providers.
    pub allow_personal_providers: bool,
    /// The thinking level a Bot runs at when it follows the Space default.
    pub default_thinking: Option<ThinkingLevel>,
    /// The thinking level the Space records as its preference.
    pub default_thinking_preference: Option<ThinkingLevel>,
    /// Whether this Space runs on a Control Plane.
    pub hosted: bool,
    /// The address of the Space directory, when there is one.
    pub your_spaces_url: Option<String>,
    /// The directory's name for this Space.
    pub space_name: Option<String>,
    /// The deployment's Space identifier, when the client already knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub space_id: Option<String>,
    /// Whether this is a Local Space with at most one Member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub solo_local: Option<bool>,
    /// The Space's resolved concurrency limits and, for administrators, live
    /// occupancy. Absent on answers from an older Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limits: Option<SpaceLimitsView>,
}

/// Where a resolved concurrency limit came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum SpaceLimitSource {
    /// The built-in default.
    Default,
    /// The deployment's `config.toml` baseline.
    Config,
    /// An override stored in the Space Record.
    Space,
}

/// One resolved concurrency limit and its bounds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceLimitEntry {
    /// The effective value after applying the Space override and ceiling.
    pub value: u32,
    /// The built-in default for this limit.
    pub default: u32,
    /// The effective upper bound (Operator ceiling, or the hard maximum).
    pub ceiling: u32,
    /// Where the effective value came from.
    pub source: SpaceLimitSource,
    /// Whether the stored value was clamped by the Operator ceiling.
    pub clamped: bool,
}

/// Space-wide live concurrency occupancy, returned only to administrators.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceConcurrencyUsage {
    /// Main-lane Runs currently running.
    pub running_main: u32,
    /// Main-lane Runs currently queued.
    pub queued_main: u32,
    /// Subagent Runs currently running.
    pub running_subagents: u32,
    /// Subagent Runs currently queued.
    pub queued_subagents: u32,
    /// Automation Runs currently active (queued, running, or waiting).
    pub active_automations: u32,
}

/// The Space's three hot-reloadable concurrency limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceLimitsView {
    /// The per-Bot Main-lane run limit.
    pub max_concurrent_runs_per_bot: SpaceLimitEntry,
    /// The per-Bot Subagent limit.
    pub max_concurrent_subagents: SpaceLimitEntry,
    /// The Space-wide Automation limit.
    pub automations_concurrent: SpaceLimitEntry,
    /// Live Space-wide occupancy; absent for Members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage: Option<SpaceConcurrencyUsage>,
}

/// The result of updating the Space's concurrency limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceLimitsUpdateResult {
    /// The resolved limits after the update.
    pub limits: SpaceLimitsView,
    /// Whether any active work currently exceeds the new lower limit.
    pub active_above_limit: bool,
}

/// What a Space reports about itself and the Computers it supports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoResult {
    /// The Space's name in the directory, when it has one.
    pub name: Option<String>,
    /// The authoritative origin a Computer pairs through, with no trailing slash.
    pub origin: String,
    /// Which kinds of Computer this Space supports.
    pub computers: SpaceInfoComputers,
    /// The deployment topology this Space runs under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub deployment_mode: Option<DeploymentMode>,
    /// Whether this is a Local Space with at most one member, run for one person.
    ///
    /// `serde(default)` with `skip_serializing_if` makes ts-rs emit the field
    /// optional, so a reader treats an older server's absence as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo_local: bool,
}

/// The Computer kinds one Space supports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoComputers {
    /// Whether this Space can create Hosted Computers right now.
    pub hosted: bool,
    /// Whether a Local Computer can pair; pairing is always available.
    pub local: bool,
    /// Where SSH Computers stand under this deployment's policy.
    pub ssh: SpaceInfoSsh,
}

/// Whether an SSH Computer may connect and why it may not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceInfoSsh {
    /// Whether this deployment can dial an SSH host.
    pub available: bool,
    /// Whether only public hosts are reachable.
    pub public_hosts_only: bool,
    /// Why an SSH dial is refused, when a deployment policy refuses it.
    pub refusal_reason: Option<String>,
}

/// The caller's evaluated feature flags and visible experimental features.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct FeatureFlagsResult {
    /// Monotonic revision of the deployment flag ruleset (`0` for static seeds).
    pub revision: u64,
    /// Resolved boolean values for active `Wip` flags plus all `Ops` and `Labs`
    /// flags. Disabled `Wip` keys are intentionally omitted.
    #[serde(default)]
    pub flags: BTreeMap<String, bool>,
    /// Experimental (`Labs`) features exposed to Settings and CLI.
    #[serde(default)]
    pub labs: Vec<LabFlagView>,
    /// Detailed evaluation rows for every key present in `flags`, used by CLI
    /// inspection (`neha feature list --all`). Disabled `Wip` flags are omitted.
    #[serde(default)]
    pub details: Vec<FeatureFlagDetailView>,
}

/// One experimental (`Labs`) feature as Settings and CLI display it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LabFlagView {
    /// Canonical flag key.
    pub key: String,
    /// Whether the toggle is per-User or Space-wide.
    pub scope: LabsScope,
    /// Effective boolean state for this caller.
    pub enabled: bool,
    /// Deployment-layer base state before any persisted Labs override.
    pub base_enabled: bool,
    /// Persisted override in the Space Record, when explicitly set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub override_enabled: Option<bool>,
    /// Whether this caller holds authority to modify this toggle.
    pub can_edit: bool,
    /// Whether deployment `ForceOff` locked this feature off.
    pub locked_off: bool,
    /// Why the feature evaluated to `enabled`.
    pub reason: FlagReason,
}

/// One visible feature flag evaluation entry for CLI diagnostics (`--all`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct FeatureFlagDetailView {
    /// Canonical flag key.
    pub key: String,
    /// Lifecycle stage (`ops`, `wip`, or `labs`).
    pub stage: FlagStage,
    /// Effective boolean state.
    pub enabled: bool,
    /// Whether deployment `ForceOff` locked this feature off.
    pub locked_off: bool,
    /// Why the feature evaluated to `enabled`.
    pub reason: FlagReason,
}

/// The public answer of `labs_set`: the updated experimental feature view plus
/// the deployment ruleset revision it was evaluated against.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct LabsSetResult {
    /// Deployment ruleset revision at the time of the write.
    pub revision: u64,
    /// Updated view of the modified experimental feature.
    pub lab: LabFlagView,
}

/// The Space settings an update changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceUpdateResult {
    /// Whether a Bot answers a new Space's first Message.
    pub welcome_bot: bool,
    /// Whether Automation is paused.
    pub automations_paused: bool,
    /// Whether Members may connect Personal Providers.
    pub allow_personal_providers: bool,
    /// The User who asked.
    pub user: Id,
}

/// The Hosted Computer quotas an update recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SpaceQuotasUpdateResult {
    /// How many Hosted Computers one User may create.
    #[serde(alias = "desktops_per_user")]
    pub hosted_computers_per_user: u32,
    /// How many Hosted Computers the Space may create.
    #[serde(alias = "desktops_per_space")]
    pub hosted_computers_per_space: u32,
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
    /// The User who asked.
    pub user: Id,
}

/// The Users a role change or transfer read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct UserRoleResult {
    /// The User whose command it was.
    pub user: Id,
    /// Every User with their current roles.
    pub users: Vec<UserView>,
}
