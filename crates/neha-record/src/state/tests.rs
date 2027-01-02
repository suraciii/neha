use neha::id::Id;
use neha::memory::MemoryKind;
use neha::record::{
    ActionStatus, Author, BotAccess, ComputerSharing, ControlAnswer, Event, EventKind,
    GroupBotSubscription, GroupRole, KIND_VERSION, McpScope, McpTransport, PageAccess,
    RunWaitReason,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};

use super::{
    AFTER_CONTROL_NOTE, AccessView, CONTROL_REQUEST_DECLINED_NOTE, ChatStatus, ChatView,
    ColdSnapshot, ColdStore, FULL_ACCESS_CONSENT_VERSION, Lookup, MaterializeStateDelta,
    OverlayState, PlanProgress, ReadSet, ReplayState, RunStatus, State, WorkPlan, WorkPlanSummary,
    apply_event,
};

/// Returns a State comparison view with the runtime-ephemeral fields removed.
/// StateDelta intentionally does not carry these fields; reducers must leave
/// them unchanged, and the overlay A/B helper asserts that separately.
fn state_without_ephemeral(state: &State) -> State {
    state.clone()
}

/// Compares reducer state without hiding changes to non-ephemeral fields.
fn assert_state_eq_ignoring_ephemeral(actual: &State, expected: &State) {
    assert_eq!(
        state_without_ephemeral(actual),
        state_without_ephemeral(expected)
    );
}

fn assert_state_eq_ignoring_ephemeral_with_message(
    actual: &State,
    expected: &State,
    message: std::fmt::Arguments<'_>,
) {
    assert_eq!(
        state_without_ephemeral(actual),
        state_without_ephemeral(expected),
        "{message}"
    );
}

mod legacy_computers;

mod approvals;
mod compaction;
mod cross_container;
mod delta;

mod bot_templates;
mod bots;
mod memory;

mod vault;

mod runs;

mod automation;
mod computers;
mod files;
mod grants;
mod groups;
mod mcp;
mod messages;
mod overlay;
mod pages;
mod plugins;
mod proptests;
mod settings;
mod solo;
mod wakeup;

pub(super) fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
    let acting = match author {
        Author::Bot(_) => Some(Id::new()),
        Author::User(_) => None,
    };
    Event {
        seq: Seq::from_i64(seq).unwrap(),
        kind,
        version: KIND_VERSION,
        at: Timestamp::from_microseconds(0).unwrap(),
        author,
        acting,
        command: Some(Id::new()),
        data,
    }
}

pub(super) fn acted_event(
    kind: EventKind,
    author: Author,
    acting: Id,
    data: serde_json::Value,
    seq: i64,
) -> Event {
    Event {
        seq: Seq::from_i64(seq).unwrap(),
        kind,
        version: KIND_VERSION,
        at: Timestamp::from_microseconds(0).unwrap(),
        author,
        acting: Some(acting),
        command: Some(Id::new()),
        data,
    }
}

fn chat_created(chat: Id, owner: Id, bot: Id) -> serde_json::Value {
    serde_json::json!({"chat": chat, "owner": owner, "bot": bot})
}

pub(super) fn a_user(state: &mut impl ApplyEventTest, id: Id, seq: i64) {
    state
        .apply_event_test(&event(
            EventKind::UserJoined,
            Author::User(id),
            serde_json::json!({"display_name": id.to_string(), "is_admin": false}),
            seq,
        ))
        .unwrap();
}

/// Adds a Computer and a Bot its owner may use, and returns the Bot.
pub(super) fn a_bot(state: &mut impl ApplyEventTest, owner: Id, seq: i64) -> Id {
    let computer = Id::new();
    let bot = Id::new();
    state
        .apply_event_test(&event(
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
    state
        .apply_event_test(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
            seq + 1,
        ))
        .unwrap();
    bot
}

fn file_added(file: Id, chat: Id) -> serde_json::Value {
    serde_json::json!({
        "file": file,
        "chat": chat,
        "name": "report.csv",
        "media_type": "text/csv",
        "size": 7,
        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    })
}

fn message_added(chat: Id, text: &str, file: Option<Id>) -> serde_json::Value {
    serde_json::json!({"message": Id::new(), "chat": chat, "text": text, "file": file})
}

fn compaction(chat: Id, bot: Id, up_to_seq: i64, summary: &str) -> serde_json::Value {
    serde_json::json!({
        "chat": chat,
        "bot": bot,
        "up_to_seq": Seq::from_i64(up_to_seq).unwrap(),
        "summary": summary,
    })
}

/// Builds a Bot and its Chat so a run has a place to be queued.
pub(super) fn bot_chat(
    state: &mut impl ApplyEventTest,
    owner: Id,
    bot: Id,
    chat: Id,
    computer: Id,
) {
    let user = Author::User(owner);
    state
        .apply_event_test(&event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply_event_test(&event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ))
        .unwrap();
    state
        .apply_event_test(&event(
            EventKind::ChatCreated,
            user,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
}

/// The live state the projection shows for one Chat.
fn chat_projection(state: &State, chat: Id) -> (ChatStatus, Option<Id>) {
    let view = state.chats.get(&chat).expect("a known Chat");

    (view.status, view.active_run)
}

/// Applies a run event one Bot records.
pub(super) trait ApplyEventTest {
    fn apply_event_test(&mut self, event: &Event) -> Result<(), String>;
}

impl ApplyEventTest for State {
    fn apply_event_test(&mut self, event: &Event) -> Result<(), String> {
        self.apply(event)
    }
}

impl ApplyEventTest for ReplayState {
    fn apply_event_test(&mut self, event: &Event) -> Result<(), String> {
        self.apply(event)
    }
}

/// Applies a run event one Bot records.
fn apply_run(
    state: &mut impl ApplyEventTest,
    kind: EventKind,
    bot: Id,
    acting: Id,
    data: serde_json::Value,
    seq: i64,
) {
    state
        .apply_event_test(&acted_event(kind, Author::Bot(bot), acting, data, seq))
        .unwrap();
}

/// Applies the answer its acting User gives an approval.
fn apply_decision(state: &mut impl ApplyEventTest, owner: Id, data: serde_json::Value, seq: i64) {
    state
        .apply_event_test(&acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            data,
            seq,
        ))
        .unwrap();
}

/// The data a run names itself with when it is queued or started.
pub(super) fn run_data(chat: Id, bot: Id, run: Id) -> serde_json::Value {
    serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    })
}

/// The data of an approval one run asks for.
pub(super) fn approval_requested(
    chat: Id,
    bot: Id,
    computer: Id,
    acting: Id,
    run: Id,
    approval: Id,
) -> serde_json::Value {
    serde_json::json!({
        "approval": approval,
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
        "cautions": ["not_undoable"],
    })
}

/// The data of an answer to an approval.
pub(super) fn approval_decided(run: Id, approval: Id, allow: bool, user: Id) -> serde_json::Value {
    serde_json::json!({
        "approval": approval,
        "run": run,
        "allow": allow,
        "lasting": false,
        "user": user,
    })
}

/// The data of a run's end.
fn run_finished(run: Id, status: &str) -> serde_json::Value {
    serde_json::json!({"run": run, "status": status})
}

/// Applies one event and keeps it, so a test can replay the record later.
fn apply_recorded(state: &mut impl ApplyEventTest, record: &mut Vec<Event>, event: Event) {
    state.apply_event_test(&event).unwrap();
    record.push(event);
}

/// A Space with one owner, one Bot, and its Chat with the owner.
fn bot_state(seq: i64) -> (ReplayState, Id, Id, Id) {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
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
            seq + 1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            seq + 2,
        ))
        .unwrap();

    // `State::apply` discards the temporary cold store, so seed the
    // ReplayState snapshot with the folder reservation the BotCreated event
    // writes; a full event replay then ends at the same cold state.
    let mut cold = ColdSnapshot::default();
    let bot_view = &state.bots[&bot];
    cold.bot_workspace_dir_reservations.insert(
        (
            bot_view.computer,
            bot_view.effective_workspace_dir().to_lowercase(),
        ),
        Some(bot_view.id),
    );
    (ReplayState::from_snapshot(state, cold), owner, bot, chat)
}

/// One memory write as the record keeps it.
#[allow(clippy::too_many_arguments)]
fn memory_added(
    memory: Id,
    bot: Id,
    kind: &str,
    scope: &str,
    scope_id: Option<Id>,
    author: Id,
    author_bot: bool,
    acting: Id,
    text: &str,
    replaces: &[Id],
) -> serde_json::Value {
    serde_json::json!({
        "memory": memory,
        "bot": bot,
        "kind": kind,
        "scope": scope,
        "scope_id": scope_id,
        "author": author,
        "author_bot": author_bot,
        "acting": acting,
        "source": Id::new(),
        "source_kind": "run",
        "text": text,
        "replaces": replaces,
    })
}

#[test]
fn a_plan_write_projects_and_reads_by_its_call() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    for (kind, seq) in [(EventKind::RunQueued, 4), (EventKind::RunStarted, 5)] {
        state
            .apply(&acted_event(
                kind,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    // Each reply asks for a plan write, and keeps the list it asked for so
    // the projection can check the write against it.
    let reply = |step: u32, call: &str, entries: serde_json::Value, refused: Option<&str>| {
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": step,
                "content": null,
                "calls": [{
                    "call": call,
                    "tool": "plan",
                    "arguments": {"entries": entries},
                    "refused": refused,
                }],
                "usage": null,
            }),
            6,
        )
    };
    state
        .apply(&reply(
            1,
            "call-1",
            serde_json::json!([
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "doing"},
            ]),
            None,
        ))
        .unwrap();
    state
        .apply(&reply(
            2,
            "call-2",
            serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            None,
        ))
        .unwrap();
    state
        .apply(&reply(2, "call-5", serde_json::json!([]), None))
        .unwrap();
    // A server's tool may share the name; its call is no record operation.
    let server = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "content": null,
                "calls": [{
                    "call": "call-3",
                    "tool": "plan",
                    "arguments": {"entries": []},
                    "refused": null,
                    "server": server,
                    "model_name": "mcp__docs__plan",
                }],
                "usage": null,
            }),
            7,
        ))
        .unwrap();
    // A refused call never wrote a plan, whatever its arguments name.
    state
        .apply(&reply(
            4,
            "call-6",
            serde_json::json!([]),
            Some("the tool is not offered"),
        ))
        .unwrap();
    // A call whose reply asks for one list, so a write that names another
    // is refused for the list alone and not for being a duplicate.
    state
        .apply(&reply(
            5,
            "call-8",
            serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            None,
        ))
        .unwrap();

    let plan = |step: u32, call: &str, entries: serde_json::Value| {
        acted_event(
            EventKind::RunPlanned,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": step,
                "call": call,
                "entries": entries,
            }),
            8,
        )
    };
    // The first write puts the whole list on the run.
    assert!(
        state
            .apply(&plan(
                1,
                "call-1",
                serde_json::json!([
                    {"title": "Read the receipts", "state": "done"},
                    {"title": "Buy the pass", "state": "doing"},
                ]),
            ))
            .is_ok()
    );
    let write = state.plan_write(run, 1, "call-1").expect("the call wrote");
    assert_eq!(write.len(), 2);
    assert_eq!(write[0].title, "Read the receipts");
    assert_eq!(
        state.runs.get(&run).unwrap().plan,
        write,
        "the run shows the plan it holds now"
    );
    // The Chat list carries the followed Run's progress, so a page that
    // opens later shows it without reading the Run.
    assert_eq!(
        state.chats.get(&chat).unwrap().plan,
        Some(PlanProgress { done: 1, total: 2 })
    );
    assert_eq!(state.plan_write(run, 1, "call-2"), None);

    // A later write replaces the whole list; the earlier one still
    // replays for its own call.
    assert!(
        state
            .apply(&plan(
                2,
                "call-2",
                serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            ))
            .is_ok()
    );
    assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);
    assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
    assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);

    // A write the call's arguments do not name, a write for a call owned
    // by a server, a write for a refused call, and a write for a step
    // whose reply never asked are all refused, and change nothing.
    for (step, call, entries) in [
        (
            5,
            "call-8",
            serde_json::json!([{"title": "Other", "state": "done"}]),
        ),
        (3, "call-3", serde_json::json!([])),
        (4, "call-6", serde_json::json!([])),
        (6, "call-7", serde_json::json!([])),
    ] {
        let before = state.runs.get(&run).unwrap().plan.clone();
        assert!(state.apply(&plan(step, call, entries)).is_err());
        assert_eq!(state.runs.get(&run).unwrap().plan, before);
    }
    assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);
    assert_eq!(state.plan_write(run, 3, "call-3"), None);
    assert_eq!(state.plan_write(run, 4, "call-6"), None);
    assert_eq!(
        state.plan_write(run, 5, "call-8"),
        None,
        "a write that names another list than its call asked for changes nothing"
    );

    // A duplicate changes neither the replay list nor the run's plan.
    assert!(
        state
            .apply(&plan(
                1,
                "call-1",
                serde_json::json!([
                    {"title": "Read the receipts", "state": "done"},
                    {"title": "Buy the pass", "state": "doing"},
                ]),
            ))
            .is_err()
    );
    assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
    assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);

    // An empty list clears the plan the run shows now.
    assert!(
        state
            .apply(&plan(2, "call-5", serde_json::json!([])))
            .is_ok()
    );
    assert!(state.run_record(run).unwrap().plan.is_empty());
    assert_eq!(state.chats.get(&chat).unwrap().plan, None);
    assert_eq!(state.plan_write(run, 2, "call-5"), Some([].as_slice()));

    // The run's Bot writes its plan, for the User the run acts for.
    let other = Id::new();
    let write = |author: Author, acting: Id| {
        acted_event(
            EventKind::RunPlanned,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 2,
                "call": "call-5",
                "entries": [],
            }),
            9,
        )
    };
    assert!(state.apply(&write(Author::User(owner), owner)).is_err());
    assert!(state.apply(&write(Author::Bot(other), other)).is_err());
    assert!(state.apply(&write(Author::Bot(bot), other)).is_err());

    // A plan belongs to a run the record holds.
    let missing = acted_event(
        EventKind::RunPlanned,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "call-1",
            "entries": [],
        }),
        10,
    );
    assert!(state.apply(&missing).is_err());

    // A finished run takes no plan write, and its per-call replay lists
    // are released while the run keeps the newest.
    let finished = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "reply": null, "usage": null}),
        11,
    );
    state.apply(&finished).unwrap();
    assert!(
        state
            .apply(&plan(2, "call-5", serde_json::json!([])))
            .is_err()
    );
    assert_eq!(
        state.plan_write(run, 2, "call-5"),
        None,
        "a finished run releases the per-call lists"
    );
    assert!(
        state.run_record(run).unwrap().plan.is_empty(),
        "the run keeps the plan `run_show` reads"
    );
    assert_eq!(state.chats.get(&chat).unwrap().plan, None);
}

#[test]
fn a_work_plan_summary_derives_the_current_and_next_steps() {
    let entries = vec![
        neha::record::PlanEntry {
            title: "Read the logs".to_owned(),
            state: neha::record::PlanState::Done,
            note: Some("found the cause".to_owned()),
        },
        neha::record::PlanEntry {
            title: "Ship the fix".to_owned(),
            state: neha::record::PlanState::Doing,
            note: None,
        },
        neha::record::PlanEntry {
            title: "Verify the deploy".to_owned(),
            state: neha::record::PlanState::Doing,
            note: None,
        },
        neha::record::PlanEntry {
            title: "Watch the dashboard".to_owned(),
            state: neha::record::PlanState::Pending,
            note: None,
        },
        neha::record::PlanEntry {
            title: "Write the report".to_owned(),
            state: neha::record::PlanState::Pending,
            note: None,
        },
    ];
    let plan = WorkPlan {
        entries,
        updated_at: Timestamp::UNIX_EPOCH,
        updated_by: Some(Id::new()),
    };
    let summary = WorkPlanSummary::from(&plan);
    assert_eq!(summary.done, 1);
    assert_eq!(summary.total, 5);
    assert_eq!(summary.doing_count, 2);
    assert_eq!(summary.current_title.as_deref(), Some("Ship the fix"));
    assert_eq!(summary.next_title.as_deref(), Some("Watch the dashboard"));
    assert_eq!(summary.updated_at, Timestamp::UNIX_EPOCH);
    assert_eq!(summary.progress(), Some(PlanProgress { done: 1, total: 5 }));

    let done = WorkPlan {
        entries: vec![neha::record::PlanEntry {
            title: "Done".to_owned(),
            state: neha::record::PlanState::Done,
            note: None,
        }],
        updated_at: Timestamp::UNIX_EPOCH,
        updated_by: None,
    };
    let summary = WorkPlanSummary::from(&done);
    assert_eq!(summary.doing_count, 0);
    assert_eq!(summary.current_title, None);
    assert_eq!(summary.next_title, None);
    assert_eq!(summary.progress(), Some(PlanProgress { done: 1, total: 1 }));

    let empty = WorkPlan {
        entries: Vec::new(),
        updated_at: Timestamp::UNIX_EPOCH,
        updated_by: None,
    };
    let summary = WorkPlanSummary::from(&empty);
    assert_eq!(summary.total, 0);
    assert_eq!(summary.progress(), None);
}

#[test]
fn a_work_plan_update_projects_on_a_chat_and_validates_its_call() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let command = Id::new();
    let message = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            4,
        ))
        .unwrap();
    for (kind, seq) in [(EventKind::RunQueued, 5), (EventKind::RunStarted, 6)] {
        state
            .apply(&acted_event(
                kind,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                }),
                seq,
            ))
            .unwrap();
    }
    let entries = serde_json::json!([
        {"title": "Read the logs", "state": "done", "note": "found the cause"},
        {"title": "Ship the fix", "state": "doing"},
        {"title": "Watch the deploy", "state": "pending"},
    ]);
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "plan-call",
                    "tool": "plan",
                    "arguments": {"entries": entries},
                }],
                "usage": null,
            }),
            7,
        ))
        .unwrap();
    let write = |author: Author, acting: Option<Id>, chat_id: Id, entries: serde_json::Value| {
        let mut event = event(
            EventKind::PlanUpdated,
            author,
            serde_json::json!({
                "chat": chat_id,
                "run": run,
                "step": 1,
                "call": "plan-call",
                "entries": entries,
            }),
            8,
        );
        event.acting = acting;
        event
    };
    // A write is authored by the Run's Bot for the Run's acting User, on its
    // own Chat, and answers the list its recorded call asked for.
    assert!(
        state
            .apply(&write(
                Author::Bot(Id::new()),
                Some(owner),
                chat,
                entries.clone()
            ))
            .is_err()
    );
    assert!(
        state
            .apply(&write(
                Author::Bot(bot),
                Some(Id::new()),
                chat,
                entries.clone()
            ))
            .is_err()
    );
    assert!(
        state
            .apply(&write(Author::Bot(bot), None, chat, entries.clone()))
            .is_err()
    );
    assert!(
        state
            .apply(&write(
                Author::Bot(bot),
                Some(owner),
                Id::new(),
                entries.clone()
            ))
            .is_err()
    );
    assert!(
        state
            .apply(&write(
                Author::Bot(bot),
                Some(owner),
                chat,
                serde_json::json!([]),
            ))
            .is_err()
    );
    state
        .apply(&write(Author::Bot(bot), Some(owner), chat, entries.clone()))
        .unwrap();
    let parsed: Vec<neha::record::PlanEntry> = serde_json::from_value(entries.clone()).unwrap();
    let view = state.chats.get(&chat).unwrap();
    assert_eq!(view.work_plan.as_ref().unwrap().entries, parsed);
    assert_eq!(view.work_plan.as_ref().unwrap().updated_by, None);
    assert_eq!(
        view.work_plan_summary,
        Some(WorkPlanSummary::from(view.work_plan.as_ref().unwrap()))
    );
    assert_eq!(view.plan, Some(PlanProgress { done: 1, total: 3 }));
    assert_eq!(
        state.plan_write(run, 1, "plan-call"),
        Some(parsed.as_slice())
    );
    // The same call is recorded once.
    assert!(
        state
            .apply(&write(Author::Bot(bot), Some(owner), chat, entries.clone()))
            .is_err()
    );

    // A User clear is refused while a Run is active and names no acting User.
    let clear = |acting: Option<Id>| {
        let mut event = event(
            EventKind::PlanUpdated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "entries": []}),
            9,
        );
        event.acting = acting;
        event
    };
    assert!(state.apply(&clear(Some(owner))).is_err());
    assert!(state.apply(&clear(None)).is_err());
    assert_eq!(
        state.chats[&chat].work_plan.as_ref().unwrap().entries,
        parsed
    );

    // Once the Run ends, the User clears the surface and the legacy progress
    // view follows the cleared plan.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "status": "succeeded",
                "reply": null,
                "usage": null,
            }),
            10,
        ))
        .unwrap();
    assert!(
        state
            .apply(&write(Author::Bot(bot), Some(owner), chat, entries))
            .is_err(),
        "a finished Run cannot write a plan"
    );
    state.apply(&clear(None)).unwrap();
    assert!(state.chats[&chat].work_plan.is_none());
    assert!(state.chats[&chat].work_plan_summary.is_none());
    assert!(state.chats[&chat].plan.is_none());
}

#[test]
fn a_work_plan_update_projects_on_a_thread_and_clears_after_the_run() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let group = Id::new();
    let root = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": root, "chat": group, "text": "start"}),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            7,
        ))
        .unwrap();
    let run = Id::new();
    let command = Id::new();
    for (kind, seq) in [(EventKind::RunQueued, 8), (EventKind::RunStarted, 9)] {
        state
            .apply(&acted_event(
                kind,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
                seq,
            ))
            .unwrap();
    }
    let entries = serde_json::json!([
        {"title": "Read the logs", "state": "done", "note": "found the cause"},
        {"title": "Ship the fix", "state": "doing"},
    ]);
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "plan-call",
                    "tool": "plan",
                    "arguments": {"entries": entries},
                }],
                "usage": null,
            }),
            10,
        ))
        .unwrap();
    let parsed: Vec<neha::record::PlanEntry> = serde_json::from_value(entries.clone()).unwrap();
    state
        .apply(&acted_event(
            EventKind::PlanUpdated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "chat": group,
                "thread": root,
                "run": run,
                "step": 1,
                "call": "plan-call",
                "entries": entries,
            }),
            11,
        ))
        .unwrap();
    let snapshot = state.cold_snapshot();
    let thread = &snapshot.group_threads[&group][&root];
    let plan = thread
        .work_plan
        .as_ref()
        .expect("the Thread holds its plan");
    assert_eq!(plan.entries, parsed);
    assert_eq!(plan.updated_by, Some(bot));
    assert_eq!(thread.work_plan_summary, Some(WorkPlanSummary::from(plan)));
    // A Thread surface keeps the plan even though the 1:1 Chat is untouched.
    assert!(state.chats[&chat].work_plan.is_none());

    // A clear cannot race the active Run and must name the Thread's surface.
    let clear = |thread_id: Id, seq: i64| {
        event(
            EventKind::PlanUpdated,
            Author::User(owner),
            serde_json::json!({"chat": group, "thread": thread_id, "entries": []}),
            seq,
        )
    };
    assert!(state.apply(&clear(root, 12)).is_err());
    assert!(state.apply(&clear(Id::new(), 12)).is_err());

    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "status": "succeeded",
                "reply": null,
                "usage": null,
            }),
            14,
        ))
        .unwrap();
    state.apply(&clear(root, 15)).unwrap();
    let snapshot = state.cold_snapshot();
    let thread = &snapshot.group_threads[&group][&root];
    assert!(thread.work_plan.is_none());
    assert!(thread.work_plan_summary.is_none());
}

#[test]
fn a_user_plan_clear_refuses_a_task_bound_thread_and_an_unknown_user() {
    let (mut state, owner, _bot, chat) = bot_state(1);
    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": root, "chat": group, "text": "work item"}),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::TaskCreated,
            Author::User(owner),
            serde_json::json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": "ready",
            }),
            7,
        ))
        .unwrap();

    // A clear must be authored by an existing User.
    let error = state
        .apply(&event(
            EventKind::PlanUpdated,
            Author::User(Id::new()),
            serde_json::json!({"chat": chat, "entries": []}),
            8,
        ))
        .unwrap_err();
    assert_eq!(error, "a plan clear is written by the User");
    state
        .apply(&event(
            EventKind::PlanUpdated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "entries": []}),
            9,
        ))
        .unwrap();

    // A Thread bound to a Task follows the Task's lifecycle instead.
    let error = state
        .apply(&event(
            EventKind::PlanUpdated,
            Author::User(owner),
            serde_json::json!({"chat": group, "thread": root, "entries": []}),
            10,
        ))
        .unwrap_err();
    assert_eq!(error, "a plan clear cannot clear a Task-bound Thread");
}

/// One Model entry of a Provider event, in the shape a record written
/// before Models carried a thinking mapping holds.
fn legacy_model(
    id: Id,
    name: &str,
    thinks: bool,
    levels: serde_json::Value,
    context_limit: u32,
) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "context_limit": context_limit,
        "max_output": 100,
        "reads_images": false,
        "thinks": thinks,
        "thinking_levels": levels,
    })
}

/// Asserts the view of a Model replayed from a record before `off` existed.
fn assert_legacy_thinking(state: &State, model: Id, expected: &[neha::surface::ThinkingLevel]) {
    let view = state.models.get(&model).expect("the replayed Model");
    assert_eq!(view.accepted_thinking(), expected, "accepted levels");
    assert_eq!(
        view.thinking_levels,
        {
            let mut old: Vec<neha::surface::ThinkingLevel> = expected
                .iter()
                .copied()
                .filter(|level| *level != neha::surface::ThinkingLevel::Off)
                .collect();
            if old.len() == super::LEGACY_THINKING_LEVELS.len() {
                old.clear();
            }
            old
        },
        "the older reader's level list"
    );
    if expected.is_empty() {
        assert!(!view.thinks);
        assert_eq!(view.thinking, None);
    } else {
        let thinking = view.thinking.as_ref().expect("a materialized mapping");
        assert!(!thinking.accepts(neha::surface::ThinkingLevel::Off));
    }
}

#[test]
fn a_replayed_provider_added_event_keeps_its_legacy_thinking_levels() {
    use neha::surface::{ThinkingApi, ThinkingLevel};

    let owner = Id::new();
    let provider = Id::new();
    let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    state
            .apply(&event(
                EventKind::ProviderAdded,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:9000/v1",
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 1000),
                        legacy_model(every, "every", true, serde_json::json!([]), 1000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 1000),
                    ],
                    "default_model": restricted,
                }),
                1,
            ))
            .unwrap();

    // A list means exactly those levels; a thinking Model that lists none
    // means the five levels of its time, never `off`.
    assert_legacy_thinking(
        &state,
        restricted,
        &[ThinkingLevel::Low, ThinkingLevel::High],
    );
    assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
    assert_legacy_thinking(&state, plain, &[]);
    let restricted_view = &state.models[&restricted];
    assert_eq!(
        restricted_view
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Low),
        Some(Some(&ThinkingApi::Text("low".to_owned()))),
        "a materialized level sends the protocol's default value"
    );
    let every_view = &state.models[&every];
    assert_eq!(
        every_view
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Text("max".to_owned())))
    );
}

#[test]
fn a_replayed_provider_update_keeps_its_name_and_enabled_state() {
    let owner = Id::new();
    let provider = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [],
                "default_model": null,
            }),
            1,
        ))
        .unwrap();
    assert_eq!(state.providers[&provider].name, None);
    assert_eq!(
        state.providers[&provider].enabled, None,
        "a connected Provider starts enabled"
    );

    state
        .apply(&event(
            EventKind::ProviderUpdated,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "name": "Atlas",
                "enabled": false,
                "base_url": "http://127.0.0.1:9000/v2",
                "protocol": "openai_responses",
                "metadata_vendor": "openai",
            }),
            2,
        ))
        .unwrap();
    let updated = &state.providers[&provider];
    assert_eq!(updated.name.as_deref(), Some("Atlas"));
    assert_eq!(updated.enabled, Some(false));
    assert_eq!(updated.base_url, "http://127.0.0.1:9000/v2");
    assert_eq!(updated.protocol, "openai_responses");
    assert_eq!(updated.metadata_vendor.as_deref(), Some("openai"));

    // A field the event omits keeps its value; an empty name clears the name.
    state
        .apply(&event(
            EventKind::ProviderUpdated,
            Author::User(owner),
            serde_json::json!({"provider": provider, "name": "", "enabled": true}),
            3,
        ))
        .unwrap();
    let cleared = &state.providers[&provider];
    assert_eq!(cleared.name, None);
    assert_eq!(cleared.enabled, None);
    assert_eq!(
        cleared.base_url, "http://127.0.0.1:9000/v2",
        "an omitted address keeps its value"
    );

    // A replay cannot apply an update to a Provider the record never added.
    assert!(
        state
            .apply(&event(
                EventKind::ProviderUpdated,
                Author::User(owner),
                serde_json::json!({"provider": Id::new(), "enabled": false}),
                4,
            ))
            .is_err()
    );
}

/// A Space with an owner, a Bot, its Computer, and the owner's Chat.
///
/// The owner is a joined User as well, so an event that names the owner of
/// a Vault entry can project.
pub(super) fn vault_state() -> (ReplayState, Id, Id, Id) {
    let (mut state, owner, bot, chat) = bot_state(1);
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();

    (state, owner, bot, chat)
}

/// The same Space, with its complete cold projection ready for cold events.
pub(super) fn replay_vault_state() -> (ReplayState, Id, Id, Id) {
    vault_state()
}

/// Queues one run of a known Bot and Chat.
pub(super) fn queue_run(
    state: &mut impl ApplyEventTest,
    owner: Id,
    bot: Id,
    chat: Id,
    run: Id,
    seq: i64,
) {
    state
        .apply_event_test(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            seq,
        ))
        .unwrap();
}

#[test]
fn attendance_is_derived_from_the_source_message_author() {
    let (state, owner, bot, chat) = vault_state();
    let mut state = state;
    let run = Id::new();
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "start",
                "run": run,
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            }),
            5,
        ))
        .unwrap();
    assert!(state.attended(&state.runs[&run]));
    assert!(
        state
            .cold_snapshot()
            .messages
            .iter()
            .any(|view| view.id == message)
    );

    // A hydrated Hot state records the attended Run without its source
    // Message history; the attended set alone decides.
    let mut replayed = state.cold_snapshot();
    replayed.messages = crate::state::MessageLog::default();
    let mut hot = state.hot().clone();
    hot.attended_runs.clear();
    let state = ReplayState::from_snapshot(hot, replayed);
    hot = state.hot().clone();
    hot.attended_runs.insert(run);
    assert!(
        ReplayState::from_snapshot(hot.clone(), ColdSnapshot::default())
            .attended(&state.runs[&run])
    );
    hot.attended_runs.clear();
    assert!(!ReplayState::from_snapshot(hot, ColdSnapshot::default()).attended(&state.runs[&run]));
}

#[test]
fn a_question_answer_message_must_belong_to_the_acting_user() {
    let (mut state, owner, bot, chat) = vault_state();
    let other = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(other),
            serde_json::json!({"display_name": "Other", "is_admin": false}),
            1,
        ))
        .unwrap();
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 2);
    let question = Id::new();
    let card_message = Id::new();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": card_message,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": card_message,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-1-0",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
            4,
        ))
        .unwrap();
    let answer = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(other),
            serde_json::json!({
                "message": answer,
                "chat": chat,
                "text": "Not the acting User",
                "run": run,
            }),
            5,
        ))
        .unwrap();
    let decided = serde_json::json!({
        "question": question,
        "run": run,
        "user": owner,
        "message": answer,
        "decision": {"kind": "answered", "text": "Not the acting User"},
    });
    assert!(
        state
            .apply(&acted_event(
                EventKind::QuestionDecided,
                Author::User(owner),
                owner,
                decided,
                6,
            ))
            .is_err(),
        "the projection refuses another User's answer Message"
    );
}

/// Requests one Question with `input` and applies one `decision` to it.
fn decide_question(
    input: serde_json::Value,
    decision: serde_json::Value,
) -> Result<Option<neha::record::QuestionDecision>, String> {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let question = Id::new();
    let card = Id::new();
    let seq = start_run(&mut state, bot, owner, chat, run, 4);
    state.apply(&acted_event(
        EventKind::MessageAdded,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "message": card,
            "chat": chat,
            "text": "Question",
            "run": run,
            "card": {"kind": "question", "question": question, "input": input},
        }),
        seq,
    ))?;
    state.apply(&acted_event(
        EventKind::QuestionRequested,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "question": question,
            "message": card,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "question",
            "input": input,
        }),
        seq + 1,
    ))?;
    let answer = Id::new();
    state.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({
            "message": answer,
            "chat": chat,
            "text": "Answer",
            "run": run,
        }),
        seq + 2,
    ))?;
    state.apply(&acted_event(
        EventKind::QuestionDecided,
        Author::User(owner),
        owner,
        serde_json::json!({
            "question": question,
            "run": run,
            "user": owner,
            "message": answer,
            "decision": decision,
        }),
        seq + 3,
    ))?;
    Ok(state
        .question(question)
        .and_then(|view| view.decision.clone()))
}

#[test]
fn a_question_decision_is_validated_against_its_input() {
    use neha::record::{QuestionDecision, QuestionFieldAnswer};

    let single = serde_json::json!({
        "text": "Which environment?",
        "options": ["Staging", "Production"],
    });
    assert_eq!(
        decide_question(
            single.clone(),
            serde_json::json!({"kind": "answered", "text": "Staging", "option": 0}),
        )
        .unwrap(),
        Some(QuestionDecision::Answered {
            text: "Staging".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        })
    );
    assert!(
        decide_question(
            single.clone(),
            serde_json::json!({"kind": "answered", "text": "Production", "option": 5}),
        )
        .is_err()
    );
    assert!(
        decide_question(
            single,
            serde_json::json!({"kind": "answered", "text": "Both", "options": [0, 1]}),
        )
        .is_err()
    );

    let multi = serde_json::json!({
        "text": "Which checks?",
        "options": ["Lint", "Tests", "Build"],
        "multi": true,
    });
    assert_eq!(
        decide_question(
            multi.clone(),
            serde_json::json!({"kind": "answered", "text": "Lint, Build", "options": [0, 2]}),
        )
        .unwrap(),
        Some(QuestionDecision::Answered {
            text: "Lint, Build".to_owned(),
            option: None,
            options: Some(vec![0, 2]),
            answers: None,
        })
    );
    // A note alone is a valid answer to a multi-select Question.
    assert!(
        decide_question(
            multi.clone(),
            serde_json::json!({"kind": "answered", "text": "Only a note"}),
        )
        .is_ok()
    );
    for bad in [
        serde_json::json!({"kind": "answered", "text": "Lint", "option": 0}),
        serde_json::json!({"kind": "answered", "text": "Lint", "options": []}),
        serde_json::json!({"kind": "answered", "text": "Lint", "options": [0, 0]}),
        serde_json::json!({"kind": "answered", "text": "Out", "options": [3]}),
    ] {
        assert!(decide_question(multi.clone(), bad).is_err());
    }

    let form = serde_json::json!({
        "text": "Which settings?",
        "fields": [
            {"id": "env", "label": "Environment", "kind": "choice", "options": ["Staging", "Production"]},
            {"id": "note", "label": "Note", "kind": "text"}
        ],
    });
    // A partial form answer is accepted with only the answered field.
    assert_eq!(
        decide_question(
            form.clone(),
            serde_json::json!({
                "kind": "answered",
                "text": "Environment: Production",
                "answers": [{"id": "env", "option": 1}],
            }),
        )
        .unwrap(),
        Some(QuestionDecision::Answered {
            text: "Environment: Production".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                id: "env".to_owned(),
                option: Some(1),
                options: None,
                text: None,
                boolean: None,
            }]),
        })
    );
    // An older client's text-only answer is accepted too.
    assert!(
        decide_question(
            form.clone(),
            serde_json::json!({"kind": "answered", "text": "Environment: Staging"}),
        )
        .is_ok()
    );
    for bad in [
        serde_json::json!({"kind": "answered", "text": "x", "answers": []}),
        serde_json::json!({
            "kind": "answered",
            "text": "x",
            "answers": [{"id": "env", "option": 0}, {"id": "env", "option": 1}],
        }),
        serde_json::json!({
            "kind": "answered",
            "text": "x",
            "answers": [{"id": "missing", "option": 0}],
        }),
        serde_json::json!({
            "kind": "answered",
            "text": "x",
            "answers": [{"id": "env", "option": 2}],
        }),
        serde_json::json!({
            "kind": "answered",
            "text": "x",
            "answers": [{"id": "env", "option": 0, "text": "extra"}],
        }),
        serde_json::json!({
            "kind": "answered",
            "text": "x",
            "answers": [{"id": "note", "text": "  "}],
        }),
        serde_json::json!({"kind": "answered", "text": "x", "option": 0}),
    ] {
        assert!(decide_question(form.clone(), bad).is_err());
    }

    // A mixed form and option input is refused when the request is decoded.
    assert!(
        decide_question(
            serde_json::json!({
                "text": "Mixed",
                "options": ["A", "B"],
                "fields": [
                    {"id": "a", "label": "A", "kind": "text"},
                    {"id": "b", "label": "B", "kind": "text"}
                ],
            }),
            serde_json::json!({"kind": "skipped"}),
        )
        .is_err()
    );
}

/// One credential request as the record keeps it.
#[allow(clippy::too_many_arguments)]
pub(super) fn vault_requested(
    request: Id,
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    name: &str,
    replace: Option<Id>,
) -> serde_json::Value {
    serde_json::json!({
        "request": request,
        "run": run,
        "chat": chat,
        "bot": bot,
        "acting": acting,
        "step": 1,
        "index": 0,
        "call": "call-1",
        "kind": "secret",
        "name": name,
        "label": "Site API key",
        "purpose": "Use it to call the site.",
        "replace": replace,
    })
}

/// One saved entry as the record keeps it.
pub(super) fn vault_saved(
    entry: Id,
    owner: Id,
    name: &str,
    bots: VaultBots,
    request: Option<Id>,
    replaced: Option<Id>,
) -> serde_json::Value {
    serde_json::json!({
        "entry": entry,
        "owner": owner,
        "kind": "secret",
        "name": name,
        "label": "Site API key",
        "hint": "Use it to call the site.",
        "bots": bots,
        "request": request,
        "replaced": replaced,
    })
}

#[test]
fn a_replayed_models_updated_event_keeps_its_legacy_thinking_levels() {
    use neha::surface::ThinkingLevel;

    let owner = Id::new();
    let provider = Id::new();
    let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "anthropic_messages",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [],
                "default_model": null,
            }),
            1,
        ))
        .unwrap();

    state
            .apply(&event(
                EventKind::ProviderModelsUpdated,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 2000),
                        legacy_model(every, "every", true, serde_json::json!([]), 2000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 2000),
                    ],
                    "default_model": null,
                }),
                2,
            ))
            .unwrap();

    assert_eq!(
        state.models[&restricted].context_limit, 2000,
        "the update's Model fields are applied"
    );
    assert_legacy_thinking(
        &state,
        restricted,
        &[ThinkingLevel::Low, ThinkingLevel::High],
    );
    assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
    assert_legacy_thinking(&state, plain, &[]);
    // The Provider's recorded protocol decides the values.
    assert_eq!(
        state.models[&restricted]
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Low),
        Some(Some(&neha::surface::ThinkingApi::Tokens(2048)))
    );
}

/// One edit of an entry as the record keeps it.
///
/// A replacement names the sealed generation it activates; a metadata edit
/// names none, so the wire omits the key.
fn vault_updated(
    entry: Id,
    owner: Id,
    label: &str,
    hint: &str,
    bots: VaultBots,
    value_replaced: bool,
    sealed: Option<Id>,
) -> serde_json::Value {
    let mut data = serde_json::json!({
        "entry": entry,
        "owner": owner,
        "label": label,
        "hint": hint,
        "bots": bots,
        "value_replaced": value_replaced,
    });
    if let Some(sealed) = sealed {
        data["sealed"] = serde_json::json!(sealed);
    }
    data
}

/// Queues and starts one run of an existing Bot, returning the next seq.
fn start_run(
    state: &mut impl ApplyEventTest,
    bot: Id,
    owner: Id,
    chat: Id,
    run: Id,
    seq: i64,
) -> i64 {
    apply_run(
        state,
        EventKind::RunQueued,
        bot,
        owner,
        run_data(chat, bot, run),
        seq,
    );
    apply_run(
        state,
        EventKind::RunStarted,
        bot,
        owner,
        run_data(chat, bot, run),
        seq + 1,
    );
    seq + 2
}

/// Applies the Computer, Bot, and Chat a run needs, and records them.
fn bot_chat_recorded(
    state: &mut impl ApplyEventTest,
    record: &mut Vec<Event>,
    owner: Id,
    bot: Id,
    chat: Id,
    computer: Id,
) {
    let user = Author::User(owner);
    apply_recorded(
        state,
        record,
        event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply_recorded(
        state,
        record,
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
    );
    apply_recorded(
        state,
        record,
        event(
            EventKind::ChatCreated,
            user,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
}

#[test]
fn a_resumed_run_takes_a_later_approval_and_a_later_wait_when_it_replays() {
    let owner = Id::new();
    let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
    let mut record = Vec::new();
    let mut state = ReplayState::default();
    bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            6,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            7,
        ),
    );
    let approval = Id::new();
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            approval_requested(chat, bot, computer, owner, run, approval),
            8,
        ),
    );
    assert_eq!(
        state.runs[&run].status,
        RunStatus::Waiting,
        "a resumed run takes a later approval"
    );
    assert_eq!(state.runs[&run].approval, Some(approval));
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(run, approval, true, owner),
            9,
        ),
    );
    // A second wait later in the same run replays too.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            10,
        ),
    );
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);

    let mut replayed = ReplayState::default();
    for stored in &record {
        replayed.apply(stored).expect("the resumed run replays");
    }
    assert_eq!(replayed.runs[&run].status, RunStatus::Waiting);
    assert_eq!(
        replayed.runs[&run].waiting.as_ref().map(|wait| wait.reason),
        Some(RunWaitReason::Control)
    );
    assert_eq!(replayed.runs[&run].approval, None);
}

#[test]
fn a_release_resumes_only_the_control_waits_of_its_own_screen() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let (other_computer, other_bot, other_chat) = (Id::new(), Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other_computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/other",
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": other_bot,
                "owner": owner,
                "name": "Scout",
                "computer": other_computer,
                "chat": other_chat,
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
            6,
        ))
        .unwrap();
    let mut next = start_run(&mut state, bot, owner, chat, first, 7);
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        bot,
        owner,
        serde_json::json!({"run": first, "reason": "control"}),
        next,
    );
    next = start_run(&mut state, bot, owner, chat, second, next + 1);
    let request = Id::new();
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        bot,
        owner,
        serde_json::json!({
            "run": second,
            "reason": "control_request",
            "text": "Sign in.",
            "request": request,
        }),
        next,
    );
    next = start_run(&mut state, other_bot, owner, other_chat, third, next + 1);
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        other_bot,
        owner,
        serde_json::json!({"run": third, "reason": "control"}),
        next,
    );

    // A release of one Bot's screen resumes only that screen's waits for
    // control: an unanswered takeover and another Computer's run stay.
    let waiting = state.runs_waiting_for_control(computer, bot);
    assert_eq!(
        waiting.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![first]
    );
    assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
    assert_eq!(
        state
            .runs_waiting_for_control(other_computer, other_bot)
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        vec![third]
    );
    assert!(
        state
            .runs_waiting_for_control(computer, other_bot)
            .is_empty(),
        "a Bot's run on another Computer is not on this screen"
    );
}

#[test]
fn an_accepted_takeover_waits_for_the_claim_and_then_for_the_screen() {
    let owner = Id::new();
    let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
    let request = Id::new();
    let mut record = Vec::new();
    let mut state = State::default();
    bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "request": request,
            }),
            6,
        ),
    );
    // Accepting records the answer and keeps the request answerable.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "answer": "take_control",
                "request": request,
            }),
            7,
        ),
    );
    let wait = state.runs[&run].waiting.clone().unwrap();
    assert_eq!(wait.reason, RunWaitReason::ControlRequest);
    assert_eq!(wait.answer, Some(ControlAnswer::TakeControl));
    assert_eq!(wait.request, Some(request));
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert_eq!(
        state
            .accepted_takeovers(computer, bot, owner)
            .iter()
            .map(|waiting| waiting.id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    // The claim takes the screen: the request becomes a wait for control.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "answer": "take_control",
                "request": request,
            }),
            8,
        ),
    );
    let wait = state.runs[&run].waiting.clone().unwrap();
    assert_eq!(wait.reason, RunWaitReason::Control);
    assert_eq!(wait.answer, Some(ControlAnswer::TakeControl));
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
    assert_eq!(
        state
            .runs_waiting_for_control(computer, bot)
            .iter()
            .map(|waiting| waiting.id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    // The release resumes the run as the accepted takeover it was.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request_accepted",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            9,
        ),
    );
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Running);
    assert!(view.waiting.is_none());
    assert!(state.is_recovering(view));
    assert!(state.is_handoff_resume(run));
    assert!(state.runs_waiting_for_control(computer, bot).is_empty());
    // Every one of those events replays: a restart reads the same state.
    let mut replayed = State::default();
    for stored in &record {
        replayed.apply(stored).expect("the waits replay");
    }
    assert_eq!(replayed.runs[&run].status, RunStatus::Running);
    assert!(replayed.runs[&run].waiting.is_none());
    assert!(replayed.is_handoff_resume(run));
}

#[test]
fn only_a_recorded_screenshot_of_the_built_in_tool_clears_the_handoff_guard() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            7,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run));

    // A screenshot that only started does not clear the guard.
    let action = Id::new();
    let started = |action: Id, tool: &str, server: Option<Id>| {
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": server,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            8,
        )
    };
    state.apply(&started(action, "screenshot", None)).unwrap();
    assert!(
        state.is_handoff_resume(run),
        "a started action is not an observation"
    );

    // A failed screenshot does not clear it, even beside a picture.
    let finished = |action: Id, tool: &str, status: &str, image: Option<&str>| {
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": null,
                "status": status,
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": image,
            }),
            9,
        )
    };
    state
        .apply(&finished(action, "screenshot", "failed", Some("digest")))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "a failed screenshot is no observation"
    );

    // A screenshot of the built-in tool with its picture is the
    // observation, but the reply that made it is still running: the guard
    // lasts the whole step.
    assert!(
        !state.observed_after_handoff(run),
        "the failed screenshot is no observation either"
    );
    state
        .apply(&finished(action, "screenshot", "succeeded", Some("digest")))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "the observation does not end the step's guard"
    );
    assert!(
        state.observed_after_handoff(run),
        "the picture recorded after the resume is the observation"
    );
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
            10,
        ))
        .unwrap();
    assert!(
        !state.is_handoff_resume(run),
        "the completed step clears the guard"
    );
    assert!(
        !state.observed_after_handoff(run),
        "the step's own record clears the observation too"
    );
}

#[test]
fn a_reply_recorded_before_the_handoff_is_the_one_the_resume_skips() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, data) in [
        (4, EventKind::RunQueued, run_data(chat, bot, run)),
        (5, EventKind::RunStarted, run_data(chat, bot, run)),
        (
            6,
            EventKind::RunReply,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                "usage": null,
            }),
        ),
        (
            7,
            EventKind::RunWaiting,
            serde_json::json!({"run": run, "reason": "control"}),
        ),
        (
            8,
            EventKind::RunResumed,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
            .unwrap();
    }
    assert!(
        state.is_pre_handoff_reply(run, 1),
        "the reply the run stood aside in was made before the handoff"
    );

    // The Model's next decision is made after the handoff: its reply is
    // not skipped wholesale, and the observation guard decides what it
    // may run.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                "usage": null,
            }),
            9,
        ))
        .unwrap();
    assert!(!state.is_pre_handoff_reply(run, 2));
    // A run with no guard has no pre-handoff reply either.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1, "skipped": []}),
            10,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run), "no observation yet");
}

#[test]
fn a_skipped_approval_call_is_no_longer_resumable() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let approval = Id::new();
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, author, data) in [
        (
            4,
            EventKind::RunQueued,
            Author::Bot(bot),
            run_data(chat, bot, run),
        ),
        (
            5,
            EventKind::RunStarted,
            Author::Bot(bot),
            run_data(chat, bot, run),
        ),
        (
            6,
            EventKind::RunReply,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                "usage": null,
            }),
        ),
        (
            7,
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            approval_requested(chat, bot, computer, owner, run, approval),
        ),
        (
            8,
            EventKind::ApprovalDecided,
            Author::User(owner),
            serde_json::json!({
                "approval": approval,
                "run": run,
                "allow": true,
                "lasting": false,
                "user": owner,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, author, owner, data, seq))
            .unwrap();
    }
    assert!(
        state.is_resumable(&state.runs[&run]),
        "the answer resumes it"
    );

    // The User took the screen before the approved call started: the wait
    // records the call as skipped, and the answer no longer selects the
    // approval path.
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "skipped": [{
                    "call": "call-1",
                    "text": "the screen was handed to the User, so it did not run",
                    "index": 0,
                }],
            }),
            9,
        ))
        .unwrap();
    assert!(state.runs[&run].actions.is_empty());
    assert!(
        !state.is_resumable(&state.runs[&run]),
        "an answer the run stood aside under is consumed"
    );

    // The release resumes the run through the handoff: the wait's interim
    // list still keeps the answer consumed.
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            10,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert!(!state.is_resumable(&state.runs[&run]));

    // The step then completes with the skip in its own record: a later
    // start reads the answer as consumed from the step, not the wait.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "tool_calls": 1,
                "skipped": [{
                    "call": "call-1",
                    "text": "the screen was handed to the User, so it did not run",
                    "index": 0,
                }],
            }),
            11,
        ))
        .unwrap();
    assert!(
        state.wait_skips.is_empty(),
        "the step replaced the interim list"
    );
    assert!(
        !state.is_resumable(&state.runs[&run]),
        "the completed step keeps the approval consumed"
    );

    // A new approval in the next step is still eligible: the consumed one
    // does not cover a decision the run makes after its step completed.
    let next_approval = Id::new();
    let next_action = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                "usage": null,
            }),
            12,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "approval": next_approval,
                "run": run,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": owner,
                "action": next_action,
                "index": 0,
                "step": 2,
                "call": "call-2",
                "tool": "shell",
                "arguments": {"command": "b"},
                "summary": "shell: b",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "undoable": "no",
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(run, next_approval, true, owner),
            14,
        ))
        .unwrap();
    assert!(
        state.is_resumable(&state.runs[&run]),
        "a genuinely new approval resumes the run"
    );
}

#[test]
fn a_screenshot_without_a_picture_or_from_a_server_leaves_the_guard_on() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, data) in [
        (4, EventKind::RunQueued, run_data(chat, bot, run)),
        (5, EventKind::RunStarted, run_data(chat, bot, run)),
        (
            6,
            EventKind::RunWaiting,
            serde_json::json!({"run": run, "reason": "control"}),
        ),
        (
            7,
            EventKind::RunResumed,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
            .unwrap();
    }
    let action = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            8,
        ))
        .unwrap();
    // A failed screenshot is no observation, even though the tool is the
    // built-in one.
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "status": "failed",
                "output": "the screen was not captured",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            9,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run) && !state.observed_after_handoff(run),
        "a failed screenshot observes nothing"
    );

    // A server's tool that shares the built-in name clears nothing.
    let server_action = Id::new();
    let server = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": server_action,
                "tool": "screenshot",
                "server": server,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": server_action,
                "tool": "screenshot",
                "server": server,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
            }),
            11,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run) && !state.observed_after_handoff(run),
        "only the built-in screenshot is an observation"
    );

    // A step that completed without one keeps the guard for the next step.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 2}),
            12,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run) && !state.observed_after_handoff(run),
        "a step with no observation does not clear the guard"
    );

    // A later step's successful screenshot whose pixels matched the previous
    // picture returns text only; it is still a fresh look and clears the
    // guard once that step completes.
    let observing = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": observing,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": observing,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "Screen unchanged since previous screenshot; coordinates remain valid.",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            14,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run) && state.observed_after_handoff(run),
        "an unchanged text-only screenshot is still an observation"
    );
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 2, "tool_calls": 1}),
            15,
        ))
        .unwrap();
    assert!(!state.is_handoff_resume(run));
}

#[test]
fn run_usage_counts_each_billed_model_call_once() {
    let run = Id::new();
    let mut state = State::default();
    let first = neha::usage::Usage {
        uncached_input: 10,
        output: 2,
        ..neha::usage::Usage::default()
    };
    let duplicate = neha::usage::Usage {
        uncached_input: 999,
        output: 999,
        ..neha::usage::Usage::default()
    };
    let second = neha::usage::Usage {
        uncached_input: 20,
        output: 3,
        ..neha::usage::Usage::default()
    };
    let failed_stream = neha::usage::Usage {
        uncached_input: 40,
        output: 12,
        ..neha::usage::Usage::default()
    };
    state.record_run_reply_usage(run, 1, Some(first));
    state.record_run_step_usage(run, 1, Some(first));
    state.record_run_reply_usage(run, 1, Some(duplicate));
    state.record_run_step_usage(run, 2, Some(second));
    state.record_run_finished_usage(run, Some(first + duplicate + second + failed_stream));

    assert_eq!(
        state.run_usage(run),
        first + duplicate + second + failed_stream
    );
}

/// Adds a Chat, a User's Message, and a queued-then-started Run.
fn a_working_run(state: &mut ReplayState, owner: Id, bot: Id, chat: Id, seq: i64) -> (Id, Id) {
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            chat_created(chat, owner, bot),
            seq,
        ))
        .unwrap();
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": chat, "text": "first"}),
            seq + 1,
        ))
        .unwrap();
    let run = Id::new();
    let command = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
            seq + 2,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
            seq + 3,
        ))
        .unwrap();
    (run, message)
}

#[test]
fn a_steer_binds_to_its_working_run_and_only_its_acting_user() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    let (run, _) = a_working_run(&mut state, owner, bot, chat, 4);
    let steer_message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": steer_message, "chat": chat, "text": "steer"}),
            8,
        ))
        .unwrap();
    let steer = |seq: i64| {
        event(
            EventKind::RunSteered,
            Author::User(owner),
            serde_json::json!({"run": run, "message": steer_message}),
            seq,
        )
    };
    state.apply(&steer(9)).unwrap();
    assert_eq!(state.unconsumed_steers(run), vec![steer_message]);
    assert!(!state.can_finish_run(run));

    // One Message steers one Run once.
    assert!(state.apply(&steer(10)).is_err());

    // A reply consumes what the request read.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "consumed_steers": [steer_message],
                "content": "read",
                "calls": [],
            }),
            11,
        ))
        .unwrap();
    assert!(state.unconsumed_steers(run).is_empty());
    assert!(state.can_finish_run(run));

    // A Message is consumed once, and only by a reply of its own Run.
    assert!(
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "consumed_steers": [steer_message],
                    "content": "again",
                    "calls": [],
                }),
                12,
            ))
            .is_err()
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "consumed_steers": [Id::new()],
                    "content": "unknown",
                    "calls": [],
                }),
                12,
            ))
            .is_err()
    );
}

#[test]
fn a_steer_refuses_another_user_a_bot_message_and_an_ended_run() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    let other = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);
    let chat = Id::new();
    let (run, _) = a_working_run(&mut state, owner, bot, chat, 5);
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(other),
            serde_json::json!({"message": message, "chat": chat, "text": "not mine"}),
            10,
        ))
        .unwrap();

    // Another User cannot bind their Message to this Run.
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(other),
                serde_json::json!({"run": run, "message": message}),
                11,
            ))
            .is_err()
    );

    // A Bot Message never steers.
    let bot_message = Id::new();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({"message": bot_message, "chat": chat, "text": "hello"}),
            12,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": bot_message}),
                13,
            ))
            .is_err()
    );

    // A Message from another Conversation never steers; the Group path
    // covers it end to end.
    // An ended Run is never steered.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded", "reply": null}),
            17,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": message}),
                18,
            ))
            .is_err()
    );
}

#[test]
fn a_user_prefers_steer_until_their_own_event_says_queue() {
    let mut state = State::default();
    let owner = Id::new();
    let other = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    assert_eq!(
        state.in_flight_mode(owner),
        neha::record::InFlightMode::Steer
    );
    state
        .apply(&event(
            EventKind::UserInFlightMode,
            Author::User(owner),
            serde_json::json!({"user": owner, "in_flight_mode": "queue"}),
            3,
        ))
        .unwrap();
    assert_eq!(
        state.in_flight_mode(owner),
        neha::record::InFlightMode::Queue
    );
    assert_eq!(
        state.in_flight_mode(other),
        neha::record::InFlightMode::Steer,
        "one User's preference never changes another's"
    );
    // The event may name only its author.
    assert!(
        state
            .apply(&event(
                EventKind::UserInFlightMode,
                Author::User(owner),
                serde_json::json!({"user": other, "in_flight_mode": "steer"}),
                4,
            ))
            .is_err()
    );
}

#[test]
fn board_task_replay_moves_only_on_recorded_state_changes() {
    use neha::record::TaskState;

    let mut state = ReplayState::default();
    let owner = Id::new();
    let computer_id = Id::new();
    let bot = Id::new();
    let group = Id::new();
    bot_chat(&mut state, owner, bot, Id::new(), computer_id);
    a_user(&mut state, owner, 4);
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "owner": owner,
                "name": "Ops",
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
            6,
        ))
        .unwrap();

    let mut seq = 7_i64;
    let start_task = |state: &mut ReplayState, seq: &mut i64| -> (Id, Id) {
        let root = Id::new();
        let task = Id::new();
        let run = Id::new();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": root,
                    "chat": group,
                    "text": "work item",
                    "mentions": [],
                    "all_bots": false,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::json!({
                    "task": task,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "ready",
                    "tags": [],
                    "needs": [],
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&acted_event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "task": task,
                    "state": "claimed",
                    "run": run,
                    "bot": bot,
                    "by": owner,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        let command = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "message": root,
                    "command": command,
                    "origin": "board_task",
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        (task, run)
    };

    // Passive Take control waits are Run facts; raw replay leaves the Task
    // state to the recorded TaskStateChanged.
    let (passive_task, passive_run) = start_task(&mut state, &mut seq);
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": passive_run, "reason": "control"}),
            seq,
        ))
        .unwrap();
    seq += 1;
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": passive_run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.task(passive_task).unwrap().state, TaskState::Claimed);

    // A blocked Task moves back to Claimed and then Completed only through its
    // explicit record events.
    let (task, run) = start_task(&mut state, &mut seq);
    for change in ["blocked", "claimed", "completed"] {
        state
            .apply(&acted_event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "task": task,
                    "state": change,
                    "run": if change == "completed" { None } else { Some(run) },
                    "bot": if change == "completed" { None } else { Some(bot) },
                    "by": owner,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        let expected = match change {
            "blocked" => TaskState::Blocked,
            "claimed" => TaskState::Claimed,
            _ => TaskState::Completed,
        };
        assert_eq!(state.task(task).unwrap().state, expected);
    }
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded", "reply": null}),
            seq,
        ))
        .unwrap();
    assert_eq!(state.task(task).unwrap().state, TaskState::Completed);
}

#[test]
fn n_minus_one_expiry_replay_reclaims_the_blocked_task() {
    use neha::record::TaskState;

    #[derive(Clone, Copy, Debug)]
    enum Expiry {
        Approval,
        Question,
        Credential,
    }

    struct Setup {
        state: ReplayState,
        owner: Id,
        computer: Id,
        bot: Id,
        group: Id,
        task: Id,
        run: Id,
        seq: i64,
    }

    // The N-1 schema 62 (and older schema 61) reactor did not react to expiry
    // events; its reducer unblocked the bound Task while applying the expiry
    // itself. A
    // record from that build therefore has a Blocked Task plus the expiry
    // event, with no explicit TaskStateChanged for the reclaim.
    fn blocked_task() -> Setup {
        let mut state = ReplayState::default();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        bot_chat(&mut state, owner, bot, Id::new(), computer);
        a_user(&mut state, owner, 4);
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                serde_json::json!({"group": group, "owner": owner, "name": "Ops"}),
                5,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "principal": {"kind": "bot", "id": bot},
                    "role": "post",
                }),
                6,
            ))
            .unwrap();
        let root = Id::new();
        let task = Id::new();
        let run = Id::new();
        let mut seq = 7_i64;
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": root,
                    "chat": group,
                    "text": "work item",
                    "mentions": [],
                    "all_bots": false,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::json!({
                    "task": task,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "ready",
                    "tags": [],
                    "needs": [],
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&acted_event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "task": task,
                    "state": "claimed",
                    "run": run,
                    "bot": bot,
                    "by": owner,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        let command = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "message": root,
                    "command": command,
                    "origin": "board_task",
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "message": root,
                    "command": command,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        // The N-1 reactor wrote this explicit Blocked transition with its wait
        // request; only the later reclaim was implicit in the reducer.
        state
            .apply(&acted_event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "task": task,
                    "state": "blocked",
                    "run": run,
                    "bot": bot,
                    "by": owner,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        Setup {
            state,
            owner,
            computer,
            bot,
            group,
            task,
            run,
            seq,
        }
    }

    for expiry in [Expiry::Approval, Expiry::Question, Expiry::Credential] {
        let mut setup = blocked_task();
        let (events, expired_kind, expired_data, last_seq) = match expiry {
            Expiry::Approval => {
                let approval = Id::new();
                (
                    vec![acted_event(
                        EventKind::ApprovalRequested,
                        Author::Bot(setup.bot),
                        setup.owner,
                        approval_requested(
                            setup.group,
                            setup.bot,
                            setup.computer,
                            setup.owner,
                            setup.run,
                            approval,
                        ),
                        setup.seq,
                    )],
                    EventKind::ApprovalExpired,
                    serde_json::json!({"approval": approval, "run": setup.run}),
                    setup.seq,
                )
            }
            Expiry::Question => {
                let question = Id::new();
                let message = Id::new();
                (
                    vec![
                        acted_event(
                            EventKind::MessageAdded,
                            Author::Bot(setup.bot),
                            setup.owner,
                            serde_json::json!({
                                "message": message,
                                "chat": setup.group,
                                "text": "Continue?",
                                "run": setup.run,
                                "card": {
                                    "kind": "question",
                                    "question": question,
                                    "input": {"text": "Continue?"},
                                },
                            }),
                            setup.seq,
                        ),
                        acted_event(
                            EventKind::QuestionRequested,
                            Author::Bot(setup.bot),
                            setup.owner,
                            serde_json::json!({
                                "question": question,
                                "message": message,
                                "run": setup.run,
                                "chat": setup.group,
                                "bot": setup.bot,
                                "acting": setup.owner,
                                "step": 1,
                                "index": 0,
                                "call": "call-question",
                                "input": {"text": "Continue?"},
                            }),
                            setup.seq + 1,
                        ),
                    ],
                    EventKind::QuestionExpired,
                    serde_json::json!({"question": question, "run": setup.run}),
                    setup.seq + 1,
                )
            }
            Expiry::Credential => {
                let request = Id::new();
                (
                    vec![acted_event(
                        EventKind::VaultRequested,
                        Author::Bot(setup.bot),
                        setup.owner,
                        vault_requested(
                            request,
                            setup.run,
                            setup.group,
                            setup.bot,
                            setup.owner,
                            "site-api-key",
                            None,
                        ),
                        setup.seq,
                    )],
                    EventKind::CredentialExpired,
                    serde_json::json!({"request": request, "run": setup.run}),
                    setup.seq,
                )
            }
        };
        for event in events {
            setup.state.apply(&event).unwrap();
        }
        setup.seq = last_seq + 1;
        assert_eq!(
            setup.state.task(setup.task).unwrap().state,
            TaskState::Blocked
        );
        assert_eq!(
            setup.state.runs.get(&setup.run).unwrap().status,
            RunStatus::Waiting
        );
        setup
            .state
            .apply(&acted_event(
                expired_kind,
                Author::Bot(setup.bot),
                setup.owner,
                expired_data,
                setup.seq,
            ))
            .unwrap();
        assert_eq!(
            setup.state.task(setup.task).unwrap().state,
            TaskState::Claimed,
            "{expiry:?} expiry without an explicit TaskStateChanged must reclaim the N-1 Blocked Task"
        );
        assert_eq!(
            setup.state.runs.get(&setup.run).unwrap().status,
            RunStatus::Running
        );
    }

    // A current record puts the explicit reclaim before the expiry; the narrow
    // rule must be a no-op there.
    let mut current = blocked_task();
    let request = Id::new();
    current
        .state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(current.bot),
            current.owner,
            vault_requested(
                request,
                current.run,
                current.group,
                current.bot,
                current.owner,
                "site-api-key",
                None,
            ),
            current.seq,
        ))
        .unwrap();
    current.seq += 1;
    current
        .state
        .apply(&acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(current.bot),
            current.owner,
            serde_json::json!({
                "task": current.task,
                "state": "claimed",
                "run": current.run,
                "bot": current.bot,
                "by": current.owner,
            }),
            current.seq,
        ))
        .unwrap();
    current.seq += 1;
    current
        .state
        .apply(&acted_event(
            EventKind::CredentialExpired,
            Author::Bot(current.bot),
            current.owner,
            serde_json::json!({"request": request, "run": current.run}),
            current.seq,
        ))
        .unwrap();
    assert_eq!(
        current.state.task(current.task).unwrap().state,
        TaskState::Claimed
    );

    // A current record that stays blocked writes its `hold_draft` after the
    // expiry; the final recorded state must remain Blocked.
    let mut held = blocked_task();
    let request = Id::new();
    held.state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(held.bot),
            held.owner,
            vault_requested(
                request,
                held.run,
                held.group,
                held.bot,
                held.owner,
                "site-api-key",
                None,
            ),
            held.seq,
        ))
        .unwrap();
    held.seq += 1;
    held.state
        .apply(&acted_event(
            EventKind::CredentialExpired,
            Author::Bot(held.bot),
            held.owner,
            serde_json::json!({"request": request, "run": held.run}),
            held.seq,
        ))
        .unwrap();
    held.seq += 1;
    held.state
        .apply(&acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(held.bot),
            held.owner,
            serde_json::json!({
                "task": held.task,
                "state": "blocked",
                "run": held.run,
                "bot": held.bot,
                "by": held.owner,
            }),
            held.seq,
        ))
        .unwrap();
    assert_eq!(
        held.state.task(held.task).unwrap().state,
        TaskState::Blocked,
        "a trailing hold keeps the Task Blocked after the expiry"
    );
}

#[test]
fn a_poisoned_state_lock_closes_the_space_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{FatalHandlers, SharedState};

    let fatal = Arc::new(FatalHandlers::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    fatal.add(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    let state = SharedState::new(State::default(), fatal);

    let poisoner = state.clone();
    std::thread::spawn(move || {
        let _guard = poisoner.write().expect("an unpoisoned state");
        panic!("poison the state lock");
    })
    .join()
    .expect_err("the writer panicked while holding the lock");

    assert!(state.read().is_err());
    assert!(state.write().is_err());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "every observer sees the poison, but the fatal close runs once"
    );
}

#[test]
fn a_contended_write_check_does_not_close_the_space() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{FatalHandlers, SharedState};

    let fatal = Arc::new(FatalHandlers::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    fatal.add(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    let state = SharedState::new(State::default(), fatal);
    let _reader = state.read().expect("an unpoisoned state");

    assert!(state.write_is_held(), "a live reader holds the write lock");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "contention is not a fatal condition"
    );
}

#[test]
fn deletes_clean_orphan_consents_mutes_generations_and_bot_private_scripts() {
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let member_computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let space_skill = Id::new();
    let bot_skill = Id::new();
    let mut state = ReplayState::default();
    let mut seq = 1_i64;
    let mut next_seq = || {
        let current = seq;
        seq += 1;
        current
    };

    for (kind, author, data) in [
        (
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
        ),
        (
            EventKind::UserJoined,
            Author::User(member),
            serde_json::json!({"display_name": "Member", "is_admin": false}),
        ),
        (
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/ws",
            }),
        ),
        (
            EventKind::ComputerCreated,
            Author::User(member),
            serde_json::json!({
                "computer": member_computer,
                "owner": member,
                "kind": "hosted",
                "workspace": "/tmp/member-ws",
            }),
        ),
        (
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
        ),
        (
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        (
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "name": "Ops", "owner": owner}),
        ),
        (
            EventKind::SkillAdded,
            Author::User(owner),
            serde_json::json!({
                "skill": space_skill,
                "library": "space",
                "name": "space-skill",
                "description": "shared",
                "body": "run",
            }),
        ),
        (
            EventKind::SkillAdded,
            Author::User(owner),
            serde_json::json!({
                "skill": bot_skill,
                "library": "bot",
                "bot": bot,
                "name": "bot-skill",
                "description": "private",
                "body": "run",
            }),
        ),
    ] {
        state.apply(&event(kind, author, data, next_seq())).unwrap();
    }

    // Seed all 6 orphan-prone maps directly on State.
    state.first_use_allowed.insert((bot, owner, computer));
    state.first_use_allowed.insert((bot, member, computer));
    state.owner_computer_allowed.insert((owner, computer));
    state.owner_computer_allowed.insert((member, computer));
    state.screen_generations.insert((computer, Some(bot)), 3);
    state.screen_generations.insert((member_computer, None), 2);
    state.screen_generations.insert((computer, None), 4);
    state
        .notification_mutes
        .insert((owner, neha::record::NotificationScope::Bot { bot }), true);
    state.notification_mutes.insert(
        (owner, neha::record::NotificationScope::Group { group }),
        true,
    );
    state.primary_bot_initialized.insert(member);
    state
        .script_runs
        .insert((bot, owner, bot_skill, "run.sh".to_owned()));
    state
        .script_runs
        .insert((bot, owner, space_skill, "shared.sh".to_owned()));
    state
        .script_runs
        .insert((bot, member, space_skill, "member.sh".to_owned()));

    // 1. BotDeleted cleans Bot consents/generations/mutes and Bot-private script_runs,
    //    while preserving Space-library script_runs.
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            next_seq(),
        ))
        .unwrap();
    assert!(!state.first_use_allowed.iter().any(|(b, _, _)| *b == bot));
    assert!(
        !state
            .screen_generations
            .contains_key(&(computer, Some(bot)))
    );
    assert!(
        !state
            .notification_mutes
            .contains_key(&(owner, neha::record::NotificationScope::Bot { bot }))
    );
    assert!(
        !state
            .script_runs
            .contains(&(bot, owner, bot_skill, "run.sh".to_owned())),
        "BotDeleted must remove Bot-private skill script_runs"
    );
    assert!(
        state
            .script_runs
            .contains(&(bot, owner, space_skill, "shared.sh".to_owned())),
        "BotDeleted must preserve Space-library skill script_runs"
    );

    // 2. GroupDeleted cleans Group notification_mutes.
    state
        .apply(&event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({"group": group, "deleted_by": owner, "members": [owner]}),
            next_seq(),
        ))
        .unwrap();
    assert!(
        !state
            .notification_mutes
            .contains_key(&(owner, neha::record::NotificationScope::Group { group }))
    );

    // 3. UserRemoved cleans primary_bot_initialized, screen_generations, consents, script_runs.
    state
        .apply(&event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            next_seq(),
        ))
        .unwrap();
    assert!(!state.primary_bot_initialized.contains(&member));
    assert!(
        !state
            .screen_generations
            .contains_key(&(member_computer, None))
    );
    assert!(!state.owner_computer_allowed.contains(&(member, computer)));
    assert!(
        !state
            .script_runs
            .contains(&(bot, member, space_skill, "member.sh".to_owned()))
    );

    // 4. SkillRemoved cleans script_runs for the removed Space skill.
    state
        .apply(&event(
            EventKind::SkillRemoved,
            Author::User(owner),
            serde_json::json!({"skill": space_skill}),
            next_seq(),
        ))
        .unwrap();
    assert!(state.script_runs.is_empty());

    // 5. ComputerDeleted cleans screen_generations, first_use_allowed, owner_computer_allowed.
    state.first_use_allowed.insert((Id::new(), owner, computer));
    state
        .apply(&event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": computer}),
            next_seq(),
        ))
        .unwrap();
    assert!(state.screen_generations.is_empty());
    assert!(state.first_use_allowed.is_empty());
    assert!(state.owner_computer_allowed.is_empty());
}

#[test]
fn bot_and_computer_views_serialize_working_dir_and_accept_legacy_aliases() {
    use super::{BotView, ComputerView};

    let bot_id = Id::new();
    let owner = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let bot: BotView = serde_json::from_value(serde_json::json!({
        "id": bot_id,
        "owner": owner,
        "name": "Scout",
        "workspace_dir": "Scout",
        "computer": computer,
        "chat": chat,
    }))
    .expect("BotView accepts legacy workspace_dir alias");
    assert_eq!(bot.working_dir.as_deref(), Some("Scout"));
    let bot_wire = serde_json::to_value(&bot).unwrap();
    assert_eq!(bot_wire["working_dir"], "Scout");
    assert!(bot_wire.get("workspace_dir").is_none());

    let view: ComputerView = serde_json::from_value(serde_json::json!({
        "id": computer,
        "owner": owner,
        "kind": "local",
        "online": true,
        "workspace": "/home/ada/neha",
        "name": "Laptop",
        "sharing": "shared",
        "space": false,
    }))
    .expect("ComputerView accepts legacy workspace alias");
    assert_eq!(view.working_dir, "/home/ada/neha");
    let computer_wire = serde_json::to_value(&view).unwrap();
    assert_eq!(computer_wire["working_dir"], "/home/ada/neha");
    assert!(computer_wire.get("workspace").is_none());
}
