//! The audience rules, the three contexts, and the projection they share.

use std::collections::{HashMap, HashSet};

use neha::id::Id;
use neha::record::{Author, Event, EventKind, PageAccess};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::{Value, json};

use super::*;
use crate::commit::{
    ApprovalRoutingMeta, CommitRoutingMeta, QuestionRoutingMeta, RunRoutingMeta,
    VaultRequestRoutingMeta,
};
use crate::state::{
    ApprovalView, AutomationFireView, BoardView, BotView, ChatView, ColdAccess as _, ColdSnapshot,
    CompactionView, FileLog, FileView, GroupView, MessageLog, MessageView, PageAcl, PageRecord,
    QuestionView, ReplayState, RunView, State, TaskView, ThreadView, UserView, VaultRequestView,
};
use crate::store::{ApprovalRouting, PageRouting, Routing, RunRouting, TaskRouting};

/// An event written by the kind's author, with the data a test names.
fn event(kind: EventKind, author: Author, data: Value) -> Event {
    Event {
        seq: Seq::ZERO,
        kind,
        version: 1,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting: None,
        command: None,
        data,
    }
}

/// A projection where the reader administers nothing and reads nothing.
fn empty_view() -> Visibility {
    Visibility {
        readable_chats_known: true,
        ..Visibility::default()
    }
}

struct Fixture {
    state: ReplayState,
    owner: Id,
    admin: Id,
    member: Id,
    stranger: Id,
    bot: Id,
    chat: Id,
    group: Id,
    public_group: Id,
    group_run: Id,
    thread: Id,
    approval: Id,
    question: Id,
    page: Id,
    task: Id,
    board: Id,
    file: Id,
    vault_request: Id,
    automation: Id,
}

fn fixture() -> Fixture {
    let owner = Id::new();
    let admin = Id::new();
    let member = Id::new();
    let stranger = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let public_group = Id::new();
    let run = Id::new();
    let group_run = Id::new();
    let group_run_message = Id::new();
    let thread = Id::new();
    let approval = Id::new();
    let question = Id::new();
    let page = Id::new();
    let task = Id::new();
    let board = Id::new();
    let file = Id::new();
    let vault_request = Id::new();
    let automation = Id::new();
    let mut state = State::default();
    for (id, role) in [
        (owner, "owner"),
        (admin, "admin"),
        (member, "member"),
        (stranger, "member"),
    ] {
        let user: UserView = serde_json::from_value(json!({
            "id": id,
            "display_name": role,
            "role": role,
        }))
        .unwrap();
        state.users.insert(id, user);
    }
    let bot_view: BotView = serde_json::from_value(json!({
        "id": bot,
        "owner": owner,
        "access": {"kind": "named", "users": [member]},
        "name": "Shared",
        "computer": Id::new(),
        "chat": chat,
        "response_mode": "all",
    }))
    .unwrap();
    state.bots.insert(bot, bot_view);
    let chat_view: ChatView = serde_json::from_value(json!({
        "id": chat,
        "owner": owner,
        "bot": bot,
    }))
    .unwrap();
    state.chats.insert(chat, chat_view);
    let mut group_view: GroupView = serde_json::from_value(json!({
        "id": group,
        "owner": member,
        "name": "Private",
        "members": [
            {"member": {"kind": "user", "id": member}, "role": "manage"},
            {"member": {"kind": "user", "id": admin}, "role": "post"},
            {"member": {"kind": "user", "id": owner}, "role": "read"},
            {"member": {"kind": "bot", "id": bot}, "role": "post", "added_by": owner},
        ],
    }))
    .unwrap();
    group_view.board_id = Some(board);
    state.groups.insert(group, group_view);
    let public_group_view: GroupView = serde_json::from_value(json!({
        "id": public_group,
        "owner": admin,
        "name": "Public",
        "members": [],
        "everyone": "read",
    }))
    .unwrap();
    state.groups.insert(public_group, public_group_view);
    let run_view: RunView = serde_json::from_value(json!({
        "id": run,
        "chat": chat,
        "bot": bot,
        "acting": owner,
        "command": Id::new(),
        "message": Id::new(),
        "seq": Seq::from_i64(1).unwrap(),
        "status": "running",
        "reply": null,
        "usage": null,
        "usage_seq": Seq::ZERO,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }))
    .unwrap();
    state.runs.insert(run, run_view);
    let group_run_view: RunView = serde_json::from_value(json!({
        "id": group_run,
        "chat": group,
        "bot": bot,
        "acting": member,
        "command": Id::new(),
        "message": group_run_message,
        "seq": Seq::from_i64(2).unwrap(),
        "status": "running",
        "reply": null,
        "usage": null,
        "usage_seq": Seq::ZERO,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "subagent_title": "Research",
    }))
    .unwrap();
    state.runs.insert(group_run, group_run_view);
    let approval_view: ApprovalView = serde_json::from_value(json!({
        "approval": approval,
        "run": group_run,
        "bot": bot,
        "computer": Id::new(),
        "chat": group,
        "acting": member,
        "action": Id::new(),
        "index": 0,
        "step": 1,
        "call": "call-1",
        "tool": "shell",
        "arguments": {"command": "printf private"},
        "summary": "private",
        "reason": "rule",
        "ambiguous": false,
        "cautions": [],
        "decided": null,
        "expired": false,
        "seq": Seq::from_i64(3).unwrap(),
    }))
    .unwrap();
    let question_view: QuestionView = serde_json::from_value(json!({
        "question": question,
        "message": Id::new(),
        "run": group_run,
        "chat": group,
        "bot": bot,
        "acting": member,
        "step": 1,
        "index": 0,
        "call": "call-2",
        "input": {"text": "Continue?"},
        "decision": null,
        "answer": null,
        "expired": false,
        "closed": false,
        "expires_at": null,
        "seq": Seq::from_i64(4).unwrap(),
    }))
    .unwrap();
    state.questions.insert(question, question_view);
    let page_record: PageRecord = serde_json::from_value(json!({
        "view": {
            "id": page,
            "chat": chat,
            "owner": owner,
            "bot": bot,
            "title": "Shared Page",
            "access": {"kind": "people", "users": [member]},
            "read_only": false,
            "current_version": 1,
            "media_type": "text/html",
            "size": 1,
            "sha256": "a".repeat(64),
            "created": Timestamp::UNIX_EPOCH,
            "updated": Timestamp::UNIX_EPOCH,
            "seq": Seq::from_i64(5).unwrap(),
        },
        "versions": {},
    }))
    .unwrap();
    let task_view: TaskView = serde_json::from_value(json!({
        "task": task,
        "group": group,
        "root_message": Id::new(),
        "thread": Id::new(),
        "owner": member,
        "assignee": null,
        "tags": [],
        "needs": [],
        "state": "ready",
        "active_run": null,
        "claimed_by": null,
        "created": Timestamp::UNIX_EPOCH,
        "changed_seq": Seq::from_i64(6).unwrap(),
    }))
    .unwrap();
    let board_view: BoardView = serde_json::from_value(json!({
        "board": board,
        "owner": admin,
        "name": "Board",
        "claimants": [],
        "tags": [],
        "created": Timestamp::UNIX_EPOCH,
    }))
    .unwrap();
    state.boards.insert(board, board_view);
    let message_view = MessageView {
        task_status: None,
        id: group_run_message,
        chat: group,
        author: Author::User(member),
        acting: None,
        text: "start".to_owned(),
        file: None,
        files: Vec::new(),
        card: None,
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::from_i64(1).unwrap(),
        run: Some(group_run),
        runs: vec![group_run],
        mentions: Vec::new(),
        all_bots: false,
        thread_id: Some(thread),
        reply_to: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        app_context: Vec::new(),
        source_channel: None,
    };
    let file_view = FileView {
        id: file,
        chat: group,
        name: "notes.md".to_owned(),
        media_type: "text/plain".to_owned(),
        sha256: "b".repeat(64),
        size: 1,
        author: Author::User(member),
        acting: None,
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::from_i64(7).unwrap(),
    };
    let thread_view = ThreadView {
        id: thread,
        chat: group,
        author: Author::User(member),
        preview: "start".to_owned(),
        card: None,
        file: None,
        created: Timestamp::UNIX_EPOCH,
        created_seq: Seq::from_i64(1).unwrap(),
        reply_count: 0,
        latest: None,
        participants: vec![Author::User(member)],
        last_activity: Timestamp::UNIX_EPOCH,
        last_activity_seq: Seq::from_i64(1).unwrap(),

        archived_at: None,
        work_plan: None,
        work_plan_summary: None,
    };
    let mut cold = ColdSnapshot {
        pages: HashMap::from([(page, page_record)]),
        page_acls: HashMap::from([(
            page,
            PageAcl {
                owner,
                access: PageAccess::People {
                    users: vec![member],
                },
                source_chat: chat,
                bot,
                read_only: false,
            },
        )]),
        tasks: std::collections::BTreeMap::from([(task, task_view)]),
        messages: MessageLog::from_complete([message_view]),
        files: FileLog::from_complete([file_view]),
        ..ColdSnapshot::default()
    };
    cold.group_threads
        .insert(group, HashMap::from([(thread, thread_view)]));
    cold.approvals.insert(approval, approval_view);
    cold.compactions.insert(
        (group, Some(thread), bot),
        CompactionView {
            chat: group,
            thread: Some(thread),
            bot,
            up_to_seq: Seq::from_i64(8).unwrap(),
            summary: "summary".to_owned(),
            seq: Seq::from_i64(9).unwrap(),
        },
    );
    cold.automation_firings.insert(
        automation,
        vec![AutomationFireView {
            scheduled_at: Timestamp::UNIX_EPOCH,
            fired_at: Timestamp::UNIX_EPOCH,
            outcome: neha::record::AutomationOutcome::Started {
                run: group_run,
                check: None,
            },
            run_status: Some(neha::record::RunStatus::Running),
            run_error: None,
        }],
    );
    cold.vault_requests.insert(
        vault_request,
        VaultRequestView {
            request: vault_request,
            run: group_run,
            chat: group,
            bot,
            acting: member,
            step: 1,
            index: 0,
            call: "call-3".to_owned(),
            kind: neha::vault::VaultKind::Key,
            name: "api".to_owned(),
            label: "API".to_owned(),
            purpose: "test".to_owned(),
            replace: None,
            template: None,
            schema: None,
            defaults: None,
            ephemeral_only: false,
            granted_entry: None,
            granted_persistent: false,
            saved: false,
            declined: false,
            expired: false,
            answered: false,
            expires_at: None,
            seq: Seq::from_i64(10).unwrap(),
        },
    );
    let state = ReplayState::from_snapshot(state, cold);
    Fixture {
        state,
        owner,
        admin,
        member,
        stranger,
        bot,
        chat,
        group,
        public_group,
        group_run,
        thread,
        approval,
        question,
        page,
        task,
        board,
        file,
        vault_request,
        automation,
    }
}

/// The SQL routing a catch-up read of this full State would return.
fn catch_up_routing(state: &State, cold: &ColdSnapshot) -> Routing {
    let mut routing = Routing::default();
    for (run, view) in state.runs.iter().chain(cold.terminal_runs.iter()) {
        routing.runs.insert(
            *run,
            RunRouting {
                chat: view.chat,
                acting: view.acting,
                computer: view.computer,
                message: view.message,
                subagent_title: view.subagent_title.clone(),
                thread_id: view.thread_id.or_else(|| {
                    cold.messages
                        .get_first(view.message, view.chat)
                        .and_then(|message| message.thread_id)
                }),
            },
        );
    }
    for approval in cold.approvals.values() {
        routing.approvals.insert(
            approval.approval,
            ApprovalRouting {
                chat: approval.chat,
                run: approval.run,
                acting: approval.acting,
                computer: approval.computer,
                transfer_from: (approval.tool == "transfer_file")
                    .then_some(approval.transfer_from)
                    .flatten(),
                management: approval.reason == neha::record::ApprovalReason::SpaceManagement,
                bot: approval.bot,
            },
        );
    }
    for (task, view) in &cold.tasks {
        routing
            .tasks
            .insert(*task, TaskRouting { group: view.group });
    }
    for (page, record) in &cold.pages {
        routing.pages.insert(
            *page,
            PageRouting {
                owner: record.view.owner,
                access: record.view.access.clone(),
                chat: record.view.chat,
                read_only: record.view.read_only,
            },
        );
    }
    for (request, view) in &cold.vault_requests {
        routing.vault_requests.insert(
            *request,
            crate::store::VaultRequestRouting {
                chat: view.chat,
                run: view.run,
                acting: view.acting,
            },
        );
    }
    for message in cold.messages.iter_loaded() {
        if let Some(thread_id) = message.thread_id {
            routing.message_threads.insert(message.id, thread_id);
        }
    }
    routing
}

/// The routing a commit of this State's events would capture before eviction.
fn commit_routing(state: &State, cold: &ColdSnapshot) -> CommitRoutingMeta {
    let mut meta = CommitRoutingMeta::default();
    for (run, view) in state.runs.iter().chain(cold.terminal_runs.iter()) {
        meta.runs.insert(
            *run,
            RunRoutingMeta {
                chat: view.chat,
                acting: view.acting,
                computer: view.computer,
                thread_id: view.thread_id.or_else(|| {
                    cold.messages
                        .get_first(view.message, view.chat)
                        .and_then(|message| message.thread_id)
                }),
                subagent_title: view.subagent_title.clone(),
            },
        );
    }
    for approval in cold.approvals.values() {
        meta.approvals.insert(
            approval.approval,
            ApprovalRoutingMeta {
                chat: approval.chat,
                run: approval.run,
                acting: approval.acting,
                computer: approval.computer,
                transfer_from: (approval.tool == "transfer_file")
                    .then_some(approval.transfer_from)
                    .flatten(),
                management: approval.reason == neha::record::ApprovalReason::SpaceManagement,
                bot: approval.bot,
            },
        );
    }
    for (question, view) in state.questions.iter().chain(
        cold.questions
            .iter()
            .filter(|(id, _)| !state.questions.contains_key(id)),
    ) {
        meta.questions.insert(
            *question,
            QuestionRoutingMeta {
                chat: view.chat,
                acting: view.acting,
            },
        );
    }
    for (request, view) in &cold.vault_requests {
        meta.vault_requests.insert(
            *request,
            VaultRequestRoutingMeta {
                chat: view.chat,
                acting: view.acting,
            },
        );
    }
    for (task, view) in &cold.tasks {
        meta.tasks
            .insert(*task, crate::commit::TaskRoutingMeta { group: view.group });
    }
    for (page, acl) in &cold.page_acls {
        meta.pages.insert(
            *page,
            crate::commit::PageRoutingMeta {
                owner: acl.owner,
                access: acl.access.clone(),
                source_chat: acl.source_chat,
                read_only: acl.read_only,
            },
        );
    }
    for message in cold.messages.iter_loaded() {
        if let Some(thread_id) = message.thread_id {
            meta.message_threads.insert(message.id, thread_id);
        }
    }
    meta
}

fn full_view(state: &dyn AudienceState, account: Id, event: &Event) -> Visibility {
    Visibility::for_events(
        &AudienceContext::FullState(state),
        account,
        std::slice::from_ref(event),
    )
}

/// The event one viewer receives, whichever projection kind produced it.
fn viewer_event(account: Id, event: &Event, view: &Visibility) -> Option<Event> {
    match project_for_viewer(account, event, view)? {
        ProjectedEvent::Unmodified => Some(event.clone()),
        ProjectedEvent::Custom(event) => Some(event),
    }
}

fn full_projection(state: &dyn AudienceState, account: Id, event: Event) -> Option<Event> {
    let view = full_view(state, account, &event);
    viewer_event(account, &event, &view)
}

fn candidates(viewer: Id, audience: &Audience) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::Accounts(accounts) => accounts.contains(&viewer),
        Audience::Nobody => false,
    }
}

/// The test-only reference table every kind is checked against.
///
/// Writing it out separately is the point: a kind that changes rule without a
/// deliberate test change fails, and a new kind cannot compile without a row.
fn reference_rule(kind: EventKind) -> Kind {
    match kind {
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::SpaceLimitsUpdated
        | EventKind::SpaceReviewModel
        | EventKind::BotAccessChanged
        | EventKind::BotDeleted
        | EventKind::PluginRemoved => Kind::Everyone,
        EventKind::InvitationChanged
        | EventKind::PluginInstalled
        | EventKind::PluginUpdated
        | EventKind::PluginEnabled
        | EventKind::PluginDisabled
        | EventKind::PluginReported => Kind::Admins,
        EventKind::RunAccess => Kind::Nobody,
        EventKind::BotMoved | EventKind::BotRenamed => Kind::BotUsers,
        EventKind::BotUpdated => Kind::BotSharedUpdate,
        EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved => Kind::Provider,
        EventKind::GroupCreated | EventKind::GroupMemberAdded | EventKind::GroupMemberRemoved => {
            Kind::GroupMembership
        }
        EventKind::GroupBotSubscriptionSet
        | EventKind::GroupBoardSet
        | EventKind::GroupCanvasSaved
        | EventKind::GroupUpdated
        | EventKind::GroupArchived => Kind::GroupReaders,
        EventKind::GroupDeleted => Kind::GroupDeletion,
        EventKind::GroupGrantSet | EventKind::GroupGrantRevoked => Kind::GroupGrant,
        EventKind::TaskCreated | EventKind::TaskUpdated | EventKind::TaskStateChanged => {
            Kind::TaskReaders
        }
        EventKind::BoardUpdated => Kind::BoardReaders,
        EventKind::BoardCreated
        | EventKind::BoardGrantSet
        | EventKind::BoardGrantRevoked
        | EventKind::BoardArchived
        | EventKind::BoardCanvasSaved
        | EventKind::BoardDeleted => Kind::BoardAccess,
        EventKind::MessageAdded
        | EventKind::FileAdded
        | EventKind::FileDeleted
        | EventKind::ChatCompacted
        | EventKind::SummonAdded
        | EventKind::SummonDismissed
        | EventKind::ThreadArchived => Kind::ConversationStream,
        EventKind::PageCreated
        | EventKind::PageSaved
        | EventKind::PageRenamed
        | EventKind::PageArchived => Kind::PageContent,
        EventKind::PageAccessChanged
        | EventKind::PagePublicLinkEnabled
        | EventKind::PagePublicLinkRevoked => Kind::PageSharing,
        EventKind::PageDeleted => Kind::PageDeletion,
        EventKind::PageTransferred => Kind::PageTransfer,
        EventKind::RunQueued
        | EventKind::RunStarted
        | EventKind::RunContext
        | EventKind::RunFinished
        | EventKind::RunStep
        | EventKind::ActionStarted
        | EventKind::ActionFinished
        | EventKind::RunReply
        | EventKind::RunSteered
        | EventKind::SubagentAnswered
        | EventKind::RunPlanned
        | EventKind::RunWaiting
        | EventKind::RunResumed => Kind::RunStream,
        EventKind::ApprovalRequested | EventKind::ApprovalDecided | EventKind::ApprovalExpired => {
            Kind::ApprovalStream
        }
        EventKind::QuestionRequested | EventKind::QuestionDecided | EventKind::QuestionExpired => {
            Kind::QuestionReaders
        }
        EventKind::PlanUpdated => Kind::ConversationReaders,
        EventKind::MemoryAdded | EventKind::MemoryAnswered | EventKind::RuleAdded => {
            Kind::BotRestricted
        }
        EventKind::SkillAdded | EventKind::SkillUpdated | EventKind::SkillRemoved => Kind::Skill,
        EventKind::LabsFlagSet => Kind::Labs,
        EventKind::McpServerAdded
        | EventKind::McpServerUpdated
        | EventKind::McpServerRemoved
        | EventKind::McpServerAuthRequired
        | EventKind::McpOAuthClientSet
        | EventKind::McpOAuthClientCleared => Kind::McpScope,
        EventKind::BotCreated
        | EventKind::BotTemplateLinkPublished
        | EventKind::BotTemplateLinkRevoked
        | EventKind::ComputerCreated
        | EventKind::ComputerUpdated
        | EventKind::ComputerRenamed
        | EventKind::ComputerDeleted
        | EventKind::ComputerGrantAdded
        | EventKind::ComputerGrantRemoved
        | EventKind::LocalExecutionPolicySet
        | EventKind::ComputerAppGrantSet
        | EventKind::ComputerAppGrantRevoked
        | EventKind::ComputerAppForegroundPolicySet
        | EventKind::ChatCreated
        | EventKind::GroupStateChanged
        | EventKind::RuleRemoved
        | EventKind::BotSkillEnabled
        | EventKind::BotSkillDisabled
        | EventKind::BotMcpEnabled
        | EventKind::BotMcpDisabled
        | EventKind::MemoryRemoved
        | EventKind::VaultRequested
        | EventKind::VaultSaved
        | EventKind::VaultAnswered
        | EventKind::VaultDeclined
        | EventKind::CredentialExpired
        | EventKind::VaultRemoved
        | EventKind::VaultUsed
        | EventKind::VaultUpdated
        | EventKind::VaultRequestGranted
        | EventKind::ScreenControl
        | EventKind::AutomationAdded
        | EventKind::AutomationUpdated
        | EventKind::AutomationRemoved
        | EventKind::AutomationFired
        | EventKind::AutomationFingerprint
        | EventKind::AutomationAutoPaused
        | EventKind::AutomationStopped
        | EventKind::NotificationMuted
        | EventKind::UserInFlightMode
        | EventKind::UserApprovalMode
        | EventKind::UserWebSearchSet
        | EventKind::UserPrimaryBotSet
        | EventKind::ApprovalExceptionAdded
        | EventKind::ApprovalExceptionRemoved
        | EventKind::ApprovalExceptionToggled => Kind::Own,
    }
}

#[test]
fn every_event_kind_has_one_reference_rule() {
    assert_eq!(EventKind::ALL.len(), 142);
    for kind in EventKind::ALL {
        assert_eq!(of(*kind), reference_rule(*kind), "{kind:?}");
    }
}

#[test]
fn labs_flag_set_follows_scope() {
    let fixture = fixture();
    let space_event = event(
        EventKind::LabsFlagSet,
        Author::User(fixture.admin),
        json!({
            "key": "test_space_lab",
            "scope": "space",
            "enabled": true,
        }),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, space_event.clone()).is_some(),
        "every Space member receives a Space-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.admin, space_event).is_some(),
        "admins receive a Space-scoped LabsFlagSet"
    );

    let user_event = event(
        EventKind::LabsFlagSet,
        Author::User(fixture.member),
        json!({
            "key": "test_user_lab",
            "scope": "user",
            "user": fixture.member,
            "enabled": true,
        }),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, user_event.clone()).is_some(),
        "the author receives their own User-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.admin, user_event.clone()).is_none(),
        "another member (even an Admin) never receives someone else's User-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.owner, user_event).is_none(),
        "the Owner never receives someone else's User-scoped LabsFlagSet"
    );
}

fn private_data(fixture: &Fixture) -> Value {
    json!({
        "bot": fixture.bot,
        "chat": fixture.chat,
        "group": fixture.group,
        "run": fixture.group_run,
        "approval": fixture.approval,
        "question": fixture.question,
        "page": fixture.page,
        "task": fixture.task,
        "board": fixture.board,
        "owner": fixture.owner,
        "user": fixture.member,
        "acting": fixture.member,
        "from": fixture.stranger,
        "to": fixture.admin,
        "users": [fixture.member, fixture.stranger],
        "groups": [fixture.group],
        "source_chat": fixture.group,
        "member": {"kind": "user", "id": fixture.stranger},
        "principal": {"kind": "user", "id": fixture.stranger},
        "previous": PageAccess::Space,
        "access": PageAccess::OwnerOnly,
        "was_public": false,
        "members": [fixture.owner, fixture.admin, fixture.member],
        "library": "bot",
        "scope": "user",
        "picture": {"shape": "heart", "colour": "cyan", "value": 1},
    })
}

fn public_data(fixture: &Fixture) -> Value {
    json!({
        "bot": fixture.bot,
        "chat": fixture.chat,
        "group": fixture.group,
        "run": fixture.group_run,
        "approval": fixture.approval,
        "question": fixture.question,
        "page": fixture.page,
        "task": fixture.task,
        "board": fixture.board,
        "owner": null,
        "user": fixture.member,
        "acting": fixture.member,
        "from": fixture.owner,
        "to": fixture.admin,
        "users": [fixture.member, fixture.stranger],
        "groups": [fixture.group, fixture.public_group],
        "source_chat": fixture.public_group,
        "member": {"kind": "user", "id": fixture.stranger},
        "principal": {"kind": "everyone"},
        "previous": PageAccess::OwnerOnly,
        "access": PageAccess::Space,
        "was_public": true,
        "members": [fixture.owner, fixture.admin, fixture.member],
        "library": "space",
        "scope": "space",
        "picture": {"shape": "heart", "colour": "cyan", "value": 1},
    })
}

/// Kinds whose recorded data never names the Conversation: routing must place
/// the Run or Approval.
fn data_without_chat(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::RunFinished
            | EventKind::RunReply
            | EventKind::ApprovalRequested
            | EventKind::ApprovalDecided
            | EventKind::ApprovalExpired
            | EventKind::QuestionDecided
            | EventKind::QuestionExpired
    )
}

#[test]
fn live_catch_up_and_full_state_agree_for_every_kind() {
    let fixture = fixture();
    let full = fixture.state.clone();
    let meta = commit_routing(fixture.state.hot(), &fixture.state.cold_snapshot());
    let routing = catch_up_routing(fixture.state.hot(), &fixture.state.cold_snapshot());
    let hot = fixture.state.hot().clone();
    let authority = RoutingAuthority {
        routing,
        hot: HotPresence::default(),
    };
    let contexts = [
        AudienceContext::FullState(&full),
        AudienceContext::Live {
            state: &hot,
            routing: Some(&meta),
        },
        AudienceContext::CatchUp {
            state: &hot,
            authority: Some(&authority),
        },
    ];
    let accounts = [
        fixture.owner,
        fixture.admin,
        fixture.member,
        fixture.stranger,
    ];
    for base in [private_data(&fixture), public_data(&fixture)] {
        for kind in EventKind::ALL {
            for (author, acting) in [
                (Author::User(fixture.owner), Some(fixture.member)),
                (Author::Bot(fixture.bot), Some(fixture.stranger)),
                (Author::User(fixture.stranger), None),
            ] {
                let mut data = base.clone();
                if data_without_chat(*kind) {
                    data.as_object_mut()
                        .expect("event data is an object")
                        .remove("chat");
                }
                let mut event = event(*kind, author, data);
                event.acting = acting;
                let candidate = candidate_accounts(&event, &contexts[1]);
                for account in accounts {
                    let views = contexts
                        .iter()
                        .map(|context| {
                            Visibility::for_events(context, account, std::slice::from_ref(&event))
                        })
                        .collect::<Vec<_>>();
                    let expected = viewer_event(account, &event, &views[0]);
                    for (index, view) in views.iter().enumerate().skip(1) {
                        let actual = viewer_event(account, &event, view);
                        assert_eq!(
                            actual, expected,
                            "context {index} differs for {kind:?}, account {account}"
                        );
                    }
                    if expected.is_some() {
                        assert!(
                            candidates(account, &candidate),
                            "candidate audience misses {kind:?} for account {account}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn cold_eviction_reconstructs_run_and_approval_audiences() {
    let fixture = fixture();
    let mut full_hot = fixture.state.hot().clone();
    let mut cold = fixture.state.cold_snapshot();
    let mut finished_run = full_hot
        .runs
        .remove(&fixture.group_run)
        .expect("the fixture group Run");
    finished_run.status = neha::record::RunStatus::Succeeded;
    cold.terminal_runs.insert(fixture.group_run, finished_run);
    let mut closed_question = full_hot
        .questions
        .remove(&fixture.question)
        .expect("the fixture Question");
    closed_question.closed = true;
    cold.questions.insert(fixture.question, closed_question);
    cold.approvals
        .get_mut(&fixture.approval)
        .expect("the fixture approval")
        .decided = Some(true);
    let full = ReplayState::from_snapshot(full_hot.clone(), cold.clone());
    let meta = commit_routing(&full_hot, &cold);
    let routing = catch_up_routing(&full_hot, &cold);
    let hot = full_hot.clone();

    // The control rows and every historical collection the cold path drops.
    assert!(!hot.runs.contains_key(&fixture.group_run));

    let authority = RoutingAuthority {
        routing,
        hot: HotPresence::default(),
    };
    let contexts = [
        AudienceContext::FullState(&full),
        AudienceContext::Live {
            state: &hot,
            routing: Some(&meta),
        },
        AudienceContext::CatchUp {
            state: &hot,
            authority: Some(&authority),
        },
    ];
    let cases: Vec<(Event, Option<Id>, Vec<Id>)> = vec![
        (
            event(
                EventKind::RunFinished,
                Author::Bot(fixture.bot),
                json!({"run": fixture.group_run, "status": "succeeded"}),
            ),
            Some(fixture.member),
            vec![fixture.member, fixture.admin],
        ),
        (
            event(
                EventKind::ApprovalDecided,
                Author::User(fixture.member),
                json!({
                    "approval": fixture.approval,
                    "run": fixture.group_run,
                    "allow": true,
                }),
            ),
            Some(fixture.member),
            vec![fixture.member, fixture.admin],
        ),
        (
            event(
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": fixture.page, "version": 2}),
            ),
            Some(fixture.owner),
            vec![fixture.member],
        ),
        (
            event(
                EventKind::MessageAdded,
                Author::User(fixture.member),
                json!({"chat": fixture.group, "message": Id::new(), "text": "hi"}),
            ),
            None,
            vec![fixture.member, fixture.admin],
        ),
        (
            event(
                EventKind::FileAdded,
                Author::User(fixture.member),
                json!({"chat": fixture.group, "file": fixture.file}),
            ),
            None,
            vec![fixture.member, fixture.admin],
        ),
        (
            event(
                EventKind::ChatCompacted,
                Author::Bot(fixture.bot),
                json!({"chat": fixture.chat, "bot": fixture.bot, "up_to_seq": 2, "summary": "s"}),
            ),
            Some(fixture.owner),
            vec![fixture.owner],
        ),
        (
            event(
                EventKind::ChatCompacted,
                Author::Bot(fixture.bot),
                json!({
                    "chat": fixture.group,
                    "thread": fixture.thread,
                    "bot": fixture.bot,
                    "up_to_seq": 2,
                    "summary": "s",
                }),
            ),
            Some(fixture.member),
            vec![fixture.member, fixture.admin],
        ),
        (
            event(
                EventKind::AutomationFired,
                Author::User(fixture.owner),
                json!({"work": fixture.automation}),
            ),
            None,
            vec![fixture.owner],
        ),
        (
            event(
                EventKind::VaultRequested,
                Author::Bot(fixture.bot),
                json!({
                    "request": fixture.vault_request,
                    "run": fixture.group_run,
                    "chat": fixture.group,
                    "bot": fixture.bot,
                    "step": 1,
                    "index": 0,
                    "call": "call-3",
                }),
            ),
            Some(fixture.member),
            vec![fixture.member],
        ),
        (
            event(
                EventKind::PageSaved,
                Author::Bot(fixture.bot),
                json!({"page": fixture.page, "version": 2}),
            ),
            None,
            vec![fixture.member],
        ),
    ];
    for (mut event, acting, viewers) in cases {
        event.acting = acting;
        for &viewer in &viewers {
            let expected = full_projection(&full, viewer, event.clone());
            assert!(
                expected.is_some(),
                "the full State still reads {event:?} for {viewer}"
            );
            for (index, context) in contexts.iter().enumerate().skip(1) {
                let view = Visibility::for_events(context, viewer, std::slice::from_ref(&event));
                let actual = viewer_event(viewer, &event, &view);
                assert_eq!(
                    actual, expected,
                    "evicted context {index} lost {event:?} for {viewer}"
                );
            }
        }
    }

    // A FullState context over the evicted State still reads the projections
    // whose authority is the Page ACL, the Conversation, or the writer. The
    // evicted Run and Approval rows, and the pending Vault card that gates on
    // its Run, are what Live and CatchUp reconstruct from routing.
    for (event, viewer) in [
        (
            event(
                EventKind::MessageAdded,
                Author::User(fixture.member),
                json!({"chat": fixture.group, "message": Id::new(), "text": "hi"}),
            ),
            fixture.member,
        ),
        (
            event(
                EventKind::FileAdded,
                Author::User(fixture.member),
                json!({"chat": fixture.group, "file": fixture.file}),
            ),
            fixture.member,
        ),
        (
            event(
                EventKind::ChatCompacted,
                Author::Bot(fixture.bot),
                json!({
                    "chat": fixture.group,
                    "thread": fixture.thread,
                    "bot": fixture.bot,
                    "up_to_seq": 2,
                    "summary": "s",
                }),
            ),
            fixture.admin,
        ),
        (
            event(
                EventKind::AutomationFired,
                Author::User(fixture.owner),
                json!({"work": fixture.automation}),
            ),
            fixture.owner,
        ),
    ] {
        assert!(
            full_projection(&hot, viewer, event.clone()).is_some(),
            "FullState over the evicted State still reads {event:?}"
        );
    }
}

#[test]
fn provider_edits_reach_members_and_personal_edits_stay_with_their_owner() {
    let admin = Id::new();
    let member = Id::new();
    let provider = Id::new();
    let model = Id::new();
    let models = json!([{
        "id": model,
        "name": "atlas",
        "context_limit": 128_000,
        "max_output": 8_192,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "thinking_levels": [],
        "overrides": {"enabled": false, "context_limit": 4_096},
    }]);
    for kind in [EventKind::ProviderAdded, EventKind::ProviderModelsUpdated] {
        let mut data = json!({
            "provider": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "models": models.clone(),
            "default_model": model,
        });
        if kind == EventKind::ProviderModelsUpdated {
            data.as_object_mut().unwrap().remove("protocol");
            data.as_object_mut().unwrap().remove("base_url");
        }
        let projected = project_event(event(kind, Author::User(admin), data));
        assert_eq!(
            projected.data["models"][0]["overrides"]["enabled"],
            json!(false),
            "{kind:?} keeps the enabled override"
        );
        assert_eq!(
            projected.data["models"][0]["overrides"]["context_limit"],
            json!(4_096),
            "{kind:?} keeps the other overrides"
        );
    }

    // A Space Provider edit reaches every member.
    let space = event(
        EventKind::ProviderUpdated,
        Author::User(admin),
        json!({"provider": provider, "name": "Atlas", "enabled": false}),
    );
    let view = empty_view();
    let delivered =
        viewer_event(member, &space, &view).expect("every member reads a Space Provider edit");
    assert_eq!(delivered.data["name"], json!("Atlas"));
    assert_eq!(delivered.data["enabled"], json!(false));

    // A Personal Provider edit stays with its owner.
    let personal = event(
        EventKind::ProviderUpdated,
        Author::User(admin),
        json!({"provider": provider, "owner": admin, "enabled": false}),
    );
    assert!(
        viewer_event(member, &personal, &view).is_none(),
        "another member never learns a Personal Provider edit"
    );
    assert!(
        viewer_event(admin, &personal, &view).is_some(),
        "the owner reads their Personal Provider edit"
    );
}

#[test]
fn a_description_stays_on_the_recorded_event() {
    let owner = Id::new();
    let created = event(
        EventKind::BotCreated,
        Author::User(owner),
        json!({
            "bot": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
            "description": "Owns the parser.",
        }),
    );
    assert_eq!(
        project_event(created).data["description"],
        json!("Owns the parser.")
    );

    let updated = event(
        EventKind::GroupUpdated,
        Author::User(owner),
        json!({"group": Id::new(), "description": "Sources."}),
    );
    assert_eq!(
        project_event(updated).data["description"],
        json!("Sources.")
    );
}

#[test]
fn provider_update_candidates_follow_the_space_or_owner() {
    let fixture = fixture();
    let provider = Id::new();
    let context = AudienceContext::FullState(&fixture.state);
    let space = event(
        EventKind::ProviderUpdated,
        Author::User(fixture.admin),
        json!({"provider": provider, "name": "Atlas", "enabled": false}),
    );
    let personal = event(
        EventKind::ProviderUpdated,
        Author::User(fixture.admin),
        json!({"provider": provider, "owner": fixture.admin, "enabled": false}),
    );
    assert_eq!(
        candidate_accounts(&space, &context),
        Audience::Everyone,
        "a Space Provider edit is every member's candidate"
    );
    let Audience::Accounts(candidates) = candidate_accounts(&personal, &context) else {
        panic!("a Personal Provider edit has a bounded candidate audience");
    };
    assert!(candidates.contains(&fixture.admin));
    assert!(!candidates.contains(&fixture.member));
}

#[test]
fn run_access_names_no_client_even_its_acting_user() {
    let account = Id::new();
    let run = Id::new();
    let mut access = event(
        EventKind::RunAccess,
        Author::Bot(Id::new()),
        json!({"run": run, "full_access": true, "grants": ["/data"]}),
    );
    access.acting = Some(account);
    let mut view = empty_view();
    view.readable_runs.insert(run);
    assert!(!visible_to(account, &access, &view));
    assert!(full_projection(&State::default(), account, access).is_none());
}

#[test]
fn a_question_decision_reads_its_conversation_not_the_run_acl() {
    let account = Id::new();
    let chat = Id::new();
    let mut view = empty_view();
    view.readable_chats.insert(chat);
    let decided = event(
        EventKind::QuestionDecided,
        Author::Bot(Id::new()),
        json!({"question": Id::new(), "run": Id::new(), "chat": chat}),
    );
    assert!(visible_to(account, &decided, &view));
}

#[test]
fn a_work_plan_update_reaches_every_conversation_reader() {
    let mut fixture = fixture();
    let context = AudienceContext::FullState(&fixture.state);
    let mut group_update = event(
        EventKind::PlanUpdated,
        Author::Bot(fixture.bot),
        json!({
            "chat": fixture.group,
            "thread": fixture.thread,
            "run": fixture.group_run,
            "step": 1,
            "call": "call-1",
            "entries": [{"title": "Ship", "state": "doing", "note": "testing"}],
        }),
    );
    group_update.acting = Some(fixture.member);
    for viewer in [fixture.member, fixture.admin, fixture.owner] {
        assert!(
            candidates(viewer, &candidate_accounts(&group_update, &context)),
            "a Group member is a live candidate for work progress"
        );
        assert!(
            full_projection(&fixture.state, viewer, group_update.clone()).is_some(),
            "every Group reader receives work progress"
        );
    }
    assert!(
        !candidates(
            fixture.stranger,
            &candidate_accounts(&group_update, &context)
        ),
        "a non-member is not a live candidate"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, group_update).is_none(),
        "a non-member never receives a Group's work progress"
    );

    // A standalone Board's progress reaches its readers, including a
    // non-acting member, and stays hidden from a non-member.
    {
        let board = fixture
            .state
            .hot_mut()
            .boards
            .get_mut(&fixture.board)
            .unwrap();
        board.standalone = true;
        board.owner = fixture.admin;
        board.members.push(
            serde_json::from_value(json!({
                "member": {"kind": "user", "id": fixture.member}, "role": "post",
            }))
            .unwrap(),
        );
    }
    let board_run = Id::new();
    let mut board_run_view = fixture.state.hot().runs[&fixture.group_run].clone();
    board_run_view.id = board_run;
    board_run_view.chat = fixture.board;
    fixture
        .state
        .hot_mut()
        .runs
        .insert(board_run, board_run_view);
    let context = AudienceContext::FullState(&fixture.state);
    let mut board_update = event(
        EventKind::PlanUpdated,
        Author::Bot(fixture.bot),
        json!({
            "chat": fixture.board,
            "thread": Id::new(),
            "run": board_run,
            "step": 1,
            "call": "call-1",
            "entries": [{"title": "Ship", "state": "done"}],
        }),
    );
    board_update.acting = Some(fixture.member);
    for viewer in [fixture.member, fixture.admin] {
        assert!(
            candidates(viewer, &candidate_accounts(&board_update, &context)),
            "a Board reader is a live candidate for work progress"
        );
        assert!(
            full_projection(&fixture.state, viewer, board_update.clone()).is_some(),
            "every Board reader receives work progress"
        );
    }
    assert!(
        !candidates(
            fixture.stranger,
            &candidate_accounts(&board_update, &context)
        ),
        "a non-reader is not a live candidate for Board progress"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, board_update).is_none(),
        "a non-reader never receives Board progress"
    );

    // A 1:1 Chat's progress stays with its owner.
    let chat_clear = event(
        EventKind::PlanUpdated,
        Author::User(fixture.owner),
        json!({"chat": fixture.chat, "entries": []}),
    );
    assert!(full_projection(&fixture.state, fixture.owner, chat_clear.clone()).is_some());
    assert!(full_projection(&fixture.state, fixture.member, chat_clear.clone()).is_none());
    assert!(full_projection(&fixture.state, fixture.stranger, chat_clear).is_none());
}

#[test]
fn a_group_approval_is_redacted_for_members_and_complete_for_the_actor() {
    let fixture = fixture();
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "printf private"},
            "summary": "shell: printf private",
            "reason": "rule",
            "ambiguous": true,
            "review_reason": "the rule asked",
            "review_failed": true,
            "cwd": "/private",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);
    let member = full_projection(&fixture.state, fixture.admin, requested.clone())
        .expect("a Group member reads the Approval projection");
    assert_eq!(member.data["conversation"], json!(fixture.group));
    assert_eq!(member.data["waiting_on"], json!(fixture.member));
    assert_eq!(member.data["can_answer"], json!(true));
    assert_eq!(member.data["subagent_title"], json!("Research"));
    assert_eq!(member.data["thread"], json!(fixture.thread));
    assert_eq!(member.data["arguments"]["command"], "printf private");
    assert_eq!(member.data["ambiguous"], json!(true));
    assert_eq!(member.data["review_reason"], json!("the rule asked"));
    assert_eq!(member.data["review_failed"], json!(true));
    assert!(member.data.get("chat").is_none());

    let mut read_only = full_view(&fixture.state, fixture.admin, &requested);
    read_only.posting_groups.clear();
    let read_only = viewer_event(fixture.admin, &requested, &read_only)
        .expect("a Read-only Group reader still sees the Approval");
    assert_eq!(read_only.data["can_answer"], json!(false));

    let changelog = viewer_event(
        fixture.member,
        &requested,
        &full_view(&fixture.state, fixture.member, &requested),
    )
    .expect("the Acting User reads the complete Approval");
    assert_eq!(
        changelog.data["arguments"]["command"],
        json!("printf private")
    );
    assert!(changelog.data.get("conversation").is_none());
}

#[test]
fn live_group_review_approval_carries_mid_run_external_review_context() {
    let mut fixture = fixture();
    let run = fixture
        .state
        .runs
        .get_mut(&fixture.group_run)
        .expect("group run");
    run.origin = neha::record::RunOrigin::User;
    run.external_taint = None;
    run.actions.push(crate::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "web_fetch".to_owned(),
        arguments: json!({"url": "https://example.com"}),
        server: None,
        computer: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: "page body".to_owned(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        refused_reason: None,
        refused_computer: None,
    });
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "echo hi"},
            "summary": "shell: echo hi",
            "reason": "review",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);

    let view = Visibility::for_events(
        &AudienceContext::Live {
            state: &fixture.state,
            routing: None,
        },
        fixture.admin,
        std::slice::from_ref(&requested),
    );
    let projected = viewer_event(fixture.admin, &requested, &view)
        .expect("Group member receives Review Approval with review_context");
    assert_eq!(projected.data["review_context"], json!("external_content"));
}

#[test]
fn live_group_rule_approval_without_a_rule_carries_automation_context() {
    let mut fixture = fixture();
    let run = fixture
        .state
        .runs
        .get_mut(&fixture.group_run)
        .expect("group run");
    run.origin = neha::record::RunOrigin::Automation;
    run.external_taint = Some(true);
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "echo hi"},
            "summary": "shell: echo hi",
            "reason": "rule",
            "rule": null,
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);
    let view = Visibility::for_events(
        &AudienceContext::Live {
            state: &fixture.state,
            routing: None,
        },
        fixture.admin,
        std::slice::from_ref(&requested),
    );
    let projected = viewer_event(fixture.admin, &requested, &view)
        .expect("Group member receives Rule Approval with review_context");
    assert_eq!(
        projected.data["review_context"],
        json!("automation_external")
    );

    // A real user rule never claims an automation source.
    let mut ruled = requested.clone();
    ruled.data["rule"] = json!(Id::new());
    let view = Visibility::for_events(
        &AudienceContext::Live {
            state: &fixture.state,
            routing: None,
        },
        fixture.admin,
        std::slice::from_ref(&ruled),
    );
    let projected = viewer_event(fixture.admin, &ruled, &view).expect("the ruled Approval");
    assert!(projected.data.get("review_context").is_none());
}

#[test]
fn a_live_and_catch_up_approval_close_when_the_bot_leaves_the_group() {
    let fixture = fixture();
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "printf private"},
            "summary": "shell: printf private",
            "reason": "rule",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);
    let live = |state: &State| {
        Visibility::for_events(
            &AudienceContext::Live {
                state,
                routing: None,
            },
            fixture.admin,
            std::slice::from_ref(&requested),
        )
    };
    let catch_up = |state: &State| {
        Visibility::for_events(
            &AudienceContext::CatchUp {
                state,
                authority: None,
            },
            fixture.admin,
            std::slice::from_ref(&requested),
        )
    };

    // A Post member sees the answer while the Bot holds the Group grant.
    let shown = viewer_event(fixture.admin, &requested, &live(&fixture.state))
        .expect("a Group member reads the Approval");
    assert_eq!(shown.data["can_answer"], json!(true));
    let shown = viewer_event(fixture.admin, &requested, &catch_up(&fixture.state))
        .expect("catch-up reads the same Approval");
    assert_eq!(shown.data["can_answer"], json!(true));

    // Removing the Bot's grant closes the answer in both projections, exactly
    // as State::approval_refusal does for the command path.
    let mut revoked = fixture.state.clone();
    revoked
        .groups
        .get_mut(&fixture.group)
        .unwrap()
        .members
        .retain(|member| !matches!(member.member, neha::record::GroupMemberRef::Bot { .. }));
    for view in [live(&revoked), catch_up(&revoked)] {
        let shown = viewer_event(fixture.admin, &requested, &view)
            .expect("a Group reader still reads the bounded Approval");
        assert_eq!(shown.data["can_answer"], json!(false));
    }
}

#[test]
fn an_expired_group_approval_reaches_members_as_terminal_and_redacted() {
    let fixture = fixture();
    let expired = event(
        EventKind::ApprovalExpired,
        Author::Bot(fixture.bot),
        json!({"approval": fixture.approval, "run": fixture.group_run}),
    );
    let shown = full_projection(&fixture.state, fixture.admin, expired)
        .expect("a Group member reads the expiry");
    assert_eq!(shown.data["conversation"], json!(fixture.group));
    assert_eq!(shown.data["expired"], json!(true));
    assert_eq!(shown.data["can_answer"], json!(false));
    assert!(shown.data.get("arguments").is_none());
}

#[test]
fn a_group_audience_projection_keeps_the_draft_and_its_final_values() {
    let fixture = fixture();
    let draft = json!({
        "source": "email",
        "kind": "email",
        "values": {"to": "ada@example.com", "subject": "Hi", "body": "Hello"},
        "binding": {"flags": {"to": "--to", "subject": "--subject", "body": "--body"}}
    });
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "action": Id::new(),
            "tool": "run_skill_script",
            "arguments": {},
            "summary": "run_skill_script: email mail-send.sh",
            "reason": "rule",
            "cautions": [],
            "acting": fixture.member,
            "outgoing_draft": draft,
        }),
    );
    requested.version = 2;
    requested.acting = Some(fixture.member);
    let shown = full_projection(&fixture.state, fixture.admin, requested)
        .expect("a Group member reads the bounded Approval");
    assert_eq!(shown.data["outgoing_draft"], draft);

    let mut decided = event(
        EventKind::ApprovalDecided,
        Author::User(fixture.owner),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "allow": true,
            "user": fixture.owner,
            "outgoing_draft": {"to": "new@example.com", "subject": "New", "body": "Edited"}
        }),
    );
    decided.version = 2;
    let shown = full_projection(&fixture.state, fixture.admin, decided)
        .expect("a Group member reads the bounded decision");
    assert_eq!(shown.data["outgoing_draft"]["to"], json!("new@example.com"));
}

#[test]
fn a_group_creation_reaches_only_its_author() {
    let fixture = fixture();
    let created = event(
        EventKind::GroupCreated,
        Author::User(fixture.member),
        json!({"group": fixture.group, "owner": fixture.member, "name": "Private"}),
    );
    assert!(full_projection(&fixture.state, fixture.member, created.clone()).is_some());
    for reader in [fixture.owner, fixture.admin] {
        assert!(
            full_projection(&fixture.state, reader, created.clone()).is_none(),
            "only the Group's author reads its creation"
        );
    }
    assert!(candidates(
        fixture.admin,
        &candidate_accounts(&created, &AudienceContext::FullState(&fixture.state))
    ));
}

#[test]
fn a_group_reader_follows_a_run_as_an_aggregate_state_change() {
    let fixture = fixture();
    let mut finished = event(
        EventKind::RunFinished,
        Author::Bot(fixture.bot),
        json!({"run": fixture.group_run, "status": "succeeded"}),
    );
    finished.acting = Some(fixture.member);
    let aggregate = full_projection(&fixture.state, fixture.admin, finished.clone())
        .expect("a Group member receives an aggregate state change");
    assert_eq!(aggregate.kind, EventKind::GroupStateChanged);
    assert_eq!(aggregate.data, json!({"group": fixture.group}));
    assert!(
        !aggregate
            .data
            .to_string()
            .contains(&fixture.group_run.to_string())
    );
    let own = full_projection(&fixture.state, fixture.member, finished.clone())
        .expect("the Acting User keeps the real Run event");
    assert_eq!(own.kind, EventKind::RunFinished);
    assert_eq!(own.data["run"], json!(fixture.group_run));
    assert!(full_projection(&fixture.state, fixture.stranger, finished).is_none());
}

#[test]
fn a_page_event_follows_page_access_not_the_chat() {
    let fixture = fixture();
    let created = event(
        EventKind::PageCreated,
        Author::Bot(fixture.bot),
        json!({
            "page": fixture.page,
            "owner": fixture.owner,
            "bot": fixture.bot,
            "source_chat": fixture.chat,
            "title": "Q3 report",
        }),
    );
    assert!(
        full_projection(&fixture.state, fixture.owner, created.clone()).is_some(),
        "the Page's owner reads it without the source Chat"
    );
    assert!(
        full_projection(&fixture.state, fixture.member, created.clone()).is_some(),
        "a Page shared with a person is readable"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, created).is_none(),
        "the source Chat and the Bot's access grant no Page access"
    );

    let shared = event(
        EventKind::PageAccessChanged,
        Author::User(fixture.owner),
        json!({
            "page": fixture.page,
            "previous": {"kind": "owner_only"},
            "access": {"kind": "space"},
        }),
    );
    assert!(full_projection(&fixture.state, fixture.stranger, shared).is_some());
    let revoked = event(
        EventKind::PageAccessChanged,
        Author::User(fixture.owner),
        json!({
            "page": fixture.page,
            "previous": {"kind": "space"},
            "access": {"kind": "owner_only"},
        }),
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, revoked).is_some(),
        "a revoked reader learns to drop the Page"
    );
    let deleted = event(
        EventKind::PageDeleted,
        Author::User(fixture.owner),
        json!({"page": fixture.page, "access": {"kind": "space"}}),
    );
    assert!(full_projection(&fixture.state, fixture.stranger, deleted).is_some());
    let private_deleted = event(
        EventKind::PageDeleted,
        Author::User(fixture.owner),
        json!({"page": fixture.page, "access": {"kind": "owner_only"}}),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, private_deleted).is_none(),
        "a private Page's deletion stays with its owner"
    );
}

#[test]
fn a_page_access_change_reaches_the_source_board_reader() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    let reader = Id::new();
    let board = Id::new();
    let page = Id::new();
    let board_view: BoardView = serde_json::from_value(json!({
        "board": board,
        "owner": owner,
        "name": "Launch",
        "standalone": true,
        "claimants": [],
        "tags": [],
        "created": Timestamp::UNIX_EPOCH,
        "members": [{"member": {"kind": "user", "id": reader}, "role": "post"}],
    }))
    .unwrap();
    state.boards.insert(board, board_view);
    state.cold_mut().insert_page_acl(
        page,
        PageAcl {
            owner,
            access: PageAccess::Board,
            source_chat: board,
            bot: Id::new(),
            read_only: false,
        },
    );
    let context = AudienceContext::FullState(&state);
    let left = event(
        EventKind::PageAccessChanged,
        Author::User(owner),
        json!({
            "page": page,
            "previous": {"kind": "board"},
            "access": {"kind": "owner_only"},
        }),
    );
    let view = Visibility::for_events(&context, reader, std::slice::from_ref(&left));
    assert!(
        visible_to(reader, &left, &view),
        "the Board reader learns the Page left the Board"
    );
    let stranger = Id::new();
    let view = Visibility::for_events(&context, stranger, std::slice::from_ref(&left));
    assert!(
        !visible_to(stranger, &left, &view),
        "a private Page's departure stays with its audience"
    );
    let shared = event(
        EventKind::PageAccessChanged,
        Author::User(owner),
        json!({
            "page": page,
            "previous": {"kind": "owner_only"},
            "access": {"kind": "board"},
        }),
    );
    let view = Visibility::for_events(&context, reader, std::slice::from_ref(&shared));
    assert!(
        visible_to(reader, &shared, &view),
        "the Board reader learns the Page joined the Board"
    );
}

#[test]
fn a_public_link_event_reaches_only_the_page_owner() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    let reader = Id::new();
    let page = Id::new();
    state.cold_mut().insert_page_acl(
        page,
        PageAcl {
            owner,
            access: PageAccess::Space,
            source_chat: Id::new(),
            bot: Id::new(),
            read_only: false,
        },
    );
    let context = AudienceContext::FullState(&state);
    let digest = "ab".repeat(32);
    for kind in [
        EventKind::PagePublicLinkEnabled,
        EventKind::PagePublicLinkRevoked,
    ] {
        let link = event(
            kind,
            Author::User(owner),
            json!({"page": page, "token_hash": digest}),
        );
        let owner_view = Visibility::for_events(&context, owner, std::slice::from_ref(&link));
        assert!(
            visible_to(owner, &link, &owner_view),
            "the owner learns about its own link"
        );
        let reader_view = Visibility::for_events(&context, reader, std::slice::from_ref(&link));
        assert!(
            !visible_to(reader, &link, &reader_view),
            "a reader of the Space-wide Page never sees its link"
        );
        assert!(
            !changes_audience(kind),
            "a public link changes no event reader"
        );
    }
}

#[test]
fn a_revoked_reader_reads_no_chat_or_run_access() {
    let account = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut message = event(
        EventKind::MessageAdded,
        Author::Bot(bot),
        json!({"message": Id::new(), "chat": chat, "text": "hi"}),
    );
    message.acting = Some(account);
    let allowed = Visibility {
        usable_bots: HashSet::from([bot]),
        readable_chats: HashSet::from([chat]),
        readable_chats_known: true,
        ..Visibility::default()
    };
    assert!(visible_to(account, &message, &allowed));
    let revoked = empty_view();
    assert!(
        !visible_to(account, &message, &revoked),
        "a revoked Chat's messages leave the reader's stream"
    );

    let run = Id::new();
    let mut reply = event(
        EventKind::RunReply,
        Author::Bot(bot),
        json!({"run": run, "content": "the owner's private file says hi", "calls": []}),
    );
    reply.acting = Some(account);
    let mut run_readable = allowed.clone();
    run_readable.readable_runs.insert(run);
    assert!(visible_to(account, &reply, &run_readable));
    run_readable.readable_runs.clear();
    assert!(!visible_to(account, &reply, &run_readable));
}

#[test]
fn a_revoked_bot_hides_its_memory_from_its_users() {
    let fixture = fixture();
    let mut memory = event(
        EventKind::MemoryAdded,
        Author::Bot(fixture.bot),
        json!({"bot": fixture.bot, "memory": Id::new(), "text": "remember"}),
    );
    memory.acting = Some(fixture.member);
    assert!(
        full_projection(&fixture.state, fixture.member, memory.clone()).is_some(),
        "a User of the Bot reads its memory"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, memory).is_none(),
        "a User who never had the Bot reads nothing"
    );

    let mut revoked = fixture.state.clone();
    revoked.bots.get_mut(&fixture.bot).unwrap().access = neha::record::BotAccess::OwnerOnly;
    let mut event = event(
        EventKind::MemoryAnswered,
        Author::Bot(fixture.bot),
        json!({"bot": fixture.bot, "run": fixture.group_run, "call": "call"}),
    );
    event.acting = Some(fixture.member);
    assert!(
        full_projection(&revoked, fixture.member, event).is_none(),
        "a revoked User no longer receives the Bot's memory"
    );
}

#[test]
fn a_bot_picture_update_reaches_users_with_only_the_picture() {
    let fixture = fixture();
    let update = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({
            "bot": fixture.bot,
            "picture": {"engine": "gummy", "material": "sea_salt"},
            "manage_bots": true,
            "instructions": "private",
        }),
    );
    let shared = full_projection(&fixture.state, fixture.member, update.clone())
        .expect("a shared User learns the picture changed");
    assert_eq!(
        shared.data,
        json!({
            "bot": fixture.bot,
            "picture": {"engine": "gummy", "material": "sea_salt"},
        })
    );
    let owner = full_projection(&fixture.state, fixture.owner, update.clone())
        .expect("the owner keeps the full update");
    assert_eq!(owner.data["manage_bots"], json!(true));
    assert_eq!(owner.data["instructions"], json!("private"));
}

#[test]
fn a_bot_description_update_reaches_users_without_private_fields() {
    let fixture = fixture();
    let described = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({
            "bot": fixture.bot,
            "description": "Owns the parser.",
            "instructions": "private",
            "manage_bots": true,
            "full_access": true,
            "grants": ["/data/secret"],
        }),
    );
    let context = AudienceContext::FullState(&fixture.state);
    assert!(
        candidates(fixture.member, &candidate_accounts(&described, &context)),
        "a User of the Bot is a delivery candidate"
    );
    let shared = full_projection(&fixture.state, fixture.member, described.clone())
        .expect("a User of the Bot learns the description changed");
    assert_eq!(
        shared.data,
        json!({"bot": fixture.bot, "description": "Owns the parser."})
    );

    // The owner still receives the private settings that share the record.
    let owner = full_projection(&fixture.state, fixture.owner, described.clone())
        .expect("the owner keeps the full update");
    assert_eq!(owner.data["instructions"], json!("private"));
    assert_eq!(owner.data["manage_bots"], json!(true));
    assert_eq!(owner.data["full_access"], json!(true));
    assert_eq!(owner.data["grants"], json!(["/data/secret"]));

    // A clear-only update reaches the User the same way.
    let cleared = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({
            "bot": fixture.bot,
            "clear_description": true,
            "read_grants": ["/data/secret"],
        }),
    );
    let shared = full_projection(&fixture.state, fixture.member, cleared.clone())
        .expect("a User of the Bot learns the description was cleared");
    assert_eq!(
        shared.data,
        json!({"bot": fixture.bot, "clear_description": true})
    );

    // An update that changes no shared field stays with the owner, and a User
    // who may not use the Bot reads no update at all.
    let private = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({"bot": fixture.bot, "instructions": "private"}),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, private.clone()).is_none(),
        "a User of the Bot reads no owner-only update"
    );
    assert!(
        full_projection(&fixture.state, fixture.owner, private).is_some(),
        "the owner keeps the owner-only update"
    );
    let not_cleared = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({"bot": fixture.bot, "clear_description": false}),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, not_cleared).is_none(),
        "an explicit false is not a clear and leaves no shared field"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, described).is_none(),
        "a User who may not use the Bot reads no update"
    );
}

#[test]
fn only_board_readers_and_revoked_principals_receive_board_access_changes() {
    let mut fixture = fixture();
    let board = fixture.state.boards.get_mut(&fixture.board).unwrap();
    board.standalone = true;
    board.owner = fixture.stranger;
    board.members.push(
        serde_json::from_value(json!({
            "member": {"kind": "user", "id": fixture.member}, "role": "post",
        }))
        .unwrap(),
    );
    let context = AudienceContext::FullState(&fixture.state);
    for kind in [
        EventKind::BoardCreated,
        EventKind::BoardUpdated,
        EventKind::BoardArchived,
        EventKind::BoardCanvasSaved,
    ] {
        let change = event(
            kind,
            Author::User(fixture.stranger),
            json!({"board": fixture.board}),
        );
        let audience = candidate_accounts(&change, &context);
        assert!(candidates(fixture.member, &audience));
        assert!(!candidates(fixture.admin, &audience));
        assert!(full_projection(&fixture.state, fixture.member, change.clone()).is_some());
        assert!(full_projection(&fixture.state, fixture.admin, change).is_none());
    }
    let mut revoked = event(
        EventKind::BoardGrantRevoked,
        Author::User(fixture.stranger),
        json!({
            "board": fixture.board, "principal": {"kind": "user", "id": fixture.owner},
        }),
    );
    assert!(candidates(
        fixture.owner,
        &candidate_accounts(&revoked, &context)
    ));
    assert!(full_projection(&fixture.state, fixture.owner, revoked.clone()).is_some());
    assert!(full_projection(&fixture.state, fixture.admin, revoked.clone()).is_none());
    revoked.data["principal"] = json!({"kind": "everyone"});
    assert_eq!(candidate_accounts(&revoked, &context), Audience::Everyone);
    assert!(full_projection(&fixture.state, fixture.admin, revoked).is_some());
}

#[test]
fn board_deletion_uses_its_recorded_readers_before_redacting_the_snapshot() {
    let mut fixture = fixture();
    fixture.state.boards.remove(&fixture.board);
    let context = AudienceContext::FullState(&fixture.state);
    let mut deleted = event(
        EventKind::BoardDeleted,
        Author::User(fixture.stranger),
        json!({
            "board": fixture.board, "owner": fixture.stranger, "groups": [fixture.group],
            "members": [fixture.member, fixture.stranger], "was_public": false,
        }),
    );
    let audience = candidate_accounts(&deleted, &context);
    for account in [fixture.stranger, fixture.member] {
        assert!(candidates(account, &audience));
        let projected = full_projection(&fixture.state, account, deleted.clone()).unwrap();
        assert_eq!(projected.data, json!({"board": fixture.board}));
    }
    for account in [fixture.owner, fixture.admin] {
        assert!(!candidates(account, &audience));
        assert!(full_projection(&fixture.state, account, deleted.clone()).is_none());
    }
    deleted.data["was_public"] = json!(true);
    assert_eq!(candidate_accounts(&deleted, &context), Audience::Everyone);
    for account in [
        fixture.admin,
        fixture.member,
        fixture.stranger,
        fixture.owner,
    ] {
        assert!(full_projection(&fixture.state, account, deleted.clone()).is_some());
    }
}

#[test]
fn an_old_board_deletion_reaches_its_author_and_admins() {
    let fixture = fixture();
    let deleted = event(
        EventKind::BoardDeleted,
        Author::User(fixture.admin),
        json!({
            "board": fixture.board,
            "owner": fixture.admin,
            "groups": [fixture.group],
        }),
    );
    assert!(full_projection(&fixture.state, fixture.admin, deleted.clone()).is_some());
    assert!(full_projection(&fixture.state, fixture.member, deleted.clone()).is_some());
    assert!(full_projection(&fixture.state, fixture.stranger, deleted).is_none());

    let legacy = event(
        EventKind::BoardDeleted,
        Author::User(fixture.owner),
        json!({
            "board": fixture.board, "owner": fixture.owner, "groups": [fixture.group],
            "members": [], "was_public": false,
        }),
    );
    for account in [fixture.admin, fixture.member] {
        let projected = full_projection(&fixture.state, account, legacy.clone()).unwrap();
        assert_eq!(projected.data, json!({"board": fixture.board}));
    }
}

#[test]
fn a_chat_message_cannot_expose_a_run_the_reader_cannot_read() {
    let account = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let mut message = event(
        EventKind::MessageAdded,
        Author::Bot(bot),
        json!({"chat": chat, "message": Id::new(), "run": run, "text": "hi"}),
    );
    message.acting = Some(account);
    let view = Visibility {
        readable_chats: HashSet::from([chat]),
        readable_chats_known: true,
        run_conversations: HashMap::from([(run, chat)]),
        ..Visibility::default()
    };
    assert!(
        !visible_to(account, &message, &view),
        "the Chat is readable, but the Run's stream is not"
    );
    assert!(
        viewer_event(account, &message, &view).is_none(),
        "a catch-up page cannot leak the Run through the Chat"
    );
    let mut readable = view.clone();
    readable.readable_runs.insert(run);
    assert!(visible_to(account, &message, &readable));
}

#[test]
fn a_compaction_reaches_every_conversation_reader() {
    let fixture = fixture();
    let mut group_span = event(
        EventKind::ChatCompacted,
        Author::Bot(fixture.bot),
        json!({
            "chat": fixture.group,
            "thread": fixture.thread,
            "bot": fixture.bot,
            "up_to_seq": 2,
            "summary": "summary",
        }),
    );
    group_span.acting = Some(fixture.member);
    for reader in [fixture.member, fixture.admin, fixture.owner] {
        assert!(
            full_projection(&fixture.state, reader, group_span.clone()).is_some(),
            "every Group reader reads the span"
        );
    }
    assert!(
        full_projection(&fixture.state, fixture.stranger, group_span).is_none(),
        "a non-member never reads the Group's span"
    );

    let mut chat_span = event(
        EventKind::ChatCompacted,
        Author::Bot(fixture.bot),
        json!({"chat": fixture.chat, "bot": fixture.bot, "up_to_seq": 2, "summary": "s"}),
    );
    chat_span.acting = Some(fixture.owner);
    assert!(
        full_projection(&fixture.state, fixture.owner, chat_span.clone()).is_some(),
        "the Chat's owner reads its span"
    );
    assert!(
        full_projection(&fixture.state, fixture.member, chat_span).is_none(),
        "a User who cannot read the Chat reads no span"
    );
}

#[test]
fn the_acl_invalidation_kinds_are_the_audience_ones() {
    let changing = [
        EventKind::BotAccessChanged,
        EventKind::GroupCreated,
        EventKind::GroupMemberAdded,
        EventKind::GroupMemberRemoved,
        EventKind::GroupGrantSet,
        EventKind::GroupGrantRevoked,
        EventKind::GroupDeleted,
        EventKind::BoardCreated,
        EventKind::BoardGrantSet,
        EventKind::BoardGrantRevoked,
        EventKind::BoardArchived,
        EventKind::BoardCanvasSaved,
        EventKind::BoardDeleted,
        EventKind::BotDeleted,
        EventKind::PageAccessChanged,
        EventKind::PageDeleted,
        EventKind::PageTransferred,
        EventKind::PageArchived,
        EventKind::UserRemoved,
    ];
    assert_eq!(changing.len(), 19);
    for kind in EventKind::ALL {
        assert_eq!(changes_audience(*kind), changing.contains(kind), "{kind:?}");
    }
}

#[test]
fn an_approval_page_resolves_requested_approvals_from_the_cold_snapshot() {
    let fixture = fixture();
    let mut state = fixture.state.clone();
    let base_approval = state
        .cold()
        .approval_value(&fixture.approval)
        .expect("the fixture approval")
        .clone();
    let mut named = Vec::new();
    for _ in 0..300 {
        let mut approval = base_approval.clone();
        approval.approval = Id::new();
        if named.len() < 3 {
            named.push(approval.approval);
        }
        state.cold_mut().push_approval(approval);
    }
    let events = named
        .iter()
        .map(|approval| {
            event(
                EventKind::ApprovalDecided,
                Author::User(fixture.member),
                json!({"approval": approval, "run": fixture.group_run, "allow": true}),
            )
        })
        .collect::<Vec<_>>();

    let view = Visibility::for_events(&AudienceContext::FullState(&state), fixture.admin, &events);
    for approval in &named {
        assert_eq!(
            view.approval_conversations.get(approval),
            Some(&fixture.group)
        );
        assert_eq!(view.approval_runs.get(approval), Some(&fixture.group_run));
    }
}

#[test]
fn a_missing_resource_widens_the_candidate_but_never_the_viewer() {
    let fixture = fixture();
    let missing = event(
        EventKind::MessageAdded,
        Author::User(fixture.admin),
        json!({"chat": Id::new(), "message": Id::new(), "text": "unknown"}),
    );
    let context = AudienceContext::FullState(&fixture.state);
    assert_eq!(
        candidate_accounts(&missing, &context),
        Audience::Everyone,
        "a missing Conversation keeps the queue candidate conservative"
    );
    assert!(
        full_projection(&fixture.state, fixture.member, missing).is_none(),
        "the projection still decides exactly"
    );
}

#[test]
fn page_change_candidates_include_both_sides_of_the_audience() {
    let fixture = fixture();
    let context = AudienceContext::FullState(&fixture.state);
    let changed = event(
        EventKind::PageAccessChanged,
        Author::User(fixture.owner),
        json!({
            "page": fixture.page,
            "previous": {"kind": "people", "users": [fixture.stranger]},
            "access": {"kind": "people", "users": [fixture.member]},
        }),
    );
    let Audience::Accounts(accounts) = candidate_accounts(&changed, &context) else {
        panic!("a People audience is bounded");
    };
    for account in [fixture.owner, fixture.stranger, fixture.member] {
        assert!(accounts.contains(&account), "{account}");
    }
    let public_grant = event(
        EventKind::GroupGrantRevoked,
        Author::User(fixture.member),
        json!({"group": fixture.group, "principal": {"kind": "everyone"}}),
    );
    assert_eq!(
        candidate_accounts(&public_grant, &context),
        Audience::Everyone
    );
    let public_deletion = event(
        EventKind::GroupDeleted,
        Author::User(fixture.member),
        json!({"group": fixture.public_group, "members": [], "was_public": true}),
    );
    assert_eq!(
        candidate_accounts(&public_deletion, &context),
        Audience::Everyone
    );
    let personal_mcp = event(
        EventKind::McpServerAdded,
        Author::User(fixture.admin),
        json!({"scope": "user", "user": fixture.admin}),
    );
    let Audience::Accounts(accounts) = candidate_accounts(&personal_mcp, &context) else {
        panic!("a personal MCP server is bounded");
    };
    assert!(accounts.contains(&fixture.admin));
    assert!(!accounts.contains(&fixture.member));

    let shared_declaration = event(
        EventKind::McpServerAuthRequired,
        Author::User(fixture.admin),
        json!({"server": Id::new(), "auth_required": true, "scope": "space"}),
    );
    assert_eq!(
        candidate_accounts(&shared_declaration, &context),
        Audience::Everyone,
        "a Space server's declaration reaches the same members as its addition"
    );
}

#[test]
fn a_personal_oauth_client_event_reaches_only_its_member() {
    let fixture = fixture();
    let alice = fixture.member;
    let context = AudienceContext::FullState(&fixture.state);
    for kind in [
        EventKind::McpOAuthClientSet,
        EventKind::McpOAuthClientCleared,
    ] {
        let mut data = json!({
            "server": Id::new(),
            "by": alice,
            "scope": "user",
            "user": alice,
        });
        if kind == EventKind::McpOAuthClientSet {
            data["client_id"] = json!("alice-client");
            data["has_secret"] = json!(false);
            data["auth_method"] = json!("none");
        }
        let change = event(kind, Author::User(alice), data);
        let audience = candidate_accounts(&change, &context);
        assert!(candidates(alice, &audience));
        assert!(
            !candidates(fixture.admin, &audience),
            "the Admin learns nothing about a member's personal OAuth client"
        );
        assert!(!candidates(fixture.owner, &audience));
        assert!(!candidates(fixture.stranger, &audience));
        for account in [alice, fixture.admin, fixture.owner, fixture.stranger] {
            let view = full_view(&fixture.state, account, &change);
            assert_eq!(
                visible_to(account, &change, &view),
                account == alice,
                "{kind:?} must be visible only to its member"
            );
        }
    }
}

#[test]
fn clearing_a_retired_space_credential_reaches_only_admins() {
    let fixture = fixture();
    let context = AudienceContext::FullState(&fixture.state);
    let cleared = event(
        EventKind::McpServerUpdated,
        Author::User(fixture.admin),
        json!({
            "server": Id::new(),
            "url": null,
            "credential": false,
            "by": fixture.admin,
            "scope": "space",
        }),
    );
    let Audience::Accounts(candidates) = candidate_accounts(&cleared, &context) else {
        panic!("clearing a retired credential has a bounded Admin audience");
    };
    assert!(candidates.contains(&fixture.admin));
    assert!(candidates.contains(&fixture.owner));
    assert!(!candidates.contains(&fixture.member));
    assert!(!candidates.contains(&fixture.stranger));
    for account in [
        fixture.admin,
        fixture.owner,
        fixture.member,
        fixture.stranger,
    ] {
        let view = full_view(&fixture.state, account, &cleared);
        assert_eq!(
            visible_to(account, &cleared, &view),
            account == fixture.admin || account == fixture.owner,
            "only an Admin sees the retired credential clear"
        );
    }

    // A Space event that changes configuration, or replaces a credential, is
    // still every member's.
    for data in [
        json!({
            "server": Id::new(),
            "url": "https://mcp.example.com/changed",
            "credential": false,
            "by": fixture.admin,
            "scope": "space",
        }),
        json!({
            "server": Id::new(),
            "url": null,
            "credential": true,
            "by": fixture.admin,
            "scope": "space",
        }),
    ] {
        let shared = event(
            EventKind::McpServerUpdated,
            Author::User(fixture.admin),
            data,
        );
        assert_eq!(
            candidate_accounts(&shared, &context),
            Audience::Everyone,
            "a Space configuration or credential change stays every member's"
        );
        let member_view = full_view(&fixture.state, fixture.member, &shared);
        assert!(
            visible_to(fixture.member, &shared, &member_view),
            "a Space configuration or credential change reaches every member"
        );
    }
}

#[test]
fn bot_mcp_credential_events_follow_the_bots_sharing() {
    let fixture = fixture();
    let mut state = fixture.state.clone();
    let owner_only = Id::new();
    let everyone_bot = Id::new();
    for (id, access) in [
        (owner_only, json!({"kind": "owner_only"})),
        (everyone_bot, json!({"kind": "everyone"})),
    ] {
        let bot_view: BotView = serde_json::from_value(json!({
            "id": id,
            "owner": fixture.owner,
            "access": access,
            "name": "Other",
            "computer": Id::new(),
            "chat": Id::new(),
            "response_mode": "all",
        }))
        .unwrap();
        state.bots.insert(id, bot_view);
    }
    let context = AudienceContext::FullState(&state);
    // The fixture's Bot is shared with `member` only; `admin` and `stranger`
    // are not its readers.
    let cases = [
        (
            fixture.bot,
            "named",
            HashSet::from([fixture.owner, fixture.member]),
            vec![fixture.owner, fixture.member],
        ),
        (
            owner_only,
            "owner-only",
            HashSet::from([fixture.owner]),
            vec![fixture.owner],
        ),
    ];
    for (bot, label, expected_candidates, expected_visible) in cases {
        for credential in [false, true] {
            let updated = event(
                EventKind::McpServerUpdated,
                Author::User(fixture.owner),
                json!({
                    "server": Id::new(),
                    "url": null,
                    "credential": credential,
                    "by": fixture.owner,
                    "scope": "space",
                    "bot": bot,
                }),
            );
            assert_eq!(
                candidate_accounts(&updated, &context),
                Audience::Accounts(expected_candidates.clone()),
                "{label}: a Bot credential event only reaches its Bot's audience"
            );
            for account in [
                fixture.owner,
                fixture.admin,
                fixture.member,
                fixture.stranger,
            ] {
                let view = full_view(&state, account, &updated);
                assert_eq!(
                    visible_to(account, &updated, &view),
                    expected_visible.contains(&account),
                    "{label}: visibility for {account}"
                );
            }
        }
    }

    // An Everyone Bot's credential change reaches every member like any other
    // Space server event.
    for credential in [false, true] {
        let updated = event(
            EventKind::McpServerUpdated,
            Author::User(fixture.owner),
            json!({
                "server": Id::new(),
                "url": null,
                "credential": credential,
                "by": fixture.owner,
                "scope": "space",
                "bot": everyone_bot,
            }),
        );
        assert_eq!(
            candidate_accounts(&updated, &context),
            Audience::Everyone,
            "an Everyone Bot's credential event reaches every member"
        );
        for account in [
            fixture.owner,
            fixture.admin,
            fixture.member,
            fixture.stranger,
        ] {
            let view = full_view(&state, account, &updated);
            assert!(
                visible_to(account, &updated, &view),
                "an Everyone Bot's credential event reaches {account}"
            );
        }
    }

    // The retired Space-shared credential clear has no Bot field and stays
    // Admin-only.
    let legacy = event(
        EventKind::McpServerUpdated,
        Author::User(fixture.admin),
        json!({
            "server": Id::new(),
            "url": null,
            "credential": false,
            "by": fixture.admin,
            "scope": "space",
        }),
    );
    assert_eq!(
        candidate_accounts(&legacy, &context),
        Audience::Accounts(administrators(&state)),
        "the legacy Space credential clear only queues for Admins"
    );
    for account in [fixture.member, fixture.stranger] {
        let view = full_view(&state, account, &legacy);
        assert!(
            !visible_to(account, &legacy, &view),
            "the legacy Space credential clear stays Admin-only for {account}"
        );
    }
    for account in [fixture.admin, fixture.owner] {
        let view = full_view(&state, account, &legacy);
        assert!(
            visible_to(account, &legacy, &view),
            "an Admin sees the legacy Space credential clear: {account}"
        );
    }
}

#[test]
fn a_paused_entry_reaches_its_owner() {
    let viewer = Id::new();
    let view = empty_view();
    let saved = Event {
        acting: Some(viewer),
        ..event(
            EventKind::VaultSaved,
            Author::User(viewer),
            json!({
                "entry": Id::new(),
                "owner": viewer,
                "kind": "secret",
                "name": "paused",
                "label": "Paused",
                "hint": "Kept for later",
                "bots": {"chosen": []},
                "sealed": Id::new(),
                "template": "secret",
                "values": {},
            }),
        )
    };
    let delivered = viewer_event(viewer, &saved, &view).expect("the owner keeps the paused entry");
    assert_eq!(delivered.data["bots"]["chosen"], json!([]));

    // Revoking the last Bot is the same state through an update.
    let updated = Event {
        acting: Some(viewer),
        ..event(
            EventKind::VaultUpdated,
            Author::User(viewer),
            json!({
                "entry": Id::new(),
                "owner": viewer,
                "label": "Paused",
                "hint": "Kept for later",
                "bots": {"chosen": []},
                "value_replaced": false,
            }),
        )
    };
    assert!(viewer_event(viewer, &updated, &view).is_some());
}

#[test]
fn a_group_management_card_is_answerable_only_by_its_actor_or_the_bot_owner() {
    let fixture = fixture();
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "space_create_bot",
            "arguments": {"name": "Shared"},
            "summary": "space_create_bot: Shared",
            "reason": "space_management",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);
    let can_answer = |viewer: Id| {
        full_projection(&fixture.state, viewer, requested.clone())
            .expect("the Group reader sees the management card")
            .data["can_answer"]
            .clone()
    };
    // A Post writer who neither acts for the Run nor owns the Bot is refused,
    // even though the card travels through the Group.
    assert_eq!(can_answer(fixture.admin), json!(false));
    // The acting User reads the complete card (the hint is only for others),
    // and the Bot's owner answers it.
    assert!(
        can_answer(fixture.member).is_null(),
        "the actor reads the complete card without the can_answer hint"
    );
    assert!(
        can_answer(fixture.owner).is_null(),
        "the Bot owner reads the complete card as a direct responder"
    );
}

#[test]
fn bot_deleted_preserves_readable_standalone_boards_and_strips_unreadable_ones() {
    let mut state = State::default();
    let owner = Id::new();
    let reader = Id::new();
    let bot = Id::new();
    let readable_board = Id::new();
    let private_board = Id::new();
    for (board, members) in [
        (
            readable_board,
            json!([{"member": {"kind": "user", "id": reader}, "role": "read"}]),
        ),
        (private_board, json!([])),
    ] {
        let board_view: BoardView = serde_json::from_value(json!({
            "board": board,
            "owner": owner,
            "name": "Board",
            "standalone": true,
            "claimants": [],
            "tags": [],
            "created": Timestamp::UNIX_EPOCH,
            "members": members,
        }))
        .unwrap();
        state.boards.insert(board, board_view);
    }
    let deleted = event(
        EventKind::BotDeleted,
        Author::User(owner),
        json!({
            "bot": bot,
            "deleted_by": owner,
            "groups": [readable_board, private_board],
        }),
    );
    let projected =
        full_projection(&state, reader, deleted).expect("a Space member receives BotDeleted");
    assert_eq!(
        projected.data["groups"],
        json!([readable_board]),
        "readable standalone Board stays in BotDeleted.groups while unreadable Board is stripped"
    );
}

#[test]
fn a_local_approval_is_owner_only_and_hides_its_directory() {
    let mut fixture = fixture();
    let local = Id::new();
    fixture.state.computers.insert(
        local,
        crate::entities::recorded_computer(
            local,
            fixture.owner,
            "local".to_owned(),
            "/home/ada/Neha".to_owned(),
            "Laptop".to_owned(),
            neha::record::ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view"),
    );
    // The machine's owner must be able to post in the Group to answer.
    for member in &mut fixture
        .state
        .groups
        .get_mut(&fixture.group)
        .expect("the Group")
        .members
    {
        if matches!(
            member.member,
            neha::record::GroupMemberRef::User { id } if id == fixture.owner
        ) {
            member.role = neha::record::GroupRole::Post;
        }
    }
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": local,
            "chat": fixture.group,
            "acting": fixture.member,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "write_file",
            "arguments": {"path": "notes.txt", "content": "x"},
            "summary": "write_file: /home/ada/private/notes.txt (in /home/ada/private)",
            "reason": "rule",
            "cautions": [],
            "cwd": "/home/ada/private",
            "lasting_scope": {"files": {"path": "/home/ada/private"}},
            "lasting_scope_display": {"files": {"path": "/home/ada/private"}},
            "grant_folder": "/home/ada/private",
            "read_grant_folder": "/home/ada/private",
            "path_style": "posix",
        }),
    );
    requested.acting = Some(fixture.member);
    let hidden_summary = "write_file: notes.txt";
    let stored_summary = "write_file: /home/ada/private/notes.txt (in /home/ada/private)";

    // The Acting User is not the machine's owner, so they read the bounded
    // audience card without the directory, in the directory or in the summary
    // derived from it, and cannot answer.
    let actor = full_projection(&fixture.state, fixture.member, requested.clone())
        .expect("the Acting User reads the card");
    assert_eq!(actor.data["cwd"], Value::Null);
    assert_eq!(actor.data["summary"], json!(hidden_summary));
    assert_eq!(actor.data["lasting_scope"], Value::Null);
    assert_eq!(actor.data["lasting_scope_display"], Value::Null);
    assert_eq!(actor.data["grant_folder"], Value::Null);
    assert_eq!(actor.data["read_grant_folder"], Value::Null);
    assert!(!actor.data.to_string().contains("/home/ada/private"));
    assert_eq!(actor.data["conversation"], json!(fixture.group));
    assert_eq!(actor.data["waiting_on"], json!(fixture.owner));
    assert_eq!(actor.data["can_answer"], json!(false));
    assert_eq!(actor.data["owner_only"], json!(true));
    assert!(actor.data.get("direct").is_none());

    // A Group reader who is not the machine owner cannot answer it.
    let other = full_projection(&fixture.state, fixture.admin, requested.clone())
        .expect("a Group writer still reads the bounded card");
    assert_eq!(other.data["can_answer"], json!(false));
    assert_eq!(other.data["cwd"], Value::Null);
    assert_eq!(other.data["summary"], json!(hidden_summary));
    assert_eq!(other.data["lasting_scope"], Value::Null);
    assert!(!other.data.to_string().contains("/home/ada/private"));

    // The Local Computer's owner is the direct responder: they read the
    // complete answerable card and see the directory.
    let owner = full_projection(&fixture.state, fixture.owner, requested.clone())
        .expect("the machine owner reads the card");
    assert!(owner.data.get("can_answer").is_none());
    assert!(owner.data.get("conversation").is_none());
    assert_eq!(owner.data["cwd"], json!("/home/ada/private"));
    assert_eq!(owner.data["summary"], json!(stored_summary));
    assert_eq!(
        owner.data["lasting_scope"],
        json!({"files": {"path": "/home/ada/private"}})
    );
    // Once the Local Computer is gone, the recorded Computer is unknown: the
    // historical directory fails closed for everyone but the Bot's owner.
    fixture.state.computers.remove(&local);
    let actor = full_projection(&fixture.state, fixture.member, requested.clone())
        .expect("the Acting User still reads the card");
    assert_eq!(
        actor.data["cwd"],
        Value::Null,
        "a deleted Local Computer hides its directory from a non-owner"
    );
    assert_eq!(actor.data["summary"], json!(hidden_summary));
    assert_eq!(actor.data["lasting_scope"], Value::Null);
    assert_eq!(actor.data["grant_folder"], Value::Null);
    assert!(!actor.data.to_string().contains("/home/ada/private"));
    let other = full_projection(&fixture.state, fixture.admin, requested.clone())
        .expect("a Group writer still reads the bounded card");
    assert_eq!(other.data["cwd"], Value::Null);
    assert_eq!(other.data["summary"], json!(hidden_summary));
    assert_eq!(other.data["lasting_scope"], Value::Null);
    assert!(!other.data.to_string().contains("/home/ada/private"));
    let owner = full_projection(&fixture.state, fixture.owner, requested)
        .expect("the Bot owner still reads the card");
    assert_eq!(
        owner.data["cwd"],
        json!("/home/ada/private"),
        "the Bot owner keeps the historical directory"
    );
    assert_eq!(owner.data["summary"], json!(stored_summary));
    assert_eq!(
        owner.data["lasting_scope"],
        json!({"files": {"path": "/home/ada/private"}})
    );

    // A known non-Local Computer keeps its directory visible: only Local
    // ownership (and an unknown Computer) hides a path.
    let hosted = Id::new();
    fixture.state.computers.insert(
        hosted,
        crate::entities::recorded_computer(
            hosted,
            fixture.owner,
            "hosted".to_owned(),
            "workspaces/hosted".to_owned(),
            "Hosted".to_owned(),
            neha::record::ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Hosted Computer view"),
    );
    let mut hosted_request = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": hosted,
            "chat": fixture.group,
            "acting": fixture.member,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "write_file",
            "arguments": {"path": "notes.txt", "content": "x"},
            "summary": stored_summary,
            "reason": "rule",
            "cautions": [],
            "cwd": "/home/ada/private",
            "path_style": "posix",
        }),
    );
    hosted_request.acting = Some(fixture.member);
    let shown = full_projection(&fixture.state, fixture.member, hosted_request)
        .expect("the Acting User reads the Hosted card");
    assert_eq!(shown.data["cwd"], json!("/home/ada/private"));
    assert_eq!(shown.data["summary"], json!(stored_summary));
}

#[test]
fn a_local_approval_projects_its_acting_user_as_read_only_audience() {
    let mut fixture = fixture();
    let local = Id::new();
    fixture.state.computers.insert(
        local,
        crate::entities::recorded_computer(
            local,
            fixture.owner,
            "local".to_owned(),
            "/home/ada/Neha".to_owned(),
            "Laptop".to_owned(),
            neha::record::ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view"),
    );
    for member in &mut fixture
        .state
        .hot_mut()
        .groups
        .get_mut(&fixture.group)
        .expect("the Group")
        .members
    {
        if matches!(
            member.member,
            neha::record::GroupMemberRef::User { id } if id == fixture.owner
        ) {
            member.role = neha::record::GroupRole::Post;
        }
    }
    let mut approval_view = fixture
        .state
        .cold()
        .approval_value(&fixture.approval)
        .cloned()
        .expect("the fixture Approval");
    approval_view.computer = local;
    approval_view.acting = fixture.member;
    fixture.state.cold_mut().push_approval(approval_view);
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": local,
            "chat": fixture.group,
            "acting": fixture.member,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call-1",
            "tool": "write_file",
            "arguments": {"path": "notes.txt", "content": "x"},
            "summary": "write_file: notes.txt",
            "reason": "rule",
            "cautions": [],
        }),
    );
    requested.acting = Some(fixture.member);

    let member_view = Visibility::for_events(
        &AudienceContext::FullState(&fixture.state),
        fixture.member,
        std::slice::from_ref(&requested),
    );
    let Some(ProjectedEvent::Custom(projected)) =
        project_for_viewer(fixture.member, &requested, &member_view)
    else {
        panic!("the acting User who is not the machine owner reads the bounded audience");
    };
    assert_eq!(projected.data["conversation"], json!(fixture.group));
    assert_eq!(projected.data["waiting_on"], json!(fixture.owner));
    assert_eq!(projected.data["can_answer"], json!(false));
    assert_eq!(projected.data["owner_only"], json!(true));
    assert!(projected.data.get("direct").is_none());
    assert!(projected.data.get("run").is_none());

    // The machine owner is the direct responder, so the full event reaches
    // them exactly as `approval_list` returns the full card.
    let owner_view = Visibility::for_events(
        &AudienceContext::FullState(&fixture.state),
        fixture.owner,
        std::slice::from_ref(&requested),
    );
    assert!(matches!(
        project_for_viewer(fixture.owner, &requested, &owner_view),
        Some(ProjectedEvent::Unmodified)
    ));

    // The same bounded projection covers terminal events: an expiry raised by
    // the acting User's Run is not the acting User's answerable card.
    let mut expired = event(
        EventKind::ApprovalExpired,
        Author::Bot(fixture.bot),
        json!({"approval": fixture.approval, "run": fixture.group_run}),
    );
    expired.acting = Some(fixture.member);
    let expired_view = Visibility::for_events(
        &AudienceContext::FullState(&fixture.state),
        fixture.member,
        std::slice::from_ref(&expired),
    );
    let Some(ProjectedEvent::Custom(projected)) =
        project_for_viewer(fixture.member, &expired, &expired_view)
    else {
        panic!("the acting User reads the bounded terminal projection");
    };
    assert_eq!(projected.data["conversation"], json!(fixture.group));
    assert_eq!(projected.data["expired"], json!(true));
    assert_eq!(projected.data["can_answer"], json!(false));
    assert!(projected.data.get("run").is_none());
}

#[test]
fn a_threaded_approval_projects_its_acting_user_when_management_authority_is_lost() {
    let fixture = fixture();
    let mut requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "chat": fixture.group,
            "acting": fixture.member,
            "action": Id::new(),
            "tool": "space_create_bot",
            "arguments": {"name": "Shared"},
            "summary": "space_create_bot: Shared",
            "reason": "space_management",
            "cautions": [],
        }),
    );
    requested.acting = Some(fixture.member);
    let mut state = fixture.state.clone();
    state.hot_mut().users.remove(&fixture.member);

    let member_view = Visibility::for_events(
        &AudienceContext::FullState(&state),
        fixture.member,
        std::slice::from_ref(&requested),
    );
    let Some(ProjectedEvent::Custom(projected)) =
        project_for_viewer(fixture.member, &requested, &member_view)
    else {
        panic!("a former member reads the bounded management audience");
    };
    assert_eq!(projected.data["conversation"], json!(fixture.group));
    assert_eq!(projected.data["waiting_on"], json!(fixture.owner));
    assert_eq!(projected.data["can_answer"], json!(true));
    assert!(projected.data.get("direct").is_none());

    // The Bot's owner is the direct responder while the actor lost authority.
    let owner_view = Visibility::for_events(
        &AudienceContext::FullState(&state),
        fixture.owner,
        std::slice::from_ref(&requested),
    );
    assert!(matches!(
        project_for_viewer(fixture.owner, &requested, &owner_view),
        Some(ProjectedEvent::Unmodified)
    ));
}

#[test]
fn a_local_run_context_hides_its_directory_from_another_user() {
    let mut fixture = fixture();
    let local = Id::new();
    fixture.state.computers.insert(
        local,
        crate::entities::recorded_computer(
            local,
            fixture.owner,
            "local".to_owned(),
            "/home/ada/Neha".to_owned(),
            "Laptop".to_owned(),
            neha::record::ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view"),
    );
    fixture
        .state
        .runs
        .get_mut(&fixture.group_run)
        .expect("the Group Run")
        .computer = Some(local);
    let own_run = Id::new();
    let mut own_view = fixture
        .state
        .runs
        .get(&fixture.group_run)
        .expect("the Group Run")
        .clone();
    own_view.id = own_run;
    own_view.chat = fixture.chat;
    own_view.acting = fixture.owner;
    fixture.state.runs.insert(own_run, own_view);

    // The non-owner acting through the shared Bot reads the event without the
    // host directory.
    let mut shared = event(
        EventKind::RunContext,
        Author::Bot(fixture.bot),
        json!({
            "run": fixture.group_run,
            "working_dir": "/home/ada/private",
            "writable": false,
        }),
    );
    shared.acting = Some(fixture.member);
    let shown = full_projection(&fixture.state, fixture.member, shared)
        .expect("the acting User reads its RunContext");
    assert!(shown.data.get("working_dir").is_none());

    // The machine owner's own Run keeps its recorded directory.
    let mut own = event(
        EventKind::RunContext,
        Author::Bot(fixture.bot),
        json!({
            "run": own_run,
            "working_dir": "/home/ada/private",
            "writable": true,
        }),
    );
    own.acting = Some(fixture.owner);
    let shown = full_projection(&fixture.state, fixture.owner, own)
        .expect("the owner reads its own RunContext");
    assert_eq!(shown.data["working_dir"], json!("/home/ada/private"));
}

#[test]
fn a_local_run_context_stays_private_after_hot_loss_and_a_bot_move() {
    let mut fixture = fixture();
    let local = Id::new();
    let hosted = Id::new();
    for (computer, kind, workspace) in [
        (local, "local", "/home/ada/Neha"),
        (hosted, "hosted", "workspaces/hosted"),
    ] {
        fixture.state.computers.insert(
            computer,
            crate::entities::recorded_computer(
                computer,
                fixture.owner,
                kind.to_owned(),
                workspace.to_owned(),
                "Machine".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .expect("a Computer view"),
        );
    }
    fixture
        .state
        .runs
        .get_mut(&fixture.group_run)
        .expect("the Group Run")
        .computer = Some(local);
    let own_run = Id::new();
    let mut own_view = fixture
        .state
        .runs
        .get(&fixture.group_run)
        .expect("the Group Run")
        .clone();
    own_view.id = own_run;
    own_view.chat = fixture.chat;
    own_view.acting = fixture.owner;
    own_view.computer = Some(local);
    fixture.state.runs.insert(own_run, own_view);

    // Record the Run routing while each Run still names its Local Home
    // Computer, then let the Runs leave Hot State and the Bot move to a
    // Hosted Computer.
    let routing = catch_up_routing(fixture.state.hot(), &fixture.state.cold_snapshot());
    let meta = commit_routing(fixture.state.hot(), &fixture.state.cold_snapshot());
    fixture
        .state
        .bots
        .get_mut(&fixture.bot)
        .expect("the Bot")
        .computer = hosted;
    let mut hot = fixture.state.hot().clone();
    hot.runs.remove(&fixture.group_run);
    hot.runs.remove(&own_run);
    let authority = RoutingAuthority {
        routing,
        hot: HotPresence::default(),
    };
    let contexts = [
        AudienceContext::Live {
            state: &hot,
            routing: Some(&meta),
        },
        AudienceContext::CatchUp {
            state: &hot,
            authority: Some(&authority),
        },
    ];

    let mut shared = event(
        EventKind::RunContext,
        Author::Bot(fixture.bot),
        json!({
            "run": fixture.group_run,
            "working_dir": "/home/ada/private",
            "writable": false,
        }),
    );
    shared.acting = Some(fixture.member);
    let mut own = event(
        EventKind::RunContext,
        Author::Bot(fixture.bot),
        json!({
            "run": own_run,
            "working_dir": "/home/ada/private",
            "writable": true,
        }),
    );
    own.acting = Some(fixture.owner);
    for context in &contexts {
        let view = Visibility::for_events(context, fixture.member, std::slice::from_ref(&shared));
        let shown = viewer_event(fixture.member, &shared, &view)
            .expect("the acting User reads its RunContext after eviction");
        assert!(
            shown.data.get("working_dir").is_none(),
            "the recorded Local Home Computer stays private after the Bot moves"
        );

        let view = Visibility::for_events(context, fixture.owner, std::slice::from_ref(&own));
        let shown = viewer_event(fixture.owner, &own, &view)
            .expect("the owner reads its own RunContext after eviction");
        assert_eq!(
            shown.data["working_dir"],
            json!("/home/ada/private"),
            "the owner keeps the directory of its own Run"
        );
    }
}

#[test]
fn only_untouched_events_are_unmodified_and_cropped_events_are_custom() {
    let fixture = fixture();

    // A Space-wide fact every member sees byte for byte.
    let space = event(
        EventKind::SpaceUpdated,
        Author::User(fixture.owner),
        json!({"welcome_bot": false, "automations_paused": false}),
    );
    let view = full_view(&fixture.state, fixture.member, &space);
    assert_eq!(
        project_for_viewer(fixture.member, &space, &view),
        Some(ProjectedEvent::Unmodified),
        "an untouched event must stay Unmodified so its live frame can be shared"
    );

    // Restricted Run events become the Group aggregate for a reader who
    // cannot read the Run's own stream; the Run's acting User keeps the
    // broadcast event untouched.
    let mut run = event(
        EventKind::RunStarted,
        Author::Bot(fixture.bot),
        json!({"run": fixture.group_run, "chat": fixture.group}),
    );
    run.acting = Some(fixture.member);
    let admin_view = full_view(&fixture.state, fixture.admin, &run);
    let projected = project_for_viewer(fixture.admin, &run, &admin_view)
        .expect("the Group reader receives the aggregate");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event) if event.kind == EventKind::GroupStateChanged
        ),
        "a cropped Run event must be Custom, got {projected:?}"
    );
    let member_view = full_view(&fixture.state, fixture.member, &run);
    assert_eq!(
        project_for_viewer(fixture.member, &run, &member_view),
        Some(ProjectedEvent::Unmodified),
        "the Run's own reader still receives the broadcast event untouched"
    );

    // A shared Bot update is stripped for everyone but the owner.
    let bot_update = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({"bot": fixture.bot, "description": "New", "network": "private"}),
    );
    let member_view = full_view(&fixture.state, fixture.member, &bot_update);
    let projected = project_for_viewer(fixture.member, &bot_update, &member_view)
        .expect("a shared Bot User reads the update");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event) if event.data.get("network").is_none()
        ),
        "a shared Bot update must be cropped as Custom"
    );
    let owner_view = full_view(&fixture.state, fixture.owner, &bot_update);
    assert_eq!(
        project_for_viewer(fixture.owner, &bot_update, &owner_view),
        Some(ProjectedEvent::Unmodified),
        "the Bot's owner receives the full broadcast event"
    );

    // A RunContext's Local Computer path is hidden from a non-owner.
    let mut run_context = event(
        EventKind::RunContext,
        Author::Bot(fixture.bot),
        json!({
            "run": fixture.group_run,
            "working_dir": "/home/ada/private",
            "cwd": "/home/ada/private",
        }),
    );
    run_context.acting = Some(fixture.member);
    let member_view = full_view(&fixture.state, fixture.member, &run_context);
    let projected = project_for_viewer(fixture.member, &run_context, &member_view)
        .expect("the acting User still reads the RunContext");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event)
                if event.data.get("working_dir").is_none()
                    && event.data.get("cwd").is_none()
        ),
        "a RunContext with a hidden host path must be Custom"
    );

    // A Group Approval is rebuilt for a member who is not the Acting User.
    let mut approval_event = event(
        EventKind::ApprovalRequested,
        Author::Bot(fixture.bot),
        json!({
            "approval": fixture.approval,
            "run": fixture.group_run,
            "bot": fixture.bot,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "printf private"},
            "summary": "shell: printf private",
            "reason": "rule",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    approval_event.acting = Some(fixture.member);
    let admin_view = full_view(&fixture.state, fixture.admin, &approval_event);
    let projected = project_for_viewer(fixture.admin, &approval_event, &admin_view)
        .expect("a Group reader receives the bounded Approval");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event) if event.data["can_answer"] == json!(true)
        ),
        "a Group Approval must be Custom"
    );

    // A deleted Board drops the audience it carried for every viewer.
    let board_deleted = event(
        EventKind::BoardDeleted,
        Author::User(fixture.owner),
        json!({
            "board": fixture.board,
            "owner": fixture.owner,
            "groups": [fixture.group.to_string()],
            "members": [fixture.member.to_string()],
            "was_public": true,
        }),
    );
    let owner_view = full_view(&fixture.state, fixture.owner, &board_deleted);
    let projected = project_for_viewer(fixture.owner, &board_deleted, &owner_view)
        .expect("the Board owner reads the deletion");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event)
                if event.data.get("owner").is_none()
                    && event.data.get("groups").is_none()
                    && event.data.get("members").is_none()
                    && event.data.get("was_public").is_none()
        ),
        "a BoardDeleted event must be Custom and drop its audience"
    );

    // A deleted Bot's Group list is filtered per viewer.
    let bot_deleted = event(
        EventKind::BotDeleted,
        Author::User(fixture.owner),
        json!({
            "bot": fixture.bot,
            "groups": [fixture.group.to_string(), Id::new().to_string()],
        }),
    );
    let member_view = full_view(&fixture.state, fixture.member, &bot_deleted);
    let projected = project_for_viewer(fixture.member, &bot_deleted, &member_view)
        .expect("every member reads a Bot deletion");
    assert!(
        matches!(
            projected,
            ProjectedEvent::Custom(ref event)
                if event.data["groups"] == json!([fixture.group.to_string()])
        ),
        "a BotDeleted event must be Custom and filter its Group list"
    );
}

#[test]
fn group_message_added_projects_authoritative_thread_id_across_all_contexts() {
    let mut fixture = fixture();
    let root_id = Id::new();
    let reply_id = Id::new();
    let chat_msg_id = Id::new();
    let wake_run = Id::new();

    // Record a Group root Message, a ProcessEvent wake Run anchored to it, a
    // Bot reply from that wake Run (no `reply_to`), and a 1:1 Chat Message.
    let root_event = Event {
        seq: neha::seq::Seq::from_i64(100).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::now(),
        author: Author::User(fixture.member),
        acting: None,
        command: None,
        data: json!({
            "message": root_id,
            "chat": fixture.group,
            "text": "Start thread",
            "run": null,
            "runs": [],
            "mentions": [],
            "all_bots": false,
        }),
    };
    let wake_event = Event {
        seq: neha::seq::Seq::from_i64(101).unwrap(),
        kind: EventKind::RunQueued,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: Some(fixture.member),
        command: None,
        data: json!({
            "run": wake_run,
            "chat": fixture.group,
            "bot": fixture.bot,
            "command": Id::new(),
            "message": root_id,
            "settles_command": false,
            "allow_silent": true,
            "origin": "process_event",
            "input": format!("[neha-wake] thread={root_id}\nDone"),
        }),
    };
    let reply_event = Event {
        seq: neha::seq::Seq::from_i64(102).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: Some(fixture.member),
        command: None,
        data: json!({
            "message": reply_id,
            "chat": fixture.group,
            "text": "Process finished",
            "run": wake_run,
            "mentions": [],
        }),
    };
    let chat_event = Event {
        seq: neha::seq::Seq::from_i64(103).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::now(),
        author: Author::User(fixture.owner),
        acting: None,
        command: None,
        data: json!({
            "message": chat_msg_id,
            "chat": fixture.chat,
            "text": "Private message",
            "run": null,
            "runs": [],
            "mentions": [],
            "all_bots": false,
        }),
    };
    for ev in [&root_event, &wake_event, &reply_event, &chat_event] {
        fixture.state.apply(ev).expect("apply event");
    }

    let hot = fixture.state.hot();
    let cold = fixture.state.cold_snapshot();
    let meta = commit_routing(hot, &cold);
    let routing = catch_up_routing(hot, &cold);
    let authority = RoutingAuthority {
        routing,
        hot: HotPresence::default(),
    };

    for (ev, expected_thread) in [(&root_event, root_id), (&reply_event, root_id)] {
        let full = Visibility::for_events(
            &AudienceContext::FullState(&fixture.state),
            fixture.member,
            std::slice::from_ref(ev),
        );
        let live = Visibility::for_events(
            &AudienceContext::Live {
                state: hot,
                routing: Some(&meta),
            },
            fixture.member,
            std::slice::from_ref(ev),
        );
        let catch_up = Visibility::for_events(
            &AudienceContext::CatchUp {
                state: hot,
                authority: Some(&authority),
            },
            fixture.member,
            std::slice::from_ref(ev),
        );
        for (label, view) in [("FullState", full), ("Live", live), ("CatchUp", catch_up)] {
            let projected = project_for_viewer(fixture.member, ev, &view)
                .unwrap_or_else(|| panic!("{label}: Group MessageAdded must be visible"));
            assert!(
                matches!(
                    projected,
                    ProjectedEvent::Custom(ref out) if out.data["thread_id"] == json!(expected_thread)
                ),
                "{label}: expected thread_id={expected_thread}, got {projected:?}"
            );
        }
    }

    // A 1:1 Chat MessageAdded has no Thread and stays Unmodified so live fanout
    // keeps sharing its serialized frame.
    let chat_view = full_view(&fixture.state, fixture.owner, &chat_event);
    assert_eq!(
        project_for_viewer(fixture.owner, &chat_event, &chat_view),
        Some(ProjectedEvent::Unmodified),
        "1:1 Chat MessageAdded must stay Unmodified"
    );
}

#[test]
fn group_approval_authority_names_local_management_and_orphan_direct_responders() {
    use neha::record::{ApprovalReason, GroupMemberRef, RunStatus};

    let mut fixture = fixture();
    let run = fixture
        .state
        .hot_mut()
        .runs
        .get_mut(&fixture.group_run)
        .expect("the fixture Run");
    run.status = RunStatus::Waiting;
    run.approval = Some(fixture.approval);
    let view = fixture
        .state
        .cold()
        .approvals_iter()
        .find(|view| view.approval == fixture.approval)
        .cloned()
        .expect("the fixture Approval");

    // Ordinary Group Approval: the Acting User is L1, another Post writer may
    // answer as L2, and a Read member cannot answer.
    let acting = fixture
        .state
        .hot()
        .approval_audience(&view, fixture.member)
        .expect("the acting member reads the card");
    assert_eq!(acting.waiting_on, fixture.member);
    assert!(acting.can_answer && acting.direct && !acting.owner_only);
    let writer = fixture
        .state
        .hot()
        .approval_audience(&view, fixture.admin)
        .expect("a Post writer reads the card");
    assert_eq!(writer.waiting_on, fixture.member);
    assert!(writer.can_answer && !writer.direct);
    let reader = fixture
        .state
        .hot()
        .approval_audience(&view, fixture.owner)
        .expect("a Read member reads the card");
    assert_eq!(reader.waiting_on, fixture.member);
    assert!(!reader.can_answer && !reader.direct);
    assert_eq!(
        fixture.state.hot().approval_direct_recipients(
            fixture.group,
            fixture.bot,
            fixture.member,
            false,
            &[],
        ),
        vec![fixture.member]
    );

    // Orphaned ordinary Approval: the acting User leaves the Group, so every
    // remaining Post writer becomes direct.
    let mut orphan = view.clone();
    orphan.acting = fixture.admin;
    fixture
        .state
        .hot_mut()
        .groups
        .get_mut(&fixture.group)
        .unwrap()
        .members
        .retain(|member| {
            !matches!(
                member.member,
                GroupMemberRef::User { id } if id == fixture.admin
            )
        });
    let orphan_admin = fixture
        .state
        .hot()
        .approval_audience(&orphan, fixture.admin)
        .expect("the former actor still reads the audience card");
    assert!(!orphan_admin.can_answer && !orphan_admin.direct);
    let orphan_writer = fixture
        .state
        .hot()
        .approval_audience(&orphan, fixture.member)
        .expect("the Group owner reads the audience card");
    assert_eq!(orphan_writer.waiting_on, fixture.admin);
    assert!(orphan_writer.can_answer && orphan_writer.direct);
    assert_eq!(
        fixture.state.hot().approval_direct_recipients(
            fixture.group,
            fixture.bot,
            fixture.admin,
            false,
            &[],
        ),
        vec![fixture.member]
    );

    // Space management Approval: the acting User and the Bot's owner are both
    // direct while the actor retains authority; another writer is not.
    let mut management = view.clone();
    management.reason = ApprovalReason::SpaceManagement;
    let mgmt_actor = fixture
        .state
        .hot()
        .approval_audience(&management, fixture.member)
        .unwrap();
    assert_eq!(mgmt_actor.waiting_on, fixture.member);
    assert!(mgmt_actor.can_answer && mgmt_actor.direct);
    let mgmt_owner = fixture
        .state
        .hot()
        .approval_audience(&management, fixture.owner)
        .unwrap();
    assert_eq!(mgmt_owner.waiting_on, fixture.member);
    assert!(mgmt_owner.can_answer && mgmt_owner.direct);
    let mut management_recipients = vec![fixture.member, fixture.owner];
    management_recipients.sort_unstable();
    assert_eq!(
        fixture.state.hot().approval_direct_recipients(
            fixture.group,
            fixture.bot,
            fixture.member,
            true,
            &[],
        ),
        management_recipients
    );
    let mgmt_admin = fixture
        .state
        .hot()
        .approval_audience(&management, fixture.admin)
        .unwrap();
    assert!(!mgmt_admin.can_answer && !mgmt_admin.direct);

    // Once the acting User loses Space membership, the Bot's owner becomes the
    // authoritative waiting owner and the acting User is no longer direct.
    fixture.state.hot_mut().users.remove(&fixture.member);
    let mgmt_owner_after = fixture
        .state
        .hot()
        .approval_audience(&management, fixture.owner)
        .unwrap();
    assert_eq!(mgmt_owner_after.waiting_on, fixture.owner);
    assert!(mgmt_owner_after.can_answer && mgmt_owner_after.direct);
    let mgmt_actor_after = fixture
        .state
        .hot()
        .approval_audience(&management, fixture.member)
        .unwrap();
    assert_eq!(mgmt_actor_after.waiting_on, fixture.owner);
    assert!(!mgmt_actor_after.direct);
    assert_eq!(
        fixture.state.hot().approval_direct_recipients(
            fixture.group,
            fixture.bot,
            fixture.member,
            true,
            &[],
        ),
        vec![fixture.owner]
    );

    // Local Computer Approval: only the machine's owner may answer, and the
    // audience marks it owner-only even for the acting User.
    let local = Id::new();
    fixture.state.hot_mut().computers.insert(
        local,
        crate::entities::recorded_computer(
            local,
            fixture.owner,
            "local".to_owned(),
            "/home/ada/Neha".to_owned(),
            "Laptop".to_owned(),
            neha::record::ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view"),
    );
    for member in &mut fixture
        .state
        .hot_mut()
        .groups
        .get_mut(&fixture.group)
        .expect("the Group")
        .members
    {
        if matches!(
            member.member,
            neha::record::GroupMemberRef::User { id } if id == fixture.owner
        ) {
            member.role = neha::record::GroupRole::Post;
        }
    }
    let mut local_view = view;
    local_view.computer = local;
    let local_owner = fixture
        .state
        .hot()
        .approval_audience(&local_view, fixture.owner)
        .unwrap();
    assert_eq!(local_owner.waiting_on, fixture.owner);
    assert!(local_owner.can_answer && local_owner.direct && local_owner.owner_only);
    let local_actor = fixture
        .state
        .hot()
        .approval_audience(&local_view, fixture.member)
        .unwrap();
    assert_eq!(local_actor.waiting_on, fixture.owner);
    assert!(!local_actor.can_answer && !local_actor.direct && local_actor.owner_only);
    assert_eq!(
        fixture.state.hot().approval_direct_recipients(
            fixture.group,
            fixture.bot,
            fixture.member,
            false,
            &[fixture.owner],
        ),
        vec![fixture.owner]
    );
}

#[test]
fn group_question_authority_escalates_to_writers_when_acting_cannot_answer() {
    use neha::record::GroupMemberRef;

    let mut fixture = fixture();
    let mut question = fixture
        .state
        .questions
        .get(&fixture.question)
        .cloned()
        .expect("the fixture Question");
    let shared = Id::new();
    fixture.state.hot_mut().groups.insert(
        shared,
        serde_json::from_value(json!({
            "id": shared,
            "owner": fixture.member,
            "name": "Shared",
            "members": [
                {"member": {"kind": "user", "id": fixture.member}, "role": "manage"},
                {"member": {"kind": "user", "id": fixture.admin}, "role": "post"},
                {"member": {"kind": "user", "id": fixture.owner}, "role": "read"},
                {"member": {"kind": "bot", "id": fixture.bot}, "role": "post", "added_by": fixture.member},
            ],
        }))
        .unwrap(),
    );
    question.chat = shared;

    let acting = fixture
        .state
        .hot()
        .question_audience(&question, fixture.member);
    assert!(acting.can_answer && acting.direct);
    let writer = fixture
        .state
        .hot()
        .question_audience(&question, fixture.admin);
    assert!(writer.can_answer && !writer.direct);
    let reader = fixture
        .state
        .hot()
        .question_audience(&question, fixture.owner);
    assert!(!reader.can_answer && !reader.direct);
    assert_eq!(
        fixture
            .state
            .hot()
            .question_direct_recipients(shared, fixture.bot, fixture.member,),
        vec![fixture.member]
    );

    // The acting User loses the Group: writers inherit direct responsibility.
    let mut orphan = question.clone();
    orphan.acting = fixture.admin;
    fixture
        .state
        .hot_mut()
        .groups
        .get_mut(&shared)
        .unwrap()
        .members
        .retain(|member| {
            !matches!(
                member.member,
                GroupMemberRef::User { id } if id == fixture.admin
            )
        });
    let orphan_writer = fixture
        .state
        .hot()
        .question_audience(&orphan, fixture.member);
    assert!(orphan_writer.can_answer && orphan_writer.direct);
    let orphan_reader = fixture
        .state
        .hot()
        .question_audience(&orphan, fixture.owner);
    assert!(!orphan_reader.can_answer && !orphan_reader.direct);
    assert_eq!(
        fixture
            .state
            .hot()
            .question_direct_recipients(shared, fixture.bot, fixture.admin,),
        vec![fixture.member]
    );

    // A solo private Group keeps its one writer direct with no escalation.
    let solo = Id::new();
    fixture.state.hot_mut().groups.insert(
        solo,
        serde_json::from_value(json!({
            "id": solo,
            "owner": fixture.member,
            "name": "Solo",
            "members": [
                {"member": {"kind": "user", "id": fixture.member}, "role": "manage"},
                {"member": {"kind": "bot", "id": fixture.bot}, "role": "post", "added_by": fixture.member},
            ],
        }))
        .unwrap(),
    );
    let mut solo_question = question;
    solo_question.chat = solo;
    let solo_actor = fixture
        .state
        .hot()
        .question_audience(&solo_question, fixture.member);
    assert!(solo_actor.can_answer && solo_actor.direct);
    let outsider = fixture
        .state
        .hot()
        .question_audience(&solo_question, fixture.admin);
    assert!(!outsider.can_answer && !outsider.direct);
}

#[test]
fn public_post_containers_promote_active_writers_when_acting_user_is_removed() {
    use neha::record::{GroupRole, RunStatus};

    let mut fixture = fixture();
    let standalone_board = Id::new();
    let group_id = Id::new();

    // Public-post Group (`everyone = Post`): every active Space User can post.
    fixture.state.hot_mut().groups.insert(
        group_id,
        serde_json::from_value(json!({
            "id": group_id,
            "owner": fixture.admin,
            "name": "Public Post Group",
            "everyone": "post",
            "members": [
                {"member": {"kind": "user", "id": fixture.admin}, "role": "manage"},
                {"member": {"kind": "bot", "id": fixture.bot}, "role": "post", "added_by": fixture.owner},
            ],
        }))
        .unwrap(),
    );

    // Public-post standalone Board (`everyone = Post`, not attached to a Group).
    fixture.state.hot_mut().boards.insert(
        standalone_board,
        serde_json::from_value(json!({
            "board": standalone_board,
            "owner": fixture.admin,
            "name": "Public Post Board",
            "standalone": true,
            "everyone": "post",
            "members": [
                {"member": {"kind": "user", "id": fixture.admin}, "role": "manage"},
                {"member": {"kind": "bot", "id": fixture.bot}, "role": "post", "added_by": fixture.owner},
            ],
            "claimants": [],
            "tags": [],
            "created": Timestamp::UNIX_EPOCH,
        }))
        .unwrap(),
    );
    assert_eq!(
        fixture.state.hot().groups.get(&group_id).unwrap().everyone,
        Some(GroupRole::Post)
    );
    assert_eq!(
        fixture
            .state
            .hot()
            .boards
            .get(&standalone_board)
            .unwrap()
            .everyone,
        Some(GroupRole::Post)
    );

    let acting = fixture.member;
    let base_run = fixture
        .state
        .runs
        .get(&fixture.group_run)
        .cloned()
        .expect("the fixture Group Run");
    let base_approval = fixture
        .state
        .cold()
        .approvals_iter()
        .find(|view| view.approval == fixture.approval)
        .cloned()
        .expect("the fixture Approval");
    let base_question = fixture
        .state
        .questions
        .get(&fixture.question)
        .cloned()
        .expect("the fixture Question");

    let mut cases = Vec::new();
    for (label, container) in [("group", group_id), ("standalone_board", standalone_board)] {
        let run_id = Id::new();
        let approval_id = Id::new();
        let question_id = Id::new();

        let mut run = base_run.clone();
        run.id = run_id;
        run.chat = container;
        run.acting = acting;
        run.status = RunStatus::Waiting;
        run.approval = Some(approval_id);
        fixture.state.hot_mut().runs.insert(run_id, run);

        let mut approval = base_approval.clone();
        approval.approval = approval_id;
        approval.run = run_id;
        approval.chat = container;
        approval.acting = acting;
        fixture.state.cold_mut().push_approval(approval.clone());

        let mut question = base_question.clone();
        question.question = question_id;
        question.run = run_id;
        question.chat = container;
        question.acting = acting;
        fixture
            .state
            .hot_mut()
            .questions
            .insert(question_id, question.clone());

        cases.push((label, container, run_id, approval, question));
    }

    // While `acting` is still an active Space User, only `acting` is L1 direct
    // and another writer receives bounded (non-direct) projections.
    for (label, container, run_id, approval, question) in &cases {
        assert_eq!(
            fixture.state.hot().approval_direct_recipients(
                *container,
                fixture.bot,
                acting,
                false,
                &[],
            ),
            vec![acting],
            "{label}: only active acting user is direct before removal"
        );
        assert_eq!(
            fixture
                .state
                .hot()
                .question_direct_recipients(*container, fixture.bot, acting),
            vec![acting],
            "{label}: only active acting user is direct for Question before removal"
        );
        let expired = event(
            EventKind::ApprovalExpired,
            Author::Bot(fixture.bot),
            json!({"approval": approval.approval, "run": run_id}),
        );
        let writer_expired = full_projection(&fixture.state, fixture.admin, expired)
            .expect("active writer reads ApprovalExpired");
        assert_eq!(
            writer_expired.data["can_answer"],
            json!(false),
            "{label}: while acting is active, another writer gets bounded ApprovalExpired"
        );
        let writer_q = fixture
            .state
            .hot()
            .question_audience(question, fixture.admin);
        assert!(
            writer_q.can_answer && !writer_q.direct,
            "{label}: writer is not direct while acting is active"
        );
    }

    // Remove the acting User from the Space. Even though `everyone = Post`
    // still grants `GroupRole::Post` on the container, surviving active writers
    // must be promoted to L1 (`direct: true`) and the removed user excluded.
    fixture.state.hot_mut().users.remove(&acting);

    let mut expected_survivors: Vec<Id> = fixture.state.hot().users.keys().copied().collect();
    expected_survivors.sort_unstable();
    assert!(!expected_survivors.is_empty());
    assert!(!expected_survivors.contains(&acting));

    for (label, container, run_id, approval, question) in &cases {
        // 1. State::approval_audience + approval_direct
        let removed_approval = fixture
            .state
            .hot()
            .approval_audience(approval, acting)
            .expect("approval audience view exists");
        assert!(
            !removed_approval.direct,
            "{label}: removed acting user must never be direct"
        );
        for &survivor in &expected_survivors {
            let survivor_approval = fixture
                .state
                .hot()
                .approval_audience(approval, survivor)
                .expect("surviving writer reads approval audience");
            assert!(
                survivor_approval.can_answer && survivor_approval.direct,
                "{label}: surviving writer {survivor} must be promoted to direct"
            );
        }

        // 2. State::approval_direct_recipients
        assert_eq!(
            fixture.state.hot().approval_direct_recipients(
                *container,
                fixture.bot,
                acting,
                false,
                &[],
            ),
            expected_survivors,
            "{label}: approval_direct_recipients promotes active survivors and excludes removed acting"
        );

        // 3. full_projection of ApprovalRequested
        let mut requested = event(
            EventKind::ApprovalRequested,
            Author::Bot(fixture.bot),
            json!({
                "approval": approval.approval,
                "run": run_id,
                "chat": container,
                "bot": fixture.bot,
                "computer": approval.computer,
                "acting": acting,
                "action": approval.action,
                "tool": "shell",
                "arguments": {"command": "echo hi"},
                "summary": "run shell",
                "reason": "rule",
                "ambiguous": false,
                "cautions": [],
            }),
        );
        requested.acting = Some(acting);
        let projected_requested = full_projection(&fixture.state, fixture.admin, requested.clone())
            .expect("surviving writer receives promoted ApprovalRequested");
        assert_eq!(
            projected_requested.data.get("run"),
            Some(&json!(run_id)),
            "{label}: promoted direct writer receives full ApprovalRequested card"
        );
        assert!(
            projected_requested.data.get("can_answer").is_none(),
            "{label}: promoted direct writer is not downgraded to bounded non-direct shape"
        );

        // 4. full_projection of ApprovalExpired
        let expired = event(
            EventKind::ApprovalExpired,
            Author::Bot(fixture.bot),
            json!({"approval": approval.approval, "run": run_id}),
        );
        let projected_expired = full_projection(&fixture.state, fixture.admin, expired)
            .expect("surviving writer receives promoted ApprovalExpired");
        assert!(
            projected_expired.data.get("can_answer").is_none(),
            "{label}: promoted direct writer receives unmodified ApprovalExpired"
        );

        // 5. State::question_audience
        let removed_question = fixture.state.hot().question_audience(question, acting);
        assert!(
            !removed_question.can_answer && !removed_question.direct,
            "{label}: removed acting user cannot answer and is not direct for Question"
        );
        for &survivor in &expected_survivors {
            let survivor_question = fixture.state.hot().question_audience(question, survivor);
            assert!(
                survivor_question.can_answer && survivor_question.direct,
                "{label}: surviving writer {survivor} must be promoted to direct for Question"
            );
        }

        // 6. State::question_direct_recipients
        assert_eq!(
            fixture
                .state
                .hot()
                .question_direct_recipients(*container, fixture.bot, acting),
            expected_survivors,
            "{label}: question_direct_recipients promotes active survivors and excludes removed acting"
        );

        // 7. full_projection of QuestionRequested
        let mut q_requested = event(
            EventKind::QuestionRequested,
            Author::Bot(fixture.bot),
            json!({
                "question": question.question,
                "run": run_id,
                "chat": container,
                "bot": fixture.bot,
                "acting": acting,
                "input": {"text": "Continue?"},
            }),
        );
        q_requested.acting = Some(acting);
        let projected_q = full_projection(&fixture.state, fixture.admin, q_requested)
            .expect("surviving writer receives QuestionRequested");
        assert_eq!(
            projected_q.data["can_answer"],
            json!(true),
            "{label}: surviving writer can answer QuestionRequested"
        );
        assert_eq!(
            projected_q.data["direct"],
            json!(true),
            "{label}: surviving writer is promoted to direct on QuestionRequested"
        );
    }
}

#[test]
fn live_task_list_messages_prune_unreadable_cross_group_items_per_viewer() {
    let fixture = fixture();
    let message = Id::new();
    let event = Event {
        seq: Seq::from_i64(120).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: Some(fixture.owner),
        command: None,
        data: json!({
            "message": message,
            "chat": fixture.public_group,
            "text": "",
            "card": {
                "kind": "task_list",
                "input": {
                    "title": "Cross group",
                    "items": [
                        {"kind": "thread", "group": fixture.group, "thread": Id::new(), "title": "Private"},
                        {"kind": "thread", "group": fixture.public_group, "thread": Id::new(), "title": "Public"},
                    ],
                    "preserve_order": false,
                },
            },
        }),
    };
    let member_view = full_view(&fixture.state, fixture.member, &event);
    let member = viewer_event(fixture.member, &event, &member_view).expect("member receives");
    assert_eq!(
        member.data["card"]["input"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let stranger_view = full_view(&fixture.state, fixture.stranger, &event);
    let stranger =
        viewer_event(fixture.stranger, &event, &stranger_view).expect("stranger receives");
    let items = stranger.data["card"]["input"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["group"], json!(fixture.public_group));
    assert_eq!(items[0]["title"], json!("Public"));
}

#[test]
fn live_task_list_pruning_drops_total_count_and_empty_frames() {
    let fixture = fixture();
    let event = |items: Value, text: &str, file: Option<Id>| Event {
        seq: Seq::from_i64(121).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::now(),
        author: Author::Bot(fixture.bot),
        acting: Some(fixture.owner),
        command: None,
        data: {
            let mut data = json!({
                "message": Id::new(),
                "chat": fixture.public_group,
                "text": text,
                "card": {
                    "kind": "task_list",
                    "input": {
                        "title": "Cross group",
                        "items": items,
                        "preserve_order": false,
                        "total_count": 5,
                    },
                },
            });
            if let Some(file) = file {
                data["file"] = json!(file);
            }
            data
        },
    };
    let public_item = json!({
        "kind": "thread",
        "group": fixture.public_group,
        "thread": Id::new(),
        "title": "Public",
    });
    let private_item = json!({
        "kind": "thread",
        "group": fixture.group,
        "thread": Id::new(),
        "title": "Private",
    });

    let mixed = event(json!([private_item, public_item.clone()]), "", None);
    let mixed_view = full_view(&fixture.state, fixture.stranger, &mixed);
    let projected = viewer_event(fixture.stranger, &mixed, &mixed_view).expect("partial list");
    assert_eq!(
        projected.data["card"]["input"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        projected.data["card"]["input"].get("total_count").is_none(),
        "pruned live task_list must not keep the cross-group total"
    );

    // A bare list Card whose every item is pruned carries nothing readable
    // and is dropped from the live frame.
    let empty = event(json!([private_item.clone()]), "", None);
    let empty_view = full_view(&fixture.state, fixture.stranger, &empty);
    assert!(
        viewer_event(fixture.stranger, &empty, &empty_view).is_none(),
        "a pure empty task_list frame must be dropped"
    );

    // With readable prose or a File the Message survives, but its empty Card
    // is removed so the client does not render a broken placeholder.
    let with_text = event(json!([private_item]), "Here is the update", None);
    let text_view = full_view(&fixture.state, fixture.stranger, &with_text);
    let projected = viewer_event(fixture.stranger, &with_text, &text_view).expect("text survives");
    assert_eq!(projected.data["text"], json!("Here is the update"));
    assert!(projected.data.get("card").is_none());

    let with_file = event(json!([private_item]), "", Some(Id::new()));
    let file_view = full_view(&fixture.state, fixture.stranger, &with_file);
    let projected = viewer_event(fixture.stranger, &with_file, &file_view).expect("file survives");
    assert!(projected.data.get("card").is_none());
}
