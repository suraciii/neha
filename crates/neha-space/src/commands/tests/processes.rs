//! Privacy and control for the client-facing background-process commands.
//!
//! The rule these tests protect is narrower than Computer ownership or Space
//! administration: only the User who authorized a process may read its
//! terminal, and an owner sees another User's process only as a resource line.

use super::super::*;
use super::test_support::*;
use crate::commands::processes::{
    BackfillRequest, TranscriptSliceSource, inspect_conversation_with_source,
};
use crate::computer_link::{AccessCapabilities, Answer, HelloMetadata, ScreenDeclaration};
use futures_util::future::BoxFuture;
use neha::coding_conversation::CodingTurnStatus;
use neha::coding_transcript::CodingTranscriptSlice;
use neha::computer::CODING_TRANSCRIPT_CAPABILITY;
use neha::record::{GroupMemberRef, GroupPrincipal, GroupRole};
use neha::surface::{
    BackgroundProcessInspect, BackgroundProcessList, BackgroundProcessListResult,
    BackgroundProcessSnapshot, BackgroundProcessStop, BackgroundProcessView, CommandCall,
    MessageSend,
};
use neha_bot::process_events::{delete_launch_secrets, store_launch_secrets};
use neha_bot::process_sessions::LaunchSecrets;
use neha_computer::{
    ActionResult, HostFrame, ProcessChunk, ProcessReply, ProcessScreen, ToolOutput,
};
use neha_record_sql::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Id,
    member: Id,
    admin: Id,
    computer: Id,
    bot_owner: Id,
    bot_member: Id,
    chat_owner: Id,
    chat_member: Id,
}

impl Fixture {
    async fn open() -> Self {
        Self::open_space(TestSpace::open().await).await
    }

    async fn open_with_clock(clock: std::sync::Arc<dyn neha::clock::Clock>) -> Self {
        Self::open_space(TestSpace::builder().clock(clock).open().await).await
    }

    async fn open_space(space: TestSpace) -> Self {
        let owner = Id::new();
        let member = Id::new();
        let admin = Id::new();
        let computer = Id::new();
        let bot_owner = Id::new();
        let bot_member = Id::new();
        let chat_owner = Id::new();
        let chat_member = Id::new();
        space
            .record(
                Id::new(),
                "process-session-privacy",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Bea", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(admin),
                        json!({"display_name": "Cass", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": member,
                            "kind": "local",
                            "workspace": "/home/bea/Neha",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot_owner,
                            "owner": owner,
                            "name": "Owner bot",
                            "computer": computer,
                            "chat": chat_owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat_owner, "owner": owner, "bot": bot_owner}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(member),
                        json!({
                            "bot": bot_member,
                            "owner": member,
                            "name": "Member bot",
                            "computer": computer,
                            "chat": chat_member,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(member),
                        json!({"chat": chat_member, "owner": member, "bot": bot_member}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .plane
            .store
            .processes()
            .insert_background_process(row(
                computer,
                bot_owner,
                chat_owner,
                owner,
                "a-1",
                "owner build",
            ))
            .await
            .unwrap();
        space
            .plane
            .store
            .processes()
            .insert_background_process(row(
                computer,
                bot_member,
                chat_member,
                member,
                "b-1",
                "member dev server",
            ))
            .await
            .unwrap();
        Self {
            space,
            owner,
            member,
            admin,
            computer,
            bot_owner,
            bot_member,
            chat_owner,
            chat_member,
        }
    }

    fn account(&self, id: Id, is_admin: bool) -> Account {
        let mut account = account(is_admin);
        account.id = id;
        account
    }
}

fn row(
    computer: Id,
    bot: Id,
    chat: Id,
    acting: Id,
    session: &str,
    label: &str,
) -> BackgroundProcessRow {
    let owner_key = neha_bot::process_events::owner_key(chat, None, acting);
    BackgroundProcessRow {
        computer_id: computer,
        session_id: session.to_owned(),
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: acting,
        owner_key,
        label: label.to_owned(),
        command_summary: format!("npm run {label}"),
        cwd: "/home/ada/Neha/project".to_owned(),
        pty: true,
        notify_on_exit: true,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 0,
        status: BackgroundProcessStatus::Running,
        exit_code: None,
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_owner_sees_resource_lines_but_never_another_terminal() {
    let fixture = Fixture::open().await;
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_hello(
        fixture.computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
        HelloMetadata {
            capabilities: vec![neha::computer::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()],
            max_background_processes: Some(20),
            max_background_processes_pinned: Some(false),
            desktop_auto_install: None,
            desktop_power: None,
            ..Default::default()
        },
    );
    let context = fixture.space.context();
    let computer_owner = fixture.account(fixture.member, true);

    let listed = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    assert_eq!(
        listed.computer_background_limit,
        Some(20),
        "the list names the Computer's reported limit"
    );
    assert_eq!(
        listed.sessions.len(),
        2,
        "the owner sees both resource lines"
    );
    let authored_row = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "a-1")
        .expect("the other member's process is listed");
    assert!(!authored_row.can_inspect, "the owner never inspects it");
    assert!(authored_row.can_stop, "the owner controls its Computer");
    assert!(authored_row.chat.is_none(), "no Conversation leaks");
    assert!(
        authored_row.conversation_name.is_none(),
        "another user's Conversation name never leaks"
    );
    assert_eq!(
        authored_row.bot_name.as_deref(),
        Some("Owner bot"),
        "the Bot name is the resource line's attribution"
    );
    assert!(authored_row.command.is_none(), "no command leaks");
    assert!(authored_row.label.is_none(), "no label leaks");
    assert!(authored_row.cwd.is_none(), "no working directory leaks");
    assert!(
        authored_row.pty.is_none()
            && authored_row.watch_armed.is_none()
            && authored_row.notify_on_exit.is_none(),
        "no terminal or watch detail leaks"
    );
    let own_row = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "b-1")
        .expect("the owner's own process is listed");
    assert!(own_row.can_inspect);
    assert_eq!(own_row.chat, Some(fixture.chat_member));
    assert_eq!(own_row.bot_name.as_deref(), Some("Member bot"));
    assert_eq!(own_row.label.as_deref(), Some("member dev server"));
    assert_eq!(own_row.watch_armed, Some(false));
    assert_eq!(own_row.notify_on_exit, Some(true));

    // The author sees only their own full row, never the Computer owner's.
    let author = fixture.account(fixture.owner, false);
    let listed = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    assert_eq!(
        listed
            .sessions
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a-1"]
    );
    assert!(listed.sessions[0].can_inspect);
    assert_eq!(listed.sessions[0].chat, Some(fixture.chat_owner));

    // A third member who owns nothing here sees nothing.
    let admin = fixture.account(fixture.admin, true);
    let listed = execute(
        &context,
        &admin,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    assert!(listed.sessions.is_empty(), "a stranger sees nothing here");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_author_and_the_computer_owner_may_inspect_or_stop() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let computer_owner = fixture.account(fixture.member, true);
    let admin = fixture.account(fixture.admin, true);
    let inspect = || {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
            view: BackgroundProcessView::Screen,
        })
    };

    for account in [&computer_owner, &admin] {
        let refused = execute(&context, account, &session(), Id::new(), inspect())
            .await
            .err()
            .expect("the command is refused");
        assert_eq!(
            refused.code(),
            neha::error::ErrorCode::Forbidden,
            "the Computer owner and another member are refused: {}",
            refused.test_message()
        );
    }
    // The author passes the privacy gate; with no live Computer the read then
    // fails as an availability problem, never as a permission one.
    let unavailable = execute(&context, &author, &session(), Id::new(), inspect())
        .await
        .err()
        .expect("the command is refused");
    assert_eq!(
        unavailable.code(),
        neha::error::ErrorCode::Unavailable,
        "the author may try to inspect a disconnected Computer"
    );

    // A stranger may not stop another User's process.
    let refused = execute(
        &context,
        &admin,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .err()
    .expect("the command is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);

    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let owner_stop = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(owner_stop.result["stopped"], json!(true));
    match tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
        .await
        .expect("the Computer hears the stop")
        .expect("the link stays open")
    {
        neha_computer::HostFrame::ProcessStopScope {
            bot,
            owner_key,
            session,
        } => {
            assert_eq!(bot, fixture.bot_owner.to_string());
            assert_eq!(session, Some("a-1".to_owned()));
            assert!(
                owner_key.is_some_and(|key| key.len() == 64),
                "the stop names the process owner, never a bot-wide scope"
            );
        }
        other => panic!("expected a session-scoped stop, got {other:?}"),
    }

    // The author may stop their own process after the same link is up.
    let member_stop = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(member_stop.result["stopped"], json!(true));
}

/// A stop that never reached the Computer leaves no user-stop mark behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_stop_rolls_back_its_user_stop_mark() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let refused = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .err()
    .expect("the Computer is disconnected");
    assert_eq!(refused.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        !fixture
            .space
            .plane
            .process_sessions()
            .take_user_stopped(fixture.computer, "a-1"),
        "a stop that never reached the Computer leaves no mark"
    );
}

/// A person's stop forgets the Computer's session at once, so the exit path
/// cannot read the conversation afterwards. The stop command keeps the live
/// scrubbed turn itself, and the reader finds it on the ended row.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_keeps_the_scrubbed_conversation_the_exit_cannot_read() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    seal_launch(&fixture, "s-1", &LaunchSecrets::default()).await;
    let process = coding_row(&fixture, "s-1", BackgroundProcessStatus::Running, None).await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let live = peek_conversation(
        "s-1",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some("fix the build".to_owned()),
            replies: vec!["half done".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Running,
            live_replies_unavailable: true,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let caller = session();
    let (result, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "s-1".to_owned(),
            }),
        ),
        async {
            answer_peek(std::sync::Arc::clone(&link), &mut outgoing, live).await;
            let frame = tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
                .await
                .expect("the Computer hears the stop")
                .expect("the link stays open");
            let HostFrame::ProcessStopScope { session, .. } = frame else {
                panic!("expected a session-scoped stop, got {frame:?}");
            };
            assert_eq!(session, Some("s-1".to_owned()));
        },
    );
    assert_eq!(result.unwrap().result["stopped"], json!(true));
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "s-1".to_owned())
        .await
        .unwrap()
        .unwrap();
    let snapshot = stored
        .conversation_snapshot
        .expect("the stop keeps the conversation it ended");
    let kept: neha::coding_conversation::CodingConversationTurn =
        serde_json::from_str(&snapshot).unwrap();
    assert_eq!(
        kept.status,
        neha::coding_conversation::CodingTurnStatus::Stopped
    );
    assert_eq!(kept.error, None);
    assert!(!kept.live_replies_unavailable);
    assert_eq!(kept.replies, vec!["half done".to_owned()]);

    // The Computer's session is gone when the exit arrives; the reader still
    // answers the stopped turn from the row instead of reporting it expired.
    let scope = neha_bot::process_events::EventScope::from_deps(fixture.space.deps());
    neha_bot::process_events::handle(
        &scope,
        fixture.computer,
        neha_bot::process_events::PendingEvent::Ended(neha_computer::SessionEnded {
            bot: fixture.bot_owner.to_string(),
            run: Id::new().to_string(),
            session: "s-1".to_owned(),
            owner_key: Some(process.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("half done\n".to_owned()),
        }),
    )
    .await;
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "s-1".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the ended row answers");
    assert_eq!(
        conversation.status,
        neha::coding_conversation::CodingTurnStatus::Stopped
    );
    assert_eq!(conversation.turns[0].replies, vec!["half done".to_owned()]);
}

/// A Computer that never answers the conversation peek must not hold the
/// stop: the snapshot is best-effort, while the stop itself must still land.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_computer_still_hears_the_stop() {
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let fixture = Fixture::open_with_clock(
        std::sync::Arc::clone(&clock) as std::sync::Arc<dyn neha::clock::Clock>
    )
    .await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    seal_launch(&fixture, "s-2", &LaunchSecrets::default()).await;
    coding_row(&fixture, "s-2", BackgroundProcessStatus::Running, None).await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let caller = session();
    let before = clock.registrations();
    let (result, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "s-2".to_owned(),
            }),
        ),
        async {
            let mut saw_stop = false;
            let mut saw_peek = false;
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !saw_stop {
                let frame = tokio::time::timeout_at(deadline, outgoing.recv())
                    .await
                    .expect("the stop does not wait on the unanswered peek")
                    .expect("the link stays open");
                match frame {
                    HostFrame::ProcessPeek { .. } => {
                        saw_peek = true;
                        clock.wait_for_registrations(before + 1).await;
                        clock.advance(std::time::Duration::from_secs(3));
                    }
                    HostFrame::ProcessStopScope { session, .. } => {
                        assert_eq!(session, Some("s-2".to_owned()));
                        saw_stop = true;
                    }
                    _ => {}
                }
            }
            assert!(saw_peek, "the stop still tried to keep the conversation");
        },
    );
    assert_eq!(result.unwrap().result["stopped"], json!(true));
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "s-2".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.conversation_snapshot, None,
        "an unanswered conversation is never stored"
    );
}

/// A second stop racing the first inserts no mark, so its own failure must
/// not roll back the first stop's mark.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_failed_stop_does_not_roll_back_the_first_stops_mark() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .unwrap();
    // The row stays Running until the Computer reports the end, so a second
    // Stop still targets the same running process.
    fixture.space.plane.links.disconnect(&link);
    let refused = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .err()
    .expect("the second stop cannot reach the disconnected Computer");
    assert_eq!(refused.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        fixture
            .space
            .plane
            .process_sessions()
            .take_user_stopped(fixture.computer, "a-1"),
        "the second stop's failure must not clear the first stop's mark"
    );
}

/// A stop shares the per-session terminal gate with the reconciling end, so
/// it cannot insert its mark into an exit that was already being recorded.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_waits_for_the_terminal_gate_before_marking_the_row() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let sessions = fixture.space.plane.process_sessions();
    let gate = sessions.terminal_gate(fixture.computer, "a-1").await;
    let caller = session();
    let stop = || {
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "a-1".to_owned(),
            }),
        )
    };
    let blocked = tokio::time::timeout(std::time::Duration::from_millis(50), stop()).await;
    assert!(
        blocked.is_err(),
        "the stop waits while another path holds the terminal gate"
    );
    assert!(
        !sessions.peek_user_stopped(fixture.computer, "a-1"),
        "no stop mark is inserted before the gate opens"
    );
    let row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "a-1".to_owned())
        .await
        .unwrap()
        .expect("the fixture row stays");
    assert_eq!(row.status, BackgroundProcessStatus::Running);
    drop(gate);
    stop().await.unwrap();
    assert!(
        sessions.peek_user_stopped(fixture.computer, "a-1"),
        "the stop inserts its mark once it holds the gate"
    );
}

/// Stopping a running process through the client command makes its exit wake
/// report the user stop honestly and keep the ended row readable.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_process_exit_wake_reports_a_user_stop() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let process = wake_row(&fixture, "w-1").await;
    fixture.space.plane.process_sessions().opened_background(
        fixture.computer,
        fixture.bot_owner,
        &process.owner_key,
        "w-1",
        Some(std::sync::Arc::new(LaunchSecrets::default())),
    );
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "w-1".to_owned(),
        }),
    )
    .await
    .unwrap();
    match tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
        .await
        .expect("the Computer hears the stop")
        .expect("the link stays open")
    {
        HostFrame::ProcessStopScope { session, .. } => {
            assert_eq!(session, Some("w-1".to_owned()));
        }
        other => panic!("expected a session-scoped stop, got {other:?}"),
    }
    let scope = neha_bot::process_events::EventScope::from_deps(fixture.space.deps());
    neha_bot::process_events::handle(
        &scope,
        fixture.computer,
        neha_bot::process_events::PendingEvent::Ended(neha_computer::SessionEnded {
            bot: fixture.bot_owner.to_string(),
            run: Id::new().to_string(),
            session: "w-1".to_owned(),
            owner_key: Some(process.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("final output\n".to_owned()),
        }),
    )
    .await;
    let input = wake_input(&fixture.space, "w-1").expect("the exit wake is queued");
    assert!(
        input.contains("End: stopped directly by a user."),
        "{input}"
    );
    assert!(
        input.contains("Do not restart it unless the User asks"),
        "{input}"
    );
    assert!(
        input.contains("cannot be read with process_read"),
        "{input}"
    );
    assert!(input.contains("final output"), "{input}");
    assert!(!input.contains("SIGKILL"), "{input}");
    assert!(!input.contains("Its output is kept"), "{input}");
    assert!(
        !input.contains("read the rest with process_read"),
        "{input}"
    );
    assert!(
        !input.contains("Use process_list and process_read"),
        "{input}"
    );
    let kept = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "w-1".to_owned())
        .await
        .unwrap()
        .expect("the row stays for copying its cwd and session id");
    assert_eq!(kept.status, BackgroundProcessStatus::Exited);
}

/// A 1:1 Chat clean Schedule Automation starts its background process without
/// a stored anchor Message in `messages`; its exit wake must still queue a
/// ProcessEvent Run that preserves OwnerSchedule trust.
#[tokio::test(flavor = "multi_thread")]
async fn chat_schedule_automation_background_process_wakes_without_stored_anchor_message() {
    let fixture = Fixture::open().await;
    let work = Id::new();
    let origin_run = Id::new();
    let run_command = Id::new();
    let synthetic_message = Id::new();
    // `fixture.member` owns `fixture.computer`, `fixture.bot_member`, and
    // `fixture.chat_member`, forming a clean solo owner environment.
    fixture
        .space
        .record(
            Id::new(),
            "chat-automation-bg-wake",
            vec![
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(fixture.bot_member),
                    json!({
                        "work": work,
                        "bot": fixture.bot_member,
                        "conversation": fixture.chat_member,
                        "creator": fixture.member,
                        "name": "Nightly check",
                        "prompt": "Check origin/main",
                        "trigger": {
                            "kind": "schedule",
                            "every_seconds": 3600,
                        },
                        "time_zone": "UTC",
                    }),
                )
                .acting(fixture.member),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(fixture.bot_member),
                    json!({
                        "run": origin_run,
                        "chat": fixture.chat_member,
                        "bot": fixture.bot_member,
                        "command": run_command,
                        "message": synthetic_message,
                        "allow_silent": true,
                        "origin": "automation",
                        "automation": work,
                        "automation_instruction": "Check origin/main",
                    }),
                )
                .acting(fixture.member),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(fixture.bot_member),
                    json!({
                        "run": origin_run,
                        "chat": fixture.chat_member,
                        "bot": fixture.bot_member,
                        "command": run_command,
                        "message": synthetic_message,
                    }),
                )
                .acting(fixture.member),
            ],
            json!({}),
        )
        .await;

    let mut process = row(
        fixture.computer,
        fixture.bot_member,
        fixture.chat_member,
        fixture.member,
        "auto-1",
        "nightly audit",
    );
    process.origin_message_id = synthetic_message;
    process.origin_run_id = Some(origin_run);
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    fixture.space.plane.process_sessions().opened_background(
        fixture.computer,
        fixture.bot_member,
        &process.owner_key,
        "auto-1",
        Some(std::sync::Arc::new(LaunchSecrets::default())),
    );

    let scope = neha_bot::process_events::EventScope::from_deps(fixture.space.deps());
    neha_bot::process_events::handle(
        &scope,
        fixture.computer,
        neha_bot::process_events::PendingEvent::Ended(neha_computer::SessionEnded {
            bot: fixture.bot_member.to_string(),
            run: origin_run.to_string(),
            session: "auto-1".to_owned(),
            owner_key: Some(process.owner_key.clone()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("audit complete\n".to_owned()),
        }),
    )
    .await;

    let input = wake_input(&fixture.space, "auto-1").expect(
        "1:1 Chat Schedule Automation exit wake must queue without a stored anchor Message",
    );
    assert!(input.contains("audit complete"), "{input}");

    let wake_run_id = {
        let state = fixture.space.state.read().unwrap();
        let wake_run = state
            .runs
            .values()
            .find(|run| run.origin == neha::record::RunOrigin::ProcessEvent)
            .expect("a ProcessEvent wake Run must be started");
        assert_eq!(
            state.local_trust_tier(wake_run),
            neha_record::state::LocalTrustTier::OwnerSchedule,
            "a clean 1:1 Chat Schedule Automation wake must preserve OwnerSchedule trust"
        );
        wake_run.id
    };

    // A 2nd-hop background process started from the first ProcessEvent wake
    // Run inherits the same synthetic anchor message and must also wake with
    // OwnerSchedule trust.
    let mut second = row(
        fixture.computer,
        fixture.bot_member,
        fixture.chat_member,
        fixture.member,
        "auto-2",
        "nightly follow-up",
    );
    second.origin_message_id = synthetic_message;
    second.origin_run_id = Some(wake_run_id);
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(second.clone())
        .await
        .unwrap();
    fixture.space.plane.process_sessions().opened_background(
        fixture.computer,
        fixture.bot_member,
        &second.owner_key,
        "auto-2",
        Some(std::sync::Arc::new(LaunchSecrets::default())),
    );
    neha_bot::process_events::handle(
        &scope,
        fixture.computer,
        neha_bot::process_events::PendingEvent::Ended(neha_computer::SessionEnded {
            bot: fixture.bot_member.to_string(),
            run: wake_run_id.to_string(),
            session: "auto-2".to_owned(),
            owner_key: Some(second.owner_key.clone()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("follow-up complete\n".to_owned()),
        }),
    )
    .await;
    let second_input = wake_input(&fixture.space, "auto-2")
        .expect("2nd-hop 1:1 Chat Schedule Automation wake must queue");
    assert!(
        second_input.contains("follow-up complete"),
        "{second_input}"
    );
    {
        let state = fixture.space.state.read().unwrap();
        let second_wake = state
            .runs
            .values()
            .find(|run| {
                run.origin == neha::record::RunOrigin::ProcessEvent && run.id != wake_run_id
            })
            .expect("second ProcessEvent wake Run must be started");
        assert_eq!(
            state.local_trust_tier(second_wake),
            neha_record::state::LocalTrustTier::OwnerSchedule,
            "2nd-hop clean Schedule Automation wake must preserve OwnerSchedule trust"
        );
    }

    // A missing-anchor row without a verified Automation origin_run_id must
    // still fail closed and queue no wake.
    let mut forged = row(
        fixture.computer,
        fixture.bot_member,
        fixture.chat_member,
        fixture.member,
        "auto-forged",
        "forged wake",
    );
    forged.origin_message_id = Id::new();
    forged.origin_run_id = None;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(forged.clone())
        .await
        .unwrap();
    neha_bot::process_events::handle(
        &scope,
        fixture.computer,
        neha_bot::process_events::PendingEvent::Ended(neha_computer::SessionEnded {
            bot: fixture.bot_member.to_string(),
            run: Id::new().to_string(),
            session: "auto-forged".to_owned(),
            owner_key: Some(forged.owner_key.clone()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("should not wake\n".to_owned()),
        }),
    )
    .await;
    assert!(
        wake_input(&fixture.space, "auto-forged").is_none(),
        "a missing-anchor row without verified Automation origin must not wake"
    );
}

/// A stop that removes the session from the Computer before `ProcessEnded`
/// arrives still wakes as a user stop when calibration records the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_process_that_vanished_elsewhere_still_reports_a_user_stop() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let process = wake_row(&fixture, "w-2").await;
    fixture.space.plane.process_sessions().opened_background(
        fixture.computer,
        fixture.bot_owner,
        &process.owner_key,
        "w-2",
        Some(std::sync::Arc::new(LaunchSecrets::default())),
    );
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let _link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "w-2".to_owned(),
        }),
    )
    .await
    .unwrap();
    match tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
        .await
        .expect("the Computer hears the stop")
        .expect("the link stays open")
    {
        HostFrame::ProcessStopScope { session, .. } => {
            assert_eq!(session, Some("w-2".to_owned()));
        }
        other => panic!("expected a session-scoped stop, got {other:?}"),
    }
    // The stop removes the session before its exit frame arrives; the
    // reconnect sync or calibration sweep then records the end instead.
    fixture
        .space
        .plane
        .process_sessions()
        .background_ended(fixture.computer, "w-2");
    fixture
        .space
        .plane
        .process_sessions()
        .set_reconcile_exit_grace(std::time::Duration::from_millis(1));
    neha_bot::process_events::ended_elsewhere(
        fixture.space.deps(),
        fixture.computer,
        "w-2".to_owned(),
        "the Computer no longer holds this process",
    )
    .await;
    let input = wait_wake_input(&fixture.space, "w-2")
        .await
        .expect("the reconciling wake is queued");
    assert!(
        input.contains("End: stopped directly by a user."),
        "{input}"
    );
    assert!(
        input.contains("Do not restart it unless the User asks"),
        "{input}"
    );
    assert!(
        input.contains("cannot be read with process_read"),
        "{input}"
    );
    assert!(
        !input.contains("the Computer no longer holds this process"),
        "{input}"
    );
    assert!(!input.contains("SIGKILL"), "{input}");
    assert!(!input.contains("Its output is kept"), "{input}");
    assert!(
        !input.contains("read the rest with process_read"),
        "{input}"
    );
    assert!(
        !input.contains("Use process_list and process_read"),
        "{input}"
    );
}

/// An in-process Hosted Computer has no channel, so the stop command marks
/// the process and reaches its manager directly; the mark stays until the
/// manager reports the exit.
#[tokio::test(flavor = "multi_thread")]
async fn an_in_process_hosted_process_stop_marks_it_and_uses_its_manager() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let owner = fixture.account(fixture.owner, false);
    let process = row(
        fixture.computer,
        fixture.bot,
        fixture.group,
        fixture.owner,
        "h-1",
        "hosted build",
    );
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process)
        .await
        .unwrap();
    // The manager is the in-process Hosted Computer's session registry; no
    // channel link exists for this Computer.
    let _manager = fixture
        .space
        .plane
        .process_sessions()
        .manager(fixture.computer);
    let stopped = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
            computer: fixture.computer,
            session_id: "h-1".to_owned(),
        }),
    )
    .await
    .expect("the manager path stops without a channel link");
    assert_eq!(stopped.result["stopped"], json!(true));
    assert!(
        fixture
            .space
            .plane
            .process_sessions()
            .peek_user_stopped(fixture.computer, "h-1"),
        "the stop mark waits for the manager's synchronous exit notice"
    );
}

/// The Screen and Stream answers one fake Computer sends a peek.
fn peek_screen(content: &str) -> ProcessReply {
    ProcessReply {
        watch_id: None,
        session: "a-1".to_owned(),
        stdout: ProcessChunk::default(),
        stderr: ProcessChunk::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: true,
        screen: Some(ProcessScreen {
            columns: 80,
            rows: 24,
            cursor_row: 1,
            cursor_col: 0,
            content: content.to_owned(),
            hash: 1,
        }),
        written: 0,
        note: None,
        conversation: None,
    }
}

fn peek_stream(stdout: &str, stderr: &str) -> ProcessReply {
    ProcessReply {
        watch_id: None,
        session: "a-1".to_owned(),
        stdout: ProcessChunk {
            cursor: 0,
            next_cursor: stdout.len() as u64,
            text: stdout.to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: ProcessChunk {
            cursor: 0,
            next_cursor: stderr.len() as u64,
            text: stderr.to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        exited: false,
        exit_code: None,
        signal: None,
        pty: true,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    }
}

/// Answers one peek with a JSON `ProcessReply`.
async fn answer_peek(
    link: std::sync::Arc<crate::computer_link::ComputerLink>,
    outgoing: &mut tokio::sync::mpsc::Receiver<HostFrame>,
    reply: ProcessReply,
) {
    let text = serde_json::to_string(&reply).unwrap();
    answer_peek_with(
        link,
        outgoing,
        Answer::ActionResult {
            result: ActionResult::succeeded(ToolOutput::full(text)),
            picture: None,
            ui_preview: None,
        },
    )
    .await;
}

/// Answers one peek with any channel answer.
async fn answer_peek_with(
    link: std::sync::Arc<crate::computer_link::ComputerLink>,
    outgoing: &mut tokio::sync::mpsc::Receiver<HostFrame>,
    answer: Answer,
) {
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), outgoing.recv())
        .await
        .expect("the Space asks for the peek")
        .expect("the link stays open");
    let HostFrame::ProcessPeek { id, .. } = frame else {
        panic!("expected a process peek, got {frame:?}");
    };
    link.deliver(id, answer);
}

/// Executes one inspect while its fake Computer answers with `answer`.
#[allow(clippy::too_many_arguments)]
async fn inspect_with_answer(
    fixture: &Fixture,
    context: &CommandContext<'_>,
    author: &Account,
    caller: &crate::identity::Session,
    link: &std::sync::Arc<crate::computer_link::ComputerLink>,
    outgoing: &mut tokio::sync::mpsc::Receiver<HostFrame>,
    session: &str,
    answer: Answer,
) -> Result<Outcome, ApiError> {
    let (result, ()) = tokio::join!(
        execute(
            context,
            author,
            caller,
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: session.to_owned(),
                view: BackgroundProcessView::Stream,
            }),
        ),
        answer_peek_with(std::sync::Arc::clone(link), outgoing, answer),
    );
    result
}

/// Puts one launch's rules in the durable seal only, as a restarted Space
/// finds them.
async fn seal_launch(fixture: &Fixture, session: &str, launch: &LaunchSecrets) {
    store_launch_secrets(
        fixture.space.plane.secrets.as_ref(),
        fixture.computer,
        session,
        launch,
    )
    .await
    .unwrap();
}

/// Returns the wake text of one queued ProcessEvent Run for a session.
fn wake_input(space: &TestSpace, session: &str) -> Option<String> {
    let marker = format!("[background process {session}]");
    let state = space.state.read().unwrap();
    state
        .runs
        .values()
        .find(|run| {
            run.origin == neha::record::RunOrigin::ProcessEvent
                && run
                    .input
                    .as_deref()
                    .is_some_and(|input| input.lines().next() == Some(marker.as_str()))
        })
        .and_then(|run| run.input.clone())
}

/// Waits for the reconciling wake, which sleeps its grace before appending.
async fn wait_wake_input(space: &TestSpace, session: &str) -> Option<String> {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(5);
    loop {
        if let Some(input) = wake_input(space, session) {
            return Some(input);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::task::yield_now().await;
    }
}

/// Adds one background row in the Fixture's owner Chat with an anchor Message
/// so its exit can wake a Run.
async fn wake_row(fixture: &Fixture, session: &str) -> BackgroundProcessRow {
    let message = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            &format!("process-wake-{session}"),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(fixture.owner),
                json!({"message": message, "chat": fixture.chat_owner, "text": "run it"}),
            )],
            json!({}),
        )
        .await;
    let mut process = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        session,
        "owner wake build",
    );
    process.origin_message_id = message;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    process
}

/// Inserts one extra background row in the Fixture's owner Chat.
async fn background_row(
    fixture: &Fixture,
    session: &str,
    status: BackgroundProcessStatus,
) -> BackgroundProcessRow {
    let mut process = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        session,
        "inspect build",
    );
    process.status = status;
    process.exited_at = (status == BackgroundProcessStatus::Exited).then_some(1_700_000_000_000);
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    process
}

/// A terminal inspect loads the session's launch rules, scrubs both its
/// screen and its streams, and withholds the output once the rules cannot be
/// loaded.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_inspect_scrubs_launch_secrets_and_withholds_when_they_are_lost() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let long = "vault-long-secret-0123456789";
    // A short value would be escaped by `serde_json` before a serialized
    // scrub; the raw answer must be scrubbed first.
    let short = "s\"x";
    let token = "bot-token-value-abcdef";
    let launch = LaunchSecrets {
        token: Some(token.into()),
        values: vec![long.into(), short.into()],
    };
    seal_launch(&fixture, "a-1", &launch).await;
    // The in-memory cache is the first authority; this registration proves a
    // live Space scrubs from it without another unseal.
    fixture.space.plane.process_sessions().opened_background(
        fixture.computer,
        fixture.bot_owner,
        &row(
            fixture.computer,
            fixture.bot_owner,
            fixture.chat_owner,
            fixture.owner,
            "a-1",
            "owner build",
        )
        .owner_key,
        "a-1",
        Some(std::sync::Arc::new(launch.clone())),
    );

    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let screen = format!("{long}\n{short}\n{token}\n");
    let session_id = session();
    let (result, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &session_id,
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "a-1".to_owned(),
                view: BackgroundProcessView::Screen,
            }),
        ),
        answer_peek(
            std::sync::Arc::clone(&link),
            &mut outgoing,
            peek_screen(&screen),
        ),
    );
    let snapshot: BackgroundProcessSnapshot =
        serde_json::from_value(result.unwrap().result).unwrap();
    let rendered = snapshot.screen.expect("a screen answer").content;
    assert!(rendered.contains("[redacted]"), "{rendered}");
    for secret in [long, short, token] {
        assert!(
            !rendered.contains(secret),
            "the screen carries {secret:?}: {rendered:?}"
        );
    }

    // A restart forgets the cache; the inspect still answers through the
    // sealed rules. Both streams are scrubbed.
    fixture
        .space
        .plane
        .process_sessions()
        .forget_background(fixture.computer, "a-1");
    let stdout = format!("building with {long}\n");
    let stderr = format!("fatal: {short} rejected\n");
    let (result, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &session_id,
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "a-1".to_owned(),
                view: BackgroundProcessView::Stream,
            }),
        ),
        answer_peek(
            std::sync::Arc::clone(&link),
            &mut outgoing,
            peek_stream(&stdout, &stderr),
        ),
    );
    let snapshot: BackgroundProcessSnapshot =
        serde_json::from_value(result.unwrap().result).unwrap();
    let stream = snapshot.stream.expect("a stream answer");
    for secret in [long, short, token] {
        assert!(
            !stream.text.contains(secret),
            "the stream carries {secret:?}: {:?}",
            stream.text
        );
    }
    assert!(
        stream.text.contains("building with [redacted]")
            && stream.text.contains("fatal: [redacted] rejected"),
        "both streams are scrubbed: {:?}",
        stream.text
    );
    assert!(
        stream.text.contains("[stdout]") && stream.text.contains("[stderr]"),
        "the answer keeps the two streams distinguishable: {:?}",
        stream.text
    );

    // With the sealed rules gone, the Space cannot prove the output is clean:
    // it must refuse instead of answering the raw terminal.
    delete_launch_secrets(
        fixture.space.plane.secrets.as_ref(),
        fixture.computer,
        "a-1",
    )
    .await;
    fixture
        .space
        .plane
        .process_sessions()
        .forget_background(fixture.computer, "a-1");
    let refused = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
            view: BackgroundProcessView::Stream,
        }),
    )
    .await
    .err()
    .expect("a session without launch rules is withheld");
    assert_eq!(refused.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        refused.test_message().contains("withheld"),
        "the refusal names the withholding: {}",
        refused.test_message()
    );
}

/// An ended process whose Computer no longer holds its session is NotFound; a
/// running process with no session stays Unavailable.
#[tokio::test(flavor = "multi_thread")]
async fn inspect_maps_only_an_ended_process_without_its_session_to_not_found() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    for (session, status) in [
        ("e-1", BackgroundProcessStatus::Exited),
        ("r-1", BackgroundProcessStatus::Running),
    ] {
        background_row(&fixture, session, status).await;
        seal_launch(&fixture, session, &LaunchSecrets::default()).await;
    }
    // The manager is the Computer this Space runs itself; it holds no session
    // for either row, exactly as after the process was removed.
    let _manager = fixture
        .space
        .plane
        .process_sessions()
        .manager(fixture.computer);
    let inspect = |session: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session.to_owned(),
            view: BackgroundProcessView::Stream,
        })
    };
    let gone = execute(&context, &author, &session(), Id::new(), inspect("e-1"))
        .await
        .err()
        .expect("the ended process no longer has a session");
    assert_eq!(gone.code(), neha::error::ErrorCode::NotFound);
    assert_eq!(
        gone.test_message(),
        "this background process has ended and its output is no longer retained"
    );
    let running = execute(&context, &author, &session(), Id::new(), inspect("r-1"))
        .await
        .err()
        .expect("a running process still has no session");
    assert_eq!(running.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        running
            .test_message()
            .contains("this Computer has no session"),
        "the running row keeps the Computer's refusal: {}",
        running.test_message()
    );
}

/// Only a Computer's own no-session failure on an ended row becomes NotFound;
/// offline Computers, unreadable launch rules, disconnects, and other refusals
/// stay Unavailable.
#[tokio::test(flavor = "multi_thread")]
async fn inspect_keeps_other_unavailability() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let caller = session();
    for session in ["e-offline", "e-nosecret", "e-1", "e-2", "e-3", "e-4", "e-5"] {
        let status = if session == "e-5" {
            BackgroundProcessStatus::Running
        } else {
            BackgroundProcessStatus::Exited
        };
        background_row(&fixture, session, status).await;
        if session != "e-nosecret" {
            seal_launch(&fixture, session, &LaunchSecrets::default()).await;
        }
    }
    let inspect = |session: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session.to_owned(),
            view: BackgroundProcessView::Stream,
        })
    };
    let offline = execute(&context, &author, &caller, Id::new(), inspect("e-offline"))
        .await
        .err()
        .expect("an offline Computer cannot answer");
    assert_eq!(offline.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        offline.test_message().contains("disconnected"),
        "the offline refusal names the Computer: {}",
        offline.test_message()
    );

    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let withheld = execute(&context, &author, &caller, Id::new(), inspect("e-nosecret"))
        .await
        .err()
        .expect("launch rules that cannot be read withhold the output");
    assert_eq!(withheld.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        withheld.test_message().contains("withheld"),
        "a missing launch rule stays Unavailable: {}",
        withheld.test_message()
    );

    for (session, answer) in [
        (
            "e-1",
            Answer::Failed(
                "this Computer has no session \"e-1\"; it may have ended or the Computer reconnected"
                    .to_owned(),
            ),
        ),
        ("e-2", Answer::Failed("this Computer has no such session".to_owned())),
    ] {
        let gone = inspect_with_answer(
            &fixture,
            &context,
            &author,
            &caller,
            &link,
            &mut outgoing,
            session,
            answer,
        )
        .await
        .err()
        .expect("the ended process's session is gone");
        assert_eq!(
            gone.code(),
            neha::error::ErrorCode::NotFound,
            "{session}: {}",
            gone.test_message()
        );
        assert_eq!(
            gone.test_message(),
            "this background process has ended and its output is no longer retained"
        );
    }

    let other_refusal = inspect_with_answer(
        &fixture,
        &context,
        &author,
        &caller,
        &link,
        &mut outgoing,
        "e-3",
        Answer::Failed(
            "session \"e-3\" belongs to another background owner, so this Computer will not use it"
                .to_owned(),
        ),
    )
    .await
    .err()
    .expect("an owner mismatch is not a missing session");
    assert_eq!(other_refusal.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        other_refusal
            .test_message()
            .contains("could not read the process output"),
        "the Computer's refusal keeps its shape: {}",
        other_refusal.test_message()
    );

    let disconnected = inspect_with_answer(
        &fixture,
        &context,
        &author,
        &caller,
        &link,
        &mut outgoing,
        "e-4",
        Answer::Gone("the Computer disconnected".to_owned()),
    )
    .await
    .err()
    .expect("a disconnected answer is not a missing session");
    assert_eq!(disconnected.code(), neha::error::ErrorCode::Unavailable);

    let running = inspect_with_answer(
        &fixture,
        &context,
        &author,
        &caller,
        &link,
        &mut outgoing,
        "e-5",
        Answer::Failed(
            "this Computer has no session \"e-5\"; it may have ended or the Computer reconnected"
                .to_owned(),
        ),
    )
    .await
    .err()
    .expect("a running process with no session is not NotFound");
    assert_eq!(running.code(), neha::error::ErrorCode::Unavailable);
    assert!(
        running
            .test_message()
            .contains("this Computer has no session"),
        "the running row keeps the Computer's refusal: {}",
        running.test_message()
    );
}

/// A pipe session has no terminal: an explicit Screen read names the view that
/// works instead of reporting an availability problem.
#[tokio::test(flavor = "multi_thread")]
async fn a_screen_inspect_of_a_pipe_session_names_the_stream_view() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let mut pipe = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "a-pipe",
        "piped build",
    );
    pipe.pty = false;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(pipe)
        .await
        .unwrap();
    let refused = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "a-pipe".to_owned(),
            view: BackgroundProcessView::Screen,
        }),
    )
    .await
    .err()
    .expect("a pipe session has no screen");
    assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        refused.test_message().contains("--stream"),
        "the refusal names the flag: {}",
        refused.test_message()
    );
}

/// One Group with an Owner, a Post member, and a Bot, for the cascade tests.
struct GroupFixture {
    space: TestSpace,
    owner: Id,
    member: Id,
    bot: Id,
    computer: Id,
    group: Id,
}

impl GroupFixture {
    fn account(&self, id: Id, is_admin: bool) -> Account {
        let mut account = account(is_admin);
        account.id = id;
        account
    }
}

async fn open_group() -> GroupFixture {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    space
        .record(
            Id::new(),
            "group-process-cascade",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bea", "is_admin": false}),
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
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Builders"}),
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
            ],
            json!({}),
        )
        .await;
    GroupFixture {
        space,
        owner,
        member,
        bot,
        computer,
        group,
    }
}

/// A background process in a Group, with its sealed launch rules.
async fn group_process(fixture: &GroupFixture, acting: Id, session: &str) -> BackgroundProcessRow {
    let mut process = row(
        fixture.computer,
        fixture.bot,
        fixture.group,
        acting,
        session,
        "group build",
    );
    process.owner_key = neha_bot::process_events::owner_key(fixture.group, None, acting);
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    store_launch_secrets(
        fixture.space.plane.secrets.as_ref(),
        fixture.computer,
        session,
        &LaunchSecrets::default(),
    )
    .await
    .unwrap();
    process
}

/// Removing a Group member ends that member's background processes in the
/// Group; deleting the Group ends every remaining one. The other User's
/// process and sealed rules survive the first step.
#[tokio::test(flavor = "multi_thread")]
async fn group_removal_and_deletion_end_the_members_background_processes() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let owner = fixture.account(fixture.owner, false);
    let member_process = group_process(&fixture, fixture.member, "m-bg").await;
    let owner_process = group_process(&fixture, fixture.owner, "o-bg").await;

    execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User { id: fixture.member },
        },
    )
    .await
    .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, member_process.session_id.clone())
            .await
            .unwrap()
            .is_none(),
        "the removed member's process row is gone"
    );
    assert!(
        neha_bot::process_events::load_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            &member_process.session_id,
        )
        .await
        .is_none(),
        "its sealed launch rules are gone"
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, owner_process.session_id.clone())
            .await
            .unwrap()
            .is_some(),
        "another member's process keeps running"
    );
    assert!(
        neha_bot::process_events::load_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            &owner_process.session_id,
        )
        .await
        .is_some(),
        "and keeps its sealed launch rules"
    );

    execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::GroupDelete {
            group: fixture.group,
        },
    )
    .await
    .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, owner_process.session_id.clone())
            .await
            .unwrap()
            .is_none(),
        "deleting the Group removes the remaining process"
    );
    assert!(
        neha_bot::process_events::load_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            &owner_process.session_id,
        )
        .await
        .is_none(),
        "and its sealed launch rules"
    );
}

/// Removing an explicit member Grant must not end a process when the Group's
/// Everyone Grant still gives that User Post: the effective authority did not
/// fall.
#[tokio::test]
async fn removing_an_explicit_member_keeps_a_process_under_everyone_post() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    fixture
        .space
        .record(
            Id::new(),
            "group-everyone-post",
            vec![EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(fixture.owner),
                json!({
                    "group": fixture.group,
                    "principal": {"kind": "everyone"},
                    "role": "post",
                }),
            )],
            json!({}),
        )
        .await;
    let process = group_process(&fixture, fixture.member, "m-bg-everyone").await;
    execute(
        &context,
        &fixture.account(fixture.owner, false),
        &session(),
        Id::new(),
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User { id: fixture.member },
        },
    )
    .await
    .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, process.session_id.clone())
            .await
            .unwrap()
            .is_some(),
        "Everyone Post keeps the removed explicit member's process reachable"
    );
}

/// Revoking an explicit Board Member Grant must not end a process when the
/// Board's Everyone Grant still gives that User Post.
#[tokio::test(flavor = "multi_thread")]
async fn revoking_an_explicit_board_grant_keeps_a_process_under_everyone_post() {
    let space = TestSpace::open().await;
    let (owner, member, bot, computer, chat, board) = (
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
            "board-everyone-post",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bea", "is_admin": false}),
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
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board, "owner": owner, "name": "Work",
                        "standalone": true, "claimants": [bot], "tags": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "everyone"},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "user", "id": member},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let mut process = row(computer, bot, board, member, "b-bg", "board build");
    process.owner_key = neha_bot::process_events::owner_key(board, None, member);
    space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    store_launch_secrets(
        space.plane.secrets.as_ref(),
        computer,
        "b-bg",
        &LaunchSecrets::default(),
    )
    .await
    .unwrap();
    let mut owner_account = account(false);
    owner_account.id = owner;
    execute(
        &space.context(),
        &owner_account,
        &session(),
        Id::new(),
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::User { id: member },
        },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .store
            .processes()
            .background_process(computer, "b-bg".to_owned())
            .await
            .unwrap()
            .is_some(),
        "Everyone Post keeps the revoked explicit member's process reachable"
    );
    // Lowering Everyone to Read removes the last Post path for the User; the
    // process and its sealed rules go with it.
    execute(
        &space.context(),
        &owner_account,
        &session(),
        Id::new(),
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::Everyone,
            role: GroupRole::Read,
        },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .store
            .processes()
            .background_process(computer, "b-bg".to_owned())
            .await
            .unwrap()
            .is_none(),
        "everyone downgraded to Read ends the process with no explicit Post path"
    );
}

/// Lowering a Group member to Read ends the background processes their Post
/// Grant had allowed; the Owner and another Post holder keep theirs.
#[tokio::test]
async fn lowering_a_group_member_to_read_ends_their_background_process() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let member_process = group_process(&fixture, fixture.member, "m-bg-read").await;
    let owner_process = group_process(&fixture, fixture.owner, "o-bg-read").await;
    execute(
        &context,
        &fixture.account(fixture.owner, false),
        &session(),
        Id::new(),
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: GroupPrincipal::User { id: fixture.member },
            role: GroupRole::Read,
        },
    )
    .await
    .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, member_process.session_id.clone())
            .await
            .unwrap()
            .is_none(),
        "the downgraded member's process is gone"
    );
    assert!(
        neha_bot::process_events::load_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            &member_process.session_id,
        )
        .await
        .is_none(),
        "and its sealed launch rules are gone"
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, owner_process.session_id.clone())
            .await
            .unwrap()
            .is_some(),
        "the Owner's process stays"
    );
}

/// Lowering the Everyone Grant to Read ends every process that no longer has
/// an explicit Post path, while an explicit Post holder survives.
#[tokio::test]
async fn lowering_everyone_to_read_ends_only_the_users_without_post() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let member_process = group_process(&fixture, fixture.member, "m-bg-everyone-read").await;
    let owner_process = group_process(&fixture, fixture.owner, "o-bg-everyone-read").await;
    let other = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "group-everyone-other",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(other),
                json!({"display_name": "Cy", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let other_process = {
        let mut process = row(
            fixture.computer,
            fixture.bot,
            fixture.group,
            other,
            "x-bg-everyone-read",
            "other build",
        );
        process.owner_key = neha_bot::process_events::owner_key(fixture.group, None, other);
        fixture
            .space
            .plane
            .store
            .processes()
            .insert_background_process(process.clone())
            .await
            .unwrap();
        store_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            "x-bg-everyone-read",
            &LaunchSecrets::default(),
        )
        .await
        .unwrap();
        process
    };
    fixture
        .space
        .record(
            Id::new(),
            "group-everyone-downgrade",
            vec![EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(fixture.owner),
                json!({
                    "group": fixture.group,
                    "principal": {"kind": "everyone"},
                    "role": "post",
                }),
            )],
            json!({}),
        )
        .await;
    // The member's explicit Post Grant is still there, so keep its process.
    execute(
        &context,
        &fixture.account(fixture.owner, false),
        &session(),
        Id::new(),
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: GroupPrincipal::Everyone,
            role: GroupRole::Read,
        },
    )
    .await
    .unwrap();
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, member_process.session_id.clone())
            .await
            .unwrap()
            .is_some(),
        "an explicit Post holder keeps their process when Everyone drops to Read"
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, owner_process.session_id.clone())
            .await
            .unwrap()
            .is_some(),
        "the Owner keeps theirs"
    );
    assert!(
        fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, other_process.session_id.clone())
            .await
            .unwrap()
            .is_none(),
        "a User who only had Post through Everyone loses their process"
    );
    assert!(
        neha_bot::process_events::load_launch_secrets(
            fixture.space.plane.secrets.as_ref(),
            fixture.computer,
            &other_process.session_id,
        )
        .await
        .is_none(),
        "and their sealed launch rules"
    );
}

/// A human Group Message that names no Bot still answers a process loop: the
/// wake budget resets at commit time, not when a Run happens to start.
#[tokio::test(flavor = "multi_thread")]
async fn an_unmentioned_group_message_resets_the_wake_budget() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let member = fixture.account(fixture.member, false);
    let mut process = group_process(&fixture, fixture.member, "m-bg").await;
    process.consecutive_auto_wakes = neha_bot::run::process_wake::MAX_PROCESS_AUTO_WAKES;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    execute(
        &context,
        &member,
        &session(),
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: fixture.group,
            text: "carry on".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .unwrap();
    let after = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, process.session_id)
        .await
        .unwrap()
        .expect("the process row stays");
    assert_eq!(
        after.consecutive_auto_wakes, 0,
        "the human Message starts a fresh budget"
    );
}

/// A Scripted Computer that answers one conversation peek with a turn.
fn peek_conversation(
    session: &str,
    turn: neha::coding_conversation::CodingConversationTurn,
) -> ProcessReply {
    ProcessReply {
        watch_id: None,
        session: session.to_owned(),
        stdout: ProcessChunk::default(),
        stderr: ProcessChunk::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: Some(turn),
    }
}

/// Executes one conversation inspect, answering a live Computer's peek.
async fn inspect_conversation_with_answer(
    fixture: &Fixture,
    context: &CommandContext<'_>,
    author: &Account,
    link: &std::sync::Arc<crate::computer_link::ComputerLink>,
    outgoing: &mut tokio::sync::mpsc::Receiver<HostFrame>,
    session_id: &str,
    reply: ProcessReply,
) -> Result<Outcome, ApiError> {
    let caller = session();
    let (result, ()) = tokio::join!(
        execute(
            context,
            author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: session_id.to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        ),
        answer_peek(std::sync::Arc::clone(link), outgoing, reply),
    );
    result
}

/// Builds one Coding Agent row in the fixture's owner Chat.
fn coding_value(
    fixture: &Fixture,
    session: &str,
    status: BackgroundProcessStatus,
    agent_session_id: Option<&str>,
) -> BackgroundProcessRow {
    let mut process = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        session,
        "coding build",
    );
    process.command_summary = "claude -p --output-format stream-json 'fix the build'".to_owned();
    process.agent_tool = Some("claude".to_owned());
    process.agent_session_id = agent_session_id.map(str::to_owned);
    process.status = status;
    process.exited_at = (status == BackgroundProcessStatus::Exited).then_some(1_700_000_000_000);
    process.cwd = "/home/ada/Neha/project".to_owned();
    process
}

/// Inserts one Background Process row and returns it.
async fn insert_row(fixture: &Fixture, process: BackgroundProcessRow) -> BackgroundProcessRow {
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process.clone())
        .await
        .unwrap();
    process
}

/// Inserts one Coding Agent row in the fixture's owner Chat.
async fn coding_row(
    fixture: &Fixture,
    session: &str,
    status: BackgroundProcessStatus,
    agent_session_id: Option<&str>,
) -> BackgroundProcessRow {
    insert_row(
        fixture,
        coding_value(fixture, session, status, agent_session_id),
    )
    .await
}

/// A stored snapshot for one turn with the given replies.
fn snapshot_for(replies: &[&str], status: neha::coding_conversation::CodingTurnStatus) -> String {
    let turn = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        prompt: Some("fix the build".to_owned()),
        replies: replies.iter().map(|reply| (*reply).to_owned()).collect(),
        status,
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    serde_json::to_string(&turn).unwrap()
}

/// A stored snapshot with an explicit prompt and replies.
fn snapshot_with(prompt: Option<&str>, replies: &[&str], status: CodingTurnStatus) -> String {
    let turn = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        prompt: prompt.map(str::to_owned),
        replies: replies.iter().map(|reply| (*reply).to_owned()).collect(),
        status,
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    serde_json::to_string(&turn).unwrap()
}

/// A stored snapshot with an explicit status and error.
fn snapshot_with_state(status: CodingTurnStatus, error: Option<&str>) -> String {
    let turn = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        status,
        error: error.map(str::to_owned),
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    serde_json::to_string(&turn).unwrap()
}

/// Builds one ended Coding Agent row with an explicit label, time span, and
/// stored snapshot.
fn timed_turn(
    fixture: &Fixture,
    session: &str,
    label: &str,
    created_at: i64,
    exited_at: i64,
    snapshot: String,
) -> BackgroundProcessRow {
    let mut row = coding_value(
        fixture,
        session,
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    );
    row.label = label.to_owned();
    row.created_at = created_at;
    row.updated_at = exited_at;
    row.exited_at = Some(exited_at);
    row.conversation_snapshot = Some(snapshot);
    row
}

/// A scripted transcript-slice source for the Space backfill orchestration seam.
struct ScriptedSlices {
    available: bool,
    slices: Mutex<HashMap<String, CodingTranscriptSlice>>,
    requests: Mutex<Vec<(String, Timestamp, Timestamp)>>,
}

impl ScriptedSlices {
    fn new(available: bool, slices: Vec<(&str, CodingTranscriptSlice)>) -> Self {
        Self {
            available,
            slices: Mutex::new(
                slices
                    .into_iter()
                    .map(|(session, slice)| (session.to_owned(), slice))
                    .collect(),
            ),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<(String, Timestamp, Timestamp)> {
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl TranscriptSliceSource for ScriptedSlices {
    fn available(&self, _context: &ComputersEnv<'_>, _computer: Id) -> bool {
        self.available
    }

    fn read_slice<'a>(
        &'a self,
        _context: &'a ComputersEnv<'_>,
        request: BackfillRequest<'a>,
    ) -> BoxFuture<'a, Option<CodingTranscriptSlice>> {
        Box::pin(async move {
            self.requests
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push((
                    request.row.session_id.clone(),
                    request.started_at,
                    request.ended_at,
                ));
            self.slices
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&request.row.session_id)
                .cloned()
        })
    }
}

/// Builds one ended Coding Agent turn at an explicit start time with a trusted
/// exit instant when given, and a completed snapshot.
fn ended_value(
    fixture: &Fixture,
    session: &str,
    at: i64,
    exited_at: Option<i64>,
) -> BackgroundProcessRow {
    let mut turn = coding_value(
        fixture,
        session,
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    );
    turn.created_at = at;
    turn.updated_at = at;
    turn.exited_at = exited_at;
    turn.conversation_snapshot = Some(snapshot_for(
        &[session],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    turn
}

/// Inserts one ended Coding Agent turn at an explicit start time with a
/// trusted exit instant when given, and a completed snapshot.
async fn ended_turn(
    fixture: &Fixture,
    session: &str,
    at: i64,
    exited_at: Option<i64>,
) -> BackgroundProcessRow {
    insert_row(fixture, ended_value(fixture, session, at, exited_at)).await
}

/// The list exposes the recognized agent and its session id on an inspectable
/// row, and never on a resource line.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_row_exposes_the_agent_and_session_only_when_inspectable() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    coding_row(
        &fixture,
        "c-1",
        BackgroundProcessStatus::Running,
        Some("session-7"),
    )
    .await;
    // "b-1" is the Computer owner's process with no explicit session id; the
    // recognized command line still names the agent.
    let mut other = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "c-2",
        "pipe build",
    );
    other.command_summary = "env FOO=1 npx codex exec 'ship it'".to_owned();
    other.agent_session_id = None;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(other)
        .await
        .unwrap();

    let author = fixture.account(fixture.owner, false);
    let listed = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    let first = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "c-1")
        .expect("the owner's coding row is listed");
    assert_eq!(
        first.agent_tool,
        Some(neha::coding_conversation::CodingAgentKind::Claude)
    );
    assert_eq!(first.agent_session_id.as_deref(), Some("session-7"));
    let detected = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "c-2")
        .expect("the second coding row is listed");
    assert_eq!(
        detected.agent_tool,
        Some(neha::coding_conversation::CodingAgentKind::Codex),
        "the recorded command line still recognizes a wrapped agent"
    );
    assert_eq!(detected.agent_session_id, None);

    // The Computer's owner sees a resource line for the same rows: no agent,
    // no session, no Conversation text.
    let computer_owner = fixture.account(fixture.member, true);
    let listed = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    for item in listed.sessions.iter().filter(|item| !item.can_inspect) {
        assert_eq!(item.agent_tool, None, "a resource line names no agent");
        assert_eq!(
            item.agent_session_id, None,
            "a resource line names no session"
        );
    }
}

/// The list exposes the origin Message and a trusted end time only on an
/// inspectable row; running rows and rows without a recorded exit carry no end
/// time, and a resource line carries neither field at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_row_exposes_the_origin_and_end_only_when_inspectable() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let origin = Id::new();
    let mut ended = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "o-ended",
        "coding ended",
    );
    ended.origin_message_id = origin;
    ended.status = BackgroundProcessStatus::Exited;
    ended.exited_at = Some(1_700_000_000_500);
    insert_row(&fixture, ended).await;
    let running = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "o-running",
        "coding running",
    );
    let running_origin = running.origin_message_id;
    insert_row(&fixture, running).await;
    let mut unrecorded = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "o-unrecorded",
        "coding unrecorded",
    );
    let unrecorded_origin = unrecorded.origin_message_id;
    unrecorded.status = BackgroundProcessStatus::Exited;
    unrecorded.exited_at = None;
    insert_row(&fixture, unrecorded).await;

    let author = fixture.account(fixture.owner, false);
    let listed = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: BackgroundProcessListResult = serde_json::from_value(listed.result).unwrap();
    let ended_item = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "o-ended")
        .expect("the ended row is listed");
    assert_eq!(ended_item.origin_message, Some(origin));
    assert_eq!(
        ended_item.ended_at.map(|value| value.as_microseconds()),
        Some(1_700_000_000_500_000),
        "the trusted exit time reaches the wire in microseconds"
    );
    let running_item = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "o-running")
        .expect("the running row is listed");
    assert_eq!(running_item.origin_message, Some(running_origin));
    assert_eq!(running_item.ended_at, None, "a running row has no end time");
    let unrecorded_item = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "o-unrecorded")
        .expect("the row without an exit time is listed");
    assert_eq!(unrecorded_item.origin_message, Some(unrecorded_origin));
    assert_eq!(
        unrecorded_item.ended_at, None,
        "an exit without a recorded instant has no end time"
    );

    // The Computer's owner sees resource lines: the two facts are absent from
    // the wire, not present as empty values.
    let computer_owner = fixture.account(fixture.member, true);
    let listed = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let sessions = listed.result["sessions"]
        .as_array()
        .expect("the list carries its sessions");
    for session_id in ["o-ended", "o-running", "o-unrecorded"] {
        let item = sessions
            .iter()
            .find(|item| item["session_id"] == session_id)
            .expect("the owner sees the resource line");
        assert_eq!(item["can_inspect"], json!(false));
        assert!(
            item.get("origin_message").is_none(),
            "a resource line omits the origin Message: {item}"
        );
        assert!(
            item.get("ended_at").is_none(),
            "a resource line omits the end time: {item}"
        );
    }
}

/// An ended row answers its stored, re-scrubbed snapshot after its Computer
/// released the session; without a snapshot the same read is NotFound.
#[tokio::test(flavor = "multi_thread")]
async fn an_ended_conversation_reads_its_snapshot_after_the_session_is_released() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let mut with_snapshot = coding_row(
        &fixture,
        "e-conv",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    with_snapshot.conversation_snapshot = Some(snapshot_for(
        &["The build is fixed."],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(with_snapshot)
        .await
        .unwrap();
    coding_row(
        &fixture,
        "e-gone",
        BackgroundProcessStatus::Exited,
        Some("session-8"),
    )
    .await;
    // The in-process manager holds neither session, exactly as after the
    // Computer released both; the snapshot answers one, the other is gone.
    let _manager = fixture
        .space
        .plane
        .process_sessions()
        .manager(fixture.computer);
    // Neither row has launch rules; the snapshot path needs only current keys
    // and the fallback path fails closed.
    let inspect = |session: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("e-conv"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("an ended row answers");
    assert_eq!(
        conversation.tool,
        neha::coding_conversation::CodingAgentKind::Claude
    );
    assert_eq!(conversation.agent_session_id.as_deref(), Some("session-7"));
    assert_eq!(
        conversation.resume_cmd.as_deref(),
        Some("claude --resume session-7")
    );
    assert_eq!(conversation.turns.len(), 1);
    assert_eq!(
        conversation.turns[0].replies,
        vec!["The build is fixed.".to_owned()]
    );
    assert_eq!(
        conversation.turns[0].status,
        neha::coding_conversation::CodingTurnStatus::Completed
    );
    assert!(snapshot.screen.is_none() && snapshot.stream.is_none());

    let gone = execute(&context, &author, &session(), Id::new(), inspect("e-gone"))
        .await
        .err()
        .expect("an ended row without a snapshot or session is gone");
    assert_eq!(gone.code(), neha::error::ErrorCode::NotFound);
    assert_eq!(
        gone.test_message(),
        "this background process has ended and its output is no longer retained"
    );
}

/// A recognized agent refusal and the authorization gates are unchanged by the
/// conversation view.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_read_keeps_the_privacy_and_recognition_gates() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    coding_row(
        &fixture,
        "c-auth",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    // A plain background process that drives no coding agent.
    let mut plain = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "c-plain",
        "dev server",
    );
    plain.command_summary = "npm run dev".to_owned();
    plain.status = BackgroundProcessStatus::Exited;
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(plain)
        .await
        .unwrap();
    let inspect = |session: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };

    for account in [
        fixture.account(fixture.member, true),
        fixture.account(fixture.admin, true),
    ] {
        let refused = execute(&context, &account, &session(), Id::new(), inspect("c-auth"))
            .await
            .err()
            .expect("another member and a Space Admin are refused");
        assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
    }
    let author = fixture.account(fixture.owner, false);
    let not_agent = execute(&context, &author, &session(), Id::new(), inspect("c-plain"))
        .await
        .err()
        .expect("a plain process has no conversation");
    assert_eq!(not_agent.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        not_agent
            .test_message()
            .contains("does not run a recognized coding agent"),
        "{}",
        not_agent.test_message()
    );
}

/// A running row with no launch rules withholds the conversation instead of
/// answering any of its text.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_conversation_without_launch_rules_is_withheld() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    coding_row(
        &fixture,
        "r-conv",
        BackgroundProcessStatus::Running,
        Some("session-7"),
    )
    .await;
    // The running view withholds before it reads, so the Computer is never
    // asked for text this Space cannot scrub; no link is needed at all.
    let withheld = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "r-conv".to_owned(),
            view: BackgroundProcessView::Conversation,
        }),
    )
    .await
    .err()
    .expect("missing launch rules withhold a running conversation");
    assert_eq!(
        withheld.code(),
        neha::error::ErrorCode::RedactionUnavailable
    );
    assert!(
        withheld.test_message().contains("withheld"),
        "{}",
        withheld.test_message()
    );
    assert!(
        !withheld.test_message().contains("TOP-SECRET"),
        "the refusal carries no conversation text: {}",
        withheld.test_message()
    );
}

/// A running row reads its Computer live, scrubs every field, keeps the
/// live-replies-unavailable fact, and leaves persistence to the exit capture.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_conversation_is_scrubbed_and_keeps_its_live_replies_unavailable_fact() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let secret = "vault-secret-value";
    let launch = LaunchSecrets {
        token: None,
        values: vec![secret.into()],
    };
    seal_launch(&fixture, "r-live", &launch).await;
    coding_row(
        &fixture,
        "r-live",
        BackgroundProcessStatus::Running,
        Some("session-7"),
    )
    .await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let reply = peek_conversation(
        "r-live",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some(format!("use {secret} to call the API")),
            replies: vec![format!("read {secret} and retried")],
            live_replies_unavailable: true,
            status: neha::coding_conversation::CodingTurnStatus::Running,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        inspect_conversation_with_answer(
            &fixture,
            &context,
            &author,
            &link,
            &mut outgoing,
            "r-live",
            reply,
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot
        .conversation
        .as_ref()
        .expect("a live conversation answers");
    assert_eq!(
        conversation.status,
        neha::coding_conversation::CodingTurnStatus::Running
    );
    assert!(conversation.turns[0].live_replies_unavailable);
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains(secret),
        "the answer carries no secret: {json}"
    );
    assert!(json.contains("[redacted]"), "{json}");
    assert_eq!(conversation.cwd.as_deref(), Some("/home/ada/Neha/project"));

    // An ended row would answer a snapshot; a running row leaves the durable
    // snapshot to the exit capture, so the row still has none.
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "r-live".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.conversation_snapshot, None);
}

/// Two sequential turns of one business session stitch in start order inside
/// the caller's own permission domain; the same session id under another User,
/// Conversation, Computer, Bot, tool, or Thread never joins, and a `None`
/// Thread never picks up a Threaded turn.
#[tokio::test(flavor = "multi_thread")]
async fn same_session_turns_stitch_only_inside_one_permission_domain() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    for (session, at) in [("t-1", 1_000_i64), ("t-2", 2_000)] {
        ended_turn(&fixture, session, at, Some(at + 500)).await;
    }
    // Another acting User in the same Conversation.
    let mut other_user = ended_turn(&fixture, "t-3", 3_000, Some(3_500)).await;
    other_user.acting_user_id = fixture.member;
    insert_row(&fixture, other_user).await;
    // Another Conversation for the same acting User.
    let mut other_chat = ended_turn(&fixture, "t-4", 4_000, Some(4_500)).await;
    other_chat.chat_id = fixture.chat_member;
    insert_row(&fixture, other_chat).await;
    // The same session id on another Computer.
    let mut other_computer = ended_value(&fixture, "t-5", 5_000, Some(5_500));
    other_computer.computer_id = Id::new();
    insert_row(&fixture, other_computer).await;
    // Another Bot in the same Conversation.
    let mut other_bot = ended_turn(&fixture, "t-6", 6_000, Some(6_500)).await;
    other_bot.bot_id = fixture.bot_member;
    insert_row(&fixture, other_bot).await;
    // Another tool that happens to hand out the same session id.
    let mut other_tool = ended_turn(&fixture, "t-7", 7_000, Some(7_500)).await;
    other_tool.command_summary = "codex exec 'fix the build'".to_owned();
    other_tool.agent_tool = Some("codex".to_owned());
    insert_row(&fixture, other_tool).await;
    // A real Thread.
    let other_thread = Id::new();
    let mut threaded = ended_turn(&fixture, "t-8", 8_000, Some(8_500)).await;
    threaded.thread_id = Some(other_thread);
    threaded.owner_key =
        neha_bot::process_events::owner_key(fixture.chat_owner, Some(other_thread), fixture.owner);
    insert_row(&fixture, threaded).await;

    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "t-2".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the stitched answer");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["t-1", "t-2"],
        "only this acting User's turns in this Conversation join, in start order"
    );
    assert_eq!(conversation.turns[0].replies, vec!["t-1".to_owned()]);
    assert_eq!(conversation.turns[1].replies, vec!["t-2".to_owned()]);
    assert!(!conversation.truncated);

    // A Threaded target sees only its own Thread: a later Threadless turn
    // that would otherwise continue the chain never joins.
    let thread = Id::new();
    for (session, at) in [("th-1", 9_000_i64), ("th-2", 10_000)] {
        let mut turn = ended_turn(&fixture, session, at, Some(at + 500)).await;
        turn.thread_id = Some(thread);
        turn.owner_key =
            neha_bot::process_events::owner_key(fixture.chat_owner, Some(thread), fixture.owner);
        insert_row(&fixture, turn).await;
    }
    ended_turn(&fixture, "th-none", 11_000, Some(11_500)).await;
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "th-2".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the stitched answer");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["th-1", "th-2"],
        "a Threaded target never picks up a Threadless turn"
    );
    assert!(!conversation.truncated);
}

/// A turn the Computer still calls running is answered but never kept, and a
/// person's stop is what the kept answer records.
#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_turn_is_answered_but_never_kept_as_its_snapshot() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    seal_launch(&fixture, "e-half", &LaunchSecrets::default()).await;
    coding_row(
        &fixture,
        "e-half",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    let link = |fixture: &Fixture| {
        let (frames, outgoing) = tokio::sync::mpsc::channel(8);
        let link = fixture.space.plane.links.connect_with_version(
            fixture.computer,
            frames,
            AccessCapabilities::UNSUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        (link, outgoing)
    };
    let (connected, mut outgoing) = link(&fixture);
    let half = peek_conversation(
        "e-half",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some("fix the build".to_owned()),
            replies: vec!["still going".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Running,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        inspect_conversation_with_answer(
            &fixture,
            &context,
            &author,
            &connected,
            &mut outgoing,
            "e-half",
            half,
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(
        snapshot.conversation.expect("the answer").status,
        neha::coding_conversation::CodingTurnStatus::Running
    );
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "e-half".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.conversation_snapshot, None,
        "an unfinished turn is never kept as the durable answer"
    );

    // The same row, now stopped by a person: the kept answer records the stop
    // and carries no failure text.
    fixture
        .space
        .plane
        .process_sessions()
        .mark_user_stopped(fixture.computer, "e-half");
    let (connected, mut outgoing) = link(&fixture);
    let stopped = peek_conversation(
        "e-half",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some("fix the build".to_owned()),
            replies: vec!["stopped early".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Failed,
            error: Some("the process exited with code 1".to_owned()),
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        inspect_conversation_with_answer(
            &fixture,
            &context,
            &author,
            &connected,
            &mut outgoing,
            "e-half",
            stopped,
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the answer");
    assert_eq!(
        conversation.status,
        neha::coding_conversation::CodingTurnStatus::Stopped
    );
    assert_eq!(conversation.turns[0].error, None);
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "e-half".to_owned())
        .await
        .unwrap()
        .unwrap();
    let kept = stored
        .conversation_snapshot
        .expect("a finished turn is kept");
    let kept: neha::coding_conversation::CodingConversationTurn =
        serde_json::from_str(&kept).unwrap();
    assert_eq!(
        kept.status,
        neha::coding_conversation::CodingTurnStatus::Stopped
    );
    assert_eq!(kept.error, None);
}

/// The header names the newest turn's state, so opening an earlier turn of a
/// session that has since failed never reports the session as finished well.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_header_names_its_newest_turn_state() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let mut first = coding_row(
        &fixture,
        "n-1",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    first.created_at = 1_000;
    first.updated_at = 1_000;
    first.exited_at = Some(1_500);
    first.conversation_snapshot = Some(snapshot_for(
        &["first pass"],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(first)
        .await
        .unwrap();
    let mut second = coding_row(
        &fixture,
        "n-2",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    second.created_at = 2_000;
    second.updated_at = 2_000;
    second.exited_at = Some(2_500);
    let failed = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        prompt: Some("fix the build".to_owned()),
        replies: vec!["the build broke".to_owned()],
        status: neha::coding_conversation::CodingTurnStatus::Failed,
        error: Some("the build broke".to_owned()),
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    second.conversation_snapshot = Some(serde_json::to_string(&failed).unwrap());
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(second)
        .await
        .unwrap();

    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "n-1".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the stitched answer");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(ids, vec!["n-1", "n-2"]);
    assert_eq!(
        conversation.status,
        neha::coding_conversation::CodingTurnStatus::Failed,
        "the header names the newest turn, not the one that was opened"
    );
}

/// More than twenty earlier turns keeps only the newest twenty and marks the
/// conversation truncated.
#[tokio::test(flavor = "multi_thread")]
async fn more_than_twenty_turns_keep_the_newest_and_set_truncated() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    for index in 0..23_i64 {
        let mut turn = coding_row(
            &fixture,
            &format!("h-{index}"),
            BackgroundProcessStatus::Exited,
            Some("session-7"),
        )
        .await;
        turn.created_at = 1_000 + index;
        turn.updated_at = 1_000 + index;
        turn.exited_at = Some(1_000 + index);
        turn.conversation_snapshot = Some(snapshot_for(
            &[format!("turn {index}").as_str()],
            neha::coding_conversation::CodingTurnStatus::Completed,
        ));
        fixture
            .space
            .plane
            .store
            .processes()
            .insert_background_process(turn)
            .await
            .unwrap();
    }
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "h-22".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the stitched answer");
    assert_eq!(
        conversation.turns.len(),
        21,
        "the target turn plus the newest twenty earlier turns"
    );
    assert!(conversation.truncated, "the omitted turns set truncated");
    assert_eq!(
        conversation.turns.first().unwrap().process_session_id,
        "h-2",
        "the oldest two earlier turns are the ones omitted"
    );
    assert_eq!(
        conversation.turns.last().unwrap().process_session_id,
        "h-22"
    );
}

/// Same-id turns that overlap in time or lack a trusted exit instant belong to
/// different attempts: only a sequential, non-overlapping chain stitches.
#[tokio::test(flavor = "multi_thread")]
async fn overlapping_or_unended_turns_are_not_stitched() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    // ov-1 starts before ov-2 and exits after ov-2 already started.
    ended_turn(&fixture, "ov-1", 1_000, Some(2_500)).await;
    ended_turn(&fixture, "ov-2", 2_000, Some(3_000)).await;
    // The missing-exit rows use another tool so the overlap rows cannot enter
    // their window.
    for (session, at, exited) in [("mx-1", 4_000_i64, None), ("mx-2", 5_000, Some(5_500))] {
        let mut turn = ended_turn(&fixture, session, at, exited).await;
        turn.command_summary = "codex exec 'fix the build'".to_owned();
        turn.agent_tool = Some("codex".to_owned());
        insert_row(&fixture, turn).await;
    }
    let inspect = |session: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };
    for (target, expected) in [
        ("ov-1", vec!["ov-1"]),
        ("ov-2", vec!["ov-2"]),
        ("mx-1", vec!["mx-1"]),
        ("mx-2", vec!["mx-2"]),
    ] {
        let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
            execute(&context, &author, &session(), Id::new(), inspect(target))
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        let conversation = snapshot.conversation.expect("the answer");
        let ids: Vec<&str> = conversation
            .turns
            .iter()
            .map(|turn| turn.process_session_id.as_str())
            .collect();
        assert_eq!(
            ids, expected,
            "{target} keeps only its own sequential chain"
        );
        assert!(
            !conversation.truncated,
            "{target} has no chain turns to omit"
        );
    }
}

/// Concurrent same-id attempts neither stitch into the target's chain nor
/// consume its history window or set its truncation; the header names the
/// newest turn of the target's own chain, and unrelated-topic rows never
/// crowd the narrowed window.
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_turns_do_not_stitch_or_crowd_out_the_real_chain() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    ended_turn(&fixture, "c-1", 9_000, Some(9_500)).await;
    let mut target = ended_turn(&fixture, "c-2", 10_000, Some(10_500)).await;
    target.conversation_snapshot = Some(snapshot_for(
        &["c-2"],
        neha::coding_conversation::CodingTurnStatus::Failed,
    ));
    insert_row(&fixture, target).await;
    // A newer attempt that overlaps the target: it neither joins the chain nor
    // supplies the header status.
    let mut late = ended_turn(&fixture, "c-late", 10_100, Some(20_000)).await;
    late.conversation_snapshot = Some(snapshot_for(
        &["c-late"],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    insert_row(&fixture, late).await;
    // Twenty-two earlier concurrent attempts fill the newest-first window.
    for index in 0..22_i64 {
        ended_turn(
            &fixture,
            &format!("c-par-{index}"),
            5_000 + index,
            Some(20_000),
        )
        .await;
    }
    // More unrelated-topic records than the window, newer than the target's
    // chain: only the Thread narrowing keeps them out of it.
    let topic = Id::new();
    for index in 0..25_i64 {
        let at = 30_000 + index;
        let mut turn = ended_turn(&fixture, &format!("c-topic-{index}"), at, Some(at + 500)).await;
        turn.thread_id = Some(topic);
        turn.owner_key =
            neha_bot::process_events::owner_key(fixture.chat_owner, Some(topic), fixture.owner);
        insert_row(&fixture, turn).await;
    }
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "c-2".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the stitched answer");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["c-1", "c-2"],
        "concurrent rows neither join the chain nor crowd it out of the window"
    );
    assert!(
        !conversation.truncated,
        "concurrent and unrelated rows are not omitted chain turns"
    );
    assert_eq!(
        conversation.status,
        neha::coding_conversation::CodingTurnStatus::Failed,
        "the header names the newest turn in the target's own chain"
    );
    assert_eq!(conversation.agent_session_id.as_deref(), Some("session-7"));
}

/// A stored snapshot is scrubbed again with the current keys, so a Vault value
/// added after the exit is removed on read.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_snapshot_is_scrubbed_again_with_current_keys() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let entry = Id::new();
    let sealed = Id::new();
    // No built-in vendor prefix names this value, so a read can scrub it only
    // by loading the current Vault keys; a plain token shape is deliberate.
    let secret = "custom-rotated-token-9981";
    let ciphertext = fixture
        .space
        .plane
        .secrets
        .seal_vault_value(entry, fixture.owner, sealed, secret)
        .unwrap();
    fixture
        .space
        .record_with_vault(
            Id::new(),
            "vault-saved-after-exit",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(fixture.owner),
                    json!({
                        "entry": entry,
                        "owner": fixture.owner,
                        "kind": "secret",
                        "name": "late-key",
                        "label": "Late key",
                        "hint": "Added after the process exited.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                        "sealed": sealed,
                    }),
                )
                .acting(fixture.owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner: fixture.owner,
                sealed,
                ciphertext,
            }],
        )
        .await;
    let mut turn = coding_row(
        &fixture,
        "late-key",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    // The snapshot was written before the key existed, so it still carries it,
    // as do the row's fallback agent_session_id (when the snapshot omits one)
    // and outer cwd.
    turn.agent_session_id = Some(format!("sess-{secret}"));
    turn.cwd = format!("/workspace/{secret}/repo");
    turn.conversation_snapshot = Some(
        serde_json::to_string(&neha::coding_conversation::CodingConversationTurn {
            agent_session_id: None,
            prompt: Some("continue".to_owned()),
            replies: vec![format!("called the API with {secret}")],
            status: neha::coding_conversation::CodingTurnStatus::Completed,
            error: None,
            truncated: false,
            ..Default::default()
        })
        .unwrap(),
    );
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(turn)
        .await
        .unwrap();
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "late-key".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains(secret),
        "a value added after the exit is scrubbed from snapshot, fallback session id, and cwd: {json}"
    );
    assert!(json.contains("[redacted]"), "{json}");
    assert_eq!(
        snapshot.cwd.as_deref(),
        Some("/workspace/[redacted]/repo"),
        "outer snapshot cwd is also scrubbed with current keys"
    );
    assert_eq!(
        snapshot
            .conversation
            .as_ref()
            .and_then(|c| c.agent_session_id.as_deref()),
        None,
        "a fallback agent_session_id containing a newly scrubbed secret is rejected by is_safe_session_id"
    );
}

/// A current Vault key whose sealed value cannot be opened withholds the stored
/// snapshot instead of answering a partial scrub.
#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_with_an_unreadable_current_key_is_withheld() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let entry = Id::new();
    let sealed = Id::new();
    fixture
        .space
        .record_with_vault(
            Id::new(),
            "vault-unreadable",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(fixture.owner),
                    json!({
                        "entry": entry,
                        "owner": fixture.owner,
                        "kind": "secret",
                        "name": "damaged-key",
                        "label": "Damaged key",
                        "hint": "Its sealed bytes cannot be opened.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                        "sealed": sealed,
                    }),
                )
                .acting(fixture.owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner: fixture.owner,
                sealed,
                ciphertext: b"not a sealed value".to_vec(),
            }],
        )
        .await;
    let mut turn = coding_row(
        &fixture,
        "damaged-key",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    )
    .await;
    turn.conversation_snapshot = Some(snapshot_for(
        &["the build is fixed"],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(turn)
        .await
        .unwrap();
    let refused = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "damaged-key".to_owned(),
            view: BackgroundProcessView::Conversation,
        }),
    )
    .await
    .err()
    .expect("an unreadable current key withholds the snapshot");
    assert_eq!(refused.code(), neha::error::ErrorCode::RedactionUnavailable);
    assert!(
        refused.test_message().contains("withheld"),
        "{}",
        refused.test_message()
    );
}

/// `background_process_list` projects `conversation_available` accurately across
/// running, snapshotted, within-window, expired-without-snapshot, non-coding,
/// and resource-only rows, and an old Computer without `coding_conversation`
/// refuses with `UnsupportedVersion` instead of `Unavailable`.
#[tokio::test(flavor = "multi_thread")]
async fn process_list_projects_conversation_available_and_old_computer_is_unsupported_version() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let now_ms = Timestamp::now().as_microseconds() / 1_000;

    // 1. Running coding process -> Some(true).
    coding_row(
        &fixture,
        "c-running",
        BackgroundProcessStatus::Running,
        None,
    )
    .await;

    // 2. Exited coding process with stored snapshot, 10 days old -> Some(true).
    let mut with_snapshot = coding_row(
        &fixture,
        "c-snap",
        BackgroundProcessStatus::Exited,
        Some("sess-snap"),
    )
    .await;
    with_snapshot.exited_at = Some(now_ms - 10 * 86_400_000);
    with_snapshot.conversation_snapshot = Some(snapshot_for(
        &["kept forever"],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    insert_row(&fixture, with_snapshot).await;

    // 3. Fresh exited coding process without snapshot (within 30m) -> Some(true).
    let mut fresh_no_snap = coding_row(
        &fixture,
        "c-fresh",
        BackgroundProcessStatus::Exited,
        Some("sess-fresh"),
    )
    .await;
    fresh_no_snap.exited_at = Some(now_ms - 60_000);
    insert_row(&fixture, fresh_no_snap).await;

    // 4. Stale exited coding process without snapshot (past 30m) -> Some(false).
    let mut stale_no_snap = coding_row(
        &fixture,
        "c-stale",
        BackgroundProcessStatus::Exited,
        Some("sess-stale"),
    )
    .await;
    stale_no_snap.exited_at = Some(now_ms - 3_600_000);
    insert_row(&fixture, stale_no_snap).await;

    // 5. Non-coding process -> None.
    let mut plain = row(
        fixture.computer,
        fixture.bot_owner,
        fixture.chat_owner,
        fixture.owner,
        "c-plain",
        "dev server",
    );
    plain.command_summary = "npm run dev".to_owned();
    insert_row(&fixture, plain).await;

    let listed: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList::default()),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let avail = |id: &str| {
        listed
            .sessions
            .iter()
            .find(|item| item.session_id == id)
            .expect(id)
            .conversation_available
    };
    assert_eq!(avail("c-running"), Some(true));
    assert_eq!(avail("c-snap"), Some(true));
    assert_eq!(avail("c-fresh"), Some(true));
    assert_eq!(avail("c-stale"), Some(false));
    assert_eq!(avail("c-plain"), None);

    // A foreign Computer owner sees only resource lines: `conversation_available`
    // is omitted completely from the serialized JSON so it never leaks whether
    // a row has a coding snapshot.
    let computer_owner = fixture.account(fixture.member, true);
    let foreign_raw = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .result;
    let foreign_sessions = foreign_raw["sessions"].as_array().expect("sessions array");
    for raw_item in foreign_sessions
        .iter()
        .filter(|item| item["can_inspect"] == json!(false))
    {
        let object = raw_item.as_object().expect("session object");
        assert!(
            !object.contains_key("conversation_available"),
            "a resource line omits conversation_available from JSON: {raw_item}"
        );
        assert!(
            !object.contains_key("agent_tool") && !object.contains_key("agent_session_id"),
            "a resource line omits coding identity fields from JSON: {raw_item}"
        );
    }

    // An older Computer (channel v28, before `coding_conversation`) answers
    // `UnsupportedVersion` so clients explain the update instead of claiming
    // the Computer is offline.
    seal_launch(&fixture, "c-running", &LaunchSecrets::default()).await;
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _old_link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        28,
        None,
    );
    let unsupported = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "c-running".to_owned(),
            view: BackgroundProcessView::Conversation,
        }),
    )
    .await
    .err()
    .expect("an old Computer refuses conversation inspect");
    assert_eq!(
        unsupported.code(),
        neha::error::ErrorCode::UnsupportedVersion
    );
    assert!(unsupported.test_message().contains("update its software"));
}

/// `background_process_list` returns every running process plus only the
/// newest ended rows the caller may see: a Chat scope bounds the caller's own
/// rows, a Computer scope adds the resource lines of the owner, and a newer
/// row the caller may not see never takes a window slot.
#[tokio::test(flavor = "multi_thread")]
async fn process_list_bounds_ended_rows_to_the_visible_window() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let owner = fixture.account(fixture.owner, false);
    let member = fixture.account(fixture.member, false);
    let thread = Id::new();

    // Twelve ended rows of the owner in `chat_owner`; the newest carries the
    // Thread so a Thread-scoped list has one ended row to show.
    for index in 0..12_i64 {
        let mut ended = row(
            fixture.computer,
            fixture.bot_owner,
            fixture.chat_owner,
            fixture.owner,
            &format!("ended-{index}"),
            "ended build",
        );
        ended.status = BackgroundProcessStatus::Exited;
        ended.exit_code = Some(0);
        ended.created_at = 2_000 + index;
        ended.updated_at = ended.created_at;
        ended.exited_at = Some(ended.created_at + 10);
        if index == 11 {
            ended.thread_id = Some(thread);
        }
        insert_row(&fixture, ended).await;
    }
    // A newer ended row of the Computer's owner in `chat_owner`: the Chat
    // scope shows only the caller's rows, so it must not take the owner's
    // window slots.
    let mut member_ended = row(
        fixture.computer,
        fixture.bot_member,
        fixture.chat_owner,
        fixture.member,
        "member-ended",
        "member build",
    );
    member_ended.status = BackgroundProcessStatus::Exited;
    member_ended.created_at = 9_000;
    member_ended.updated_at = 9_000;
    member_ended.exited_at = Some(9_010);
    insert_row(&fixture, member_ended).await;
    // The Computer's owner also has a newer ended row in their own Chat.
    let mut member_other_chat = row(
        fixture.computer,
        fixture.bot_member,
        fixture.chat_member,
        fixture.member,
        "member-other-chat",
        "member other build",
    );
    member_other_chat.status = BackgroundProcessStatus::Exited;
    member_other_chat.created_at = 9_500;
    member_other_chat.updated_at = 9_500;
    member_other_chat.exited_at = Some(9_510);
    insert_row(&fixture, member_other_chat).await;

    let owner_chat: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &owner,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.chat_owner),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let ended_ids: Vec<&str> = owner_chat
        .sessions
        .iter()
        .filter(|item| item.status == neha::surface::BackgroundProcessStatus::Exited)
        .map(|item| item.session_id.as_str())
        .collect();
    assert_eq!(
        ended_ids,
        vec![
            "ended-11", "ended-10", "ended-9", "ended-8", "ended-7", "ended-6", "ended-5",
            "ended-4"
        ],
        "a Chat scope returns only the newest eight ended rows of the caller"
    );
    let running_ids: Vec<&str> = owner_chat
        .sessions
        .iter()
        .filter(|item| item.status == neha::surface::BackgroundProcessStatus::Running)
        .map(|item| item.session_id.as_str())
        .collect();
    assert_eq!(
        running_ids,
        vec!["a-1"],
        "a Chat scope keeps every running row of the caller"
    );

    // A Thread scope narrows the same bounded window.
    let thread_chat: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &owner,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.chat_owner),
                thread: Some(thread),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(
        thread_chat
            .sessions
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ended-11"],
        "a Thread scope returns only that Thread's rows"
    );
    let no_chat = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            thread: Some(thread),
            ..Default::default()
        }),
    )
    .await
    .err()
    .expect("a Thread filter without its Group is refused");
    assert_eq!(no_chat.code(), neha::error::ErrorCode::InvalidArgument);

    // The Computer's owner sees every running row on it and the newest ended
    // rows across its Users (their resource lines).
    let member_computer: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &member,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                computer: Some(fixture.computer),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let member_ended_ids: Vec<&str> = member_computer
        .sessions
        .iter()
        .filter(|item| item.status == neha::surface::BackgroundProcessStatus::Exited)
        .map(|item| item.session_id.as_str())
        .collect();
    assert_eq!(
        member_ended_ids,
        vec![
            "member-other-chat",
            "member-ended",
            "ended-11",
            "ended-10",
            "ended-9",
            "ended-8",
            "ended-7",
            "ended-6"
        ],
        "the Computer's owner sees the newest ended rows across its Users"
    );
    let mut member_running_ids: Vec<&str> = member_computer
        .sessions
        .iter()
        .filter(|item| item.status == neha::surface::BackgroundProcessStatus::Running)
        .map(|item| item.session_id.as_str())
        .collect();
    member_running_ids.sort_unstable();
    assert_eq!(
        member_running_ids,
        vec!["a-1", "b-1"],
        "the Computer's owner sees every running row on the Computer"
    );

    // The owner does not own the Computer, so their Computer scope holds only
    // their own rows; the other member's newer ended rows cannot displace them.
    let owner_computer: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &owner,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                computer: Some(fixture.computer),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(
        owner_computer
            .sessions
            .iter()
            .filter(|item| item.status == neha::surface::BackgroundProcessStatus::Exited)
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "ended-11", "ended-10", "ended-9", "ended-8", "ended-7", "ended-6", "ended-5",
            "ended-4"
        ],
        "a non-owner's Computer scope keeps only their own newest ended rows"
    );
    assert!(
        owner_computer
            .sessions
            .iter()
            .all(|item| item.session_id != "member-ended" && item.session_id != "b-1"),
        "a non-owner never sees another member's rows: {:?}",
        owner_computer
            .sessions
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>()
    );

    // A named session is read even when it is older than the ended window, so
    // a Run detail or a CLI lookup still finds its process.
    let session_lookup: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &owner,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.chat_owner),
                session: Some("ended-0".to_owned()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(
        session_lookup
            .sessions
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ended-0"],
        "a named session is read regardless of the ended window"
    );

    // The history cursor walks older ended rows, newest first, beside the
    // running rows.
    let oldest = owner_chat
        .sessions
        .iter()
        .rfind(|item| item.status == neha::surface::BackgroundProcessStatus::Exited)
        .expect("the window holds ended rows");
    let older: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &owner,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.chat_owner),
                before_started_at: oldest.started_at,
                before_session: Some(oldest.session_id.clone()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(
        older
            .sessions
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a-1", "ended-3", "ended-2", "ended-1", "ended-0"],
        "the history cursor returns the older ended rows"
    );

    let unpaired = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            chat: Some(fixture.chat_owner),
            before_started_at: oldest.started_at,
            ..Default::default()
        }),
    )
    .await
    .err()
    .expect("a history cursor without its tie-break is refused");
    assert_eq!(unpaired.code(), neha::error::ErrorCode::InvalidArgument);
    let mixed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            chat: Some(fixture.chat_owner),
            session: Some("ended-0".to_owned()),
            before_started_at: oldest.started_at,
            before_session: Some(oldest.session_id.clone()),
            ..Default::default()
        }),
    )
    .await
    .err()
    .expect("a session lookup and a history cursor are refused together");
    assert_eq!(mixed.code(), neha::error::ErrorCode::InvalidArgument);
}

/// `capture_conversation` retries transient channel errors and reconnect
/// reconciliation backfills a missing snapshot for an already-exited coding row.
#[tokio::test(flavor = "multi_thread")]
async fn capture_conversation_retries_transient_error_and_reconnect_backfills_exited_row() {
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let fixture = Fixture::open_with_clock(
        std::sync::Arc::clone(&clock) as std::sync::Arc<dyn neha::clock::Clock>
    )
    .await;
    seal_launch(&fixture, "c-retry", &LaunchSecrets::default()).await;
    let retry_row = coding_row(
        &fixture,
        "c-retry",
        BackgroundProcessStatus::Exited,
        Some("sess-retry"),
    )
    .await;

    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let connected = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let turn_reply = peek_conversation(
        "c-retry",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("sess-retry".to_owned()),
            prompt: Some("fix retry".to_owned()),
            replies: vec!["recovered after transient blip".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Completed,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let before = clock.registrations();
    let responder = tokio::spawn({
        let connected = connected.clone();
        let clock = std::sync::Arc::clone(&clock);
        async move {
            // First attempt fails transiently; advance the clock across the
            // retry backoff so the second attempt succeeds deterministically.
            answer_peek_with(
                connected.clone(),
                &mut outgoing,
                Answer::Failed("transient channel blip".to_owned()),
            )
            .await;
            // Attempt 0 registers one frame_timeout (before + 1), fails
            // transiently, drops it, and then registers the 2 s retry sleep
            // (before + 2). Wait for that second registration before advancing.
            clock.wait_for_registrations(before + 2).await;
            clock.advance(std::time::Duration::from_secs(2));
            answer_peek(connected, &mut outgoing, turn_reply).await;
        }
    });
    neha_bot::process_events::capture_conversation(
        fixture.space.deps(),
        fixture.computer,
        retry_row,
        false,
    )
    .await;
    responder.await.unwrap();
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "c-retry".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert!(
        stored
            .conversation_snapshot
            .as_deref()
            .is_some_and(|snap| snap.contains("recovered after transient blip")),
        "transient failure retried and persisted snapshot: {stored:?}"
    );

    // Reconnect sync with an already-exited coding row missing its snapshot
    // schedules a backfill capture automatically.
    seal_launch(&fixture, "c-backfill", &LaunchSecrets::default()).await;
    let backfill_row = coding_row(
        &fixture,
        "c-backfill",
        BackgroundProcessStatus::Exited,
        Some("sess-backfill"),
    )
    .await;
    let backfill_reply = peek_conversation(
        "c-backfill",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("sess-backfill".to_owned()),
            prompt: Some("backfill".to_owned()),
            replies: vec!["captured on reconnect".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Completed,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let (frames2, mut outgoing2) = tokio::sync::mpsc::channel(8);
    let connected2 = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames2,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let responder2 = tokio::spawn(async move {
        answer_peek(connected2, &mut outgoing2, backfill_reply).await;
    });
    neha_bot::process_events::on_sync(
        fixture.space.deps(),
        fixture.computer,
        vec![neha::computer::SyncedProcessSession {
            session: backfill_row.session_id.clone(),
            bot: backfill_row.bot_id.to_string(),
            owner_key: backfill_row.owner_key.clone(),
            running: false,
            exit_code: Some(0),
            has_pending_exit_event: false,
            stdout_cursor: 0,
            stderr_cursor: 0,
            pty: false,
        }],
    )
    .await;
    responder2.await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let current = fixture
                .space
                .plane
                .store
                .processes()
                .background_process(fixture.computer, "c-backfill".to_owned())
                .await
                .unwrap()
                .unwrap();
            if current.conversation_snapshot.is_some() {
                assert!(
                    current
                        .conversation_snapshot
                        .as_deref()
                        .unwrap()
                        .contains("captured on reconnect")
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reconnect backfill persisted missing snapshot");
}

/// In a shared Group, another member (even the Computer owner) gets zero rows
/// from a chat-scoped listing and `Forbidden` when inspecting the acting
/// member's coding conversation.
#[tokio::test(flavor = "multi_thread")]
async fn same_group_non_acting_member_cannot_list_or_inspect_another_members_coding_chat() {
    let fixture = open_group().await;
    let context = fixture.space.context();
    let acting = fixture.account(fixture.member, false);
    // `owner` is both the Group owner, a Post member, AND the Computer owner,
    // yet did not authorize `member`'s process.
    let other = fixture.account(fixture.owner, true);

    let mut process = group_process(&fixture, fixture.member, "g-member-coding").await;
    process.command_summary = "dsh --session s-grp-1".to_owned();
    process.agent_tool = Some("dsh".to_owned());
    process.agent_session_id = Some("s-grp-1".to_owned());
    process.conversation_snapshot = Some(snapshot_for(
        &["private member coding reply"],
        neha::coding_conversation::CodingTurnStatus::Completed,
    ));
    process.status = BackgroundProcessStatus::Exited;
    process.exited_at = Some(Timestamp::now().as_microseconds() / 1_000);
    fixture
        .space
        .plane
        .store
        .processes()
        .insert_background_process(process)
        .await
        .unwrap();

    // The acting member sees their coding chat in the Group list and can read it.
    let own_list: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &acting,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.group),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert_eq!(own_list.sessions.len(), 1);
    assert_eq!(own_list.sessions[0].conversation_available, Some(true));

    // Another Group member (even Computer owner + Space Admin) gets zero rows
    // for the chat-scoped list and `Forbidden` on Conversation inspect.
    let other_list: BackgroundProcessListResult = serde_json::from_value(
        execute(
            &context,
            &other,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessList(BackgroundProcessList {
                chat: Some(fixture.group),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    assert!(
        other_list.sessions.is_empty(),
        "another Group member must see zero rows in a chat-scoped list: {:?}",
        other_list.sessions
    );
    let refused = execute(
        &context,
        &other,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "g-member-coding".to_owned(),
            view: BackgroundProcessView::Conversation,
        }),
    )
    .await
    .err()
    .expect("another Group member cannot inspect the acting member's coding chat");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
}

/// Stopping a running coding process scrubs launch and Vault secrets before
/// storing its snapshot, skips peeking when launch rules are missing, and
/// writes nothing if the Computer rejects the stop after the peek succeeded.
#[tokio::test(flavor = "multi_thread")]
async fn manual_stop_capture_scrubs_secrets_fails_closed_and_skips_write_on_stop_failure() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);

    // 1. Scrub launch secret before persisting the stopped snapshot.
    let secret = "stop-capture-launch-secret-7712";
    coding_row(
        &fixture,
        "stop-scrub",
        BackgroundProcessStatus::Running,
        Some("sess-scrub"),
    )
    .await;
    seal_launch(
        &fixture,
        "stop-scrub",
        &LaunchSecrets {
            token: None,
            values: vec![secret.into()],
        },
    )
    .await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let live_with_secret = peek_conversation(
        "stop-scrub",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("sess-scrub".to_owned()),
            prompt: Some(format!("deploy with {secret}")),
            replies: vec![format!("used {secret} and paused")],
            status: neha::coding_conversation::CodingTurnStatus::Running,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let caller = session();
    let (res, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "stop-scrub".to_owned(),
            }),
        ),
        async {
            answer_peek(
                std::sync::Arc::clone(&link),
                &mut outgoing,
                live_with_secret,
            )
            .await;
            let frame = tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
                .await
                .expect("Computer hears stop")
                .expect("link open");
            assert!(matches!(frame, HostFrame::ProcessStopScope { .. }));
        }
    );
    assert_eq!(res.unwrap().result["stopped"], json!(true));
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "stop-scrub".to_owned())
        .await
        .unwrap()
        .unwrap();
    let snap = stored.conversation_snapshot.expect("snapshot persisted");
    assert!(!snap.contains(secret), "launch secret scrubbed: {snap}");
    assert!(snap.contains("[redacted]"), "{snap}");

    // 2. Missing launch secrets: fails closed — no peek frame is sent, stop
    // still succeeds, and no snapshot is stored.
    coding_row(
        &fixture,
        "stop-no-rules",
        BackgroundProcessStatus::Running,
        Some("sess-norules"),
    )
    .await;
    let (res, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "stop-no-rules".to_owned(),
            }),
        ),
        async {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
                .await
                .expect("Computer hears stop directly")
                .expect("link open");
            assert!(
                matches!(frame, HostFrame::ProcessStopScope { .. }),
                "without launch rules, stop must not peek first: {frame:?}"
            );
        }
    );
    assert_eq!(res.unwrap().result["stopped"], json!(true));
    let no_rules_stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "stop-no-rules".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        no_rules_stored.conversation_snapshot, None,
        "missing launch rules must never write a snapshot"
    );

    // 3. Stop fails after peek succeeds (Computer disconnects before stop):
    // returns Unavailable and writes nothing to the row.
    coding_row(
        &fixture,
        "stop-fails",
        BackgroundProcessStatus::Running,
        Some("sess-fails"),
    )
    .await;
    seal_launch(&fixture, "stop-fails", &LaunchSecrets::default()).await;
    let live_ok = peek_conversation(
        "stop-fails",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("sess-fails".to_owned()),
            prompt: Some("running work".to_owned()),
            replies: vec!["still alive".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Running,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let (stop_err, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                computer: fixture.computer,
                session_id: "stop-fails".to_owned(),
            }),
        ),
        async {
            answer_peek(std::sync::Arc::clone(&link), &mut outgoing, live_ok).await;
            // Drop the receiver so sending the stop frame fails.
            drop(outgoing);
        }
    );
    assert_eq!(
        stop_err.err().expect("stop fails when link drops").code(),
        neha::error::ErrorCode::Unavailable
    );
    let failed_stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "stop-fails".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        failed_stored.conversation_snapshot, None,
        "a failed stop must not persist a Stopped snapshot"
    );
}

/// Superseded failed retries that produced no agent replies (such as CLI flag
/// errors retried seconds later in the same session) are omitted when
/// stitching a later turn, while real earlier turns and directly inspected
/// failed rows stay intact.
#[tokio::test(flavor = "multi_thread")]
async fn superseded_empty_failed_retries_are_omitted_from_stitched_history() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);

    // Earlier real completed turn (kept).
    ended_turn(&fixture, "s-0", 1_000, Some(1_500)).await;

    // Two superseded CLI-flag failed retries with zero replies (omitted).
    for (session_id, start, end, prompt) in [
        ("s-1", 2_000_i64, 2_200_i64, Some("retry prompt")),
        ("s-2", 2_500_i64, 2_600_i64, None),
    ] {
        let mut failed = coding_value(
            &fixture,
            session_id,
            BackgroundProcessStatus::Exited,
            Some("session-7"),
        );
        failed.created_at = start;
        failed.updated_at = end;
        failed.exited_at = Some(end);
        failed.exit_code = Some(2);
        let snap = neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: prompt.map(str::to_owned),
            replies: Vec::new(),
            status: neha::coding_conversation::CodingTurnStatus::Failed,
            error: Some("The process exited with code 2".to_owned()),
            ..neha::coding_conversation::CodingConversationTurn::default()
        };
        failed.conversation_snapshot = Some(serde_json::to_string(&snap).unwrap());
        insert_row(&fixture, failed).await;
    }

    // Earlier failed turn that DID produce partial output (kept).
    let mut partial = coding_value(
        &fixture,
        "s-3",
        BackgroundProcessStatus::Exited,
        Some("session-7"),
    );
    partial.created_at = 3_000;
    partial.updated_at = 3_500;
    partial.exited_at = Some(3_500);
    partial.exit_code = Some(1);
    let partial_snap = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        prompt: Some("partial pass".to_owned()),
        replies: vec!["Started reviewing before failing.".to_owned()],
        status: neha::coding_conversation::CodingTurnStatus::Failed,
        error: Some("The process exited with code 1".to_owned()),
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    partial.conversation_snapshot = Some(serde_json::to_string(&partial_snap).unwrap());
    insert_row(&fixture, partial).await;

    // Final succeeded turn.
    ended_turn(&fixture, "s-4", 4_000, Some(4_500)).await;

    let inspect = |session_id: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session_id.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };

    let stitched: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("s-4"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let stitched_conv = stitched.conversation.expect("stitched conversation");
    let ids: Vec<&str> = stitched_conv
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["s-0", "s-3", "s-4"],
        "empty failed retries s-1 and s-2 are omitted while s-0 and partial-reply s-3 stay"
    );

    // Opening the failed retry directly as the target still shows it honestly.
    let direct: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("s-1"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let direct_conv = direct.conversation.expect("direct conversation");
    let direct_ids: Vec<&str> = direct_conv
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert!(
        direct_ids.contains(&"s-1"),
        "opening a failed row directly keeps it visible: {direct_ids:?}"
    );
}

/// A stored or live turn never projects a raw shell expression prompt, and
/// each turn carries its own label and prompt source.
#[tokio::test(flavor = "multi_thread")]
async fn read_sanitizes_prompts_and_projects_each_turns_own_label_and_prompt_source() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let mut first = timed_turn(
        &fixture,
        "label-1",
        "First task",
        1_000,
        1_500,
        snapshot_with(
            Some("first prompt"),
            &["first reply"],
            CodingTurnStatus::Completed,
        ),
    );
    first.command_summary = "claude -p --output-format stream-json 'first prompt'".to_owned();
    insert_row(&fixture, first).await;
    let mut target = timed_turn(
        &fixture,
        "label-2",
        "Latest task",
        2_000,
        2_500,
        snapshot_with(
            Some("$(cat $WS/brief.txt)"),
            &["done"],
            CodingTurnStatus::Completed,
        ),
    );
    target.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/brief.txt)\" > /tmp/out.log 2>&1"
            .to_owned();
    insert_row(&fixture, target).await;

    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "label-2".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(ids, vec!["label-1", "label-2"]);
    let first_turn = &conversation.turns[0];
    assert_eq!(first_turn.label.as_deref(), Some("First task"));
    assert!(!first_turn.live_replies_unavailable);
    assert_eq!(first_turn.prompt.as_deref(), Some("first prompt"));
    let target_turn = &conversation.turns[1];
    assert_eq!(target_turn.label.as_deref(), Some("Latest task"));
    assert!(!target_turn.live_replies_unavailable);
    assert_eq!(target_turn.prompt, None);
    assert_eq!(target_turn.prompt_source.as_deref(), Some("brief.txt"));
    assert_eq!(target_turn.replies, vec!["done".to_owned()]);
}

/// A live Computer turn is sanitized before it reaches the client too.
#[tokio::test(flavor = "multi_thread")]
async fn a_live_turn_prompt_is_sanitized_before_projection() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    seal_launch(&fixture, "r-dirty", &LaunchSecrets::default()).await;
    let mut live = coding_value(
        &fixture,
        "r-dirty",
        BackgroundProcessStatus::Running,
        Some("session-7"),
    );
    live.label = "Live task".to_owned();
    live.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/brief.txt)\"".to_owned();
    insert_row(&fixture, live).await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_version(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let reply = peek_conversation(
        "r-dirty",
        neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-7".to_owned()),
            prompt: Some("$(cat $WS/brief.txt)".to_owned()),
            live_replies_unavailable: true,
            status: CodingTurnStatus::Running,
            ..neha::coding_conversation::CodingConversationTurn::default()
        },
    );
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        inspect_conversation_with_answer(
            &fixture,
            &context,
            &author,
            &link,
            &mut outgoing,
            "r-dirty",
            reply,
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("brief.txt"));
    assert_eq!(turn.label.as_deref(), Some("Live task"));
    assert!(turn.live_replies_unavailable);
}

/// Deterministic new records drop superseded turns that proved the transcript
/// recorded no turn, while a directly opened target stays visible.
#[tokio::test(flavor = "multi_thread")]
async fn stitched_history_filters_no_turn_recorded_turns() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    insert_row(
        &fixture,
        timed_turn(
            &fixture,
            "nr-0",
            "topic",
            10_000,
            40_000,
            snapshot_with(Some("first"), &["r0"], CodingTurnStatus::Completed),
        ),
    )
    .await;
    let no_turn = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-7".to_owned()),
        status: CodingTurnStatus::Completed,
        no_turn_recorded: true,
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    insert_row(
        &fixture,
        timed_turn(
            &fixture,
            "nr-1",
            "unrelated attempt",
            50_000,
            80_000,
            serde_json::to_string(&no_turn).unwrap(),
        ),
    )
    .await;
    insert_row(
        &fixture,
        timed_turn(
            &fixture,
            "nr-2",
            "topic",
            250_000,
            280_000,
            snapshot_with(Some("second"), &["r2"], CodingTurnStatus::Completed),
        ),
    )
    .await;
    let inspect = |session_id: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session_id.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("nr-2"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["nr-0", "nr-2"],
        "the middle no_turn_recorded turn is omitted from the stitched history"
    );

    let direct: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("nr-1"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let direct_conversation = direct.conversation.expect("the direct conversation");
    let direct_ids: Vec<&str> = direct_conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        direct_ids,
        vec!["nr-0", "nr-1", "nr-2"],
        "a directly opened no_turn_recorded target stays visible"
    );
}

/// Old-Computer quick retries that produced no reply and were retried within
/// two minutes with the same title or input are folded out of stitched
/// history, while slow attempts and differently titled/input turns stay.
#[tokio::test(flavor = "multi_thread")]
async fn old_quick_retries_are_folded_without_hiding_real_turns() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let rows = [
        (
            "qr-0",
            "topic",
            10_000_i64,
            40_000_i64,
            Some("first"),
            vec!["r0"],
        ),
        ("qr-1", "topic", 50_000, 53_000, Some("task"), vec![]),
        ("qr-2", "topic", 60_000, 90_000, Some("task"), vec!["r2"]),
        ("qr-3", "topic", 100_000, 130_000, Some("slow"), vec![]),
        ("qr-4", "topic", 140_000, 170_000, Some("after"), vec!["r4"]),
        ("qr-5", "other", 180_000, 182_000, Some("other"), vec![]),
        ("qr-6", "topic", 190_000, 220_000, Some("after"), vec!["r6"]),
        (
            "qr-7",
            "label one",
            230_000,
            232_000,
            Some("same input"),
            vec![],
        ),
        (
            "qr-8",
            "label two",
            240_000,
            270_000,
            Some("same input"),
            vec!["r8"],
        ),
    ];
    for (session, label, created, exited, prompt, replies) in rows {
        insert_row(
            &fixture,
            timed_turn(
                &fixture,
                session,
                label,
                created,
                exited,
                snapshot_with(prompt, &replies, CodingTurnStatus::Completed),
            ),
        )
        .await;
    }
    let inspect = |session_id: &str| {
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: session_id.to_owned(),
            view: BackgroundProcessView::Conversation,
        })
    };
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("qr-8"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["qr-0", "qr-2", "qr-3", "qr-4", "qr-5", "qr-6", "qr-8"],
        "qr-1 (quick same title) and qr-7 (quick same input) fold; slow, different, and real turns stay"
    );

    let direct: BackgroundProcessSnapshot = serde_json::from_value(
        execute(&context, &author, &session(), Id::new(), inspect("qr-1"))
            .await
            .unwrap()
            .result,
    )
    .unwrap();
    let direct_conversation = direct.conversation.expect("the direct conversation");
    let direct_ids: Vec<&str> = direct_conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert!(
        direct_ids.contains(&"qr-1"),
        "a directly opened quick retry stays visible: {direct_ids:?}"
    );
}

/// The backfill orchestration seam recovers empty/dirty snapshots with bounded
/// windows, scrubs launch secrets fail-closed, persists markers, and never
/// asks the same Computer again on a later open.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_orchestration_recovers_scrubs_windows_and_dedupes() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let env = context.computers_env();
    let base = 1_700_000_000_000_i64;
    let secret = "LAUNCH-SECRET-42";
    let launch = LaunchSecrets {
        token: None,
        values: vec![secret.into()],
    };
    let mut first = timed_turn(
        &fixture,
        "bf-a",
        "First task",
        base,
        base + 57_000,
        snapshot_with(None, &[], CodingTurnStatus::Completed),
    );
    first.command_summary = "claude -p --output-format stream-json 'first task'".to_owned();
    insert_row(&fixture, first).await;
    seal_launch(&fixture, "bf-a", &launch).await;

    let mut retry = timed_turn(
        &fixture,
        "bf-b",
        "Retry task",
        base + 228_000,
        base + 232_000,
        snapshot_with(
            Some("$(cat $WS/task.txt)"),
            &[],
            CodingTurnStatus::Completed,
        ),
    );
    retry.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/task.txt)\" > /tmp/out.log 2>&1"
            .to_owned();
    insert_row(&fixture, retry).await;
    seal_launch(&fixture, "bf-b", &launch).await;

    let mut target = timed_turn(
        &fixture,
        "bf-c",
        "Final task",
        base + 269_000,
        base + 470_000,
        snapshot_with(
            Some("$(cat $WS/task.txt)"),
            &[],
            CodingTurnStatus::Completed,
        ),
    );
    target.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/task.txt)\" > /tmp/out.log 2>&1"
            .to_owned();
    insert_row(&fixture, target).await;
    seal_launch(&fixture, "bf-c", &launch).await;

    let source = ScriptedSlices::new(
        true,
        vec![
            (
                "bf-a",
                CodingTranscriptSlice {
                    agent_session_id: "bf-a".to_owned(),
                    readable: true,
                    prompt: Some(format!("first task with {secret}")),
                    replies: vec![format!("first reply with {secret}")],
                    reply_times: vec![Some("2026-12-30T12:00:05Z".parse::<Timestamp>().unwrap())],
                    entered_session: true,
                    no_turn_recorded: false,
                    status: Some(CodingTurnStatus::Completed),
                    error: None,
                    truncated: false,
                },
            ),
            (
                "bf-b",
                CodingTranscriptSlice {
                    agent_session_id: "bf-b".to_owned(),
                    readable: true,
                    no_turn_recorded: true,
                    ..CodingTranscriptSlice::default()
                },
            ),
            (
                "bf-c",
                CodingTranscriptSlice {
                    agent_session_id: "bf-c".to_owned(),
                    readable: true,
                    prompt: Some("final task prompt".to_owned()),
                    replies: vec![format!("final answer with {secret}")],
                    reply_times: vec![Some("2026-12-30T12:00:08Z".parse::<Timestamp>().unwrap())],
                    entered_session: true,
                    no_turn_recorded: false,
                    status: Some(CodingTurnStatus::Completed),
                    error: None,
                    truncated: false,
                },
            ),
        ],
    );
    let target_row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-c".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &target_row, &source)
        .await
        .unwrap();
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    let conversation = snapshot.conversation.clone().expect("the conversation");
    let ids: Vec<&str> = conversation
        .turns
        .iter()
        .map(|turn| turn.process_session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["bf-a", "bf-c"],
        "the recovered first turn and target stay; the empty retry is hidden"
    );
    let first_turn = &conversation.turns[0];
    assert_eq!(first_turn.label.as_deref(), Some("First task"));
    assert_eq!(
        first_turn.reply_times,
        vec![Some("2026-12-30T12:00:05Z".parse::<Timestamp>().unwrap())]
    );
    assert_eq!(
        first_turn.prompt.as_deref(),
        Some("first task with [redacted]")
    );
    assert_eq!(
        first_turn.replies,
        vec!["first reply with [redacted]".to_owned()]
    );
    let target_turn = &conversation.turns[1];
    assert_eq!(target_turn.label.as_deref(), Some("Final task"));
    assert_eq!(
        target_turn.reply_times,
        vec![Some("2026-12-30T12:00:08Z".parse::<Timestamp>().unwrap())]
    );
    assert_eq!(target_turn.prompt.as_deref(), Some("final task prompt"));
    assert_eq!(
        target_turn.replies,
        vec!["final answer with [redacted]".to_owned()]
    );
    let rendered = serde_json::to_string(&snapshot).unwrap();
    assert!(!rendered.contains(secret), "{rendered}");

    let requests = source.requests();
    assert_eq!(requests.len(), 3);
    let by_session: HashMap<&str, (Timestamp, Timestamp)> = requests
        .iter()
        .map(|(session, started, ended)| (session.as_str(), (*started, *ended)))
        .collect();
    let ts = |millis: i64| {
        Timestamp::from_microseconds(millis.saturating_mul(1_000)).expect("a valid timestamp")
    };
    assert_eq!(
        by_session["bf-a"],
        (ts(base - 5_000), ts(base + 67_000)),
        "the first turn is clipped to its own exit slack"
    );
    assert_eq!(
        by_session["bf-b"],
        (ts(base + 223_000), ts(base + 242_000)),
        "the middle turn is clipped by its neighbors"
    );
    assert_eq!(
        by_session["bf-c"],
        (ts(base + 264_000), ts(base + 480_000)),
        "the target turn keeps its 5s lead and 10s tail slack"
    );

    for (session, attempted, no_turn) in [
        ("bf-a", true, false),
        ("bf-b", true, true),
        ("bf-c", true, false),
    ] {
        let stored = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, session.to_owned())
            .await
            .unwrap()
            .unwrap()
            .conversation_snapshot
            .expect("a stored snapshot");
        assert!(!stored.contains(secret), "{stored}");
        let decoded: neha::coding_conversation::CodingConversationTurn =
            serde_json::from_str(&stored).unwrap();
        assert_eq!(decoded.backfill_attempted, attempted, "{session}");
        assert_eq!(decoded.no_turn_recorded, no_turn, "{session}");
    }

    let reloaded = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-c".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &reloaded, &source)
        .await
        .unwrap();
    let _: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(
        source.requests().len(),
        3,
        "a second open must not ask the Computer again"
    );
}

/// Backfill only adopts reply times that pair with the recovered replies.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_discards_mismatched_reply_times() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let env = context.computers_env();
    let base = 1_700_000_000_000_i64;
    let row = timed_turn(
        &fixture,
        "bf-mismatch",
        "Mismatched times",
        base,
        base + 57_000,
        snapshot_with(None, &[], CodingTurnStatus::Completed),
    );
    insert_row(&fixture, row).await;
    seal_launch(&fixture, "bf-mismatch", &LaunchSecrets::default()).await;
    let source = ScriptedSlices::new(
        true,
        vec![(
            "bf-mismatch",
            CodingTranscriptSlice {
                agent_session_id: "bf-mismatch".to_owned(),
                readable: true,
                prompt: Some("Recovered prompt.".to_owned()),
                replies: vec!["First reply.".to_owned(), "Second reply.".to_owned()],
                reply_times: vec![Some("2026-12-30T12:00:05Z".parse::<Timestamp>().unwrap())],
                entered_session: true,
                no_turn_recorded: false,
                status: Some(CodingTurnStatus::Completed),
                error: None,
                truncated: false,
            },
        )],
    );
    let target_row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-mismatch".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &target_row, &source)
        .await
        .unwrap();
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    let turn = &snapshot.conversation.expect("the conversation").turns[0];
    assert_eq!(
        turn.replies,
        vec!["First reply.".to_owned(), "Second reply.".to_owned()]
    );
    assert!(turn.reply_times.is_empty());
}

/// Backfill fails closed before the Computer is asked when launch rules cannot
/// be verified, and quietly skips when no capable source is available.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_fails_closed_without_rules_and_skips_unavailable_sources() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let env = context.computers_env();
    let now_ms = Timestamp::now().as_microseconds() / 1_000;
    let mut no_rules = timed_turn(
        &fixture,
        "bf-no-rules",
        "No rules",
        now_ms - 60_000,
        now_ms - 30_000,
        snapshot_with(
            Some("$(cat $WS/task.txt)"),
            &[],
            CodingTurnStatus::Completed,
        ),
    );
    no_rules.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/task.txt)\"".to_owned();
    let original_no_rules = no_rules.conversation_snapshot.clone();
    insert_row(&fixture, no_rules).await;
    let source = ScriptedSlices::new(
        true,
        vec![(
            "bf-no-rules",
            CodingTranscriptSlice {
                agent_session_id: "bf-no-rules".to_owned(),
                readable: true,
                prompt: Some("must never be read".to_owned()),
                ..CodingTranscriptSlice::default()
            },
        )],
    );
    let row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-no-rules".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
        .await
        .expect("an ended snapshot still answers when backfill is skipped");
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("task.txt"));
    assert!(
        source.requests().is_empty(),
        "no Computer request before rules"
    );
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-no-rules".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.conversation_snapshot, original_no_rules);

    let mut unavailable = timed_turn(
        &fixture,
        "bf-unavailable",
        "Offline",
        30_000,
        40_000,
        snapshot_with(
            Some("$(cat $WS/task.txt)"),
            &[],
            CodingTurnStatus::Completed,
        ),
    );
    unavailable.command_summary =
        "claude -p --output-format stream-json \"$(cat $WS/task.txt)\"".to_owned();
    let original_unavailable = unavailable.conversation_snapshot.clone();
    insert_row(&fixture, unavailable).await;
    seal_launch(&fixture, "bf-unavailable", &LaunchSecrets::default()).await;
    let source = ScriptedSlices::new(
        false,
        vec![(
            "bf-unavailable",
            CodingTranscriptSlice {
                agent_session_id: "bf-unavailable".to_owned(),
                readable: true,
                prompt: Some("must never be read".to_owned()),
                ..CodingTranscriptSlice::default()
            },
        )],
    );
    let row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-unavailable".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
        .await
        .expect("an unsupported source skips quietly");
    let _: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    assert!(source.requests().is_empty());
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-unavailable".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.conversation_snapshot, original_unavailable);
}

/// Builds the expired, launch-rule-less row and scripted source used by the
/// Vault fail-closed regression test.
async fn expired_backfill_fixture(
    fixture: &Fixture,
    env: &ComputersEnv<'_>,
    base: i64,
    secret: &str,
) {
    let prompt = format!("stored {secret}");
    let reply = format!("reply {secret}");
    let mut row = timed_turn(
        fixture,
        "bf-expired",
        "Expired task",
        base,
        base + 57_000,
        snapshot_with(
            Some(&prompt),
            &[reply.as_str()],
            CodingTurnStatus::Completed,
        ),
    );
    row.command_summary = "claude -p --output-format stream-json 'expired task'".to_owned();
    insert_row(fixture, row).await;
    let source = ScriptedSlices::new(
        true,
        vec![(
            "bf-expired",
            CodingTranscriptSlice {
                agent_session_id: "bf-expired".to_owned(),
                readable: true,
                prompt: Some("must never be read".to_owned()),
                ..CodingTranscriptSlice::default()
            },
        )],
    );
    let row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-expired".to_owned())
        .await
        .unwrap()
        .unwrap();
    let original = row.conversation_snapshot.clone();
    let refused = inspect_conversation_with_source(env, fixture.owner, &row, &source)
        .await
        .err()
        .expect("an unreadable Vault key withholds the snapshot");
    assert_eq!(refused.code(), neha::error::ErrorCode::RedactionUnavailable);
    assert!(
        source.requests().is_empty(),
        "no Computer request before Vault keys are verified"
    );
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-expired".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.conversation_snapshot, original);
}

/// A process ended past the output-retention window has no sealed launch rules
/// left, but its backfill still scrubs every current and historical Vault value
/// before persisting the recovered turn.
#[tokio::test(flavor = "multi_thread")]
async fn expired_backfill_scrubs_current_and_historical_vault_values() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let env = context.computers_env();
    let base = 1_700_000_000_000_i64;
    let current_secret = "current-vault-secret-9911";
    let historical_secret = "historical-vault-secret-7722";
    let current_entry = Id::new();
    let current_sealed = Id::new();
    let current_ciphertext = fixture
        .space
        .plane
        .secrets
        .seal_vault_value(current_entry, fixture.owner, current_sealed, current_secret)
        .unwrap();
    let historical_entry = Id::new();
    let historical_sealed = Id::new();
    let historical_ciphertext = fixture
        .space
        .plane
        .secrets
        .seal_vault_value(
            historical_entry,
            fixture.owner,
            historical_sealed,
            historical_secret,
        )
        .unwrap();
    fixture
        .space
        .record_with_vault(
            Id::new(),
            "vault-backfill-expired",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(fixture.owner),
                    json!({
                        "entry": current_entry,
                        "owner": fixture.owner,
                        "kind": "secret",
                        "name": "current-key",
                        "label": "Current key",
                        "hint": "Usable by the row's Bot now.",
                        "bots": "all",
                        "request": null,
                        "replaced": null,
                        "sealed": current_sealed,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(fixture.owner),
                    json!({
                        "entry": historical_entry,
                        "owner": fixture.owner,
                        "kind": "secret",
                        "name": "historical-key",
                        "label": "Historical key",
                        "hint": "Exposed on this Computer before.",
                        "bots": {"chosen": []},
                        "request": null,
                        "replaced": null,
                        "sealed": historical_sealed,
                    }),
                )
                .acting(fixture.owner),
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(fixture.bot_owner),
                    json!({
                        "entry": historical_entry,
                        "bot": fixture.bot_owner,
                        "computer": fixture.computer,
                    }),
                )
                .acting(fixture.owner),
            ],
            json!({}),
            vec![
                neha_record_sql::store::VaultValueWrite::Upsert {
                    entry: current_entry,
                    owner: fixture.owner,
                    sealed: current_sealed,
                    ciphertext: current_ciphertext,
                },
                neha_record_sql::store::VaultValueWrite::Upsert {
                    entry: historical_entry,
                    owner: fixture.owner,
                    sealed: historical_sealed,
                    ciphertext: historical_ciphertext,
                },
            ],
        )
        .await;
    let mut row = timed_turn(
        &fixture,
        "bf-expired",
        "Expired task",
        base,
        base + 57_000,
        snapshot_with(None, &[], CodingTurnStatus::Completed),
    );
    row.command_summary = "claude -p --output-format stream-json 'expired task'".to_owned();
    insert_row(&fixture, row).await;
    // No seal_launch: the Space swept this session's launch rules long ago.
    let source = ScriptedSlices::new(
        true,
        vec![(
            "bf-expired",
            CodingTranscriptSlice {
                agent_session_id: "bf-expired".to_owned(),
                readable: true,
                prompt: Some(format!(
                    "expired prompt with {current_secret} and {historical_secret}"
                )),
                replies: vec![format!(
                    "expired reply with {current_secret} and {historical_secret}"
                )],
                reply_times: Vec::new(),
                entered_session: true,
                no_turn_recorded: false,
                status: Some(CodingTurnStatus::Completed),
                error: None,
                truncated: false,
            },
        )],
    );
    let row = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-expired".to_owned())
        .await
        .unwrap()
        .unwrap();
    let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
        .await
        .expect("an expired row with readable Vault keys backfills");
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
    let conversation = snapshot.conversation.clone().expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(
        turn.prompt.as_deref(),
        Some("expired prompt with [redacted] and [redacted]")
    );
    assert_eq!(
        turn.replies,
        vec!["expired reply with [redacted] and [redacted]".to_owned()]
    );
    let rendered = serde_json::to_string(&snapshot).unwrap();
    assert!(!rendered.contains(current_secret), "{rendered}");
    assert!(!rendered.contains(historical_secret), "{rendered}");
    assert_eq!(source.requests().len(), 1);
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "bf-expired".to_owned())
        .await
        .unwrap()
        .unwrap();
    let stored_snapshot = stored.conversation_snapshot.expect("a persisted snapshot");
    assert!(
        !stored_snapshot.contains(current_secret),
        "{stored_snapshot}"
    );
    assert!(
        !stored_snapshot.contains(historical_secret),
        "{stored_snapshot}"
    );
    let decoded: neha::coding_conversation::CodingConversationTurn =
        serde_json::from_str(&stored_snapshot).unwrap();
    assert!(decoded.backfill_attempted);
}

/// A backfill past the launch-rule retention window still fails closed and
/// never asks the Computer when a current or historical Vault key cannot be
/// read.
#[tokio::test(flavor = "multi_thread")]
async fn expired_backfill_fails_closed_on_unreadable_vault_keys() {
    let base = 1_700_000_000_000_i64;
    let secret = "unreadable-vault-secret-5533";

    // A current key whose sealed bytes cannot be opened.
    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        let entry = Id::new();
        let sealed = Id::new();
        fixture
            .space
            .record_with_vault(
                Id::new(),
                "vault-backfill-unreadable-current",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(fixture.owner),
                        json!({
                            "entry": entry,
                            "owner": fixture.owner,
                            "kind": "secret",
                            "name": "damaged-current-key",
                            "label": "Damaged current key",
                            "hint": "Its sealed bytes cannot be opened.",
                            "bots": "all",
                            "request": null,
                            "replaced": null,
                            "sealed": sealed,
                        }),
                    )
                    .acting(fixture.owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner: fixture.owner,
                    sealed,
                    ciphertext: b"not a sealed value".to_vec(),
                }],
            )
            .await;
        expired_backfill_fixture(&fixture, &env, base, secret).await;
    }

    // A historical key exposed on this Computer, no longer usable by the row's
    // Bot, whose sealed bytes cannot be opened.
    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        let entry = Id::new();
        let sealed = Id::new();
        fixture
            .space
            .record_with_vault(
                Id::new(),
                "vault-backfill-unreadable-historical",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(fixture.owner),
                        json!({
                            "entry": entry,
                            "owner": fixture.owner,
                            "kind": "secret",
                            "name": "damaged-historical-key",
                            "label": "Damaged historical key",
                            "hint": "Its sealed bytes cannot be opened.",
                            "bots": {"chosen": []},
                            "request": null,
                            "replaced": null,
                            "sealed": sealed,
                        }),
                    )
                    .acting(fixture.owner),
                    EventDraft::new(
                        EventKind::VaultUsed,
                        Author::Bot(fixture.bot_owner),
                        json!({
                            "entry": entry,
                            "bot": fixture.bot_owner,
                            "computer": fixture.computer,
                        }),
                    )
                    .acting(fixture.owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner: fixture.owner,
                    sealed,
                    ciphertext: b"not a sealed value".to_vec(),
                }],
            )
            .await;
        expired_backfill_fixture(&fixture, &env, base, secret).await;
    }
}

/// A backfill passes through a failed slice status and error only over a
/// completed turn without an error; a stop or an existing error wins.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_passes_through_failed_status_only_over_completed_without_error() {
    let base = 1_700_000_000_000_i64;
    let cases = [
        (
            CodingTurnStatus::Completed,
            None,
            CodingTurnStatus::Failed,
            Some("the agent refused"),
        ),
        (
            CodingTurnStatus::Stopped,
            None,
            CodingTurnStatus::Stopped,
            None,
        ),
        (
            CodingTurnStatus::Completed,
            Some("existing error"),
            CodingTurnStatus::Completed,
            Some("existing error"),
        ),
    ];
    for (index, (stored_status, stored_error, expected_status, expected_error)) in
        cases.into_iter().enumerate()
    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        let session = format!("bf-failed-{index}");
        let mut row = timed_turn(
            &fixture,
            &session,
            "Failed task",
            base,
            base + 57_000,
            snapshot_with_state(stored_status, stored_error),
        );
        row.command_summary = "claude -p --output-format stream-json 'failed task'".to_owned();
        insert_row(&fixture, row).await;
        seal_launch(&fixture, &session, &LaunchSecrets::default()).await;
        let source = ScriptedSlices::new(
            true,
            vec![(
                session.as_str(),
                CodingTranscriptSlice {
                    agent_session_id: session.clone(),
                    readable: true,
                    prompt: Some("failed task".to_owned()),
                    replies: vec!["partial reply".to_owned()],
                    status: Some(CodingTurnStatus::Failed),
                    error: Some("the agent refused".to_owned()),
                    ..CodingTranscriptSlice::default()
                },
            )],
        );
        let row = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, session.clone())
            .await
            .unwrap()
            .unwrap();
        let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
            .await
            .unwrap();
        let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
        let conversation = snapshot.conversation.expect("the conversation");
        let turn = &conversation.turns[0];
        assert_eq!(turn.status, expected_status, "wire case {index}");
        assert_eq!(turn.error.as_deref(), expected_error, "wire case {index}");
        let stored = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, session)
            .await
            .unwrap()
            .unwrap();
        let decoded: neha::coding_conversation::CodingConversationTurn =
            serde_json::from_str(stored.conversation_snapshot.as_deref().unwrap()).unwrap();
        assert_eq!(decoded.status, expected_status, "stored case {index}");
        assert_eq!(
            decoded.error.as_deref(),
            expected_error,
            "stored case {index}"
        );
    }
}

/// Adjacent turn windows split at the midpoint of their gap instead of
/// overlapping, and an abnormal unexited previous row never collapses the
/// window to a point.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_windows_split_adjacent_turns_and_ignore_an_unexited_previous() {
    let base = 1_700_000_000_000_i64;
    let ts = |millis: i64| {
        Timestamp::from_microseconds(millis.saturating_mul(1_000)).expect("a valid timestamp")
    };

    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        insert_row(
            &fixture,
            timed_turn(
                &fixture,
                "win-prev",
                "Previous",
                base,
                base + 10_000,
                snapshot_with(None, &[], CodingTurnStatus::Completed),
            ),
        )
        .await;
        insert_row(
            &fixture,
            timed_turn(
                &fixture,
                "win-next",
                "Next",
                base + 11_000,
                base + 20_000,
                snapshot_with(None, &[], CodingTurnStatus::Completed),
            ),
        )
        .await;
        seal_launch(&fixture, "win-prev", &LaunchSecrets::default()).await;
        seal_launch(&fixture, "win-next", &LaunchSecrets::default()).await;
        let source = ScriptedSlices::new(
            true,
            vec![
                (
                    "win-prev",
                    CodingTranscriptSlice {
                        agent_session_id: "win-prev".to_owned(),
                        readable: true,
                        prompt: Some("previous prompt".to_owned()),
                        replies: vec!["previous reply".to_owned()],
                        status: Some(CodingTurnStatus::Completed),
                        ..CodingTranscriptSlice::default()
                    },
                ),
                (
                    "win-next",
                    CodingTranscriptSlice {
                        agent_session_id: "win-next".to_owned(),
                        readable: true,
                        prompt: Some("next prompt".to_owned()),
                        replies: vec!["next reply".to_owned()],
                        status: Some(CodingTurnStatus::Completed),
                        ..CodingTranscriptSlice::default()
                    },
                ),
            ],
        );
        let row = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "win-next".to_owned())
            .await
            .unwrap()
            .unwrap();
        let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
            .await
            .unwrap();
        let _: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
        let requests: HashMap<String, (Timestamp, Timestamp)> = source
            .requests()
            .into_iter()
            .map(|(session, start, end)| (session, (start, end)))
            .collect();
        assert_eq!(
            requests["win-prev"],
            (ts(base - 5_000), ts(base + 10_500)),
            "the previous turn ends at the midpoint"
        );
        assert_eq!(
            requests["win-next"],
            (ts(base + 10_500), ts(base + 30_000)),
            "the next turn starts at the midpoint with no overlap"
        );
    }

    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        let mut abnormal = coding_value(
            &fixture,
            "win-abnormal",
            BackgroundProcessStatus::Running,
            Some("session-7"),
        );
        abnormal.created_at = base;
        abnormal.updated_at = base + 40_000;
        abnormal.exited_at = None;
        abnormal.conversation_snapshot = None;
        insert_row(&fixture, abnormal).await;
        insert_row(
            &fixture,
            timed_turn(
                &fixture,
                "win-target",
                "Target",
                base + 11_000,
                base + 20_000,
                snapshot_with(None, &[], CodingTurnStatus::Completed),
            ),
        )
        .await;
        seal_launch(&fixture, "win-target", &LaunchSecrets::default()).await;
        let source = ScriptedSlices::new(
            true,
            vec![(
                "win-target",
                CodingTranscriptSlice {
                    agent_session_id: "win-target".to_owned(),
                    readable: true,
                    prompt: Some("target prompt".to_owned()),
                    replies: vec!["target reply".to_owned()],
                    status: Some(CodingTurnStatus::Completed),
                    ..CodingTranscriptSlice::default()
                },
            )],
        );
        let row = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "win-target".to_owned())
            .await
            .unwrap()
            .unwrap();
        let outcome = inspect_conversation_with_source(&env, fixture.owner, &row, &source)
            .await
            .unwrap();
        let _: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
        let requests = source.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            (requests[0].1, requests[0].2),
            (ts(base + 6_000), ts(base + 30_000)),
            "an unexited previous row does not narrow the window"
        );
    }
}

/// A remote Computer that declares `coding_transcript` is asked through the
/// frame RPC; one without the capability is never sent a frame.
#[tokio::test(flavor = "multi_thread")]
async fn remote_backfill_uses_the_transcript_capability_frame() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let base = 1_700_000_000_000_i64;
    let bot_id = fixture.bot_owner.to_string();
    insert_row(
        &fixture,
        timed_turn(
            &fixture,
            "remote-backfill",
            "Remote task",
            base,
            base + 57_000,
            snapshot_with(None, &[], CodingTurnStatus::Completed),
        ),
    )
    .await;
    seal_launch(&fixture, "remote-backfill", &LaunchSecrets::default()).await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = fixture.space.plane.links.connect_with_hello(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
        HelloMetadata {
            capabilities: vec![CODING_TRANSCRIPT_CAPABILITY.to_owned()],
            ..HelloMetadata::default()
        },
    );
    let reply = CodingTranscriptSlice {
        agent_session_id: "session-7".to_owned(),
        readable: true,
        prompt: Some("Recovered remote prompt.".to_owned()),
        replies: vec!["Recovered remote reply.".to_owned()],
        reply_times: vec![Some("2026-12-30T12:00:05Z".parse::<Timestamp>().unwrap())],
        entered_session: true,
        no_turn_recorded: false,
        status: Some(CodingTurnStatus::Completed),
        error: None,
        truncated: false,
    };
    let text = serde_json::to_string(&reply).unwrap();
    let responder = async move {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the Space asks for the slice")
            .expect("the link stays open");
        let HostFrame::CodingTranscriptSlice {
            id,
            bot,
            bot_folder,
            workspace,
            tool,
            agent_session_id,
            started_at,
            ended_at,
        } = frame
        else {
            panic!("expected a coding transcript slice, got {frame:?}");
        };
        assert_eq!(bot, bot_id);
        assert_eq!(bot_folder, None);
        assert_eq!(workspace, None);
        assert_eq!(tool, neha::coding_conversation::CodingAgentKind::Claude);
        assert_eq!(agent_session_id, "session-7");
        let ts = |millis: i64| {
            Timestamp::from_microseconds(millis.saturating_mul(1_000)).expect("a timestamp")
        };
        assert_eq!(started_at, ts(base - 5_000));
        assert_eq!(ended_at, ts(base + 67_000));
        link.deliver(
            id,
            Answer::ActionResult {
                result: ActionResult::succeeded(ToolOutput::full(text)),
                picture: None,
                ui_preview: None,
            },
        );
    };
    let caller = session();
    let (result, ()) = tokio::join!(
        execute(
            &context,
            &author,
            &caller,
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "remote-backfill".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        ),
        responder
    );
    let snapshot: BackgroundProcessSnapshot =
        serde_json::from_value(result.unwrap().result).unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(turn.prompt.as_deref(), Some("Recovered remote prompt."));
    assert_eq!(turn.replies, vec!["Recovered remote reply.".to_owned()]);
    assert_eq!(
        turn.reply_times,
        vec![Some("2026-12-30T12:00:05Z".parse::<Timestamp>().unwrap())]
    );
    assert_eq!(turn.label.as_deref(), Some("Remote task"));
    let stored = fixture
        .space
        .plane
        .store
        .processes()
        .background_process(fixture.computer, "remote-backfill".to_owned())
        .await
        .unwrap()
        .unwrap();
    let decoded: neha::coding_conversation::CodingConversationTurn =
        serde_json::from_str(stored.conversation_snapshot.as_deref().unwrap()).unwrap();
    assert!(decoded.backfill_attempted);

    // An older Computer without the capability gets no frame and no error.
    insert_row(
        &fixture,
        timed_turn(
            &fixture,
            "remote-old",
            "Old Computer",
            base,
            base + 57_000,
            snapshot_with(None, &[], CodingTurnStatus::Completed),
        ),
    )
    .await;
    seal_launch(&fixture, "remote-old", &LaunchSecrets::default()).await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    fixture.space.plane.links.connect_with_hello(
        fixture.computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
        HelloMetadata::default(),
    );
    let result = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
            computer: fixture.computer,
            session_id: "remote-old".to_owned(),
            view: BackgroundProcessView::Conversation,
        }),
    )
    .await
    .expect("an old Computer still answers its stored snapshot");
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(result.result).unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(turn.prompt, None);
    assert!(
        outgoing.try_recv().is_err(),
        "no coding transcript frame reaches an old Computer"
    );
}

/// An in-process Hosted Computer answers history backfill through its local
/// runtime rather than a remote channel.
#[tokio::test(flavor = "multi_thread")]
async fn in_process_hosted_backfill_reads_the_local_runtime_transcript() {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping in-process hosted backfill test: NEHA_TEST_BWRAP is not set");
        return;
    }
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    {
        let mut state = fixture.space.state.write().unwrap();
        state
            .computers
            .get_mut(&fixture.computer)
            .expect("the fixture Computer")
            .kind = "hosted".to_owned();
    }
    let base = "2026-12-30T12:00:00Z"
        .parse::<Timestamp>()
        .expect("a timestamp")
        .as_microseconds()
        / 1_000;
    let bot_dir = {
        let state = fixture.space.state.read().unwrap();
        let bot = state.bots.get(&fixture.bot_owner).expect("the Bot");
        fixture
            .space
            .home
            .root()
            .join("workspaces")
            .join(fixture.computer.to_string())
            .join(bot.effective_workspace_dir().as_ref())
    };
    let logs = bot_dir
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("session-7")
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&logs).expect("the transcript directory");
    let transcript = concat!(
        "{\"type\":\"USER_INPUT\",\"conversation_id\":\"session-7\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Hosted prompt.</USER_REQUEST>\"}\n",
        "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"session-7\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:02Z\",\"content\":\"Hosted reply.\"}\n",
    );
    std::fs::write(logs.join("transcript_full.jsonl"), transcript).expect("the transcript file");
    let mut row = timed_turn(
        &fixture,
        "hosted-backfill",
        "Hosted task",
        base - 2_000,
        base + 5_000,
        snapshot_with(
            Some("$(cat $WS/task.txt)"),
            &[],
            CodingTurnStatus::Completed,
        ),
    );
    row.command_summary = "agy --resume session-7 -p \"$(cat $WS/task.txt)\"".to_owned();
    row.agent_tool = Some("agy".to_owned());
    insert_row(&fixture, row).await;
    seal_launch(&fixture, "hosted-backfill", &LaunchSecrets::default()).await;
    let snapshot: BackgroundProcessSnapshot = serde_json::from_value(
        execute(
            &context,
            &author,
            &session(),
            Id::new(),
            CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                computer: fixture.computer,
                session_id: "hosted-backfill".to_owned(),
                view: BackgroundProcessView::Conversation,
            }),
        )
        .await
        .unwrap()
        .result,
    )
    .unwrap();
    let conversation = snapshot.conversation.expect("the conversation");
    let turn = &conversation.turns[0];
    assert_eq!(turn.prompt.as_deref(), Some("Hosted prompt."));
    assert_eq!(turn.replies, vec!["Hosted reply.".to_owned()]);
    assert_eq!(turn.label.as_deref(), Some("Hosted task"));
}

/// A transport failure (`None` from `read_slice`) aborts the remaining backfill
/// chain so a disconnected or timed-out Computer does not pay N sequential
/// timeouts, while per-row withheld launch rules (`Skipped`) and authoritative
/// unreadable slices (`readable: false`) still allow subsequent turns to
/// backfill.
#[tokio::test(flavor = "multi_thread")]
async fn backfill_aborts_remaining_chain_on_transport_failure_but_continues_on_unreadable_and_withheld()
 {
    let now_ms = Timestamp::now().as_microseconds() / 1_000;
    let base = now_ms - 120_000;

    // Chain case: withheld (bf-1) -> unreadable (bf-2) -> readable (bf-3) ->
    // transport None (bf-4) -> never-asked (bf-5) -> populated target (bf-6).
    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        for (index, session) in ["bf-1", "bf-2", "bf-3", "bf-4", "bf-5"]
            .into_iter()
            .enumerate()
        {
            let start = base + (index as i64) * 10_000;
            let row = timed_turn(
                &fixture,
                session,
                session,
                start,
                start + 5_000,
                snapshot_with(None, &[], CodingTurnStatus::Completed),
            );
            insert_row(&fixture, row).await;
            // Omit launch secrets for `bf-1` inside the retention window so it
            // hits `BackfillInspect::Withheld` -> `BackfillOutcome::Skipped`.
            if session != "bf-1" {
                seal_launch(&fixture, session, &LaunchSecrets::default()).await;
            }
        }
        let target = timed_turn(
            &fixture,
            "bf-6",
            "Target",
            base + 60_000,
            base + 65_000,
            snapshot_with(
                Some("target prompt"),
                &["target reply"],
                CodingTurnStatus::Completed,
            ),
        );
        insert_row(&fixture, target).await;
        seal_launch(&fixture, "bf-6", &LaunchSecrets::default()).await;

        let source = ScriptedSlices::new(
            true,
            vec![
                (
                    "bf-2",
                    CodingTranscriptSlice {
                        agent_session_id: "session-7".to_owned(),
                        readable: false,
                        ..CodingTranscriptSlice::default()
                    },
                ),
                (
                    "bf-3",
                    CodingTranscriptSlice {
                        agent_session_id: "session-7".to_owned(),
                        readable: true,
                        prompt: Some("recovered bf-3".to_owned()),
                        replies: vec!["reply bf-3".to_owned()],
                        status: Some(CodingTurnStatus::Completed),
                        ..CodingTranscriptSlice::default()
                    },
                ),
                // `bf-4` is intentionally absent so `read_slice` returns `None`
                // (transport failure), which must stop before `bf-5`.
                (
                    "bf-5",
                    CodingTranscriptSlice {
                        agent_session_id: "session-7".to_owned(),
                        readable: true,
                        prompt: Some("must not be requested".to_owned()),
                        replies: vec!["must not be requested".to_owned()],
                        status: Some(CodingTurnStatus::Completed),
                        ..CodingTranscriptSlice::default()
                    },
                ),
            ],
        );

        let target_row = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "bf-6".to_owned())
            .await
            .unwrap()
            .unwrap();
        let outcome = inspect_conversation_with_source(&env, fixture.owner, &target_row, &source)
            .await
            .expect("inspect still returns the conversation after transport abort");
        let snapshot: BackgroundProcessSnapshot = serde_json::from_value(outcome.result).unwrap();
        let conversation = snapshot.conversation.expect("the conversation");

        let requested: Vec<String> = source
            .requests()
            .into_iter()
            .map(|(session, _, _)| session)
            .collect();
        assert_eq!(
            requested,
            vec!["bf-2".to_owned(), "bf-3".to_owned(), "bf-4".to_owned()],
            "bf-1 was withheld without aborting, bf-2 unreadable continued, bf-3 succeeded, bf-4 transport failure aborted before bf-5"
        );

        let turn_by_id = |id: &str| {
            conversation
                .turns
                .iter()
                .find(|turn| turn.process_session_id == id)
                .unwrap_or_else(|| panic!("missing turn {id}"))
        };
        assert_eq!(turn_by_id("bf-3").prompt.as_deref(), Some("recovered bf-3"));
        assert_eq!(turn_by_id("bf-3").replies, vec!["reply bf-3".to_owned()]);
        assert_eq!(turn_by_id("bf-5").prompt, None);

        let stored_bf2 = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "bf-2".to_owned())
            .await
            .unwrap()
            .unwrap();
        let decoded_bf2: neha::coding_conversation::CodingConversationTurn =
            serde_json::from_str(stored_bf2.conversation_snapshot.as_deref().unwrap()).unwrap();
        assert!(
            decoded_bf2.backfill_attempted,
            "an authoritative unreadable slice still marks backfill_attempted"
        );

        let stored_bf5 = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "bf-5".to_owned())
            .await
            .unwrap()
            .unwrap();
        let decoded_bf5: neha::coding_conversation::CodingConversationTurn =
            serde_json::from_str(stored_bf5.conversation_snapshot.as_deref().unwrap()).unwrap();
        assert!(
            !decoded_bf5.backfill_attempted,
            "bf-5 stays eligible for backfill once the Computer recovers"
        );
    }

    // Target transport failure case: when the target itself fails to read from
    // the source, no history turns are requested.
    {
        let fixture = Fixture::open().await;
        let context = fixture.space.context();
        let env = context.computers_env();
        for (index, session) in ["t-old", "t-target"].into_iter().enumerate() {
            let start = base + (index as i64) * 10_000;
            let row = timed_turn(
                &fixture,
                session,
                session,
                start,
                start + 5_000,
                snapshot_with(None, &[], CodingTurnStatus::Completed),
            );
            insert_row(&fixture, row).await;
            seal_launch(&fixture, session, &LaunchSecrets::default()).await;
        }
        let source = ScriptedSlices::new(
            true,
            vec![(
                "t-old",
                CodingTranscriptSlice {
                    agent_session_id: "session-7".to_owned(),
                    readable: true,
                    prompt: Some("must not be requested".to_owned()),
                    ..CodingTranscriptSlice::default()
                },
            )],
        );
        let target_row = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "t-target".to_owned())
            .await
            .unwrap()
            .unwrap();
        let _ = inspect_conversation_with_source(&env, fixture.owner, &target_row, &source)
            .await
            .expect("inspect still returns stored snapshot on target transport failure");
        let requested: Vec<String> = source
            .requests()
            .into_iter()
            .map(|(session, _, _)| session)
            .collect();
        assert_eq!(
            requested,
            vec!["t-target".to_owned()],
            "a transport failure on the target aborts before querying history turns"
        );
    }
}

#[test]
fn conversation_turn_wire_compatibility_keeps_old_json_and_new_shape() {
    let old = serde_json::json!({
        "process_session_id": "s-1",
        "status": "running",
        "prompt": "fix it",
        "replies": ["partial"],
        "live_status": "reading",
        "activity_count": 3,
        "unstructured_output": true,
        "last_activity_at": "2026-01-01T00:00:00Z",
        "output_redirected": true
    });
    let turn: neha::surface::BackgroundProcessConversationTurn =
        serde_json::from_value(old).expect("old wire turn still decodes");
    assert_eq!(turn.replies, vec!["partial".to_owned()]);
    assert!(turn.reply_times.is_empty());
    assert!(!turn.live_replies_unavailable);
    let json = serde_json::to_value(&turn).expect("turn serializes");
    for removed in [
        "live_status",
        "activity_count",
        "unstructured_output",
        "last_activity_at",
        "output_redirected",
    ] {
        assert!(json.get(removed).is_none(), "{removed} must stay absent");
    }
    assert!(json.get("reply_times").is_none());
    assert!(json.get("live_replies_unavailable").is_none());

    let at: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let turn = neha::surface::BackgroundProcessConversationTurn {
        process_session_id: "s-1".to_owned(),
        started_at: None,
        ended_at: None,
        status: CodingTurnStatus::Running,
        exit_code: None,
        prompt: None,
        prompt_source: None,
        label: None,
        replies: vec!["one".to_owned()],
        reply_times: vec![Some(at)],
        live_replies_unavailable: true,
        error: None,
    };
    let json = serde_json::to_value(&turn).expect("turn serializes");
    assert_eq!(json["reply_times"], serde_json::json!([at]));
    assert_eq!(json["live_replies_unavailable"], true);
    let decoded: neha::surface::BackgroundProcessConversationTurn =
        serde_json::from_value(json).expect("new wire turn decodes");
    assert_eq!(decoded, turn);
}
