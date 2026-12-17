//! Command tests for a Bot's locked Workspace folder and a Local Computer's
//! working directory.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::surface::{BotComputer, BotCreate, BotUpdate, CommandCall, ComputerUpdate};
use serde_json::json;

struct Fixture {
    space: TestSpace,
    owner: Account,
    laptop: Id,
    second_laptop: Id,
    hosted: Id,
    local_bot: Id,
}

async fn setup() -> Fixture {
    setup_with_workspace("/home/ada/private").await
}

async fn setup_with_workspace(workspace: &str) -> Fixture {
    let space = TestSpace::open().await;
    let owner = account(true);
    let (laptop, second_laptop, hosted, local_bot, hosted_bot) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "working-dir-setup",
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
                        "computer": laptop,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": workspace,
                        "name": "Laptop",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": second_laptop,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/home/ada/second",
                        "name": "Desk",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": hosted,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "workspaces/hosted",
                        "name": "Hosted",
                        "sharing": "exclusive",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": local_bot,
                        "owner": owner.id,
                        "name": "Local Bot",
                        "computer": laptop,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": hosted_bot,
                        "owner": owner.id,
                        "name": "Hosted Bot",
                        "computer": hosted,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    Fixture {
        space,
        owner,
        laptop,
        second_laptop,
        hosted,
        local_bot,
    }
}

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

/// A Bot update that changes nothing yet, for a caller to name its one change.
fn empty_update(bot: Id) -> BotUpdate {
    BotUpdate {
        bot,
        computer: None,
        name: None,
        picture: None,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        reset_model: false,
        reset_thinking: false,
        response_mode: None,
        manage_bots: None,
        instructions: None,
        clear_instructions: false,
        description: None,
        clear_description: false,
    }
}

fn create_bot(name: &str, computer: Id) -> BotCreate {
    BotCreate {
        name: name.to_owned(),
        computer: Some(BotComputer::Id(computer)),
        thinking: None,
        model: None,
        picture: None,
        instructions: None,
        description: None,
    }
}

#[tokio::test]
async fn a_created_bot_locks_a_readable_folder_and_keeps_it_across_changes() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();

    let first = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("英语备课", fixture.laptop)),
    )
    .await
    .unwrap();
    assert_eq!(first.result["bot"]["workspace_dir"], "英语备课");
    let first_id: Id = first.result["bot"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        fixture.space.plane.state.read().unwrap().bots[&first_id]
            .workspace_dir
            .as_deref(),
        Some("英语备课")
    );

    // A second Bot with the same name takes the four-character suffix of its
    // own identifier, so macOS and Windows never see one folder.
    let second = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("英语备课", fixture.laptop)),
    )
    .await
    .unwrap();
    let second_id: Id = second.result["bot"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let second_folder = second.result["bot"]["workspace_dir"].as_str().unwrap();
    let id_text = second_id.to_string();
    assert_eq!(
        second_folder,
        format!("英语备课-{}", &id_text[id_text.len() - 4..]),
        "{second_folder}"
    );

    // A Windows device name or the shared folder never becomes a Bot folder.
    for name in ["CON", "shared"] {
        let created = execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotCreate(create_bot(name, fixture.laptop)),
        )
        .await
        .unwrap();
        let folder = created.result["bot"]["workspace_dir"].as_str().unwrap();
        assert!(folder.starts_with(&format!("{name}-")), "{folder}");
    }

    // Renaming and moving the Bot never move its folder or its files.
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            name: Some("Renamed".to_owned()),
            ..empty_update(first_id)
        }),
    )
    .await
    .unwrap();
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotMove {
            bot: first_id,
            computer: fixture.second_laptop,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        fixture.space.plane.state.read().unwrap().bots[&first_id]
            .workspace_dir
            .as_deref(),
        Some("英语备课")
    );
}

#[tokio::test]
async fn a_bot_recorded_before_locked_folders_keeps_using_its_identifier() {
    let fixture = setup().await;
    let state = fixture.space.plane.state.read().unwrap();
    let bot = &state.bots[&fixture.local_bot];
    assert_eq!(bot.workspace_dir, None);
    assert_eq!(bot.effective_workspace_dir(), fixture.local_bot.to_string());
}

#[tokio::test]
async fn shared_readers_do_not_see_the_owners_workspace_folders() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();
    let computer_path = "/home/ada/private";

    let created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("Scout", fixture.laptop)),
    )
    .await
    .unwrap();
    let bot_id: Id = created.result["bot"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(created.result["bot"]["workspace_dir"], "Scout");

    let member = account(false);
    fixture
        .space
        .record(
            Id::new(),
            "working-folder-share",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(fixture.owner.id),
                    json!({"bot": bot_id, "access": {"kind": "everyone"}}),
                ),
            ],
            json!({}),
        )
        .await;

    let owner_show = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotShow { bot: bot_id },
    )
    .await
    .unwrap();
    assert_eq!(owner_show.result["bot"]["workspace_dir"], "Scout");
    assert_eq!(owner_show.result["computer"]["workspace"], computer_path);

    let member_show = execute(
        &context,
        &member,
        &session,
        Id::new(),
        CommandCall::BotShow { bot: bot_id },
    )
    .await
    .unwrap();
    assert!(
        member_show.result["bot"].get("workspace_dir").is_none(),
        "a shared reader does not learn the Bot's folder: {}",
        member_show.result
    );
    assert_eq!(member_show.result["computer"]["workspace"], "");
    let text = member_show.result.to_string();
    assert!(!text.contains(computer_path), "{text}");
}

#[tokio::test]
async fn a_working_directory_change_is_validated_before_any_daemon_round_trip() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();
    let update = |computer, workspace: &str| {
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer,
            sharing: None,
            workspace: Some(workspace.to_owned()),
            screen_geometry: None,
        })
    };

    for (workspace, expected) in [
        ("/", "cannot be a root directory"),
        ("relative/dir", "must be an absolute path"),
        ("/home/ada/../etc", "cannot contain `..`"),
        ("/home/ada/\u{7}notes", "cannot contain control characters"),
    ] {
        let error = refused(
            execute(
                &context,
                &fixture.owner,
                &session,
                Id::new(),
                update(fixture.laptop, workspace),
            )
            .await,
        );
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(error.message().contains(expected), "{}", error.message());
    }

    // A Hosted Computer has no owner-set working directory.
    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            update(fixture.hosted, "/home/ada/project"),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(
        error.message(),
        "only a Local or SSH Computer changes its working directory"
    );

    // An offline Local Computer is refused without changing the record.
    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            update(fixture.laptop, "/home/ada/project"),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("offline"),
        "an offline Computer is refused clearly: {}",
        error.message()
    );
    assert_eq!(
        fixture.space.plane.state.read().unwrap().computers[&fixture.laptop].workspace,
        "/home/ada/private"
    );
}
