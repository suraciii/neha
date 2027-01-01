use crate::state::{
    ApprovalAudienceView, ApprovalReviewContext, QuestionView, RuleView, RunWaitView,
};
use neha::id::Id;
use neha::record::{ApprovalReason, QuestionDecision, RuleEffect, RunStatus, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::VaultRequest;

/// One Approval as `approval_list` answers it: the caller's full card, or the
/// bounded audience projection every other member reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum ApprovalCard {
    /// The caller answers this Approval.
    Full(ApprovalCardFull),
    /// Another member's Approval, projected for the reader.
    Audience(ApprovalAudienceView),
}

/// One kind of request that waits for a User.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// An Approval that waits for an answer.
    Approval,
    /// A Question that waits for an answer or a skip.
    Question,
    /// A credential request that waits for a saved value or a decline.
    Credential,
    /// A screen control request that waits for an answer.
    #[serde(alias = "takeover")]
    ControlRequest,
}

/// Which container holds a waiting request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum AttentionConversationKind {
    /// A private Chat.
    Chat,
    /// A Group.
    Group,
    /// A standalone Board.
    Board,
}

/// One request that waits for the caller.
///
/// Exactly one payload field matches `kind`; the others are absent. The
/// payloads are the same shapes the per-kind reads answer with, so one list
/// hydrates a client's Approval, Question, credential-request, and screen-wait
/// projections instead of joining several reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AttentionItem {
    /// What kind of request waits.
    pub kind: AttentionKind,
    /// The Chat or Group that holds it.
    pub conversation: Id,
    /// Whether `conversation` names a Chat or a Group.
    pub conversation_kind: AttentionConversationKind,
    /// The Bot that asks.
    pub bot: Id,
    /// The Run that waits.
    pub run: Id,
    /// The request's identity: an Approval, Question, credential request, or
    /// takeover request. A takeover wait recorded before requests had an
    /// identity names its Run instead.
    pub id: Id,
    /// When the request identifier was created.
    ///
    /// Identifiers are UUID version 7, so their time prefix is the request's
    /// creation instant at millisecond precision.
    pub created_at: Timestamp,
    /// The User the request waits for.
    pub waiting_on: Id,
    /// The one-line text a reader shows for the request.
    pub summary: String,
    /// When an unattended request expires; absent for an attended one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// The Approval card, when `kind` is `approval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub approval: Option<ApprovalCard>,
    /// The Question, when `kind` is `question`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub question: Option<QuestionView>,
    /// The credential request, when `kind` is `credential`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub request: Option<VaultRequest>,
    /// The Run's wait, when `kind` is `control_request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wait: Option<RunWaitView>,
}

/// One soft summon attached to a Bot's final Message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SummonAttentionItem {
    /// The summon identity.
    pub summon: Id,
    /// The final Bot Message the summon is attached to.
    pub message: Id,
    /// The Chat, Group, or Board that holds it.
    pub conversation: Id,
    /// Whether `conversation` names a Chat, Group, or standalone Board.
    pub conversation_kind: AttentionConversationKind,
    /// The Thread holding the Message, when it is in a Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thread: Option<Id>,
    /// The Bot that asked.
    pub bot: Id,
    /// The Run that wrote the Message.
    pub run: Id,
    /// What the Bot asks; absent for a blocked Task without `ping_user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub kind: Option<neha::record::SummonKind>,
    /// A short reason shown in the app.
    pub reason: String,
    /// Explicit target Users; empty targets the blocked Task owners.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Id>,
    /// Tasks blocked by the same turn, merged with this summon.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Id>,
    /// The User the request primarily waits for.
    pub waiting_on: Id,
    /// When the summon was recorded.
    pub created_at: Timestamp,
    /// The record position of the summon event.
    pub seq: Seq,
}

/// Why a Task is in the attention list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum TaskRequestKind {
    /// An unbound blocked Task waiting on a person's decision.
    Blocked,
    /// An in-progress Task whose latest work failed and needs a person.
    Failed,
}

/// One blocked or failed Task that waits for the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct TaskRequestAttentionItem {
    /// The Task.
    pub task: Id,
    /// The Board or Group that holds it.
    pub board: Id,
    /// Whether `board` names a Group or standalone Board.
    pub conversation_kind: AttentionConversationKind,
    /// The name a reader shows for the Board or Group.
    pub board_name: String,
    /// The Task's Thread.
    pub thread: Id,
    /// The Task's title, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// Whether the Task is blocked or failed.
    pub kind: TaskRequestKind,
    /// Its lifecycle state.
    pub state: TaskState,
    /// Why it is blocked or failed, when the record carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub reason: Option<String>,
    /// The Bot working or assigned to it, when one is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub bot: Option<Id>,
    /// The User it belongs to.
    pub waiting_on: Id,
    /// When it entered this request state.
    pub created_at: Timestamp,
    /// The record position that last changed it.
    pub seq: Seq,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// The answer of `attention_list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct AttentionListResult {
    /// Every request that waits for the caller, oldest first.
    pub items: Vec<AttentionItem>,
    /// The recent Board Task results the caller has not marked seen, newest
    /// first. A reader written before the field treats the answer as having
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recent_outcomes: Option<Vec<BoardTaskOutcome>>,
    /// When the caller last marked every recent Board Task result seen, when
    /// they ever have; the watermark is persisted beside the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub digest_seen_at: Option<Timestamp>,
    /// Local Computers whose Neha needs an update, or has one available,
    /// before the caller's work can rely on them.
    ///
    /// Only the caller's own Local Computers appear. Empty omits the field,
    /// so an older reader keeps decoding the answer unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_updates: Option<Vec<neha::computer::ComputerUpdateNotice>>,
    /// Soft summons and blocked-Task requests that wait for the caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summons: Vec<SummonAttentionItem>,
    /// Blocked or failed Tasks that wait for the caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_requests: Vec<TaskRequestAttentionItem>,
    /// The caller's unmuted, undismissed T1 request count, excluding Computer
    /// updates. Absent on an older Space.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waiting_requests: usize,
}

/// The answer of `summon_dismiss`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SummonDismissResult {
    /// The summon or blocked Task that was dismissed.
    pub dismissed: Id,
}

/// One File a recently finished Board Task delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct OutcomeFile {
    /// The File.
    pub id: Id,
    /// Its name, when the projection still holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub name: Option<String>,
}

/// One Page a recently finished Board Task delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct OutcomePage {
    /// The Page.
    pub id: Id,
    /// Its title, when the projection still holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
}

/// One Board Task that recently reached a terminal state for the caller.
///
/// A finished or failed Task enters the list while the caller may still read
/// its Board or Group, whether the caller owns it or shares the Board. The
/// digest watermark drops an outcome once the caller marks the backlog seen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BoardTaskOutcome {
    /// The Board or Group that holds the Task.
    pub board: Id,
    /// The name a reader shows for that Board or Group.
    pub board_name: String,
    /// The Task.
    pub task: Id,
    /// The Task's Thread, so a Group Task opens its Group thread directly.
    pub thread: Id,
    /// The Task's title, from the Message that headed its Thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    /// Whether it finished or failed.
    pub state: TaskState,
    /// The last thing the Task's Bot said in its Thread, bounded for reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub result_hint: Option<String>,
    /// The Files its Thread delivered, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<OutcomeFile>,
    /// The Pages its Thread delivered, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<OutcomePage>,
    /// When its Thread last spoke, or when the Task was created.
    pub at: Timestamp,
    /// The record position that last changed the Task; the digest watermark
    /// compares against it.
    pub seq: Seq,
}

/// Where a digest summary came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum DigestSummarySource {
    /// The shared read-only assist Model wrote it.
    Model,
    /// The Space wrote the deterministic fallback.
    Fallback,
}

/// The answer of `digest_snapshot`: what the Primary Bot digest card shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct DigestSnapshotResult {
    /// How many requests wait for the caller.
    pub waiting: u32,
    /// How many recent Board Task results the caller has not marked seen.
    pub unread_outcomes: u32,
    /// `waiting` plus `unread_outcomes`: the backlog the digest names.
    pub backlog: u32,
    /// A short summary, present only when `backlog` is at least two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub summary: Option<String>,
    /// Where the summary came from, present with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub summary_source: Option<DigestSummarySource>,
    /// The backlog fingerprint: it changes when the summary describes
    /// different items, so a client refreshes one card in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub fingerprint: Option<String>,
    /// Local Computers whose Neha needs an update, or has one available,
    /// before the caller's work can rely on them.
    ///
    /// Present under the same rule as [`AttentionListResult::computer_updates`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_updates: Option<Vec<neha::computer::ComputerUpdateNotice>>,
}

/// The answer of `digest_ack`: the watermark the Space now holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct DigestAckResult {
    /// When the caller marked the backlog seen.
    pub seen_at: Timestamp,
}

/// The starting suggestions for an empty Chat with one Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatSuggestionsResult {
    /// The three suggestions in the reader's language.
    pub suggestions: Vec<String>,
    /// Whether a Model generated the suggestions.
    ///
    /// `serde(default)` with `skip_serializing_if` makes ts-rs emit the field
    /// optional: an older or fallback answer leaves it out and reads as
    /// `false`, so the client keeps its static fallback copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_model: bool,
    /// Whether the Bot's own starter prompts supplied the suggestions.
    ///
    /// The client accepts these even though no Model generated them; an
    /// older Space never sends the field and reads it as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_template: bool,
}

/// The suggested next message after one Bot reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatNextPromptResult {
    /// The suggested next message; absent when no suggestion is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

/// Whether a cancellation reached an in-flight next-prompt request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ChatNextPromptCancelResult {
    /// Whether a flight existed and was cancelled.
    pub cancelled: bool,
}

/// What an Always allow would cover, as an old Space spells it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum ApprovalScopeDisplay {
    /// The recorded scope.
    Scope(neha::record::ApprovalScope),
    /// The old sentence a pre-upgrade Space sent.
    Text(String),
}

/// Reads an explicit `null` as present, and leaves a missing field to `default`.
///
/// `Option<Option<T>>` alone reads both as `None`; this deserializer keeps the
/// Space's explicit "no lasting scope" distinct from an older answer that did
/// not name the field.
fn deserialize_present<'de, D>(
    deserializer: D,
) -> Result<Option<Option<ApprovalScopeDisplay>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<ApprovalScopeDisplay>::deserialize(deserializer).map(Some)
}

/// One Approval as `approval_list` answers it.
///
/// The caller's own Approval carries the full card; another member's carries
/// the bounded audience projection. Both expose what a card reads, and every
/// field that only an answer records stays optional.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalCardFull {
    /// The Approval.
    pub approval: Id,
    /// The Run that waits.
    pub run: Id,
    /// The Bot that asked.
    pub bot: Id,
    /// The Chat its card appears in.
    pub chat: Id,
    /// The Thread the waiting Run came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub thread: Option<Id>,
    /// The Subagent whose Run asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub subagent_title: Option<String>,
    /// The action that waits.
    pub action: Id,
    /// The step that asked.
    pub step: u32,
    /// The tool the Bot would call.
    pub tool: String,
    /// The skill script file name, when this card asks about a skill script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub script: Option<String>,
    /// The arguments the action runs with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    #[ts(type = "Record<string, unknown> | null")]
    pub arguments: Option<serde_json::Value>,
    /// A short text a User reads.
    pub summary: String,
    /// Why the run asks.
    pub reason: ApprovalReason,
    /// The resolved application an AppAccess or AppForeground card asks about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub app: Option<neha::record::ApprovalApp>,
    /// Whether a command form defeated the rules and forced the ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub ambiguous: Option<bool>,
    /// The rule that asked, when a rule did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub rule: Option<Id>,
    /// The cautions the User reads before allowing the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cautions: Option<Vec<neha::record::Caution>>,
    /// What an Always allow would cover.
    ///
    /// The Space writes an explicit `null` when the card can never become a
    /// lasting rule, and omits the field on answers recorded before it named
    /// one. The two are different: only the omitted field may be derived
    /// locally from the tool and its arguments.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional = nullable)]
    #[ts(as = "Option<ApprovalScopeDisplay>")]
    pub lasting_scope: Option<Option<ApprovalScopeDisplay>>,
    /// The reader-safe copy of the scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub lasting_scope_display: Option<ApprovalScopeDisplay>,
    /// The MCP server the action's tool belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server: Option<Id>,
    /// The directory the action works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cwd: Option<String>,
    /// The target path style bound to the card's scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path_style: Option<neha::folder::PathStyle>,
    /// The Computer the action works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub computer: Option<Id>,
    /// The User the Bot acts for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub acting: Option<Id>,
    /// The call's position among the step's calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub index: Option<u32>,
    /// The tool-call identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub call: Option<String>,
    /// Whether the card was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub decided: Option<bool>,
    /// The Space-recorded offer deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub expires_at: Option<Timestamp>,
    /// Whether the card expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expired: Option<bool>,
    /// The folder a grant answer covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub grant_folder: Option<String>,
    /// The sentence Auto review gave for asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub review_reason: Option<String>,
    /// Why a `Review` card asked for confirmation, derived from the Run's
    /// origin and external taint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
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
    #[ts(optional = nullable)]
    pub http_fill_origin: Option<String>,
    /// The editable outgoing draft, when this card asks to send externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub outgoing_draft: Option<neha::record::OutgoingDraft>,
    /// The final edited draft values the User sent, when answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub decided_outgoing_draft: Option<neha::record::OutgoingDraftValues>,
    /// The cursor of `approval.requested`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The answer one Approval decision recorded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ApprovalDecisionResult {
    /// The Approval.
    pub approval: Id,
    /// The Run that waited.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// What the answer decided.
    pub status: ApprovalDecisionStatus,
    /// The rules a lasting screen answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rules: Option<Vec<Id>>,
    /// The lasting rule the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule: Option<Id>,
    /// The ask rule a lasting answer retired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overridden: Option<Id>,
    /// The folder a lasting grant covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub grant: Option<String>,
    /// What an Always allow covers, when the answer records a scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<neha::record::ApprovalScope>,
    /// The folder a lasting read grant covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_grant: Option<String>,
}

/// What an Approval answer decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecisionStatus {
    /// The action may run.
    Allowed,
    /// The action was refused.
    Denied,
    /// The card expired before the answer.
    Expired,
}

/// The answer of a Question decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct QuestionDecideResult {
    /// The Question.
    pub question: Id,
    /// The Run that asked.
    pub run: Option<Id>,
    /// The User who answered.
    pub user: Id,
    /// The answer, when the Question was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub decision: Option<QuestionDecision>,
    /// `expired` when the card expired before the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<QuestionDecideStatus>,
}

/// The expiry status of a Question decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum QuestionDecideStatus {
    /// The card expired before the answer.
    Expired,
}

/// What one takeover answer became.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ControlDecision {
    /// The Run that stands aside.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// The request the answer names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request: Option<Id>,
    /// What the answer became.
    pub status: ControlDecisionStatus,
    /// The Run's status after the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_status: Option<RunStatus>,
    /// The wait the Run has after the answer; null when it continues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub waiting: Option<Option<crate::state::RunWaitView>>,
    /// The Message the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<Id>,
    /// The text the answer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// What a takeover answer became.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum ControlDecisionStatus {
    /// The User took the screen.
    TakingControl,
    /// The User declined and the Run continues.
    Declined,
    /// The request was replaced by a later one.
    StaleRequest,
    /// The request was already answered.
    AlreadyResolved,
}

/// The screen control a release ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct ControlReleaseResult {
    /// The User whose control was released.
    pub user: Id,
    /// The Bot whose screen was controlled.
    pub bot: Id,
    /// The Computer.
    pub computer: Id,
    /// The screen session, when the release named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub session: Option<String>,
    /// What the release did.
    pub action: String,
    /// Whether the release resumed a Run, when the answer says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resumed: Option<bool>,
    /// The Run a withdrawal ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run: Option<Id>,
    /// The takeover request a withdrawal ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request: Option<Id>,
    /// The Message a withdrawal wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<Id>,
    /// The text a withdrawal wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// One lasting rule as `rule_list` answers it, with the names behind its ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct Rule {
    /// The recorded rule.
    #[serde(flatten)]
    pub rule: RuleView,
    /// The name of the skill a `run_skill_script` rule runs, when it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub skill_name: Option<String>,
    /// The name of the MCP server whose tool the rule matches, when it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub server_name: Option<String>,
}

/// The rule a `rule_add` wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RuleAddResult {
    /// The new rule.
    pub rule: Id,
    /// The Bot it guards.
    pub bot: Id,
    /// The User who wrote it.
    pub user: Id,
    /// What it does.
    pub effect: RuleEffect,
    /// The tool it names, when it names one.
    pub tool: Option<String>,
    /// The command prefix it matches, when it names one.
    pub command_prefix: Option<String>,
    /// The path prefix it matches, when it names one.
    pub path_prefix: Option<String>,
    /// The skill it names, when it names one.
    pub skill: Option<Id>,
    /// The skill's name, when the Space can find it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub skill_name: Option<String>,
    /// The script it names, when it names one.
    pub script: Option<String>,
    /// The MCP server it names, when it names one.
    pub server: Option<Id>,
    /// The server's name, when the Space can find it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub server_name: Option<String>,
    /// Whether the answer to a first screen use wrote this rule, when the
    /// answer replays the whole recorded rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen: Option<bool>,
    /// The Local Computer an app-control consent covers, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_computer: Option<Id>,
    /// The Computer whose actions the rule covers, when the answer names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer: Option<Id>,
    /// The cursor of the recorded rule, when the answer replays it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seq: Option<Seq>,
}

/// The rule a `rule_remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct RuleRemoveResult {
    /// The removed rule.
    pub rule: Id,
    /// The User who removed it.
    pub user: Id,
}
