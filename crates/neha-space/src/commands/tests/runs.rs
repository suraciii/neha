use super::super::*;
use super::test_support::*;
use neha::record::RunOrigin;
use neha_record::state::{ModelView, RunStatus};

fn empty_history_snapshot() -> neha_record_sql::store::read::HistorySnapshot {
    neha_record_sql::store::read::HistorySnapshot::from_state(
        neha_record_sql::store::read::HistoryRequest {
            run: Id::new(),
            chat: Id::new(),
            thread: None,
            group: false,
            bot: Id::new(),
            acting: Id::new(),
            after: Seq::ZERO,
            cutoff: Seq::ZERO,
            run_seq: Seq::ZERO,
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        },
        &neha_record::state::ReplayState::default(),
    )
}

struct CaptureCompactionModel {
    requests: std::sync::Mutex<Vec<Vec<neha_loop::Message>>>,
}

impl neha_bot::ports::BotModelPort for CaptureCompactionModel {
    fn complete<'a>(
        &'a self,
        _call: &'a neha_bot::ports::PrivateModelCall<'a>,
        request: neha_loop::ModelRequest,
    ) -> futures_util::future::BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>>
    {
        self.requests.lock().unwrap().push(request.messages);
        Box::pin(async {
            Ok(neha_loop::ModelReply {
                content: Some("Compact summary.".to_owned()),
                reasoning: None,
                tool_calls: Vec::new(),
                usage: neha::usage::Usage::default(),
                continuation: None,
                web_activities: Vec::new(),
            })
        })
    }

    fn resolve_review<'a>(
        &'a self,
        _acting: Id,
    ) -> futures_util::future::BoxFuture<'a, neha_bot::run::auto_review::ReviewResolution> {
        Box::pin(async { unreachable!("compaction resolves no review") })
    }

    fn review_chat<'a>(
        &'a self,
        _target: &'a neha_bot::run::auto_review::ReviewTarget,
        _run: Id,
        _system: &'a str,
        _user: &'a str,
        _max_output: u32,
        _draining: &'a (dyn Fn() -> Result<(), String> + Send + Sync),
        _meter: Option<&'a dyn neha_record::billing::UsageMeter>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<String, neha_bot::run::auto_review::ReviewFailureKind>,
    > {
        Box::pin(async { unreachable!("compaction runs no review") })
    }

    fn resolve_run_model<'a>(
        &'a self,
        _store: Option<&'a dyn neha_record::store::RecordBackend>,
        _state: neha_record::state::StateRef<'a>,
        _bot: &'a neha_record::state::BotView,
        _chat: Id,
        _acting: Id,
        _default_thinking: Option<neha::surface::ThinkingLevel>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<neha_bot::ports::ResolvedRunModel, neha_bot::error::BotError>,
    > {
        Box::pin(async { unreachable!("compaction resolves no run model") })
    }
}

#[test]
fn silent_recovery_uses_the_runs_recorded_permission() {
    let mut run = run_view(None);
    run.allow_silent = true;
    assert!(super::super::allows_silent(&State::default(), &run));
    run.allow_silent = false;
    assert!(!super::super::allows_silent(&State::default(), &run));
}

#[test]
fn a_restored_run_needs_its_directory_marked_writable() {
    let bot = bot_view();

    // A queued run from before the marker named a directory, but the
    // record never said it was a write root: starting it now would widen
    // what the old record authorized.
    let mut legacy = run_view(None);
    legacy.started = None;
    legacy.cwd = Some("/var/tmp/logs ".to_owned());
    legacy.cwd_writable = false;
    let refused = resumed_access(&legacy, &bot).expect_err("an unmarked directory is not a root");
    assert_eq!(refused.code(), ErrorCode::Conflict);

    // A run recorded by this build named it for the run, so it keeps its
    // directory as a write root.
    let mut fresh = run_view(None);
    fresh.started = None;
    fresh.cwd = Some("/var/tmp/logs ".to_owned());
    fresh.cwd_writable = true;
    assert_eq!(
        resumed_access(&fresh, &bot).unwrap(),
        AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: Vec::new(),
            cwd_writable: true,
            computers: Vec::new(),
        }
    );

    // A started run keeps the access it pinned, and a started run with no
    // pinned access but no directory continues conservatively.
    let mut pinned = run_view(Some(AccessView {
        read_grants: Vec::new(),
        full_access: false,
        grants: vec!["/data/shared".to_owned()],
        cwd_writable: true,
        computers: Vec::new(),
    }));
    pinned.cwd = Some("/var/tmp/logs ".to_owned());
    assert_eq!(
        resumed_access(&pinned, &bot).unwrap(),
        AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: vec!["/data/shared".to_owned()],
            cwd_writable: true,
            computers: Vec::new(),
        }
    );
    assert_eq!(
        resumed_access(&run_view(None), &bot).unwrap(),
        AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        }
    );
}

#[test]
fn only_a_storable_folder_can_become_a_lasting_grant() {
    assert!(persistable_grant("/data/shared"));
    assert!(persistable_grant("/data/logs /x"));
    assert!(
        persistable_grant("/var/tmp/logs "),
        "a recorded name that ends in a space keeps it"
    );
    for unsafe_folder in ["/data/../etc", "relative/dir", "/data\u{0}notes"] {
        assert!(
            !persistable_grant(unsafe_folder),
            "{unsafe_folder:?} must not become a lasting grant"
        );
    }
}

#[test]
fn a_stored_grant_keeps_its_component_names_when_compared() {
    assert_eq!(
        normalized_grants(&[
            "/var//tmp/./logs ".to_owned(),
            "/var/tmp/logs".to_owned(),
            "/data/../legacy".to_owned(),
        ]),
        vec![
            "/data/../legacy".to_owned(),
            "/var/tmp/logs".to_owned(),
            "/var/tmp/logs ".to_owned(),
        ],
        "the two folders stay distinct and an unusable value stays recorded"
    );
}

#[test]
fn a_lasting_grant_that_cannot_be_validated_is_refused() {
    for folder in ["/data/../etc", "relative/dir", "/data\u{0}notes"] {
        let error = grants_with(&["/data/one".to_owned()], folder)
            .expect_err("an invalid folder must not be recorded");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }
    assert_eq!(
        grants_with(&["/data/one".to_owned()], "/data/two").unwrap(),
        vec!["/data/one".to_owned(), "/data/two".to_owned()]
    );
    assert_eq!(
        grants_with(&["/data/one".to_owned()], "/data/one").unwrap(),
        vec!["/data/one".to_owned()],
        "a folder already granted is not recorded twice"
    );
}

#[test]
fn windows_grants_are_canonical_and_compared_without_case() {
    let windows = neha::folder::PathStyle::Windows;
    assert_eq!(
        normalized_grants_for(
            &[
                "c:/Work/Repo".to_owned(),
                "C:\\work\\repo".to_owned(),
                "D:\\Other".to_owned(),
            ],
            windows,
        ),
        vec!["C:\\Work\\Repo".to_owned(), "D:\\Other".to_owned()]
    );
    assert_eq!(
        grants_with_for(&["C:\\Work\\Repo".to_owned()], "c:/work/repo", windows).unwrap(),
        vec!["C:\\Work\\Repo".to_owned()]
    );
    for refused in [
        r"\\server\share",
        r"\\.\C:\foo",
        r"C:foo",
        r"C:\foo ",
        r"C:\",
    ] {
        assert!(checked_grant(refused, windows).is_err(), "{refused:?}");
    }
}

#[test]
fn windows_action_scopes_resolve_and_match_on_the_target_machine() {
    use neha_bot::approval::{
        grant_folder_for, lasting_rule_path_at_for, path_covers_for, path_matches_at_for,
        persistable_grant_for, resolve_action_path_for,
    };
    let windows = neha::folder::PathStyle::Windows;
    assert_eq!(
        resolve_action_path_for("notes.txt", Some(r"C:\Work\Repo"), windows).as_deref(),
        Some(r"C:\Work\Repo\notes.txt")
    );
    assert_eq!(
        resolve_action_path_for(r"c:/Work/Repo/notes.txt", None, windows).as_deref(),
        Some(r"C:\Work\Repo\notes.txt")
    );
    for rooted in [
        "/rooted",
        "//server/share/file",
        r"\rooted",
        r"\\server\share\file",
        r" C:\Work\notes.txt",
    ] {
        assert!(
            resolve_action_path_for(rooted, Some(r"C:\Repo"), windows).is_none(),
            "{rooted:?}"
        );
    }
    assert!(path_matches_at_for(
        r"c:\work\repo\notes.txt",
        r"C:\Work\Repo",
        None,
        windows,
    ));
    assert!(!path_matches_at_for(
        r"C:\Work\Repository\notes.txt",
        r"C:\Work\Repo",
        None,
        windows,
    ));
    assert!(path_matches_at_for(r"C:\anything", r"C:\", None, windows));
    assert!(!path_matches_at_for(r"D:\anything", r"C:\", None, windows));
    assert!(path_covers_for(r"C:\Work", r"c:\work\repo", windows));
    assert_eq!(
        lasting_rule_path_at_for(&json!({"path": r"C:\file.txt"}), None, windows).as_deref(),
        Some(r"C:\")
    );
    for refused in [
        r"C:\foo ",
        r"C:\foo.",
        r"C:\foo\..\bar",
        r"\\server\share\file",
    ] {
        assert!(
            lasting_rule_path_at_for(&json!({"path": refused}), None, windows).is_none(),
            "{refused:?}"
        );
    }
    assert!(persistable_grant_for(r"C:\Work\Repo", windows));
    assert!(!persistable_grant_for(r"c:\Work\Repo", windows));
    assert!(!persistable_grant_for(r"C:\foo ", windows));
    assert!(!persistable_grant_for(r"C:\", windows));

    let access = AccessView {
        read_grants: Vec::new(),
        full_access: false,
        grants: vec![r"C:\Work".to_owned()],
        cwd_writable: true,
        computers: Vec::new(),
    };
    let write = |path: &str| call(neha_loop::tools::WRITE_FILE, json!({"path": path}));
    let unicode_rule = ask(neha_loop::tools::WRITE_FILE, None, Some(r"C:\ÄWork"));
    for ambiguous in [
        r" C:\Work\notes.txt",
        r"C:\Work\notes.txt ",
        r"c:\äwork\notes.txt",
    ] {
        assert!(
            neha_bot::approval::ambiguous_rule_at(
                &write(ambiguous),
                std::slice::from_ref(&unicode_rule),
                None,
                windows,
            ),
            "{ambiguous:?}"
        );
    }
    assert!(
        grant_folder_for(
            &access,
            Some(r"C:\Repo"),
            &write(r"c:\work\notes.txt"),
            windows
        )
        .is_none()
    );
    assert!(grant_folder_for(&access, Some(r"C:\Repo"), &write("notes.txt"), windows).is_none());
    assert_eq!(
        grant_folder_for(&access, None, &write(r"C:\Workshop\notes.txt"), windows),
        Some((r"C:\Workshop".to_owned(), "writes".to_owned()))
    );
    assert_eq!(
        grant_folder_for(&access, None, &write(r"C:\file.txt"), windows),
        None,
        "a drive root is not a persistable grant"
    );
    assert!(grant_folder_for(&access, None, &write(r"\\server\share\file"), windows).is_none());
}

#[test]
fn a_rule_written_before_script_rules_names_matches_no_script() {
    // A parent-format record could hold a rule for the whole tool. It
    // still projects, but it grants no script authority: the identity is
    // what a script rule is.
    let skill = Id::new();
    let script = resolved_script(skill, "collect.sh");
    let legacy = ask(neha_loop::tools::RUN_SKILL_SCRIPT, None, None);
    assert!(!super::super::rule_matches_at(
        &legacy,
        &call(
            neha_loop::tools::RUN_SKILL_SCRIPT,
            serde_json::json!({
                "skill": "weekly-report",
                "script": "collect.sh",
                "arguments": [],
            }),
        ),
        None,
        Some(&script),
    ));
}

#[test]
fn a_path_prefix_matches_on_a_segment_boundary() {
    assert!(path_matches("dir/file", "dir"));
    assert!(path_matches("dir", "dir"));
    assert!(!path_matches("dirfile", "dir"));
    assert!(!path_matches("dir2/file", "dir"));
    assert!(path_matches("/etc/passwd", "/"));
    assert!(!path_matches("etc/passwd", "/"));
}

#[test]
fn the_workspace_root_prefix_covers_relative_paths() {
    assert!(path_matches("notes.txt", "."));
    assert!(path_matches("./notes.txt", "."));
    assert!(path_matches("dir/notes.txt", "."));
    assert!(path_matches(".", "."));
    assert!(!path_matches("/etc/passwd", "."));
    assert!(path_covers(".", "notes.txt"));
    assert!(path_covers(".", "dir/file"));
    assert!(!path_covers(".", "/etc/passwd"));
}

#[test]
fn a_revoked_users_run_can_still_be_stopped() {
    use super::super::may_stop_run;

    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let mut state = State::default();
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
            1,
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
                "chat": Id::new(),
            }),
            2,
        ))
        .unwrap();
    let sharing = |access: serde_json::Value, seq| {
        event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            None,
            json!({"bot": bot, "access": access}),
            seq,
        )
    };
    state
        .apply(&sharing(json!({"kind": "everyone"}), 3))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            None,
            json!({"chat": chat, "owner": member, "bot": bot}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunQueued,
            Author::Bot(bot),
            Some(member),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let queued = state.runs[&run].clone();
    // While the member may use the Bot, the Run is theirs to stop and not
    // the owner's.
    assert!(may_stop_run(&state, &queued, member).is_ok());
    assert!(may_stop_run(&state, &queued, owner).is_err());

    // Taking the access away still leaves both able to end the work: the
    // member stops their own Run, and the owner stops one their revoke
    // left on their machine.
    state
        .apply(&sharing(json!({"kind": "owner_only"}), 6))
        .unwrap();
    assert!(may_stop_run(&state, &queued, member).is_ok());
    assert!(may_stop_run(&state, &queued, owner).is_ok());
}

#[test]
fn a_compaction_waits_for_a_bot_reply_after_the_previous_summary() {
    use super::super::compaction_span;

    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = neha_record::state::ReplayState::default();
    let user = Author::User(owner);
    let bot_message = |text: String| {
        json!({
            "message": Id::new(),
            "chat": chat,
            "text": text,
        })
    };
    state
        .apply(&event(
            EventKind::ComputerCreated,
            user,
            None,
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            user,
            None,
            json!({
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
        .apply(&event(
            EventKind::ChatCreated,
            user,
            None,
            json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::MessageAdded,
            user,
            None,
            json!({"message": Id::new(), "chat": chat, "text": "a".repeat(10)}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            Some(owner),
            bot_message("b".repeat(10)),
            5,
        ))
        .unwrap();
    // The previous summary is written after the Bot's reply at cursor 5,
    // so that reply is not a new answer to summarize.
    let boundary = Seq::from_i64(4).unwrap();
    state
        .apply(&event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "chat": chat,
                "bot": bot,
                "up_to_seq": boundary,
                "summary": "earlier",
            }),
            6,
        ))
        .unwrap();
    let cutoff = Seq::from_i64(100).unwrap();

    // The Bot has not replied since the previous summary, so a second
    // summary would cover no new answer.
    for (seq, text) in [(7, "short"), (8, "also short")] {
        state
            .apply(&event(
                EventKind::MessageAdded,
                user,
                None,
                json!({"message": Id::new(), "chat": chat, "text": text}),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::MessageAdded,
            user,
            None,
            json!({"message": Id::new(), "chat": chat, "text": "c".repeat(100)}),
            9,
        ))
        .unwrap();
    assert!(compaction_span(&state, chat, bot, cutoff, None, 1).is_none());

    // A Bot reply since the previous summary makes the Chat compactable
    // again, and the boundary advances past the previous one.
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            Some(owner),
            bot_message("d".repeat(100)),
            10,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            Some(owner),
            bot_message("e".repeat(10)),
            11,
        ))
        .unwrap();
    let span = compaction_span(&state, chat, bot, cutoff, None, 1).expect("a span to summarize");
    assert!(span.up_to_seq > boundary);
}

/// Applies a run whose second call waits for an approval.
fn waiting_state(
    calls: serde_json::Value,
    index: u32,
    tool: &str,
    arguments: serde_json::Value,
    completed: &[(Id, &str, serde_json::Value)],
) -> (
    neha_record::state::ReplayState,
    neha_record::state::RunView,
    Id,
) {
    waiting_state_with(calls, index, tool, arguments, completed, None)
}

/// Applies the same run, with the last completed action naming a picture.
fn waiting_state_with(
    calls: serde_json::Value,
    index: u32,
    tool: &str,
    arguments: serde_json::Value,
    completed: &[(Id, &str, serde_json::Value)],
    image: Option<&str>,
) -> (
    neha_record::state::ReplayState,
    neha_record::state::RunView,
    Id,
) {
    let user = Id::new();
    let bot = Id::new();
    let run = Id::new();
    let chat = Id::new();
    let approval = Id::new();
    let approved_action = Id::new();
    let mut state = neha_record::state::ReplayState::default();
    let bot_author = Author::Bot(bot);
    let computer = Id::new();
    let mut events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({
                "computer": computer,
                "owner": user,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({
                "bot": bot,
                "owner": user,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            5,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": calls,
                "usage": null,
            }),
            6,
        ),
    ];
    let mut seq = 7;
    for (position, (action, tool, arguments)) in completed.iter().enumerate() {
        events.push(event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "arguments": arguments,
            }),
            seq,
        ));
        seq += 1;
        // Only the last completed action names a picture, so a test can
        // tell the one that replayed from the one that never did.
        let image = (position + 1 == completed.len()).then_some(image).flatten();
        events.push(event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "status": "succeeded",
                "output": "ok",
                "image": image,
            }),
            seq,
        ));
        seq += 1;
    }
    events.push(event(
        EventKind::ApprovalRequested,
        bot_author,
        Some(user),
        json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "computer": computer,
            "chat": chat,
            "acting": user,
            "action": approved_action,
            "index": index,
            "step": 1,
            "call": "call-1",
            "tool": tool,
            "arguments": arguments,
            "summary": "shell: b",
            "reason": "rule",
            "rule": null,
            "lasting_scope": null,
            "cautions": ["not_undoable"],
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::ApprovalDecided,
        Author::User(user),
        Some(user),
        json!({
            "approval": approval,
            "run": run,
            "allow": true,
            "lasting": false,
            "user": user,
        }),
        seq,
    ));
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let run = state.runs.get(&run).expect("the run").clone();
    let approved_action = state
        .cold()
        .approvals_iter()
        .max_by_key(|approval| approval.seq)
        .expect("the approval")
        .action;

    (state, run, approved_action)
}

/// Applies one memory answer to a recovering record.
fn answer(
    state: &mut State,
    run: &neha_record::state::RunView,
    step: u32,
    call: &str,
    answer: &str,
    seq: i64,
) {
    state
        .apply(&event(
            EventKind::MemoryAnswered,
            Author::Bot(run.bot),
            Some(run.acting),
            json!({"run": run.id, "step": step, "call": call, "answer": answer}),
            seq,
        ))
        .unwrap();
}

#[test]
fn a_resume_starts_at_the_approved_index() {
    let (state, run, _approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[(Id::new(), "shell", json!({"command": "a"}))],
    );
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.step, 1);
    assert_eq!(resume.from, 1);
    assert_eq!(resume.calls.len(), 2);
    assert_eq!(resume.calls[1].arguments, json!({"command": "b"}));
    assert_eq!(
        messages.len(),
        1,
        "the one completed call's result ends the history"
    );
}

#[tokio::test]
async fn hosted_availability_guards_unattended_subagent_and_local_runs() {
    use crate::workers::{WorkerConfig, WorkerPhase, WorkerRuntime};
    use neha::record::{Author, EventDraft, EventKind};
    use neha_bot::run::HostedComputerAvailability;

    let worker = std::sync::Arc::new(
        WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap(),
    );
    let space = TestSpace::builder()
        .worker_runtime(std::sync::Arc::clone(&worker))
        .open()
        .await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    space
        .record(
            Id::new(),
            "hosted-availability-guards",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "hello"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    worker.set_phase(computer, WorkerPhase::Queued);
    let run_view = space.plane.state.read().unwrap().runs[&run].clone();

    let mut pending = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    pending.computer = computer;
    pending.run = run;
    pending.message = message;
    assert_eq!(
        crate::commands::runs::hosted_computer_availability(&space.plane, &pending),
        HostedComputerAvailability::Queued,
        "a User's Hosted Run sees the Worker queue"
    );
    pending.subagent = Some(Id::new());
    assert_eq!(
        crate::commands::runs::hosted_computer_availability(&space.plane, &pending),
        HostedComputerAvailability::Available,
        "a Subagent never receives the availability note"
    );
    pending.subagent = None;
    pending.origin = RunOrigin::Automation;
    assert_eq!(
        crate::commands::runs::hosted_computer_availability(&space.plane, &pending),
        HostedComputerAvailability::Available,
        "an unattended origin never receives the availability note"
    );

    assert_eq!(
        crate::commands::runs::hosted_computer_availability_for_run(
            Some(&worker),
            &space.plane.state,
            &run_view,
        ),
        HostedComputerAvailability::Queued,
        "the context-breakdown view reads the same queue state"
    );
    let mut subagent_run = run_view.clone();
    subagent_run.subagent = Some(Id::new());
    assert_eq!(
        crate::commands::runs::hosted_computer_availability_for_run(
            Some(&worker),
            &space.plane.state,
            &subagent_run,
        ),
        HostedComputerAvailability::Available,
        "a Subagent Run view receives no availability note"
    );
    let mut unattended_run = run_view.clone();
    unattended_run.origin = RunOrigin::Automation;
    assert_eq!(
        crate::commands::runs::hosted_computer_availability_for_run(
            Some(&worker),
            &space.plane.state,
            &unattended_run,
        ),
        HostedComputerAvailability::Available,
        "a non-User Run view receives no availability note"
    );
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&computer)
        .unwrap()
        .kind = "local".to_owned();
    assert_eq!(
        crate::commands::runs::hosted_computer_availability_for_run(
            Some(&worker),
            &space.plane.state,
            &run_view,
        ),
        HostedComputerAvailability::Available,
        "a Local Computer has no Hosted Worker queue"
    );
}

#[tokio::test]
async fn hosted_queued_availability_note_keeps_resumed_tool_sequence_legal() {
    use neha::record::{Author, EventDraft, EventKind};
    use neha_bot::run::HostedComputerAvailability;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let completed_action = Id::new();
    let waiting_action = Id::new();
    let approval = Id::new();
    space
        .record(
            Id::new(),
            "queued-resume-sequence",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "run two tools"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": "checking",
                        "calls": [
                            {"call": "call-0", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
                            {"call": "call-1", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
                        ],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": completed_action,
                        "tool": "shell",
                        "arguments": {"command": "a"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": completed_action,
                        "tool": "shell",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": waiting_action,
                        "index": 1,
                        "step": 1,
                        "call": "call-1",
                        "tool": "shell",
                        "arguments": {"command": "b"},
                        "summary": "shell: b",
                        "reason": "rule",
                        "rule": null,
                        "lasting_scope": null,
                        "cautions": ["not_undoable"],
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    json!({
                        "approval": approval,
                        "run": run,
                        "allow": true,
                        "lasting": false,
                        "user": owner,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let run_view = space.plane.state.read().unwrap().runs[&run].clone();
    let offered = neha_loop::tools::specs();

    let assert_legal = |history: &[neha_loop::Message]| {
        let len = history.len();
        assert!(len >= 2, "the resumed tail is present: {history:?}");
        assert_eq!(
            history[len - 2].role,
            neha_loop::Role::Assistant,
            "the Assistant turn carrying calls precedes the replayed result: {history:?}"
        );
        assert_eq!(
            history[len - 2].tool_calls.len(),
            2,
            "the Assistant turn carries every call of the step: {history:?}"
        );
        assert_eq!(
            history[len - 1].role,
            neha_loop::Role::Tool,
            "Tool(call_0) follows the Assistant turn immediately: {history:?}"
        );
        assert_eq!(
            history[len - 1].tool_call_id.as_deref(),
            Some("call-0"),
            "the replayed result answers call-0: {history:?}"
        );
        assert!(
            history[..len - 2]
                .iter()
                .any(|entry| entry.role == neha_loop::Role::User
                    && entry
                        .content
                        .as_deref()
                        .is_some_and(|text| text.contains("waiting in the capacity queue"))),
            "the availability note rides the base history before the replayed step: {history:?}"
        );
    };

    // Resumable path: `prepare_resume` attaches the note to the base history
    // before replaying call-0, so the loop's split_off finds exactly the tool
    // result.
    let (mut history, _, resume, _) = crate::commands::runs::recovery::prepare_resume(
        space.plane.store.as_ref(),
        &space.plane.state,
        &run_view,
        &McpCatalog::default(),
        &HashMap::new(),
        None,
        &[],
        HostedComputerAvailability::Queued,
    )
    .await
    .expect("prepare_resume succeeds");
    assert_eq!(resume.from, 1);
    assert!(
        history.iter().any(|entry| entry
            .content
            .as_deref()
            .is_some_and(|text| text.contains("waiting in the capacity queue"))),
        "the Queued note is present in the resumed history: {history:?}"
    );
    neha_loop::run::prepare_resumed_messages(resume, &offered, &mut history)
        .expect("the loop rebuilds the resumed step");
    assert_legal(&history);

    // Steered/unknown-action recovery path: the same note must be attached
    // before replay there too.
    let plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        space.plane.store.as_ref(),
        &space.plane.state,
        &run_view,
        &McpCatalog::default(),
        &HashMap::new(),
        None,
        None,
        &[],
        HostedComputerAvailability::Queued,
    )
    .await
    .expect("recovery snapshot succeeds");
    let neha_bot::run::RecoveryPlan::Continue(plan) = plan else {
        panic!("the waiting step continues");
    };
    assert_eq!(plan.resume.as_ref().map(|resume| resume.from), Some(1));
    let mut history = plan.history;
    let resume = plan.resume.expect("the waiting step resumes");
    neha_loop::run::prepare_resumed_messages(resume, &offered, &mut history)
        .expect("the loop rebuilds the recovered step");
    assert_legal(&history);
}

#[test]
fn a_resume_after_a_memory_call_replays_its_recorded_answer() {
    // The step asked to remember something, then to run a shell command.
    // The memory call leaves no action but the record keeps its answer,
    // so the resumed step reads the answer instead of running the call
    // again.
    let (mut state, run, approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "remember",
             "arguments": {"kind": "note", "scope": "owner", "text": "n"}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    let recorded = "{\"memory\":\"recorded\"}";
    answer(&mut state, &run, 1, "call-1", recorded, 100);
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.from, 1);
    assert_eq!(resume.calls.len(), 2);
    assert_eq!(resume.approved_action, Some(approved_action));
    assert_eq!(messages.len(), 1, "the memory answer ends the history");
    assert_eq!(messages[0].content.as_deref(), Some(recorded));
}

#[test]
fn a_resume_after_a_plan_call_replays_its_recorded_list() {
    // The step wrote its plan, then asked for a shell command. The plan
    // write leaves no action but the record keeps the list, so the resumed
    // step reads the answer instead of writing the plan again.
    let (mut state, run, approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "plan",
             "arguments": {"entries": [
                 {"title": "Read the receipts", "state": "done"},
                 {"title": "Buy the pass", "state": "doing"},
             ]}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    push_plan(
        &mut state,
        run.bot,
        run.id,
        run.acting,
        1,
        "call-1",
        json!([
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
        ]),
        100,
    );
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.from, 1);
    assert_eq!(resume.approved_action, Some(approved_action));
    assert_eq!(messages.len(), 1, "the plan answer ends the history");
    assert_eq!(
        messages[0].content.as_deref(),
        Some("Plan updated: 1 of 2 done."),
        "the replay reads the answer the list gives"
    );
}

#[test]
fn a_resume_after_a_refused_plan_call_replays_its_recorded_answer() {
    // The surface refused the plan call without writing a plan. The refusal
    // is recorded as the call's answer, so a wait-resume replays it instead
    // of failing on a missing plan.
    let (mut state, run, approved_action) = waiting_state(
        json!([
            {"call": "call-0", "tool": "plan", "arguments": {"entries": []}, "refused": null},
            {"call": "call-1", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    let refusal = "The plan was not changed: this Task is assigned to another Bot.";
    answer(&mut state, &run, 1, "call-0", refusal, 100);
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.from, 1);
    assert_eq!(resume.calls.len(), 2);
    assert_eq!(resume.approved_action, Some(approved_action));
    assert_eq!(messages.len(), 1, "the refusal ends the history");
    assert_eq!(messages[0].content.as_deref(), Some(refusal));
}

#[test]
fn a_restart_reads_the_skips_a_wait_recorded() {
    // A reply after a handoff asked for a click and then a takeover
    // request: the click is skipped and the request waits. A restart
    // rebuilds the skip list from the wait, and the resume reads the skip
    // at the click's position instead of failing on a missing result.
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let control_request_action = Id::new();
    let request = Id::new();
    let bot_author = Author::Bot(bot);
    let arguments = json!({"reason": "Sign in to the bank, then tell me."});
    let skip_text = "The screen was handed to the User, so this input action did not run. Take a screenshot first, then decide again.";
    let events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            5,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [
                    {"call": "call-1", "tool": "screen_act", "arguments": {"actions": [{"kind": "left_click", "x": 1, "y": 2}], "observe": false}, "refused": null},
                    {"call": "call-2", "tool": "request_control", "arguments": arguments, "refused": null},
                ],
                "usage": null,
            }),
            6,
        ),
        event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": control_request_action,
                "tool": "request_control",
                "arguments": arguments,
            }),
            7,
        ),
        event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": control_request_action,
                "tool": "request_control",
                "status": "succeeded",
                "output": "I asked the User to take control of the screen.",
                "image": null,
            }),
            8,
        ),
        event(
            EventKind::RunWaiting,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "request": request,
                "skipped": [{"call": "call-1", "text": skip_text}],
            }),
            9,
        ),
        event(
            EventKind::RunWaiting,
            Author::User(user),
            Some(user),
            json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "answer": "not_now",
                "request": request,
            }),
            10,
        ),
        event(
            EventKind::RunResumed,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control_request_declined",
                "instruction": "The User could not take over; continue another way.",
            }),
            11,
        ),
    ];
    let mut state = State::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    assert_eq!(
        state.wait_skips.get(&run).map(Vec::len),
        Some(1),
        "the wait's skip list survives the projection"
    );
    let view = state.runs.get(&run).expect("the run").clone();
    let RecoveryPlan::Continue(plan) = prepare_recovery(
        &neha_record::state::SharedState::from_state(state),
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 2, "the click and the request are replayed");
    assert_eq!(resume.skipped.len(), 1);
    assert_eq!(resume.skipped[0].call, "call-1");
    assert_eq!(plan.history.len(), 2, "one result per call");
    assert_eq!(
        plan.history[0].content.as_deref(),
        Some(skip_text),
        "the click's result is its refusal"
    );
}

/// The events that bring one run to a controlled step: a handoff, then
/// the Model's reply and the actions the reply ran before a restart.
fn resumed_after_handoff_events(
    calls: serde_json::Value,
    reply_seq: i64,
    actions: &[(Id, &str, bool)],
) -> (State, neha_record::state::RunView) {
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let bot_author = Author::Bot(bot);
    let mut events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            5,
        ),
        event(
            EventKind::RunWaiting,
            bot_author,
            Some(user),
            json!({"run": run, "reason": "control"}),
            6,
        ),
        event(
            EventKind::RunResumed,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control",
                "instruction": "The User is done with the screen; take a fresh screenshot.",
            }),
            7,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": calls,
                "usage": null,
            }),
            reply_seq,
        ),
    ];
    let mut seq = reply_seq + 1;
    for (action, tool, finished) in actions {
        events.push(event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "arguments": {},
            }),
            seq,
        ));
        seq += 1;
        if !finished {
            continue;
        }
        let mut data = json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": tool,
            "status": "succeeded",
            "output": "ok",
        });
        if *tool == "screenshot" {
            data["image"] = json!("digest");
        }
        events.push(event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            data,
            seq,
        ));
        seq += 1;
    }
    let mut state = State::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let view = state.runs.get(&run).expect("the run").clone();

    (state, view)
}

#[test]
fn a_restart_after_a_screenshot_keeps_the_handoff_guard_on() {
    // The run resumed after a handoff and the Model answered with a
    // screenshot and a click made without its picture. The screenshot
    // finished before the restart; the step did not. The recovery must
    // keep refusing the click, and the Model decides again after it.
    let screenshot = Id::new();
    let (state, view) = resumed_after_handoff_events(
        json!([
            {"call": "same", "tool": "screenshot", "arguments": {}, "refused": null},
            {"call": "same", "tool": "screen_act", "arguments": {"actions": [{"kind": "left_click", "x": 1, "y": 2}], "observe": false}, "refused": null},
        ]),
        8,
        &[(screenshot, "screenshot", true)],
    );
    assert!(state.is_handoff_resume(view.id));
    assert!(
        !state.is_pre_handoff_reply(view.id, 1),
        "the reply was made after the handoff"
    );
    let state = neha_record::state::SharedState::from_state(state);
    let RecoveryPlan::Continue(plan) = prepare_recovery(
        &state,
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 1, "only the screenshot has its result");
    assert!(
        !resume.handoff,
        "the reply is the Model's post-handoff decision: the observation guard decides"
    );
    assert!(
        resume.observation_recorded,
        "the picture finished after the handoff resume, so it is the look the guard needs"
    );
    assert_eq!(plan.history.len(), 1, "the screenshot's result");
    assert_eq!(
        plan.history[0].tool_call_id.as_deref(),
        Some("same"),
        "the click is not replayed as if it ran"
    );
}

#[test]
fn a_restart_after_a_handoff_does_not_count_an_older_screenshot() {
    // The reply took its picture and then asked the User to take over.
    // The User changed the screen and gave it back, so the picture the
    // replay carries is from before the handoff: the recovery keeps the
    // observation guard on and the Model must look again.
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let screenshot = Id::new();
    let takeover = Id::new();
    let request = Id::new();
    let bot_author = Author::Bot(bot);
    let control_request_text = "Sign in to the bank, then tell me.";
    let events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            5,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [
                    {"call": "call-1", "tool": "screenshot", "arguments": {}, "refused": null},
                    {"call": "call-2", "tool": "request_control",
                     "arguments": {"reason": control_request_text}, "refused": null},
                ],
                "usage": null,
            }),
            6,
        ),
        event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({"run": run, "step": 1, "action": screenshot, "tool": "screenshot", "arguments": {}}),
            7,
        ),
        event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": screenshot,
                "tool": "screenshot",
                "status": "succeeded",
                "output": "the picture taken before the takeover",
                "image": "digest",
            }),
            8,
        ),
        event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({"run": run, "step": 1, "action": takeover, "tool": "request_control",
                   "arguments": {"reason": control_request_text}}),
            9,
        ),
        event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": takeover,
                "tool": "request_control",
                "status": "succeeded",
                "output": "I asked the User to take control of the screen.",
            }),
            10,
        ),
        event(
            EventKind::RunWaiting,
            bot_author,
            Some(user),
            json!({"run": run, "reason": "control_request", "text": control_request_text, "request": request}),
            11,
        ),
        event(
            EventKind::RunWaiting,
            Author::User(user),
            Some(user),
            json!({"run": run, "reason": "control", "answer": "take_control", "request": request}),
            12,
        ),
        event(
            EventKind::RunResumed,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control_request_accepted",
                "instruction": "The User is done with the screen; take a fresh screenshot.",
            }),
            13,
        ),
    ];
    let mut state = State::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    assert!(state.is_handoff_resume(run));
    assert!(state.is_pre_handoff_reply(run, 1));
    assert!(
        !state.observed_after_handoff(run),
        "the picture finished before the handoff resume"
    );
    let view = state.runs.get(&run).expect("the run").clone();
    let state = neha_record::state::SharedState::from_state(state);
    let RecoveryPlan::Continue(plan) = prepare_recovery(
        &state,
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 2, "both calls are replayed");
    assert!(resume.recovered, "every call has a result");
    assert!(
        resume.handoff,
        "the reply was made before the handoff: its Computer calls no longer run"
    );
    assert!(
        !resume.observation_recorded,
        "the replayed picture predates the handoff resume"
    );
    assert_eq!(plan.history.len(), 2, "one result per replayed call");
    assert_eq!(
        plan.history[0].content.as_deref(),
        Some("the picture taken before the takeover"),
        "the old picture is the result the Model reads"
    );
}

#[test]
fn a_restart_after_the_skipped_step_does_not_resume_the_approval() {
    // The User allowed the shell card while holding the screen, so the
    // run yielded and the wait recorded the approved call as skipped.
    // The release resumed it, the step completed with the skip in its own
    // record, and then the Space stopped. A restart reads the completed
    // step, so the stale answer never selects the approval path and the
    // old shell command is not dispatched: the run continues at step 2.
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let approval = Id::new();
    let approved = Id::new();
    let skip_text = "The screen was handed to the User before this action ran, so it did not run. Take a fresh screenshot before you decide again.";
    let bot_author = Author::Bot(bot);
    let events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            5,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null}],
                "usage": null,
            }),
            6,
        ),
        event(
            EventKind::ApprovalRequested,
            bot_author,
            Some(user),
            json!({
                "approval": approval,
                "run": run,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": user,
                "action": approved,
                "index": 0,
                "step": 1,
                "call": "call-1",
                "tool": "shell",
                "arguments": {"command": "a"},
                "summary": "shell: a",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "undoable": "no",
            }),
            7,
        ),
        event(
            EventKind::ApprovalDecided,
            Author::User(user),
            Some(user),
            json!({"approval": approval, "run": run, "allow": true, "lasting": false, "user": user}),
            8,
        ),
        event(
            EventKind::RunWaiting,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control",
                "skipped": [{"call": "call-1", "text": skip_text, "index": 0}],
            }),
            9,
        ),
        event(
            EventKind::RunResumed,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control",
                "instruction": "The User is done with the screen; take a fresh screenshot.",
            }),
            10,
        ),
        event(
            EventKind::RunStep,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "usage": null,
                "tool_calls": 1,
                "skipped": [{"call": "call-1", "text": skip_text, "index": 0}],
            }),
            11,
        ),
    ];
    let mut state = neha_record::state::ReplayState::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let view = state.runs.get(&run).expect("the run").clone();
    assert!(view.actions.is_empty(), "the approved action never started");
    assert!(
        state.wait_skips.is_empty(),
        "the completed step's own record replaced the interim skip list"
    );
    assert!(
        !state.is_resumable(&view),
        "the step's record keeps the answer consumed past the restart"
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.next_step, 2, "the completed step does not run again");
    assert!(
        plan.resume.is_none(),
        "no approved action waits: the stale answer selects no resume"
    );
    assert_eq!(plan.history.len(), 2, "the reply and its skipped result");
    assert_eq!(
        plan.history[1].content.as_deref(),
        Some(skip_text),
        "the Model reads the approved call as not run"
    );
}

#[test]
fn a_restart_after_a_later_action_reads_the_skip_the_action_started_with() {
    // The reply asked for a click and then a screenshot the run's consent
    // covers. The click neither ran nor waited: its refusal is checkpointed
    // with the screenshot's start, so the restart reads both results at
    // their positions even though the Model gave the calls one identifier.
    let (mut state, view) = resumed_after_handoff_events(
        json!([
            {"call": "same", "tool": "screen_act", "arguments": {"actions": [{"kind": "left_click", "x": 1, "y": 2}], "observe": false}, "refused": null},
            {"call": "same", "tool": "screenshot", "arguments": {}, "refused": null},
        ]),
        8,
        &[],
    );
    let screenshot = Id::new();
    state
        .apply(&event(
            EventKind::ActionStarted,
            Author::Bot(view.bot),
            Some(view.acting),
            json!({
                "run": view.id,
                "step": 1,
                "action": screenshot,
                "tool": "screenshot",
                "arguments": {},
                "skipped": [{
                    "call": "same",
                    "text": "the click did not run",
                    "index": 0,
                }],
            }),
            9,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ActionFinished,
            Author::Bot(view.bot),
            Some(view.acting),
            json!({
                "run": view.id,
                "step": 1,
                "action": screenshot,
                "tool": "screenshot",
                "status": "succeeded",
                "output": "ok",
                "image": "digest",
            }),
            10,
        ))
        .unwrap();
    let view = state.runs.get(&view.id).expect("the run").clone();
    let state = neha_record::state::SharedState::from_state(state);
    let RecoveryPlan::Continue(plan) = prepare_recovery(
        &state,
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 2, "the click and the screenshot are replayed");
    assert!(resume.recovered, "every call has a result");
    assert_eq!(resume.skipped.len(), 1);
    assert_eq!(resume.skipped[0].index, Some(0));
    assert_eq!(plan.history.len(), 2, "one result per call");
    assert_eq!(
        plan.history[0].content.as_deref(),
        Some("the click did not run"),
        "the click's result is its skip at call zero"
    );
    assert_eq!(
        plan.history[1].tool_call_id.as_deref(),
        Some("same"),
        "the screenshot's result answers the duplicate identifier"
    );
}

#[test]
fn a_restart_reads_a_consumed_approval_through_the_handoff() {
    // The User allowed the shell card, then claimed the screen: the run
    // yielded before the approved call started, and the wait recorded it
    // as skipped. The release resumes through the handoff, so the stale
    // call never runs and the answer no longer selects the approval path.
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let approval = Id::new();
    let approved = Id::new();
    let skip_text = "The screen was handed to the User before this action ran, so it did not run. Take a fresh screenshot before you decide again.";
    let bot_author = Author::Bot(bot);
    let events = vec![
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            1,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            2,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            3,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            4,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": Id::new()}),
            5,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [
                    {"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
                    {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
                ],
                "usage": null,
            }),
            6,
        ),
        event(
            EventKind::ApprovalRequested,
            bot_author,
            Some(user),
            json!({
                "approval": approval,
                "run": run,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": user,
                "action": approved,
                "index": 0,
                "step": 1,
                "call": "call-1",
                "tool": "shell",
                "arguments": {"command": "a"},
                "summary": "shell: a",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "undoable": "no",
            }),
            7,
        ),
        event(
            EventKind::ApprovalDecided,
            Author::User(user),
            Some(user),
            json!({
                "approval": approval,
                "run": run,
                "allow": true,
                "lasting": false,
                "user": user,
            }),
            8,
        ),
        event(
            EventKind::RunWaiting,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control",
                "skipped": [{"call": "call-1", "text": skip_text, "index": 0}],
            }),
            9,
        ),
        event(
            EventKind::RunResumed,
            bot_author,
            Some(user),
            json!({
                "run": run,
                "reason": "control",
                "instruction": "The User is done with the screen; take a fresh screenshot.",
            }),
            10,
        ),
    ];
    let mut state = neha_record::state::ReplayState::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let view = state.runs.get(&run).expect("the run").clone();
    assert!(
        !state.is_resumable(&view),
        "the wait consumed the answer the run stood aside under"
    );
    assert!(state.is_recovering(&view));
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert!(
        resume.handoff,
        "the reply was made before the handoff, so its Computer calls no longer run"
    );
    assert_eq!(resume.from, 1);
    assert!(resume.approved_action.is_none());
    assert_eq!(plan.history.len(), 1, "the skipped call's result");
    assert_eq!(
        plan.history[0].content.as_deref(),
        Some(skip_text),
        "the approved call is recorded as not run"
    );
}

#[test]
fn a_resume_after_a_refused_plan_call_replays_the_refusal() {
    let refusal = "a plan entry needs a title";
    let (state, run, _approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "plan",
             "arguments": {"entries": [{"title": "", "state": "done"}]},
             "refused": refusal},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    // A refused plan call wrote no plan; the reply keeps the refusal.
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");
    assert_eq!(resume.from, 1);
    assert_eq!(messages[0].content.as_deref(), Some(refusal));

    // A recovery of the same step treats the refusal as finished.
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.next_step, 1);
    assert_eq!(
        plan.resume.expect("the step resumes").from,
        1,
        "the refused call is not run again"
    );
}

#[test]
fn a_resume_after_a_memory_call_without_an_answer_uses_the_stand_in() {
    // A record written before the answer event existed keeps no memory
    // result; the resumed step reads a stand-in instead of running the
    // call again.
    let (state, run, _approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "remember",
             "arguments": {"kind": "note", "scope": "owner", "text": "n"}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    let (messages, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.from, 1);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].content.as_deref(),
        Some(REPLAYED_MEMORY_RESULT),
        "an old record falls back to the stand-in"
    );
}

#[test]
fn a_resume_uses_the_ordinal_not_a_repeated_call_id() {
    // Two calls answer under one identifier (a forged or old record). The
    // ordinal picks the second call; matching by identifier would run the
    // first call again under the second call's approval.
    let (state, run, approved_action) = waiting_state(
        json!([
            {"call": "same", "tool": "shell", "arguments": {"command": "first"}, "refused": null},
            {"call": "same", "tool": "shell", "arguments": {"command": "second"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "second"}),
        &[(Id::new(), "shell", json!({"command": "first"}))],
    );
    let expected = approved_action;
    let (_, _history_cursors, resume, _usage) = prepare_resume_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record resumes");

    assert_eq!(resume.from, 1);
    assert_eq!(resume.calls[1].arguments, json!({"command": "second"}));
    assert_eq!(resume.approved_action, Some(expected));
}

#[test]
fn screen_tools_need_a_worker_and_a_model_that_reads_images() {
    let model = |reads_images| ModelView {
        id: Id::new(),
        provider: Id::new(),
        name: "test-model".to_owned(),
        context_limit: 128_000,
        max_output: 8_192,
        reads_images,
        thinks: false,
        tools: true,
        thinking: None,
        thinking_levels: Vec::new(),
        source: None,
        overrides: None,
        display_name: None,
        status: None,
        release_date: None,
        speech: None,
        metadata_unavailable: None,
        field_sources: None,
        pricing: None,
        scope: neha::usage::ProviderScope::Space,
        is_default: false,
        realtime: None,
    };
    let computer = |kind: &str| ComputerView {
        id: Id::new(),
        owner: Id::new(),
        kind: kind.to_owned(),
        online: true,
        working_dir: "/tmp/workspace".to_owned(),
        name: "Computer".to_owned(),
        sharing: neha::record::ComputerSharing::Shared,
        space: true,
        screen_geometry: None,
        paired: None,
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: vec![],
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: false,
        supports_full_access: false,
        supports_cwd: false,
        execution_policy: None,
        app_grants: Vec::new(),
        require_foreground_consent: None,
        update_policy: None,
        path_style: Default::default(),
        sandboxed: None,
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    };

    let workers = ComputerLinks::with_hosted_workers();
    let process_local = ComputerLinks::new();
    assert!(
        screens_offered_in(&model(true), &computer("hosted"), &workers),
        "a worker-backed Hosted Computer with a reading Model has a screen"
    );
    assert!(
        !screens_offered_in(&model(true), &computer("hosted"), &process_local),
        "a process-local Hosted Computer has no desktop to work"
    );
    assert!(
        !screens_offered_in(&model(false), &computer("hosted"), &workers),
        "a screenshot needs a Model that reads images"
    );
    assert!(
        !screens_offered_in(&model(true), &computer("local"), &workers),
        "a Local Computer has no screen"
    );
    assert!(
        browsers_offered_in(&computer("hosted"), &workers),
        "a worker-backed Hosted Computer offers semantic browser tools to any Model"
    );
    assert!(
        !browsers_offered_in(&computer("hosted"), &process_local),
        "a process-local Hosted Computer has no browser to drive"
    );
    assert!(
        !browsers_offered_in(&computer("local"), &workers),
        "a Local Computer has no Hosted browser"
    );
}

#[tokio::test]
async fn local_app_actions_require_the_computer_owner_at_approval_and_dispatch() {
    use crate::computer_link::{AccessCapabilities, ScreenDeclaration};
    use neha_computer::ComputerRuntime as _;
    use neha_loop::Recorder as _;
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    // App control is offered only while the owner watches the Run.
    space.plane.state.write().unwrap().attended_runs.insert(run);
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let workspace = tempfile::tempdir().unwrap();
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    let call = LoopCall {
        call: "read-windows".into(),
        tool: "app_windows".into(),
        arguments: json!({}),
        ..LoopCall::default()
    };
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), vec![call.clone()]);
    let describe = |kind: &str, computer_owner| {
        let mut state = space.plane.state.write().unwrap();
        let view = state.computers.get_mut(&runtime.computer).unwrap();
        view.kind = kind.into();
        view.owner = computer_owner;
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    space.plane.links.connect_with_origin(
        runtime.computer,
        tx,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(false),
            local_viewing: false,
            local_control: false,
            apps: true,
            has_app_driver: true,
            supports_text_input: false,
            supports_horizontal_wheel: false,
            supports_app_scroll_target: true,
            os: None,
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "atspi".into(),
                state: "granted".into(),
            }],
        },
    );
    for (kind, computer_owner) in [("hosted", owner), ("local", Id::new())] {
        describe(kind, computer_owner);
        assert!(matches!(
            recorder
                .approve(1, &call, Id::new(), &[], false)
                .await
                .unwrap(),
            neha_loop::Authorization::Refuse(_)
        ));
    }
    describe("local", owner);
    // Without the `local_app_control` experimental feature enabled, even the
    // Local Computer's owner is refused at approval and dispatch.
    assert!(matches!(
        recorder
            .approve(1, &call, Id::new(), &[], false)
            .await
            .unwrap(),
        neha_loop::Authorization::Refuse(ref reason)
            if reason == neha::computer::LOCAL_APP_CONTROL_REFUSAL
    ));
    let refused_action = runtime
        .execute(neha_loop::tools::action("app_windows", "{}").unwrap())
        .await;
    assert_eq!(refused_action.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        refused_action.output.text,
        neha::computer::LOCAL_APP_CONTROL_REFUSAL
    );

    let mut owner_account = account(false);
    owner_account.id = owner;
    crate::commands::feature_flags::labs_set_command(
        &space.context().accounts_env(),
        &owner_account,
        Id::new(),
        "enable-local-app-control".into(),
        neha::surface::LabsSet {
            key: "local_app_control".to_owned(),
            enabled: Some(true),
        },
    )
    .await
    .unwrap();

    assert!(matches!(
        recorder
            .approve(1, &call, Id::new(), &[], false)
            .await
            .unwrap(),
        neha_loop::Authorization::Wait(_)
    ));
    let approval = space.plane.state.read().unwrap().runs[&run]
        .approval
        .unwrap();
    let card = space
        .plane
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .unwrap()
        .unwrap();
    // First use of the Local Computer keeps the unified FirstUseLocal card,
    // which now also covers application control; no separate app-control
    // wall is stacked on an already consented machine.
    assert_eq!(card.reason, neha::record::ApprovalReason::FirstUseLocal);
    assert_eq!(
        card.lasting_scope,
        Some(neha::record::ApprovalScope::LocalComputer {
            computer: runtime.computer
        })
    );
    let mut user = account(false);
    user.id = owner;
    crate::commands::approvals::approval_decide(
        &space.context().approvals_env(),
        &user,
        Id::new(),
        "local-first-use-answer".into(),
        approval,
        true,
        true,
        None,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        // The unified first-use answer records the owner's machine consent
        // and policy rather than minting per-tool app-control rules.
        assert!(state.first_use_allowed(bot, owner, runtime.computer));
        assert!(state.rules_of(bot).is_empty());
        assert!(!state.screen_run_allowed(run));
    }
    // Replay dispatch directly, as after a prior approval. Changing ownership
    // or moving to Hosted must still stop the action before the inner runtime.
    for (kind, computer_owner) in [("local", Id::new()), ("hosted", owner)] {
        describe(kind, computer_owner);
        let result = runtime
            .execute(neha_loop::tools::action("app_windows", "{}").unwrap())
            .await;
        assert_eq!(result.status, neha_computer::ActionStatus::Failed);
        assert!(
            !result.output.text.is_empty(),
            "the refusal reaches the caller: {:?}",
            result.output.text
        );
    }
}

#[tokio::test]
async fn local_computer_transient_disconnect_keeps_prompt_and_tools_byte_identical() {
    use crate::computer_link::{AccessCapabilities, HelloMetadata, ScreenDeclaration};
    use neha_computer::channel::CHANNEL_VERSION;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let computer = {
        let mut state = space.plane.state.write().unwrap();
        let computer = state.bots[&bot].computer;
        let view = state.computers.get_mut(&computer).unwrap();
        view.kind = "local".to_owned();
        // The default "This computer" record keeps an empty working directory:
        // the prompt's default directory comes only from the greeting report.
        view.working_dir = String::new();
        computer
    };
    let links: &crate::computer_link::ComputerLinks = &space.plane.links;
    let (frames, _outgoing) = tokio::sync::mpsc::channel(1);
    let link = links.connect_with_hello_and_office_python(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(true),
            local_viewing: true,
            local_control: true,
            apps: true,
            has_app_driver: true,
            ..ScreenDeclaration::default()
        },
        CHANNEL_VERSION,
        None,
        HelloMetadata::default(),
        Some("/opt/office/bin/python".to_owned()),
    );
    links.set_reported_workspace(&link, Some("/tmp/workspace".to_owned()));
    let render = || {
        let state = space.plane.state.read().unwrap();
        let shared = neha_record::state::SharedState::from_state(state.clone());
        // Derive the offer from the real links so a capability lost across the
        // disconnect changes either the tools or the guide text.
        let screens = {
            let view = state.computers.get(&computer).expect("the Local Computer");
            let app_tools = links.offers_apps(view, owner);
            neha_bot::run::ScreenOffer {
                hosted_images: false,
                hosted_browser: false,
                app_tools,
                takeover: owner == view.owner
                    && neha_record::state::StateAccess::is_solo_owner_container(
                        &*state, chat, owner,
                    )
                    && (links.supports_local_control(computer) || app_tools),
            }
        };
        let (tools, skills) = neha_bot::run::run_tools_and_skills_with_budget(
            &shared,
            bot,
            owner,
            false,
            false,
            screens,
            Some(run),
            Some(chat),
            Some(links),
            0,
        );
        let system = neha_bot::run::prompt_for_with_previews_and_memories_and_capabilities(
            &shared,
            "Scout",
            bot,
            chat,
            run,
            owner,
            &skills,
            "",
            &[],
            Some(links),
            &[],
            neha_bot::run::PromptCapabilities::default(),
        );
        (system, serde_json::to_vec(&tools).expect("tools serialize"))
    };
    let before = render();
    assert!(
        before
            .0
            .contains("Your default directory on this machine is"),
        "the reported workspace renders the default directory: {}",
        before.0
    );
    assert!(links.supports_local_control(computer));
    assert!(links.has_app_driver(computer, "local"));
    assert_eq!(
        links.local_office_python(computer).as_deref(),
        Some("/opt/office/bin/python")
    );
    assert_eq!(links.supports_file_edit_window(computer), Some(false));
    assert_eq!(
        links.reported_workspace(computer).as_deref(),
        Some("/tmp/workspace")
    );

    assert!(links.disconnect(&link));
    assert!(links.supports_local_control(computer));
    assert!(links.has_app_driver(computer, "local"));
    assert_eq!(
        links.local_office_python(computer).as_deref(),
        Some("/opt/office/bin/python")
    );
    assert_eq!(links.supports_file_edit_window(computer), Some(false));
    assert_eq!(
        links.reported_workspace(computer).as_deref(),
        Some("/tmp/workspace")
    );
    let after = render();
    assert_eq!(
        after.0, before.0,
        "the system prompt stays byte-identical across a transient Local disconnect"
    );
    assert_eq!(
        after.1, before.1,
        "tools[] stays byte-identical across a transient Local disconnect"
    );

    links.clear_metadata(computer);
    assert!(!links.supports_local_control(computer));
    assert!(!links.has_app_driver(computer, "local"));
    assert_eq!(links.local_office_python(computer), None);
    assert_eq!(links.supports_file_edit_window(computer), None);
    assert_eq!(links.reported_workspace(computer), None);
    let cleared = render();
    assert_ne!(
        cleared.0, before.0,
        "clearing metadata returns the prompt to the never-handshaked default"
    );
    assert_ne!(
        cleared.1, before.1,
        "clearing metadata returns tools[] to the never-handshaked default"
    );
}

#[tokio::test]
async fn unattended_app_act_is_refused_in_preflight_even_with_ask_rule_or_secret_fill() {
    use crate::computer_link::{AccessCapabilities, ScreenDeclaration};
    use neha::record::RuleEffect;
    use neha::vault::{VaultBots, VaultKind, VaultTemplate};
    use neha_computer::ComputerRuntime as _;
    use neha_loop::Recorder as _;
    use neha_record::state::{RuleView, VaultView};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    // Leave `run` out of `state.attended_runs` so it is an unattended Run.
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let workspace = tempfile::tempdir().unwrap();
    let runtime = vault_runtime(&space, (owner, bot, chat, run), workspace.path());
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    space.plane.links.connect_with_origin(
        runtime.computer,
        tx,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(false),
            local_viewing: false,
            local_control: false,
            apps: true,
            has_app_driver: true,
            supports_text_input: false,
            supports_horizontal_wheel: false,
            supports_app_scroll_target: true,
            os: None,
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "atspi".into(),
                state: "granted".into(),
            }],
        },
    );
    {
        let mut state = space.plane.state.write().unwrap();
        let view = state.computers.get_mut(&runtime.computer).unwrap();
        view.kind = "local".into();
        view.owner = owner;
        state
            .first_use_allowed
            .insert((bot, owner, runtime.computer));
        // Add an explicit Ask rule for `app_act` AND a saved Vault secret so
        // both the explicit-Ask and forced-secret-fill branches would wait for
        // approval if preflight failed to refuse the unattended Run first.
        state.rules.push(RuleView {
            rule: Id::new(),
            bot,
            user: owner,
            effect: RuleEffect::Ask,
            tool: neha_loop::tools::APP_ACT.to_owned(),
            command_prefix: None,
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
            screen: false,
            app_computer: None,
            computer: Some(runtime.computer),
            seq: Seq::from_i64(10).unwrap(),
        });
        state.vault.push(VaultView {
            entry: Id::new(),
            owner,
            kind: VaultKind::Secret,
            name: "github_login".to_owned(),
            label: "GitHub".to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            template: Some(VaultTemplate::Login),
            schema: None,
            values: None,
            ephemeral_run: None,
            sealed: Some(Id::new()),
            seq: Seq::from_i64(11).unwrap(),
        });
    }
    let mut owner_account = account(false);
    owner_account.id = owner;
    crate::commands::feature_flags::labs_set_command(
        &space.context().accounts_env(),
        &owner_account,
        Id::new(),
        "enable-local-app-control-unattended".into(),
        neha::surface::LabsSet {
            key: "local_app_control".to_owned(),
            enabled: Some(true),
        },
    )
    .await
    .unwrap();

    let click_call = LoopCall {
        call: "click-unattended".into(),
        tool: neha_loop::tools::APP_ACT.into(),
        arguments: json!({
            "app": "WeChat",
            "actions": [{"kind": "click", "target": "@obs-1:e1"}]
        }),
        ..LoopCall::default()
    };
    let secret_call = LoopCall {
        call: "secret-unattended".into(),
        tool: neha_loop::tools::APP_ACT.into(),
        arguments: json!({
            "app": "WeChat",
            "actions": [{
                "kind": "type_secret",
                "target": "@obs-1:e2",
                "entry": "github_login",
                "field": "password"
            }]
        }),
        ..LoopCall::default()
    };
    let mut recorder = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, run),
        vec![click_call.clone(), secret_call.clone()],
    );
    for (index, call) in [(0, &click_call), (1, &secret_call)] {
        let auth = recorder
            .approve(1, call, Id::new(), &[], false)
            .await
            .unwrap();
        assert!(
            matches!(
                auth,
                neha_loop::Authorization::Refuse(ref reason)
                    if reason == "app control requires the machine owner watching this conversation"
            ),
            "case {index} must refuse in preflight instead of creating an Approval Card: {auth:?}"
        );
        assert!(
            space.plane.state.read().unwrap().runs[&run]
                .approval
                .is_none(),
            "case {index} must not leave a waiting Approval Card"
        );
    }
    // Dispatch must also refuse an unattended Run even if reached directly.
    let refused_action = runtime
        .execute(neha_loop::tools::action("app_windows", "{}").unwrap())
        .await;
    assert_eq!(refused_action.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        refused_action.output.text,
        neha::computer::LOCAL_APP_CONTROL_REFUSAL
    );
}

/// One real JPEG, as a Computer sends it.
fn test_jpeg() -> Vec<u8> {
    neha_computer::encode_picture(&[0u8; 12], 2, 2)
        .expect("a JPEG")
        .bytes
        .to_vec()
}

/// The run one replay test resumes: a screenshot, then a shell that waits.
fn screenshot_waiting_state(
    image: Option<&str>,
) -> (
    neha_record::state::ReplayState,
    neha_record::state::RunView,
    Id,
) {
    waiting_state_with(
        json!([
            {"call": "call-1", "tool": "screenshot", "arguments": {}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        1,
        "shell",
        json!({"command": "b"}),
        &[(Id::new(), "screenshot", json!({}))],
        image,
    )
}

#[tokio::test]
async fn a_replayed_screenshot_carries_the_picture_its_record_names() {
    let space = TestSpace::open().await;
    let bytes = test_jpeg();
    let digest = space.plane.blobs.put_slice(&bytes).await.unwrap();
    let (state, run, approved_action) = screenshot_waiting_state(Some(&digest));

    let pictures = super::super::recorded_pictures(
        space.deps().plane.blobs.as_ref(),
        space.deps().plane.computer.as_ref(),
        &run,
    )
    .await;
    let (messages, _history_cursors, resume, _usage) =
        prepare_resume_replay(&state, &run, &McpCatalog::default(), &pictures)
            .expect("the record resumes");

    assert_eq!(
        resume.from, 1,
        "the recorded screenshot replays instead of running again"
    );
    assert_eq!(resume.approved_action, Some(approved_action));
    assert_eq!(
        messages.len(),
        1,
        "the screenshot's result ends the history"
    );
    let picture = messages[0]
        .pictures
        .first()
        .expect("the replayed result carries the picture the record names");
    assert_eq!(picture.bytes.as_ref(), bytes.as_slice());
    assert_eq!(
        messages[0].content.as_deref(),
        Some("ok"),
        "the picture travels beside the result's text"
    );
}

#[tokio::test]
async fn a_replayed_picture_that_does_not_decode_is_not_forwarded() {
    let space = TestSpace::open().await;
    // The bytes are stored under their own digest, so the recorded digest
    // matches: only the decode can tell they are no picture.
    let bytes = b"not a JPEG".to_vec();
    let digest = space.plane.blobs.put_slice(&bytes).await.unwrap();
    let (state, run, _approved_action) = screenshot_waiting_state(Some(&digest));

    let pictures = super::super::recorded_pictures(
        space.deps().plane.blobs.as_ref(),
        space.deps().plane.computer.as_ref(),
        &run,
    )
    .await;
    assert!(
        pictures.is_empty(),
        "bytes that do not decode are no picture"
    );
    let (messages, _history_cursors, _resume, _usage) =
        prepare_resume_replay(&state, &run, &McpCatalog::default(), &pictures)
            .expect("the record resumes");
    assert!(
        messages[0].pictures.is_empty(),
        "no image reaches the Model"
    );
    assert_eq!(
        messages[0].content.as_deref(),
        Some("ok"),
        "the action's text still replays"
    );
}

#[tokio::test]
async fn a_replayed_picture_that_does_not_match_its_digest_is_not_forwarded() {
    let space = TestSpace::open().await;
    // The record names a real JPEG's digest, but the store answers with
    // other bytes: a corrupted store must not put them in front of the
    // Model as the recorded picture.
    let recorded = test_jpeg();
    let digest = neha::blob::digest(&recorded);
    space
        .plane
        .blobs
        .put_unchecked(&digest, &test_jpeg_other())
        .await
        .unwrap();
    let (state, run, _approved_action) = screenshot_waiting_state(Some(&digest));

    let pictures = super::super::recorded_pictures(
        space.deps().plane.blobs.as_ref(),
        space.deps().plane.computer.as_ref(),
        &run,
    )
    .await;
    assert!(
        pictures.is_empty(),
        "bytes that do not hash to the recorded digest are no picture"
    );
    let (messages, _history_cursors, _resume, _usage) =
        prepare_resume_replay(&state, &run, &McpCatalog::default(), &pictures)
            .expect("the record resumes");
    assert!(
        messages[0].pictures.is_empty(),
        "no image reaches the Model"
    );
}

/// Another real JPEG, different from [`test_jpeg`].
fn test_jpeg_other() -> Vec<u8> {
    neha_computer::encode_picture(&[0xff; 12], 2, 2)
        .expect("a JPEG")
        .bytes
        .to_vec()
}

#[test]
fn a_recovery_continues_at_the_step_after_the_completed_one() {
    let action = Id::new();
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(action, "write_file", json!({"path": "a", "content": "a"}))],
        None,
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.next_step, 2);
    assert_eq!(
        plan.history.len(),
        3,
        "the user message and the completed step replay"
    );
    assert!(
        plan.resume.is_none(),
        "the next Model call starts a fresh step"
    );
    assert!(plan.unknown.is_none());
}

#[test]
fn a_recovery_replays_a_completed_step_with_a_memory_call() {
    // A completed step asked to remember something and then wrote a File.
    // The memory call's recorded answer and the action's result replay.
    let (mut state, run) = recovering_state(
        json!([
            {"call": "call-1", "tool": "remember",
             "arguments": {"kind": "note", "scope": "owner", "text": "n"}, "refused": null},
            {"call": "call-2", "tool": "write_file",
             "arguments": {"path": "a", "content": "a"}, "refused": null},
        ]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        None,
    );
    let recorded = "{\"memory\":\"recorded\"}";
    answer(&mut state, &run, 1, "call-1", recorded, 100);
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.next_step, 2);
    assert_eq!(
        plan.history.len(),
        4,
        "the user Message, the assistant Message, and two results"
    );
    assert_eq!(
        plan.history[2].content.as_deref(),
        Some(recorded),
        "the recorded answer replays, not a stand-in"
    );
    assert!(plan.resume.is_none());
}

#[test]
fn a_recovery_resumes_after_a_memory_call_before_a_recorded_action() {
    // The step asked to remember something, then wrote a File, and the
    // Space stopped before recording the step. The memory call's answer
    // replays and the write's result replays.
    let (mut state, run) = recovering_state(
        json!([
            {"call": "call-1", "tool": "write_file",
             "arguments": {"path": "a", "content": "a"}, "refused": null},
        ]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        Some((
            json!([
                {"call": "call-2", "tool": "remember",
                 "arguments": {"kind": "note", "scope": "owner", "text": "n"}, "refused": null},
                {"call": "call-3", "tool": "write_file",
                 "arguments": {"path": "b", "content": "b"}, "refused": null},
            ]),
            vec![(
                Id::new(),
                "write_file",
                json!({"path": "b", "content": "b"}),
                true,
            )],
        )),
    );
    let recorded = "{\"memory\":\"recorded\"}";
    answer(&mut state, &run, 2, "call-2", recorded, 200);
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 2);
    assert!(resume.recovered, "every call already has its evidence");
    assert_eq!(
        plan.history.len(),
        5,
        "the first step replays, then the memory answer and the write's result"
    );
    assert_eq!(
        plan.history[3].content.as_deref(),
        Some(recorded),
        "the memory answer replays from the record"
    );
}

#[test]
fn a_recovery_restarts_at_a_memory_call_that_never_ran() {
    // The reply was recorded, then the Space stopped before the first
    // call ran: the scan stops at the memory call and the resumed step
    // runs it, so its entry is written once and its answer is real.
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        Some((
            json!([
                {"call": "call-2", "tool": "remember",
                 "arguments": {"kind": "note", "scope": "owner", "text": "A"}, "refused": null},
                {"call": "call-3", "tool": "write_file",
                 "arguments": {"path": "b", "content": "b"}, "refused": null},
            ]),
            Vec::new(),
        )),
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 0);
    assert!(!resume.recovered, "the step runs its calls again");
    assert_eq!(resume.calls[0].tool, "remember");
    assert_eq!(resume.calls[1].tool, "write_file");
    assert_eq!(
        plan.history.len(),
        3,
        "the first step replays and no result stands in for the memory call"
    );
    assert!(
        !plan.history.iter().any(|message| message
            .content
            .as_deref()
            .is_some_and(|text| text == REPLAYED_MEMORY_RESULT)),
        "the resumed step does not read a stand-in"
    );
}

#[test]
fn a_recovery_resumes_after_a_recorded_memory_answer() {
    // The memory call answered, then the Space stopped before the shell
    // call ran: the scan stops at the shell call, and the memory answer
    // replays from the record instead of running the call again.
    let (mut state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        Some((
            json!([
                {"call": "call-2", "tool": "remember",
                 "arguments": {"kind": "note", "scope": "owner", "text": "A"}, "refused": null},
                {"call": "call-3", "tool": "shell",
                 "arguments": {"command": "true"}, "refused": null},
            ]),
            Vec::new(),
        )),
    );
    let recorded = "{\"memory\":\"recorded\"}";
    answer(&mut state, &run, 2, "call-2", recorded, 200);
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 1);
    assert!(!resume.recovered);
    assert_eq!(resume.calls[1].tool, "shell");
    assert_eq!(
        plan.history
            .last()
            .and_then(|message| message.content.as_deref()),
        Some(recorded),
        "the history ends with the recorded memory answer"
    );
}

#[test]
fn a_recovery_resumes_after_a_recorded_load_tools_answer() {
    // The load answered, then the Space stopped before the shell call ran:
    // the answer replays and the scan continues at the shell call.
    let (mut state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        Some((
            json!([
                {"call": "call-2", "tool": "load_tools",
                 "arguments": {"tools": ["docs/tool-7"]}, "refused": null},
                {"call": "call-3", "tool": "shell",
                 "arguments": {"command": "true"}, "refused": null},
            ]),
            Vec::new(),
        )),
    );
    let recorded = "{\"loaded\":[\"mcp__docs__tool-7\"]}";
    answer(&mut state, &run, 2, "call-2", recorded, 200);
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(
        resume.from, 1,
        "the answered load replays and the scan continues at the shell call"
    );
    assert_eq!(resume.calls[1].tool, "shell");
    assert_eq!(
        plan.history
            .last()
            .and_then(|message| message.content.as_deref()),
        Some(recorded),
        "the history ends with the recorded load answer"
    );
}

#[test]
fn a_recovery_restarts_at_a_load_tools_call_that_never_ran() {
    // The reply was recorded, then the Space stopped before the load ran:
    // the resumed step runs the load, so its answer is recorded once.
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(
            Id::new(),
            "write_file",
            json!({"path": "a", "content": "a"}),
        )],
        Some((
            json!([
                {"call": "call-2", "tool": "load_tools",
                 "arguments": {"tools": ["docs/tool-7"]}, "refused": null},
                {"call": "call-3", "tool": "shell",
                 "arguments": {"command": "true"}, "refused": null},
            ]),
            Vec::new(),
        )),
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan.resume.expect("the step resumes");
    assert_eq!(resume.from, 0, "the load answers on the resumed step");
    assert_eq!(resume.calls[0].tool, "load_tools");
    assert!(!resume.recovered, "the step runs its calls again");
}

#[test]
fn a_recovery_replays_a_step_whose_actions_all_finished() {
    let (first, second) = (Id::new(), Id::new());
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(first, "write_file", json!({"path": "a", "content": "a"}))],
        Some((
            json!([{"call": "call-2", "tool": "write_file", "arguments": {"path": "b", "content": "b"}, "refused": null}]),
            vec![(
                second,
                "write_file",
                json!({"path": "b", "content": "b"}),
                true,
            )],
        )),
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the record recovers") else {
        panic!("expected a continuation");
    };
    assert_eq!(plan.next_step, 2);
    assert_eq!(
        plan.history.len(),
        4,
        "the resumed history ends after the recorded results"
    );
    let resume = plan.resume.expect("the recorded reply resumes the step");
    assert_eq!(resume.step, 2);
    assert_eq!(resume.from, 1);
    assert!(resume.recovered, "every call already has its result");
    assert!(resume.approved_action.is_none());
    assert!(plan.unknown.is_none());
}

#[test]
fn a_servers_write_is_not_verified_from_the_computers_disk() {
    let action = |tool: &str, server: Option<Id>| neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: tool.to_owned(),
        arguments: json!({"path": "note.txt", "content": "asked"}),
        server,
        skill: None,
        script: None,
        script_sha256: None,
        finished: false,
        status: neha::record::ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    assert!(super::super::a_write_can_be_verified(&action(
        "write_file",
        None
    )));
    assert!(!super::super::a_write_can_be_verified(&action(
        "write_file",
        Some(Id::new())
    )));
    assert!(!super::super::a_write_can_be_verified(&action(
        "shell", None
    )));
}

#[test]
fn a_replayed_step_names_the_tool_as_the_model_did() {
    let server = Id::new();
    let arguments = json!({"query": "x"});
    let reply = neha::record::RunReply {
        consumed_deliveries: Vec::new(),
        run: Id::new(),
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("checking".to_owned()),
        calls: vec![neha::record::RecordedCall {
            call: "call-1".to_owned(),
            tool: "search".to_owned(),
            server: Some(server),
            model_name: Some("mcp__docs__search".to_owned()),
            arguments: arguments.clone(),
            refused: None,
        }],
        usage: None,
        decision: None,

        web_activities: Vec::new(),
    };
    let action = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "search".to_owned(),
        arguments,
        server: Some(server),
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: "found".to_owned(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    let mut history = Vec::new();
    super::super::append_replay(
        &neha_record::state::ReplayState::default(),
        &empty_history_snapshot(),
        Id::new(),
        &mut history,
        1,
        &reply,
        &[&action],
        &[],
        &super::super::McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a step whose server changed still replays");
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].tool_calls[0].name, "mcp__docs__search");
    assert_eq!(history[1].tool_call_id.as_deref(), Some("call-1"));
}

#[test]
fn a_servers_tool_is_never_a_record_operation() {
    let call = |tool: &str, server: Option<Id>| neha::record::RecordedCall {
        call: "call-1".to_owned(),
        tool: tool.to_owned(),
        server,
        model_name: server.map(|_| format!("mcp__docs__{tool}")),
        arguments: json!({}),
        refused: None,
    };
    // The loop's own tools are record operations only under their own
    // names; a server's tool that shares a name is an action.
    assert!(super::super::is_plan_call(&call("plan", None)));
    assert!(!super::super::is_plan_call(&call("plan", Some(Id::new()))));
    assert!(super::super::is_memory_call(&call("remember", None)));
    assert!(!super::super::is_memory_call(&call(
        "remember",
        Some(Id::new())
    )));
    // A Group read is a Record operation too: it asks no approval, and a
    // server's tool that shares its name is still an action.
    assert!(super::super::is_memory_call(&call("group_read", None)));
    assert!(super::super::is_memory_call(&call("group_search", None)));
    // A Library search is a Record operation too: its answer replays from
    // the record and no action is recorded for it.
    assert!(super::super::is_memory_call(&call("library_search", None)));
    assert!(!super::super::is_memory_call(&call(
        "library_search",
        Some(Id::new())
    )));
    // A Canvas read and edit are Record operations too: their answers replay
    // from the record and no action is recorded for them.
    assert!(super::super::is_memory_call(&call("canvas_read", None)));
    assert!(super::super::is_memory_call(&call("canvas_edit", None)));
    assert!(!super::super::is_memory_call(&call(
        "group_read",
        Some(Id::new())
    )));
    assert!(!super::super::is_memory_call(&call(
        "canvas_edit",
        Some(Id::new())
    )));
    assert!(!super::super::is_plan_call(&call("shell", None)));
    assert!(!super::super::is_memory_call(&call("plan", None)));
}

#[test]
fn a_replayed_step_replays_a_servers_plan_named_tool_as_an_action() {
    // A server may offer a tool named `plan`; the record keeps the
    // server's identity, and the replay reads its recorded action instead
    // of a plan write that never existed.
    let server = Id::new();
    let reply = neha::record::RunReply {
        consumed_deliveries: Vec::new(),
        run: Id::new(),
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("checking".to_owned()),
        calls: vec![neha::record::RecordedCall {
            call: "call-1".to_owned(),
            tool: "plan".to_owned(),
            server: Some(server),
            model_name: Some("mcp__docs__plan".to_owned()),
            arguments: json!({"query": "x"}),
            refused: None,
        }],
        usage: None,
        decision: None,

        web_activities: Vec::new(),
    };
    let action = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "plan".to_owned(),
        arguments: json!({"query": "x"}),
        server: Some(server),
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: "planned".to_owned(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    let mut history = Vec::new();
    super::super::append_replay(
        &neha_record::state::ReplayState::default(),
        &empty_history_snapshot(),
        Id::new(),
        &mut history,
        1,
        &reply,
        &[&action],
        &[],
        &super::super::McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a server's plan tool replays as its action");
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].tool_calls[0].name, "mcp__docs__plan");
    assert_eq!(
        history[1].content.as_deref(),
        Some("planned"),
        "the action's result answers the call"
    );
}

#[test]
fn a_completed_step_replays_the_calls_it_did_not_run() {
    // A step resumed after a handoff records a result for the calls it no
    // longer ran, with the text the Model read. The replay puts each
    // result at its call's position and invents no action for them.
    let run = Id::new();
    let recorded_call =
        |call: &str, tool: &str, arguments: serde_json::Value| neha::record::RecordedCall {
            call: call.to_owned(),
            tool: tool.to_owned(),
            server: None,
            model_name: None,
            arguments,
            refused: None,
        };
    let reply = neha::record::RunReply {
        consumed_deliveries: Vec::new(),
        run,
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("I will look, then click and type".to_owned()),
        calls: vec![
            recorded_call("call-1", "screenshot", json!({})),
            recorded_call(
                "call-2",
                "screen_act",
                json!({"actions": [{"kind": "left_click", "x": 1, "y": 2}], "observe": false}),
            ),
            recorded_call(
                "call-3",
                "screen_act",
                json!({"actions": [{"kind": "type", "text": "hi"}], "observe": false}),
            ),
        ],
        usage: None,
        decision: None,

        web_activities: Vec::new(),
    };
    let screenshot = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "screenshot".to_owned(),
        arguments: json!({}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: "a picture".to_owned(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    let skipped = vec![
        neha::record::SkippedCall {
            call: "call-2".to_owned(),
            text: "the click did not run".to_owned(),
            index: Some(1),
        },
        neha::record::SkippedCall {
            call: "call-3".to_owned(),
            text: "the typing did not run".to_owned(),
            index: Some(2),
        },
    ];
    let mut history = Vec::new();
    super::super::append_replay(
        &neha_record::state::ReplayState::default(),
        &empty_history_snapshot(),
        run,
        &mut history,
        1,
        &reply,
        &[&screenshot],
        &skipped,
        &super::super::McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a step with skipped calls replays");

    assert_eq!(history.len(), 4);
    assert_eq!(history[0].tool_calls.len(), 3);
    assert_eq!(
        history[1..]
            .iter()
            .map(|message| message.content.clone().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec![
            "a picture".to_owned(),
            "the click did not run".to_owned(),
            "the typing did not run".to_owned(),
        ]
    );
    assert_eq!(
        history[2].tool_call_id.as_deref(),
        Some("call-2"),
        "each result answers its own call"
    );
}

#[test]
fn a_replayed_step_replays_a_plan_call_from_before_the_tool_existed() {
    // A record written before the plan tool existed keeps a Model call to
    // the unknown tool as a refused call and the failed action the loop
    // started for it. The replay consumes that action and answers with the
    // recorded failure, so the step's results still line up.
    let reply = neha::record::RunReply {
        consumed_deliveries: Vec::new(),
        run: Id::new(),
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("checking".to_owned()),
        calls: vec![neha::record::RecordedCall {
            call: "call-1".to_owned(),
            tool: "plan".to_owned(),
            server: None,
            model_name: None,
            arguments: json!({"entries": []}),
            refused: Some("the tool \"plan\" is not offered".to_owned()),
        }],
        usage: None,
        decision: None,

        web_activities: Vec::new(),
    };
    let action = neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "plan".to_owned(),
        arguments: json!({"entries": []}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Failed,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: Some("the tool \"plan\" is not offered".to_owned()),
        image: None,
        computer: None,
        refused_reason: None,
        refused_computer: None,
    };
    let mut history = Vec::new();
    super::super::append_replay(
        &neha_record::state::ReplayState::default(),
        &empty_history_snapshot(),
        Id::new(),
        &mut history,
        1,
        &reply,
        &[&action],
        &[],
        &super::super::McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a plan call from before the tool replays as its failure");
    assert_eq!(history.len(), 2);
    assert!(
        history[1]
            .content
            .as_deref()
            .is_some_and(|content| content.contains("the tool \"plan\" is not offered")),
        "the Model reads the failure the record kept: {:?}",
        history[1].content
    );
}

#[test]
fn a_recovery_replays_a_plan_call_from_before_the_tool_existed() {
    // The Space stopped after the failed action, before the step finished.
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let action = Id::new();
    let mut state = neha_record::state::ReplayState::default();
    for event in [
        event(
            EventKind::UserJoined,
            Author::User(user),
            None,
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            2,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            3,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            4,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(user),
            Some(user),
            json!({"message": message, "chat": chat, "text": "go", "run": run}),
            5,
        ),
        event(
            EventKind::RunQueued,
            Author::Bot(bot),
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
            6,
        ),
        event(
            EventKind::RunStarted,
            Author::Bot(bot),
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
            7,
        ),
        event(
            EventKind::RunReply,
            Author::Bot(bot),
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "call-1",
                    "tool": "plan",
                    "arguments": {"entries": []},
                    "refused": "the tool \"plan\" is not offered",
                }],
                "usage": null,
            }),
            8,
        ),
        event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(user),
            json!({"run": run, "step": 1, "action": action, "tool": "plan", "arguments": {"entries": []}}),
            9,
        ),
        event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            Some(user),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "plan",
                "status": "failed",
                "error": "the tool \"plan\" is not offered",
                "output": "",
            }),
            10,
        ),
    ] {
        state.apply(&event).expect("the fabricated record applies");
    }
    let view = state.runs.get(&run).expect("the run").clone();
    let plan = prepare_recovery_replay(
        &state,
        &view,
        &super::super::McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the historical plan call recovers");
    let RecoveryPlan::Continue(plan) = plan else {
        panic!("expected the step to continue")
    };
    assert_eq!(plan.next_step, 1);
    let resume = plan.resume.expect("the steps resume");
    assert_eq!(
        resume.from, 1,
        "the recorded call replays instead of running again"
    );
    assert!(
        plan.history
            .iter()
            .filter_map(|message| message.content.as_deref())
            .any(|content| content.contains("the tool \"plan\" is not offered")),
        "the failure the record kept is the result: {:?}",
        plan.history
    );
}

#[test]
fn a_recovery_finishes_from_a_recorded_final_step() {
    let (state, run) = recovering_state(json!([]), &[], None);
    let RecoveryPlan::Final {
        text,
        succeeded,
        usage,
        record_step,
        ..
    } = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a final step finishes from the record")
    else {
        panic!("expected a final answer");
    };
    assert_eq!(text, "first");
    assert!(succeeded);
    assert_eq!(record_step, None);
    assert_eq!(usage.budgeted(), 0);
}

#[test]
fn a_recovery_records_a_final_reply_whose_step_was_not_recorded() {
    let action = Id::new();
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(action, "write_file", json!({"path": "a", "content": "a"}))],
        Some((json!([]), Vec::new())),
    );
    let RecoveryPlan::Final {
        text,
        record_step,
        succeeded,
        ..
    } = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a final reply finishes from the record")
    else {
        panic!("expected a final answer");
    };
    assert_eq!(text, "second");
    assert!(succeeded);
    assert_eq!(record_step, Some(2));
}

#[test]
fn a_recovery_does_not_rerun_a_write_that_may_have_happened() {
    let (first, unknown) = (Id::new(), Id::new());
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(first, "write_file", json!({"path": "a", "content": "a"}))],
        Some((
            json!([{"call": "call-2", "tool": "write_file", "arguments": {"path": "b", "content": "b"}, "refused": null}]),
            vec![(
                unknown,
                "write_file",
                json!({"path": "b", "content": "b"}),
                false,
            )],
        )),
    );
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("a write can be verified") else {
        panic!("expected an action to verify");
    };
    let action = plan.unknown.expect("the write waits to be verified");
    assert_eq!(action.id, unknown);
    assert_eq!(action.tool, "write_file");
}

#[test]
fn a_recovery_never_verifies_a_granted_computers_write_from_home() {
    // The interrupted write ran on a granted Computer, so its effect lives on
    // a machine the Run's Home runtime cannot see. A same-named file on Home
    // must not count as proof that the write landed there.
    let (first, unknown) = (Id::new(), Id::new());
    let (state, mut run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(first, "write_file", json!({"path": "a", "content": "a"}))],
        Some((
            json!([{"call": "call-2", "tool": "write_file", "arguments": {"path": "b", "content": "b"}, "refused": null}]),
            vec![(
                unknown,
                "write_file",
                json!({"path": "b", "content": "b"}),
                false,
            )],
        )),
    );
    run.actions
        .iter_mut()
        .find(|action| action.id == unknown)
        .expect("the interrupted action")
        .computer = Some(Id::new());

    let error = match prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    ) {
        Err(error) => error,
        Ok(_) => panic!("a write on another Computer cannot be verified from Home"),
    };
    assert!(!error.is_empty());
}

#[test]
fn a_recovery_does_not_turn_a_recorded_unknown_result_into_success() {
    let (first, unknown) = (Id::new(), Id::new());
    let (state, mut run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(first, "write_file", json!({"path": "a", "content": "a"}))],
        Some((
            json!([{"call": "call-2", "tool": "write_file", "arguments": {"path": "b", "content": "b"}, "refused": null}]),
            vec![(
                unknown,
                "write_file",
                json!({"path": "b", "content": "b"}),
                false,
            )],
        )),
    );
    // The Computer answered Unknown before the Space stopped: that result
    // is terminal and must not be re-verified as a success.
    let action = run
        .actions
        .iter_mut()
        .find(|action| action.id == unknown)
        .unwrap();
    action.finished = true;
    action.status = neha::record::ActionStatus::Unknown;
    let error = match prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    ) {
        Err(error) => error,
        Ok(_) => panic!("a recorded unknown result must not be recovered"),
    };
    assert!(!error.is_empty());
}

#[test]
fn a_recovery_refuses_an_unverifiable_action() {
    let (first, unknown) = (Id::new(), Id::new());
    let (state, run) = recovering_state(
        json!([{"call": "call-1", "tool": "write_file", "arguments": {"path": "a", "content": "a"}, "refused": null}]),
        &[(first, "write_file", json!({"path": "a", "content": "a"}))],
        Some((
            json!([{"call": "call-2", "tool": "shell", "arguments": {"command": "true"}, "refused": null}]),
            vec![(unknown, "shell", json!({"command": "true"}), false)],
        )),
    );
    let error = match prepare_recovery_replay(
        &state,
        &run,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    ) {
        Err(error) => error,
        Ok(_) => panic!("a shell has no verifiable effect"),
    };
    assert!(!error.is_empty());
}

#[test]
fn a_misaligned_resume_is_refused() {
    // The approval names a tool and arguments the call at its index does
    // not have.
    let (state, run, _approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
        ]),
        0,
        "shell",
        json!({"command": "b"}),
        &[],
    );
    assert!(
        prepare_resume_replay(
            &state,
            &run,
            &McpCatalog::default(),
            &std::collections::HashMap::new(),
        )
        .is_err()
    );

    // A completed action the approval's index does not expect.
    let (state, run, _approved_action) = waiting_state(
        json!([
            {"call": "call-1", "tool": "shell", "arguments": {"command": "a"}, "refused": null},
            {"call": "call-2", "tool": "shell", "arguments": {"command": "b"}, "refused": null},
        ]),
        0,
        "shell",
        json!({"command": "b"}),
        &[(Id::new(), "shell", json!({"command": "b"}))],
    );
    assert!(
        prepare_resume_replay(
            &state,
            &run,
            &McpCatalog::default(),
            &std::collections::HashMap::new(),
        )
        .is_err()
    );
}

#[test]
fn the_lasting_path_scope_is_computed_once() {
    use super::super::{ApprovalScope, lasting_rule_path, lasting_scope};

    // The helper is the only implementation: the card's scope and the
    // rule's scope come from it.
    let cases = [
        ("logs/x", Some("logs")),
        (" logs/x", Some("logs")),
        ("logs /x", Some("logs ")),
        ("./logs/x", Some("logs")),
        ("logs/   /x", None),
        ("logs/../x", None),
        ("   ", None),
        ("", None),
    ];
    for (path, expected) in cases {
        assert_eq!(
            lasting_rule_path(&json!({"path": path})).as_deref(),
            expected,
            "{path}"
        );
    }
    let card = lasting_scope(&call(
        neha_loop::tools::READ_FILE,
        json!({"path": " logs/x"}),
    ));
    assert_eq!(
        card,
        Some(ApprovalScope::Files {
            path: "logs".to_owned()
        }),
        "the card names the same scope the rule derives"
    );
    assert_eq!(
        lasting_scope(&call(
            neha_loop::tools::READ_FILE,
            json!({"path": "logs/../x"}),
        )),
        None,
        "an unusable path marks no scope on the card"
    );
}

#[test]
fn a_path_is_normalized_before_it_is_compared() {
    // One directory, several spellings.
    for spelling in ["logs/x", "./logs/x", "logs//x", "logs/./x", "  logs/x  "] {
        assert!(path_matches(spelling, "logs"), "{spelling} is under logs");
    }
    assert!(
        !path_matches("/logs/x", "logs"),
        "an absolute path is another scope"
    );
    assert!(!path_matches("logsx/y", "logs"));

    // `.` is the workspace root and covers relative paths only.
    for relative in ["a.txt", "./a.txt", "a//./b.txt", " a.txt "] {
        assert!(path_matches(relative, "."), "{relative} is relative");
    }
    assert!(
        !path_matches("/a.txt", "."),
        "an absolute path is not under the root"
    );
    assert!(path_matches("/a.txt", "/"));
    assert!(path_covers(".", "./logs"));
    assert!(path_covers(".", "logs/"));
    assert!(!path_covers(".", "/logs"));

    // Parents are computed after normalization, so a bare relative file
    // names the workspace root.
    assert_eq!(path_parent("./a.txt"), ".");
    assert_eq!(path_parent("logs//x"), "logs");
    assert_eq!(path_parent("/a.txt"), "/");

    // `..` still defeats prefix judgement, and absolute/relative forms
    // must agree with the rule.
    let ask = ask("read_file", None, Some("logs"));
    assert!(ambiguous_path("../x", std::slice::from_ref(&ask)));
    assert!(!ambiguous_path("./logs/x", std::slice::from_ref(&ask)));
    assert!(
        ambiguous_path("/logs/x", &[ask]),
        "an absolute path against a relative rule is ambiguous"
    );
}

#[test]
fn paths_that_differ_by_a_space_are_different_directories() {
    // `logs ` and `logs` are two directories, in both directions.
    assert!(path_matches("logs /x", "logs "));
    assert!(!path_matches("logs/x", "logs "));
    assert!(!path_matches("logs /x", "logs"));
    assert!(path_matches("logs/x", "logs"));
    assert!(path_covers("logs ", "logs "));
    assert!(!path_covers("logs ", "logs"));
    assert!(!path_covers("logs", "logs "));

    // Derivation keeps the space and never trims a derived component
    // again; only the raw end of the action path is trimmed.
    assert_eq!(path_parent("logs /report.txt"), "logs ");
    assert_eq!(path_parent("logs/report.txt"), "logs");
    assert_eq!(path_parent("./logs/report.txt  "), "logs");

    // A leading blank is not part of the directory: the card, matching,
    // and derivation all see the executed path.
    assert!(path_matches(" logs/report.txt", "logs"));
    assert_eq!(path_parent(" logs/report.txt"), "logs");
    let broad = ask("read_file", None, None);
    assert!(ambiguous_path(
        " logs/../secret",
        std::slice::from_ref(&broad)
    ));

    // A path or component made only of whitespace is not judgeable: it is
    // never the Workspace root and it always asks when rules exist.
    assert!(!path_matches("   ", "."));
    assert!(!path_matches("   ", "/"));
    let root = ask("read_file", None, Some("."));
    assert!(ambiguous_path("   ", std::slice::from_ref(&root)));
    assert_ne!(path_parent("   "), ".");
    let tool_wide = ask("read_file", None, None);
    assert!(ambiguous_path(
        "logs/   /x",
        std::slice::from_ref(&tool_wide)
    ));
    assert!(!ambiguous_path("logs /x", std::slice::from_ref(&tool_wide)));
}

#[test]
fn an_explicit_directory_binds_relative_paths_to_it() {
    assert_eq!(
        resolve_action_path("notes.txt", Some("/data/work")),
        Some("/data/work/notes.txt".to_owned())
    );
    assert_eq!(
        resolve_action_path("notes.txt", None),
        Some("notes.txt".to_owned())
    );
    assert!(path_matches_at(
        "notes.txt",
        "/data/work",
        Some("/data/work")
    ));
    assert!(!path_matches_at("notes.txt", ".", Some("/data/work")));
    // A rule relative to the Workspace cannot judge a path in a named
    // directory, so the action asks instead of running on the rule.
    let ask = ask("write_file", None, Some("."));
    assert!(ambiguous_path_at(
        "notes.txt",
        std::slice::from_ref(&ask),
        Some("/data/work")
    ));
    assert_eq!(
        lasting_rule_path_at(&json!({"path": "notes.txt"}), Some("/data/work")),
        Some("/data/work".to_owned())
    );
}

#[test]
fn a_runs_directory_is_a_write_root_for_that_run_alone() {
    // The grants come first and the run's directory last; the run's own
    // folder is the Computer's to write, not the Space's to name.
    assert_eq!(
        run_access(&access(false, &["/data/shared"]), Some("/data/work")),
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: false,
            write_roots: vec!["/data/shared".to_owned(), "/data/work".to_owned()],
            read_roots: Vec::new(),
        }
    );
    // A run without a named directory carries only the grants.
    assert_eq!(
        run_access(&access(false, &["/data/shared"]), None),
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: false,
            write_roots: vec!["/data/shared".to_owned()],
            read_roots: Vec::new(),
        }
    );
    // A read-only grant travels beside the write roots, never among them, so
    // the Computer can read the folder without accepting a write there.
    let mut read_only = access(false, &["/data/shared"]);
    read_only.read_grants = vec!["/data/library".to_owned()];
    assert_eq!(
        run_access(&read_only, None),
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: false,
            write_roots: vec!["/data/shared".to_owned()],
            read_roots: vec!["/data/library".to_owned()],
        }
    );
    // Full access adds no directory; the Computer ignores the roots a
    // full-access frame still carries.
    assert_eq!(
        run_access(&access(true, &["/data/shared"]), Some("/data/work")),
        neha_computer::channel::AccessFrame {
            current_grants: None,
            current_read_grants: None,
            full_access: true,
            write_roots: vec!["/data/shared".to_owned()],
            read_roots: Vec::new(),
        }
    );
}

#[test]
fn a_write_inside_the_runs_directory_asks_for_no_folder() {
    let granted = access(false, &[]);
    let write = |path: &str| {
        grant_folder(
            &granted,
            Some("/data/work"),
            &call("write_file", json!({"path": path, "content": "x"})),
        )
    };
    // A relative path lands in the run's directory, which is this run's
    // write root, and an absolute path inside it is the same.
    assert_eq!(write("notes.txt"), None);
    assert_eq!(write("/data/work/logs/out.txt"), None);
    // Outside it, the parent folder is what an answer would grant.
    assert_eq!(
        write("/data/elsewhere/out.txt"),
        Some(("/data/elsewhere".to_owned(), "writes".to_owned()))
    );
    // A path that climbs out with `..` is judged by the same lexical
    // containment as a grant: the Space shows no card and the Computer's
    // fence decides what the path may write.
    assert_eq!(write("../elsewhere/out.txt"), None);
    // A granted folder asks for nothing either, directory or not.
    let granted = access(false, &["/data/shared"]);
    assert_eq!(
        grant_folder(
            &granted,
            Some("/data/work"),
            &call(
                "write_file",
                json!({"path": "/data/shared/out.txt", "content": "x"})
            )
        ),
        None
    );
    assert_eq!(
        grant_folder(
            &granted,
            None,
            &call(
                "write_file",
                json!({"path": "/data/shared/out.txt", "content": "x"})
            )
        ),
        None
    );
}

#[test]
fn a_write_without_a_named_directory_is_left_to_the_fence() {
    let granted = access(false, &[]);
    // The Space cannot judge the Workspace a relative path lands in, so it
    // names no folder to ask for and the daemon's fence decides.
    assert_eq!(
        grant_folder(
            &granted,
            None,
            &call("write_file", json!({"path": "notes.txt", "content": "x"}))
        ),
        None
    );
    // An absolute path outside the grants still asks.
    assert_eq!(
        grant_folder(
            &granted,
            None,
            &call(
                "write_file",
                json!({"path": "/tmp/out.txt", "content": "x"})
            )
        ),
        Some(("/tmp".to_owned(), "writes".to_owned()))
    );
}

#[test]
fn a_shell_and_full_access_ask_for_no_folder() {
    let granted = access(false, &[]);
    let shell = |command: &str| {
        grant_folder(
            &granted,
            Some("/data/work"),
            &call("shell", json!({"command": command})),
        )
    };
    // A shell names no folder the Space could ask for: with a directory
    // that directory is already a write root, and the daemon's fence
    // decides what the command writes outside it.
    assert_eq!(shell("echo hi > out.txt"), None);
    assert_eq!(shell("pwd"), None);
    // Full access asks for nothing whatever the action writes.
    let full = access(true, &[]);
    assert_eq!(
        grant_folder(
            &full,
            None,
            &call(
                "write_file",
                json!({"path": "/tmp/out.txt", "content": "x"})
            )
        ),
        None
    );
    assert_eq!(
        grant_folder(
            &full,
            Some("/data/work"),
            &call("shell", json!({"command": "echo hi > /tmp/out.txt"}))
        ),
        None
    );
}

#[test]
fn a_root_covers_itself_and_what_is_under_it() {
    assert!(under_root("/data/work", "/data/work"));
    assert!(under_root("/data/work/notes.txt", "/data/work"));
    assert!(under_root("/anything/at/all", "/"));
    assert!(!under_root("/data/workshop", "/data/work"));
    assert!(!under_root("/data", "/data/work"));
    assert!(
        !under_root("data/work", "/data/work"),
        "a relative path is not under an absolute root"
    );
}

#[test]
fn a_rule_matches_its_own_tool_and_prefix() {
    assert!(rule_matches(
        &ask("shell", Some("git"), None),
        &call("shell", json!({"command": "git status"}))
    ));
    assert!(
        rule_matches(
            &ask("shell", Some("git"), None),
            &call("shell", json!({"command": "  git status"}))
        ),
        "a shell rule ignores leading whitespace"
    );
    assert!(!rule_matches(
        &ask("shell", Some("git"), None),
        &call("shell", json!({"command": "pwd"}))
    ));
    assert!(!rule_matches(
        &ask("shell", Some("git"), None),
        &call("read_file", json!({"path": "git"}))
    ));
    assert!(rule_matches(
        &ask("write_file", None, Some(".")),
        &call("write_file", json!({"path": "notes.txt"}))
    ));
    assert!(!rule_matches(
        &ask("write_file", None, Some(".")),
        &call("write_file", json!({"path": "/abs/notes.txt"}))
    ));
    assert!(rule_matches(
        &ask("shell", None, None),
        &call("shell", json!({"command": "anything"}))
    ));
}

#[tokio::test]
async fn a_finished_actions_picture_is_stored_and_named_by_its_digest() {
    use neha_loop::Recorder as _;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let user = Author::User(owner);
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    {
        let mut state = space.plane.state.write().unwrap();
        let recorded = [
            (
                EventKind::ComputerCreated,
                user,
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            (
                EventKind::BotCreated,
                user,
                None,
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            (
                EventKind::ChatCreated,
                user,
                None,
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            (
                EventKind::RunQueued,
                Author::Bot(bot),
                Some(owner),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
            ),
            (
                EventKind::RunStarted,
                Author::Bot(bot),
                Some(owner),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
            ),
        ];
        for (index, (kind, author, acting, data)) in recorded.into_iter().enumerate() {
            let seq = i64::try_from(index).unwrap() + 1;
            state
                .apply(&event(kind, author, acting, data, seq))
                .unwrap();
        }
    }
    let log = super::super::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        },
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: super::super::PromptParts {
            bot_name: "Scout".to_owned(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = super::super::RunRecorder {
        log,
        model_name: "test-model".to_owned(),
        thinking_level: None,
        reasoning_redactor: None,
        call_index: neha_bot::run::CallIndex::default(),
        mcp: McpCatalog::default(),
        identities: HashMap::new(),
        created_bots: Default::default(),
        pending_control_request: None,
        recorded_control_request_wait: false,
        meter: None,
        compactor: super::super::Compactor {
            model_port: &model,
            run: neha::id::Id::new(),
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: String::new(),
            model: "test-model".to_owned(),
            provider: "test-provider".to_owned(),
            vendor: None,
            provider_scope: neha::usage::ProviderScope::Space,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            thinking: None,
            run_thinking: None,
            reads_images: true,
            context_window: 0,
            model_max_output: 100,
            budget: None,
            meter: None,
            cache_key: None,
            on_rate_limit: None,
            overflow_attempted: false,
        },
        trusted_mcp: neha_bot::run::TrustedMcp::default(),
        tainted: false,
        external_taint: false,
        instruction: neha_bot::run::InstructionState::default(),
        web_search: None,
        visible_text_seen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
        task_reminder: Default::default(),
    };
    let action = Id::new();
    recorder
        .action_started(
            1,
            action,
            "shell".to_owned(),
            json!({"command": "true"}),
            &neha_loop::Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    let picture = neha_computer::Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        width: 1280,
        height: 800,
        display_width: 2560,
        display_height: 1600,
    };
    recorder
        .action_finished(
            1,
            action,
            "shell".to_owned(),
            neha_computer::ActionStatus::Succeeded,
            neha_computer::ToolOutput::full("screenshot 1280x800 (4 bytes)"),
            None,
            Some(picture.clone()),
            &[],
        )
        .await
        .unwrap();

    // The bytes are in the Blob store under the digest the record names.
    let digest = neha::blob::digest(&picture.bytes);
    assert_eq!(
        space.plane.blobs.get(&digest).await.unwrap().as_slice(),
        picture.bytes.as_ref()
    );
    let state = space.plane.state.read().unwrap();
    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.actions[0].image.as_deref(), Some(digest.as_str()));
    assert!(
        recorder.tainted,
        "a finished shell action marks the live Recorder tainted"
    );
}

#[tokio::test]
async fn a_tainted_run_skips_silent_compaction_flush_and_keeps_summary() {
    use neha_loop::Recorder as _;
    use neha_loop::model::Message as LoopMessage;

    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let seen = std::sync::Arc::clone(&recorded);
    let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<serde_json::Value>| {
        let seen = std::sync::Arc::clone(&seen);
        async move {
            seen.lock().unwrap().push(body);
            let sse = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({
                    "choices": [{"delta": {"content": "Summary of earlier turns"}, "finish_reason": "stop"}],
                })
            );
            (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                sse,
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    // Append three Chat Messages before the Run so `mid_run_cut` has an
    // eligible prefix to summarize.
    let mut cursors = Vec::new();
    for text in [
        "first long message ".repeat(20),
        "second long message ".repeat(20),
        "third message".to_owned(),
    ] {
        let appended = space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                format!("test:tainted-compact-{}", Id::new()),
                vec![neha::record::EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": Id::new(), "chat": chat, "text": text}),
                )],
            ))
            .await
            .unwrap();
        let ev = &appended.events[0];
        cursors.push(neha_bot::run::HistoryCursor {
            seq: ev.seq,
            at: ev.at,
        });
    }
    // Advance the Run's started cursor past those Messages so the compaction
    // boundary stays valid.
    {
        let mut state = space.plane.state.write().unwrap();
        if let Some(view) = state.runs.get_mut(&run) {
            let after = Seq::from_i64(cursors.last().unwrap().seq.as_i64() + 1).unwrap();
            view.started = Some(after);
            view.seq = after;
        }
    }
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.log.history_cursors = cursors;
    recorder.compactor.base_url = base_url;
    recorder.compactor.protocol = neha::surface::ProviderProtocol::ChatCompletions;
    recorder.tainted = true;

    let messages = vec![
        LoopMessage::system("system"),
        LoopMessage::user("first long message ".repeat(20)),
        LoopMessage::user("second long message ".repeat(20)),
        LoopMessage::user("third message"),
    ];
    let tools = vec![neha_loop::model::ToolSpec {
        name: "read_file".to_owned(),
        description: "Read a file.".to_owned(),
        parameters: json!({"type": "object"}),
    }];
    let compacted = recorder
        .compact(1, &messages, &tools, neha_loop::CompactionMode::Overflow, 0)
        .await
        .unwrap();
    assert!(compacted.is_some(), "compaction itself still succeeds");
    {
        let bodies = recorded.lock().unwrap();
        assert_eq!(
            bodies.len(),
            1,
            "a tainted Run must skip silent note flush and send only the summary call"
        );
        assert_eq!(
            bodies[0]["messages"].as_array().map(Vec::len),
            Some(4),
            "the summary replays the system and the two Messages before the cut, then the instruction: {}",
            bodies[0]
        );
        let summary = bodies[0]["messages"].as_array().unwrap();
        assert_eq!(summary[0]["role"], "system");
        assert_eq!(summary[0]["content"], "system");
        assert_eq!(
            summary.last().unwrap()["role"],
            "user",
            "the summary instruction is the final User turn"
        );
        assert!(
            summary.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("Output only the summary; do not call any tool."),
            "the final turn is the summary instruction: {}",
            bodies[0]
        );
        assert_eq!(
            bodies[0]["tools"][0]["function"]["name"], "read_file",
            "the Run's tool table is replayed for the cached prefix: {}",
            bodies[0]
        );
        assert_eq!(
            bodies[0]["tool_choice"], "none",
            "the summary keeps the tools off so it cannot call one: {}",
            bodies[0]
        );
    }
    assert!(
        space
            .plane
            .store
            .reader()
            .bot_memories(bot, true)
            .await
            .unwrap()
            .is_empty(),
        "no silent flush note was written"
    );
    server.abort();
}

#[tokio::test]
async fn a_subagent_spawn_records_one_child_run_and_replays_once() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .locale = Some("zh-CN".to_owned());
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let call = LoopCall {
        call: "spawn-1".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), vec![call.clone()]);
    let request = neha_loop::tools::SubagentCall::Spawn {
        title: "Research".into(),
        prompt: "Find X".into(),
    };

    let output = recorder.subagent(1, &call, &request).await.unwrap();
    assert!(output.text.contains("\"status\":\"queued\""));
    // The same parent call replays the child it already created.
    let output = recorder.subagent(1, &call, &request).await.unwrap();
    assert!(output.text.contains("\"status\":\"queued\""));

    let state = space.plane.state.read().unwrap();
    let children: Vec<_> = state
        .runs
        .values()
        .filter(|run| run.subagent.is_some())
        .collect();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].chat, chat);
    assert_eq!(children[0].origin, neha::record::RunOrigin::Subagent);
    assert_eq!(children[0].subagent_title.as_deref(), Some("Research"));
    assert_eq!(children[0].subagent_parent, Some(run));
    assert_eq!(children[0].input.as_deref(), Some("Find X"));
    assert_eq!(
        children[0].locale.as_deref(),
        Some("zh-CN"),
        "a Subagent inherits the parent Run's UI locale"
    );
}

#[tokio::test]
async fn a_process_event_wake_refuses_subagent_spawn_and_send_and_skips_legacy_delivery() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let user_message = Id::new();
    space
        .record(
            Id::new(),
            "process-event-user-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": user_message,
                    "chat": chat,
                    "text": "watch the build",
                }),
            )],
            json!({}),
        )
        .await;
    let process_wake = Id::new();
    space
        .record(
            Id::new(),
            "process-event-wake-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": process_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": process_wake,
                        "message": user_message,
                        "origin": neha::record::RunOrigin::ProcessEvent,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let spawn_call = LoopCall {
        call: "spawn-from-wake".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Escalation", "prompt": "Do work"}),
        ..LoopCall::default()
    };
    let send_call = LoopCall {
        call: "send-from-wake".into(),
        tool: neha_loop::tools::SUBAGENT_SEND.into(),
        arguments: json!({"subagent": Id::new(), "message": "Continue"}),
        ..LoopCall::default()
    };
    let mut recorder = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, process_wake),
        vec![spawn_call.clone(), send_call.clone()],
    );
    let spawn_out = recorder
        .subagent(
            1,
            &spawn_call,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Escalation".into(),
                prompt: "Do work".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        spawn_out.text.contains("cannot spawn"),
        "expected spawn refusal, got: {}",
        spawn_out.text
    );
    let send_out = recorder
        .subagent(
            2,
            &send_call,
            &neha_loop::tools::SubagentCall::Send {
                subagent: Id::new(),
                message: "Continue".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        send_out.text.contains("cannot send"),
        "expected send refusal, got: {}",
        send_out.text
    );
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .values()
            .all(|view| view.subagent.is_none()),
        "ProcessEvent wake must queue zero Subagents"
    );

    // Defense in depth: a legacy in-flight Subagent started by a ProcessEvent
    // wake before upgrade must not wake an elevated SubagentDelivery anchored
    // on the User's Message.
    let legacy_child = Id::new();
    let legacy_subagent = Id::new();
    space
        .record(
            Id::new(),
            "legacy-process-event-child",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": legacy_child,
                        "chat": chat,
                        "bot": bot,
                        "command": legacy_child,
                        "message": user_message,
                        "origin": neha::record::RunOrigin::Subagent,
                        "subagent": legacy_subagent,
                        "subagent_title": "Legacy",
                        "subagent_parent": process_wake,
                        "input": "legacy task",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": legacy_child,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": process_wake,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let legacy_view = space
        .plane
        .store
        .reader()
        .run_by_id(legacy_child)
        .await
        .unwrap()
        .expect("legacy child recorded");
    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &legacy_view)
        .await
        .unwrap();
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .values()
            .all(|view| view.origin != neha::record::RunOrigin::SubagentDelivery),
        "a legacy ProcessEvent Subagent must never wake an ordinary delivery"
    );
}

#[tokio::test]
async fn chained_schedule_subagent_deliveries_keep_schedule_lineage_across_eviction() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    let work = Id::new();
    let sched_run = Id::new();
    space
        .record(
            Id::new(),
            "schedule-work-and-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": "Nightly",
                        "trigger": { "kind": "schedule", "every_seconds": 3600 },
                        "prompt": "Check nightly status",
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": sched_run,
                        "chat": chat,
                        "bot": bot,
                        "command": sched_run,
                        "message": Id::new(),
                        "origin": neha::record::RunOrigin::Automation,
                        "automation": work,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );

    // Hop 1: Schedule -> Subagent 1 -> Delivery 1 (with Hot runs evicted).
    let spawn1 = LoopCall {
        call: "sched-spawn-1".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Hop 1", "prompt": "Collect metrics"}),
        ..LoopCall::default()
    };
    let mut rec1 = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, sched_run),
        vec![spawn1.clone()],
    );
    let out1 = rec1
        .subagent(
            1,
            &spawn1,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Hop 1".into(),
                prompt: "Collect metrics".into(),
            },
        )
        .await
        .unwrap();
    assert!(out1.text.contains("\"status\":\"queued\""));

    let child1 = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| view.subagent_parent == Some(sched_run))
        .expect("hop 1 child")
        .clone();
    assert_eq!(child1.origin_automation, Some(work));
    assert!(!child1.origin_attended);

    space
        .record(
            Id::new(),
            "finish-hop1",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": sched_run,
                        "status": "succeeded",
                        "subagents_pending": true,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": child1.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.remove(&sched_run);
        state.runs.remove(&child1.id);
    }
    let child1_cold = space
        .plane
        .store
        .reader()
        .run_by_id(child1.id)
        .await
        .unwrap()
        .expect("child1 cold row");
    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &child1_cold)
        .await
        .unwrap();

    let delivery1 = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| view.origin == neha::record::RunOrigin::SubagentDelivery)
        .expect("hop 1 delivery")
        .clone();
    assert_eq!(delivery1.origin_automation, Some(work));
    assert!(!delivery1.origin_attended);

    // Hop 2: Delivery 1 -> Subagent 2 -> Delivery 2 (with Hot runs evicted).
    let spawn2 = LoopCall {
        call: "sched-spawn-2".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Hop 2", "prompt": "Summarize metrics"}),
        ..LoopCall::default()
    };
    let mut rec2 = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, delivery1.id),
        vec![spawn2.clone()],
    );
    let out2 = rec2
        .subagent(
            1,
            &spawn2,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Hop 2".into(),
                prompt: "Summarize metrics".into(),
            },
        )
        .await
        .unwrap();
    assert!(out2.text.contains("\"status\":\"queued\""));

    let child2 = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| view.subagent_parent == Some(delivery1.id))
        .expect("hop 2 child")
        .clone();
    assert_eq!(child2.origin_automation, Some(work));
    assert!(!child2.origin_attended);

    space
        .record(
            Id::new(),
            "finish-hop2",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": delivery1.id,
                        "status": "succeeded",
                        "subagents_pending": true,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": child2.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.remove(&delivery1.id);
        state.runs.remove(&child2.id);
    }
    let child2_cold = space
        .plane
        .store
        .reader()
        .run_by_id(child2.id)
        .await
        .unwrap()
        .expect("child2 cold row");
    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &child2_cold)
        .await
        .unwrap();

    let delivery2 = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| {
            view.origin == neha::record::RunOrigin::SubagentDelivery && view.id != delivery1.id
        })
        .expect("hop 2 delivery")
        .clone();
    assert_eq!(
        delivery2.origin_automation,
        Some(work),
        "chained Schedule delivery must preserve origin_automation even after Hot eviction"
    );
    assert!(!delivery2.origin_attended);
}

#[tokio::test]
async fn watcher_subagent_spawn_and_send_stay_unattended_without_schedule_lineage() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    let user_message = Id::new();
    let user_run = Id::new();
    let watcher_work = Id::new();
    let watcher_run = Id::new();
    let watcher_message = Id::new();
    space
        .record(
            Id::new(),
            "watcher-subagent-setup",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": user_message,
                        "chat": chat,
                        "text": "investigate issue",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": user_run,
                        "chat": chat,
                        "bot": bot,
                        "command": user_run,
                        "message": user_message,
                        "origin": neha::record::RunOrigin::User,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": watcher_work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": "Watch",
                        "trigger": { "kind": "watch", "command": "true", "every_seconds": 300 },
                        "prompt": "report changes",
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );

    // User's attended Run spawns a Subagent anchored on `user_message`.
    let user_spawn = LoopCall {
        call: "user-spawn-1".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Worker", "prompt": "Inspect logs"}),
        ..LoopCall::default()
    };
    let mut user_rec = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, user_run),
        vec![user_spawn.clone()],
    );
    let out = user_rec
        .subagent(
            1,
            &user_spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Worker".into(),
                prompt: "Inspect logs".into(),
            },
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&out.text).unwrap();
    let shared_subagent: Id = serde_json::from_value(parsed["subagent"].clone()).unwrap();
    let user_child = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| view.subagent == Some(shared_subagent))
        .expect("user child")
        .clone();
    assert_eq!(user_child.message, user_message);
    assert!(user_child.origin_attended);

    // Finish user_run and user_child, then start an unattended Watcher alert Run.
    space
        .record(
            Id::new(),
            "start-watcher-alert",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": user_run,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": user_child.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_run,
                        "chat": chat,
                        "bot": bot,
                        "command": watcher_run,
                        "message": watcher_message,
                        "origin": neha::record::RunOrigin::Automation,
                        "automation": watcher_work,
                        "quiet": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let watcher_spawn = LoopCall {
        call: "watcher-spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Alert Child", "prompt": "Check diff"}),
        ..LoopCall::default()
    };
    let watcher_send = LoopCall {
        call: "watcher-send".into(),
        tool: neha_loop::tools::SUBAGENT_SEND.into(),
        arguments: json!({"subagent": shared_subagent, "message": "Follow up on alert"}),
        ..LoopCall::default()
    };
    let mut watcher_rec = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, watcher_run),
        vec![watcher_spawn.clone(), watcher_send.clone()],
    );
    let spawn_out = watcher_rec
        .subagent(
            1,
            &watcher_spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Alert Child".into(),
                prompt: "Check diff".into(),
            },
        )
        .await
        .unwrap();
    assert!(spawn_out.text.contains("\"status\":\"queued\""));
    let send_out = watcher_rec
        .subagent(
            2,
            &watcher_send,
            &neha_loop::tools::SubagentCall::Send {
                subagent: shared_subagent,
                message: "Follow up on alert".into(),
            },
        )
        .await
        .unwrap();
    assert!(send_out.text.contains("\"status\":\"queued\""));

    let (spawned_child, sent_child) = {
        let state = space.plane.state.read().unwrap();
        let spawned = state
            .runs
            .values()
            .find(|view| {
                view.subagent_parent == Some(watcher_run) && view.subagent != Some(shared_subagent)
            })
            .expect("watcher spawned child")
            .clone();
        let sent = state
            .runs
            .values()
            .find(|view| {
                view.subagent_parent == Some(watcher_run) && view.subagent == Some(shared_subagent)
            })
            .expect("watcher sent child")
            .clone();
        (spawned, sent)
    };
    // Neither child may inherit a Watcher Automation as scheduled trust,
    // and subagent_send must anchor on the Watcher's own message, never the
    // prior User message.
    assert_eq!(spawned_child.origin_automation, None);
    assert_eq!(sent_child.origin_automation, None);
    assert_eq!(sent_child.message, watcher_message);
    assert_ne!(sent_child.message, user_message);
    assert!(!sent_child.origin_attended);

    space
        .record(
            Id::new(),
            "finish-watcher-and-sent-child",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_run,
                        "status": "succeeded",
                        "subagents_pending": true,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": spawned_child.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": sent_child.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &sent_child)
        .await
        .unwrap();

    let state = space.plane.state.read().unwrap();
    let delivery = state
        .runs
        .values()
        .find(|view| view.origin == neha::record::RunOrigin::SubagentDelivery)
        .expect("watcher subagent delivery");
    assert_eq!(delivery.origin_automation, None);
    assert!(!delivery.origin_attended);
    assert_eq!(
        state.local_trust_tier(delivery),
        neha_record::state::LocalTrustTier::UnattendedExternal
    );
}

#[tokio::test]
async fn pruned_history_cold_delivery_survives_cursor_expired() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let spawn = LoopCall {
        call: "pruned-spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Old Child", "prompt": "Do work"}),
        ..LoopCall::default()
    };
    let mut rec = vault_recorder(
        &space,
        &model,
        (owner, bot, chat, initial_run),
        vec![spawn.clone()],
    );
    let out = rec
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Old Child".into(),
                prompt: "Do work".into(),
            },
        )
        .await
        .unwrap();
    assert!(out.text.contains("\"status\":\"queued\""));
    let child = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|view| view.subagent_parent == Some(initial_run))
        .expect("spawned child")
        .clone();

    space
        .record(
            Id::new(),
            "finish-before-prune",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "subagents_pending": true,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": child.id,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let future_now = neha::time::Timestamp::from_microseconds(
        neha::time::Timestamp::now()
            .as_microseconds()
            .saturating_add(10 * 86_400_000_000),
    )
    .unwrap();
    let report = space
        .plane
        .store
        .prune_events(1, 1, future_now)
        .await
        .expect("history prunes");
    assert!(
        report.floor_seq >= child.seq,
        "floor_seq must advance past child queued seq to exercise CursorExpired: {report:?} vs {:?}",
        child.seq
    );
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.remove(&initial_run);
        state.runs.remove(&child.id);
    }
    let child_cold = space
        .plane
        .store
        .reader()
        .run_by_id(child.id)
        .await
        .unwrap()
        .expect("cold child row survives pruning");

    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &child_cold)
        .await
        .expect("CursorExpired on pruned RunQueued must not fail delivery");
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .values()
            .any(|view| view.origin == neha::record::RunOrigin::SubagentDelivery),
        "cold delivery still enqueues after event retention pruning"
    );
}

#[tokio::test]
async fn a_subagent_history_is_its_delegated_input_only() {
    let (space, owner, bot, chat, _run) = vault_recorder_space().await;
    let mut request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    request.subagent = Some(Id::new());
    request.input = Some("Find X".into());

    let history = neha_bot::run::build_history(&space.plane.state, &request).unwrap();
    assert_eq!(history.len(), 1, "a Subagent reads no Chat history");
    assert_eq!(history[0].content.as_deref(), Some("Find X"));
}

#[tokio::test]
async fn prompt_and_recovery_read_the_same_history_snapshot() {
    use neha_record_sql::store::read::{
        HistorySnapshotHook, clear_history_snapshot_hook_for_test,
        set_history_snapshot_hook_for_test,
    };

    let space = TestSpace::open().await;
    let (events, fixture) = neha_record_sql::store::read::history_fixture_events();
    space
        .record(Id::new(), "history:fixture", events, json!({}))
        .await;
    let (owner, bot, chat, run) = (fixture.user, fixture.bot, fixture.chat, fixture.run);
    let parent_message = {
        let state = space.plane.state.read().unwrap();
        let view = state.runs[&run].clone();
        view.message
    };
    let steer = Id::new();
    let child = Id::from_deterministic(
        0,
        &[
            b"subagent-run",
            run.as_uuid().as_bytes(),
            &1_u32.to_be_bytes(),
            b"spawn-1",
        ],
    );
    let subagent = Id::new();
    let delivery_child = Id::new();
    let delivery_subagent = Id::new();
    space
        .record(
            Id::new(),
            "history:consume-steer-and-spawn",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": steer, "chat": chat, "text": "steer input"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": run, "message": steer}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": child,
                        "message": parent_message,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent,
                        "subagent_title": "Research",
                        "subagent_parent": run,
                        "input": "Find X",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_child,
                        "chat": chat,
                        "bot": bot,
                        "command": delivery_child,
                        "message": parent_message,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": delivery_subagent,
                        "subagent_title": "Delivery",
                        "subagent_parent": run,
                        "input": "Deliver",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_child,
                        "chat": chat,
                        "bot": bot,
                        "command": delivery_child,
                        "message": parent_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_child,
                        "step": 1,
                        "content": "delivery result",
                        "calls": [],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_child,
                        "status": "succeeded",
                        "reply": null,
                        "usage": neha::usage::Usage::default(),
                        "error": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": "spawning",
                        "calls": [{
                            "call": "spawn-1",
                            "tool": neha_loop::tools::SUBAGENT_SPAWN,
                            "arguments": {"title": "Research", "prompt": "Find X"},
                            "refused": null,
                        }],
                        "consumed_steers": [steer],
                        "consumed_deliveries": [delivery_child],
                        "usage": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let parent_message_seq = space
        .plane
        .store
        .reader()
        .message_by_id(parent_message)
        .await
        .unwrap()
        .unwrap()
        .seq;

    struct Hook {
        store: std::sync::Arc<neha_record_sql::store::ProjectedStore>,
        drafts: Vec<EventDraft>,
    }
    impl HistorySnapshotHook for Hook {
        fn after_messages(&self) -> futures_util::future::BoxFuture<'static, ()> {
            let store = std::sync::Arc::clone(&self.store);
            let drafts = self.drafts.clone();
            Box::pin(async move {
                store
                    .append(AppendRequest::new(
                        Id::new(),
                        "history:finish-child-and-compact".to_owned(),
                        drafts,
                    ))
                    .await
                    .unwrap();
            })
        }
    }
    let hook = Hook {
        store: std::sync::Arc::clone(&space.plane.store),
        drafts: vec![
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": child,
                    "chat": chat,
                    "bot": bot,
                    "command": child,
                    "message": parent_message,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunReply,
                Author::Bot(bot),
                json!({
                    "run": child,
                    "step": 1,
                    "content": "new result",
                    "calls": [],
                    "usage": null,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({
                    "run": child,
                    "status": "succeeded",
                    "reply": null,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                json!({
                    "chat": chat,
                    "bot": bot,
                    "up_to_seq": parent_message_seq,
                    "summary": "future summary",
                }),
            )
            .acting(owner),
        ],
    };
    set_history_snapshot_hook_for_test(run, std::sync::Arc::new(hook));
    let request = {
        let shared = space.plane.store.shared_state();
        let state = shared.read().unwrap();
        neha_record_sql::store::read::HistoryRequest::for_run(state.runs.get(&run).unwrap(), &state)
    };
    let snapshot = space
        .plane
        .store
        .record()
        .reader()
        .history_snapshot(request)
        .await;
    clear_history_snapshot_hook_for_test(run);
    let snapshot = snapshot.unwrap();
    {
        let state_guard = space.plane.state.read().unwrap();
        let mut request = pending(&state_guard, bot, chat, owner);
        request.run = run;
        request.message = parent_message;
        let history = neha_bot::run::build_history_from_snapshot(
            &snapshot,
            &state_guard,
            &request,
            &std::collections::HashMap::new(),
        );
        assert!(
            history
                .iter()
                .all(|message| message.content.as_deref() != Some("future summary")),
            "prompt history keeps the snapshot's old compaction boundary"
        );
        assert!(
            snapshot.message(steer).is_some(),
            "the snapshot keeps the consumed steer: {:?}",
            snapshot
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>()
        );
        assert!(
            snapshot.run(child).is_some(),
            "the snapshot keeps the spawned child: {:?}",
            snapshot.runs.keys().collect::<Vec<_>>()
        );
        assert!(snapshot.run(delivery_child).is_some());

        let current = state_guard.runs[&run].clone();
        let input = neha_bot::run::RecoveryInput {
            history: history.clone(),
            history_cursors: Vec::new(),
            snapshot,
            mcp: &McpCatalog::default(),
        };
        let replay = neha_record::state::ReplayState::from_snapshot(
            (*state_guard).clone(),
            neha_record::state::ColdSnapshot::default(),
        );
        let (messages, _history_cursors, resume, _usage) =
            neha_bot::run::plan_resume(&replay, &current, input, &std::collections::HashMap::new())
                .unwrap();
        assert_eq!(resume.from, 1);
        assert!(
            messages
                .iter()
                .any(|message| message.content.as_deref() == Some("steer input")),
            "recovery reads the consumed steer from the same snapshot"
        );
        assert!(
            messages.iter().any(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("\"status\":\"queued\""))
            }),
            "recovery keeps the snapshot's queued Subagent result"
        );
        assert!(
            messages.iter().any(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("delivery result"))
            }),
            "recovery reads the consumed delivery from the same snapshot"
        );
        assert!(messages.iter().all(|message| {
            message
                .content
                .as_deref()
                .is_none_or(|content| !content.contains("new result"))
        }));
    }
    let (fresh, _state_guard) =
        neha_bot::run::load_history_snapshot(space.plane.store.as_ref(), &space.plane.state, run)
            .await
            .unwrap();
    assert_eq!(fresh.compactions.len(), 1);
    assert_eq!(
        fresh
            .run(child)
            .expect("the finished child")
            .result
            .as_deref(),
        Some("new result")
    );
}

#[tokio::test]
async fn a_subagent_prompt_reports_to_its_parent_not_the_user() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let subagent = Id::new();
    let mut request = {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().subagent = Some(subagent);
        pending(&state, bot, chat, owner)
    };
    request.run = run;
    request.subagent = Some(subagent);
    request.input = Some("Find X".into());

    let prompt = neha_bot::run::system_prompt(&space.plane.state, &request);
    assert!(prompt.contains("Subagent"));
    assert!(prompt.contains("parent Bot"));
    assert!(!prompt.contains("answer the User's Message"));
    assert!(prompt.contains("cannot post Messages or Pages"));
}

#[tokio::test]
async fn a_failed_subagent_does_not_write_to_the_chat() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let parent_message = {
        let state = space.plane.state.read().unwrap();
        state.runs[&run].message
    };
    let child = Id::new();
    let subagent = Id::new();
    space
        .record(
            Id::new(),
            "subagent-child",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": child,
                        "message": parent_message,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent,
                        "subagent_title": "Research",
                        "subagent_parent": run,
                        "input": "Find X",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let child_view = {
        let state = space.plane.state.read().unwrap();
        state.runs[&child].clone()
    };

    neha_bot::run::fail_queued_run(
        space.plane.store.as_ref(),
        &space.plane.state,
        &space.plane.events,
        &child_view,
        "the Machine is offline",
        &space.plane.runs,
    )
    .await
    .unwrap();

    let child_run = space
        .plane
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(child_run.status, RunStatus::Failed);
    let chat_messages = space
        .plane
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap();
    assert!(
        chat_messages
            .iter()
            .all(|message| message.run != Some(child)),
        "a failed Subagent's reason is data for the parent, not a Chat Message"
    );
}

#[tokio::test]
async fn a_spawn_over_the_concurrency_limit_still_records_a_queued_subagent() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    for index in 0..5 {
        let call = LoopCall {
            call: format!("spawn-{index}"),
            tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
            arguments: json!({"title": format!("Task {index}"), "prompt": "Find X"}),
            ..LoopCall::default()
        };
        let request = neha_loop::tools::SubagentCall::Spawn {
            title: format!("Task {index}"),
            prompt: "Find X".into(),
        };
        let output = recorder.subagent(1, &call, &request).await.unwrap();
        assert!(
            output.text.contains("\"status\":\"queued\""),
            "{}",
            output.text
        );
    }
    let state = space.plane.state.read().unwrap();
    assert_eq!(
        state
            .runs
            .values()
            .filter(|run| run.subagent.is_some())
            .count(),
        5,
        "the per-Bot limit is enforced when a child starts, so no spawn is lost"
    );
}

#[tokio::test]
async fn a_subagent_send_queues_a_turn_and_rebuilds_the_private_history() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&parent)
        .unwrap()
        .locale = Some("zh-CN".to_owned());
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let spawn = LoopCall {
        call: "spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Research".into(),
                prompt: "Find X".into(),
            },
        )
        .await
        .unwrap();
    let (subagent, first) = {
        let state = space.plane.state.read().unwrap();
        let first = state
            .runs
            .values()
            .find(|run| run.subagent.is_some())
            .cloned()
            .unwrap();
        (first.subagent.unwrap(), first.id)
    };

    let send = LoopCall {
        call: "send".into(),
        tool: neha_loop::tools::SUBAGENT_SEND.into(),
        arguments: json!({"subagent": subagent, "message": "Now explain it."}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            2,
            &send,
            &neha_loop::tools::SubagentCall::Send {
                subagent,
                message: "Now explain it.".into(),
            },
        )
        .await
        .unwrap();
    // The same parent call replays without creating a third turn.
    recorder
        .subagent(
            2,
            &send,
            &neha_loop::tools::SubagentCall::Send {
                subagent,
                message: "Now explain it.".into(),
            },
        )
        .await
        .unwrap();

    let second = {
        let mut state = space.plane.state.write().unwrap();
        let runs: Vec<_> = state
            .runs
            .values()
            .filter(|run| run.subagent == Some(subagent))
            .cloned()
            .collect();
        assert_eq!(runs.len(), 2, "one spawn and one send");
        assert!(
            runs.iter()
                .all(|run| run.locale.as_deref() == Some("zh-CN")),
            "each Subagent turn inherits the parent Run's UI locale: {runs:?}"
        );
        let first = state.runs.get_mut(&first).unwrap();
        first.status = RunStatus::Succeeded;
        first.result = Some("X is 42.".to_owned());
        runs.into_iter()
            .max_by_key(|run| run.seq)
            .expect("the second turn")
            .id
    };

    let mut request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    request.run = second;
    request.subagent = Some(subagent);
    request.input = Some("Now explain it.".into());
    let history = neha_bot::run::build_history(&space.plane.state, &request).unwrap();
    let contents: Vec<_> = history
        .iter()
        .map(|message| message.content.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(contents, ["Find X", "X is 42.", "Now explain it."]);
    let mcp = neha_bot::run::McpCatalog::default();
    let view = {
        let state = space.plane.state.read().unwrap();
        state.runs[&second].clone()
    };
    let recovered = {
        let state = space.plane.state.read().unwrap();
        crate::commands::runs::recovery::recovery_input(&state, &view, &mcp)
    };
    let recovered: Vec<_> = recovered
        .history
        .iter()
        .map(|message| message.content.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(
        recovered,
        ["Find X", "X is 42.", "Now explain it."],
        "recovery reads the same private history as the first turn"
    );
}

#[tokio::test]
async fn a_stop_with_an_unknown_subagent_is_a_tool_refusal() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let call = LoopCall {
        call: "stop".into(),
        tool: neha_loop::tools::SUBAGENT_STOP.into(),
        arguments: json!({"subagent": Id::new()}),
        ..LoopCall::default()
    };
    let output = recorder
        .subagent(
            1,
            &call,
            &neha_loop::tools::SubagentCall::Stop {
                subagent: Id::new(),
            },
        )
        .await
        .unwrap();
    assert!(
        !output.text.is_empty(),
        "the unknown Subagent refusal reaches the caller: {}",
        output.text
    );
    assert_eq!(
        space.plane.state.read().unwrap().runs[&parent].status,
        RunStatus::Running,
        "an unknown Subagent does not end the parent Run"
    );
}

#[tokio::test]
async fn stopping_a_subagent_ends_every_active_and_queued_turn() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let spawn = LoopCall {
        call: "spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Research".into(),
                prompt: "Find X".into(),
            },
        )
        .await
        .unwrap();
    let (subagent, first) = {
        let state = space.plane.state.read().unwrap();
        let first = state
            .runs
            .values()
            .find(|run| run.subagent.is_some())
            .cloned()
            .unwrap();
        (first.subagent.unwrap(), first.id)
    };
    let send = LoopCall {
        call: "send".into(),
        tool: neha_loop::tools::SUBAGENT_SEND.into(),
        arguments: json!({"subagent": subagent, "message": "More"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            2,
            &send,
            &neha_loop::tools::SubagentCall::Send {
                subagent,
                message: "More".into(),
            },
        )
        .await
        .unwrap();
    let (stopped, second) = {
        let state = space.plane.state.read().unwrap();
        let second = state
            .runs
            .values()
            .filter(|run| run.subagent == Some(subagent) && run.id != first)
            .map(|run| run.id)
            .next()
            .unwrap();
        let runs = state
            .runs
            .values()
            .filter(|run| run.subagent == Some(subagent))
            .cloned()
            .collect::<Vec<_>>();
        (
            neha_bot::run::drafts::stop_drafts(&state, subagent, bot, chat, owner, &runs).unwrap(),
            second,
        )
    };
    let finished = stopped
        .drafts
        .iter()
        .filter(|draft| draft.kind == EventKind::RunFinished)
        .count();
    assert_eq!(finished, 2, "both active turns end in one transaction");
    assert!(stopped.answer.contains(first.to_string().as_str()));
    assert!(stopped.answer.contains(second.to_string().as_str()));
}

#[tokio::test]
async fn subagent_list_show_and_tool_prefer_waiting_over_queued_continuation() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let spawn = LoopCall {
        call: "spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Research".into(),
                prompt: "Find X".into(),
            },
        )
        .await
        .unwrap();
    let (subagent, first) = {
        let state = space.plane.state.read().unwrap();
        let first = state
            .runs
            .values()
            .find(|run| run.subagent.is_some())
            .cloned()
            .unwrap();
        (first.subagent.unwrap(), first.id)
    };
    let send = LoopCall {
        call: "send".into(),
        tool: neha_loop::tools::SUBAGENT_SEND.into(),
        arguments: json!({"subagent": subagent, "message": "Follow up"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            2,
            &send,
            &neha_loop::tools::SubagentCall::Send {
                subagent,
                message: "Follow up".into(),
            },
        )
        .await
        .unwrap();
    // Move the first turn to Waiting with recorded step and plan progress while
    // the continuation remains Queued.
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let anchor = space.plane.state.read().unwrap().runs[&first].message;
    let waiting_events = vec![
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": first,
                "chat": chat,
                "bot": bot,
                "command": first,
                "message": anchor,
                "subagent": subagent,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": first,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "plan-1",
                    "tool": "plan",
                    "arguments": {
                        "entries": [
                            {"title": "Fetch docs", "state": "done"},
                            {"title": "Compare", "state": "doing"},
                        ],
                    },
                    "refused": null,
                }],
                "usage": null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunPlanned,
            Author::Bot(bot),
            json!({
                "run": first,
                "step": 1,
                "call": "plan-1",
                "entries": [
                    {"title": "Fetch docs", "state": "done"},
                    {"title": "Compare", "state": "doing"},
                ],
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": first,
                "step": 1,
                "tool_calls": 1,
                "usage": null,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            json!({
                "approval": Id::new(),
                "run": first,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": owner,
                "action": Id::new(),
                "index": 0,
                "step": 2,
                "call": "shell-1",
                "tool": "shell",
                "arguments": {"command": "ls"},
                "summary": "shell: ls",
                "reason": "rule",
                "ambiguous": false,
            }),
        )
        .acting(owner),
    ];
    append(
        space.plane.store.as_ref(),
        owner,
        Id::new(),
        format!("wait:{first}"),
        waiting_events,
        None,
        None,
    )
    .await
    .unwrap();

    // The Bot's own subagent_list tool names the waiting turn, not the queued continuation.
    let list_call = LoopCall {
        call: "list".into(),
        tool: neha_loop::tools::SUBAGENT_LIST.into(),
        arguments: json!({"subagent": subagent}),
        ..LoopCall::default()
    };
    let tool_answer = recorder
        .subagent(
            3,
            &list_call,
            &neha_loop::tools::SubagentCall::List {
                subagent: Some(subagent),
            },
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&tool_answer.text).unwrap();
    assert_eq!(parsed["run"], json!(first));
    assert_eq!(parsed["status"], json!("waiting"));
    assert_eq!(parsed["steps"], json!(1));
    assert_eq!(parsed["plan"], json!(2));
    assert_eq!(parsed["runs"], json!(2));

    // The command surface `subagent_list` and `subagent_show` agree and keep
    // the active turn's projected step and plan counts.
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space.context();
    let context = context.runs_env();
    let listed = crate::commands::subagents::list(&context, &account, chat, None)
        .await
        .unwrap();
    assert_eq!(listed.result["subagents"][0]["status"], json!("waiting"));
    assert_eq!(listed.result["subagents"][0]["runs"], json!(2));
    assert_eq!(listed.result["subagents"][0]["can_stop"], json!(true));
    let shown = crate::commands::subagents::show(&context, &account, subagent)
        .await
        .unwrap();
    assert_eq!(shown.result["run"], json!(first));
    assert_eq!(shown.result["status"], json!("waiting"));
    assert_eq!(shown.result["steps"], json!(1));
    assert_eq!(shown.result["plan"], json!(2));
}

#[tokio::test]
async fn group_approval_cards_include_thread_for_acting_user_subagent_card() {
    let (space, owner, bot, _chat, _parent) = vault_recorder_space().await;
    let group = Id::new();
    let root = Id::new();
    let parent = Id::new();
    let child = Id::new();
    let subagent = Id::new();
    let approval = Id::new();
    let action = Id::new();
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;

    let drafts = vec![
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({
                "group": group,
                "owner": owner,
                "name": "Research",
            }),
        ),
        EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": root,
                "chat": group,
                "text": "Check this",
            }),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": parent,
                "chat": group,
                "bot": bot,
                "command": parent,
                "message": root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": child,
                "chat": group,
                "bot": bot,
                "command": child,
                "message": root,
                "origin": "subagent",
                "subagent": subagent,
                "subagent_title": "Research",
                "subagent_parent": parent,
                "input": "Check X",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": child,
                "chat": group,
                "bot": bot,
                "command": child,
                "message": root,
                "subagent": subagent,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            json!({
                "approval": approval,
                "run": child,
                "bot": bot,
                "computer": computer,
                "chat": group,
                "acting": owner,
                "action": action,
                "index": 0,
                "step": 1,
                "call": "c1",
                "tool": "shell",
                "arguments": {"command": "ls"},
                "summary": "shell: ls",
                "reason": "rule",
                "ambiguous": false,
            }),
        )
        .acting(owner),
    ];
    append(
        space.plane.store.as_ref(),
        owner,
        Id::new(),
        format!("group-approval-thread:{group}"),
        drafts,
        None,
        None,
    )
    .await
    .unwrap();

    let pending_approvals = space
        .plane
        .store
        .reader()
        .pending_approvals(Some(group), false)
        .await
        .unwrap();
    let state = space.plane.state.read().unwrap();
    let cards =
        crate::commands::approvals::approval_cards_in(&state, group, owner, &pending_approvals)
            .unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["run"], json!(child));
    assert_eq!(cards[0]["thread"], json!(root));
    assert_eq!(cards[0]["subagent_title"], json!("Research"));
}
#[tokio::test]
async fn a_failed_subagent_delivery_names_the_id_and_reason() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let spawn = LoopCall {
        call: "spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Research".into(),
                prompt: "Find X".into(),
            },
        )
        .await
        .unwrap();
    let child = {
        let mut state = space.plane.state.write().unwrap();
        let id = state
            .runs
            .values()
            .find(|run| run.subagent.is_some())
            .map(|run| run.id)
            .unwrap();
        let run = state.runs.get_mut(&id).unwrap();
        run.status = RunStatus::Failed;
        run.error = Some("the Machine is offline".into());
        run.clone()
    };
    let text = neha_bot::run::delivery_text(&child);
    assert!(text.contains(&child.subagent.unwrap().to_string()));
    assert!(text.contains("the Machine is offline"));
}

#[tokio::test]
async fn recorder_deliveries_match_the_hot_pending_subagents() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let (child, consumed, running) = (Id::new(), Id::new(), Id::new());
    let mut drafts = Vec::new();
    for (run, status) in [
        (child, "succeeded"),
        (consumed, "succeeded"),
        (running, "running"),
    ] {
        let acting = owner;
        let (command, message, subagent) = (Id::new(), Id::new(), Id::new());
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                    "settles_command": false,
                    "origin": "subagent",
                    "subagent": subagent,
                    "subagent_title": "Research",
                    "subagent_parent": parent,
                    "input": "Find X",
                }),
            )
            .acting(acting),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                }),
            )
            .acting(acting),
        );
        if status != "running" {
            drafts.push(
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "status": status,
                        "reply": null,
                        "usage": neha::usage::Usage::default(),
                        "error": null,
                    }),
                )
                .acting(acting),
            );
        }
    }
    space
        .record(Id::new(), "recorder:deliveries", drafts, json!({}))
        .await;
    // The parent consumes one delivery, so only the other terminal child of
    // its own acting User is still pending.
    space
        .record(
            Id::new(),
            "recorder:consume-delivery",
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": parent,
                        "step": 1,
                        "content": "consumed",
                        "calls": [],
                        "consumed_deliveries": [consumed],
                        "usage": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let read = recorder.deliveries().await.unwrap();
    let mut replayed = neha_record::state::ReplayState::default();
    for event in space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events
    {
        replayed.apply(&event).unwrap();
    }
    let hot = replayed
        .unconsumed_deliveries(parent)
        .iter()
        .map(|run| run.id)
        .collect::<Vec<_>>();
    assert_eq!(
        read.iter().map(|delivery| delivery.run).collect::<Vec<_>>(),
        hot
    );
    assert_eq!(hot, [child]);
}

#[tokio::test]
async fn a_delivery_follows_the_anchor_message_thread_recorded_after_its_run() {
    let (space, owner, bot, _chat, _parent) = vault_recorder_space().await;
    let (group, root, parent, child, anchor) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let subagent = Id::new();
    space
        .record(
            Id::new(),
            "group:delivery-before-anchor",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Research"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": root, "chat": group, "text": "thread root"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": parent,
                        "chat": group,
                        "bot": bot,
                        "command": parent,
                        "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": parent,
                        "chat": group,
                        "bot": bot,
                        "command": parent,
                        "message": root,
                    }),
                )
                .acting(owner),
                // The child is queued before its anchor Message exists, so it
                // captures no Thread at queue time.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": group,
                        "bot": bot,
                        "command": child,
                        "message": anchor,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent,
                        "subagent_title": "Research",
                        "subagent_parent": parent,
                        "input": "Find X",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": group,
                        "bot": bot,
                        "command": child,
                        "message": anchor,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "status": "succeeded",
                        "reply": null,
                        "usage": neha::usage::Usage::default(),
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap()
            .unwrap()
            .thread_id,
        None,
        "the Run was queued before its anchor Message existed"
    );

    space
        .record(
            Id::new(),
            "group:delivery-anchor",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": anchor,
                    "chat": group,
                    "text": "the answer belongs here",
                    "reply_to": root,
                }),
            )],
            json!({}),
        )
        .await;

    let candidates = space
        .plane
        .store
        .reader()
        .pending_deliveries(neha_record_sql::store::read::PendingDeliveryQuery {
            bot,
            chat: Some(group),
            acting: Some(owner),
            cancelled: true,
        })
        .await
        .unwrap();
    assert_eq!(
        candidates.iter().map(|run| run.id).collect::<Vec<_>>(),
        [child],
        "the projection does not filter the delivery by the captured Thread"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .message_by_id(anchor)
            .await
            .unwrap()
            .unwrap()
            .thread_id,
        Some(root),
        "the anchor Message joined its Thread after the Run was queued"
    );
    let state = space.plane.state.read().unwrap();
    let deliveries = neha_bot::run::deliveries_in_thread(&state, parent, candidates, None, None);
    assert_eq!(
        deliveries.iter().map(|run| run.id).collect::<Vec<_>>(),
        [child],
        "the delivery follows the anchor Message's current Thread"
    );
}

#[tokio::test]
async fn queue_budget_and_task_reads_match_hot_state_parity() {
    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let (group, root, repeated_msg) = (Id::new(), Id::new(), Id::new());
    let (queued_1, queued_2, waiting_run, delivery_1, delivery_2) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let (subagent_a, subagent_b) = (Id::new(), Id::new());
    let (sub_a_running, sub_a_queued, sub_b_queued) = (Id::new(), Id::new(), Id::new());
    let task_id = Id::new();
    let binding = Id::new();

    // Seed a Group, Thread, repeated-ID human/bot cursor pair, Runs across
    // Main and Subagent lanes, and a Board Task bound to `parent`.
    space
        .record(
            Id::new(),
            "queue-budget-parity",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Parity",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": root,
                        "chat": group,
                        "text": "thread root",
                    }),
                ),
                // Delivery recorded BEFORE the later human cursor.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_1,
                        "chat": group,
                        "bot": bot,
                        "command": delivery_1,
                        "message": root,
                        "settles_command": false,
                        "origin": "subagent_delivery",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": delivery_1, "status": "succeeded"}),
                )
                .acting(owner),
                // User Message followed by a Bot reply: budget must reset on
                // the User Message and ignore the Bot reply (`bot_id IS NOT NULL`).
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": repeated_msg,
                        "chat": group,
                        "text": "human turn",
                        "reply_to": root,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": Id::new(),
                        "chat": group,
                        "text": "bot reply after human turn",
                        "reply_to": root,
                    }),
                )
                .acting(owner),
                // Delivery recorded AFTER the human cursor (counts = 1).
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_2,
                        "chat": group,
                        "bot": bot,
                        "command": delivery_2,
                        "message": root,
                        "settles_command": false,
                        "origin": "subagent_delivery",
                    }),
                )
                .acting(owner),
                // Queued & Waiting main Runs for queue_place and lane_runs.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": waiting_run,
                        "chat": chat,
                        "bot": bot,
                        "command": waiting_run,
                        "message": root,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": waiting_run,
                        "chat": chat,
                        "bot": bot,
                        "command": waiting_run,
                        "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(bot),
                    json!({"run": waiting_run, "reason": "control"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": queued_1,
                        "chat": chat,
                        "bot": bot,
                        "command": queued_1,
                        "message": root,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": queued_2,
                        "chat": chat,
                        "bot": bot,
                        "command": queued_2,
                        "message": root,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                // Subagent lanes.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": sub_a_running,
                        "chat": chat,
                        "bot": bot,
                        "command": sub_a_running,
                        "message": root,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent_a,
                        "subagent_title": "A",
                        "subagent_parent": parent,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": sub_a_running,
                        "chat": chat,
                        "bot": bot,
                        "command": sub_a_running,
                        "message": root,
                        "subagent": subagent_a,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": sub_a_queued,
                        "chat": chat,
                        "bot": bot,
                        "command": sub_a_queued,
                        "message": root,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent_a,
                        "subagent_title": "A",
                        "subagent_parent": parent,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": sub_b_queued,
                        "chat": chat,
                        "bot": bot,
                        "command": sub_b_queued,
                        "message": root,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": subagent_b,
                        "subagent_title": "B",
                        "subagent_parent": parent,
                    }),
                )
                .acting(owner),
                // A Run of the Task's own Group is its binding: a Task only
                // ever binds a Run that works its Thread.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": binding,
                        "chat": group,
                        "bot": bot,
                        "command": binding,
                        "message": root,
                        "settles_command": false,
                        "origin": "board_task",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": binding,
                        "chat": group,
                        "bot": bot,
                        "command": binding,
                        "message": root,
                    }),
                )
                .acting(owner),
                // Board Task claimed by `binding`.
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task_id,
                        "group": group,
                        "root_message": root,
                        "owner": owner,
                        "state": "ready",
                        "tags": [],
                        "needs": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": task_id,
                        "state": "claimed",
                        "run": binding,
                        "bot": bot,
                        "by": owner,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let reader = space.plane.store.reader();
    let main_lane = reader
        .lane_runs(neha_record_sql::store::read::LaneRunQuery {
            bot,
            chat: Some(chat),
            thread: None,
            subagent: None,
        })
        .await
        .unwrap();
    let sub_a_lane = reader
        .lane_runs(neha_record_sql::store::read::LaneRunQuery {
            bot,
            chat: None,
            thread: None,
            subagent: Some(subagent_a),
        })
        .await
        .unwrap();
    let active_subs = reader.active_subagent_runs(bot).await.unwrap();
    let queued_2_seq = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .get(&queued_2)
        .unwrap()
        .seq;
    let sql_place = reader
        .queue_place(neha_record_sql::store::read::QueuePlaceQuery {
            bot,
            chat,
            thread: None,
            before: queued_2_seq,
        })
        .await
        .unwrap();
    let sql_delivery = reader
        .delivery_context(neha_record_sql::store::read::DeliveryContextQuery {
            bot,
            chat: group,
            acting: owner,
            thread: Some(root),
            since: None,
            include_budget: true,
            claim_deliveries_only: false,
        })
        .await
        .unwrap();
    let blocked_batch = crate::board::derive_task_transitions(
        space.plane.store.backend(),
        &space.plane.state,
        vec![
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                json!({"run": binding}),
            )
            .acting(owner),
        ],
    )
    .await
    .unwrap();
    let sql_transition = blocked_batch
        .into_iter()
        .find(|draft| draft.kind == EventKind::TaskStateChanged);
    let ready_batch = crate::board::derive_task_transitions(
        space.plane.store.backend(),
        &space.plane.state,
        vec![
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": binding, "status": neha::record::RunStatus::Cancelled}),
            )
            .acting(owner),
        ],
    )
    .await
    .unwrap();
    let sql_ready = ready_batch
        .into_iter()
        .find(|draft| draft.kind == EventKind::TaskStateChanged);

    // Verify exact parity against Hot State scans.
    {
        let state = space.plane.state.read().unwrap();
        let hot_main_queued = state
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.chat == chat
                    && run.subagent.is_none()
                    && run.status == neha::record::RunStatus::Queued
            })
            .min_by_key(|run| run.seq)
            .map(|run| run.id);
        assert_eq!(main_lane.queued, hot_main_queued);
        assert_eq!(sub_a_lane.queued, Some(sub_a_queued));
        assert_eq!(sub_a_lane.active_run, Some(sub_a_running));

        let mut hot_active_subs: Vec<(Id, Id)> = state
            .runs
            .values()
            .filter(|run| {
                run.bot == bot
                    && run.subagent.is_some()
                    && matches!(
                        run.status,
                        neha::record::RunStatus::Queued
                            | neha::record::RunStatus::Running
                            | neha::record::RunStatus::Waiting
                    )
            })
            .map(|run| (run.id, run.subagent.unwrap()))
            .collect();
        hot_active_subs.sort_unstable();
        let mut sql_active_subs: Vec<(Id, Id)> = active_subs
            .into_iter()
            .map(|entry| (entry.run, entry.subagent))
            .collect();
        sql_active_subs.sort_unstable();
        assert_eq!(sql_active_subs, hot_active_subs);

        let hot_place = u32::try_from(
            state
                .active_runs(bot)
                .into_iter()
                .filter(|run| run.chat == chat && run.seq < queued_2_seq)
                .count()
                + 1,
        )
        .unwrap();
        assert_eq!(sql_place, hot_place);
    };

    let mut replayed = neha_record::state::ReplayState::default();
    for event in space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .unwrap()
        .events
    {
        replayed.apply(&event).unwrap();
    }
    let hot_task = replayed
        .tasks()
        .find(|task| task.active_run == Some(binding))
        .map(|task| task.task);
    let hot_last_user = replayed
        .cold_snapshot()
        .messages
        .iter()
        .filter(|msg| {
            msg.chat == group
                && msg.thread_id == Some(root)
                && matches!(msg.author, Author::User(_))
        })
        .map(|msg| msg.seq)
        .max()
        .unwrap_or(neha::seq::Seq::ZERO);
    let hot_deliveries = replayed
        .all_runs()
        .filter(|run| {
            run.origin == neha::record::RunOrigin::SubagentDelivery
                && run.bot == bot
                && run.chat == group
                && run.acting == owner
                && run.seq > hot_last_user
                && replayed
                    .message(run.message, run.chat)
                    .and_then(|msg| msg.thread_id)
                    == Some(root)
        })
        .count() as u64;
    assert_eq!(sql_delivery.deliveries_since_user, hot_deliveries);
    assert_eq!(sql_delivery.deliveries_since_user, 1);
    assert!(sql_delivery.active_runs.contains(&delivery_2));

    assert_eq!(hot_task, Some(task_id));
    assert_eq!(
        sql_transition.unwrap().data["task"],
        json!(task_id),
        "board commit reactor (Blocked) matches Hot active_run lookup"
    );
    assert_eq!(
        sql_ready.unwrap().data["task"],
        json!(task_id),
        "board commit reactor (Ready) matches Hot active_run lookup"
    );
}

#[tokio::test]
async fn recorder_steers_point_reads_projected_message_and_file_after_hot_eviction() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let (steer_msg, file_id) = (Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "steer-point-read",
            vec![
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file_id,
                        "chat": chat,
                        "name": "notes.md",
                        "media_type": "text/markdown",
                        "size": 128,
                        "sha256": "a".repeat(64),
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": steer_msg,
                        "chat": chat,
                        "text": "focus on the log",
                        "file": file_id,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({
                        "run": parent,
                        "message": steer_msg,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());

    // First read with Hot intact.
    let live = recorder.steers().await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].message, steer_msg);
    assert!(live[0].text.contains("focus on the log"));
    assert!(live[0].text.contains("name=\"notes.md\""));

    // Hot State carries no Message or File history; point-reading the
    // projection still produces the identical Steer.
    let after_evict = recorder.steers().await.unwrap();
    assert_eq!(after_evict.len(), 1);
    assert_eq!(after_evict[0].message, steer_msg);
    assert_eq!(after_evict[0].text, live[0].text);
}

#[tokio::test]
async fn stopping_a_waiting_subagent_releases_its_first_use_claim() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, parent) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, parent), Vec::new());
    let spawn = LoopCall {
        call: "spawn".into(),
        tool: neha_loop::tools::SUBAGENT_SPAWN.into(),
        arguments: json!({"title": "Research", "prompt": "Find X"}),
        ..LoopCall::default()
    };
    recorder
        .subagent(
            1,
            &spawn,
            &neha_loop::tools::SubagentCall::Spawn {
                title: "Research".into(),
                prompt: "Find X".into(),
            },
        )
        .await
        .unwrap();
    let (subagent, child) = {
        let mut state = space.plane.state.write().unwrap();
        let child = state
            .runs
            .values()
            .find(|run| run.subagent.is_some())
            .map(|run| run.id)
            .unwrap();
        state.runs.get_mut(&child).unwrap().status = RunStatus::Waiting;
        (state.runs[&child].subagent.unwrap(), child)
    };
    let key = (bot, owner, chat);
    space
        .plane
        .runs
        .claim_first_use_with_state(key, child, &space.plane.state)
        .await
        .keep();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(50),
            space
                .plane
                .runs
                .claim_first_use_with_state(key, Id::new(), &space.plane.state),
        )
        .await
        .is_err(),
        "the held claim blocks another lane before the stop"
    );
    let stop = LoopCall {
        call: "stop".into(),
        tool: neha_loop::tools::SUBAGENT_STOP.into(),
        arguments: json!({"subagent": subagent}),
        ..LoopCall::default()
    };
    recorder
        .subagent(2, &stop, &neha_loop::tools::SubagentCall::Stop { subagent })
        .await
        .unwrap();
    let claimed = tokio::time::timeout(
        std::time::Duration::from_millis(200),
        space
            .plane
            .runs
            .claim_first_use_with_state(key, Id::new(), &space.plane.state),
    )
    .await;
    assert!(
        claimed.is_ok(),
        "stopping the Waiting child releases its first-use claim"
    );
}

mod read_details {
    use super::*;
    use crate::commands::reasoning_row;
    use neha::surface::{
        BotActiveRuns, CommandCall, RunItemDetail, RunItemTarget, RunList, RunTrace, TraceAction,
        TraceDirection,
    };
    use neha_loop::model::ReasoningCapture;
    use neha_record::state::{
        ActionView, ChatStatus, ChatView, GroupView, McpServerView, RunView, StepView, UserView,
    };
    use neha_record_sql::store::{AppendRequest, ReasoningWrite, RunMetadataWrite};

    struct Details {
        space: TestSpace,
        owner: Account,
        bot: Id,
        chat: Id,
        run: RunView,
    }

    impl Details {
        async fn open() -> Self {
            let space = TestSpace::open().await;
            let owner = account(true);
            let bot = Id::new();
            let chat = Id::new();
            let mut run = run_view(None);
            run.seq = Seq::ZERO;
            run.started = Some(Seq::ZERO);
            run.bot = bot;
            run.chat = chat;
            run.acting = owner.id;
            {
                let mut state = space.plane.state.write().unwrap();
                state.users.insert(
                    owner.id,
                    UserView {
                        id: owner.id,
                        display_name: owner.display_name.clone(),
                        role: owner.role,
                        authenticator: false,
                    },
                );
                state.bots.insert(
                    bot,
                    BotView {
                        description: None,
                        id: bot,
                        owner: owner.id,
                        owner_memory_count: None,
                        uses_personal_model: None,
                        ..bot_view()
                    },
                );
                state.chats.insert(
                    chat,
                    ChatView {
                        id: chat,
                        owner: owner.id,
                        bot,
                        status: ChatStatus::Idle,
                        active_run: None,
                        plan: None,
                        waiting: None,
                        background: None,
                        last_message_preview: None,
                        work_plan: None,
                        work_plan_summary: None,
                    },
                );
                state.runs.insert(run.id, run.clone());
            }
            Self {
                space,
                owner,
                bot,
                chat,
                run,
            }
        }

        fn outsider(&self) -> Account {
            let outsider = account(false);
            self.space.plane.state.write().unwrap().users.insert(
                outsider.id,
                UserView {
                    id: outsider.id,
                    display_name: outsider.display_name.clone(),
                    role: outsider.role,
                    authenticator: false,
                },
            );
            outsider
        }

        async fn call(&self, caller: &Account, command: CommandCall) -> Result<Value, ApiError> {
            let session = crate::identity::Session {
                id: Id::new(),
                kind: "cli".to_owned(),
                name: String::new(),
                created_at: 0,
                last_seen: 0,
                credential_source: None,
                channel_kind: None,
            };
            super::super::super::execute(
                &self.space.context(),
                caller,
                &session,
                Id::new(),
                command,
            )
            .await
            .map(|outcome| outcome.result)
        }

        fn trace(&self, run: Id) -> RunTrace {
            RunTrace {
                run,
                step_cursor: None,
                action_cursor: None,
                direction: None,
                limit: None,
                include_internal: false,
            }
        }

        fn replace_run(&self, run: &RunView) {
            self.space
                .plane
                .state
                .write()
                .unwrap()
                .runs
                .insert(run.id, run.clone());
        }

        async fn record_run(&self, run: &RunView, started: bool) {
            self.record_run_at(run, started, None).await;
        }

        async fn record_run_at(&self, run: &RunView, started: bool, at: Option<Timestamp>) {
            self.space.plane.state.write().unwrap().runs.remove(&run.id);
            let mut drafts = vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(self.bot),
                    json!({
                        "run": run.id,
                        "chat": run.chat,
                        "bot": run.bot,
                        "command": run.command,
                        "message": run.message,
                        "settles_command": false,
                        "origin": run.origin,
                        "subagent": run.subagent,
                        "subagent_title": run.subagent_title,
                        "subagent_parent": run.subagent_parent,
                        "input": run.input,
                    }),
                )
                .acting(self.owner.id),
            ];
            if started {
                drafts.push(
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(self.bot),
                        json!({
                            "run": run.id,
                            "chat": run.chat,
                            "bot": run.bot,
                            "command": run.command,
                            "message": run.message,
                        }),
                    )
                    .acting(self.owner.id),
                );
                if let Some(usage) = run.usage {
                    drafts.push(
                        EventDraft::new(
                            EventKind::RunStep,
                            Author::Bot(self.bot),
                            json!({
                                "run": run.id,
                                "step": 1,
                                "usage": usage,
                                "tool_calls": 0,
                            }),
                        )
                        .acting(self.owner.id),
                    );
                }
            }
            let mut request = AppendRequest::new(Id::new(), "run-list-fixture".to_owned(), drafts);
            if let Some(at) = at {
                request = request.with_at(at);
            }
            self.space.plane.store.append(request).await.unwrap();
        }

        async fn record_reasoning(
            &self,
            step: u32,
            text: Option<&str>,
            redacted: bool,
            model: &str,
            thinking: Option<neha::surface::ThinkingLevel>,
        ) {
            let row = reasoning_row(ReasoningCapture {
                text: text.map(str::to_owned),
                redacted,
            });
            self.space
                .plane
                .store
                .append(
                    AppendRequest::new(
                        Id::new(),
                        format!("reasoning:{step}"),
                        vec![
                            EventDraft::new(
                                EventKind::RunStep,
                                Author::Bot(self.bot),
                                json!({
                                    "run": self.run.id,
                                    "step": step,
                                    "tool_calls": 0,
                                }),
                            )
                            .acting(self.owner.id),
                        ],
                    )
                    .with_reasoning(ReasoningWrite {
                        run: self.run.id,
                        step,
                        row: Some(row),
                    })
                    .with_run_metadata(RunMetadataWrite {
                        run: self.run.id,
                        model_name: model.to_owned(),
                        thinking_level: thinking,
                    }),
                )
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn bot_active_runs_scopes_titles_stop_and_process_to_the_reader() {
        let details = Details::open().await;
        let member = details.outsider();
        let group = Id::new();
        let group_run = {
            let mut run = run_view(None);
            run.id = Id::new();
            run.bot = details.bot;
            run.chat = group;
            run.acting = details.owner.id;
            run.status = RunStatus::Running;
            run.seq = Seq::from_i64(10).unwrap();
            run
        };
        let message = Id::new();
        details
            .space
            .record(
                Id::new(),
                "active-message",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(details.owner.id),
                    json!({
                        "message": message,
                        "chat": details.chat,
                        "text": "整理周五的演示提纲。后面还有更多内容",
                    }),
                )],
                json!({}),
            )
            .await;
        let chat_run = {
            let mut run = run_view(None);
            run.id = Id::new();
            run.bot = details.bot;
            run.chat = details.chat;
            run.acting = details.owner.id;
            run.message = message;
            run.status = RunStatus::Running;
            run.seq = Seq::from_i64(11).unwrap();
            run
        };
        {
            let mut state = details.space.plane.state.write().unwrap();
            state.runs.remove(&details.run.id);
            state.bots.get_mut(&details.bot).unwrap().access = neha::record::BotAccess::Everyone;
            state.groups.insert(
                group,
                GroupView {
                    description: None,
                    id: group,
                    owner: details.owner.id,
                    name: "Shared".to_owned(),
                    created: Timestamp::UNIX_EPOCH,
                    members: Vec::new(),
                    everyone: Some(neha::record::GroupRole::Read),
                    status: ChatStatus::Idle,
                    active_runs: Vec::new(),
                    deleted_bots: Vec::new(),
                    board_id: None,
                    archived: false,
                    background: None,
                    canvas: None,
                    canvas_present: None,
                    last_message_preview: None,
                    has_archived_tasks: None,
                },
            );
            state.runs.insert(group_run.id, group_run.clone());
            state.runs.insert(chat_run.id, chat_run.clone());
        }

        let member_view = details
            .call(
                &member,
                CommandCall::BotActiveRuns(BotActiveRuns { bot: details.bot }),
            )
            .await
            .unwrap();
        let member_runs = member_view["runs"].as_array().unwrap();
        assert_eq!(member_runs.len(), 1, "{member_view}");
        assert_eq!(member_runs[0]["run"], json!(group_run.id));
        assert_eq!(member_runs[0]["conversation_name"], json!("Shared"));
        assert_eq!(member_runs[0]["can_stop"], json!(false));
        assert_eq!(member_runs[0]["can_view_process"], json!(false));
        assert!(
            !member_view.to_string().contains(&chat_run.id.to_string()),
            "a member never reads the owner's private Chat run: {member_view}"
        );
        assert_eq!(
            refused(
                details
                    .call(
                        &member,
                        CommandCall::BotActiveRuns(BotActiveRuns { bot: Id::new() }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );

        let owner_view = details
            .call(
                &details.owner,
                CommandCall::BotActiveRuns(BotActiveRuns { bot: details.bot }),
            )
            .await
            .unwrap();
        let owner_runs = owner_view["runs"].as_array().unwrap();
        assert_eq!(owner_runs.len(), 2, "{owner_view}");
        let chat_row = owner_runs
            .iter()
            .find(|run| run["run"] == json!(chat_run.id))
            .expect("the owner sees the private Chat run");
        assert_eq!(chat_row["title"], json!("整理周五的演示提纲"));
        assert!(chat_row.get("conversation_name").is_none());
        assert_eq!(chat_row["can_stop"], json!(true));
        assert_eq!(chat_row["can_view_process"], json!(true));
        let group_row = owner_runs
            .iter()
            .find(|run| run["run"] == json!(group_run.id))
            .expect("the owner sees the shared Group run");
        assert_eq!(group_row["conversation_name"], json!("Shared"));
        assert_eq!(group_row["thread_id"], json!(group_run.message));
        assert_eq!(group_row["can_stop"], json!(true));
        assert_eq!(group_row["can_view_process"], json!(true));
    }

    #[tokio::test]
    async fn bot_active_runs_reads_local_offline_from_the_link_table() {
        let details = Details::open().await;
        let local = Id::new();
        let queued_automation = {
            let mut run = run_view(None);
            run.id = Id::new();
            run.bot = details.bot;
            run.chat = details.chat;
            run.acting = details.owner.id;
            run.origin = RunOrigin::Automation;
            run.status = RunStatus::Queued;
            run.seq = Seq::from_i64(12).unwrap();
            run
        };
        let parked_running = {
            let mut run = run_view(None);
            run.id = Id::new();
            run.bot = details.bot;
            run.chat = details.chat;
            run.acting = details.owner.id;
            run.status = RunStatus::Running;
            run.seq = Seq::from_i64(11).unwrap();
            run
        };
        {
            let mut state = details.space.plane.state.write().unwrap();
            state.runs.remove(&details.run.id);
            state.bots.get_mut(&details.bot).unwrap().computer = local;
            state.computers.insert(
                local,
                neha_record::entities::recorded_computer(
                    local,
                    details.owner.id,
                    "local".to_owned(),
                    "/work".to_owned(),
                    "pluto".to_owned(),
                    neha::record::ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            );
            assert!(
                state.computers[&local].online,
                "the recorded Computer view stays online; the link table decides"
            );
            state
                .runs
                .insert(queued_automation.id, queued_automation.clone());
            state.runs.insert(parked_running.id, parked_running.clone());
        }

        let offline = details
            .call(
                &details.owner,
                CommandCall::BotActiveRuns(BotActiveRuns { bot: details.bot }),
            )
            .await
            .unwrap();
        let offline_runs = offline["runs"].as_array().unwrap();
        assert_eq!(offline_runs.len(), 2, "{offline}");
        for row in offline_runs {
            assert_eq!(row["queue_reason"], json!("computer_offline"), "{offline}");
            assert_eq!(row["computer_name"], json!("pluto"), "{offline}");
        }
        assert_eq!(offline["executing_main"], json!(0), "{offline}");
        assert_eq!(offline["queued_main"], json!(2), "{offline}");

        let (frames, _incoming) = tokio::sync::mpsc::channel(1);
        let _link = details.space.plane.links.connect(
            local,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
        );
        let online = details
            .call(
                &details.owner,
                CommandCall::BotActiveRuns(BotActiveRuns { bot: details.bot }),
            )
            .await
            .unwrap();
        let online_runs = online["runs"].as_array().unwrap();
        assert_eq!(online_runs.len(), 2, "{online}");
        let reasons: Vec<&str> = online_runs
            .iter()
            .map(|row| row["queue_reason"].as_str().unwrap())
            .collect();
        assert!(reasons.contains(&"slot"), "{online}");
        assert!(reasons.contains(&"prior_turn"), "{online}");
        assert!(
            online_runs
                .iter()
                .all(|row| row.get("computer_name").is_none()),
            "{online}"
        );
    }

    fn action(step: u32, tool: &str, arguments: Value, output: &str) -> ActionView {
        ActionView {
            id: Id::new(),
            step,
            tool: tool.to_owned(),
            arguments,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: output.to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        }
    }

    fn exited(mut action: ActionView, code: i32) -> ActionView {
        action.shell = Some(Box::new(neha::record::ShellOutput {
            exit_code: Some(code),
            stdout_sha256: neha::blob::digest(action.output.as_bytes()),
            stdout: action.output.clone(),
            stdout_truncated: false,
            stdout_complete: true,
        }));
        action
    }

    #[tokio::test]
    async fn acl_hides_other_users_runs_in_lists_and_details() {
        let details = Details::open().await;
        let outsider = details.outsider();
        let run = details.run.id;
        assert_eq!(
            refused(
                details
                    .call(
                        &outsider,
                        CommandCall::RunList(RunList {
                            chat: Some(details.chat),
                            ..RunList::default()
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            refused(
                details
                    .call(&outsider, CommandCall::RunTrace(details.trace(run)))
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            refused(
                details
                    .call(
                        &outsider,
                        CommandCall::RunItemDetail(RunItemDetail {
                            run,
                            target: RunItemTarget::Step { step: 1 },
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );

        let group = Id::new();
        details.space.plane.state.write().unwrap().groups.insert(
            group,
            GroupView {
                description: None,
                id: group,
                owner: outsider.id,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: Vec::new(),
                everyone: Some(neha::record::GroupRole::Read),
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,

                has_archived_tasks: None,
            },
        );
        let mut group_run = details.run.clone();
        group_run.chat = group;
        details.replace_run(&group_run);
        let listed = details
            .call(
                &outsider,
                CommandCall::RunList(RunList {
                    chat: Some(group),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            listed["runs"],
            json!([]),
            "a Group spectator learns no Run identifiers"
        );
        assert_eq!(
            refused(
                details
                    .call(
                        &outsider,
                        CommandCall::RunList(RunList {
                            bot: Some(details.bot),
                            ..RunList::default()
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            refused(
                details
                    .call(&outsider, CommandCall::RunTrace(details.trace(run)))
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            refused(
                details
                    .call(
                        &outsider,
                        CommandCall::RunItemDetail(RunItemDetail {
                            run,
                            target: RunItemTarget::Action { action: Id::new() },
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
    }

    #[tokio::test]
    async fn a_large_trace_stays_in_one_frame_and_details_return_the_full_output() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        run.cwd = Some("/tmp/work".to_owned());
        let output = "x".repeat(32 * 1024);
        let mut last = None;
        for step in 1..=60 {
            let call = action(step, "shell", json!({"command": "true"}), &output);
            last = Some(call.id);
            run.actions.push(call);
            run.steps.push(StepView {
                index: step,
                usage: None,
                tool_calls: 1,
                skipped: Vec::new(),

                web_activities: Vec::new(),
            });
        }
        details.replace_run(&run);

        let mut first_page = details.trace(run.id);
        first_page.limit = Some(30);
        let first = details
            .call(&details.owner, CommandCall::RunTrace(first_page))
            .await
            .unwrap();
        assert!(serde_json::to_vec(&first).unwrap().len() < neha::surface::MAX_FRAME_BYTES);
        assert_eq!(first["steps"].as_array().unwrap().len(), 30);
        assert_eq!(first["steps"][0]["step"], json!(1));
        assert_eq!(first["steps"][29]["step"], json!(30));
        assert_eq!(
            first["step_count"],
            json!(60),
            "a page keeps the whole Run's step count"
        );
        assert_eq!(first["cwd"], json!("/tmp/work"));
        assert_eq!(first["has_earlier"], json!(false));
        assert_eq!(first["has_later"], json!(true));
        assert_eq!(
            first["steps"][0]["actions"][0]["output"]["inlined"],
            json!(false)
        );
        assert_eq!(
            first["steps"][0]["actions"][0]["output"]["bytes"],
            json!(32 * 1024)
        );

        let mut next = details.trace(run.id);
        next.step_cursor = Some(31);
        next.limit = Some(30);
        let second = details
            .call(&details.owner, CommandCall::RunTrace(next))
            .await
            .unwrap();
        assert_eq!(second["steps"][0]["step"], json!(31));
        assert_eq!(second["steps"][29]["step"], json!(60));
        assert_eq!(
            second["step_count"],
            json!(60),
            "the later page reports the same whole Run's step count"
        );
        assert_eq!(second["has_earlier"], json!(true));
        assert_eq!(second["has_later"], json!(false));

        let detail = details
            .call(
                &details.owner,
                CommandCall::RunItemDetail(RunItemDetail {
                    run: run.id,
                    target: RunItemTarget::Action {
                        action: last.unwrap(),
                    },
                }),
            )
            .await
            .unwrap();
        assert_eq!(detail["action"]["output"], json!(output));
    }

    #[tokio::test]
    async fn trace_marks_in_progress_only_while_the_run_is_active() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        let mut in_flight = action(1, "shell", json!({"command": "sleep 5"}), "");
        in_flight.finished = false;
        in_flight.status = neha::record::ActionStatus::Unknown;
        let mut ended_unknown = action(1, "shell", json!({"command": "disconnect"}), "partial");
        ended_unknown.status = neha::record::ActionStatus::Unknown;
        let finished = action(1, "shell", json!({"command": "true"}), "ok");
        run.actions = vec![in_flight.clone(), ended_unknown.clone(), finished];
        details.replace_run(&run);

        let trace = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        let actions = trace["steps"][0]["actions"].as_array().unwrap();
        assert_eq!(actions[0]["action"], json!(in_flight.id));
        assert_eq!(actions[0]["status"], json!("unknown"));
        assert_eq!(actions[0]["in_progress"], json!(true));
        assert_eq!(actions[1]["action"], json!(ended_unknown.id));
        assert_eq!(actions[1]["status"], json!("unknown"));
        assert!(
            actions[1].get("in_progress").is_none(),
            "a finished Unknown action reports no in-progress field"
        );
        assert!(actions[2].get("in_progress").is_none());

        for status in [
            RunStatus::Succeeded,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            let mut ended = run.clone();
            ended.status = status;
            details.replace_run(&ended);
            let trace = details
                .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
                .await
                .unwrap();
            let actions = trace["steps"][0]["actions"].as_array().unwrap();
            assert!(
                actions
                    .iter()
                    .all(|action| action.get("in_progress").is_none()),
                "{status:?} reports no action as in progress"
            );
        }
    }

    #[test]
    fn an_old_trace_action_without_in_progress_reads_as_none() {
        let action: TraceAction = serde_json::from_value(json!({
            "action": Id::new(),
            "tool": "shell",
            "status": "unknown",
            "summary": "sleep 5",
            "arguments": {"inlined": false, "bytes": 0},
            "output": {"inlined": false, "bytes": 0},
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .unwrap();
        assert_eq!(action.in_progress, None);
        assert!(
            serde_json::to_value(&action)
                .unwrap()
                .get("in_progress")
                .is_none(),
            "an absent in-progress field stays absent on the wire"
        );
    }

    #[tokio::test]
    async fn reasoning_summaries_and_details_return_the_stored_text() {
        let details = Details::open().await;
        details
            .record_reasoning(
                1,
                Some("  first   line\nsecond\tline\n\nlater"),
                false,
                "model-a",
                Some(neha::surface::ThinkingLevel::High),
            )
            .await;
        details
            .record_reasoning(
                2,
                None,
                true,
                "model-a",
                Some(neha::surface::ThinkingLevel::High),
            )
            .await;
        details
            .record_reasoning(
                3,
                Some("plaintext with a hidden block"),
                true,
                "model-a",
                Some(neha::surface::ThinkingLevel::High),
            )
            .await;

        let trace = details
            .call(
                &details.owner,
                CommandCall::RunTrace(details.trace(details.run.id)),
            )
            .await
            .unwrap();
        assert_eq!(trace["run"]["model"], json!("model-a"));
        assert_eq!(trace["run"]["thinking"], json!("high"));
        assert_eq!(trace["run"]["has_reasoning"], json!(true));
        let reasoning = &trace["steps"][0]["reasoning"];
        assert_eq!(reasoning["provided"], json!(true));
        assert_eq!(reasoning["redacted"], json!(false));
        assert_eq!(reasoning["preview"], json!("first line second line"));
        assert_eq!(reasoning["inlined"], json!(true));
        assert_eq!(
            reasoning["text"],
            json!("  first   line\nsecond\tline\n\nlater")
        );
        assert_eq!(reasoning["omitted_bytes"], json!(0));
        let hidden = &trace["steps"][1]["reasoning"];
        assert_eq!(hidden["provided"], json!(false));
        assert_eq!(hidden["redacted"], json!(true));
        assert!(hidden.get("preview").is_none());
        assert_eq!(hidden["inlined"], json!(false));
        let mixed = &trace["steps"][2]["reasoning"];
        assert_eq!(mixed["provided"], json!(true));
        assert_eq!(mixed["redacted"], json!(true));
        assert_eq!(mixed["text"], json!("plaintext with a hidden block"));

        let detail = details
            .call(
                &details.owner,
                CommandCall::RunItemDetail(RunItemDetail {
                    run: details.run.id,
                    target: RunItemTarget::Step { step: 1 },
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            detail["reasoning"]["text"],
            json!("  first   line\nsecond\tline\n\nlater")
        );
        assert_eq!(detail["reasoning"]["provided"], json!(true));

        let mixed = details
            .call(
                &details.owner,
                CommandCall::RunItemDetail(RunItemDetail {
                    run: details.run.id,
                    target: RunItemTarget::Step { step: 3 },
                }),
            )
            .await
            .unwrap();
        assert_eq!(mixed["reasoning"]["provided"], json!(true));
        assert_eq!(mixed["reasoning"]["redacted"], json!(true));
        assert_eq!(
            mixed["reasoning"]["text"],
            json!("plaintext with a hidden block")
        );

        let list = details
            .call(&details.owner, CommandCall::RunList(RunList::default()))
            .await
            .unwrap();
        assert_eq!(list["runs"][0]["model"], json!("model-a"));
        assert_eq!(list["runs"][0]["thinking"], json!("high"));
        assert_eq!(list["runs"][0]["has_reasoning"], json!(true));
    }

    #[tokio::test]
    async fn large_reasoning_stays_out_of_the_trace_frame() {
        let details = Details::open().await;
        let text = "x".repeat(64 * 1024);
        for step in 1..=30 {
            details
                .record_reasoning(step, Some(&text), false, "model-a", None)
                .await;
        }
        let mut request = details.trace(details.run.id);
        request.limit = Some(30);
        let trace = details
            .call(&details.owner, CommandCall::RunTrace(request))
            .await
            .unwrap();
        assert!(serde_json::to_vec(&trace).unwrap().len() < neha::surface::MAX_FRAME_BYTES);
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 30);
        for step in steps {
            assert_eq!(step["reasoning"]["bytes"], json!(64 * 1024));
            assert_eq!(step["reasoning"]["inlined"], json!(false));
            assert!(step["reasoning"].get("text").is_none());
        }
        let detail = details
            .call(
                &details.owner,
                CommandCall::RunItemDetail(RunItemDetail {
                    run: details.run.id,
                    target: RunItemTarget::Step { step: 30 },
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            detail["reasoning"]["text"].as_str().unwrap().len(),
            64 * 1024
        );
        assert!(serde_json::to_vec(&detail).unwrap().len() < neha::surface::MAX_FRAME_BYTES);
    }

    #[tokio::test]
    async fn a_failed_runs_backward_page_starts_at_its_tail() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        for step in 1..=45 {
            run.actions
                .push(action(step, "shell", json!({"command": "true"}), "ok"));
        }
        details.replace_run(&run);
        details
            .space
            .plane
            .state
            .write()
            .unwrap()
            .runs
            .remove(&run.id);
        let mut drafts = vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "chat": run.chat,
                    "bot": run.bot,
                    "command": run.command,
                    "message": run.message,
                    "settles_command": false,
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "chat": run.chat,
                    "bot": run.bot,
                    "command": run.command,
                    "message": run.message,
                }),
            )
            .acting(details.owner.id),
        ];
        for action in &run.actions {
            drafts.push(
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": action.step,
                        "action": action.id,
                        "tool": action.tool,
                        "arguments": action.arguments,
                    }),
                )
                .acting(details.owner.id),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": action.step,
                        "action": action.id,
                        "tool": action.tool,
                        "status": "succeeded",
                        "output": action.output,
                    }),
                )
                .acting(details.owner.id),
            );
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "failed",
                    "reply": null,
                    "usage": null,
                    "error": "boom",
                }),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "failed-run", drafts, json!({}))
            .await;
        let mut request = details.trace(run.id);
        request.direction = Some(TraceDirection::Backward);
        request.limit = Some(20);
        let page = details
            .call(&details.owner, CommandCall::RunTrace(request))
            .await
            .unwrap();
        assert_eq!(page["steps"][0]["step"], json!(26));
        assert_eq!(page["steps"][19]["step"], json!(45));
        assert_eq!(page["has_earlier"], json!(true));
        assert_eq!(page["has_later"], json!(false));
        assert_eq!(page["run"]["finished_at"].is_string(), json!(true));
    }

    #[tokio::test]
    async fn summaries_are_deterministic_single_lines() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        run.actions.push(exited(
            action(
                1,
                "shell",
                json!({"command": "  printf first\nsecond"}),
                "failed",
            ),
            7,
        ));
        run.actions.push(action(
            1,
            "write_file",
            json!({"path": "notes.txt", "content": "hé"}),
            "",
        ));
        let server = Id::new();
        let mut remote = action(1, "search", json!({"query": "needle"}), "ok");
        remote.server = Some(server);
        run.actions.push(remote);
        details
            .space
            .plane
            .state
            .write()
            .unwrap()
            .mcps
            .push(McpServerView {
                server,
                name: "Docs".to_owned(),
                url: Some("https://example.com/mcp".to_owned()),
                command: None,
                args: Vec::new(),
                env: Default::default(),
                cwd: None,
                data_cwd: false,
                scope: neha::record::McpScope::Space,
                user: None,
                by: details.owner.id,
                plugin: None,
                headers: Default::default(),
                oauth_client: None,
                user_oauth_clients: Default::default(),
                auth_required: false,
                seq: Seq::ZERO,
            });
        details.replace_run(&run);
        let trace = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        let actions = trace["steps"][0]["actions"].as_array().unwrap();
        let summaries = actions
            .iter()
            .map(|action| action["summary"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let result_hints = actions
            .iter()
            .map(|action| {
                action
                    .get("result_hint")
                    .and_then(serde_json::Value::as_str)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summaries,
            vec!["printf first", "notes.txt", "Docs / search · needle"]
        );
        assert_eq!(result_hints, vec![Some("exit 7"), None, None]);
        assert!(
            summaries
                .iter()
                .all(|summary| !summary.contains(['\n', '\r']))
        );
    }

    #[tokio::test]
    async fn process_followups_read_the_same_in_run_summary_trace_and_show() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        details.record_run(&run, true).await;

        let pair = |action: Id,
                    tool: &str,
                    start: serde_json::Value,
                    finish: serde_json::Value|
         -> Vec<EventDraft> {
            let mut started = start;
            started["run"] = json!(run.id);
            started["step"] = json!(1);
            started["action"] = json!(action);
            started["tool"] = json!(tool);
            let mut finished = finish;
            finished["run"] = json!(run.id);
            finished["step"] = json!(1);
            finished["action"] = json!(action);
            finished["tool"] = json!(tool);
            vec![
                EventDraft::new(EventKind::ActionStarted, Author::Bot(details.bot), started)
                    .acting(details.owner.id),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    finished,
                )
                .acting(details.owner.id),
            ]
        };
        let mut drafts = Vec::new();
        drafts.extend(pair(
            Id::new(),
            "process_start",
            json!({"arguments": {"command": "sleep 1", "label": "运行测试"}}),
            json!({
                "status": "succeeded",
                "output": json!({"session": "sess-1"}).to_string(),
            }),
        ));
        for tool in ["process_read", "process_write", "process_stop"] {
            drafts.extend(pair(
                Id::new(),
                tool,
                json!({"arguments": {"session_id": "sess-1"}}),
                json!({"status": "succeeded", "output": "ok"}),
            ));
        }
        drafts.extend(pair(
            Id::new(),
            "process_read",
            json!({"arguments": {"session_id": "sess-other"}}),
            json!({"status": "succeeded", "output": "ok"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "process_list",
            json!({"arguments": {}}),
            json!({
                "status": "succeeded",
                "output": json!({"sessions": [
                    {"session": "sess-1"},
                    {"session": "sess-2"},
                ]})
                .to_string(),
            }),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(details.owner.id),
        );
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "process-followups", drafts, json!({}))
            .await;

        let tools = [
            "process_start",
            "process_read",
            "process_write",
            "process_stop",
            "process_read",
            "process_list",
        ];
        let expected = [
            Some("运行测试"),
            Some("运行测试"),
            Some("运行测试"),
            Some("运行测试"),
            None,
            None,
        ];
        let action_text = |action: &serde_json::Value, key: &str| {
            action
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let assert_actions =
            |actions: &[serde_json::Value], expected: &[Option<&str>], context: &str| {
                assert_eq!(actions.len(), expected.len(), "{context}");
                for (index, action) in actions.iter().enumerate() {
                    assert_eq!(
                        action["tool"],
                        json!(tools[index]),
                        "{context} action {index}"
                    );
                    assert_eq!(
                        action_text(action, "summary"),
                        expected[index].map(str::to_owned),
                        "{context} action {index} summary"
                    );
                    if index == 5 {
                        assert_eq!(
                            action_text(action, "result_hint"),
                            Some("2 sessions".to_owned()),
                            "{context} process_list result_hint"
                        );
                    }
                }
                let summaries = actions
                    .iter()
                    .map(|action| action_text(action, "summary").unwrap_or_default())
                    .collect::<Vec<_>>();
                for session in ["sess-1", "sess-2", "sess-other"] {
                    assert!(
                        summaries.iter().all(|summary| !summary.contains(session)),
                        "{session} leaked into {context} summaries: {summaries:?}"
                    );
                }
            };

        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let summary_actions = read["messages"][0]["run_summary"]["actions"]
            .as_array()
            .unwrap();
        assert_actions(summary_actions, &expected, "projected summary");

        let trace = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        assert_eq!(trace["step_count"], json!(1));
        let trace_actions = trace["steps"][0]["actions"].as_array().unwrap();
        let mut trace_expected = expected;
        trace_expected[4] = Some("process_read");
        trace_expected[5] = Some("process_list");
        assert_actions(trace_actions, &trace_expected, "trace");

        let shown = details
            .call(&details.owner, CommandCall::RunShow { run: run.id })
            .await
            .unwrap();
        let shown_actions = shown["actions"].as_array().unwrap();
        assert_actions(shown_actions, &expected, "run_show");
    }

    #[tokio::test]
    async fn non_json_process_start_output_reads_without_a_session_or_error() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        details.record_run(&run, true).await;

        let start_action = Id::new();
        let read_action = Id::new();
        let pair = |action: Id, tool: &str, start: Value, finish: Value| -> Vec<EventDraft> {
            let mut started = start;
            started["run"] = json!(run.id);
            started["step"] = json!(1);
            started["action"] = json!(action);
            started["tool"] = json!(tool);
            let mut finished = finish;
            finished["run"] = json!(run.id);
            finished["step"] = json!(1);
            finished["action"] = json!(action);
            finished["tool"] = json!(tool);
            vec![
                EventDraft::new(EventKind::ActionStarted, Author::Bot(details.bot), started)
                    .acting(details.owner.id),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    finished,
                )
                .acting(details.owner.id),
            ]
        };
        let mut drafts = Vec::new();
        drafts.extend(pair(
            start_action,
            "process_start",
            json!({"arguments": {"command": "sleep 1", "label": "run tests"}}),
            json!({
                "status": "succeeded",
                "output": "the action ran, but its output was withheld",
            }),
        ));
        drafts.extend(pair(
            read_action,
            "process_read",
            json!({"arguments": {"session_id": "sess-secret"}}),
            json!({"status": "succeeded", "output": "ok"}),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(details.owner.id),
        );
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "process-withheld", drafts, json!({}))
            .await;

        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let actions = read["messages"][0]["run_summary"]["actions"]
            .as_array()
            .unwrap();
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0]["tool"], json!("process_start"));
        assert_eq!(actions[0]["summary"], json!("run tests"));
        assert_eq!(actions[1]["tool"], json!("process_read"));
        assert_eq!(
            actions[1]["summary"],
            Value::Null,
            "a withheld start output yields no label, never the raw session id"
        );
        assert!(!actions[0]["summary"].to_string().contains("sess-secret"));
        assert!(!actions[1]["summary"].to_string().contains("sess-secret"));
    }

    #[tokio::test]
    async fn internal_tools_are_hidden_unless_the_raw_trace_asks_for_them() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        run.actions.push(action(
            1,
            "remember",
            json!({"kind": "note", "text": "x"}),
            "",
        ));
        run.actions
            .push(action(1, "task_create", json!({"title": "task"}), ""));
        run.actions
            .push(action(1, "handoff_to_bot", json!({"text": "note"}), ""));
        run.actions.push(action(1, "load_tools", json!({}), ""));
        run.actions
            .push(action(1, "shell", json!({"command": "true"}), "ok"));
        let mut skill = action(1, "run_skill_script", json!({}), "ok");
        skill.skill = Some(Id::new());
        skill.script = Some("check.py".to_owned());
        run.actions.push(skill);
        let mut remote = action(1, "search", json!({}), "ok");
        remote.server = Some(Id::new());
        run.actions.push(remote);
        details.replace_run(&run);

        let external = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        let tools = external["steps"][0]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|action| action["tool"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            tools,
            vec![
                "task_create",
                "handoff_to_bot",
                "shell",
                "run_skill_script",
                "search"
            ]
        );
        assert_eq!(external["run"]["action_count"], json!(5));

        let mut raw = details.trace(run.id);
        raw.include_internal = true;
        let raw = details
            .call(&details.owner, CommandCall::RunTrace(raw))
            .await
            .unwrap();
        assert_eq!(raw["steps"][0]["actions"].as_array().unwrap().len(), 7);
    }

    #[tokio::test]
    async fn a_backward_tail_page_covers_an_oversized_last_step() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        for step in 1..=2 {
            for _ in 0..250 {
                run.actions
                    .push(action(step, "shell", json!({"command": "true"}), "ok"));
            }
            run.steps.push(StepView {
                index: step,
                usage: None,
                tool_calls: 250,
                skipped: Vec::new(),

                web_activities: Vec::new(),
            });
        }
        details.replace_run(&run);

        let mut tail = details.trace(run.id);
        tail.direction = Some(TraceDirection::Backward);
        let page = details
            .call(&details.owner, CommandCall::RunTrace(tail))
            .await
            .unwrap();
        let steps = page["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 1, "the tail starts at the last Step: {page}");
        assert_eq!(steps[0]["step"], json!(2));
        let actions = steps[0]["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 200);
        assert_eq!(steps[0]["omitted_actions"], json!(50));
        assert_eq!(page["next_action_cursor"], json!(50));
        assert_eq!(page["has_earlier"], json!(true));
        assert_eq!(page["has_later"], json!(false));

        let mut earlier = details.trace(run.id);
        earlier.direction = Some(TraceDirection::Backward);
        earlier.step_cursor = Some(2);
        earlier.action_cursor = Some(50);
        let page = details
            .call(&details.owner, CommandCall::RunTrace(earlier))
            .await
            .unwrap();
        let steps = page["steps"].as_array().unwrap();
        assert_eq!(
            steps
                .iter()
                .map(|step| step["step"].clone())
                .collect::<Vec<_>>(),
            vec![json!(1), json!(2)]
        );
        assert_eq!(page["has_earlier"], json!(true));
        assert_eq!(
            page["has_later"],
            json!(true),
            "the newest 200 calls of Step 2 are still newer than this page: {page}"
        );
        assert_eq!(steps[1]["actions"].as_array().unwrap().len(), 50);
    }

    #[tokio::test]
    async fn a_control_character_payload_fits_the_frame_and_pages_to_the_end() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        for _ in 0..250 {
            let mut call = action(1, "shell", json!({"command": "\u{0}"}), "ok");
            call.status = neha::record::ActionStatus::Failed;
            call.error = Some("\u{0}".repeat(512));
            call.output = "\u{0}".repeat(2048);
            run.actions.push(call);
        }
        run.steps.push(StepView {
            index: 1,
            usage: None,
            tool_calls: 250,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        });
        details.replace_run(&run);

        let mut cursor = None;
        let mut action_cursor = None;
        let mut seen = 0;
        loop {
            let mut request = details.trace(run.id);
            request.step_cursor = cursor;
            request.action_cursor = action_cursor;
            let page = details
                .call(&details.owner, CommandCall::RunTrace(request))
                .await
                .expect("every continuation page fits one frame");
            assert!(
                serde_json::to_vec(&page).unwrap().len() < neha::surface::MAX_FRAME_BYTES,
                "a page with control characters stays inside one frame"
            );
            let steps = page["steps"].as_array().unwrap();
            seen += steps
                .iter()
                .flat_map(|step| step["actions"].as_array().unwrap())
                .count();
            match page["next_action_cursor"].as_u64() {
                Some(next) => {
                    cursor = Some(1);
                    action_cursor = Some(u32::try_from(next).unwrap());
                }
                None => break,
            }
        }
        assert_eq!(seen, 250, "every call is reachable across pages");
    }

    #[tokio::test]
    async fn a_group_spectator_gets_no_run_entry_for_another_users_reply() {
        let details = Details::open().await;
        let outsider = details.outsider();
        let group = Id::new();
        let message = Id::new();
        let mut run = details.run.clone();
        run.chat = group;
        run.actions
            .push(action(1, "shell", json!({"command": "true"}), "ok"));
        run.actions.push(action(
            1,
            "space_list_computers",
            json!({"summary": "ignored"}),
            r#"{"computers":[{"id":1},{"id":2}]}"#,
        ));
        details.replace_run(&run);
        {
            let mut state = details.space.plane.state.write().unwrap();
            state.groups.insert(
                group,
                GroupView {
                    description: None,
                    id: group,
                    owner: outsider.id,
                    name: "Team".to_owned(),
                    created: Timestamp::UNIX_EPOCH,
                    members: Vec::new(),
                    everyone: Some(neha::record::GroupRole::Read),
                    status: ChatStatus::Idle,
                    active_runs: Vec::new(),
                    deleted_bots: Vec::new(),
                    board_id: None,
                    archived: false,
                    background: None,
                    canvas: None,
                    canvas_present: None,
                    last_message_preview: None,

                    has_archived_tasks: None,
                },
            );
        }
        details
            .space
            .record(
                Id::new(),
                "group-reply",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({"message": message, "chat": group, "text": "done", "run": run.id}),
                    )
                    .acting(details.owner.id),
                ],
                json!({}),
            )
            .await;

        let owner_read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: group,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            owner_read["messages"][0]["run_summary"]["has_details"],
            json!(true)
        );
        let spectator_read = details
            .call(
                &outsider,
                CommandCall::ConversationRead {
                    conversation: group,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            spectator_read["messages"][0].get("run_summary"),
            None,
            "a group reader never reads another User's Run entry: {spectator_read}"
        );
        assert!(
            !spectator_read.to_string().contains("space_list_computers"),
            "a spectator learns no action or summary details: {spectator_read}"
        );
        for command in [
            CommandCall::RunShow { run: run.id },
            CommandCall::RunTrace(details.trace(run.id)),
        ] {
            assert_eq!(
                refused(details.call(&outsider, command).await).code(),
                ErrorCode::NotFound,
                "a group spectator never reads another User's Run details"
            );
        }
        let listed = details
            .call(
                &outsider,
                CommandCall::RunList(RunList {
                    chat: Some(group),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            listed["runs"],
            json!([]),
            "a spectator learns no Run identifiers for the Group"
        );
    }

    #[tokio::test]
    async fn run_list_sorts_pages_and_omits_subagents() {
        let details = Details::open().await;
        details
            .space
            .plane
            .state
            .write()
            .unwrap()
            .runs
            .remove(&details.run.id);
        for (index, micros) in [(1, 10_000_000), (2, 20_000_000), (3, 30_000_000)] {
            let mut run = run_view(None);
            run.id = Id::new();
            run.bot = details.bot;
            run.chat = details.chat;
            run.acting = details.owner.id;
            run.seq = Seq::from_i64(index).unwrap();
            run.started = Some(run.seq);
            run.started_at = Some(Timestamp::from_microseconds(micros).unwrap());
            run.usage = Some(neha::usage::Usage {
                uncached_input: 1,
                cache_read: 2,
                cache_write: 3,
                output: 4,
                reasoning: 5,

                web_search_requests: 0,
            });
            details
                .record_run_at(
                    &run,
                    true,
                    Some(Timestamp::from_microseconds(micros).unwrap()),
                )
                .await;
        }
        let mut child = details.run.clone();
        child.id = Id::new();
        child.subagent = Some(Id::new());
        child.subagent_parent = Some(details.run.id);
        child.started_at = Some(Timestamp::from_microseconds(40_000_000).unwrap());
        details.record_run(&child, true).await;

        let first = details
            .call(
                &details.owner,
                CommandCall::RunList(RunList {
                    limit: Some(2),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        let runs = first["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["started_at"], json!("1970-01-01T00:00:30Z"));
        assert_eq!(runs[0]["total_tokens"], json!(10));
        let cursor = neha::seq::Seq::from_i64(5).unwrap();
        assert_eq!(first["next_cursor"], json!(cursor));
        let second = details
            .call(
                &details.owner,
                CommandCall::RunList(RunList {
                    before_seq: serde_json::from_value(first["next_cursor"].clone()).unwrap(),
                    limit: Some(2),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(second["runs"].as_array().unwrap().len(), 1);
        assert_eq!(
            second["runs"][0]["started_at"],
            json!("1970-01-01T00:00:10Z")
        );
        assert!(second.get("next_cursor").is_none());
        for limit in [0, 51] {
            assert_eq!(
                refused(
                    details
                        .call(
                            &details.owner,
                            CommandCall::RunList(RunList {
                                limit: Some(limit),
                                ..RunList::default()
                            }),
                        )
                        .await
                )
                .code(),
                ErrorCode::InvalidArgument
            );
        }
    }

    #[tokio::test]
    async fn bot_replies_carry_only_the_details_their_run_has() {
        let details = Details::open().await;
        let reply = Id::new();
        details
            .space
            .record(
                Id::new(),
                "bot-reply",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({"message": reply, "chat": details.chat, "text": "hello",
                           "run": details.run.id}),
                    )
                    .acting(details.owner.id),
                ],
                json!({}),
            )
            .await;
        let read = details
            .call(
                &details.owner,
                CommandCall::ChatRead {
                    chat: details.chat,
                    from: None,
                    before_seq: None,
                    limit: None,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            read["messages"][0]["run_summary"]["has_details"],
            json!(false)
        );
        assert_eq!(
            read["messages"][0]["run_summary"]["has_reasoning"],
            json!(false)
        );

        let mut run = details.run.clone();
        run.actions
            .push(action(1, "shell", json!({"command": "true"}), "ok"));
        run.usage = Some(neha::usage::Usage {
            reasoning: 1,
            ..neha::usage::Usage::default()
        });
        details.replace_run(&run);
        details
            .space
            .record(
                Id::new(),
                "user-message",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(details.owner.id),
                    json!({"message": Id::new(), "chat": details.chat, "text": "next"}),
                )],
                json!({}),
            )
            .await;
        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(read["messages"][0]["run_summary"]["action_count"], json!(1));
        assert_eq!(
            read["messages"][0]["run_summary"]["has_reasoning"],
            json!(true)
        );
        assert_eq!(
            read["messages"][0]["run_summary"]["has_details"],
            json!(true)
        );
        assert!(
            read["messages"][1].get("run_summary").is_none(),
            "the User's own Message has no Run entry"
        );
    }

    #[tokio::test]
    async fn bot_reply_reasoning_metadata_marks_details_without_usage_tokens() {
        let details = Details::open().await;
        let reply = Id::new();
        details
            .space
            .record(
                Id::new(),
                "bot-reply",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({"message": reply, "chat": details.chat, "text": "hello",
                           "run": details.run.id}),
                    )
                    .acting(details.owner.id),
                ],
                json!({}),
            )
            .await;
        details
            .record_reasoning(1, Some("thought"), false, "model-a", None)
            .await;

        let read = details
            .call(
                &details.owner,
                CommandCall::ChatRead {
                    chat: details.chat,
                    from: None,
                    before_seq: None,
                    limit: None,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(read["messages"][0]["run_summary"]["action_count"], json!(0));
        assert_eq!(
            read["messages"][0]["run_summary"]["has_reasoning"],
            json!(true)
        );
        assert_eq!(
            read["messages"][0]["run_summary"]["has_details"],
            json!(true)
        );
    }

    #[tokio::test]
    async fn only_the_reply_carries_the_run_summary() {
        let details = Details::open().await;
        let reply = Id::new();
        let intermediate = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        let action_id = Id::new();
        details.record_run(&run, true).await;
        details
            .space
            .record(
                Id::new(),
                "run-result",
                vec![
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(details.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "action": action_id,
                            "tool": "write_file",
                            "arguments": {"path": "report.md", "content": "x"},
                        }),
                    )
                    .acting(details.owner.id),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(details.bot),
                        json!({
                            "run": run.id,
                            "step": 1,
                            "action": action_id,
                            "tool": "write_file",
                            "status": "succeeded",
                            "output": "ok",
                        }),
                    )
                    .acting(details.owner.id),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(details.bot),
                        json!({
                            "run": run.id,
                            "status": "succeeded",
                            "reply": reply,
                            "usage": neha::usage::Usage::default(),
                            "error": null,
                        }),
                    )
                    .acting(details.owner.id),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({"message": intermediate, "chat": details.chat, "text": "working",
                           "run": run.id}),
                    )
                    .acting(details.owner.id),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({"message": reply, "chat": details.chat, "text": "done",
                           "run": run.id}),
                    )
                    .acting(details.owner.id),
                ],
                json!({}),
            )
            .await;
        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert!(
            read["messages"][0].get("run_summary").is_none(),
            "an intermediate Message repeats no Run entry: {read}"
        );
        let summary = &read["messages"][1]["run_summary"];
        assert_eq!(summary["action_count"], json!(1));
        assert_eq!(summary["actions"][0]["tool"], json!("write_file"));
        assert_eq!(summary["actions"][0]["path"], json!("report.md"));
        assert_eq!(summary["actions"][0]["summary"], json!("report.md"));
    }

    #[tokio::test]
    async fn a_long_run_counts_every_call_and_samples_the_list() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        details.record_run(&run, true).await;
        let mut drafts = Vec::new();
        for _ in 0..30 {
            let action_id = Id::new();
            drafts.push(
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": 1,
                        "action": action_id,
                        "tool": "shell",
                        "arguments": {"command": "true"},
                    }),
                )
                .acting(details.owner.id),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": 1,
                        "action": action_id,
                        "tool": "shell",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(details.owner.id),
            );
        }
        // Creation results belong to the reply even when they fall outside the
        // trace sample. Neither a namesake MCP tool nor malformed output can
        // manufacture a second link. The later instruction write is separate.
        let created = Id::new();
        details.space.plane.state.write().unwrap().bots.insert(
            created,
            BotView {
                description: None,
                id: created,
                owner: details.owner.id,
                owner_memory_count: None,
                uses_personal_model: None,
                ..bot_view()
            },
        );
        let output = json!({"bot": {"id": created}}).to_string();
        for (tool, server, arguments, status, result) in [
            (
                "space_create_bot",
                Some(Id::new()),
                json!({}),
                "succeeded",
                output.as_str(),
            ),
            ("space_create_bot", None, json!({}), "succeeded", "not json"),
            (
                "space_create_bot",
                None,
                json!({}),
                "succeeded",
                output.as_str(),
            ),
            (
                "space_update_bot",
                None,
                json!({"bot": created, "instructions": "Cite sources"}),
                "failed",
                "",
            ),
        ] {
            let action_id = Id::new();
            for (kind, data) in [
                (
                    EventKind::ActionStarted,
                    json!({"run": run.id, "step": 2, "action": action_id, "tool": tool, "server": server, "arguments": arguments}),
                ),
                (
                    EventKind::ActionFinished,
                    json!({"run": run.id, "step": 2, "action": action_id, "tool": tool, "server": server, "status": status, "output": result}),
                ),
            ] {
                drafts.push(
                    EventDraft::new(kind, Author::Bot(details.bot), data).acting(details.owner.id),
                );
            }
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(details.owner.id),
        );
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "long-run-result", drafts, json!({}))
            .await;
        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let summary = &read["messages"][0]["run_summary"];
        assert_eq!(summary["action_count"], json!(34));
        assert_eq!(
            summary["created_bots"],
            json!([{"bot": created, "instructions_failed": true}])
        );
        assert_eq!(
            summary["actions"].as_array().unwrap().len(),
            24,
            "the sample is bounded: {read}"
        );
        assert_eq!(summary["action_counts"][0]["tool"], json!("shell"));
        assert_eq!(summary["action_counts"][0]["count"], json!(30));
    }

    #[tokio::test]
    async fn run_summary_carries_action_status_summary_error_failed_count_and_duration() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        details.record_run(&run, true).await;
        let ok_shell = Id::new();
        let bad_shell = Id::new();
        let timeout_shell = Id::new();
        let skill_action = Id::new();
        let read_action = Id::new();
        let mcp_shell = Id::new();
        let skill_id = Id::new();
        let mcp_server = Id::new();

        let drafts = vec![
            // 1. Succeeded multiline shell command -> first non-empty line, no exit code
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 1,
                    "action": ok_shell,
                    "tool": "shell",
                    "arguments": {"command": "\n  curl -s https://example.com\necho done"},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 1,
                    "action": ok_shell,
                    "tool": "shell",
                    "status": "succeeded",
                    "output": "ok",
                    "shell": {
                        "exit_code": 0,
                        "stdout_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                        "stdout": "ok\n",
                        "stdout_truncated": false,
                        "stdout_complete": true,
                    },
                }),
            )
            .acting(details.owner.id),
            // 2. Failed shell command with non-zero exit code + multiline error
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 1,
                    "action": bad_shell,
                    "tool": "shell",
                    "arguments": {"command": "python3 fetch.py --city cangzhou"},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 1,
                    "action": bad_shell,
                    "tool": "shell",
                    "status": "failed",
                    "output": "",
                    "error": "the Computer could not be started\nsecond line",
                    "shell": {
                        "exit_code": 1,
                        "stdout_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                        "stdout": "",
                        "stdout_truncated": false,
                        "stdout_complete": true,
                    },
                }),
            )
            .acting(details.owner.id),
            // 3. Timed-out shell command
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": timeout_shell,
                    "tool": "shell",
                    "arguments": {"command": "sleep 999"},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": timeout_shell,
                    "tool": "shell",
                    "status": "timed_out",
                    "output": "",
                    "error": "command timed out",
                }),
            )
            .acting(details.owner.id),
            // 4. Skill script action
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": skill_action,
                    "tool": "run_skill_script",
                    "skill": skill_id,
                    "script": "scripts/check.sh",
                    "arguments": {},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": skill_action,
                    "tool": "run_skill_script",
                    "status": "succeeded",
                    "output": "ok",
                }),
            )
            .acting(details.owner.id),
            // 5. File read keeps path without redundant summary
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": read_action,
                    "tool": "read_file",
                    "arguments": {"path": "notes/plan.md"},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": read_action,
                    "tool": "read_file",
                    "status": "succeeded",
                    "output": "plan",
                }),
            )
            .acting(details.owner.id),
            // 6. MCP tool named "shell" with structured command never leaks raw JSON into summary
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": mcp_shell,
                    "tool": "shell",
                    "server": mcp_server,
                    "arguments": {"command": {"secret": "raw"}},
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "step": 2,
                    "action": mcp_shell,
                    "tool": "shell",
                    "server": mcp_server,
                    "status": "succeeded",
                    "output": "ok",
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(details.owner.id),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        ];
        details
            .space
            .record(Id::new(), "enriched-run-summary", drafts, json!({}))
            .await;

        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let summary = &read["messages"][0]["run_summary"];
        assert_eq!(summary["action_count"], json!(6));
        assert_eq!(summary["failed_count"], json!(2));
        assert!(
            summary["duration_ms"].as_u64().is_some(),
            "finished Run with started_at and finished_at reports duration_ms: {summary}"
        );
        let actions = summary["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 6);
        assert_eq!(actions[0]["status"], json!("succeeded"));
        assert_eq!(actions[0]["summary"], json!("curl -s https://example.com"));
        assert!(actions[0].get("result_hint").is_none());
        assert!(actions[0].get("error").is_none());

        assert_eq!(actions[1]["status"], json!("failed"));
        assert_eq!(
            actions[1]["summary"],
            json!("python3 fetch.py --city cangzhou")
        );
        assert_eq!(actions[1]["result_hint"], json!("exit 1"));
        assert_eq!(
            actions[1]["error"],
            json!("the Computer could not be started second line")
        );

        assert_eq!(actions[2]["status"], json!("timed_out"));
        assert_eq!(actions[2]["summary"], json!("sleep 999"));
        assert!(actions[2].get("result_hint").is_none());
        assert_eq!(actions[2]["error"], json!("command timed out"));

        assert_eq!(actions[3]["status"], json!("succeeded"));
        assert_eq!(actions[3]["summary"], json!("scripts/check.sh"));
        assert!(actions[3].get("result_hint").is_none());

        assert_eq!(actions[4]["status"], json!("succeeded"));
        assert_eq!(actions[4]["path"], json!("notes/plan.md"));
        assert_eq!(actions[4]["summary"], json!("notes/plan.md"));
        assert!(actions[4].get("result_hint").is_none());

        assert_eq!(actions[5]["status"], json!("succeeded"));
        assert_eq!(actions[5]["server"], json!(mcp_server));
        assert_eq!(
            actions[5]["summary"],
            json!(format!("{mcp_server} / shell"))
        );
        let mcp_summary = actions[5]["summary"].as_str().unwrap();
        assert!(
            !mcp_summary.contains("secret") && !mcp_summary.contains("raw"),
            "MCP tool named shell must not extract raw command JSON: {mcp_summary}"
        );
        assert!(actions[5].get("result_hint").is_none());
    }

    #[tokio::test]
    async fn projected_run_summary_trace_and_show_share_intent_mcp_value_and_visible_actions() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        run.usage = Some(neha::usage::Usage {
            uncached_input: 10,
            cache_read: 20,
            cache_write: 30,
            output: 40,
            reasoning: 50,

            web_search_requests: 0,
        });
        details.record_run(&run, true).await;

        let mcp_server = Id::new();
        let skill_id = Id::new();
        details
            .space
            .plane
            .state
            .write()
            .unwrap()
            .mcps
            .push(McpServerView {
                server: mcp_server,
                name: "Docs".to_owned(),
                url: Some("https://example.com/mcp".to_owned()),
                command: None,
                args: Vec::new(),
                env: Default::default(),
                cwd: None,
                data_cwd: false,
                scope: neha::record::McpScope::Space,
                user: None,
                by: details.owner.id,
                plugin: None,
                headers: Default::default(),
                oauth_client: None,
                user_oauth_clients: Default::default(),
                auth_required: false,
                seq: Seq::ZERO,
            });

        let pair = |action: Id,
                    tool: &str,
                    start: serde_json::Value,
                    finish: serde_json::Value|
         -> Vec<EventDraft> {
            let mut started = start;
            started["run"] = json!(run.id);
            started["step"] = json!(1);
            started["action"] = json!(action);
            started["tool"] = json!(tool);
            let mut finished = finish;
            finished["run"] = json!(run.id);
            finished["step"] = json!(1);
            finished["action"] = json!(action);
            finished["tool"] = json!(tool);
            vec![
                EventDraft::new(EventKind::ActionStarted, Author::Bot(details.bot), started)
                    .acting(details.owner.id),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    finished,
                )
                .acting(details.owner.id),
            ]
        };
        let shell_shell = |code: i32| {
            json!({
                "exit_code": code,
                "stdout_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "stdout": "",
                "stdout_truncated": false,
                "stdout_complete": true,
            })
        };
        let large_listing = (0..1500)
            .map(|index| format!("file-{index}.txt"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(large_listing.len() > 4096);

        let mut drafts = Vec::new();
        drafts.extend(pair(
            Id::new(),
            "shell",
            json!({"arguments": {"command": "ls -la", "summary": "检查目录"}}),
            json!({"status": "succeeded", "output": "total 0\n", "shell": shell_shell(0)}),
        ));
        drafts.extend(pair(
            Id::new(),
            "shell",
            json!({"arguments": {"command": "false", "summary": "运行检查"}}),
            json!({
                "status": "failed",
                "output": "",
                "error": "boom",
                "shell": shell_shell(2),
            }),
        ));
        drafts.extend(pair(
            Id::new(),
            "process_start",
            json!({"arguments": {
                "command": format!("echo {}", "x".repeat(3000)),
                "label": "启动本地服务",
            }}),
            json!({"status": "succeeded", "output": "started"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "space_list_computers",
            json!({"arguments": {"summary": "ignored"}}),
            json!({
                "status": "succeeded",
                "output": json!({"computers": [{"id": 1}, {"id": 2}]}).to_string(),
            }),
        ));
        drafts.extend(pair(
            Id::new(),
            "list_files",
            json!({"arguments": {"path": "docs"}}),
            json!({"status": "succeeded", "output": large_listing.clone()}),
        ));
        drafts.extend(pair(
            Id::new(),
            "read_file",
            json!({"arguments": {"path": "docs/a.md"}}),
            json!({"status": "succeeded", "output": "content"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "transfer_file",
            json!({"arguments": {"from_path": "/tmp/src.bin", "to_path": "/home/dst.bin"}}),
            json!({"status": "succeeded", "output": "copied"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "run_skill_script",
            json!({
                "skill": skill_id,
                "script": "check.sh",
                "arguments": {"skill": "deploy", "script": "check.sh"},
            }),
            json!({"status": "succeeded", "output": "ok"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "search",
            json!({
                "server": mcp_server,
                "arguments": {
                    "url": "https://example.com",
                    "query": "needle",
                    "blob": "x".repeat(3000),
                },
            }),
            json!({"status": "succeeded", "output": "results"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "typed",
            json!({
                "server": mcp_server,
                "arguments": {"limit": 5, "ok": true},
            }),
            json!({"status": "succeeded", "output": "ok"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "lookup",
            json!({
                "server": mcp_server,
                "arguments": {
                    "api_key": "sk-projected-secret",
                    "token": "tok-projected-secret",
                    "note": "hello world",
                    "padding": format!("hello\u{0}world{}", "x".repeat(3000)),
                },
            }),
            json!({"status": "succeeded", "output": "ok"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "space_list_bots",
            json!({"arguments": {}}),
            json!({
                "status": "succeeded",
                "output": json!({"bots": [{"id": 1}, {"id": 2}]}).to_string(),
            }),
        ));
        drafts.extend(pair(
            Id::new(),
            "list_computers",
            json!({"arguments": {}}),
            json!({
                "status": "succeeded",
                "output": json!({"computers": [{"id": 1}]}).to_string(),
            }),
        ));
        drafts.extend(pair(
            Id::new(),
            "screen_act",
            json!({"arguments": {"actions": [
                {"kind": "left_click", "x": 12, "y": 34},
                {"kind": "type", "text": "hello world ".repeat(300)},
                {"kind": "key", "keys": "Return"},
                {"kind": "wait", "ms": 500},
            ]}}),
            json!({"status": "succeeded", "output": "done"}),
        ));
        drafts.extend(pair(
            Id::new(),
            "app_type_secret",
            json!({
                "arguments": {
                    "target": "e1",
                    "entry": "vault-entry",
                    "field": "password",
                },
            }),
            json!({"status": "succeeded", "output": "typed"}),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage {
                        uncached_input: 10,
                        cache_read: 20,
                        cache_write: 30,
                        output: 40,
                        reasoning: 50,

                        web_search_requests: 0,},
                    "error": null,
                }),
            )
            .acting(details.owner.id),
        );
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "projected-summary-intent", drafts, json!({}))
            .await;

        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let summary = &read["messages"][0]["run_summary"];
        assert_eq!(summary["action_count"], json!(15));
        assert_eq!(summary["failed_count"], json!(1));
        let actions = summary["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 15);
        let tools = actions
            .iter()
            .map(|action| action["tool"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            tools,
            [
                "shell",
                "shell",
                "process_start",
                "space_list_computers",
                "list_files",
                "read_file",
                "transfer_file",
                "run_skill_script",
                "search",
                "typed",
                "lookup",
                "space_list_bots",
                "list_computers",
                "screen_act",
                "app_type_secret",
            ]
        );
        let projected_summaries: [Option<&str>; 15] = [
            Some("检查目录"),
            Some("运行检查"),
            Some("启动本地服务"),
            None,
            Some("docs"),
            Some("docs/a.md"),
            Some("src.bin → dst.bin"),
            Some("deploy / check.sh"),
            Some("Docs / search · needle"),
            Some("Docs / typed · 5"),
            Some("Docs / lookup · hello world"),
            None,
            None,
            Some("click → type → key → …"),
            None,
        ];
        let hints: [Option<&str>; 15] = [
            None,
            Some("exit 2"),
            None,
            Some("2 computers"),
            Some("1500 entries"),
            None,
            None,
            None,
            None,
            None,
            None,
            Some("2 bots"),
            Some("1 computer"),
            None,
            None,
        ];
        let action_text = |action: &serde_json::Value, key: &str| {
            action
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let assert_actions =
            |actions: &[serde_json::Value], summaries: &[Option<&str>], context: &str| {
                assert_eq!(actions.len(), summaries.len(), "{context}");
                for (index, action) in actions.iter().enumerate() {
                    assert_eq!(
                        action_text(action, "summary"),
                        summaries[index].map(str::to_owned),
                        "{context} action {index} summary: {action}"
                    );
                    assert_eq!(
                        action_text(action, "result_hint"),
                        hints[index].map(str::to_owned),
                        "{context} action {index} result hint: {action}"
                    );
                }
            };
        assert_actions(actions, &projected_summaries, "projected summary");
        assert_eq!(actions[1]["error"], json!("boom"));
        assert_eq!(
            actions[2]["summary"],
            json!("启动本地服务"),
            "a large process command does not hide its label in the projection"
        );
        assert_eq!(actions[4]["path"], json!("docs"));
        let serialized_actions = json!(actions).to_string();
        for secret in [
            "vault-entry",
            "password",
            "sk-projected-secret",
            "tok-projected-secret",
        ] {
            assert!(
                !serialized_actions.contains(secret),
                "{secret} leaked into the projected summary: {serialized_actions}"
            );
        }
        let screen_summary = actions[13]["summary"].as_str().unwrap();
        for leaked in ["12", "34", "hello", "world", "Return", "500"] {
            assert!(
                !screen_summary.contains(leaked),
                "{leaked} leaked into the screen_act summary: {screen_summary}"
            );
        }

        let trace = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        assert_eq!(trace["run"]["action_count"], json!(15));
        assert_eq!(
            trace["usage"],
            json!({
                "uncached_input": 10,
                "cache_read": 20,
                "cache_write": 30,
                "output": 40,
                "reasoning": 50,
                "web_search_requests": 0,
            }),
            "the trace carries the Run's usage breakdown for the header's token detail"
        );
        let trace_actions = trace["steps"][0]["actions"].as_array().unwrap();
        let trace_tools = trace_actions
            .iter()
            .map(|action| action["tool"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            trace_tools, tools,
            "a space action stays visible in both the projected summary and the trace"
        );
        let trace_summaries: [Option<&str>; 15] = [
            Some("检查目录"),
            Some("运行检查"),
            Some("启动本地服务"),
            Some("space_list_computers"),
            Some("docs"),
            Some("docs/a.md"),
            Some("src.bin → dst.bin"),
            Some("deploy / check.sh"),
            Some("Docs / search · needle"),
            Some("Docs / typed · 5"),
            Some("Docs / lookup · hello world"),
            Some("space_list_bots"),
            Some("list_computers"),
            Some("click → type → key → …"),
            Some("app_type_secret"),
        ];
        assert_actions(trace_actions, &trace_summaries, "trace");
        let secret_summary = trace_actions[14]["summary"].as_str().unwrap();
        assert!(!secret_summary.contains("vault-entry"));
        assert!(!secret_summary.contains("password"));
        assert!(
            !trace_actions[10]["summary"]
                .as_str()
                .unwrap()
                .contains("sk-projected-secret")
        );

        let shown = details
            .call(&details.owner, CommandCall::RunShow { run: run.id })
            .await
            .unwrap();
        let shown_actions = shown["actions"].as_array().unwrap();
        assert_actions(shown_actions, &projected_summaries, "run_show");
    }

    #[tokio::test]
    async fn failed_count_counts_failures_beyond_the_sample_cap() {
        let details = Details::open().await;
        let reply = Id::new();
        let mut run = details.run.clone();
        run.reply = Some(reply);
        details.record_run(&run, true).await;
        let mut drafts = Vec::new();
        for index in 0..28 {
            let action_id = Id::new();
            let failed = index >= 25;
            drafts.push(
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": 1,
                        "action": action_id,
                        "tool": "shell",
                        "arguments": {"command": format!("cmd {index}")},
                    }),
                )
                .acting(details.owner.id),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(details.bot),
                    json!({
                        "run": run.id,
                        "step": 1,
                        "action": action_id,
                        "tool": "shell",
                        "status": if failed { "failed" } else { "succeeded" },
                        "output": "",
                        "error": failed.then_some("boom"),
                    }),
                )
                .acting(details.owner.id),
            );
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(details.bot),
                json!({
                    "run": run.id,
                    "status": "succeeded",
                    "reply": reply,
                    "usage": neha::usage::Usage::default(),
                    "error": null,
                }),
            )
            .acting(details.owner.id),
        );
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(details.bot),
                json!({"message": reply, "chat": details.chat, "text": "done", "run": run.id}),
            )
            .acting(details.owner.id),
        );
        details
            .space
            .record(Id::new(), "failed-beyond-cap", drafts, json!({}))
            .await;

        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        let summary = &read["messages"][0]["run_summary"];
        assert_eq!(summary["action_count"], json!(28));
        assert_eq!(summary["actions"].as_array().unwrap().len(), 24);
        assert_eq!(summary["failed_count"], json!(3));
    }

    #[tokio::test]
    async fn a_trace_omits_a_closing_step_with_nothing_to_read() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        run.actions
            .push(action(1, "shell", json!({"command": "true"}), "ok"));
        run.steps.push(StepView {
            index: 1,
            usage: None,
            tool_calls: 1,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        });
        // A closing Step that only wrote the reply's text records no call.
        run.steps.push(StepView {
            index: 2,
            usage: None,
            tool_calls: 0,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        });
        details.replace_run(&run);
        let trace = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!(
            steps.len(),
            1,
            "the empty closing Step draws no row: {trace}"
        );
        assert_eq!(steps[0]["step"], json!(1));
    }

    #[tokio::test]
    async fn a_backward_trace_skips_trailing_internal_steps_and_shows_web_fetch() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        run.actions.push(action(
            1,
            "web_fetch",
            json!({"url": "https://news.ycombinator.com/"}),
            "Hacker News",
        ));
        run.steps.push(StepView {
            index: 1,
            usage: None,
            tool_calls: 1,
            skipped: Vec::new(),
            web_activities: Vec::new(),
        });
        // Add 25 trailing internal-only steps (more than PAGE_SIZE = 20) with
        // no visible actions, no web_activities, and no reasoning tokens.
        for step in 2..=26 {
            run.steps.push(StepView {
                index: step,
                usage: None,
                tool_calls: 1,
                skipped: Vec::new(),
                web_activities: Vec::new(),
            });
        }
        details.replace_run(&run);
        let mut req = details.trace(run.id);
        req.direction = Some(neha::surface::TraceDirection::Backward);
        req.limit = Some(20);
        let trace = details
            .call(&details.owner, CommandCall::RunTrace(req))
            .await
            .unwrap();
        assert_eq!(trace["run"]["action_count"], json!(1));
        assert_eq!(trace["step_count"], json!(26));
        assert_eq!(trace["has_earlier"], json!(false));
        assert_eq!(trace["has_later"], json!(false));
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!(
            steps.len(),
            1,
            "backward page must not come back empty: {trace}"
        );
        assert_eq!(steps[0]["step"], json!(1));
        assert_eq!(steps[0]["actions"][0]["tool"], json!("web_fetch"));
        assert_eq!(
            steps[0]["actions"][0]["summary"],
            json!("https://news.ycombinator.com/")
        );
    }

    #[tokio::test]
    async fn a_message_keeps_the_attribution_after_the_automation_is_gone() {
        let details = Details::open().await;
        // No Automation projection holds this id, as after a deletion: the
        // Message's own event copy is the only source of its attribution.
        let automation = Id::new();
        let message = Id::new();
        details
            .space
            .record(
                Id::new(),
                "automation-reply",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(details.bot),
                        json!({
                            "message": message,
                            "chat": details.chat,
                            "text": "Time to stretch",
                            "run": details.run.id,
                            "automation": {"id": automation, "name": "Stretch break"},
                        }),
                    )
                    .acting(details.owner.id)
                    .at_version(4),
                ],
                json!({}),
            )
            .await;
        let read = details
            .call(
                &details.owner,
                CommandCall::ConversationRead {
                    conversation: details.chat,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(read["messages"][0]["automation"]["id"], json!(automation));
        assert_eq!(
            read["messages"][0]["automation"]["name"],
            json!("Stretch break")
        );
    }

    #[tokio::test]
    async fn run_list_pages_started_and_queued_runs_by_one_cursor() {
        let details = Details::open().await;
        details
            .space
            .plane
            .state
            .write()
            .unwrap()
            .runs
            .remove(&details.run.id);
        let mut queued = run_view(None);
        queued.bot = details.bot;
        queued.chat = details.chat;
        queued.acting = details.owner.id;
        queued.seq = Seq::from_i64(40).unwrap();
        queued.started = None;
        queued.started_at = None;
        queued.status = RunStatus::Queued;
        let mut newest = queued.clone();
        newest.id = Id::new();
        newest.seq = Seq::from_i64(30).unwrap();
        newest.started = Some(newest.seq);
        newest.started_at = Some(Timestamp::from_microseconds(30_000_000).unwrap());
        newest.status = RunStatus::Running;
        let mut older = newest.clone();
        older.id = Id::new();
        older.seq = Seq::from_i64(20).unwrap();
        older.started = Some(older.seq);
        older.started_at = Some(Timestamp::from_microseconds(20_000_000).unwrap());
        details
            .record_run_at(
                &older,
                true,
                Some(Timestamp::from_microseconds(20_000_000).unwrap()),
            )
            .await;
        details
            .record_run_at(
                &newest,
                true,
                Some(Timestamp::from_microseconds(30_000_000).unwrap()),
            )
            .await;
        details.record_run(&queued, false).await;

        let first = details
            .call(
                &details.owner,
                CommandCall::RunList(RunList {
                    limit: Some(1),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(first["runs"][0]["run"], json!(queued.id));
        let cursor = first["next_cursor"].clone();
        let second = details
            .call(
                &details.owner,
                CommandCall::RunList(RunList {
                    before_seq: serde_json::from_value(cursor).unwrap(),
                    limit: Some(2),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            second["runs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|run| run["run"].clone())
                .collect::<Vec<_>>(),
            vec![json!(newest.id), json!(older.id)],
            "a page boundary never skips a Run: {second}"
        );
        assert!(second.get("next_cursor").is_none());
    }

    #[tokio::test]
    async fn a_step_with_more_calls_than_one_page_continues_with_action_cursor() {
        let details = Details::open().await;
        let mut run = details.run.clone();
        for _ in 0..250 {
            let mut call = action(1, "shell", json!({"command": "true"}), "ok");
            call.status = neha::record::ActionStatus::Failed;
            call.error = Some("e".repeat(4096));
            run.actions.push(call);
        }
        run.steps.push(StepView {
            index: 1,
            usage: None,
            tool_calls: 250,
            skipped: Vec::new(),

            web_activities: Vec::new(),
        });
        details.replace_run(&run);

        let first = details
            .call(&details.owner, CommandCall::RunTrace(details.trace(run.id)))
            .await
            .unwrap();
        assert!(serde_json::to_vec(&first).unwrap().len() < neha::surface::MAX_FRAME_BYTES);
        assert_eq!(first["steps"][0]["actions"].as_array().unwrap().len(), 200);
        assert_eq!(first["steps"][0]["omitted_actions"], json!(50));
        assert_eq!(first["next_action_cursor"], json!(200));
        assert_eq!(first["has_later"], json!(true));
        assert!(
            first["steps"][0]["actions"][0]["error"]
                .as_str()
                .unwrap()
                .len()
                <= 513,
            "a trace error stays bounded"
        );

        let mut next = details.trace(run.id);
        next.step_cursor = Some(1);
        next.action_cursor = Some(200);
        let second = details
            .call(&details.owner, CommandCall::RunTrace(next))
            .await
            .unwrap();
        assert_eq!(second["steps"][0]["actions"].as_array().unwrap().len(), 50);
        assert_eq!(second["steps"][0]["omitted_actions"], json!(200));
        assert!(second.get("next_action_cursor").is_none());
        assert_eq!(second["has_later"], json!(false));
    }

    #[tokio::test]
    async fn run_list_by_thread_returns_empty_for_a_readable_thread_with_no_runs() {
        let details = Details::open().await;
        let outsider = details.outsider();
        let group = Id::new();
        let root = Id::new();
        details
            .space
            .record(
                Id::new(),
                "group-thread",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(details.owner.id),
                        json!({"group": group, "owner": details.owner.id, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(details.owner.id),
                        json!({
                            "chat": group,
                            "message": root,
                            "text": "Human-only thread",
                            "mentions": [],
                        }),
                    ),
                ],
                json!({}),
            )
            .await;

        let empty = details
            .call(
                &details.owner,
                CommandCall::RunList(RunList {
                    thread: Some(root),
                    ..RunList::default()
                }),
            )
            .await
            .unwrap();
        assert_eq!(empty["runs"], json!([]));
        assert!(empty.get("next_cursor").is_none());

        assert_eq!(
            refused(
                details
                    .call(
                        &outsider,
                        CommandCall::RunList(RunList {
                            thread: Some(root),
                            ..RunList::default()
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            refused(
                details
                    .call(
                        &details.owner,
                        CommandCall::RunList(RunList {
                            thread: Some(Id::new()),
                            ..RunList::default()
                        }),
                    )
                    .await
            )
            .code(),
            ErrorCode::NotFound
        );
    }

    #[tokio::test]
    async fn run_trace_carries_a_subagent_runs_title() {
        let details = Details::open().await;
        let mut child = details.run.clone();
        child.id = Id::new();
        child.subagent = Some(Id::new());
        child.subagent_parent = Some(details.run.id);
        child.subagent_title = Some("Audit logs".to_owned());
        details.record_run(&child, true).await;

        let shown = details
            .call(
                &details.owner,
                CommandCall::RunTrace(details.trace(details.run.id)),
            )
            .await
            .unwrap();
        assert_eq!(shown["subagents"][0]["run"], json!(child.id));
        assert_eq!(shown["subagents"][0]["title"], json!("Audit logs"));
    }
}

#[tokio::test]
async fn fail_run_locked_transitions_bound_board_task_to_failed() {
    let (space, owner, bot, _chat, _parent) = vault_recorder_space().await;
    let group = Id::new();
    space
        .record(
            Id::new(),
            "board-task-fail-group",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Ops",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    for start_blocked in [false, true] {
        let root = Id::new();
        let task_id = Id::new();
        let run_id = Id::new();
        let run_command = Id::new();
        let mut setup = vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": root,
                    "chat": group,
                    "text": "task root",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task_id,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "ready",
                    "tags": [],
                    "needs": [],
                }),
            ),
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({
                    "task": task_id,
                    "state": "claimed",
                    "run": run_id,
                    "bot": bot,
                    "by": owner,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": group,
                    "bot": bot,
                    "command": run_command,
                    "message": root,
                    "settles_command": false,
                    "origin": "board_task",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": group,
                    "bot": bot,
                    "command": run_command,
                    "message": root,
                }),
            )
            .acting(owner),
        ];
        if start_blocked {
            setup.push(
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": task_id,
                        "state": "blocked",
                        "run": run_id,
                        "bot": bot,
                        "by": owner,
                    }),
                )
                .acting(owner),
            );
        }
        space
            .record(
                Id::new(),
                &format!("board-task-fail-setup-{start_blocked}"),
                setup,
                json!({}),
            )
            .await;
        let run_view = space.plane.state.read().unwrap().runs[&run_id].clone();

        let _gate = space.plane.runs.gate(bot).await;
        let events = neha_bot::run::fail_run_locked(
            space.plane.store.as_ref(),
            &space.plane.state,
            &run_view,
            "I could not continue my run.",
            "the Run's pump stopped",
        )
        .await
        .unwrap();

        let task_idx = events
            .iter()
            .position(|event| event.kind == EventKind::TaskStateChanged)
            .expect("fail_run_locked emits TaskStateChanged for a bound Board Task");
        let finished_idx = events
            .iter()
            .position(|event| event.kind == EventKind::RunFinished)
            .expect("fail_run_locked emits RunFinished");
        assert!(
            task_idx < finished_idx,
            "TaskStateChanged commits before RunFinished in the same append"
        );
        assert_eq!(events[task_idx].command, events[finished_idx].command);
        assert_eq!(events[task_idx].data["task"], json!(task_id));
        assert_eq!(events[task_idx].data["state"], json!("failed"));
        assert!(events[task_idx].data["run"].is_null());

        {
            let task = space
                .plane
                .store
                .reader()
                .task_by_id(task_id)
                .await
                .unwrap()
                .expect("Task stays in tasks");
            assert_eq!(task.state, neha::record::TaskState::Failed);
            assert!(task.active_run.is_none());
            assert_eq!(task.changed_seq, events[task_idx].seq);
        }

        assert_eq!(
            space
                .plane
                .store
                .reader()
                .active_task_for_run(run_id)
                .await
                .unwrap(),
            None
        );
    }
}

#[tokio::test]
async fn fail_run_locked_ends_the_open_action_and_persists_the_taint_hot_state_reaches() {
    let (space, owner, bot, chat, _parent) = vault_recorder_space().await;
    for reads in [false, true] {
        let run_id = Id::new();
        let run_command = Id::new();
        let message = Id::new();
        let read = Id::new();
        let open = Id::new();
        let run = json!({
            "run": run_id,
            "chat": chat,
            "bot": bot,
            "command": run_command,
            "message": message,
        });
        let mut setup = vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": message,
                    "chat": chat,
                    "text": "read the log",
                    "mentions": [],
                    "all_bots": false,
                }),
            ),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run_id,
                    "chat": chat,
                    "bot": bot,
                    "command": run_command,
                    "message": message,
                    "settles_command": false,
                }),
            )
            .acting(owner),
            EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run.clone()).acting(owner),
        ];
        if reads {
            // A finished read of the Run's own Computer taints it.
            setup.extend([
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "step": 1,
                        "action": read,
                        "tool": "read_file",
                        "arguments": {"path": "/tmp/workspace/log"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "step": 1,
                        "action": read,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "the log",
                        "truncated": false,
                        "omitted_bytes": 0,
                        "error": null,
                    }),
                )
                .acting(owner),
            ]);
        }
        space
            .record(Id::new(), "fail-run-open-action", setup, json!({}))
            .await;
        // The view the caller holds predates the Action the failure
        // interrupts, and an active Run's own taint is still unknown.
        let held = space.plane.state.read().unwrap().runs[&run_id].clone();
        assert_eq!(held.tainted, None);
        space
            .record(
                Id::new(),
                "fail-run-open-action-start",
                vec![
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "step": 1,
                            "action": open,
                            "tool": "shell",
                            "arguments": {"command": "sleep 1000"},
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        let _gate = space.plane.runs.gate(bot).await;
        let events = neha_bot::run::fail_run_locked(
            space.plane.store.as_ref(),
            &space.plane.state,
            &held,
            "I could not continue my run.",
            "the Run's pump stopped",
        )
        .await
        .unwrap();
        drop(_gate);

        let ended = events
            .iter()
            .position(|event| event.kind == EventKind::ActionFinished)
            .expect("the Action the failure interrupted records its end");
        let finished = events
            .iter()
            .position(|event| event.kind == EventKind::RunFinished)
            .expect("fail_run_locked emits RunFinished");
        assert!(ended < finished, "the open Action ends before its Run");
        assert_eq!(events[ended].data["action"], json!(open));
        assert_eq!(events[ended].data["status"], json!("unknown"));
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == EventKind::ActionFinished)
                .count(),
            1,
            "an Action that already finished is not ended again"
        );
        assert_eq!(events[finished].data["status"], json!("failed"));
        assert_eq!(
            events[finished].data["tainted"],
            json!(reads),
            "the end persists the taint Hot state reaches, not the caller's stale view"
        );

        let run = space
            .plane
            .store
            .reader()
            .run_by_id(run_id)
            .await
            .unwrap()
            .expect("the Run stays readable");
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.tainted, Some(reads));
        let action = run
            .actions
            .iter()
            .find(|action| action.id == open)
            .expect("the open Action");
        assert!(action.finished);
        assert_eq!(action.status, neha::record::ActionStatus::Unknown);
    }
}

#[tokio::test]
async fn fail_run_locked_closes_the_question_its_end_expired_in_the_same_batch() {
    let (space, owner, bot, chat, _parent) = vault_recorder_space().await;
    let run_id = Id::new();
    let question = Id::new();
    let message = Id::new();
    space
        .record(
            Id::new(),
            "fail-run-question",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": message,
                        "chat": chat,
                        "text": "Which folder?",
                        "run": run_id,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Which folder?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": question,
                        "message": message,
                        "run": run_id,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "ask",
                        "input": {"text": "Which folder?"},
                        "expires_at": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let held = space.plane.state.read().unwrap().runs[&run_id].clone();
    assert_eq!(held.status, RunStatus::Waiting);

    let _gate = space.plane.runs.gate(bot).await;
    let events = neha_bot::run::fail_run_locked(
        space.plane.store.as_ref(),
        &space.plane.state,
        &held,
        "I could not continue my run.",
        "the Run's pump stopped",
    )
    .await
    .unwrap();
    drop(_gate);

    let expired = events
        .iter()
        .position(|event| event.kind == EventKind::QuestionExpired)
        .expect("the pending Question expires with its Run");
    let finished = events
        .iter()
        .position(|event| event.kind == EventKind::RunFinished)
        .expect("fail_run_locked emits RunFinished");
    assert!(
        expired < finished,
        "the Question expires before the Run ends"
    );
    let view = space
        .plane
        .store
        .reader()
        .question_by_id(question)
        .await
        .unwrap()
        .expect("the Question stays readable");
    assert!(view.expired);
    assert!(
        view.closed,
        "a Question its Run's end expired is closed, as a stop closes it"
    );
}

#[test]
fn every_model_failure_sentence_names_the_class_its_error_code_carries() {
    use neha::usage::Usage;
    use neha_model_client::{ModelError, TransportKind};
    use neha_record::state::runs::legacy_error_code;

    // The loop records a Model failure as `I could not answer: {detail}`.
    let failures = [
        ModelError::Truncated {
            usage: Box::new(Usage::default()),
            reported_cost_micro_usd: None,
            partial_text: None,
            partial_reasoning: None,
            truncated_tool_call: false,
            truncated_tool_name: None,
        },
        ModelError::Filtered {
            usage: Usage::default(),
            reported_cost_micro_usd: None,
        },
        ModelError::StreamEnded {
            usage: Usage::default(),
            reported_cost_micro_usd: None,
        },
        ModelError::Empty {
            usage: Usage::default(),
            reported_cost_micro_usd: None,
        },
        ModelError::ContextTooLarge,
        ModelError::RateLimited {
            retry_after: None,
            status: 429,
            detail: "Too many requests".to_owned(),
        },
        ModelError::Unauthorized {
            status: 401,
            detail: "Unauthorized".to_owned(),
        },
        ModelError::Server {
            retry_after: None,
            status: 500,
            detail: "Internal Server Error".to_owned(),
        },
        ModelError::Transport {
            kind: TransportKind::Timeout,
            detail: "operation timed out".to_owned(),
        },
        ModelError::ProviderStream {
            message: "overloaded".to_owned(),
            usage: Usage::default(),
            reported_cost_micro_usd: None,
            retryable: true,
        },
        ModelError::Protocol {
            usage: Usage::default(),
            reported_cost_micro_usd: None,
        },
        ModelError::Provider("overloaded".to_owned()),
        ModelError::Request {
            status: 400,
            detail: "Bad request".to_owned(),
            body: String::new(),
        },
        ModelError::Retried {
            usage: Usage::default(),
            source: Box::new(ModelError::RateLimited {
                retry_after: None,
                status: 429,
                detail: "Too many requests".to_owned(),
            }),
        },
    ];
    let classes = [
        "truncated",
        "filtered",
        "stream_ended",
        "empty_reply",
        "context_too_long",
        "rate_limited",
        "auth_failed",
        "provider_unavailable",
        "provider_unavailable",
        "provider_unavailable",
        "provider_unavailable",
        "provider_unavailable",
        "request_rejected",
        "rate_limited",
    ];
    for (failure, class) in failures.iter().zip(classes) {
        let error = format!("I could not answer: {failure}");
        assert_eq!(legacy_error_code(&error), Some(class), "{error}");
    }
    // A thinking level the Model cannot serve is outside the vocabulary.
    assert_eq!(
        legacy_error_code(&format!(
            "I could not answer: {}",
            ModelError::Thinking("high".to_owned())
        )),
        None
    );

    // A Run budget ends the Run with its own sentence, bare or as a Model
    // error.
    for budget in [
        neha_loop::BudgetExceeded::Actions {
            used: 24,
            limit: 24,
        },
        neha_loop::BudgetExceeded::WallClock {
            elapsed: std::time::Duration::from_millis(1_500),
            limit: std::time::Duration::from_secs(86_400),
        },
    ] {
        let sentence = budget.message();
        assert_eq!(
            legacy_error_code(&sentence),
            Some("budget_exceeded"),
            "{sentence}"
        );
        let error = format!(
            "I could not answer: {}",
            ModelError::BudgetExceeded(sentence.clone())
        );
        assert_eq!(
            legacy_error_code(&error),
            Some("budget_exceeded"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn non_owner_acting_user_cannot_accept_take_control_but_can_decline_not_now() {
    let (space, owner, bot, _chat, _parent) = vault_recorder_space().await;
    let member = Id::new();
    let group = Id::new();
    let root = Id::new();
    let task_id = Id::new();
    let run_id = Id::new();
    let run_command = Id::new();
    let control_request = Id::new();

    space
        .record(
            Id::new(),
            "non-owner-takeover-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({
                        "display_name": "Member",
                        "is_admin": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Ops",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "user", "id": member},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(member),
                    json!({
                        "message": root,
                        "chat": group,
                        "text": "member task",
                        "mentions": [],
                        "all_bots": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(member),
                    json!({
                        "task": task_id,
                        "group": group,
                        "root_message": root,
                        "owner": member,
                        "state": "ready",
                        "tags": [],
                        "needs": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": task_id,
                        "state": "claimed",
                        "run": run_id,
                        "bot": bot,
                        "by": member,
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": root,
                        "settles_command": false,
                        "origin": "board_task",
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": root,
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": task_id,
                        "state": "blocked",
                        "run": run_id,
                        "bot": bot,
                        "by": member,
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(bot),
                    json!({
                        "run": run_id,
                        "reason": "control_request",
                        "text": "Please sign in.",
                        "request": control_request,
                    }),
                )
                .acting(member),
            ],
            json!({}),
        )
        .await;

    let caller = crate::identity::Account {
        id: member,
        display_name: "Member".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "cli".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };

    // Non-owner Acting User cannot accept Take control (cannot view/claim/release the Screen).
    let accepted = super::super::execute(
        &space.context(),
        &caller,
        &session,
        Id::new(),
        CommandCall::ControlDecide {
            run: run_id,
            request: control_request,
            take_control: true,
            handled: None,
        },
    )
    .await
    .err()
    .expect("non-owner Acting User must not enter unclaimable taking_control");
    assert_eq!(accepted.code(), ErrorCode::Forbidden);
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .task_by_id(task_id)
            .await
            .unwrap()
            .expect("Task stays in tasks")
            .state,
        neha::record::TaskState::Blocked
    );

    // Non-owner Acting User can still resolve the Control request with Not now under Group authority.
    let outcome = super::super::execute(
        &space.context(),
        &caller,
        &session,
        Id::new(),
        CommandCall::ControlDecide {
            run: run_id,
            request: control_request,
            take_control: false,
            handled: None,
        },
    )
    .await
    .expect("non-owner Acting User can decline with Not now");
    assert_eq!(outcome.result["status"], json!("declined"));
    assert!(
        outcome
            .events
            .iter()
            .any(|event| event.kind == EventKind::TaskStateChanged
                && event.data["state"] == json!("claimed")),
        "Not now emits TaskStateChanged(Claimed) atomically"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .task_by_id(task_id)
            .await
            .unwrap()
            .expect("Task stays in tasks")
            .state,
        neha::record::TaskState::Claimed
    );
}

#[tokio::test]
async fn a_run_freezes_its_instruction_until_a_compaction_refreshes_it() {
    use neha::record::{PlanEntry, PlanState};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());

    let frozen = recorder.start_instruction().await;
    assert!(
        !frozen.contains("Buy the pass"),
        "the run starts without a plan: {frozen}"
    );
    assert_eq!(
        recorder.instruction().await.unwrap(),
        None,
        "a normal step keeps the frozen instruction"
    );

    // A work-plan write while the Run works must not rewrite the step's prefix.
    {
        let mut state = space.plane.state.write().unwrap();
        let plan = neha_record::state::WorkPlan {
            entries: vec![PlanEntry {
                title: "Buy the pass".to_owned(),
                state: PlanState::Doing,
                note: None,
            }],
            updated_at: neha::time::Timestamp::UNIX_EPOCH,
            updated_by: Some(bot),
        };
        let chat_view = state.chats.get_mut(&chat).unwrap();
        chat_view.work_plan_summary = Some(neha_record::state::WorkPlanSummary::from(&plan));
        chat_view.work_plan = Some(plan);
    }
    assert_eq!(
        recorder.start_instruction().await,
        frozen,
        "the frozen instruction is byte-identical after a work-plan write"
    );
    assert_eq!(
        recorder.instruction().await.unwrap(),
        None,
        "a work-plan write alone does not refresh the instruction"
    );

    // A compaction rebuilds the static instruction, which never carries the
    // work plan: progress travels on the trailing User-turn anchor instead.
    let refreshed = recorder.refresh_instruction().await;
    assert_eq!(
        refreshed, frozen,
        "the static instruction stays byte-identical across a work-plan write"
    );
    assert!(
        !refreshed.contains("Buy the pass"),
        "the static instruction never names the work plan: {refreshed}"
    );
    assert_eq!(recorder.instruction().await.unwrap(), Some(refreshed));
    assert_eq!(
        recorder.instruction().await.unwrap(),
        None,
        "the refresh is read once, then the refreshed instruction freezes again"
    );
}

struct FixedSummaryModel;

impl neha_bot::ports::BotModelPort for FixedSummaryModel {
    fn complete<'a>(
        &'a self,
        _call: &'a neha_bot::ports::PrivateModelCall<'a>,
        _request: neha_loop::ModelRequest,
    ) -> futures_util::future::BoxFuture<'a, Result<neha_loop::ModelReply, neha_loop::ModelFailure>>
    {
        Box::pin(async {
            Ok(neha_loop::ModelReply {
                content: Some("Model handoff summary.".to_owned()),
                tool_calls: Vec::new(),
                usage: Default::default(),
                reasoning: None,
                continuation: None,
                web_activities: Vec::new(),
            })
        })
    }

    fn resolve_review<'a>(
        &'a self,
        _acting: Id,
    ) -> futures_util::future::BoxFuture<'a, neha_bot::run::auto_review::ReviewResolution> {
        Box::pin(async {
            neha_bot::run::auto_review::ReviewResolution {
                configured: None,
                effective: None,
                target: None,
            }
        })
    }

    fn review_chat<'a>(
        &'a self,
        _target: &'a neha_bot::run::auto_review::ReviewTarget,
        _run: Id,
        _system: &'a str,
        _user: &'a str,
        _max_output: u32,
        _budget: &'a (dyn Fn() -> Result<(), String> + Send + Sync + 'a),
        _meter: Option<&'a dyn neha::billing::UsageMeter>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<String, neha_bot::run::auto_review::ReviewFailureKind>,
    > {
        Box::pin(async { Err(neha_bot::run::auto_review::ReviewFailureKind::ProviderError) })
    }

    fn resolve_run_model<'a>(
        &'a self,
        _store: Option<&'a dyn neha_record::store::RecordBackend>,
        _state: neha_record::state::StateRef<'a>,
        _bot: &'a neha_record::state::BotView,
        _chat: Id,
        _acting: Id,
        _thinking: Option<neha::surface::ThinkingLevel>,
    ) -> futures_util::future::BoxFuture<
        'a,
        Result<neha_bot::ports::ResolvedRunModel, neha_bot::error::BotError>,
    > {
        Box::pin(async { Err(neha_bot::error::BotError::internal("unused in test")) })
    }
}

#[tokio::test]
async fn compaction_anchors_preserve_single_background_block_record_refs_and_recovery_prefix() {
    use neha_loop::Recorder as _;
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let model = FixedSummaryModel;

    // Insert one running and one exited background process for this conversation.
    let owner_key = neha_bot::process_events::owner_key(chat, None, owner);
    let mk_proc = |session_id: &str, label: &str, status: BackgroundProcessStatus, ts: i64| {
        BackgroundProcessRow {
            computer_id: computer,
            session_id: session_id.to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_key.clone(),
            label: label.to_owned(),
            command_summary: "cargo test".to_owned(),
            cwd: "/tmp".to_owned(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status,
            exit_code: (status == BackgroundProcessStatus::Exited).then_some(0),
            created_at: ts,
            updated_at: ts,
            exited_at: (status == BackgroundProcessStatus::Exited).then_some(ts),
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        }
    };
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk_proc(
            "sess-live",
            "integration build",
            BackgroundProcessStatus::Running,
            200,
        ))
        .await
        .unwrap();
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk_proc(
            "sess-old",
            "done build",
            BackgroundProcessStatus::Exited,
            100,
        ))
        .await
        .unwrap();

    // `start_instruction` and `refresh_instruction` stay 100% shape-identical
    // with no dual background-process block in the system prompt.
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    let frozen = recorder.start_instruction().await;
    assert!(!frozen.contains("Active background processes in this conversation:"));
    assert!(!frozen.contains("[Background processes & coding sessions in this conversation]"));

    let refreshed = recorder.refresh_instruction().await;
    assert!(!refreshed.contains("Active background processes in this conversation:"));
    assert!(!refreshed.contains("[Background processes & coding sessions in this conversation]"));

    // Deterministic compacted artifact pointers: Pages and Files at or before `up_to_seq`
    // are appended from the Record, while newer Files after `up_to_seq` are excluded.
    let file_in_span = Id::new();
    let file_after_span = Id::new();
    let page_in_span = Id::new();
    let msg_with_file = Id::new();
    let msg_with_page = Id::new();
    let msg_after = Id::new();
    space
        .record(
            Id::new(),
            "compaction-refs-in-span",
            vec![
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file_in_span,
                        "chat": chat,
                        "name": "metrics.csv",
                        "media_type": "text/csv",
                        "size": 42,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000001",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": msg_with_file,
                        "chat": chat,
                        "text": "attached metrics",
                        "file": file_in_span,
                    }),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": page_in_span,
                        "source_chat": chat,
                        "owner": owner,
                        "bot": bot,
                        "title": "Q4 Launch Dashboard",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page_in_span,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 100,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000004",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page_in_span,
                        "version": 2,
                        "media_type": "text/html",
                        "size": 120,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000002",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_with_page,
                        "chat": chat,
                        "text": "",
                        "card": {
                            "kind": neha::record::PAGE_CARD_KIND,
                            "input": { "page": page_in_span, "version": 2 },
                        },
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let file_msg = space
        .plane
        .store
        .reader()
        .message_by_id(msg_with_file)
        .await
        .unwrap()
        .expect("file message committed");
    let page_msg = space
        .plane
        .store
        .reader()
        .message_by_id(msg_with_page)
        .await
        .unwrap()
        .expect("page message committed");
    space
        .record(
            Id::new(),
            "compaction-refs-after-span",
            vec![
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file_after_span,
                        "chat": chat,
                        "name": "later.csv",
                        "media_type": "text/csv",
                        "size": 10,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000003",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": msg_after,
                        "chat": chat,
                        "text": "after cut",
                        "file": file_after_span,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let after_msg = space
        .plane
        .store
        .reader()
        .message_by_id(msg_after)
        .await
        .unwrap()
        .expect("after message committed");

    // Mid-run compaction (deep cut stripping the opening User turn's background
    // sessions note) restores the single authoritative background-sessions block
    // AND embeds deterministic Record Page/File references in the summary.
    let mut deep_cut_recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    deep_cut_recorder.tainted = true;
    deep_cut_recorder.log.history_cursors = vec![
        neha_bot::run::HistoryCursor {
            seq: file_msg.seq,
            at: file_msg.at,
        },
        neha_bot::run::HistoryCursor {
            seq: page_msg.seq,
            at: page_msg.at,
        },
        neha_bot::run::HistoryCursor {
            seq: after_msg.seq,
            at: after_msg.at,
        },
    ];
    let deep_messages = vec![
        neha_loop::model::Message::system("sys"),
        neha_loop::model::Message::user(
            "attached metrics\n\n[Background processes & coding sessions in this conversation]\n- running | session: sess-live",
        ),
        // A span larger than the bounded summary it is replaced with: the
        // post-admission gate rejects a summary that is not strictly smaller.
        neha_loop::model::Message::assistant(format!(
            "saved dashboard\n{}",
            "the dashboard refresh kept every chart and filter".repeat(20)
        )),
        neha_loop::model::Message::user("after cut"),
        neha_loop::model::Message::assistant_with_calls(
            None,
            vec![neha_loop::model::ToolCall {
                id: "call-tool-tail".to_owned(),
                name: "read_file".to_owned(),
                arguments: r#"{"path":"notes.txt"}"#.to_owned(),
            }],
        ),
        neha_loop::model::Message::tool_result("call-tool-tail", "file contents"),
    ];
    let compacted = deep_cut_recorder
        .compact(
            1,
            &deep_messages,
            &[],
            neha_loop::CompactionMode::Pressure,
            1,
        )
        .await
        .expect("compact succeeds")
        .expect("compaction produced projection");
    let summary_text = compacted.messages[0].content.as_deref().unwrap_or_default();
    assert!(
        summary_text.contains("Key references in compacted history (from Record):"),
        "{summary_text}"
    );
    assert!(
        summary_text.contains(&format!(
            "- page:{page_in_span} (v2) \"Q4 Launch Dashboard\""
        )),
        "{summary_text}"
    );
    assert!(
        summary_text.contains(&format!("- file:{file_in_span} \"metrics.csv\"")),
        "{summary_text}"
    );
    assert!(
        !summary_text.contains(&file_after_span.to_string()),
        "files after up_to_seq must stay out: {summary_text}"
    );
    let combined_projection: String = compacted
        .messages
        .iter()
        .filter_map(|m| m.content.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        combined_projection
            .matches("[Background processes & coding sessions in this conversation]")
            .count(),
        1,
        "deep mid-run compaction restores exactly one authoritative background-sessions block: {combined_projection}"
    );
    assert!(
        combined_projection.contains("running | session: sess-live | label: integration build")
    );
    assert!(combined_projection.contains("exited(0) | session: sess-old | label: done build"));
    assert_eq!(
        compacted.messages.last().map(|m| m.role),
        Some(neha_loop::model::Role::Tool),
        "mid-run compaction must never push a User turn after a Tool turn: {:?}",
        compacted
            .messages
            .iter()
            .map(|m| m.role)
            .collect::<Vec<_>>()
    );
    assert_eq!(compacted.messages[0].role, neha_loop::model::Role::User);
    assert!(
        compacted.messages[0]
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("[Background processes & coding sessions in this conversation]"),
        "background-sessions note must attach to projection[0]: {:?}",
        compacted.messages[0].content
    );

    // Mid-run compaction where the retained tail already carries the
    // background-sessions block must NOT duplicate it (advancing the boundary
    // to `after_msg.seq`).
    let msg_after_2 = Id::new();
    space
        .record(
            Id::new(),
            "compaction-refs-after-span-2",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": msg_after_2,
                    "chat": chat,
                    "text": "final turn",
                }),
            )],
            json!({}),
        )
        .await;
    let after_msg_2 = space
        .plane
        .store
        .reader()
        .message_by_id(msg_after_2)
        .await
        .unwrap()
        .expect("second after message committed");
    let mut retained_recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    retained_recorder.tainted = true;
    retained_recorder.log.history_cursors = vec![
        neha_bot::run::HistoryCursor {
            seq: after_msg.seq,
            at: after_msg.at,
        },
        neha_bot::run::HistoryCursor {
            seq: after_msg_2.seq,
            at: after_msg_2.at,
        },
    ];
    let retained_messages = vec![
        neha_loop::model::Message::system("sys"),
        // Larger than the header + summary + references that replace it, so
        // the post-admission gate accepts the compaction.
        neha_loop::model::Message::user(format!(
            "prior summary\n{}",
            "the earlier handoff carried every open task".repeat(20)
        )),
        neha_loop::model::Message::user("after cut"),
        neha_loop::model::Message::user(
            "final turn\n\n[Background processes & coding sessions in this conversation]\n- running | session: sess-live | label: integration build",
        ),
    ];
    // Update `run.started` above the prior compaction's `up_to_seq` so the
    // prior compaction is recognized as `first = 1`.
    let latest_seq = after_msg_2.seq;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .started = Some(latest_seq);
    let compacted_retained = retained_recorder
        .compact(
            1,
            &retained_messages,
            &[],
            neha_loop::CompactionMode::Overflow,
            1,
        )
        .await
        .expect("compact succeeds")
        .expect("compaction produced projection");
    let combined_retained: String = compacted_retained
        .messages
        .iter()
        .filter_map(|m| m.content.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        combined_retained
            .matches("[Background processes & coding sessions in this conversation]")
            .count(),
        1,
        "retained background-sessions block must never be duplicated: {combined_retained}"
    );

    // Post-admission: a summary no smaller than the span it replaces is
    // rejected before anything is committed, and the Run's cursors stay as
    // they were. A tiny span with the fixed summary header and references is
    // the simplest such case.
    let prior = space
        .plane
        .store
        .reader()
        .compaction(chat, None, bot)
        .await
        .unwrap()
        .expect("the earlier compaction committed");
    let mut rejecting_recorder =
        vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    rejecting_recorder.tainted = true;
    rejecting_recorder.log.history_cursors = vec![
        neha_bot::run::HistoryCursor {
            seq: file_msg.seq,
            at: file_msg.at,
        },
        neha_bot::run::HistoryCursor {
            seq: page_msg.seq,
            at: page_msg.at,
        },
    ];
    let tiny_messages = vec![
        neha_loop::model::Message::system("sys"),
        neha_loop::model::Message::user("prior summary"),
        neha_loop::model::Message::user("short"),
        neha_loop::model::Message::assistant("tiny"),
    ];
    let rejected = rejecting_recorder
        .compact(
            1,
            &tiny_messages,
            &[],
            // Overflow skips the Bot-reply gate so the tiny span reaches the
            // summary and the post-admission check.
            neha_loop::CompactionMode::Overflow,
            1,
        )
        .await
        .expect("compact succeeds");
    assert!(
        rejecting_recorder.compactor.overflow_attempted,
        "the cut and its summary were produced before the gate rejected them"
    );
    assert!(
        rejected.is_none(),
        "a summary not strictly smaller than its span is not committed"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .compaction(chat, None, bot)
            .await
            .unwrap()
            .map(|view| view.up_to_seq),
        Some(prior.up_to_seq),
        "the rejected compaction advances no boundary"
    );
    assert_eq!(
        rejecting_recorder.log.history_cursors.len(),
        2,
        "the rejected compaction keeps the Run's cursors"
    );

    // Recovery consistency: a fresh Run with 0 recorded steps attaches live
    // background sessions; once Step 1 is recorded, recovery must NOT mutate
    // the pre-Step-1 turn with processes created after Step 1.
    let fresh_run = space.plane.state.read().unwrap().runs[&run].clone();
    let fresh_plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        space.plane.store.as_ref(),
        &space.plane.state,
        &fresh_run,
        &recorder.mcp,
        &std::collections::HashMap::new(),
        None,
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("fresh recovery succeeds");
    match fresh_plan {
        neha_bot::run::RecoveryPlan::Continue(plan) => {
            assert!(
                plan.history.iter().any(|m| m
                    .content
                    .as_deref()
                    .is_some_and(|c| c.contains("sess-live"))),
                "0-step recovery attaches active background sessions"
            );
        }
        _ => panic!("expected Continue plan for 0-step Run"),
    }

    // Record Step 1 reply + completion and add a brand-new process created
    // after Step 1.
    space
        .record(
            Id::new(),
            "recovery-step-1",
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": "step 1 reply",
                        "calls": [],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "tool_calls": 0,
                        "usage": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk_proc(
            "sess-after-step1",
            "post-step-1 job",
            BackgroundProcessStatus::Running,
            300,
        ))
        .await
        .unwrap();
    // Queue a steer so recovery produces Continue (replaying Step 1).
    let steer_id = Id::new();
    space
        .record(
            Id::new(),
            "recovery-steer",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": steer_id,
                        "chat": chat,
                        "text": "keep going",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({
                        "run": run,
                        "message": steer_id,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let stepped_run = space.plane.state.read().unwrap().runs[&run].clone();
    let stepped_plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        space.plane.store.as_ref(),
        &space.plane.state,
        &stepped_run,
        &recorder.mcp,
        &std::collections::HashMap::new(),
        None,
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("stepped recovery succeeds");
    match stepped_plan {
        neha_bot::run::RecoveryPlan::Continue(plan) => {
            assert!(
                !plan.history.iter().any(|m| m
                    .content
                    .as_deref()
                    .is_some_and(|c| c.contains("sess-after-step1"))),
                "recovery with recorded steps must not anachronistically mutate pre-Step-1 history: {:?}",
                plan.history
            );
        }
        _ => panic!("expected Continue plan for steered Run"),
    }
}

#[tokio::test]
async fn mid_run_compaction_refreshes_current_progress_and_strips_stale_anchors() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let model = FixedSummaryModel;
    let first_message = Id::new();
    let second_message = Id::new();
    let entries = json!([
        {"title": "Fresh step", "state": "doing", "note": "now"},
        {"title": "Later step", "state": "pending"},
    ]);
    space
        .record(
            Id::new(),
            "progress-compaction",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": first_message,
                        "chat": chat,
                        "text": "first question",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": second_message,
                        "chat": chat,
                        "text": "second question",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": null,
                        "calls": [{
                            "call": "plan-call",
                            "tool": neha::tool::PLAN,
                            "arguments": {"entries": entries.clone()},
                        }],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PlanUpdated,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "run": run,
                        "step": 1,
                        "call": "plan-call",
                        "entries": entries,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let first = space
        .plane
        .store
        .reader()
        .message_by_id(first_message)
        .await
        .unwrap()
        .expect("the first message");
    let second = space
        .plane
        .store
        .reader()
        .message_by_id(second_message)
        .await
        .unwrap()
        .expect("the second message");
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.tainted = true;
    recorder.log.history_cursors = vec![
        neha_bot::run::HistoryCursor {
            seq: first.seq,
            at: first.at,
        },
        neha_bot::run::HistoryCursor {
            seq: second.seq,
            at: second.at,
        },
    ];
    let messages = vec![
        neha_loop::model::Message::system("sys"),
        neha_loop::model::Message::user(format!(
            "first question\n\n[Current progress]\n- [doing] Old summarized step\n{}",
            "the earlier work kept every detail".repeat(20)
        )),
        neha_loop::model::Message::user(
            "second question\n\n[Current progress]\n- [doing] Stale retained step",
        ),
    ];
    let compacted = recorder
        .compact(1, &messages, &[], neha_loop::CompactionMode::Overflow, 1)
        .await
        .expect("compact succeeds")
        .expect("compaction produced projection");
    let summary = compacted.messages[0].content.as_deref().unwrap_or_default();
    assert!(summary.contains("[Current progress]"), "{summary}");
    assert!(
        summary.contains("- [doing] Fresh step — now"),
        "the summary carries the surface's latest progress: {summary}"
    );
    assert!(!summary.contains("Stale retained step"), "{summary}");
    assert_eq!(compacted.messages.len(), 2);
    assert_eq!(
        compacted.messages[1].content.as_deref(),
        Some("second question"),
        "the retained tail loses its stale progress anchor"
    );
    let combined: String = compacted
        .messages
        .iter()
        .filter_map(|message| message.content.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        combined.matches("[Current progress]").count(),
        1,
        "{combined}"
    );
    assert!(!combined.contains("Stale retained step"));
    assert!(!combined.contains("Old summarized step"));
}

#[tokio::test]
async fn group_compaction_references_enforce_container_page_acl() {
    let (space, owner, bot, _chat, _run) = vault_recorder_space().await;
    let member = Id::new();
    let outsider = Id::new();
    let group_a = Id::new();
    let group_b = Id::new();
    let thread_root = Id::new();

    let owner_only_page = Id::new();
    let people_page = Id::new();
    let other_group_page = Id::new();
    let this_group_page = Id::new();
    let space_page = Id::new();

    let msg_owner_only = Id::new();
    let msg_people = Id::new();
    let msg_other_group = Id::new();
    let msg_this_group = Id::new();
    let msg_space = Id::new();

    let save_page = |page: Id, tag: u8| {
        EventDraft::new(
            EventKind::PageSaved,
            Author::Bot(bot),
            json!({
                "page": page,
                "version": 1,
                "media_type": "text/html",
                "size": 10,
                "sha256": format!("{tag:064x}"),
            }),
        )
        .acting(owner)
    };
    space
        .record(
            Id::new(),
            "group-compaction-acl-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(outsider),
                    json!({"display_name": "Carol", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group_a, "owner": owner, "name": "Alpha"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group": group_a, "member": {"kind": "user", "id": member}, "added_by": owner}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group": group_a, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group_b, "owner": owner, "name": "Beta"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group": group_b, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                ),
                // 1. OwnerOnly Page owned by User A (readable by User A, NOT by User B).
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": owner_only_page,
                        "source_chat": group_a,
                        "owner": owner,
                        "bot": bot,
                        "title": "Secret Owner Notes",
                    }),
                )
                .acting(owner),
                save_page(owner_only_page, 1),
                EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(owner),
                    json!({
                        "page": owner_only_page,
                        "previous": {"kind": "group"},
                        "access": {"kind": "owner_only"},
                    }),
                ),
                // 2. People Page shared only with `outsider` (NOT `member`).
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": people_page,
                        "source_chat": group_a,
                        "owner": owner,
                        "bot": bot,
                        "title": "Named People Only",
                    }),
                )
                .acting(owner),
                save_page(people_page, 2),
                EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(owner),
                    json!({
                        "page": people_page,
                        "previous": {"kind": "group"},
                        "access": {"kind": "people", "users": [outsider]},
                    }),
                ),
                // 3. Group Page belonging to a DIFFERENT Group (`group_b`).
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": other_group_page,
                        "source_chat": group_b,
                        "owner": owner,
                        "bot": bot,
                        "title": "Beta Group Roadmap",
                    }),
                )
                .acting(owner),
                save_page(other_group_page, 3),
                // 4. Group Page belonging to THIS Group (`group_a`).
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": this_group_page,
                        "source_chat": group_a,
                        "owner": owner,
                        "bot": bot,
                        "title": "Alpha Shared Spec",
                    }),
                )
                .acting(owner),
                save_page(this_group_page, 4),
                // 5. Space-wide Page.
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": space_page,
                        "source_chat": group_b,
                        "owner": owner,
                        "bot": bot,
                        "title": "Company Handbook",
                    }),
                )
                .acting(owner),
                save_page(space_page, 5),
                EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(owner),
                    json!({
                        "page": space_page,
                        "previous": {"kind": "group"},
                        "access": {"kind": "space"},
                    }),
                ),
                // Thread root and page-card messages in `group_a`.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": thread_root,
                        "chat": group_a,
                        "text": "kickoff",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_owner_only,
                        "chat": group_a,
                        "reply_to": thread_root,
                        "text": "",
                        "card": {"kind": neha::record::PAGE_CARD_KIND, "input": {"page": owner_only_page, "version": 1}},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_people,
                        "chat": group_a,
                        "reply_to": thread_root,
                        "text": "",
                        "card": {"kind": neha::record::PAGE_CARD_KIND, "input": {"page": people_page, "version": 1}},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_other_group,
                        "chat": group_a,
                        "reply_to": thread_root,
                        "text": "",
                        "card": {"kind": neha::record::PAGE_CARD_KIND, "input": {"page": other_group_page, "version": 1}},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_this_group,
                        "chat": group_a,
                        "reply_to": thread_root,
                        "text": "",
                        "card": {"kind": neha::record::PAGE_CARD_KIND, "input": {"page": this_group_page, "version": 1}},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": msg_space,
                        "chat": group_a,
                        "reply_to": thread_root,
                        "text": "",
                        "card": {"kind": neha::record::PAGE_CARD_KIND, "input": {"page": space_page, "version": 1}},
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let up_to_seq = space
        .plane
        .store
        .reader()
        .message_by_id(msg_space)
        .await
        .unwrap()
        .expect("space page message committed")
        .seq;

    // Even when User A (`owner`, who can read all 5 Pages) is `acting`, only
    // container-shared (`PageAccess::Group` in `group_a`) and `PageAccess::Space`
    // Pages may enter the shared Group compaction summary.
    let enriched = neha_bot::run::journal::append_compacted_references(
        space.plane.store.as_ref(),
        &space.plane.state,
        group_a,
        Some(thread_root),
        owner,
        up_to_seq,
        "Group summary.".to_owned(),
    )
    .await;
    assert!(
        enriched.contains(&format!(
            "- page:{this_group_page} (v1) \"Alpha Shared Spec\""
        )),
        "{enriched}"
    );
    assert!(
        enriched.contains(&format!("- page:{space_page} (v1) \"Company Handbook\"")),
        "{enriched}"
    );
    assert!(
        !enriched.contains(&owner_only_page.to_string())
            && !enriched.contains("Secret Owner Notes"),
        "OwnerOnly page must not leak into shared Group compaction: {enriched}"
    );
    assert!(
        !enriched.contains(&people_page.to_string()) && !enriched.contains("Named People Only"),
        "People page must not leak into shared Group compaction: {enriched}"
    );
    assert!(
        !enriched.contains(&other_group_page.to_string())
            && !enriched.contains("Beta Group Roadmap"),
        "other-Group page must not leak into shared Group compaction: {enriched}"
    );

    // Saving a new version of `this_group_page` without posting a second Page
    // Card must still emit the authoritative live `PageView.current_version`
    // (`v2`) rather than the stale creation-card version (`v1`).
    space
        .record(
            Id::new(),
            "compaction-page-v2-without-card",
            vec![
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": this_group_page,
                        "version": 2,
                        "media_type": "text/html",
                        "size": 90,
                        "sha256": "0000000000000000000000000000000000000000000000000000000000000022",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let enriched_v2 = neha_bot::run::journal::append_compacted_references(
        space.plane.store.as_ref(),
        &space.plane.state,
        group_a,
        Some(thread_root),
        owner,
        up_to_seq,
        "Group summary.".to_owned(),
    )
    .await;
    assert!(
        enriched_v2.contains(&format!(
            "- page:{this_group_page} (v2) \"Alpha Shared Spec\""
        )),
        "expected authoritative PageView.current_version (v2), got: {enriched_v2}"
    );
    assert!(
        !enriched_v2.contains(&format!("- page:{this_group_page} (v1)")),
        "stale creation-card version (v1) must not appear: {enriched_v2}"
    );

    // Missing thread in a threaded container fails closed.
    let failed_closed = neha_bot::run::journal::append_compacted_references(
        space.plane.store.as_ref(),
        &space.plane.state,
        group_a,
        None,
        owner,
        up_to_seq,
        "Group summary.".to_owned(),
    )
    .await;
    assert_eq!(failed_closed, "Group summary.");
}

#[tokio::test]
async fn web_search_unavailable_note_survives_flush_and_mid_run_compaction_refresh() {
    use neha::record::{PlanEntry, PlanState};
    use neha::surface::WebSearchProviderKind;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.log.parts.capabilities = neha_bot::run::PromptCapabilities {
        reads_images: true,
        screens: neha_bot::run::ScreenOffer::NONE,
        offers_web_fetch: true,
        web_search_unavailable: Some(neha_bot::run::WebSearchUnavailable {
            missing_provider: Some(WebSearchProviderKind::Tavily),
            can_configure: true,
        }),
        ..Default::default()
    };

    let frozen = recorder.start_instruction().await;
    assert!(
        frozen.contains(
            "Web search: the configured Tavily web search backend has no usable API key."
        ),
        "start_instruction carries the static web search note: {frozen}"
    );
    assert!(
        !frozen.contains("cannot browse the web"),
        "start_instruction must not contradict web_fetch: {frozen}"
    );

    // Pre-run flush prepends the exact same system prompt bytes as start_instruction.
    let flushed = recorder
        .log
        .flushed_conversation(&[neha_loop::model::Message::user("hello")], "")
        .await;
    assert_eq!(
        flushed[0].content.as_deref(),
        Some(frozen.as_str()),
        "flushed_conversation must match start_instruction byte-for-byte for KV-cache parity"
    );

    // Mid-run compaction rebuilds the system prompt via refresh_instruction; the
    // web search note must remain intact, while the retired per-Run plan stays out.
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .plan = vec![PlanEntry {
        title: "Verify latest docs".to_owned(),
        state: PlanState::Doing,
        note: None,
    }];
    let refreshed = recorder.refresh_instruction().await;
    assert!(
        refreshed.contains(
            "Web search: the configured Tavily web search backend has no usable API key."
        ),
        "refresh_instruction must preserve the web search note after mid-run compaction"
    );
    assert!(
        !refreshed.contains("- doing: Verify latest docs"),
        "a per-Run plan never enters the static instruction: {refreshed}"
    );

    // Channel plain-text Runs likewise keep their plain-text reply contract
    // (without rich presentation guidance) across flush and compaction.
    let mut channel_recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    channel_recorder.log.parts.capabilities = neha_bot::run::PromptCapabilities {
        channel_plain_text: true,
        ..Default::default()
    };
    let channel_frozen = channel_recorder.start_instruction().await;
    assert!(channel_frozen.contains("Messaging channel reply:"));
    assert!(!channel_frozen.contains("Presentation:"));
    let channel_flushed = channel_recorder
        .log
        .flushed_conversation(&[neha_loop::model::Message::user("hello")], "")
        .await;
    assert_eq!(
        channel_flushed[0].content.as_deref(),
        Some(channel_frozen.as_str()),
        "channel_plain_text start_instruction and flushed_conversation match byte-for-byte"
    );
    let channel_refreshed = channel_recorder.refresh_instruction().await;
    assert!(channel_refreshed.contains("Messaging channel reply:"));
    assert!(!channel_refreshed.contains("Presentation:"));
}

#[tokio::test]
async fn memory_cutoff_keeps_system_prompt_frozen_until_compaction_commits() {
    use neha_loop::Recorder as _;

    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    {
        let mut guard = space.plane.state.write().expect("state write");
        if let Some(view) = guard.runs.get_mut(&run) {
            view.origin_attended = true;
        }
        guard.attended_runs.insert(run);
    }
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let msg_id = Id::new();
    space
        .record(
            Id::new(),
            "memory-cutoff-msg",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": msg_id,
                    "chat": chat,
                    "text": "initial turn",
                }),
            )],
            json!({}),
        )
        .await;
    let trigger_msg_seq = space
        .plane
        .store
        .reader()
        .message_by_id(msg_id)
        .await
        .unwrap()
        .expect("committed initial message")
        .seq;

    let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    recorder.log.parts.capabilities.memory_cutoff_seq = Some(trigger_msg_seq);

    let baseline = recorder.start_instruction().await;
    assert!(!baseline.contains("Staging DB lives on port 5433"));

    // Write a new memory after `trigger_msg_seq`.
    let call = neha_loop::RecordedCall {
        call: "call-1".to_owned(),
        tool: neha_loop::tools::REMEMBER.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({
            "kind": "note",
            "text": "Staging DB lives on port 5433",
        }),
        refused: None,
    };
    let output = recorder
        .memory(
            1,
            &call,
            &neha_loop::tools::MemoryCall::Remember {
                kind: neha::memory::MemoryKind::Note,
                scope: None,
                text: "Staging DB lives on port 5433".to_owned(),
                replaces: Vec::new(),
            },
        )
        .await
        .expect("remember succeeds");
    assert!(output.text.contains("\"memory\""), "{}", output.text);

    // A fresh RunRecorder sharing the same `memory_cutoff_seq` keeps the exact
    // same system prompt (window memory rides Chat history instead of mutating
    // the cached system prefix).
    let mut next_run_recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
    next_run_recorder.log.parts.capabilities.memory_cutoff_seq = Some(trigger_msg_seq);
    assert_eq!(
        next_run_recorder.start_instruction().await,
        baseline,
        "window memory must not invalidate the cached system prompt"
    );
    let flushed = next_run_recorder
        .log
        .flushed_conversation(&[neha_loop::model::Message::user("next")], "")
        .await;
    assert_eq!(flushed[0].content.as_deref(), Some(baseline.as_str()));

    // A steered continuation (`Finished::SteersPending`) rebuilds history via
    // `prepare_recovery_snapshot_with_memory_cutoff` while keeping the frozen
    // system prompt: the window memory must appear on the rebuilt history so it
    // is never silently lost across a steer.
    let current_run = space.plane.state.read().unwrap().runs[&run].clone();
    let steered_plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        space.plane.store.as_ref(),
        &space.plane.state,
        &current_run,
        &next_run_recorder.mcp,
        &std::collections::HashMap::new(),
        Some(trigger_msg_seq),
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("steered recovery snapshot succeeds");
    match steered_plan {
        neha_bot::run::RecoveryPlan::Continue(plan) => {
            assert!(
                plan.history.iter().any(|message| {
                    message
                        .content
                        .as_deref()
                        .is_some_and(|text| text.contains("Staging DB lives on port 5433"))
                }),
                "steered continuation must retain window-delta memories in history: {:?}",
                plan.history
            );
        }
        _ => panic!("expected Continue plan for active Run"),
    }

    // Committing a compaction returns the committed event seq; advancing the
    // cutoff to that seq promotes the window memory into the rebuilt system
    // prompt.
    let compaction_seq = next_run_recorder
        .log
        .record_compaction(None, trigger_msg_seq, "Earlier summary.".to_owned())
        .await
        .expect("record_compaction succeeds")
        .expect("ChatCompacted returns its committed seq");
    assert!(compaction_seq > trigger_msg_seq);
    next_run_recorder.log.parts.capabilities.memory_cutoff_seq = Some(compaction_seq);
    let refreshed = next_run_recorder.refresh_instruction().await;
    assert!(
        refreshed.contains("Staging DB lives on port 5433"),
        "compaction promotes window memory into the rebuilt system prompt: {refreshed}"
    );
}

#[tokio::test]
async fn stopping_a_waiting_run_atomically_expires_its_pending_approval() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let approval = Id::new();
    let action = Id::new();
    space
        .record(
            Id::new(),
            "wait-approval:request",
            vec![
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": action,
                        "index": 0,
                        "step": 1,
                        "call": "c1",
                        "tool": "shell",
                        "arguments": {"command": "rm -rf /tmp/x"},
                        "summary": "rm -rf /tmp/x",
                        "reason": "rule",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .projection_metrics()
            .await
            .unwrap()
            .approvals_pending,
        1
    );

    let account = crate::identity::Account {
        id: owner,
        ..crate::commands::fixtures::account(true)
    };
    let outcome = crate::commands::runs::run_stop(
        &space.context().runs_env(),
        &account,
        Id::new(),
        format!("run.stop:{run}"),
        run,
    )
    .await
    .unwrap();
    assert!(
        outcome
            .events
            .iter()
            .any(|event| event.kind == EventKind::ApprovalExpired),
        "stopping a Waiting Run must emit ApprovalExpired in the same commit"
    );
    let stored = space
        .plane
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .unwrap()
        .expect("Approval row stays in approvals for audit history");
    assert!(stored.expired, "approvals.card_json must mark expired=true");
    let pending = space
        .plane
        .store
        .reader()
        .pending_approvals(None, false)
        .await
        .unwrap();
    assert!(
        pending.is_empty(),
        "expired Approval must leave approvals_pending: {pending:?}"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .projection_metrics()
            .await
            .unwrap()
            .approvals_pending,
        0
    );
}

/// Builds the drafts that queue and start one Subagent Run under `parent`.
fn subagent_run_drafts(
    bot: Id,
    chat: Id,
    acting: Id,
    run: Id,
    parent: Id,
    subagent: Id,
) -> Vec<EventDraft> {
    vec![
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": run,
                "message": Id::new(),
                "settles_command": false,
                "origin": "subagent",
                "subagent": subagent,
                "subagent_title": "Research",
                "subagent_parent": parent,
                "input": "Find X",
            }),
        )
        .acting(acting),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": run,
                "message": Id::new(),
                "subagent": subagent,
            }),
        )
        .acting(acting),
    ]
}

#[tokio::test]
async fn stopping_a_private_run_ends_its_live_descendants_atomically() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let computer = space.plane.state.read().unwrap().bots[&bot].computer;
    let child_running = Id::new();
    let child_queued = Id::new();
    let child_waiting = Id::new();
    let grandchild = Id::new();
    let other_parent = Id::new();
    let other_child = Id::new();
    let action = Id::new();
    let approval = Id::new();
    let mut drafts = Vec::new();
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        child_running,
        run,
        Id::new(),
    ));
    drafts.push(
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run": child_running,
                "step": 1,
                "action": action,
                "tool": "shell",
                "arguments": {"command": "ls"},
            }),
        )
        .acting(owner),
    );
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        grandchild,
        child_running,
        Id::new(),
    ));
    drafts.push(
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": child_queued,
                "chat": chat,
                "bot": bot,
                "command": child_queued,
                "message": Id::new(),
                "settles_command": false,
                "origin": "subagent",
                "subagent": Id::new(),
                "subagent_title": "Queued",
                "subagent_parent": run,
                "input": "Wait",
            }),
        )
        .acting(owner),
    );
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        child_waiting,
        run,
        Id::new(),
    ));
    drafts.push(
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            json!({
                "approval": approval,
                "run": child_waiting,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": owner,
                "action": Id::new(),
                "index": 0,
                "step": 1,
                "call": "c1",
                "tool": "shell",
                "arguments": {"command": "rm -rf /tmp/x"},
                "summary": "shell: rm -rf /tmp/x",
                "reason": "rule",
            }),
        )
        .acting(owner),
    );
    // Another branch of the same Bot keeps working: stopping `run` must not
    // reach it.
    drafts.push(
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": other_parent,
                "chat": chat,
                "bot": bot,
                "command": other_parent,
                "message": Id::new(),
            }),
        )
        .acting(owner),
    );
    drafts.push(
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": other_parent,
                "chat": chat,
                "bot": bot,
                "command": other_parent,
                "message": Id::new(),
            }),
        )
        .acting(owner),
    );
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        other_child,
        other_parent,
        Id::new(),
    ));
    space
        .record(Id::new(), "cascade-private-setup", drafts, json!({}))
        .await;

    let account = crate::identity::Account {
        id: owner,
        ..crate::commands::fixtures::account(true)
    };
    let outcome = crate::commands::runs::run_stop(
        &space.context().runs_env(),
        &account,
        Id::new(),
        format!("run.stop:{run}"),
        run,
    )
    .await
    .unwrap();

    let finished: Vec<(Id, String)> = outcome
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .map(|event| {
            (
                serde_json::from_value(event.data["run"].clone()).unwrap(),
                event.data["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    for ended in [run, child_running, child_queued, grandchild, child_waiting] {
        let matches: Vec<&String> = finished
            .iter()
            .filter(|(ended_run, _)| *ended_run == ended)
            .map(|(_, status)| status)
            .collect();
        assert_eq!(
            matches,
            vec![&"cancelled".to_owned()],
            "every live descendant ends once as cancelled: {ended}"
        );
    }
    let target_end = outcome
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .expect("the stopped Run's end");
    assert_eq!(
        target_end.data["stop_cause"],
        json!("user_stop"),
        "the Run the User stopped carries the cause"
    );
    for ended in [child_running, child_queued, grandchild, child_waiting] {
        let end = outcome
            .events
            .iter()
            .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(ended))
            .expect("the descendant's end");
        assert!(
            end.data.get("stop_cause").is_none(),
            "a cascaded descendant is not a User Stop: {}",
            end.data
        );
    }
    assert!(
        finished
            .iter()
            .all(|(ended, _)| *ended != other_parent && *ended != other_child),
        "stopping one branch leaves another branch active: {finished:?}"
    );
    assert!(
        outcome.events.iter().any(|event| {
            event.kind == EventKind::ApprovalExpired && event.data["approval"] == json!(approval)
        }),
        "the waiting descendant's Approval expires in the same commit"
    );
    assert!(
        outcome.events.iter().any(|event| {
            event.kind == EventKind::ActionFinished
                && event.data["action"] == json!(action)
                && event.data["status"] == json!("unknown")
        }),
        "the running descendant's unfinished Action ends as unknown"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.runs[&other_parent].status, RunStatus::Running);
        assert_eq!(state.runs[&other_child].status, RunStatus::Running);
    }
    for ended in [run, child_running, child_queued, grandchild, child_waiting] {
        let view = space
            .plane
            .store
            .reader()
            .run_by_id(ended)
            .await
            .unwrap()
            .expect("the ended Run stays in the projection");
        assert_eq!(view.status, RunStatus::Cancelled);
    }
    let stored = space
        .plane
        .store
        .reader()
        .approval_by_id(approval)
        .await
        .unwrap()
        .expect("the Approval row stays for audit");
    assert!(
        stored.expired,
        "the descendant's Approval is marked expired"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .projection_metrics()
            .await
            .unwrap()
            .approvals_pending,
        0
    );
}

#[tokio::test]
async fn stopping_a_group_run_ends_its_live_subagents() {
    let (space, owner, bot, _chat, _parent) = vault_recorder_space().await;
    let group = Id::new();
    let root = Id::new();
    let parent = Id::new();
    let child_running = Id::new();
    let child_queued = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Research"}),
        ),
        EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": root,
                "chat": group,
                "text": "Check this",
            }),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": parent,
                "chat": group,
                "bot": bot,
                "command": parent,
                "message": root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": parent,
                "chat": group,
                "bot": bot,
                "command": parent,
                "message": root,
            }),
        )
        .acting(owner),
    ];
    drafts.extend(subagent_run_drafts(
        bot,
        group,
        owner,
        child_running,
        parent,
        Id::new(),
    ));
    drafts.push(
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": child_queued,
                "chat": group,
                "bot": bot,
                "command": child_queued,
                "message": root,
                "settles_command": false,
                "origin": "subagent",
                "subagent": Id::new(),
                "subagent_title": "Review",
                "subagent_parent": parent,
                "input": "Review",
            }),
        )
        .acting(owner),
    );
    space
        .record(Id::new(), "cascade-group-setup", drafts, json!({}))
        .await;

    let account = crate::identity::Account {
        id: owner,
        ..crate::commands::fixtures::account(true)
    };
    let outcome = crate::commands::runs::run_stop(
        &space.context().runs_env(),
        &account,
        Id::new(),
        format!("run.stop:{parent}"),
        parent,
    )
    .await
    .unwrap();
    let ended: Vec<(Id, String)> = outcome
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .map(|event| {
            (
                serde_json::from_value(event.data["run"].clone()).unwrap(),
                event.data["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    for expected in [parent, child_running, child_queued] {
        assert_eq!(
            ended
                .iter()
                .filter(|(run_id, status)| *run_id == expected && status == "cancelled")
                .count(),
            1,
            "the Group Run and its live Subagents end once: {ended:?}"
        );
    }
    assert_eq!(ended.len(), 3, "no other Run ends: {ended:?}");
    let target_end = outcome
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(parent))
        .expect("the stopped Run's end");
    assert_eq!(target_end.data["stop_cause"], json!("user_stop"));
    for child in [child_running, child_queued] {
        let end = outcome
            .events
            .iter()
            .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(child))
            .expect("the child's end");
        assert!(
            end.data.get("stop_cause").is_none(),
            "a cascaded child is not a User Stop: {}",
            end.data
        );
    }
}

#[tokio::test]
async fn stopping_one_subagent_leaves_its_parent_and_sibling_active() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let child_a = Id::new();
    let grandchild = Id::new();
    let child_b = Id::new();
    let mut drafts = Vec::new();
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        child_a,
        run,
        Id::new(),
    ));
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        grandchild,
        child_a,
        Id::new(),
    ));
    drafts.extend(subagent_run_drafts(
        bot,
        chat,
        owner,
        child_b,
        run,
        Id::new(),
    ));
    space
        .record(Id::new(), "cascade-sibling-setup", drafts, json!({}))
        .await;

    let account = crate::identity::Account {
        id: owner,
        ..crate::commands::fixtures::account(true)
    };
    let outcome = crate::commands::runs::run_stop(
        &space.context().runs_env(),
        &account,
        Id::new(),
        format!("run.stop:{child_a}"),
        child_a,
    )
    .await
    .unwrap();
    let ended: Vec<Id> = outcome
        .events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect();
    assert_eq!(
        ended.len(),
        2,
        "the child and its descendant end: {ended:?}"
    );
    assert!(ended.contains(&child_a) && ended.contains(&grandchild));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.runs[&run].status, RunStatus::Running);
        assert_eq!(state.runs[&child_b].status, RunStatus::Running);
    }
    for ended_run in [child_a, grandchild] {
        let view = space
            .plane
            .store
            .reader()
            .run_by_id(ended_run)
            .await
            .unwrap()
            .expect("the ended Run stays in the projection");
        assert_eq!(view.status, RunStatus::Cancelled);
    }
}

#[tokio::test]
async fn stopped_and_failed_context_parity_across_finish_resume_and_recovery() {
    let (space, owner, bot, chat, _initial_run) = vault_recorder_space().await;
    // Finish the fixture's initial active run cleanly so it does not interfere.
    space
        .record(
            Id::new(),
            "parity-close-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": _initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // 1. Stopped Run R1 with anchor M1, steer M1_steer, answered Question
    //    M1_answer, and skipped Question (which must not pollute annotations).
    let (m1, r1, m1_steer, m1_answer, q1, q1_card, q1_skip, q1_skip_card) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    space
        .record(
            Id::new(),
            "parity-stopped-r1",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1, "chat": chat, "text": "stopped draft task"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": q1_card,
                        "chat": chat,
                        "text": "Format?",
                        "run": r1,
                        "card": {
                            "kind": "question",
                            "question": q1,
                            "input": {"text": "Format?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": q1,
                        "message": q1_card,
                        "run": r1,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "q-1",
                        "input": {"text": "Format?"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1_answer, "chat": chat, "text": "Use PDF"}),
                ),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    json!({
                        "question": q1,
                        "run": r1,
                        "user": owner,
                        "message": m1_answer,
                        "decision": {"kind": "answered", "text": "Use PDF"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": q1_skip_card,
                        "chat": chat,
                        "text": "Optional?",
                        "run": r1,
                        "card": {
                            "kind": "question",
                            "question": q1_skip,
                            "input": {"text": "Optional?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": q1_skip,
                        "message": q1_skip_card,
                        "run": r1,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 2,
                        "index": 0,
                        "call": "q-skip",
                        "input": {"text": "Optional?"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    json!({
                        "question": q1_skip,
                        "run": r1,
                        "user": owner,
                        "message": null,
                        "decision": {"kind": "skipped"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1_steer, "chat": chat, "text": "add cover page"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": r1, "message": m1_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r1, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // 2. Immediately preceding Failed Run R2 with an action so `failed_handoff` fires.
    let (m2, r2, a2) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "parity-failed-r2",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m2, "chat": chat, "text": "build report"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": r2,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/report.md"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": r2,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r2, "status": "failed", "reply": null, "usage": null, "error": "upstream timeout"}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // 3. Current Run R3 asks a Question in Step 1 and gets answered, so it can
    //    be replayed through BOTH `prepare_resume` and
    //    `prepare_recovery_snapshot_with_memory_cutoff`!
    let (m3, r3, q3, q3_card, q3_answer) = (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "parity-current-r3",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m3, "chat": chat, "text": "continue"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r3, "chat": chat, "bot": bot, "command": Id::new(), "message": m3}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r3, "chat": chat, "bot": bot, "command": Id::new(), "message": m3}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": r3,
                        "step": 1,
                        "content": "Checking first.",
                        "calls": [{
                            "call": "ask-r3",
                            "tool": neha_loop::tools::ASK_USER,
                            "arguments": {"text": "Confirm target?"},
                        }],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": q3_card,
                        "chat": chat,
                        "text": "Confirm target?",
                        "run": r3,
                        "card": {
                            "kind": "question",
                            "question": q3,
                            "input": {"text": "Confirm target?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": q3,
                        "message": q3_card,
                        "run": r3,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "ask-r3",
                        "input": {"text": "Confirm target?"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": q3_answer, "chat": chat, "text": "Yes"}),
                ),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    json!({
                        "question": q3,
                        "run": r3,
                        "user": owner,
                        "message": q3_answer,
                        "decision": {"kind": "answered", "text": "Yes"},
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let r3_view = state.read().unwrap().runs[&r3].clone();

    // Baseline: `finish_run`'s exact history-projection sequence.
    let finish_history = {
        let (snapshot, mut history, cursors, window) = {
            let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, r3)
                .await
                .unwrap();
            let history = neha_bot::run::history_messages_from_snapshot(
                &snapshot,
                &guard,
                Some(r3_view.message),
                &HashMap::new(),
            );
            let cursors =
                neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(r3_view.message));
            let window = neha_bot::run::history_memory_window(&snapshot, Some(r3_view.message));
            (snapshot, history, cursors, window)
        };
        let interrupted =
            neha_bot::run::load_interrupted_context(store.backend(), &snapshot, None).await;
        neha_bot::run::apply_interrupted_context(&mut history, &cursors, window, &interrupted);
        let task = neha_bot::run::load_task_context(store.backend(), &snapshot).await;
        neha_bot::run::append_task_context(&mut history, task.as_deref());
        let traces = neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot).await;
        if !traces.is_empty() {
            let state_guard = state.read().unwrap();
            neha_bot::run::insert_prior_tool_traces(
                &mut history,
                &cursors,
                window.is_some_and(|window| window.has_summary),
                &snapshot,
                &traces,
                &state_guard,
                &McpCatalog::default(),
            );
        }
        history
    };

    // Every stopped input message (anchor, Question answer, and steer) carries
    // `STOPPED_RUN_MESSAGE_NOTE`, and the latest User turn carries `R2`'s
    // conditional `failed_handoff`.
    let has_annotated = |history: &[neha_loop::Message], snippet: &str| {
        history.iter().any(|m| {
            m.content.as_deref().is_some_and(|c| {
                c.contains(snippet) && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
            })
        })
    };
    assert!(has_annotated(&finish_history, "stopped draft task"));
    assert!(has_annotated(&finish_history, "Use PDF"));
    assert!(has_annotated(&finish_history, "add cover page"));
    assert!(
        finish_history
            .last()
            .and_then(|m| m.content.as_deref())
            .is_some_and(|c| c.contains(neha_bot::run::INTERRUPTED_HANDOFF_PREFIX)
                && c.contains("/ws/report.md")),
        "finish_run attaches R2's failed_handoff: {finish_history:?}"
    );

    // Path 1: `prepare_resume` (after `ask_user` / approval) matches byte-for-byte.
    let (resume_history, _, _, _) = crate::commands::runs::recovery::prepare_resume(
        store,
        state,
        &r3_view,
        &McpCatalog::default(),
        &HashMap::new(),
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("prepare_resume succeeds");
    assert_eq!(
        &resume_history[..finish_history.len()],
        finish_history.as_slice(),
        "prepare_resume pre-Step-1 history must match finish_run byte-for-byte"
    );

    // Path 2: `prepare_recovery_snapshot_with_memory_cutoff` (steered
    // continuation & crash recovery) matches byte-for-byte.
    let recovery_plan = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        store,
        state,
        &r3_view,
        &McpCatalog::default(),
        &HashMap::new(),
        None,
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("recovery snapshot succeeds");
    let recovery_history = match recovery_plan {
        neha_bot::run::RecoveryPlan::Continue(plan) => plan.history,
        _ => panic!("expected Continue recovery plan"),
    };
    assert_eq!(
        &recovery_history[..finish_history.len()],
        finish_history.as_slice(),
        "prepare_recovery_snapshot_with_memory_cutoff pre-Step-1 history must match finish_run byte-for-byte"
    );

    // Passing `yielded_run = Some(r2)` suppresses R2's failed handoff across
    // resume and recovery while preserving R1's stopped-message notes.
    let (yielded_resume, _, _, _) = crate::commands::runs::recovery::prepare_resume(
        store,
        state,
        &r3_view,
        &McpCatalog::default(),
        &HashMap::new(),
        Some(r2),
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("prepare_resume with yielded_run succeeds");
    assert!(has_annotated(&yielded_resume, "stopped draft task"));
    assert!(
        !yielded_resume.iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|c| c.contains(neha_bot::run::INTERRUPTED_HANDOFF_PREFIX))),
        "yielded_run suppresses failed handoff on prepare_resume"
    );
}

#[tokio::test]
async fn pre_run_compaction_carries_stopped_annotations_and_prior_traces() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "compact-close-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // Stopped Run R1 with anchor M1 + steer M1_steer, then a large finished
    // exchange, then current Run R3 so pre-run compaction summarizes M1 and M1_steer.
    let (m1, m1_steer, r1, m2, m2_reply, r2, action, action_unknown, m3, r3) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    // The older span stays just below the pressure threshold; the retained
    // newest turn is large enough to make the cut land on it.
    let filler = "padding context words ".repeat(93);
    let tail_filler = "padding context words ".repeat(181);
    space
        .record(
            Id::new(),
            "compact-stopped-corpus",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1, "chat": chat, "text": format!("cancelled essay task {filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1_steer, "chat": chat, "text": format!("cancelled steer detail {filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": r1, "message": m1_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r1, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m2, "chat": chat, "text": format!("second question {filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r2,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/report.md"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": r2,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "action-output-xyz",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r2,
                        "step": 1,
                        "action": action_unknown,
                        "tool": "shell",
                        "arguments": {"command": "echo uncertain"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": r2,
                        "step": 1,
                        "action": action_unknown,
                        "tool": "shell",
                        "status": "unknown",
                        "output": "unknown-output",
                        "error": "never returned",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": m2_reply, "chat": chat, "run": r2, "text": format!("second answer {filler}")}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r2, "status": "succeeded", "reply": m2_reply, "usage": null, "error": null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m3, "chat": chat, "text": format!("fresh question {tail_filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r3, "chat": chat, "bot": bot, "command": Id::new(), "message": m3}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r3, "chat": chat, "bot": bot, "command": Id::new(), "message": m3}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let capture = CaptureCompactionModel {
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let recorder = vault_recorder(&space, &capture, (owner, bot, chat, r3), Vec::new());
    let mut pending = {
        let guard = state.read().unwrap();
        pending(&guard, bot, chat, owner)
    };
    pending.run = r3;
    pending.message = m3;
    // A 6,000-token window prunes at 4,800 and retains the newest turn: the
    // history alone stays below the threshold and the prior traces push it
    // over.
    pending.model.context_limit = 6_000;
    pending.model.max_output = 100;

    let (snapshot, mut history) = {
        let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, r3)
            .await
            .unwrap();
        let history = neha_bot::run::history_messages_from_snapshot(
            &snapshot,
            &guard,
            Some(m3),
            &HashMap::new(),
        );
        (snapshot, history)
    };
    let cursors = neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(m3));
    let window = neha_bot::run::history_memory_window(&snapshot, Some(m3));
    let interrupted =
        neha_bot::run::load_interrupted_context(store.backend(), &snapshot, None).await;
    neha_bot::run::apply_interrupted_context(&mut history, &cursors, window, &interrupted);
    let traces = neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot).await;
    assert!(
        traces.iter().any(|trace| trace.run.id == r2),
        "the prior action trace is loaded"
    );

    let compactor = neha_bot::run::Compactor::new(
        &capture,
        &pending,
        neha_bot::run::provider_protocol(&pending.provider).unwrap(),
    );
    let offered = neha_bot::run::OfferedTools {
        tools: Vec::new(),
        skills: String::new(),
        mcp: McpCatalog::default(),
        unavailable_mcps: Vec::new(),
        screens: neha_bot::run::ScreenOffer::NONE,
    };

    // Without the prior traces the history stays below the pressure threshold,
    // so this Run does not compact at all.
    let _ = neha_bot::run::compact_history(
        store,
        state,
        &recorder.log,
        &compactor,
        &pending,
        &offered,
        history.clone(),
        cursors.clone(),
        window,
        &snapshot,
        &interrupted.stopped_message_seqs,
        &[],
    )
    .await;
    assert!(
        capture.requests.lock().unwrap().is_empty(),
        "the threshold counts the prior traces: history alone stays below it"
    );

    let _ = neha_bot::run::compact_history(
        store,
        state,
        &recorder.log,
        &compactor,
        &pending,
        &offered,
        history,
        cursors,
        window,
        &snapshot,
        &interrupted.stopped_message_seqs,
        &traces,
    )
    .await;

    let requests = capture.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "the replayed trace taints the Run, so pre-run compaction skips the silent flush and sends only the summary: {requests:?}"
    );
    let summarize_messages = requests.last().unwrap();
    assert!(
        summarize_messages.iter().any(|m| {
            m.tool_calls
                .iter()
                .any(|call| call.id == action.to_string() && call.name == "read_file")
        }),
        "compactor.summarize plan.span includes the prior tool call: {summarize_messages:?}"
    );
    assert!(
        summarize_messages.iter().any(|m| {
            m.content
                .as_deref()
                .is_some_and(|content| content.contains("action-output-xyz"))
        }),
        "compactor.summarize plan.span includes the prior tool result: {summarize_messages:?}"
    );
    assert!(
        summarize_messages.iter().any(|m| {
            m.content.as_deref().is_some_and(|content| {
                content.contains("unknown-output")
                    && content.contains(neha_bot::run::PRIOR_UNKNOWN_ACTION_NOTE)
            })
        }),
        "compactor.summarize plan.span keeps an unknown action's result and warning: {summarize_messages:?}"
    );
    assert!(
        summarize_messages.iter().any(|m| {
            m.content.as_deref().is_some_and(|c| {
                c.contains("cancelled essay task")
                    && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
            })
        }),
        "compactor.summarize plan.span must annotate stopped anchor message: {summarize_messages:?}"
    );
    assert!(
        summarize_messages.iter().any(|m| {
            m.content.as_deref().is_some_and(|c| {
                c.contains("cancelled steer detail")
                    && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
            })
        }),
        "compactor.summarize plan.span must annotate stopped steer message: {summarize_messages:?}"
    );
}

#[tokio::test]
async fn a_retained_trace_is_not_summarized_when_an_old_trigger_is_in_the_span() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "compact-anchor-close-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (m1, r1, action, m2, r2, m2_reply, r_proc) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let filler = "retained context words ".repeat(200);
    space
        .record(
            Id::new(),
            "compact-anchor-corpus",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1, "chat": chat, "text": format!("old task anchor {filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r1,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/late.txt"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": r1,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "retained-trace-output",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r1, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m2, "chat": chat, "text": format!("retained question {filler}")}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": m2_reply, "chat": chat, "run": r2, "text": "small answer"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r2, "status": "succeeded", "reply": m2_reply, "usage": null, "error": null}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_proc, "chat": chat, "bot": bot, "command": Id::new(), "message": m1, "origin": "process_event"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_proc, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let capture = CaptureCompactionModel {
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let recorder = vault_recorder(&space, &capture, (owner, bot, chat, r_proc), Vec::new());
    let mut pending = {
        let guard = state.read().unwrap();
        pending(&guard, bot, chat, owner)
    };
    pending.run = r_proc;
    pending.message = m1;
    pending.origin = RunOrigin::ProcessEvent;
    pending.origin_attended = false;
    pending.model.context_limit = 3_000;
    pending.model.max_output = 500;

    let (snapshot, mut history) = {
        let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, r_proc)
            .await
            .unwrap();
        let history = neha_bot::run::history_messages_from_snapshot(
            &snapshot,
            &guard,
            Some(m1),
            &HashMap::new(),
        );
        (snapshot, history)
    };
    let cursors = neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(m1));
    let window = neha_bot::run::history_memory_window(&snapshot, Some(m1));
    let interrupted =
        neha_bot::run::load_interrupted_context(store.backend(), &snapshot, None).await;
    neha_bot::run::apply_interrupted_context(&mut history, &cursors, window, &interrupted);
    let traces = neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot).await;
    assert!(
        traces.iter().any(|trace| trace.run.id == r1),
        "the cancelled prior Run's trace is loaded"
    );

    let compactor = neha_bot::run::Compactor::new(
        &capture,
        &pending,
        neha_bot::run::provider_protocol(&pending.provider).unwrap(),
    );
    let offered = neha_bot::run::OfferedTools {
        tools: Vec::new(),
        skills: String::new(),
        mcp: McpCatalog::default(),
        unavailable_mcps: Vec::new(),
        screens: neha_bot::run::ScreenOffer::NONE,
    };

    let (mut history, history_cursors, memory_window, _) = neha_bot::run::compact_history(
        store,
        state,
        &recorder.log,
        &compactor,
        &pending,
        &offered,
        history,
        cursors,
        window,
        &snapshot,
        &interrupted.stopped_message_seqs,
        &traces,
    )
    .await;

    {
        let requests = capture.requests.lock().unwrap();
        let summary = requests
            .iter()
            .find(|messages| {
                messages.iter().any(|message| {
                    message
                        .content
                        .as_deref()
                        .is_some_and(|content| content.contains("Output only the summary"))
                })
            })
            .expect("pre-run compaction summarizes");
        assert!(
            !summary.iter().any(|message| {
                message
                    .tool_calls
                    .iter()
                    .any(|call| call.id == action.to_string())
            }) && !summary.iter().any(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("retained-trace-output"))
            }),
            "a trace anchored after the cut stays out of the summary: {summary:?}"
        );
    }
    assert!(
        memory_window.is_some_and(|window| window.has_summary),
        "the compaction recorded a summary"
    );

    let snapshot_after = {
        let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, r_proc)
            .await
            .unwrap();
        drop(guard);
        snapshot
    };
    let traces_after =
        neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot_after).await;
    assert!(
        traces_after.iter().any(|trace| trace.run.id == r1),
        "the retained Run is replayed after compaction"
    );
    {
        let state_guard = state.read().unwrap();
        neha_bot::run::insert_prior_tool_traces(
            &mut history,
            &history_cursors,
            memory_window.is_some_and(|window| window.has_summary),
            &snapshot_after,
            &traces_after,
            &state_guard,
            &McpCatalog::default(),
        );
    }
    assert_eq!(
        history
            .iter()
            .filter(|message| message
                .tool_calls
                .iter()
                .any(|call| call.id == action.to_string()))
            .count(),
        1,
        "the retained trace is replayed once: {history:?}"
    );
    assert_eq!(
        history
            .iter()
            .filter(|message| message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("retained-trace-output")))
            .count(),
        1,
        "the retained trace result is replayed once: {history:?}"
    );
}

#[tokio::test]
async fn unattended_wake_mid_run_compaction_and_group_thread_stopped_isolation() {
    let (space, alice, bot, chat, initial_run) = vault_recorder_space().await;
    let bob = Id::new();
    let group = Id::new();
    space
        .record(
            Id::new(),
            "iso-setup",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": initial_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bob),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(alice),
                    json!({"group": group, "name": "Shared", "owner": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "user", "id": bob}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": alice}),
                ),
            ],
            json!({}),
        )
        .await;

    // 1. Unattended ProcessEvent & SubagentDelivery wake Runs annotate their
    //    stopped anchor M1 (Pitfall 4A) and never receive failed_handoff.
    let (m1, m1_steer, r1, r_proc, r_sub) = (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "iso-unattended-setup",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m1, "chat": chat, "text": "stopped anchor task"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m1_steer, "chat": chat, "text": "stopped anchor steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(alice),
                    json!({"run": r1, "message": m1_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r1, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_proc, "chat": chat, "bot": bot, "command": Id::new(), "message": m1, "origin": "process_event"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_proc, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_sub, "chat": chat, "bot": bot, "command": Id::new(), "message": m1, "origin": "subagent_delivery"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_sub, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(alice),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    for wake_run in [r_proc, r_sub] {
        let (snapshot, mut history, cursors, window) = {
            let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, wake_run)
                .await
                .unwrap();
            let history = neha_bot::run::history_messages_from_snapshot(
                &snapshot,
                &guard,
                Some(m1),
                &HashMap::new(),
            );
            let cursors = neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(m1));
            let window = neha_bot::run::history_memory_window(&snapshot, Some(m1));
            (snapshot, history, cursors, window)
        };
        let ctx = neha_bot::run::load_interrupted_context(store.backend(), &snapshot, None).await;
        assert!(ctx.failed_handoff.is_none());
        neha_bot::run::apply_interrupted_context(&mut history, &cursors, window, &ctx);
        assert!(
            history.iter().any(|m| {
                m.content.as_deref().is_some_and(|c| {
                    c.contains("stopped anchor task")
                        && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
                })
            }),
            "unattended wake must annotate its stopped anchor M1: {history:?}"
        );
        assert!(
            history.iter().any(|m| {
                m.content.as_deref().is_some_and(|c| {
                    c.contains("stopped anchor steer")
                        && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
                })
            }),
            "unattended wake must annotate stopped steer M1_steer: {history:?}"
        );
    }

    // 2. Mid-run compaction on a stopped Run followed by a steer (Pitfall 3A):
    //    `r_compact.seq < m_mid.seq == compaction.up_to_seq < m_post_steer.seq < r_compact.usage_seq`.
    let (m_pre, r_compact, m_mid, m_post_steer, m_next, r_next) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    space
        .record(
            Id::new(),
            "iso-midrun-compact-start",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m_pre, "chat": chat, "text": "pre-compaction anchor"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_compact, "chat": chat, "bot": bot, "command": Id::new(), "message": m_pre}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_compact, "chat": chat, "bot": bot, "command": Id::new(), "message": m_pre}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m_mid, "chat": chat, "text": "mid-run steer before compact"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(alice),
                    json!({"run": r_compact, "message": m_mid}),
                ),
            ],
            json!({}),
        )
        .await;
    let m_mid_seq = store
        .reader()
        .message_by_id(m_mid)
        .await
        .unwrap()
        .unwrap()
        .seq;
    let r_compact_seq = state.read().unwrap().runs[&r_compact].seq;
    assert!(m_mid_seq > r_compact_seq);
    space
        .record(
            Id::new(),
            "iso-midrun-compact-and-cancel",
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "bot": bot,
                        "up_to_seq": m_mid_seq,
                        "summary": "Compacted mid-run.",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m_post_steer, "chat": chat, "text": "post-compaction steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(alice),
                    json!({"run": r_compact, "message": m_post_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_compact, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": m_next, "chat": chat, "text": "brand new turn"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_next, "chat": chat, "bot": bot, "command": Id::new(), "message": m_next}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_next, "chat": chat, "bot": bot, "command": Id::new(), "message": m_next}),
                )
                .acting(alice),
            ],
            json!({}),
        )
        .await;
    let (next_snapshot, mut next_history, next_cursors, next_window) = {
        let (next_snapshot, next_guard) =
            neha_bot::run::load_history_snapshot(store, state, r_next)
                .await
                .unwrap();
        let next_history = neha_bot::run::history_messages_from_snapshot(
            &next_snapshot,
            &next_guard,
            Some(m_next),
            &HashMap::new(),
        );
        let next_cursors =
            neha_bot::run::history_cursors_from_snapshot(&next_snapshot, Some(m_next));
        let next_window = neha_bot::run::history_memory_window(&next_snapshot, Some(m_next));
        (next_snapshot, next_history, next_cursors, next_window)
    };
    let next_ctx =
        neha_bot::run::load_interrupted_context(store.backend(), &next_snapshot, None).await;
    neha_bot::run::apply_interrupted_context(
        &mut next_history,
        &next_cursors,
        next_window,
        &next_ctx,
    );
    assert!(
        next_history.iter().any(|m| {
            m.content.as_deref().is_some_and(|c| {
                c.contains("post-compaction steer")
                    && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
            })
        }),
        "post-compaction steer on a stopped Run must still be annotated: {next_history:?}"
    );

    // 3. Shared Group Thread: Bob sees STOPPED_RUN_MESSAGE_NOTE on Alice's
    //    stopped M1 + steer + question answer, while NEVER seeing Alice's
    //    failed_handoff!
    let (t1_root, t1_steer, t1_q, t1_q_card, t1_ans, r_alice_stop, t1_bob_msg, r_bob_after_stop) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let (t2_root, r_alice_fail, a_alice_fail, t2_bob_msg, r_bob_after_fail) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "iso-group-threads",
            vec![
                // Thread 1: Alice stopped with steer + question answer, then Bob replies.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": t1_root, "chat": group, "text": "alice group stopped root"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_alice_stop, "chat": group, "bot": bot, "command": Id::new(), "message": t1_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_alice_stop, "chat": group, "bot": bot, "command": Id::new(), "message": t1_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": t1_q_card,
                        "chat": group,
                        "reply_to": t1_root,
                        "text": "Which region?",
                        "run": r_alice_stop,
                        "card": {
                            "kind": "question",
                            "question": t1_q,
                            "input": {"text": "Which region?"},
                        },
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": t1_q,
                        "message": t1_q_card,
                        "run": r_alice_stop,
                        "chat": group,
                        "bot": bot,
                        "acting": alice,
                        "step": 1,
                        "index": 0,
                        "call": "gq-1",
                        "input": {"text": "Which region?"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": t1_ans, "chat": group, "reply_to": t1_root, "text": "EU-West"}),
                ),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(alice),
                    json!({
                        "question": t1_q,
                        "run": r_alice_stop,
                        "user": alice,
                        "message": t1_ans,
                        "decision": {"kind": "answered", "text": "EU-West"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": t1_steer, "chat": group, "reply_to": t1_root, "text": "alice group steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(alice),
                    json!({"run": r_alice_stop, "message": t1_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_alice_stop, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(bob),
                    json!({"message": t1_bob_msg, "chat": group, "reply_to": t1_root, "text": "bob new request"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_bob_after_stop, "chat": group, "bot": bot, "command": Id::new(), "message": t1_bob_msg}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_bob_after_stop, "chat": group, "bot": bot, "command": Id::new(), "message": t1_bob_msg}),
                )
                .acting(bob),
                // Thread 2: Alice failed with a recorded action, then Bob replies.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": t2_root, "chat": group, "text": "alice failed task"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_alice_fail, "chat": group, "bot": bot, "command": Id::new(), "message": t2_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_alice_fail, "chat": group, "bot": bot, "command": Id::new(), "message": t2_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a_alice_fail,
                        "run": r_alice_fail,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/alice-private.txt"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a_alice_fail,
                        "run": r_alice_fail,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_alice_fail, "status": "failed", "reply": null, "usage": null, "error": "secret fail"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(bob),
                    json!({"message": t2_bob_msg, "chat": group, "reply_to": t2_root, "text": "bob checks in"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_bob_after_fail, "chat": group, "bot": bot, "command": Id::new(), "message": t2_bob_msg}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_bob_after_fail, "chat": group, "bot": bot, "command": Id::new(), "message": t2_bob_msg}),
                )
                .acting(bob),
            ],
            json!({}),
        )
        .await;

    // Thread 1: Bob sees STOPPED_RUN_MESSAGE_NOTE on all of Alice's stopped messages.
    let (t1_snap, mut t1_history, t1_cursors, t1_window) = {
        let (t1_snap, t1_guard) =
            neha_bot::run::load_history_snapshot(store, state, r_bob_after_stop)
                .await
                .unwrap();
        let t1_history = neha_bot::run::history_messages_from_snapshot(
            &t1_snap,
            &t1_guard,
            Some(t1_bob_msg),
            &HashMap::new(),
        );
        let t1_cursors = neha_bot::run::history_cursors_from_snapshot(&t1_snap, Some(t1_bob_msg));
        let t1_window = neha_bot::run::history_memory_window(&t1_snap, Some(t1_bob_msg));
        (t1_snap, t1_history, t1_cursors, t1_window)
    };
    let t1_ctx = neha_bot::run::load_interrupted_context(store.backend(), &t1_snap, None).await;
    neha_bot::run::apply_interrupted_context(&mut t1_history, &t1_cursors, t1_window, &t1_ctx);
    for expected in ["alice group stopped root", "EU-West", "alice group steer"] {
        assert!(
            t1_history.iter().any(|m| {
                m.content.as_deref().is_some_and(|c| {
                    c.contains(expected) && c.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
                })
            }),
            "Bob must see stopped note on Alice's '{expected}' in shared Group Thread: {t1_history:?}"
        );
    }

    // Thread 2: Bob NEVER sees Alice's failed_handoff!
    let t2_snap = {
        let (t2_snap, _t2_guard) =
            neha_bot::run::load_history_snapshot(store, state, r_bob_after_fail)
                .await
                .unwrap();
        t2_snap
    };
    let t2_ctx = neha_bot::run::load_interrupted_context(store.backend(), &t2_snap, None).await;
    assert!(
        t2_ctx.failed_handoff.is_none(),
        "Bob must NEVER receive Alice's failed_handoff in a shared Group Thread: {:?}",
        t2_ctx.failed_handoff
    );
}

#[tokio::test]
async fn interrupted_handoff_carries_unattended_origins_without_crossing_users() {
    let (space, alice, bot, _chat, initial_run) = vault_recorder_space().await;
    let bob = Id::new();
    let group = Id::new();
    let m_board = Id::new();
    let m_proc = Id::new();
    let m_anchor = Id::new();
    let m_continue = Id::new();
    let m_proc_continue = Id::new();
    let m_next = Id::new();
    let m_bob_continue = Id::new();
    let r_board = Id::new();
    let r_proc = Id::new();
    let r_continue = Id::new();
    let r_proc_continue = Id::new();
    let r_cancel_proc = Id::new();
    let r_next = Id::new();
    let r_bob_continue = Id::new();
    space
        .record(
            Id::new(),
            "handoff-setup",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": initial_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bob),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(alice),
                    json!({"group": group, "name": "Shared", "owner": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "user", "id": bob}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": alice}),
                ),
            ],
            json!({}),
        )
        .await;

    let mut board_events = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_board, "chat": group, "text": "finish the board task"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": r_board,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": m_board,
                "origin": "board_task",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_board, "chat": group, "bot": bot, "command": Id::new(), "message": m_board}),
        )
        .acting(alice),
    ];
    for step in 1..=35_u32 {
        let action = Id::new();
        let (tool, arguments) = if step == 35 {
            ("shell", json!({"command": "ls -d /data/workspaces/*"}))
        } else {
            ("read_file", json!({"path": format!("/ws/step-{step}.md")}))
        };
        board_events.push(
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(bot),
                json!({
                    "action": action,
                    "run": r_board,
                    "step": step,
                    "tool": tool,
                    "arguments": arguments,
                }),
            )
            .acting(alice),
        );
        if step != 35 {
            board_events.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": action,
                        "run": r_board,
                        "step": step,
                        "tool": tool,
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(alice),
            );
        }
    }
    board_events.extend([
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": r_board,
                "status": "failed",
                "reply": null,
                "usage": null,
                "error": "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified",
                "error_code": "interrupted",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_continue, "chat": group, "reply_to": m_board, "text": "继续"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({"run": r_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_continue}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_continue}),
        )
        .acting(alice),
    ]);
    space
        .record(Id::new(), "handoff-board", board_events, json!({}))
        .await;

    let mut proc_events = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_proc, "chat": group, "text": "process event task"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": r_proc,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": m_proc,
                "origin": "process_event",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_proc, "chat": group, "bot": bot, "command": Id::new(), "message": m_proc}),
        )
        .acting(alice),
    ];
    let proc_action = Id::new();
    proc_events.extend([
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": proc_action,
                "run": r_proc,
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "echo pending"},
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": r_proc,
                "status": "failed",
                "reply": null,
                "usage": null,
                "error": "the Space stopped before the run finished: step 1's shell action never returned and cannot be verified",
                "error_code": "interrupted",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_proc_continue, "chat": group, "reply_to": m_proc, "text": "继续"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({"run": r_proc_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_proc_continue}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_proc_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_proc_continue}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_anchor, "chat": group, "text": "human anchor"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": r_cancel_proc,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": m_anchor,
                "origin": "process_event",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_cancel_proc, "chat": group, "bot": bot, "command": Id::new(), "message": m_anchor}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": r_cancel_proc, "status": "cancelled", "reply": null, "usage": null, "error": null}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(alice),
            json!({"message": m_next, "chat": group, "reply_to": m_anchor, "text": "next request"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({"run": r_next, "chat": group, "bot": bot, "command": Id::new(), "message": m_next}),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_next, "chat": group, "bot": bot, "command": Id::new(), "message": m_next}),
        )
        .acting(alice),
    ]);
    space
        .record(Id::new(), "handoff-proc", proc_events, json!({}))
        .await;

    let bob_events = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(bob),
            json!({"message": m_bob_continue, "chat": group, "reply_to": m_board, "text": "bob says continue"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({"run": r_bob_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_bob_continue}),
        )
        .acting(bob),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": r_bob_continue, "chat": group, "bot": bot, "command": Id::new(), "message": m_bob_continue}),
        )
        .acting(bob),
    ];
    space
        .record(Id::new(), "handoff-bob", bob_events, json!({}))
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let board_snapshot = {
        let (snapshot, _guard) = neha_bot::run::load_history_snapshot(store, state, r_continue)
            .await
            .unwrap();
        snapshot
    };
    let board_ctx =
        neha_bot::run::load_interrupted_context(store.backend(), &board_snapshot, None).await;
    let (_, handoff) = board_ctx
        .failed_handoff
        .expect("a board_task interrupted run hands off to the same acting User");
    assert!(
        handoff.contains(neha_bot::run::INTERRUPTED_HANDOFF_PREFIX),
        "{handoff}"
    );
    assert!(handoff.contains("failed (interrupted)"), "{handoff}");
    assert!(handoff.contains("showing last 12"), "{handoff}");
    assert!(handoff.contains("shell (unknown)"), "{handoff}");
    assert!(
        handoff.contains(
            "Interrupted by a service restart; any trailing (unknown) action never returned"
        ),
        "{handoff}"
    );
    assert!(
        handoff.contains("inspect the current state before re-running side-effecting commands"),
        "{handoff}"
    );
    assert!(handoff.contains("never NO_REPLY"), "{handoff}");

    let proc_snapshot = {
        let (snapshot, _guard) =
            neha_bot::run::load_history_snapshot(store, state, r_proc_continue)
                .await
                .unwrap();
        snapshot
    };
    let proc_ctx =
        neha_bot::run::load_interrupted_context(store.backend(), &proc_snapshot, None).await;
    let (_, proc_handoff) = proc_ctx
        .failed_handoff
        .expect("a process_event interrupted run hands off to the same acting User");
    assert!(
        proc_handoff.contains("failed (interrupted)"),
        "{proc_handoff}"
    );
    assert!(proc_handoff.contains("shell (unknown)"), "{proc_handoff}");
    assert!(proc_handoff.contains("never NO_REPLY"), "{proc_handoff}");

    let next_snapshot = {
        let (snapshot, _guard) = neha_bot::run::load_history_snapshot(store, state, r_next)
            .await
            .unwrap();
        snapshot
    };
    let next_ctx =
        neha_bot::run::load_interrupted_context(store.backend(), &next_snapshot, None).await;
    assert!(
        next_ctx.stopped_message_seqs.is_empty(),
        "a cancelled process_event never marks its human anchor as stopped: {:?}",
        next_ctx.stopped_message_seqs
    );
    assert!(next_ctx.failed_handoff.is_none());

    let bob_snapshot = {
        let (snapshot, _guard) = neha_bot::run::load_history_snapshot(store, state, r_bob_continue)
            .await
            .unwrap();
        snapshot
    };
    let bob_ctx =
        neha_bot::run::load_interrupted_context(store.backend(), &bob_snapshot, None).await;
    assert!(
        bob_ctx.failed_handoff.is_none(),
        "Bob never inherits Alice's interrupted board_task handoff: {:?}",
        bob_ctx.failed_handoff
    );
}

#[tokio::test]
async fn compacted_history_recall_reads_only_the_summary_span_and_attaches_to_the_last_user_turn() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "recall-finish-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let old_message = Id::new();
    let old_text = "报价表最终定在 v2.3，按季度结算";
    let old_events = space
        .record_events(
            Id::new(),
            "recall-old-message",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": old_message, "chat": chat, "text": old_text}),
            )],
            json!({}),
        )
        .await;
    let old_seq = old_events[0].seq;

    let early_message = Id::new();
    let file_id = Id::new();
    let attachment_message = Id::new();
    let (early_seq, boundary_seq) = {
        let events = space
            .record_events(
                Id::new(),
                "recall-early-and-attachment",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": early_message,
                            "chat": chat,
                            "text": "内部订单 99887766 已经归档",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({
                            "file": file_id,
                            "chat": chat,
                            "name": "报价表.xlsx",
                            "media_type": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                            "size": 128,
                            "sha256": "a".repeat(64),
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": attachment_message,
                            "chat": chat,
                            "text": "",
                            "file": file_id,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        (events[0].seq, events[2].seq)
    };

    let after_message = Id::new();
    let after_events = space
        .record_events(
            Id::new(),
            "recall-after-and-compact",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": after_message,
                        "chat": chat,
                        "text": "报价表 v2.3 后来又改了一次",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "bot": bot,
                        "up_to_seq": boundary_seq,
                        "summary": "Earlier messages are summarized.",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let after_seq = after_events[0].seq;

    let current_message = Id::new();
    let new_run = Id::new();
    space
        .record(
            Id::new(),
            "recall-current-run",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": current_message,
                        "chat": chat,
                        "text": "上次那个报价表.xlsx v2.3 怎么定的？",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": new_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": new_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let (snapshot, pending, history, system_before, memory_window) = {
        let (snapshot, state_guard) = neha_bot::run::load_history_snapshot(store, state, new_run)
            .await
            .expect("the new Run snapshot loads");
        let mut pending = pending(&state_guard, bot, chat, owner);
        pending.run = new_run;
        pending.message = current_message;
        let memory_window = neha_bot::run::history_memory_window(&snapshot, Some(current_message));
        assert_eq!(
            memory_window.and_then(|window| window.summary_up_to_seq),
            Some(boundary_seq),
            "the active compaction supplies summary_up_to_seq"
        );
        let system_before = neha_bot::run::system_prompt(state, &pending);
        let history = neha_bot::run::build_history_from_snapshot(
            &snapshot,
            &state_guard,
            &pending,
            &HashMap::new(),
        );
        (snapshot, pending, history, system_before, memory_window)
    };
    let mut history = history;
    assert!(
        history
            .last()
            .is_some_and(|message| message.role == neha_loop::model::Role::User),
        "the current Message ends the pre-step history: {history:?}"
    );
    // The Run builder attaches metadata to the last User turn; recall must
    // still extract terms only from the raw Message text, so this entity never
    // becomes a search term.
    neha_bot::run::append_task_context(&mut history, Some("[Task context] 关联内部订单 99887766"));

    let window = memory_window.expect("the compacted Chat has a memory window");
    let without_summary = neha_bot::run::HistoryMemoryWindow {
        cutoff_seq: window.cutoff_seq,
        summary_up_to_seq: None,
        has_summary: false,
    };
    let recall_clock = neha::clock::ManualClock::default();
    assert!(
        neha_bot::run::recall::recall_history_hints(
            store,
            &recall_clock,
            &pending,
            &snapshot,
            Some(without_summary),
        )
        .await
        .is_none(),
        "a window without summary_up_to_seq yields no hints"
    );

    let hints = neha_bot::run::recall::recall_history_hints(
        store,
        &recall_clock,
        &pending,
        &snapshot,
        Some(window),
    )
    .await
    .expect("the compacted span yields recall hints");
    assert!(
        hints.contains(&format!("seq={}", old_seq.as_i64())),
        "the old Message before the boundary is recalled: {hints}"
    );
    assert!(
        hints.contains(&format!("seq={}", boundary_seq.as_i64())),
        "the boundary attachment Message is recalled: {hints}"
    );
    assert!(
        hints.contains("[matched attachment: 报价表.xlsx]"),
        "an attachment-only Message names the attachment: {hints}"
    );
    assert!(
        !hints.contains(&format!("seq={}", after_seq.as_i64())),
        "a Message after summary_up_to_seq is not searched: {hints}"
    );
    assert!(
        !hints.contains("后来"),
        "a Message after summary_up_to_seq is not searched: {hints}"
    );
    assert!(
        !hints.contains(&format!("seq={}", early_seq.as_i64())),
        "metadata attached to history is not a recall term: {hints}"
    );
    assert!(
        !hints.contains("99887766"),
        "metadata attached to history is not a recall term: {hints}"
    );

    let history_before = history.clone();
    let users_before = history
        .iter()
        .filter(|message| message.role == neha_loop::model::Role::User)
        .count();
    let last_user_before = history
        .iter()
        .rev()
        .find(|message| message.role == neha_loop::model::Role::User)
        .and_then(|message| message.content.clone())
        .expect("the last User turn has text");
    neha_bot::run::attach_recalled_history_hints(&mut history, &hints);
    assert_eq!(
        history.len(),
        history_before.len(),
        "recall never appends a new turn"
    );
    assert_eq!(
        history
            .iter()
            .filter(|message| message.role == neha_loop::model::Role::User)
            .count(),
        users_before,
        "recall never appends a new User turn"
    );
    assert_eq!(
        &history[..history_before.len() - 1],
        &history_before[..history_before.len() - 1],
        "every earlier turn stays byte-identical"
    );
    let last_user = history
        .iter()
        .rev()
        .find(|message| message.role == neha_loop::model::Role::User)
        .and_then(|message| message.content.as_deref())
        .expect("the last User turn stays present");
    assert_eq!(last_user, format!("{last_user_before}\n\n{hints}"));
    assert_eq!(
        neha_bot::run::system_prompt(state, &pending),
        system_before,
        "the System Prompt is never modified"
    );
}

#[tokio::test]
async fn recall_extracts_adjacent_han_filename_and_filters_common_words_in_sql() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "recall-han-finish-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let file_id = Id::new();
    let real_msg_id = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({
                "file": file_id,
                "chat": chat,
                "name": "报价表.xlsx",
                "media_type": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "size": 128,
                "sha256": "b".repeat(64),
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": real_msg_id,
                "chat": chat,
                "text": "报价表.xlsx 最终确认版本",
            }),
        ),
    ];
    // Seed 7 newer messages repeating a common phrase ("季度总结") so the
    // rarity gate filters it out (> RARE_MAX_HITS) while the adjacent Han
    // filename ("报价表.xlsx" in "上次那个报价表.xlsx怎么定的？") still recalls.
    for index in 0..7 {
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": Id::new(),
                "chat": chat,
                "text": format!("第 {index} 次讨论季度总结进度"),
            }),
        ));
    }
    let seeded = space
        .record_events(Id::new(), "recall-han-seed", drafts, json!({}))
        .await;
    let real_seq = seeded[1].seq;
    let boundary_seq = seeded.last().expect("seeded event").seq;

    let current_message = Id::new();
    let new_run = Id::new();
    space
        .record(
            Id::new(),
            "recall-han-compact-and-ask",
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "bot": bot,
                        "up_to_seq": boundary_seq,
                        "summary": "Earlier messages are summarized.",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": current_message,
                        "chat": chat,
                        "text": "上次那个报价表.xlsx怎么定的？季度总结呢？",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": new_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": new_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let (snapshot, pending, window) = {
        let (snapshot, state_guard) = neha_bot::run::load_history_snapshot(store, state, new_run)
            .await
            .expect("snapshot loads");
        let mut pending = pending(&state_guard, bot, chat, owner);
        pending.run = new_run;
        pending.message = current_message;
        let window = neha_bot::run::history_memory_window(&snapshot, Some(current_message));
        (snapshot, pending, window)
    };

    let recall_clock = neha::clock::ManualClock::default();
    let hints = neha_bot::run::recall::recall_history_hints(
        store,
        &recall_clock,
        &pending,
        &snapshot,
        window,
    )
    .await
    .expect("adjacent Han filename without spaces recalls the compacted message");
    assert!(
        hints.contains(&format!("seq={}", real_seq.as_i64())),
        "expected genuine hit seq={} in hints: {hints}",
        real_seq.as_i64()
    );
    assert!(
        !hints.contains("季度总结"),
        "common phrase exceeding RARE_MAX_HITS must not be recalled: {hints}"
    );
}

#[tokio::test]
async fn resolve_subagent_automation_derived_handles_evicted_parents_two_hop_watchers_and_group_handoffs()
 {
    let (space, owner, bot, chat, _parent) = vault_recorder_space().await;
    let store = space.plane.store.as_ref();
    let state = &space.plane.state;

    // 1. Watcher Automation parent -> Subagent hop 1 -> Subagent hop 2.
    // Watcher runs use synthetic anchor Message IDs (no MessageAdded row) and
    // do not set `origin_automation` (reserved for Schedule trust).
    let watcher_work = Id::new();
    let watcher_anchor = Id::new();
    let watcher_parent = Id::new();
    let watcher_child_1 = Id::new();
    let watcher_child_2 = Id::new();
    space
        .record(
            Id::new(),
            "watcher-subagent-chain",
            vec![
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": watcher_work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": "Watch errors",
                        "prompt": "Investigate errors",
                        "trigger": { "kind": "watch", "command": "true", "every_seconds": 600 },
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_parent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_anchor,
                        "origin": neha::record::RunOrigin::Automation,
                        "automation": watcher_work,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_parent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_anchor,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_child_1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_anchor,
                        "origin": neha::record::RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_title": "Hop 1",
                        "subagent_parent": watcher_parent,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_child_2,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_anchor,
                        "origin": neha::record::RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_title": "Hop 2",
                        "subagent_parent": watcher_child_1,
                    }),
                )
                .acting(owner),
                neha_bot::run::finish_run(
                    bot,
                    owner,
                    watcher_parent,
                    neha_record::state::RunStatus::Succeeded,
                    None,
                    neha::usage::Usage::default(),
                    None,
                    Some(true),
                    Some(true),
                    true,
                ),
            ],
            json!({}),
        )
        .await;

    // Evict the finished Watcher parent from Hot state so only SQL holds it.
    {
        let mut guard = state.write().expect("state write lock");
        guard.runs.remove(&watcher_parent);
        assert!(
            !neha_bot::run::subagent_is_automation_derived(&guard, &guard.runs[&watcher_child_1]),
            "Hot fast-path alone misses an evicted Watcher parent"
        );
        assert!(
            !neha_bot::run::subagent_is_automation_derived(&guard, &guard.runs[&watcher_child_2]),
            "Hot fast-path alone misses a 2-hop Watcher Subagent"
        );
    }

    assert!(
        neha_bot::run::resolve_subagent_automation_derived(store, state, watcher_child_1).await,
        "evicted Watcher parent must still tighten hop-1 Subagent to Automation budget"
    );
    assert!(
        neha_bot::run::resolve_subagent_automation_derived(store, state, watcher_child_2).await,
        "2-hop Watcher Subagent must still tighten to Automation budget"
    );

    // 2. Group Bot-to-Bot handoff Subagent (rooted at a User message in the
    // Group) is NOT an Automation and keeps the ordinary Subagent budget.
    let second_bot = Id::new();
    let second_computer = Id::new();
    let second_chat = Id::new();
    let group = Id::new();
    let user_root_msg = Id::new();
    let source_run = Id::new();
    let handoff_msg = Id::new();
    let handoff_command = Id::new();
    let handoff_run = Id::new();
    let handoff_subagent = Id::new();
    space
        .record(
            Id::new(),
            "group-handoff-subagent",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": second_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace-2",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": second_bot,
                        "owner": owner,
                        "name": "Helper",
                        "computer": second_computer,
                        "chat": second_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Team",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": second_bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": user_root_msg,
                        "chat": group,
                        "text": "Coordinate on this task.",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": source_run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": user_root_msg,
                        "origin": neha::record::RunOrigin::User,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": handoff_msg,
                        "chat": group,
                        "reply_to": user_root_msg,
                        "run": source_run,
                        "text": "@Helper please handle the subagent.",
                        "mentions": [second_bot],
                        "runs": [handoff_run],
                        "handoff": {
                            "root": user_root_msg,
                            "hop": 1,
                            "path": [bot, second_bot],
                            "command": handoff_command,
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(second_bot),
                    json!({
                        "run": handoff_run,
                        "chat": group,
                        "bot": second_bot,
                        "command": handoff_command,
                        "message": handoff_msg,
                        "origin": neha::record::RunOrigin::User,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(second_bot),
                    json!({
                        "run": handoff_subagent,
                        "chat": group,
                        "bot": second_bot,
                        "command": Id::new(),
                        "message": handoff_msg,
                        "origin": neha::record::RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_title": "Handoff worker",
                        "subagent_parent": handoff_run,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    assert!(
        !state.read().expect("state read").runs[&handoff_subagent].origin_attended,
        "Group Bot-to-Bot handoff Subagent is not owner-attended"
    );
    assert!(
        !neha_bot::run::resolve_subagent_automation_derived(store, state, handoff_subagent).await,
        "User-rooted Group Bot-to-Bot handoff Subagent must keep ordinary Subagent budget"
    );
}

#[tokio::test]
async fn post_run_tool_traces_include_the_finished_run() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "post-run-trace-close-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": initial_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (message, reply, run, action) = (Id::new(), Id::new(), Id::new(), Id::new());
    let events = space
        .record_events(
            Id::new(),
            "post-run-trace-corpus",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "read the file"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": message}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": Id::new(), "message": message}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/post-run.txt"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": action,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "post-run-output",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": reply, "chat": chat, "run": run, "text": "done"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded", "reply": reply, "usage": null, "error": null}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let completion_seq = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .expect("the finished Run event")
        .seq;

    let store = space.plane.store.as_ref();
    let snapshot = store
        .reader()
        .history_snapshot(
            neha_record::store::read::HistoryRequest::for_post_run_compaction(
                run,
                chat,
                None,
                false,
                bot,
                owner,
                completion_seq,
            ),
        )
        .await
        .expect("the post-run snapshot loads");
    assert!(
        neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot)
            .await
            .is_empty(),
        "the prompt loader still excludes the Run itself"
    );
    let traces = neha_bot::run::load_post_run_tool_traces(store.backend(), &snapshot).await;
    assert_eq!(
        traces.len(),
        1,
        "the post-run loader includes the finished Run"
    );
    assert_eq!(traces[0].run.id, run);
    assert_eq!(traces[0].run.actions[0].output, "post-run-output");
}

#[tokio::test]
async fn prior_tool_traces_follow_the_bot_conversation_not_the_acting_user_or_thread() {
    let (space, alice, bot, _chat, initial_run) = vault_recorder_space().await;
    let bob = Id::new();
    let bot2 = Id::new();
    let computer2 = Id::new();
    let chat2 = Id::new();
    let group = Id::new();
    let root = Id::new();
    let sibling_root = Id::new();
    let prior_anchor = Id::new();
    let current_anchor = Id::new();
    let sibling_anchor = Id::new();
    let prior_run = Id::new();
    let sibling_run = Id::new();
    let other_bot_run = Id::new();
    let current_run = Id::new();
    let (prior_action, prior_action2) = (Id::new(), Id::new());
    let sibling_action = Id::new();
    let other_bot_action = Id::new();

    space
        .record(
            Id::new(),
            "trace-setup",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": initial_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bob),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(alice),
                    json!({
                        "computer": computer2,
                        "owner": alice,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace-2",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(alice),
                    json!({
                        "bot": bot2,
                        "owner": alice,
                        "name": "Other",
                        "computer": computer2,
                        "chat": chat2,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(alice),
                    json!({"chat": chat2, "owner": alice, "bot": bot2}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(alice),
                    json!({"group": group, "name": "Shared", "owner": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "user", "id": bob}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "bot", "id": bot2}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": root, "chat": group, "text": "thread root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": sibling_root, "chat": group, "text": "sibling root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({
                        "message": prior_anchor,
                        "chat": group,
                        "text": "alice asks",
                        "reply_to": root,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({
                        "message": sibling_anchor,
                        "chat": group,
                        "text": "sibling asks",
                        "reply_to": sibling_root,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let mut events = vec![
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": prior_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": prior_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": prior_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": prior_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": prior_run,
                "step": 1,
                "content": null,
                "calls": [
                    {"call": prior_action, "tool": "read_file", "arguments": {"path": "/ws/prior.md"}},
                    {"call": prior_action2, "tool": "shell", "arguments": {"command": "ls"}},
                ],
                "usage": null,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": prior_action,
                "run": prior_run,
                "step": 1,
                "tool": "read_file",
                "arguments": {"path": "/ws/prior.md"},
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot),
            json!({
                "action": prior_action,
                "run": prior_run,
                "step": 1,
                "tool": "read_file",
                "status": "succeeded",
                "output": "prior-output",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": prior_action2,
                "run": prior_run,
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "ls"},
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot),
            json!({
                "action": prior_action2,
                "run": prior_run,
                "step": 1,
                "tool": "shell",
                "status": "failed",
                "output": "partial",
                "error": "boom",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": prior_run,
                "status": "succeeded",
                "reply": null,
                "usage": null,
                "error": null,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": sibling_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": sibling_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": sibling_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": sibling_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": sibling_action,
                "run": sibling_run,
                "step": 1,
                "tool": "read_file",
                "arguments": {"path": "/ws/sibling.md"},
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot),
            json!({
                "action": sibling_action,
                "run": sibling_run,
                "step": 1,
                "tool": "read_file",
                "status": "succeeded",
                "output": "sibling-output",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": sibling_run,
                "status": "succeeded",
                "reply": null,
                "usage": null,
                "error": null,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot2),
            json!({
                "run": other_bot_run,
                "chat": group,
                "bot": bot2,
                "command": Id::new(),
                "message": prior_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot2),
            json!({
                "run": other_bot_run,
                "chat": group,
                "bot": bot2,
                "command": Id::new(),
                "message": prior_anchor,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot2),
            json!({
                "action": other_bot_action,
                "run": other_bot_run,
                "step": 1,
                "tool": "read_file",
                "arguments": {"path": "/ws/other.md"},
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot2),
            json!({
                "action": other_bot_action,
                "run": other_bot_run,
                "step": 1,
                "tool": "read_file",
                "status": "succeeded",
                "output": "other-bot-output",
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot2),
            json!({
                "run": other_bot_run,
                "status": "succeeded",
                "reply": null,
                "usage": null,
                "error": null,
            }),
        )
        .acting(alice),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(bob),
            json!({
                "message": current_anchor,
                "chat": group,
                "text": "bob asks",
                "reply_to": root,
            }),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": current_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": current_anchor,
            }),
        )
        .acting(bob),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": current_run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": current_anchor,
            }),
        )
        .acting(bob),
    ];
    space
        .record(
            Id::new(),
            "trace-runs",
            std::mem::take(&mut events),
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, current_run)
        .await
        .unwrap();
    drop(guard);
    let traces = neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot).await;

    assert_eq!(
        traces.len(),
        1,
        "only the same Bot Conversation is replayed"
    );
    let trace = &traces[0];
    assert_eq!(trace.run.id, prior_run);
    assert_eq!(trace.run.acting, alice);
    assert_eq!(trace.run.actions.len(), 2);
    assert_eq!(trace.run.actions[0].tool, "read_file");
    assert_eq!(trace.run.actions[0].output, "prior-output");
    assert_eq!(trace.run.actions[1].tool, "shell");
    assert_eq!(
        trace.run.actions[1].status,
        neha::record::ActionStatus::Failed
    );
    assert_eq!(trace.run.actions[1].error.as_deref(), Some("boom"));
    // The real recovery path attaches the prior trace.
    let current = state
        .read()
        .expect("state read")
        .runs
        .get(&current_run)
        .cloned()
        .expect("the current run");
    let pictures = HashMap::new();
    let recovered = crate::commands::runs::recovery::prepare_recovery(
        store,
        state,
        &current,
        &McpCatalog::default(),
        &pictures,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("the recovery plan");
    let RecoveryPlan::Continue(plan) = recovered else {
        panic!("the active run continues");
    };
    assert!(
        plan.history
            .iter()
            .any(|message| !message.tool_calls.is_empty()),
        "the recovered history replays the prior tool calls"
    );
    assert!(
        plan.history.iter().any(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("prior-output"))
        }),
        "the recovered history replays the prior tool results"
    );
    let last = plan.history.last().expect("the current User turn");
    assert_eq!(last.role, neha_loop::model::Role::User);
    assert!(
        last.content
            .as_deref()
            .is_some_and(|content| content.contains("bob asks")),
        "the current User turn still ends the history"
    );
}

#[tokio::test]
async fn prior_tool_traces_skip_runs_covered_by_a_compaction_summary() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "trace-compaction-close-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (p1, m1, r1, a1) = (Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "trace-compaction-p1",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m1, "chat": chat, "text": "first"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": p1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": p1, "chat": chat, "bot": bot, "command": Id::new(), "message": m1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": p1,
                        "step": 1,
                        "content": null,
                        "calls": [{"call": a1, "tool": "read_file", "arguments": {"path": "/ws/p1.md"}}],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a1,
                        "run": p1,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/p1.md"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a1,
                        "run": p1,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "p1-output",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": r1, "chat": chat, "text": "p1 done", "run": p1}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": p1,
                        "status": "succeeded",
                        "reply": r1,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let r1_seq = space
        .plane
        .store
        .reader()
        .message_by_id(r1)
        .await
        .unwrap()
        .expect("the prior reply")
        .seq;
    space
        .record(
            Id::new(),
            "trace-compaction-summary",
            vec![
                EventDraft::new(
                    EventKind::ChatCompacted,
                    Author::Bot(bot),
                    json!({
                        "chat": chat,
                        "bot": bot,
                        "up_to_seq": r1_seq,
                        "summary": "Earlier work summarized.",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (p2, m2, r2, a2) = (Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "trace-compaction-p2",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m2, "chat": chat, "text": "second"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": p2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": p2, "chat": chat, "bot": bot, "command": Id::new(), "message": m2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": p2,
                        "step": 1,
                        "content": null,
                        "calls": [{"call": a2, "tool": "read_file", "arguments": {"path": "/ws/p2.md"}}],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": p2,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/p2.md"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": p2,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "p2-output",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": r2, "chat": chat, "text": "p2 done", "run": p2}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": p2,
                        "status": "succeeded",
                        "reply": r2,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (current_run, current_message) = (Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "trace-compaction-current",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": current_message, "chat": chat, "text": "third"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": current_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": current_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": current_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, current_run)
        .await
        .unwrap();
    drop(guard);
    let traces = neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot).await;
    assert_eq!(traces.len(), 1, "the summarized P1 trace is skipped");
    assert_eq!(traces[0].run.id, p2);

    let current = state
        .read()
        .expect("state read")
        .runs
        .get(&current_run)
        .cloned()
        .expect("the current run");
    let plan = crate::commands::runs::recovery::prepare_recovery(
        store,
        state,
        &current,
        &McpCatalog::default(),
        &HashMap::new(),
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("the recovery plan");
    let RecoveryPlan::Continue(plan) = plan else {
        panic!("the active run continues");
    };
    assert!(
        plan.history[0]
            .content
            .as_deref()
            .is_some_and(|content| content.contains("Earlier work summarized.")),
        "the summary leads the history"
    );
    assert!(
        plan.history.iter().all(|message| {
            !message
                .content
                .as_deref()
                .unwrap_or_default()
                .contains("p1-output")
        }),
        "the summarized Run's tool result is not replayed"
    );
    let trace_index = plan
        .history
        .iter()
        .position(|message| !message.tool_calls.is_empty())
        .expect("the P2 tool call");
    let reply_index = plan
        .history
        .iter()
        .position(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("p2 done"))
        })
        .expect("the P2 reply");
    assert!(
        trace_index < reply_index,
        "the P2 trace stays before its reply after the summary"
    );
    assert!(
        plan.history.iter().any(|message| {
            message.role == neha_loop::model::Role::Tool
                && message.content.as_deref() == Some("p2-output")
        }),
        "the P2 tool result is replayed"
    );
    let last = plan.history.last().expect("the current User turn");
    assert_eq!(last.role, neha_loop::model::Role::User);
    assert!(
        last.content
            .as_deref()
            .is_some_and(|content| content.contains("third"))
    );
}

#[tokio::test]
async fn prior_trace_replay_inherits_taint_and_automation_loads_no_traces() {
    let (space, owner, bot, chat, initial_run) = vault_recorder_space().await;
    space
        .record(
            Id::new(),
            "taint-trace-initial",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": initial_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                        "error": null,
                        "tainted": false,
                        "external_taint": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let (m_prior, r_prior, r_reply, a_prior, m_user, r_user, m_auto, r_auto) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    space
        .record(
            Id::new(),
            "taint-trace-runs",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m_prior, "chat": chat, "text": "prior turn"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": r_prior,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_prior,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r_prior,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_prior,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": r_prior,
                        "step": 1,
                        "content": null,
                        "calls": [{
                            "call": "call-1",
                            "tool": "read_file",
                            "arguments": {"path": "/ws/prior.md"},
                        }],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a_prior,
                        "run": r_prior,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/prior.md"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a_prior,
                        "run": r_prior,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "tainted-prior-output",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": r_reply,
                        "chat": chat,
                        "text": "prior reply",
                        "run": r_prior,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": r_prior,
                        "status": "succeeded",
                        "reply": r_reply,
                        "usage": null,
                        "error": null,
                        "tainted": true,
                        "external_taint": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m_user, "chat": chat, "text": "user follow-up"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": r_user,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_user,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r_user,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_user,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m_auto, "chat": chat, "text": "scheduled turn"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": r_auto,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_auto,
                        "origin": "automation",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": r_auto,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": m_auto,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let store = space.plane.store.as_ref();
    let state = &space.plane.state;
    let current_user = state
        .read()
        .expect("state read")
        .runs
        .get(&r_user)
        .cloned()
        .expect("the current user run");
    let recovered = crate::commands::runs::recovery::prepare_recovery(
        store,
        state,
        &current_user,
        &McpCatalog::default(),
        &HashMap::new(),
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("the recovery plan");
    let RecoveryPlan::Continue(plan) = recovered else {
        panic!("the active user run continues");
    };
    assert!(
        plan.history
            .iter()
            .any(|message| message.content.as_deref() == Some("tainted-prior-output")),
        "the prior trace is replayed"
    );
    let marked = state
        .read()
        .expect("state read")
        .runs
        .get(&r_user)
        .cloned()
        .expect("the current user run");
    assert_eq!(marked.tainted, Some(true));
    assert_ne!(marked.external_taint, Some(true));
    let taint = neha_bot::run::auto_review::run_taint(store, state, r_user).await;
    assert!(taint.tainted, "the replayed tainted trace taints the Run");
    assert!(!taint.external);

    let current_auto = state
        .read()
        .expect("state read")
        .runs
        .get(&r_auto)
        .cloned()
        .expect("the automation run");
    let snapshot_auto = {
        let (snapshot, guard) = neha_bot::run::load_history_snapshot(store, state, r_auto)
            .await
            .expect("the automation history snapshot");
        drop(guard);
        snapshot
    };
    assert!(
        neha_bot::run::load_prior_tool_traces(store.backend(), &snapshot_auto)
            .await
            .is_empty(),
        "an Automation Run must not load prior User tool traces"
    );
    let _ = crate::commands::runs::recovery::prepare_recovery(
        store,
        state,
        &current_auto,
        &McpCatalog::default(),
        &HashMap::new(),
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("the automation recovery plan");
    let auto_marked = state
        .read()
        .expect("state read")
        .runs
        .get(&r_auto)
        .cloned()
        .expect("the automation run");
    assert_eq!(auto_marked.tainted, None);
    assert_eq!(auto_marked.external_taint, None);
}
