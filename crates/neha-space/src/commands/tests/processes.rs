//! Privacy and control for the client-facing background-process commands.
//!
//! The rule these tests protect is narrower than Computer ownership or Space
//! administration: only the User who authorized a process may read its
//! terminal, and an owner sees another User's process only as a resource line.

use super::super::*;
use super::test_support::*;
use crate::computer_link::{AccessCapabilities, ScreenDeclaration};
use crate::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
use neha::surface::{
    CommandCall, ProcessSessionInspect, ProcessSessionList, ProcessSessionListResult,
    ProcessSessionStop, ProcessSessionView,
};

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Id,
    member: Id,
    admin: Id,
    computer: Id,
    bot_owner: Id,
    chat_owner: Id,
    chat_member: Id,
}

impl Fixture {
    async fn open() -> Self {
        let space = TestSpace::open().await;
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
                        json!({"display_name": "Cass", "is_admin": false}),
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
    let owner_key = crate::bot::process_events::owner_key(chat, None, acting);
    BackgroundProcessRow {
        computer_id: computer,
        session_id: session.to_owned(),
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        origin_message_id: Id::new(),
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
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_owner_sees_resource_lines_but_never_another_terminal() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let computer_owner = fixture.account(fixture.member, true);

    let listed = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::ProcessSessionList(ProcessSessionList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: ProcessSessionListResult = serde_json::from_value(listed.result).unwrap();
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
    assert!(authored_row.command.is_none(), "no command leaks");
    assert!(authored_row.label.is_none(), "no label leaks");
    assert!(authored_row.cwd.is_none(), "no working directory leaks");
    assert!(
        authored_row.pty.is_none() && authored_row.watch_armed.is_none(),
        "no terminal or watch detail leaks"
    );
    let own_row = listed
        .sessions
        .iter()
        .find(|item| item.session_id == "b-1")
        .expect("the owner's own process is listed");
    assert!(own_row.can_inspect);
    assert_eq!(own_row.chat, Some(fixture.chat_member));
    assert_eq!(own_row.label.as_deref(), Some("member dev server"));

    // The author sees only their own full row, never the Computer owner's.
    let author = fixture.account(fixture.owner, false);
    let listed = execute(
        &context,
        &author,
        &session(),
        Id::new(),
        CommandCall::ProcessSessionList(ProcessSessionList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: ProcessSessionListResult = serde_json::from_value(listed.result).unwrap();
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
    let admin = fixture.account(fixture.admin, false);
    let listed = execute(
        &context,
        &admin,
        &session(),
        Id::new(),
        CommandCall::ProcessSessionList(ProcessSessionList {
            computer: Some(fixture.computer),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let listed: ProcessSessionListResult = serde_json::from_value(listed.result).unwrap();
    assert!(listed.sessions.is_empty(), "a stranger sees nothing here");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_author_and_the_computer_owner_may_inspect_or_stop() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let author = fixture.account(fixture.owner, false);
    let computer_owner = fixture.account(fixture.member, true);
    let admin = fixture.account(fixture.admin, false);
    let inspect = || {
        CommandCall::ProcessSessionInspect(ProcessSessionInspect {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
            view: ProcessSessionView::Screen,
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
        CommandCall::ProcessSessionStop(ProcessSessionStop {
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
        neha_computer::PROCESS_BACKGROUND_VERSION,
        None,
    );
    let owner_stop = execute(
        &context,
        &computer_owner,
        &session(),
        Id::new(),
        CommandCall::ProcessSessionStop(ProcessSessionStop {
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
        CommandCall::ProcessSessionStop(ProcessSessionStop {
            computer: fixture.computer,
            session_id: "a-1".to_owned(),
        }),
    )
    .await
    .unwrap();
    assert_eq!(member_stop.result["stopped"], json!(true));
}
