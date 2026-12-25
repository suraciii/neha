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
        channel_kind: None,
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

#[tokio::test]
async fn two_computers_lock_same_named_bots_in_their_own_folders() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();

    let first = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("Scout", fixture.laptop)),
    )
    .await
    .unwrap();
    assert_eq!(first.result["bot"]["workspace_dir"], "Scout");
    let second = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("Scout", fixture.second_laptop)),
    )
    .await
    .unwrap();
    assert_eq!(
        second.result["bot"]["workspace_dir"], "Scout",
        "another Computer's Scout does not take a suffixed folder"
    );
    let first_id: Id = first.result["bot"]["id"].as_str().unwrap().parse().unwrap();
    let second_id: Id = second.result["bot"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    {
        use neha_record::store::RecordBackend as _;
        let reader = fixture.space.plane.store.reader();
        let laptop = reader
            .bot_workspace_dir_reservations(fixture.laptop, Vec::new())
            .await
            .expect("the laptop's folder reservations read");
        assert_eq!(laptop.get("scout").copied().flatten(), Some(first_id));
        let second_laptop = reader
            .bot_workspace_dir_reservations(fixture.second_laptop, Vec::new())
            .await
            .expect("the second laptop's folder reservations read");
        assert_eq!(
            second_laptop.get("scout").copied().flatten(),
            Some(second_id)
        );
    }

    // Moving one onto the other's folder would make two Bots share files.
    let refused_live = refused(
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
        .await,
    );
    assert_eq!(refused_live.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        refused_live
            .message()
            .contains("already uses this Bot's folder")
    );

    // Deleting the target's Bot keeps its folder reserved: a same-named Bot
    // from another Computer must not move into a directory that may still
    // hold the deleted Bot's files.
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotDelete { bot: second_id },
    )
    .await
    .unwrap();
    {
        use neha_record::store::RecordBackend as _;
        let reservations = fixture
            .space
            .plane
            .store
            .reader()
            .bot_workspace_dir_reservations(fixture.second_laptop, vec!["scout".to_owned()])
            .await
            .expect("the deleted Bot's tombstone reads");
        assert_eq!(
            reservations.get("scout").copied(),
            Some(Some(second_id)),
            "the deleted Bot's folder stays reserved as its tombstone"
        );
    }
    let refused_after_delete = refused(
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
        .await,
    );
    assert_eq!(
        refused_after_delete.code(),
        neha::error::ErrorCode::InvalidArgument
    );
    assert!(
        refused_after_delete
            .message()
            .contains("already reserves this Bot's folder"),
        "a deleted Bot's folder tombstone must refuse a same-named move: {}",
        refused_after_delete.message()
    );
}

#[tokio::test]
async fn a_bot_may_move_to_an_exclusive_computer_it_alone_is_granted() {
    let space = crate::commands::fixtures::TestSpace::open().await;
    let owner = account(true);
    let source = Id::new();
    let target = Id::new();
    let bot = Id::new();
    space
        .record(
            Id::new(),
            "exclusive-own-grant-setup",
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
                        "computer": source,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/home/ada/source",
                        "name": "Source",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": target,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/home/ada/target",
                        "name": "Target",
                        "sharing": "exclusive",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": source,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerGrantAdded,
                    Author::User(owner.id),
                    json!({"computer": target, "bot": bot}),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    let context = space.context();
    let result = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: target,
        },
    )
    .await
    .unwrap();
    assert_eq!(result.result["bot"]["computer"], json!(target));
}
#[tokio::test]
async fn deleting_a_bot_removes_only_an_empty_process_local_hosted_folder() {
    let space = crate::commands::fixtures::TestSpace::open().await;
    let owner = account(true);
    let hosted = Id::new();
    space
        .record(
            Id::new(),
            "hosted-bot-dir-setup",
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
                        "computer": hosted,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "workspaces/hosted",
                        "name": "Hosted",
                        "sharing": "shared",
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    let context = space.context();
    let session = session();
    let create = |name: &str| {
        let context = &context;
        let owner = &owner;
        let session = &session;
        let name = name.to_owned();
        async move {
            execute(
                context,
                owner,
                session,
                Id::new(),
                CommandCall::BotCreate(create_bot(&name, hosted)),
            )
            .await
            .unwrap()
        }
    };
    let root = space
        .home
        .root()
        .join("workspaces")
        .join(hosted.to_string());
    std::fs::create_dir_all(&root).unwrap();

    let delete = |bot: Id, command: Id| {
        let context = &context;
        let owner = &owner;
        let session = &session;
        async move {
            execute(
                context,
                owner,
                session,
                command,
                CommandCall::BotDelete { bot },
            )
            .await
        }
    };
    // A User's Primary Bot cannot be deleted, so create enough Bots to keep
    // three deletable ones whatever their identifier order makes Primary.
    let mut bots = Vec::new();
    for name in ["Empty", "Keeper", "Linked", "Spare"] {
        let created = create(name).await;
        let id: Id = created.result["bot"]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let folder = created.result["bot"]["workspace_dir"]
            .as_str()
            .unwrap()
            .to_owned();
        bots.push((id, folder));
    }
    let primary = space.plane.state.read().unwrap().primary_bot(owner.id);
    let mut deletable = bots
        .into_iter()
        .filter(|(id, _)| Some(*id) != primary)
        .map(|(id, folder)| (id, root.join(folder)));
    let (empty_id, empty_dir) = deletable.next().expect("a deletable Bot");
    let (full_id, full_dir) = deletable.next().expect("a second deletable Bot");

    // An empty folder is removed, and a retry of the same delete stays safe.
    std::fs::create_dir_all(&empty_dir).unwrap();
    let command = Id::new();
    delete(empty_id, command).await.unwrap();
    assert!(!empty_dir.exists(), "an empty Bot folder is removed");
    delete(empty_id, command).await.unwrap();
    assert!(!empty_dir.exists(), "a replayed delete stays idempotent");

    // A folder holding files is never touched, let alone recursively deleted.
    std::fs::create_dir_all(&full_dir).unwrap();
    std::fs::write(full_dir.join("notes.txt"), "keep").unwrap();
    delete(full_id, Id::new()).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(full_dir.join("notes.txt")).unwrap(),
        "keep",
        "a non-empty Bot folder keeps every file"
    );

    // A symlinked Bot folder is never removed or followed.
    #[cfg(unix)]
    {
        let (link_id, link_dir) = deletable.next().expect("a third deletable Bot");
        let outside = space.home.root().join("outside-bot");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, &link_dir).unwrap();
        delete(link_id, Id::new()).await.unwrap();
        assert!(
            link_dir.symlink_metadata().is_ok(),
            "a symlinked Bot folder is preserved"
        );
        assert!(outside.exists(), "the symlink target stays intact");
    }
}

#[tokio::test]
async fn unicode_named_bots_keep_their_folders_unique_on_one_computer() {
    let fixture = setup().await;
    let context = fixture.space.context();
    let session = session();
    let first = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("Über", fixture.laptop)),
    )
    .await
    .unwrap();
    assert_eq!(
        first.result["bot"]["workspace_dir"], "Über",
        "a Unicode named Bot keeps its readable folder name"
    );
    let second = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("über", fixture.laptop)),
    )
    .await
    .unwrap();
    let second_id: Id = second.result["bot"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let second_text = second_id.to_string();
    assert_eq!(
        second.result["bot"]["workspace_dir"],
        format!("über-{}", &second_text[second_text.len() - 4..]),
        "a case-folded collision on the same Computer takes the short id suffix"
    );

    // The other Computer may hold its own `Über` folder.
    let other = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotCreate(create_bot("Über", fixture.second_laptop)),
    )
    .await
    .unwrap();
    assert_eq!(other.result["bot"]["workspace_dir"], "Über");
    let other_id: Id = other.result["bot"]["id"].as_str().unwrap().parse().unwrap();
    let first_id: Id = first.result["bot"]["id"].as_str().unwrap().parse().unwrap();

    // Moving onto the live same-named Bot's folder is refused with the live
    // Bot message; the point lookup compares full Unicode lowercase names.
    let refused_live = refused(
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
        .await,
    );
    assert_eq!(refused_live.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        refused_live
            .message()
            .contains("already uses this Bot's folder"),
        "{}",
        refused_live.message()
    );

    // Deleting that Bot keeps the tombstone and refuses a later move.
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotDelete { bot: other_id },
    )
    .await
    .unwrap();
    let refused_tombstone = refused(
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
        .await,
    );
    assert_eq!(
        refused_tombstone.code(),
        neha::error::ErrorCode::InvalidArgument
    );
    assert!(
        refused_tombstone
            .message()
            .contains("already reserves this Bot's folder"),
        "{}",
        refused_tombstone.message()
    );
}
