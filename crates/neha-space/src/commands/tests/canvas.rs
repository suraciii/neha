//! Canvas tool calls through the real run recorder.
//!
//! A Canvas call is a Record operation: the recorder answers it from the
//! record, writes a Canvas save and its answer in one append, and a replay of
//! the step returns the recorded answer without writing again.

use super::super::*;
use super::test_support::*;
use crate::store::Projection as _;
use neha::seq::Seq;
use neha_loop::tools::{CanvasEditCall, MemoryCall};

use crate::state::{CanvasView, ChatStatus, GroupView};

/// A Group with one Bot run, ready for a Canvas tool call.
struct CanvasSpace {
    space: TestSpace,
    owner: Id,
    bot: Id,
    group: Id,
    run: Id,
}

async fn canvas_space() -> CanvasSpace {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let run = Id::new();
    let command = Id::new();
    {
        let mut state = space.state.write().unwrap();
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(owner),
                None,
                json!({"display_name": "Owner", "is_admin": true}),
                1,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                2,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                None,
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                3,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupCreated,
                Author::User(owner),
                None,
                json!({"group": group, "owner": owner, "name": "Team"}),
                4,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                None,
                json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                5,
            ))
            .unwrap();
        for (kind, seq) in [(EventKind::RunQueued, 6), (EventKind::RunStarted, 7)] {
            state
                .apply(&event(
                    kind,
                    Author::Bot(bot),
                    Some(owner),
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": command,
                        "message": Id::new(),
                    }),
                    seq,
                ))
                .unwrap();
        }
    }

    CanvasSpace {
        space,
        owner,
        bot,
        group,
        run,
    }
}

/// One recorded tool call, as the loop keeps it.
fn call(call: &str, tool: &str) -> neha_loop::RecordedCall {
    neha_loop::RecordedCall {
        call: call.to_owned(),
        tool: tool.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({}),
        refused: None,
    }
}

/// The run's recorder log, built the way a live run builds it.
fn log(space: &CanvasSpace) -> crate::runs::RunLog<'_> {
    crate::runs::RunLog {
        deps: None,
        plane: None,
        store: &space.space.store,
        state: &space.space.state,
        events: &space.space.events,
        fanout: &space.space.fanout,
        runs: &space.space.runs,
        links: &space.space.links,
        blobs: &space.space.blobs,
        approvals: &space.space.approvals,
        expiry: space.space.expiry.clone(),
        standing: &space.space.standing,
        bot: space.bot,
        acting: space.owner,
        run: space.run,
        chat: space.group,
        cwd: None,
        access: AccessView {
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
        },
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: crate::runs::PromptParts {
            bot_name: "Scout".to_owned(),
            bot: space.bot,
            chat: space.group,
            run: space.run,
            acting: space.owner,
            skills: String::new(),
            prerequisite_previews: Default::default(),
            runtime: space.space.runtime.clone(),
        },
        history_cursors: Vec::new(),
    }
}

fn edit(expected_revision: u64, old_text: Option<&str>, new_text: &str) -> MemoryCall {
    MemoryCall::CanvasEdit(CanvasEditCall {
        expected_revision,
        old_text: old_text.map(str::to_owned),
        new_text: new_text.to_owned(),
    })
}

impl CanvasSpace {
    fn answer(&self, step: u32, call: &neha_loop::RecordedCall) -> Option<String> {
        self.space
            .state
            .read()
            .unwrap()
            .memory_answer(self.run, step, &call.call)
            .map(str::to_owned)
    }

    fn canvas(&self) -> crate::state::CanvasView {
        self.space
            .state
            .read()
            .unwrap()
            .groups
            .get(&self.group)
            .and_then(|group| group.canvas.clone())
            .expect("the Group holds a Canvas")
    }

    async fn last_seq(&self) -> Seq {
        self.space.store.record().last_seq().await.unwrap()
    }
}

#[tokio::test]
async fn a_canvas_edit_saves_once_and_a_replay_writes_nothing() {
    let space = canvas_space().await;
    let log = log(&space);

    let read_call = call("call-1", "canvas_read");
    let read = crate::runs::canvas::answer(&log, None, 1, &read_call, &MemoryCall::CanvasRead)
        .await
        .unwrap();
    let read_text = read.text.clone();
    let read: Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(read["revision"], 0);
    assert_eq!(read["content"], "");
    assert_eq!(read["updated_at"], Value::Null);
    assert_eq!(
        space.answer(1, &read_call).as_deref(),
        Some(read_text.as_str())
    );

    let edit_call = call("call-2", "canvas_edit");
    let answer = crate::runs::canvas::answer(&log, None, 2, &edit_call, &edit(0, None, "# Goals"))
        .await
        .unwrap();
    let answer_json: Value = serde_json::from_str(&answer.text).unwrap();
    assert_eq!(answer_json["revision"], 1);
    assert_eq!(answer_json["updated_by"]["kind"], "bot");
    let canvas = space.canvas();
    assert_eq!((canvas.revision, canvas.content.as_str()), (1, "# Goals"));
    assert_eq!(
        canvas.updated_by,
        Author::Bot(space.bot),
        "the save is written as the Bot acting for the User"
    );
    assert_eq!(
        space.answer(2, &edit_call).as_deref(),
        Some(answer.text.as_str())
    );

    // The recorded answer replays exactly, with no second save and no second
    // answer event.
    let seq = space.last_seq().await;
    let replay = crate::runs::canvas::answer(&log, None, 2, &edit_call, &edit(0, None, "# Goals"))
        .await
        .unwrap();
    assert_eq!(replay.text, answer.text);
    assert_eq!(space.last_seq().await, seq, "a replay writes nothing");
    assert_eq!(space.canvas().revision, 1);
}

#[tokio::test]
async fn a_stale_canvas_edit_answers_the_current_revision() {
    let space = canvas_space().await;
    let log = log(&space);
    crate::runs::canvas::answer(
        &log,
        None,
        1,
        &call("call-1", "canvas_edit"),
        &edit(0, None, "one"),
    )
    .await
    .unwrap();

    let stale = crate::runs::canvas::answer(
        &log,
        None,
        2,
        &call("call-2", "canvas_edit"),
        &edit(0, None, "two"),
    )
    .await
    .unwrap();
    let stale: Value = serde_json::from_str(&stale.text).unwrap();
    assert_eq!(stale["error"], "conflict");
    assert_eq!(stale["revision"], 1);
    assert_eq!(stale["updated_by"]["kind"], "bot");
    assert_eq!(space.canvas().content, "one", "a conflict writes nothing");

    // `old_text` must name exactly one occurrence: zero and two answer their
    // count and change nothing.
    let missing = crate::runs::canvas::answer(
        &log,
        None,
        3,
        &call("call-3", "canvas_edit"),
        &edit(1, Some("absent"), "x"),
    )
    .await
    .unwrap();
    let missing: Value = serde_json::from_str(&missing.text).unwrap();
    assert_eq!(missing["matches"], 0);
    assert_eq!(space.canvas().content, "one");

    crate::runs::canvas::answer(
        &log,
        None,
        4,
        &call("call-4", "canvas_edit"),
        &edit(1, None, "x x"),
    )
    .await
    .unwrap();
    let twice = crate::runs::canvas::answer(
        &log,
        None,
        5,
        &call("call-5", "canvas_edit"),
        &edit(2, Some("x"), "y"),
    )
    .await
    .unwrap();
    let twice: Value = serde_json::from_str(&twice.text).unwrap();
    assert_eq!(twice["matches"], 2);
    assert_eq!(space.canvas().content, "x x");

    // An empty whole write clears the Canvas at a new revision.
    let cleared = crate::runs::canvas::answer(
        &log,
        None,
        6,
        &call("call-6", "canvas_edit"),
        &edit(2, None, ""),
    )
    .await
    .unwrap();
    let cleared: Value = serde_json::from_str(&cleared.text).unwrap();
    assert_eq!(cleared["revision"], 3);
    assert_eq!(space.canvas().content, "");
}

#[test]
fn a_group_list_stays_bounded_with_full_canvases() {
    let owner = Id::new();
    let full: Vec<GroupView> = (0..16)
        .map(|_| GroupView {
            id: Id::new(),
            owner,
            name: "Team".to_owned(),
            created: neha::time::Timestamp::UNIX_EPOCH,
            members: Vec::new(),
            everyone: None,
            status: ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            background: None,
            canvas: Some(CanvasView {
                revision: 1,
                content: "x".repeat(neha::record::MAX_GROUP_CANVAS_BYTES),
                updated_at: neha::time::Timestamp::UNIX_EPOCH,
                updated_by: Author::User(owner),
            }),
            canvas_present: None,
        })
        .collect();
    assert!(
        serde_json::to_vec(&full).unwrap().len() > 1024 * 1024,
        "the unbounded list overflows one frame"
    );

    let listed: Vec<GroupView> = full
        .into_iter()
        .map(super::super::chats::listed_group)
        .collect();
    assert!(
        listed
            .iter()
            .all(|group| { group.canvas_present == Some(true) && group.canvas.is_none() })
    );
    assert!(
        serde_json::to_vec(&listed).unwrap().len() < 64 * 1024,
        "sixteen listed Groups stay far below one frame"
    );
}

#[tokio::test]
async fn a_pending_legacy_import_refuses_a_canvas_edit_but_keeps_reads() {
    let space = canvas_space().await;
    let log = log(&space);
    let context = space.space.context();
    space.space.secrets.mark_legacy_import_pending();

    // A read records nothing, so the freeze leaves it available.
    crate::runs::canvas::answer(
        &log,
        Some(&context),
        1,
        &call("call-1", "canvas_read"),
        &MemoryCall::CanvasRead,
    )
    .await
    .expect("a Canvas read stays available while the import is pending");

    let seq = space.last_seq().await;
    let refused = crate::runs::canvas::answer(
        &log,
        Some(&context),
        2,
        &call("call-2", "canvas_edit"),
        &edit(0, None, "# Goals"),
    )
    .await;
    match refused {
        Err(error) => assert!(
            error
                .to_string()
                .contains("legacy secret import is pending"),
            "the edit is refused by the write freeze: {error}"
        ),
        Ok(output) => panic!("the edit must be refused, got {}", output.text),
    }
    assert_eq!(
        space.last_seq().await,
        seq,
        "a refused edit records nothing"
    );
    assert!(
        space.space.state.read().unwrap().groups[&space.group]
            .canvas
            .is_none(),
        "a refused edit leaves no Canvas"
    );
}

#[tokio::test]
async fn a_canvas_edit_is_refused_when_the_acting_member_left() {
    let space = canvas_space().await;
    let log = log(&space);
    let context = inactive_member_context(&space.space);
    let seq = space.last_seq().await;

    let refused = crate::runs::canvas::answer(
        &log,
        Some(&context),
        1,
        &call("call-1", "canvas_edit"),
        &edit(0, None, "# Goals"),
    )
    .await;
    match refused {
        Err(error) => assert!(
            error
                .to_string()
                .contains("no longer a Member of this Space"),
            "the edit is refused for the departed Member: {error}"
        ),
        Ok(output) => panic!("the edit must be refused, got {}", output.text),
    }
    assert_eq!(
        space.last_seq().await,
        seq,
        "a refused edit records nothing"
    );
}
