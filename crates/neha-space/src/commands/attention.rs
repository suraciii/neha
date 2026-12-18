//! The one authoritative projection of everything that waits for a User.
//!
//! `attention_list` derives its answer from the Space's hot state and from the
//! same access rules the per-kind commands enforce. It adds no Event, no table,
//! and no persisted state, so an answer, a skip, an expiry, or a Run end drops
//! an item as soon as the record applies it.
//!
//! Permission rules stay owned where they already live: Approvals use
//! [`State::approval_refusal`] and [`State::approval_audience`], Questions use
//! [`State::question_refusal`], credential requests use
//! [`State::credential_refusal`] beside [`State::vault_requests_for`], and
//! takeover requests use [`State::takeover_refusal`]. This module only joins
//! those answers into one list.

use neha::id::Id;
use neha::record::{RunStatus, RunWaitReason, TakeoverAnswer};
use neha::time::Timestamp;

use crate::commands::responses::{
    ApprovalCard, ApprovalCardFull, ApprovalScopeDisplay, AttentionConversationKind, AttentionItem,
    AttentionKind, AttentionListResult, VaultRequest,
};
use crate::state::waits::{ActiveWait, WaitSlots};
use crate::state::{ApprovalView, ContainerKind, State, StateAccess, VaultRequestView};

/// Returns every request that waits for `account`, oldest first, using
/// SQL-loaded pending Approval and Vault request rows instead of Hot
/// `State::approvals` / `State::vault_requests`.
#[must_use]
pub(crate) fn attention_list_with(
    state: &State,
    account: Id,
    pending_approvals: &[ApprovalView],
    pending_requests: &[VaultRequestView],
) -> AttentionListResult {
    let mut items = Vec::new();
    approvals(state, account, pending_approvals, &mut items);
    questions(state, account, &mut items);
    credentials(state, account, pending_requests, &mut items);
    takeovers(state, account, &mut items);
    items.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });

    AttentionListResult { items }
}

/// Returns every request that waits for `account`, oldest first.
///
/// The sort is `(created_at, id)`: two requests created in the same millisecond
/// keep one deterministic order, so two clients and the CLI read the same list.
#[cfg(test)]
#[must_use]
pub(crate) fn attention_list(state: &State, account: Id) -> AttentionListResult {
    let pending_requests: Vec<VaultRequestView> = state
        .vault_requests_for(account)
        .into_iter()
        .cloned()
        .collect();
    attention_list_with(state, account, &state.approvals, &pending_requests)
}

/// Adds every answerable Approval in a Chat and in a readable Group.
///
/// One pass over the record's approvals keeps the projection linear in their
/// number; `approval_audience` and `approval_refusal` are the same authority
/// `approval_decide` and `approval_list` read, so a card the account may no
/// longer answer (lost Bot access, a removed Group Bot, a lowered role) never
/// enters the list.
fn approvals(
    state: &State,
    account: Id,
    pending_approvals: &[ApprovalView],
    items: &mut Vec<AttentionItem>,
) {
    for view in pending_approvals {
        let Some(kind) = conversation_kind(state, view.chat) else {
            continue;
        };
        let group = state.is_threaded_container(view.chat);
        if group && !state.reads_container(view.chat, account) {
            continue;
        }
        let Some(audience) = state.approval_audience(view, account) else {
            continue;
        };
        if !audience.can_answer {
            continue;
        }
        let card = if !group || view.acting == account {
            let mut view = state.approval_for_viewer(view, account);
            view.thread = audience.thread;
            ApprovalCard::Full(full_card(&view))
        } else {
            ApprovalCard::Audience(audience)
        };
        items.push(approval_item(view, card, kind));
    }
}

/// Adds every open Question the caller may answer.
fn questions(state: &State, account: Id, items: &mut Vec<AttentionItem>) {
    for question in state.questions.values() {
        if !question.pending() {
            continue;
        }
        let Some(run) = state.runs.get(&question.run) else {
            continue;
        };
        if run.status != RunStatus::Waiting || run.question != Some(question.question) {
            continue;
        }
        if state.question_refusal(question, account).is_some() {
            continue;
        }
        let Some(kind) = conversation_kind(state, question.chat) else {
            continue;
        };
        items.push(AttentionItem {
            kind: AttentionKind::Question,
            conversation: question.chat,
            conversation_kind: kind,
            bot: question.bot,
            run: question.run,
            id: question.question,
            created_at: created_at(question.question),
            waiting_on: question.acting,
            summary: question.input.text.clone(),
            expires_at: question.expires_at,
            approval: None,
            question: Some(question.clone()),
            request: None,
            wait: None,
        });
    }
}

/// Adds every credential request the caller still has to answer.
///
/// `vault_requests_for` already limits the list to the acting User and a Run
/// that still waits. No other Group member reads a credential request, so the
/// rule stays exact even in a Group.
fn credentials(
    state: &State,
    account: Id,
    pending_requests: &[VaultRequestView],
    items: &mut Vec<AttentionItem>,
) {
    for request in pending_requests {
        if request.acting != account || !request.pending() {
            continue;
        }
        let Some(run) = state.runs.get(&request.run) else {
            continue;
        };
        if run.status != RunStatus::Waiting {
            continue;
        }
        // The run's one active wait is the authoritative proof that the request
        // still waits; a request whose wait moved on cannot be answered.
        if run.active_wait() != Some(ActiveWait::VaultRequest(request.request)) {
            continue;
        }
        if state.credential_refusal(request, account).is_some() {
            continue;
        }
        let Some(kind) = conversation_kind(state, request.chat) else {
            continue;
        };
        items.push(AttentionItem {
            kind: AttentionKind::Credential,
            conversation: request.chat,
            conversation_kind: kind,
            bot: request.bot,
            run: request.run,
            id: request.request,
            created_at: created_at(request.request),
            waiting_on: request.acting,
            summary: request.label.clone(),
            expires_at: request.expires_at,
            approval: None,
            question: None,
            request: Some(vault_request(request)),
            wait: None,
        });
    }
}

/// Adds every screen takeover request the caller may answer.
fn takeovers(state: &State, account: Id, items: &mut Vec<AttentionItem>) {
    for run in state.runs.values() {
        let Some(wait) = &run.waiting else {
            continue;
        };
        if run.status != RunStatus::Waiting {
            continue;
        }
        if wait.reason != RunWaitReason::Takeover || wait.answer == Some(TakeoverAnswer::NotNow) {
            continue;
        }
        if state.takeover_refusal(run, account).is_some() {
            continue;
        }
        let Some(kind) = conversation_kind(state, run.chat) else {
            continue;
        };
        let id = wait.request.unwrap_or(run.id);
        items.push(AttentionItem {
            kind: AttentionKind::Takeover,
            conversation: run.chat,
            conversation_kind: kind,
            bot: run.bot,
            run: run.id,
            id,
            created_at: created_at(id),
            waiting_on: run.acting,
            summary: wait
                .text
                .clone()
                .unwrap_or_else(|| "Take over the screen".to_owned()),
            expires_at: None,
            approval: None,
            question: None,
            request: None,
            wait: Some(wait.clone()),
        });
    }
}

/// Builds one Approval item from its card and the Run that waits.
fn approval_item(
    view: &ApprovalView,
    card: ApprovalCard,
    kind: AttentionConversationKind,
) -> AttentionItem {
    let summary = match &card {
        ApprovalCard::Full(card) => card.summary.clone(),
        ApprovalCard::Audience(card) => card.summary.clone(),
    };
    AttentionItem {
        kind: AttentionKind::Approval,
        conversation: view.chat,
        conversation_kind: kind,
        bot: view.bot,
        run: view.run,
        id: view.approval,
        created_at: created_at(view.approval),
        waiting_on: view.acting,
        summary,
        expires_at: view.expires_at,
        approval: Some(card),
        question: None,
        request: None,
        wait: None,
    }
}

/// The Chat-or-Group kind of one Conversation the caller can read.
fn conversation_kind(state: &State, conversation: Id) -> Option<AttentionConversationKind> {
    Some(match state.container_kind(conversation)? {
        ContainerKind::Chat => AttentionConversationKind::Chat,
        ContainerKind::Group => AttentionConversationKind::Group,
        ContainerKind::Board => AttentionConversationKind::Board,
    })
}

/// One Approval as `approval_list` answers the caller's own card.
///
/// The card drops the Run-execution fields (`skill`, `script`, and the
/// handoff marker) that no reader shows, and keeps every field an answer,
/// a display, or a lasting-rule offer reads.
fn full_card(view: &ApprovalView) -> ApprovalCardFull {
    ApprovalCardFull {
        approval: view.approval,
        run: view.run,
        bot: view.bot,
        chat: view.chat,
        thread: view.thread,
        subagent_title: view.subagent_title.clone(),
        action: view.action,
        step: view.step,
        tool: view.tool.clone(),
        arguments: Some(view.arguments.clone()),
        summary: view.summary.clone(),
        reason: view.reason,
        ambiguous: Some(view.ambiguous),
        rule: view.rule,
        cautions: Some(view.cautions.clone()),
        lasting_scope: Some(view.lasting_scope.clone().map(ApprovalScopeDisplay::Scope)),
        lasting_scope_display: view
            .lasting_scope_display
            .clone()
            .map(ApprovalScopeDisplay::Scope),
        server: view.server,
        cwd: view.cwd.clone(),
        path_style: view.path_style,
        computer: Some(view.computer),
        acting: Some(view.acting),
        index: Some(view.index),
        call: Some(view.call.clone()),
        decided: view.decided,
        expires_at: view.expires_at,
        expired: Some(view.expired),
        grant_folder: view.grant_folder.clone(),
        review_reason: view.review_reason.clone(),
        seq: Some(view.seq),
    }
}

/// One credential request as `vault_list` answers it.
fn vault_request(view: &VaultRequestView) -> VaultRequest {
    VaultRequest {
        request: view.request,
        run: view.run,
        chat: view.chat,
        bot: view.bot,
        kind: view.kind,
        name: view.name.clone(),
        label: view.label.clone(),
        purpose: view.purpose.clone(),
        replace: view.replace,
        template: view.template,
        schema: view.entry_schema(),
        defaults: view.defaults.clone(),
        granted_entry: view.granted_entry,
        saved: view.saved,
        declined: view.declined,
        expired: Some(view.expired),
        expires_at: view.expires_at,
        ephemeral_only: view.ephemeral_only.then_some(true),
        seq: Some(view.seq),
    }
}

/// The creation instant in an identifier's UUID version 7 time prefix.
fn created_at(id: Id) -> Timestamp {
    i64::try_from(id.timestamp_ms())
        .ok()
        .and_then(|millis| millis.checked_mul(1_000))
        .and_then(Timestamp::from_microseconds)
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, Event, EventKind, KIND_VERSION, RunStatus};
    use neha::seq::Seq;

    use super::*;
    use crate::state::State;
    use crate::store::Projection as _;

    fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
        Event {
            seq: Seq::from_i64(seq).unwrap(),
            kind,
            version: KIND_VERSION,
            at: Timestamp::from_microseconds(0).unwrap(),
            author,
            acting: match author {
                Author::Bot(_) => Some(Id::new()),
                Author::User(_) => None,
            },
            command: Some(Id::new()),
            data,
        }
    }

    fn acted_event(
        kind: EventKind,
        author: Author,
        acting: Id,
        data: serde_json::Value,
        seq: i64,
    ) -> Event {
        let mut event = event(kind, author, data, seq);
        event.acting = Some(acting);
        event
    }

    fn run_data(chat: Id, bot: Id, run: Id) -> serde_json::Value {
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        })
    }

    /// One owner, their Bot and Chat, and a second User who reads none of it.
    struct Fixture {
        state: State,
        owner: Id,
        other: Id,
        bot: Id,
        computer: Id,
        chat: Id,
        run: Id,
        seq: i64,
    }

    impl Fixture {
        fn new() -> Self {
            let owner = Id::new();
            let other = Id::new();
            let computer = Id::new();
            let bot = Id::new();
            let chat = Id::new();
            let run = Id::new();
            let mut state = State::default();
            let mut seq = 1;
            for (user, name) in [(owner, "Ada"), (other, "Grace")] {
                state
                    .apply(&event(
                        EventKind::UserJoined,
                        Author::User(user),
                        serde_json::json!({"display_name": name, "is_admin": false}),
                        seq,
                    ))
                    .unwrap();
                seq += 1;
            }
            state
                .apply(&event(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::BotCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&event(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                    seq,
                ))
                .unwrap();
            seq += 1;
            state
                .apply(&acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                ))
                .unwrap();
            seq += 1;

            Self {
                state,
                owner,
                other,
                bot,
                computer,
                chat,
                run,
                seq,
            }
        }

        fn apply(&mut self, kind: EventKind, author: Author, data: serde_json::Value) {
            self.apply_acted(kind, author, self.owner, data);
        }

        fn apply_acted(
            &mut self,
            kind: EventKind,
            author: Author,
            acting: Id,
            data: serde_json::Value,
        ) {
            self.state
                .apply(&acted_event(kind, author, acting, data, self.seq))
                .unwrap();
            self.seq += 1;
        }

        fn items(&self, account: Id) -> Vec<AttentionItem> {
            attention_list(&self.state, account).items
        }

        fn ids(&self, account: Id) -> Vec<Id> {
            self.items(account)
                .into_iter()
                .map(|item| item.id)
                .collect()
        }
    }

    #[test]
    fn an_identifier_created_at_is_its_time_prefix() {
        let id = Id::from_deterministic(1_700_000_000_123, &[b"request"]);
        assert_eq!(created_at(id).as_microseconds(), 1_700_000_000_123_000);
    }

    #[test]
    fn each_wait_appears_and_leaves_when_its_recorded_outcome_lands() {
        let mut fixture = Fixture::new();
        let approval = Id::new();
        fixture.apply(
            EventKind::ApprovalRequested,
            Author::Bot(fixture.bot),
            serde_json::json!({
                "approval": approval,
                "run": fixture.run,
                "bot": fixture.bot,
                "computer": fixture.computer,
                "chat": fixture.chat,
                "acting": fixture.owner,
                "action": Id::new(),
                "index": 0,
                "step": 1,
                "call": "call-1",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "shell: true",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "cautions": [],
            }),
        );
        assert_eq!(fixture.ids(fixture.owner), vec![approval]);
        // The other User sees nothing in a Chat that is not theirs.
        assert!(fixture.ids(fixture.other).is_empty());
        fixture.apply(
            EventKind::ApprovalExpired,
            Author::Bot(fixture.bot),
            serde_json::json!({"approval": approval, "run": fixture.run}),
        );
        assert!(fixture.ids(fixture.owner).is_empty(), "expired");

        let question = Id::new();
        let message = Id::new();
        fixture.apply(
            EventKind::MessageAdded,
            Author::Bot(fixture.bot),
            serde_json::json!({
                "message": message,
                "chat": fixture.chat,
                "text": "Continue?",
                "run": fixture.run,
                "card": {"kind": "question", "question": question,
                    "input": {"text": "Continue?"}},
            }),
        );
        fixture.apply(
            EventKind::QuestionRequested,
            Author::Bot(fixture.bot),
            serde_json::json!({
                "question": question,
                "message": message,
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "acting": fixture.owner,
                "step": 1,
                "index": 0,
                "call": "call-2",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
        );
        assert_eq!(fixture.ids(fixture.owner), vec![question]);
        fixture.apply(
            EventKind::QuestionExpired,
            Author::Bot(fixture.bot),
            serde_json::json!({"question": question, "run": fixture.run}),
        );
        assert!(fixture.ids(fixture.owner).is_empty(), "expired");

        let request = Id::new();
        fixture.apply(
            EventKind::VaultRequested,
            Author::Bot(fixture.bot),
            serde_json::json!({
                "request": request,
                "run": fixture.run,
                "chat": fixture.chat,
                "bot": fixture.bot,
                "acting": fixture.owner,
                "step": 1,
                "index": 0,
                "call": "call-3",
                "kind": "secret",
                "name": "site-api-key",
                "label": "Deploy key",
                "purpose": "Push the release",
                "replace": null,
                "expires_at": null,
            }),
        );
        assert_eq!(fixture.ids(fixture.owner), vec![request]);
        // A credential request is strictly the acting User's, even when the
        // record names another reader of the same Conversation.
        assert!(fixture.ids(fixture.other).is_empty());
        fixture.apply(
            EventKind::CredentialExpired,
            Author::Bot(fixture.bot),
            serde_json::json!({"request": request, "run": fixture.run}),
        );
        assert!(fixture.ids(fixture.owner).is_empty(), "expired");

        let takeover = Id::new();
        fixture.apply(
            EventKind::RunWaiting,
            Author::Bot(fixture.bot),
            serde_json::json!({
                "run": fixture.run,
                "reason": "takeover",
                "text": "Sign in to the bank.",
                "request": takeover,
            }),
        );
        let items = fixture.items(fixture.owner);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, AttentionKind::Takeover);
        // A Run that is no longer Waiting cannot be answered, whatever its
        // last recorded wait says.
        fixture.state.runs.get_mut(&fixture.run).unwrap().status = RunStatus::Running;
        assert!(fixture.ids(fixture.owner).is_empty(), "not waiting");
        fixture.state.runs.get_mut(&fixture.run).unwrap().status = RunStatus::Waiting;
        assert_eq!(items[0].id, takeover);
        assert_eq!(items[0].waiting_on, fixture.owner);
        assert!(items[0].wait.is_some());
        assert_eq!(items[0].waiting_on, fixture.owner);
        assert!(fixture.ids(fixture.other).is_empty());
        fixture.apply(
            EventKind::RunWaiting,
            Author::User(fixture.owner),
            serde_json::json!({
                "run": fixture.run,
                "reason": "takeover",
                "text": "Sign in to the bank.",
                "request": takeover,
                "answer": "not_now",
            }),
        );
        assert!(fixture.ids(fixture.owner).is_empty(), "declined");
    }
    /// The approval JSON one Run asks with, at the step every fixture uses.
    fn approval_json(chat: Id, bot: Id, acting: Id, run: Id, computer: Id) -> serde_json::Value {
        serde_json::json!({
            "approval": Id::new(),
            "run": run,
            "bot": bot,
            "computer": computer,
            "chat": chat,
            "acting": acting,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "shell",
            "arguments": {"command": "true"},
            "summary": "shell: true",
            "reason": "rule",
            "rule": null,
            "lasting_scope": null,
            "cautions": [],
        })
    }

    fn run_started_data(chat: Id, bot: Id, run: Id) -> serde_json::Value {
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        })
    }

    #[test]
    fn losing_bot_access_drops_a_chat_approval_while_its_run_still_waits() {
        let mut fixture = Fixture::new();
        // The owner shares the Bot with the second User, who opens their own
        // Chat and starts a Run there.
        fixture.apply(
            EventKind::BotAccessChanged,
            Author::User(fixture.owner),
            serde_json::json!({"bot": fixture.bot,
                "access": {"kind": "named", "users": [fixture.other]}}),
        );
        let other_chat = Id::new();
        let other_run = Id::new();
        fixture.apply(
            EventKind::ChatCreated,
            Author::User(fixture.other),
            serde_json::json!({"chat": other_chat, "owner": fixture.other, "bot": fixture.bot}),
        );
        fixture.apply_acted(
            EventKind::RunStarted,
            Author::Bot(fixture.bot),
            fixture.other,
            run_started_data(other_chat, fixture.bot, other_run),
        );
        let approval = approval_json(
            other_chat,
            fixture.bot,
            fixture.other,
            other_run,
            fixture.computer,
        );
        let approval_id = Id::new();
        let mut approval = approval;
        approval["approval"] = json_id_value(approval_id);
        fixture.apply_acted(
            EventKind::ApprovalRequested,
            Author::Bot(fixture.bot),
            fixture.other,
            approval,
        );
        assert_eq!(fixture.ids(fixture.other), vec![approval_id]);

        // Revoking the share closes the answer without ending the Run.
        fixture.apply(
            EventKind::BotAccessChanged,
            Author::User(fixture.owner),
            serde_json::json!({"bot": fixture.bot, "access": {"kind": "owner_only"}}),
        );
        assert_eq!(
            fixture.state.runs.get(&other_run).map(|run| run.status),
            Some(RunStatus::Waiting),
            "the Run still waits; only access changed"
        );
        assert!(
            fixture.ids(fixture.other).is_empty(),
            "an approval the account can no longer answer leaves the list"
        );
    }

    #[test]
    fn removing_the_group_bot_drops_group_waits_while_their_runs_still_wait() {
        let mut fixture = Fixture::new();
        let group = Id::new();
        fixture.apply(
            EventKind::GroupCreated,
            Author::User(fixture.owner),
            serde_json::json!({"group": group, "owner": fixture.owner, "name": "Work"}),
        );
        fixture.apply(
            EventKind::GroupGrantSet,
            Author::User(fixture.owner),
            serde_json::json!({"group": group,
                "principal": {"kind": "bot", "id": fixture.bot},
                "role": "post"}),
        );
        fixture.apply(
            EventKind::GroupGrantSet,
            Author::User(fixture.owner),
            serde_json::json!({"group": group,
                "principal": {"kind": "user", "id": fixture.other},
                "role": "post"}),
        );
        let run = Id::new();
        fixture.apply_acted(
            EventKind::RunStarted,
            Author::Bot(fixture.bot),
            fixture.other,
            run_started_data(group, fixture.bot, run),
        );
        let approval_id = Id::new();
        let mut approval = approval_json(group, fixture.bot, fixture.other, run, fixture.computer);
        approval["approval"] = json_id_value(approval_id);
        fixture.apply_acted(
            EventKind::ApprovalRequested,
            Author::Bot(fixture.bot),
            fixture.other,
            approval,
        );
        assert_eq!(fixture.ids(fixture.other), vec![approval_id]);
        assert_eq!(fixture.ids(fixture.owner), vec![approval_id]);

        // The event-only removal a Group grant change makes. The command also
        // ends the Bot's Runs; this proves the list itself reads the grant.
        fixture.apply(
            EventKind::GroupGrantRevoked,
            Author::User(fixture.owner),
            serde_json::json!({"group": group, "principal": {"kind": "bot", "id": fixture.bot}}),
        );
        assert_eq!(
            fixture.state.runs.get(&run).map(|run| run.status),
            Some(RunStatus::Waiting),
            "the Run still waits; only the Bot's grant changed"
        );
        assert!(fixture.ids(fixture.other).is_empty());
        assert!(fixture.ids(fixture.owner).is_empty());

        // Granting it again restores the wait.
        fixture.apply(
            EventKind::GroupGrantSet,
            Author::User(fixture.owner),
            serde_json::json!({"group": group,
                "principal": {"kind": "bot", "id": fixture.bot},
                "role": "post"}),
        );
        assert_eq!(fixture.ids(fixture.other), vec![approval_id]);
    }

    fn json_id_value(id: Id) -> serde_json::Value {
        serde_json::to_value(id).unwrap()
    }
}
