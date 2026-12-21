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
    ApprovalView, BoardView, BotView, ChatView, ColdAccess as _, ColdSnapshot, CompactionView,
    FileLog, FileView, GroupView, MessageLog, MessageView, PageAcl, PageRecord, QuestionView,
    ReplayState, RunView, StandingWorkFireView, State, TaskView, ThreadView, UserView,
    VaultRequestView,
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
    standing_work: Id,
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
    let standing_work = Id::new();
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
    cold.standing_firings.insert(
        standing_work,
        vec![StandingWorkFireView {
            scheduled_at: Timestamp::UNIX_EPOCH,
            fired_at: Timestamp::UNIX_EPOCH,
            outcome: neha::record::StandingOutcome::Started {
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
        standing_work,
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
    meta
}

fn full_view(state: &dyn AudienceState, account: Id, event: &Event) -> Visibility {
    Visibility::for_events(
        &AudienceContext::FullState(state),
        account,
        std::slice::from_ref(event),
    )
}

fn full_projection(
    state: &dyn AudienceState,
    account: Id,
    event: Event,
    capabilities: &HashSet<String>,
) -> Option<Event> {
    let view = full_view(state, account, &event);
    project_for_viewer(account, event, &view, capabilities)
}

fn candidates(viewer: Id, audience: &Audience) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::Accounts(accounts) => accounts.contains(&viewer),
        Audience::Nobody => false,
    }
}

fn all_capabilities() -> HashSet<String> {
    [
        neha::surface::APPROVAL_MODE_CAPABILITY,
        neha::surface::APPROVAL_EXCEPTIONS_CAPABILITY,
        neha::surface::BOT_INSTRUCTIONS_CAPABILITY,
        neha::surface::BOT_MANAGEMENT_CAPABILITY,
        neha::surface::BOT_PICTURE_CAPABILITY,
        neha::surface::BOT_PICTURE_UPDATE_CAPABILITY,
        neha::surface::BOT_RESPONSE_CAPABILITY,
        neha::surface::BOT_WORKSPACE_DIR_CAPABILITY,
        neha::surface::COMPACTION_CAPABILITY,
        neha::surface::COMPUTER_WORKSPACE_CAPABILITY,
        neha::surface::ENTITY_DESCRIPTION_CAPABILITY,
        neha::surface::EXPIRY_CAPABILITY,
        neha::surface::IN_FLIGHT_MODE_CAPABILITY,
        neha::surface::LABS_CAPABILITY,
        neha::surface::MEMORY_CAPABILITY,
        neha::surface::MODEL_METADATA_CAPABILITY,
        neha::surface::MODEL_METADATA_FIELDS_CAPABILITY,
        neha::surface::MODEL_PRICING_CAPABILITY,
        neha::surface::NOTIFICATION_MUTE_CAPABILITY,
        neha::surface::OUTGOING_DRAFT_CAPABILITY,
        neha::surface::PACKAGE_REPORT_CAPABILITY,
        neha::surface::PAGE_CAPABILITY,
        neha::surface::PLAN_CAPABILITY,
        neha::surface::PRIMARY_BOT_CAPABILITY,
        neha::surface::PROVIDER_MANAGEMENT_CAPABILITY,
        neha::surface::QUESTION_CAPABILITY,
        neha::surface::SCREEN_CAPABILITY,
        neha::surface::STANDING_WORK_CAPABILITY,
        neha::surface::STANDING_WORK_WORKDAYS_CAPABILITY,
        neha::surface::THINKING_CAPABILITY,
        neha::surface::VAULT_CAPABILITY,
        neha::surface::VAULT_SECURE_FORMS_CAPABILITY,
        neha::surface::VAULT_STRUCTURED_CAPABILITY,
        neha::surface::VAULT_UPDATE_CAPABILITY,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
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
        | EventKind::GroupUpdated => Kind::GroupReaders,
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
        | EventKind::ChatCompacted => Kind::ConversationStream,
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
        | EventKind::ComputerCreated
        | EventKind::ComputerUpdated
        | EventKind::ComputerRenamed
        | EventKind::ComputerDeleted
        | EventKind::ComputerGrantAdded
        | EventKind::ComputerGrantRemoved
        | EventKind::LocalExecutionPolicySet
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
        | EventKind::StandingWorkAdded
        | EventKind::StandingWorkUpdated
        | EventKind::StandingWorkRemoved
        | EventKind::StandingWorkFired
        | EventKind::StandingWorkFingerprint
        | EventKind::StandingWorkAutoPaused
        | EventKind::StandingWorkStopped
        | EventKind::NotificationMuted
        | EventKind::UserInFlightMode
        | EventKind::UserApprovalMode
        | EventKind::UserPrimaryBotSet
        | EventKind::ApprovalExceptionAdded
        | EventKind::ApprovalExceptionRemoved
        | EventKind::ApprovalExceptionToggled => Kind::Own,
    }
}

#[test]
fn every_event_kind_has_one_reference_rule() {
    assert_eq!(EventKind::ALL.len(), 130);
    for kind in EventKind::ALL {
        assert_eq!(of(*kind), reference_rule(*kind), "{kind:?}");
    }
}

#[test]
fn labs_flag_set_follows_scope_and_capability() {
    let fixture = fixture();
    let baseline = HashSet::new();
    let capable = HashSet::from([neha::surface::LABS_CAPABILITY.to_owned()]);
    assert!(!admits(&baseline, EventKind::LabsFlagSet));
    assert!(admits(&capable, EventKind::LabsFlagSet));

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
        full_projection(
            &fixture.state,
            fixture.member,
            space_event.clone(),
            &baseline
        )
        .is_none(),
        "an older client without the labs capability never receives LabsFlagSet"
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            space_event.clone(),
            &capable
        )
        .is_some(),
        "every Space member receives a Space-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.admin, space_event, &capable).is_some(),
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
        full_projection(&fixture.state, fixture.member, user_event.clone(), &capable).is_some(),
        "the author receives their own User-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.admin, user_event.clone(), &capable).is_none(),
        "another member (even an Admin) never receives someone else's User-scoped LabsFlagSet"
    );
    assert!(
        full_projection(&fixture.state, fixture.owner, user_event, &capable).is_none(),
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
    let capabilities = [HashSet::new(), all_capabilities()];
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
                    for capabilities in &capabilities {
                        let expected =
                            project_for_viewer(account, event.clone(), &views[0], capabilities);
                        for (index, view) in views.iter().enumerate().skip(1) {
                            let actual =
                                project_for_viewer(account, event.clone(), view, capabilities);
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
    let capabilities = all_capabilities();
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
                EventKind::StandingWorkFired,
                Author::User(fixture.owner),
                json!({"work": fixture.standing_work}),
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
            let expected = full_projection(&full, viewer, event.clone(), &capabilities);
            assert!(
                expected.is_some(),
                "the full State still reads {event:?} for {viewer}"
            );
            for (index, context) in contexts.iter().enumerate().skip(1) {
                let view = Visibility::for_events(context, viewer, std::slice::from_ref(&event));
                let actual = project_for_viewer(viewer, event.clone(), &view, &capabilities);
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
                EventKind::StandingWorkFired,
                Author::User(fixture.owner),
                json!({"work": fixture.standing_work}),
            ),
            fixture.owner,
        ),
    ] {
        assert!(
            full_projection(&hot, viewer, event.clone(), &capabilities).is_some(),
            "FullState over the evicted State still reads {event:?}"
        );
    }
}

#[test]
fn provider_management_follows_the_readers_capability() {
    let admin = Id::new();
    let member = Id::new();
    let provider = Id::new();
    let model = Id::new();
    // A client that predates Provider management still knows the Model
    // metadata fields, so the `overrides` object reaches it.
    let baseline: HashSet<String> = [
        neha::surface::MODEL_METADATA_CAPABILITY.to_owned(),
        neha::surface::MODEL_METADATA_FIELDS_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let capable: HashSet<String> = baseline
        .iter()
        .cloned()
        .chain([neha::surface::PROVIDER_MANAGEMENT_CAPABILITY.to_owned()])
        .collect();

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
        let projected = project_event(event(kind, Author::User(admin), data.clone()), &baseline);
        let overrides = &projected.data["models"][0]["overrides"];
        assert!(
            overrides.get("enabled").is_none(),
            "{kind:?} hides the enabled override from a reader without the capability"
        );
        assert_eq!(
            overrides["context_limit"],
            json!(4_096),
            "{kind:?} keeps the other overrides"
        );

        let projected = project_event(event(kind, Author::User(admin), data), &capable);
        assert_eq!(
            projected.data["models"][0]["overrides"]["enabled"],
            json!(false),
            "{kind:?} delivers the enabled override to a capable reader"
        );
    }

    // A Space Provider edit is every member's, and only a reader that
    // named the capability receives it.
    let space = event(
        EventKind::ProviderUpdated,
        Author::User(admin),
        json!({"provider": provider, "name": "Atlas", "enabled": false}),
    );
    assert!(!admits(&baseline, EventKind::ProviderUpdated));
    assert!(admits(&capable, EventKind::ProviderUpdated));
    let view = empty_view();
    assert!(
        project_for_viewer(member, space.clone(), &view, &baseline).is_none(),
        "an older reader never receives a Provider edit"
    );
    let delivered = project_for_viewer(member, space, &view, &capable)
        .expect("every member reads a Space Provider edit");
    assert_eq!(delivered.data["name"], json!("Atlas"));
    assert_eq!(delivered.data["enabled"], json!(false));

    // A Personal Provider edit stays with its owner.
    let personal = event(
        EventKind::ProviderUpdated,
        Author::User(admin),
        json!({"provider": provider, "owner": admin, "enabled": false}),
    );
    assert!(
        project_for_viewer(member, personal.clone(), &view, &capable).is_none(),
        "another member never learns a Personal Provider edit"
    );
    assert!(
        project_for_viewer(admin, personal, &view, &capable).is_some(),
        "the owner reads their Personal Provider edit"
    );
}

#[test]
fn a_description_follows_the_readers_capability() {
    let owner = Id::new();
    let baseline = HashSet::new();
    let capable = HashSet::from([neha::surface::ENTITY_DESCRIPTION_CAPABILITY.to_owned()]);

    // An older reader keeps the create shape it knows; the field is an index
    // it can pull later.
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
    assert!(
        project_event(created.clone(), &baseline)
            .data
            .get("description")
            .is_none()
    );
    assert_eq!(
        project_event(created, &capable).data["description"],
        json!("Owns the parser.")
    );

    // The kind itself is a later one: only a capable caller receives it.
    let updated = event(
        EventKind::GroupUpdated,
        Author::User(owner),
        json!({"group": Id::new(), "description": "Sources."}),
    );
    assert!(!admits(&baseline, EventKind::GroupUpdated));
    assert!(admits(&capable, EventKind::GroupUpdated));
    assert!(
        project_event(updated.clone(), &baseline)
            .data
            .get("description")
            .is_none()
    );
    assert_eq!(
        project_event(updated, &capable).data["description"],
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
    assert!(full_projection(&State::default(), account, access, &all_capabilities()).is_none());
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
            "cwd": "/private",
            "cautions": [],
            "acting": fixture.member,
        }),
    );
    requested.acting = Some(fixture.member);
    let member = full_projection(
        &fixture.state,
        fixture.admin,
        requested.clone(),
        &HashSet::new(),
    )
    .expect("a Group member reads the Approval projection");
    assert_eq!(member.data["conversation"], json!(fixture.group));
    assert_eq!(member.data["waiting_on"], json!(fixture.member));
    assert_eq!(member.data["can_answer"], json!(true));
    assert_eq!(member.data["subagent_title"], json!("Research"));
    assert_eq!(member.data["thread"], json!(fixture.thread));
    assert_eq!(member.data["arguments"]["command"], "printf private");
    assert_eq!(member.data["ambiguous"], json!(true));
    assert_eq!(member.data["review_reason"], json!("the rule asked"));
    assert!(member.data.get("chat").is_none());

    let mut read_only = full_view(&fixture.state, fixture.admin, &requested);
    read_only.posting_groups.clear();
    let read_only = project_for_viewer(
        fixture.admin,
        requested.clone(),
        &read_only,
        &HashSet::new(),
    )
    .expect("a Read-only Group reader still sees the Approval");
    assert_eq!(read_only.data["can_answer"], json!(false));

    let changelog = project_for_viewer(
        fixture.member,
        requested.clone(),
        &full_view(&fixture.state, fixture.member, &requested),
        &HashSet::new(),
    )
    .expect("the Acting User reads the complete Approval");
    assert_eq!(
        changelog.data["arguments"]["command"],
        json!("printf private")
    );
    assert!(changelog.data.get("conversation").is_none());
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
    let capabilities = HashSet::new();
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
    let shown = project_for_viewer(
        fixture.admin,
        requested.clone(),
        &live(&fixture.state),
        &capabilities,
    )
    .expect("a Group member reads the Approval");
    assert_eq!(shown.data["can_answer"], json!(true));
    let shown = project_for_viewer(
        fixture.admin,
        requested.clone(),
        &catch_up(&fixture.state),
        &capabilities,
    )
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
        let shown = project_for_viewer(fixture.admin, requested.clone(), &view, &capabilities)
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
    let capabilities = HashSet::from([neha::surface::EXPIRY_CAPABILITY.to_owned()]);
    let shown = full_projection(&fixture.state, fixture.admin, expired, &capabilities)
        .expect("a Group member reads the expiry");
    assert_eq!(shown.data["conversation"], json!(fixture.group));
    assert_eq!(shown.data["expired"], json!(true));
    assert_eq!(shown.data["can_answer"], json!(false));
    assert!(shown.data.get("arguments").is_none());
}

#[test]
fn an_outgoing_draft_reaches_only_a_client_that_declared_its_capability() {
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
        json!({"approval": fixture.approval, "outgoing_draft": draft}),
    );
    requested.version = 2;
    let baseline = HashSet::new();
    let old = project_event(requested.clone(), &baseline);
    assert!(old.data.get("outgoing_draft").is_none());
    assert_eq!(old.version, 1);
    let capable = HashSet::from([neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned()]);
    let new = project_event(requested, &capable);
    assert!(new.data.get("outgoing_draft").is_some());
    assert_eq!(new.version, 2);

    let mut decided = event(
        EventKind::ApprovalDecided,
        Author::User(fixture.owner),
        json!({
            "approval": fixture.approval,
            "outgoing_draft": {"to": "new@example.com", "subject": "New", "body": "Edited"}
        }),
    );
    decided.version = 2;
    let old = project_event(decided.clone(), &baseline);
    assert!(old.data.get("outgoing_draft").is_none());
    assert_eq!(old.version, 1);
    let new = project_event(decided, &capable);
    assert_eq!(new.data["outgoing_draft"]["to"], json!("new@example.com"));
    assert_eq!(new.version, 2);
}

#[test]
fn a_workdays_schedule_reaches_only_a_client_that_declared_its_capability() {
    let fixture = fixture();
    let workdays = json!({
        "kind": "schedule",
        "workdays": {"calendar": "CN", "time": "07:30"}
    });
    let mut added = event(
        EventKind::StandingWorkAdded,
        Author::Bot(fixture.bot),
        json!({
            "work": fixture.standing_work,
            "bot": fixture.bot,
            "conversation": fixture.chat,
            "creator": fixture.owner,
            "name": "Morning lessons",
            "trigger": workdays,
            "prompt": "Prepare the lesson plan.",
            "time_zone": "Asia/Shanghai",
        }),
    );
    added.version = 2;
    added.acting = Some(fixture.owner);

    // An older reader reads the same local time as a daily schedule at the
    // version published before workdays existed, and the projected event is a
    // valid strict v1 event.
    let baseline = HashSet::new();
    let old = project_event(added.clone(), &baseline);
    assert_eq!(
        old.data["trigger"],
        json!({"kind": "schedule", "daily": {"time": "07:30"}})
    );
    assert_eq!(old.version, 1);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded event keeps a valid version");
    let decoded = old
        .kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded trigger");
    assert!(matches!(
        decoded,
        neha::record::EventData::StandingWorkAdded(data)
            if matches!(
                &data.trigger,
                neha::record::StandingTrigger::Schedule(schedule)
                    if schedule.workdays.is_none()
                        && schedule
                            .daily
                            .as_ref()
                            .is_some_and(|daily| daily.time == "07:30")
            )
    ));

    let capable = HashSet::from([neha::surface::STANDING_WORK_WORKDAYS_CAPABILITY.to_owned()]);
    let new = project_event(added, &capable);
    assert_eq!(
        new.data["trigger"],
        json!({
            "kind": "schedule",
            "workdays": {"calendar": "CN", "time": "07:30"}
        })
    );
    assert_eq!(new.version, 2);

    // The update event carries the same trigger projection.
    let mut updated = event(
        EventKind::StandingWorkUpdated,
        Author::Bot(fixture.bot),
        json!({
            "work": fixture.standing_work,
            "trigger": {"kind": "schedule", "workdays": {"calendar": "CN", "time": "08:00"}},
        }),
    );
    updated.version = 2;
    updated.acting = Some(fixture.owner);
    let old = project_event(updated.clone(), &baseline);
    assert_eq!(
        old.data["trigger"],
        json!({"kind": "schedule", "daily": {"time": "08:00"}})
    );
    assert_eq!(old.version, 1);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded update keeps a valid version");
    old.kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded update");
    let new = project_event(updated, &capable);
    assert_eq!(new.data["trigger"]["workdays"]["time"], json!("08:00"));
    assert_eq!(new.version, 2);

    // A version 2 update with no trigger (a pause or rename) keeps its
    // payload and still lowers the version for an older reader.
    let mut paused = event(
        EventKind::StandingWorkUpdated,
        Author::Bot(fixture.bot),
        json!({"work": fixture.standing_work, "paused": true}),
    );
    paused.version = 2;
    paused.acting = Some(fixture.owner);
    let old = project_event(paused, &baseline);
    assert!(old.data.get("trigger").is_none());
    assert_eq!(old.version, 1);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded update stays valid");
}

#[test]
fn a_client_without_outgoing_drafts_reads_pre_outgoing_package_skill_and_mcp_shapes() {
    let fixture = fixture();
    let author = Author::User(fixture.owner);
    let baseline = HashSet::new();
    let capable = HashSet::from([neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned()]);
    let sha = "a".repeat(64);

    let plugin = json!({
        "plugin": Id::new(),
        "name": "fastmail",
        "version": "1.0.1",
        "digest": "b".repeat(64),
        "source": "builtin://official",
        "servers": [],
        "skills": [],
        "mcp_outgoing_drafts": {
            "send_email": {
                "source": "fastmail",
                "kind": "email",
                "keys": {"to": "to", "subject": "subject", "body": "body"}
            }
        },
        "mcp_outgoing_drafts_forced": true
    });
    for kind in [EventKind::PluginInstalled, EventKind::PluginUpdated] {
        let mut recorded = event(kind, author, plugin.clone());
        recorded.version = 2;
        let old = project_event(recorded.clone(), &baseline);
        assert_eq!(old.version, 1, "{kind:?}");
        assert!(old.data.get("mcp_outgoing_drafts").is_none(), "{kind:?}");
        assert!(
            old.data.get("mcp_outgoing_drafts_forced").is_none(),
            "{kind:?}"
        );
        old.kind
            .check_version(old.version, &old.data)
            .expect("the downgraded package event keeps a valid version");
        old.kind
            .decode(&old.data)
            .expect("an older package reader decodes the downgraded event");
        let current = project_event(recorded, &capable);
        assert_eq!(current.version, 2, "{kind:?}");
        assert!(current.data.get("mcp_outgoing_drafts").is_some());
        assert_eq!(current.data["mcp_outgoing_drafts_forced"], json!(true));
    }

    let mut added = event(
        EventKind::McpServerAdded,
        author,
        json!({
            "server": Id::new(),
            "name": "fastmail",
            "url": "https://mcp.example.com/fastmail",
            "scope": "space",
            "by": fixture.owner,
        }),
    );
    added.version = 2;
    let old = project_event(added.clone(), &baseline);
    assert_eq!(old.version, 1);
    assert_eq!(old.data, added.data);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded MCP addition keeps a valid version");
    old.kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded MCP addition");
    assert_eq!(project_event(added, &capable).version, 2);

    let server = Id::new();
    let mut updated = event(
        EventKind::McpServerUpdated,
        author,
        json!({
            "server": server,
            "url": "https://mcp.example.com/fastmail",
            "credential": false,
            "by": fixture.owner,
        }),
    );
    updated.version = 2;
    let old = project_event(updated.clone(), &baseline);
    assert_eq!(old.version, 1);
    assert_eq!(old.data, updated.data);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded MCP update keeps a valid version");
    old.kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded MCP update");
    assert_eq!(project_event(updated, &capable).version, 2);

    let skill = json!({
        "skill": Id::new(),
        "library": "space",
        "name": "weekly-report",
        "description": "Write the weekly report.",
        "body": "Collect and summarize.",
        "scripts": [{
            "name": "mail-send.sh",
            "sha256": sha,
            "external_read": true,
            "always_ask": true,
            "outgoing_draft": {
                "source": "email",
                "kind": "email",
                "flags": {"to": "--to", "subject": "--subject", "body": "--body"}
            }
        }],
        "references": [{"name": "guide.md", "sha256": sha}],
        "assets": [{"name": "logo.png", "sha256": sha}]
    });
    let script_only = json!({"name": "mail-send.sh", "sha256": sha});
    let mut added = event(EventKind::SkillAdded, author, skill.clone());
    added.version = 3;
    let old = project_event(added.clone(), &baseline);
    assert_eq!(old.version, 1);
    assert_eq!(old.data["scripts"], json!([script_only]));
    assert!(
        old.data.get("references").is_none(),
        "SkillAdded v1 predates references"
    );
    assert!(
        old.data.get("assets").is_none(),
        "SkillAdded v1 predates assets"
    );
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded skill addition keeps a valid version");
    old.kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded skill addition");
    let current = project_event(added, &capable);
    assert_eq!(current.version, 3);
    assert_eq!(current.data["scripts"], skill["scripts"]);
    assert_eq!(current.data["references"], skill["references"]);
    assert_eq!(current.data["assets"], skill["assets"]);

    let mut updated = event(EventKind::SkillUpdated, author, skill.clone());
    updated.version = 3;
    let old = project_event(updated.clone(), &baseline);
    assert_eq!(old.version, 1);
    assert_eq!(old.data["scripts"], json!([script_only]));
    assert_eq!(
        old.data["references"], skill["references"],
        "SkillUpdated v1 already carried references"
    );
    assert_eq!(old.data["assets"], skill["assets"]);
    old.kind
        .check_version(old.version, &old.data)
        .expect("the downgraded skill update keeps a valid version");
    old.kind
        .decode(&old.data)
        .expect("an older reader decodes the downgraded skill update");
    let current = project_event(updated, &capable);
    assert_eq!(current.version, 3);
    assert_eq!(current.data["scripts"], skill["scripts"]);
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
    let capable = HashSet::from([neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned()]);
    let shown = full_projection(&fixture.state, fixture.admin, requested.clone(), &capable)
        .expect("a Group member reads the bounded Approval");
    assert_eq!(shown.data["outgoing_draft"], draft);
    let old = full_projection(&fixture.state, fixture.admin, requested, &HashSet::new())
        .expect("a member without the capability still reads the Approval");
    assert!(old.data.get("outgoing_draft").is_none());
    assert_eq!(old.version, 1);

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
    let shown = full_projection(&fixture.state, fixture.admin, decided, &capable)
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
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            created.clone(),
            &HashSet::new()
        )
        .is_some()
    );
    for reader in [fixture.owner, fixture.admin] {
        assert!(
            full_projection(&fixture.state, reader, created.clone(), &HashSet::new()).is_none(),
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
    let aggregate = full_projection(
        &fixture.state,
        fixture.admin,
        finished.clone(),
        &HashSet::new(),
    )
    .expect("a Group member receives an aggregate state change");
    assert_eq!(aggregate.kind, EventKind::GroupStateChanged);
    assert_eq!(aggregate.data, json!({"group": fixture.group}));
    assert!(
        !aggregate
            .data
            .to_string()
            .contains(&fixture.group_run.to_string())
    );
    let own = full_projection(
        &fixture.state,
        fixture.member,
        finished.clone(),
        &HashSet::new(),
    )
    .expect("the Acting User keeps the real Run event");
    assert_eq!(own.kind, EventKind::RunFinished);
    assert_eq!(own.data["run"], json!(fixture.group_run));
    assert!(full_projection(&fixture.state, fixture.stranger, finished, &HashSet::new()).is_none());
}

#[test]
fn a_page_event_follows_page_access_not_the_chat() {
    let fixture = fixture();
    let capabilities = HashSet::from([neha::surface::PAGE_CAPABILITY.to_owned()]);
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
        full_projection(
            &fixture.state,
            fixture.owner,
            created.clone(),
            &capabilities
        )
        .is_some(),
        "the Page's owner reads it without the source Chat"
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            created.clone(),
            &capabilities
        )
        .is_some(),
        "a Page shared with a person is readable"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, created, &capabilities).is_none(),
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
    assert!(full_projection(&fixture.state, fixture.stranger, shared, &capabilities).is_some());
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
        full_projection(&fixture.state, fixture.stranger, revoked, &capabilities).is_some(),
        "a revoked reader learns to drop the Page"
    );
    let deleted = event(
        EventKind::PageDeleted,
        Author::User(fixture.owner),
        json!({"page": fixture.page, "access": {"kind": "space"}}),
    );
    assert!(full_projection(&fixture.state, fixture.stranger, deleted, &capabilities).is_some());
    let private_deleted = event(
        EventKind::PageDeleted,
        Author::User(fixture.owner),
        json!({"page": fixture.page, "access": {"kind": "owner_only"}}),
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            private_deleted,
            &capabilities
        )
        .is_none(),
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
    let capabilities = HashSet::from([neha::surface::MEMORY_CAPABILITY.to_owned()]);
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            memory.clone(),
            &capabilities
        )
        .is_some(),
        "a User of the Bot reads its memory"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, memory, &capabilities).is_none(),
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
        full_projection(&revoked, fixture.member, event, &capabilities).is_none(),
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
            "picture": {"engine": "dice", "colour": "cyan", "value": 1},
            "manage_bots": true,
            "instructions": "private",
        }),
    );
    let capabilities = all_capabilities();
    let shared = full_projection(
        &fixture.state,
        fixture.member,
        update.clone(),
        &capabilities,
    )
    .expect("a shared User learns the picture changed");
    assert_eq!(
        shared.data,
        json!({
            "bot": fixture.bot,
            "picture": {"engine": "dice", "colour": "cyan", "value": 1},
        })
    );
    let owner = full_projection(&fixture.state, fixture.owner, update.clone(), &capabilities)
        .expect("the owner keeps the full update");
    assert_eq!(owner.data["manage_bots"], json!(true));
    assert_eq!(owner.data["instructions"], json!("private"));
    assert!(
        full_projection(&fixture.state, fixture.member, update, &HashSet::new()).is_none(),
        "an older Reader has no field to apply and receives no empty refresh"
    );
}

#[test]
fn a_bot_description_update_reaches_users_without_private_fields() {
    let fixture = fixture();
    let capabilities = all_capabilities();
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
    let shared = full_projection(
        &fixture.state,
        fixture.member,
        described.clone(),
        &capabilities,
    )
    .expect("a User of the Bot learns the description changed");
    assert_eq!(
        shared.data,
        json!({"bot": fixture.bot, "description": "Owns the parser."})
    );

    // The owner still receives the private settings that share the record.
    let owner = full_projection(
        &fixture.state,
        fixture.owner,
        described.clone(),
        &capabilities,
    )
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
    let shared = full_projection(
        &fixture.state,
        fixture.member,
        cleared.clone(),
        &capabilities,
    )
    .expect("a User of the Bot learns the description was cleared");
    assert_eq!(
        shared.data,
        json!({"bot": fixture.bot, "clear_description": true})
    );

    // A reader from before the capability has no field it can apply; the
    // projection yields nothing rather than an empty `{bot}` refresh.
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            described.clone(),
            &HashSet::new(),
        )
        .is_none()
    );
    assert!(full_projection(&fixture.state, fixture.member, cleared, &HashSet::new()).is_none());
    // A kind that only the capability admits is still refused outright.
    assert!(!admits(&HashSet::new(), EventKind::GroupUpdated));
    assert!(admits(&capabilities, EventKind::GroupUpdated));

    // An update that changes no shared field stays with the owner, and a User
    // who may not use the Bot reads no update at all.
    let private = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({"bot": fixture.bot, "instructions": "private"}),
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            private.clone(),
            &capabilities
        )
        .is_none(),
        "a User of the Bot reads no owner-only update"
    );
    assert!(
        full_projection(&fixture.state, fixture.owner, private, &capabilities).is_some(),
        "the owner keeps the owner-only update"
    );
    let not_cleared = event(
        EventKind::BotUpdated,
        Author::User(fixture.owner),
        json!({"bot": fixture.bot, "clear_description": false}),
    );
    assert!(
        full_projection(&fixture.state, fixture.member, not_cleared, &capabilities).is_none(),
        "an explicit false is not a clear and leaves no shared field"
    );
    assert!(
        full_projection(&fixture.state, fixture.stranger, described, &capabilities).is_none(),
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
        assert!(
            full_projection(
                &fixture.state,
                fixture.member,
                change.clone(),
                &HashSet::new()
            )
            .is_some()
        );
        assert!(full_projection(&fixture.state, fixture.admin, change, &HashSet::new()).is_none());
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
    assert!(
        full_projection(
            &fixture.state,
            fixture.owner,
            revoked.clone(),
            &HashSet::new()
        )
        .is_some()
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.admin,
            revoked.clone(),
            &HashSet::new()
        )
        .is_none()
    );
    revoked.data["principal"] = json!({"kind": "everyone"});
    assert_eq!(candidate_accounts(&revoked, &context), Audience::Everyone);
    assert!(full_projection(&fixture.state, fixture.admin, revoked, &HashSet::new()).is_some());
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
        let projected =
            full_projection(&fixture.state, account, deleted.clone(), &HashSet::new()).unwrap();
        assert_eq!(projected.data, json!({"board": fixture.board}));
    }
    for account in [fixture.owner, fixture.admin] {
        assert!(!candidates(account, &audience));
        assert!(
            full_projection(&fixture.state, account, deleted.clone(), &HashSet::new()).is_none()
        );
    }
    deleted.data["was_public"] = json!(true);
    assert_eq!(candidate_accounts(&deleted, &context), Audience::Everyone);
    for account in [
        fixture.admin,
        fixture.member,
        fixture.stranger,
        fixture.owner,
    ] {
        assert!(
            full_projection(&fixture.state, account, deleted.clone(), &HashSet::new()).is_some()
        );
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
    assert!(
        full_projection(
            &fixture.state,
            fixture.admin,
            deleted.clone(),
            &HashSet::new()
        )
        .is_some()
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.member,
            deleted.clone(),
            &HashSet::new()
        )
        .is_some()
    );
    assert!(full_projection(&fixture.state, fixture.stranger, deleted, &HashSet::new()).is_none());

    let legacy = event(
        EventKind::BoardDeleted,
        Author::User(fixture.owner),
        json!({
            "board": fixture.board, "owner": fixture.owner, "groups": [fixture.group],
            "members": [], "was_public": false,
        }),
    );
    for account in [fixture.admin, fixture.member] {
        let projected =
            full_projection(&fixture.state, account, legacy.clone(), &HashSet::new()).unwrap();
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
        project_for_viewer(account, message.clone(), &view, &HashSet::new()).is_none(),
        "a catch-up page cannot leak the Run through the Chat"
    );
    let mut readable = view.clone();
    readable.readable_runs.insert(run);
    assert!(visible_to(account, &message, &readable));
}

#[test]
fn a_run_state_change_needs_its_capability_before_the_group_rewrite() {
    let fixture = fixture();
    let mut waiting = event(
        EventKind::RunWaiting,
        Author::Bot(fixture.bot),
        json!({"run": fixture.group_run, "chat": fixture.group, "reason": "control"}),
    );
    waiting.acting = Some(fixture.member);
    let admitted = all_capabilities();
    let without_screen = admitted
        .iter()
        .filter(|capability| *capability != neha::surface::SCREEN_CAPABILITY)
        .cloned()
        .collect::<HashSet<_>>();

    let aggregate = full_projection(&fixture.state, fixture.admin, waiting.clone(), &admitted)
        .expect("a Group reader with the screen capability gets the aggregate state change");
    assert_eq!(aggregate.kind, EventKind::GroupStateChanged);
    assert!(
        full_projection(
            &fixture.state,
            fixture.admin,
            waiting.clone(),
            &without_screen
        )
        .is_none(),
        "the live queue drops RunWaiting without the screen capability; catch-up must too"
    );
    let own = full_projection(&fixture.state, fixture.member, waiting.clone(), &admitted)
        .expect("the Acting User reads their Run");
    assert_eq!(own.kind, EventKind::RunWaiting);
    assert!(
        full_projection(&fixture.state, fixture.member, waiting, &without_screen).is_none(),
        "an older Acting User does not receive a screen Run event"
    );
}

#[test]
fn a_compaction_reaches_every_conversation_reader_with_its_capability() {
    let fixture = fixture();
    let compaction = HashSet::from([neha::surface::COMPACTION_CAPABILITY.to_owned()]);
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
            full_projection(&fixture.state, reader, group_span.clone(), &compaction).is_some(),
            "every Group reader with compaction reads the span"
        );
    }
    assert!(
        full_projection(
            &fixture.state,
            fixture.stranger,
            group_span.clone(),
            &compaction
        )
        .is_none(),
        "a non-member never reads the Group's span"
    );
    assert!(
        full_projection(
            &fixture.state,
            fixture.admin,
            group_span.clone(),
            &HashSet::new()
        )
        .is_none(),
        "the compaction capability admits the span"
    );

    let mut chat_span = event(
        EventKind::ChatCompacted,
        Author::Bot(fixture.bot),
        json!({"chat": fixture.chat, "bot": fixture.bot, "up_to_seq": 2, "summary": "s"}),
    );
    chat_span.acting = Some(fixture.owner);
    assert!(
        full_projection(
            &fixture.state,
            fixture.owner,
            chat_span.clone(),
            &compaction
        )
        .is_some(),
        "the Chat's owner reads its span"
    );
    assert!(
        full_projection(&fixture.state, fixture.member, chat_span, &compaction).is_none(),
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
        full_projection(&fixture.state, fixture.member, missing, &HashSet::new()).is_none(),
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
fn an_old_reader_skips_a_paused_entry_that_its_rules_refuse() {
    let viewer = Id::new();
    let baseline: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_UPDATE_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let capable: HashSet<String> = baseline
        .iter()
        .cloned()
        .chain([neha::surface::VAULT_STRUCTURED_CAPABILITY.to_owned()])
        .collect();
    let view = empty_view();

    // A new Space may pause every Bot. A reader from before schemas refuses an
    // empty chosen list, so this presentation event is skipped for it; the
    // capable reader keeps the pause and the entry.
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
    assert!(
        project_for_viewer(viewer, saved.clone(), &view, &baseline).is_none(),
        "an old reader skips a save it cannot validate"
    );
    let delivered = project_for_viewer(viewer, saved, &view, &capable)
        .expect("a schema-aware reader keeps the paused entry");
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
    assert!(project_for_viewer(viewer, updated.clone(), &view, &baseline).is_none());
    assert!(project_for_viewer(viewer, updated, &view, &capable).is_some());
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
        full_projection(&fixture.state, viewer, requested.clone(), &HashSet::new())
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
    assert_eq!(can_answer(fixture.owner), json!(true));
}

#[test]
fn vault_secure_forms_projection_strips_ephemeral_only_and_degrades_one_time_code() {
    let viewer = Id::new();
    let structured_only: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_STRUCTURED_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let secure_forms: HashSet<String> = structured_only
        .iter()
        .cloned()
        .chain([neha::surface::VAULT_SECURE_FORMS_CAPABILITY.to_owned()])
        .collect();
    let run = Id::new();
    let chat = Id::new();
    let mut view = empty_view();
    view.readable_chats.insert(chat);
    view.readable_runs.insert(run);

    let requested = Event {
        acting: Some(viewer),
        version: 2,
        ..event(
            EventKind::VaultRequested,
            Author::Bot(Id::new()),
            json!({
                "request": Id::new(),
                "run": run,
                "chat": chat,
                "bot": Id::new(),
                "acting": viewer,
                "kind": "secret",
                "name": "once-1234567890ab",
                "label": "Amazon verification code",
                "purpose": "Enter the SMS code.",
                "ephemeral_only": true,
                "schema": {
                    "type": "object",
                    "fields": [{
                        "key": "code",
                        "title": "Verification code",
                        "type": "string",
                        "format": "one_time_code",
                        "x-secret": true
                    }],
                    "required": ["code"]
                }
            }),
        )
    };

    let older = project_for_viewer(viewer, requested.clone(), &view, &structured_only)
        .expect("vault_structured reader receives projected request");
    assert!(
        older.data.get("ephemeral_only").is_none(),
        "ephemeral_only is stripped for callers without vault_secure_forms: {}",
        older.data
    );
    assert!(
        older.data["schema"]["fields"][0].get("format").is_none(),
        "one_time_code is degraded to plain secret string for callers without vault_secure_forms: {}",
        older.data
    );
    let newer = project_for_viewer(viewer, requested, &view, &secure_forms)
        .expect("vault_secure_forms reader keeps full request");
    assert_eq!(newer.data["ephemeral_only"], json!(true));
    assert_eq!(
        newer.data["schema"]["fields"][0]["format"],
        json!("one_time_code")
    );

    let saved = Event {
        acting: Some(viewer),
        version: 2,
        ..event(
            EventKind::VaultSaved,
            Author::User(viewer),
            json!({
                "entry": Id::new(),
                "owner": viewer,
                "kind": "secret",
                "name": "once-1234567890ab",
                "label": "Amazon verification code",
                "hint": "",
                "bots": {"chosen": [Id::new()]},
                "ephemeral_run": Id::new(),
                "schema": {
                    "type": "object",
                    "fields": [{
                        "key": "code",
                        "title": "Verification code",
                        "type": "string",
                        "format": "one_time_code",
                        "x-secret": true
                    }],
                    "required": ["code"]
                }
            }),
        )
    };
    let older_saved = project_for_viewer(viewer, saved.clone(), &view, &structured_only)
        .expect("vault_structured reader receives projected save");
    assert!(
        older_saved.data["schema"]["fields"][0]
            .get("format")
            .is_none()
    );
    let newer_saved = project_for_viewer(viewer, saved, &view, &secure_forms)
        .expect("vault_secure_forms reader keeps one_time_code on save");
    assert_eq!(
        newer_saved.data["schema"]["fields"][0]["format"],
        json!("one_time_code")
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
    let projected = full_projection(&state, reader, deleted, &HashSet::new())
        .expect("a Space member receives BotDeleted");
    assert_eq!(
        projected.data["groups"],
        json!([readable_board]),
        "readable standalone Board stays in BotDeleted.groups while unreadable Board is stripped"
    );
}

#[test]
fn a_process_wake_reads_as_delivery_without_the_capability() {
    // A closed `RunOrigin` in an older client has no `process_event` value, so
    // the projection hands it the older vocabulary's unattended Run. A client
    // that named the capability reads the real origin.
    let data = json!({"run": Id::new(), "chat": Id::new(), "origin": "process_event"});
    let recorded = event(EventKind::RunQueued, Author::Bot(Id::new()), data);
    let older = HashSet::new();
    let projected = project_event(recorded.clone(), &older);
    assert_eq!(projected.data["origin"], json!("subagent_delivery"));
    let capable = HashSet::from([neha::surface::PROCESS_EVENTS_CAPABILITY.to_owned()]);
    let projected = project_event(recorded, &capable);
    assert_eq!(projected.data["origin"], json!("process_event"));
}

#[test]
fn a_gummy_bot_picture_degrades_to_dice_without_the_capability() {
    let owner = Id::new();
    let bot = Id::new();
    let legacy = HashSet::from([
        neha::surface::BOT_PICTURE_CAPABILITY.to_owned(),
        neha::surface::BOT_PICTURE_UPDATE_CAPABILITY.to_owned(),
    ]);
    let capable = HashSet::from([
        neha::surface::BOT_PICTURE_CAPABILITY.to_owned(),
        neha::surface::BOT_PICTURE_UPDATE_CAPABILITY.to_owned(),
        neha::surface::BOT_PICTURE_GUMMY_CAPABILITY.to_owned(),
    ]);

    for (material, expected_colour) in [
        ("raspberry", "red"),
        ("sea_salt", "blue"),
        ("galaxy", "violet"),
        ("lime", "green"),
        ("amber", "orange"),
        ("peach", "magenta"),
    ] {
        let created = event(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Neha",
                "computer": Id::new(),
                "chat": Id::new(),
                "picture": {"engine": "gummy", "material": material},
            }),
        );
        assert_eq!(
            project_event(created.clone(), &legacy).data["picture"],
            json!({"engine": "dice", "colour": expected_colour, "value": 1})
        );
        assert_eq!(
            project_event(created, &capable).data["picture"],
            json!({"engine": "gummy", "material": material})
        );

        let updated = event(
            EventKind::BotUpdated,
            Author::User(owner),
            json!({
                "bot": bot,
                "picture": {"engine": "gummy", "material": material},
            }),
        );
        assert_eq!(
            project_event(updated.clone(), &legacy).data["picture"],
            json!({"engine": "dice", "colour": expected_colour, "value": 1})
        );
        assert_eq!(
            project_event(updated, &capable).data["picture"],
            json!({"engine": "gummy", "material": material})
        );
    }
}

#[test]
fn locked_bot_folders_and_local_workspaces_follow_the_readers_capability() {
    let owner = Id::new();
    let baseline = HashSet::new();
    let workspace_capable = HashSet::from([
        neha::surface::BOT_WORKSPACE_DIR_CAPABILITY.to_owned(),
        neha::surface::COMPUTER_WORKSPACE_CAPABILITY.to_owned(),
    ]);
    let run_capable = HashSet::from([neha::surface::RUN_WORKING_DIR_CAPABILITY.to_owned()]);

    let created = event(
        EventKind::BotCreated,
        Author::User(owner),
        json!({
            "bot": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
            "workspace_dir": "Scout",
        }),
    );
    assert!(
        project_event(created.clone(), &baseline)
            .data
            .get("workspace_dir")
            .is_none(),
        "a reader without the capability reads the create shape written before names were locked"
    );
    assert_eq!(
        project_event(created, &workspace_capable).data["workspace_dir"],
        json!("Scout"),
        "a capable reader reads the locked Bot folder"
    );

    let mut computer = event(
        EventKind::ComputerUpdated,
        Author::User(owner),
        json!({
            "computer": Id::new(),
            "sharing": "shared",
            "workspace": "/home/ada/project",
        }),
    );
    computer.version = 2;
    assert!(
        project_event(computer.clone(), &baseline)
            .data
            .get("workspace")
            .is_none(),
        "a reader without the capability reads the update shape before Local roots moved"
    );
    assert_eq!(
        project_event(computer, &workspace_capable).data["workspace"],
        json!("/home/ada/project"),
        "a capable reader reads the Local Computer working directory"
    );

    // A version 1 SSH default directory was already part of the published
    // shape, so a reader without the capability still reads it.
    let ssh = event(
        EventKind::ComputerUpdated,
        Author::User(owner),
        json!({
            "computer": Id::new(),
            "sharing": "shared",
            "workspace": "/srv/build",
        }),
    );
    assert_eq!(
        project_event(ssh, &baseline).data["workspace"],
        json!("/srv/build"),
        "the SSH default directory keeps its published shape"
    );

    let mut context = event(
        EventKind::RunContext,
        Author::Bot(Id::new()),
        json!({
            "run": Id::new(),
            "working_dir": "/home/ada/project",
            "configured": true,
        }),
    );
    context.version = 2;
    let projected = project_event(context.clone(), &baseline);
    assert!(
        projected.data.get("configured").is_none(),
        "an older reader receives the version 1 shape"
    );
    assert_eq!(projected.version, 1);
    let projected = project_event(context, &run_capable);
    assert_eq!(projected.data["configured"], json!(true));
    assert_eq!(projected.version, 2);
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
    let capabilities = HashSet::new();
    let hidden_summary = "write_file: notes.txt";
    let stored_summary = "write_file: /home/ada/private/notes.txt (in /home/ada/private)";

    // The Acting User reads the complete card, but the machine's directory is
    // not part of what another User receives, in the directory or in the
    // summary derived from it.
    let actor = full_projection(
        &fixture.state,
        fixture.member,
        requested.clone(),
        &capabilities,
    )
    .expect("the Acting User reads the card");
    assert_eq!(actor.data["cwd"], Value::Null);
    assert_eq!(actor.data["summary"], json!(hidden_summary));
    assert_eq!(actor.data["lasting_scope"], Value::Null);
    assert_eq!(actor.data["lasting_scope_display"], Value::Null);
    assert_eq!(actor.data["grant_folder"], Value::Null);
    assert_eq!(actor.data["read_grant_folder"], Value::Null);
    assert!(!actor.data.to_string().contains("/home/ada/private"));
    assert!(
        actor.data.get("can_answer").is_none(),
        "the actor reads the complete card without the hint"
    );

    // A Group reader who is not the machine owner cannot answer it.
    let other = full_projection(
        &fixture.state,
        fixture.admin,
        requested.clone(),
        &capabilities,
    )
    .expect("a Group writer still reads the bounded card");
    assert_eq!(other.data["can_answer"], json!(false));
    assert_eq!(other.data["cwd"], Value::Null);
    assert_eq!(other.data["summary"], json!(hidden_summary));
    assert_eq!(other.data["lasting_scope"], Value::Null);
    assert!(!other.data.to_string().contains("/home/ada/private"));

    // The Local Computer's owner may answer and sees the directory.
    let owner = full_projection(
        &fixture.state,
        fixture.owner,
        requested.clone(),
        &capabilities,
    )
    .expect("the machine owner reads the card");
    assert_eq!(owner.data["can_answer"], json!(true));
    assert_eq!(owner.data["cwd"], json!("/home/ada/private"));
    assert_eq!(owner.data["summary"], json!(stored_summary));
    assert_eq!(
        owner.data["lasting_scope"],
        json!({"files": {"path": "/home/ada/private"}})
    );
    // Once the Local Computer is gone, the recorded Computer is unknown: the
    // historical directory fails closed for everyone but the Bot's owner.
    fixture.state.computers.remove(&local);
    let actor = full_projection(
        &fixture.state,
        fixture.member,
        requested.clone(),
        &capabilities,
    )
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
    let other = full_projection(
        &fixture.state,
        fixture.admin,
        requested.clone(),
        &capabilities,
    )
    .expect("a Group writer still reads the bounded card");
    assert_eq!(other.data["cwd"], Value::Null);
    assert_eq!(other.data["summary"], json!(hidden_summary));
    assert_eq!(other.data["lasting_scope"], Value::Null);
    assert!(!other.data.to_string().contains("/home/ada/private"));
    let owner = full_projection(&fixture.state, fixture.owner, requested, &capabilities)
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
    let shown = full_projection(
        &fixture.state,
        fixture.member,
        hosted_request,
        &capabilities,
    )
    .expect("the Acting User reads the Hosted card");
    assert_eq!(shown.data["cwd"], json!("/home/ada/private"));
    assert_eq!(shown.data["summary"], json!(stored_summary));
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
    let capabilities = HashSet::new();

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
    let shown = full_projection(&fixture.state, fixture.member, shared, &capabilities)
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
    let shown = full_projection(&fixture.state, fixture.owner, own, &capabilities)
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
    let capabilities = HashSet::new();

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
        let shown = project_for_viewer(fixture.member, shared.clone(), &view, &capabilities)
            .expect("the acting User reads its RunContext after eviction");
        assert!(
            shown.data.get("working_dir").is_none(),
            "the recorded Local Home Computer stays private after the Bot moves"
        );

        let view = Visibility::for_events(context, fixture.owner, std::slice::from_ref(&own));
        let shown = project_for_viewer(fixture.owner, own.clone(), &view, &capabilities)
            .expect("the owner reads its own RunContext after eviction");
        assert_eq!(
            shown.data["working_dir"],
            json!("/home/ada/private"),
            "the owner keeps the directory of its own Run"
        );
    }
}
