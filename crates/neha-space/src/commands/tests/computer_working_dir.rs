//! Command tests for a Bot's working folder and a Local Computer's default
//! working folder.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::record::ComputerSharing;
use neha::surface::{BotComputer, BotCreate, BotUpdate, CommandCall, ComputerUpdate};
use serde_json::json;

struct Fixture {
    space: TestSpace,
    owner: Account,
    laptop: Id,
    hosted: Id,
    local_bot: Id,
    hosted_bot: Id,
}

async fn setup() -> Fixture {
    setup_with_workspace("/tmp/laptop").await
}

async fn setup_with_workspace(workspace: &str) -> Fixture {
    let space = TestSpace::open().await;
    let owner = account(true);
    let (laptop, hosted, local_bot, hosted_bot) = (Id::new(), Id::new(), Id::new(), Id::new());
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
        hosted,
        local_bot,
        hosted_bot,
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
        working_dir: None,
        clear_working_dir: false,
        description: None,
        clear_description: false,
        bot,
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
        computer: None,
    }
}

fn connect_windows(space: &TestSpace, computer: Id) {
    let (frames, _incoming) = tokio::sync::mpsc::channel(1);
    space.plane.links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities {
            grants: true,
            full_access: true,
            supports_cwd: true,
            path_style: neha::folder::PathStyle::Windows,
            sandboxed: false,
        },
    );
}

#[tokio::test]
async fn a_bot_working_folder_is_set_cleared_and_validated() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();

    let created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: Some("/home/ada/project".to_owned()),
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(fixture.laptop)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(created.result["bot"]["working_dir"], "/home/ada/project");

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            working_dir: Some("/home/ada/other".to_owned()),
            ..empty_update(fixture.local_bot)
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["working_dir"], "/home/ada/other");

    let cleared = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            clear_working_dir: true,
            ..empty_update(fixture.local_bot)
        }),
    )
    .await
    .unwrap();
    assert!(cleared.result.get("working_dir").is_none());
    assert_eq!(
        fixture.space.plane.state.read().unwrap().bots[&fixture.local_bot].working_dir,
        None
    );

    for working_dir in ["project", "/home/../etc", "  "] {
        let error = refused(
            execute(
                &context,
                &fixture.owner,
                &session,
                Id::new(),
                CommandCall::BotUpdate(BotUpdate {
                    working_dir: Some(working_dir.to_owned()),
                    ..empty_update(fixture.local_bot)
                }),
            )
            .await,
        );
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }

    // A Hosted Computer has no working folder to configure.
    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotUpdate(BotUpdate {
                working_dir: Some("/home/ada/project".to_owned()),
                ..empty_update(fixture.hosted_bot)
            }),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotCreate(BotCreate {
                working_dir: Some("/home/ada/project".to_owned()),
                description: None,
                name: "Hosted".to_owned(),
                computer: Some(BotComputer::Hosted),
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            }),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);

    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotUpdate(BotUpdate {
                working_dir: Some("/home/ada/project".to_owned()),
                clear_working_dir: true,
                ..empty_update(fixture.local_bot)
            }),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn a_local_computer_default_working_folder_updates_without_sharing() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("/home/ada/project".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["default_working_dir"], "/home/ada/project");
    assert_eq!(updated.result["sharing"], "shared");
    assert_eq!(
        fixture.space.plane.state.read().unwrap().computers[&fixture.laptop]
            .default_working_dir
            .as_deref(),
        Some("/home/ada/project")
    );

    let cleared = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: None,
            clear_default_working_dir: true,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();
    assert!(cleared.result.get("default_working_dir").is_none());

    // Hosted sharing updates keep working.
    let shared = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.hosted,
            sharing: Some(ComputerSharing::Shared),
            default_working_dir: None,
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(shared.result["sharing"], "shared");

    for call in [
        // A Local Computer stays shared.
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: Some(ComputerSharing::Exclusive),
            default_working_dir: None,
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
        // Only a Local Computer has a default working folder.
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.hosted,
            sharing: None,
            default_working_dir: Some("/home/ada/project".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
        // Relative, climbing, and blank folders are refused.
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("project".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("/home/../etc".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: None,
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    ] {
        let error = refused(execute(&context, &fixture.owner, &session, Id::new(), call).await);
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }
}

#[tokio::test]
async fn a_windows_local_computer_checks_folders_in_its_path_style() {
    let fixture = setup().await;
    connect_windows(&fixture.space, fixture.laptop);
    let context = fixture.space.context();
    let session = session();

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("C:/work/project".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["default_working_dir"], "C:\\work\\project");

    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::ComputerUpdate(ComputerUpdate {
                computer: fixture.laptop,
                sharing: None,
                default_working_dir: Some("C:\\".to_owned()),
                clear_default_working_dir: false,
                screen_geometry: None,
            }),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            working_dir: Some("C:/work/project".to_owned()),
            ..empty_update(fixture.local_bot)
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["working_dir"], "C:\\work\\project");

    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::BotUpdate(BotUpdate {
                working_dir: Some("C:\\".to_owned()),
                ..empty_update(fixture.local_bot)
            }),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn an_offline_windows_local_computer_checks_folders_in_its_path_style() {
    // No daemon has greeted this Space process yet: the Workspace spelling
    // alone tells the Space that folder validation must use Windows rules.
    let fixture = setup_with_workspace(r"D:\work\ticketing").await;
    let context = fixture.space.context();
    let session = session();

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("D:/work/ticketing".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["default_working_dir"], r"D:\work\ticketing");

    let created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: Some("D:/work/project".to_owned()),
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(fixture.laptop)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(created.result["bot"]["working_dir"], r"D:\work\project");

    let updated = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            working_dir: Some(r"D:\work\ticketing".to_owned()),
            ..empty_update(fixture.local_bot)
        }),
    )
    .await
    .unwrap();
    assert_eq!(updated.result["working_dir"], r"D:\work\ticketing");

    for call in [
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("/home/ada/project".to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
        CommandCall::BotUpdate(BotUpdate {
            working_dir: Some("/home/ada/project".to_owned()),
            ..empty_update(fixture.local_bot)
        }),
    ] {
        let error = refused(execute(&context, &fixture.owner, &session, Id::new(), call).await);
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }
}

#[tokio::test]
async fn shared_readers_do_not_see_the_owners_working_folders() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();
    let bot_path = "/home/ada/project";
    let computer_path = "/home/ada/default";

    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            working_dir: Some(bot_path.to_owned()),
            ..empty_update(fixture.local_bot)
        }),
    )
    .await
    .unwrap();
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some(computer_path.to_owned()),
            clear_default_working_dir: false,
            screen_geometry: None,
        }),
    )
    .await
    .unwrap();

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
                    json!({"bot": fixture.local_bot, "access": {"kind": "everyone"}}),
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
        CommandCall::BotShow {
            bot: fixture.local_bot,
        },
    )
    .await
    .unwrap();
    assert_eq!(owner_show.result["bot"]["working_dir"], bot_path);
    assert_eq!(
        owner_show.result["computer"]["default_working_dir"],
        computer_path
    );

    let owner_bots = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotList,
    )
    .await
    .unwrap();
    let owner_row = owner_bots
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(fixture.local_bot))
        .expect("the owner sees its Bot");
    assert_eq!(owner_row["working_dir"], bot_path);

    let owner_computers = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap();
    let owner_computer = owner_computers
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(fixture.laptop))
        .expect("the owner sees its Computer");
    assert_eq!(owner_computer["default_working_dir"], computer_path);

    let member_show = execute(
        &context,
        &member,
        &session,
        Id::new(),
        CommandCall::BotShow {
            bot: fixture.local_bot,
        },
    )
    .await
    .unwrap();
    assert!(
        member_show.result["bot"].get("working_dir").is_none(),
        "a shared reader does not learn the Bot's working folder: {}",
        member_show.result
    );
    assert!(
        member_show.result["computer"]
            .get("default_working_dir")
            .is_none(),
        "a shared reader does not learn the Computer's default folder: {}",
        member_show.result
    );
    assert_eq!(member_show.result["computer"]["workspace"], "");
    let text = member_show.result.to_string();
    assert!(
        !text.contains(bot_path) && !text.contains(computer_path),
        "no owner-local path reaches the shared reader: {text}"
    );

    let member_bots = execute(&context, &member, &session, Id::new(), CommandCall::BotList)
        .await
        .unwrap();
    let member_row = member_bots
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(fixture.local_bot))
        .expect("the shared reader sees the Bot");
    assert!(member_row.get("working_dir").is_none(), "{member_row}");
    assert!(
        !member_bots.result.to_string().contains(bot_path),
        "the Bot list leaks no working folder: {}",
        member_bots.result
    );

    let member_computers = execute(
        &context,
        &member,
        &session,
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap();
    assert!(
        member_computers
            .result
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != json!(fixture.laptop)),
        "the owner's Computer is not in a shared reader's list: {}",
        member_computers.result
    );
    assert!(
        !member_computers.result.to_string().contains(computer_path),
        "the Computer list leaks no default folder: {}",
        member_computers.result
    );
}
