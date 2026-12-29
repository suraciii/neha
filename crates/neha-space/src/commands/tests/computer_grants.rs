//! Command tests for Computer Grants.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::surface::CommandCall;
use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
use serde_json::json;

async fn setup() -> (TestSpace, Account, Id, Id, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let home = Id::new();
    let laptop = Id::new();
    let bot = Id::new();
    space
        .record(
            Id::new(),
            "grant-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": home,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/tmp/home",
                        "name": "Home",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": laptop,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/tmp/laptop",
                        "name": "Laptop",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": home,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, home, laptop, bot)
}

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

#[tokio::test]
async fn a_grant_answers_with_both_rosters_and_revokes_idempotently() {
    let (space, owner, home, laptop, bot) = setup().await;
    let session = session();
    let granted = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();
    assert_eq!(granted.result["computer"]["id"], laptop.to_string());
    assert_eq!(granted.result["bot"], bot.to_string());
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.has_computer_grant(laptop, bot));
        assert_eq!(state.granted_computers(bot), vec![laptop]);
    }

    // A repeated add is the same answer and changes nothing.
    let repeated = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        repeated.result["computer"]["granted_bots"][0],
        bot.to_string()
    );

    let revoked = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();
    assert_eq!(revoked.result["bot"], bot.to_string());
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .has_computer_grant(laptop, bot)
    );

    // Revoking again is still a successful answer.
    execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();
    // The Home Computer needs no grant.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer: home,
                bot,
            },
        )
        .await,
    );
    assert!(
        error.message().contains("Home Computer"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn revoking_a_grant_stops_the_bots_background_processes_on_that_computer() {
    let (space, owner, home, laptop, bot) = setup().await;
    let session = session();
    execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();
    let row = |computer: Id, session: &str| BackgroundProcessRow {
        computer_id: computer,
        session_id: session.to_owned(),
        bot_id: bot,
        chat_id: Id::new(),
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: owner.id,
        owner_key: "owner".to_owned(),
        label: String::new(),
        command_summary: "sleep 5".to_owned(),
        cwd: String::new(),
        pty: false,
        notify_on_exit: false,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 0,
        status: BackgroundProcessStatus::Running,
        exit_code: None,
        created_at: 0,
        updated_at: 0,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    };
    let store = &space.plane.store;
    store
        .processes()
        .insert_background_process(row(laptop, "granted-process"))
        .await
        .unwrap();
    store
        .processes()
        .insert_background_process(row(home, "home-process"))
        .await
        .unwrap();

    execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: laptop,
            bot,
        },
    )
    .await
    .unwrap();

    assert!(
        store
            .processes()
            .background_process(laptop, "granted-process".to_owned())
            .await
            .unwrap()
            .is_none(),
        "a revoked Grant stops the Bot's background processes on that Computer"
    );
    assert!(
        store
            .processes()
            .background_process(home, "home-process".to_owned())
            .await
            .unwrap()
            .is_some(),
        "the Bot's Home Computer process keeps running"
    );
}

#[tokio::test]
async fn a_grant_names_only_the_callers_computer_and_bot() {
    let (space, owner, _home, laptop, bot) = setup().await;
    let session = session();
    let foreign = account(false);
    space
        .record(
            Id::new(),
            "grant-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(foreign.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({"user": foreign.id}),
        )
        .await;
    let error = refused(
        execute(
            &space.context(),
            &foreign,
            &session,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer: laptop,
                bot,
            },
        )
        .await,
    );
    assert!(
        error.message().contains("no such Computer"),
        "{}",
        error.message()
    );

    // The owner cannot grant someone else's Bot through their own Computer.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer: laptop,
                bot: Id::new(),
            },
        )
        .await,
    );
    assert!(
        error.message().contains("no such Bot"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn a_legacy_hosted_grant_can_still_be_revoked() {
    let (space, owner, _home, _laptop, bot) = setup().await;
    let hosted = Id::new();
    space
        .record(
            Id::new(),
            "hosted-grant",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": hosted,
                    "owner": owner.id,
                    "kind": "hosted",
                    "workspace": "/tmp/hosted",
                    "name": "Worker",
                }),
            )],
            json!({"owner": owner.id}),
        )
        .await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .computer_grants
        .insert((hosted, bot));
    execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: hosted,
            bot,
        },
    )
    .await
    .unwrap();
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .has_computer_grant(hosted, bot)
    );
}

#[tokio::test]
async fn bot_space_grant_computer_preserves_first_use_local_approval_on_ask_first_machine() {
    use super::test_support::{primary_bot_fixture, run_log_for, vault_recorder};
    use neha_loop::RecordedCall as LoopCall;
    use neha_loop::Recorder as _;
    use neha_loop::tools::{ComputerGrantArguments, SpaceManagementCall};

    let space = TestSpace::open().await;
    let owner_id = Id::new();
    let (owner_id, primary, primary_chat, primary_run, _) =
        primary_bot_fixture(&space, owner_id, "Ada", true, &[]).await;
    let owner = Account {
        id: owner_id,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };

    // Create an AskFirst Local Computer `laptop` and a Hosted-home Bot `worker_bot`.
    let laptop = Id::new();
    let laptop_human = Id::new();
    let hosted = Id::new();
    let worker_bot = Id::new();
    let worker_chat = Id::new();
    let worker_msg = Id::new();
    let worker_run = Id::new();
    space
        .record(
            Id::new(),
            "bot-grant-approval-setup",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": laptop,
                        "owner": owner_id,
                        "kind": "local",
                        "workspace": "/tmp/laptop",
                        "name": "Laptop",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": laptop_human,
                        "owner": owner_id,
                        "kind": "local",
                        "workspace": "/tmp/laptop-human",
                        "name": "Laptop Human",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": hosted,
                        "owner": owner_id,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "name": "Hosted",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": worker_bot,
                        "owner": owner_id,
                        "name": "Scout",
                        "computer": hosted,
                        "chat": worker_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": worker_chat, "owner": owner_id, "bot": worker_bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner_id),
                    json!({
                        "message": worker_msg,
                        "chat": worker_chat,
                        "text": "check laptop",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(worker_bot),
                    json!({
                        "run": worker_run,
                        "chat": worker_chat,
                        "bot": worker_bot,
                        "command": Id::new(),
                        "message": worker_msg,
                    }),
                )
                .acting(owner_id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(worker_bot),
                    json!({
                        "run": worker_run,
                        "chat": worker_chat,
                        "bot": worker_bot,
                        "command": Id::new(),
                        "message": worker_msg,
                    }),
                )
                .acting(owner_id),
            ],
            json!({}),
        )
        .await;

    // 1. Primary Bot calls `space_grant_computer(laptop, worker_bot)` with no
    // approval card (per `binding_shortcut`). It must succeed and emit v1 so
    // `first_use_allowed` stays empty for `(worker_bot, owner, laptop)`.
    let primary_log = run_log_for(&space, (owner_id, primary, primary_chat, primary_run));
    crate::commands::command_root(Box::pin(crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        SpaceManagementCall::GrantComputer(ComputerGrantArguments {
            computer: laptop,
            bot: worker_bot,
        }),
    )))
    .await
    .expect("Bot space_grant_computer succeeds without approval card");

    {
        let state = space.plane.state.read().unwrap();
        assert!(state.has_computer_grant(laptop, worker_bot));
        assert!(
            !state
                .first_use_allowed
                .contains(&(worker_bot, owner_id, laptop)),
            "Bot-initiated space_grant_computer must NOT populate first_use_allowed"
        );
    }

    // 2. Next `shell` call by `worker_bot` on `laptop` must still require
    // `FirstUseLocal` human approval rather than auto-executing.
    let (frames, _incoming) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_version(
        laptop,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    space
        .plane
        .state
        .write()
        .unwrap()
        .attended_runs
        .insert(worker_run);
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let shell_call = LoopCall {
        call: "call-shell".to_owned(),
        tool: "shell".to_owned(),
        arguments: json!({"command": "echo hi", "computer": "Laptop"}),
        ..LoopCall::default()
    };
    let shell_action = Id::new();
    let mut recorder = vault_recorder(
        &space,
        &model,
        (owner_id, worker_bot, worker_chat, worker_run),
        vec![shell_call.clone()],
    );
    let decision = recorder
        .approve(1, &shell_call, shell_action, &[], false)
        .await
        .expect("approve succeeds");
    assert!(
        matches!(decision, neha_loop::Authorization::Wait(_)),
        "shell on Bot-granted AskFirst Local computer must require human approval, got {decision:?}"
    );
    let card = space
        .plane
        .store
        .reader()
        .approval_for_action(worker_run, shell_action)
        .await
        .unwrap()
        .expect("waiting approval card recorded");
    assert_eq!(card.reason, neha::record::ApprovalReason::FirstUseLocal);

    // 3. Contrast: explicit human `CommandCall::ComputerGrantAdd` settles
    // first-use consent on the granted Local computer.
    execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: laptop_human,
            bot: worker_bot,
        },
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .first_use_allowed
            .contains(&(worker_bot, owner_id, laptop_human)),
        "explicit human ComputerGrantAdd settles Local first-use consent"
    );
}
