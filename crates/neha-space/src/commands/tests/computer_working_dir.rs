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
                        "workspace": "/tmp/laptop",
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
        }),
        // Only a Local Computer has a default working folder.
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.hosted,
            sharing: None,
            default_working_dir: Some("/home/ada/project".to_owned()),
            clear_default_working_dir: false,
        }),
        // Relative, climbing, and blank folders are refused.
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("project".to_owned()),
            clear_default_working_dir: false,
        }),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: Some("/home/../etc".to_owned()),
            clear_default_working_dir: false,
        }),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer: fixture.laptop,
            sharing: None,
            default_working_dir: None,
            clear_default_working_dir: false,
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
