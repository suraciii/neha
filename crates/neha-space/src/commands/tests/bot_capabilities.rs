//! Primary Bot Plugin and Skill assembly through the Space management tools.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_loop::tools::{
    SPACE_CREATE_BOT, SPACE_UPDATE_BOT, SpaceManagementCall, space_management_call,
};
use serde_json::{Value, json};

use super::super::fixtures::TestSpace;
use super::super::management;
use super::test_support::{primary_bot_fixture, run_log_for};
use crate::error::ApiError;

/// The Primary Bot of one fresh Space, with an owned Local Computer.
struct Primary {
    owner: Id,
    bot: Id,
    chat: Id,
    run: Id,
    computer: Id,
}

/// Records one owned Local Computer.
async fn owned_local_computer(space: &TestSpace, owner: Id) -> Id {
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "owned-local-computer",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "",
                    "name": "MacBook",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            json!({}),
        )
        .await;
    computer
}

/// Opens a Space and records one Primary Bot for `owner`, admin or Member.
async fn primary(space: &TestSpace, owner: Id, name: &str, admin: bool) -> Primary {
    let (owner, bot, chat, run, _) = primary_bot_fixture(space, owner, name, admin, &[]).await;
    let computer = owned_local_computer(space, owner).await;
    Primary {
        owner,
        bot,
        chat,
        run,
        computer,
    }
}

/// Records an approved Space management card for one action, as the engine
/// does before it dispatches a gated call.
async fn approve_action(
    space: &TestSpace,
    primary: &Primary,
    action: Id,
    call: &SpaceManagementCall,
) {
    let computer = {
        let state = space.plane.state.read().unwrap();
        state.bots[&primary.bot].computer
    };
    let approval = Id::new();
    space
        .record(
            Id::new(),
            "approve-capability-action",
            vec![
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(primary.bot),
                    json!({
                        "approval": approval,
                        "run": primary.run,
                        "bot": primary.bot,
                        "computer": computer,
                        "chat": primary.chat,
                        "acting": primary.owner,
                        "action": action,
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": call.name(),
                        "arguments": call,
                        "summary": "test Space management card",
                        "reason": "space_management",
                        "ambiguous": false,
                        "rule": null,
                        "lasting_scope": null,
                        "cautions": [],
                    }),
                )
                .acting(primary.owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(primary.owner),
                    json!({
                        "approval": approval,
                        "run": primary.run,
                        "allow": true,
                        "lasting": false,
                        "user": primary.owner,
                    }),
                )
                .acting(primary.owner),
            ],
            json!({}),
        )
        .await;
}

/// Runs one management call inside the command lock-order root, approving its
/// card first unless `approved` is false.
async fn call_with_approval(
    space: &TestSpace,
    primary: &Primary,
    action: Id,
    call: SpaceManagementCall,
    approved: bool,
) -> Result<Value, ApiError> {
    if approved
        && space
            .plane
            .store
            .reader()
            .approval_for_action(primary.run, action)
            .await
            .unwrap()
            .is_none()
    {
        approve_action(space, primary, action, &call).await;
    }
    let log = run_log_for(
        space,
        (primary.owner, primary.bot, primary.chat, primary.run),
    );
    crate::commands::command_root(Box::pin(management::tool(&space.plane, &log, action, call)))
        .await
}

/// Runs one management call as the Primary Bot's Run with its card approved.
async fn call(
    space: &TestSpace,
    primary: &Primary,
    action: Id,
    call: SpaceManagementCall,
) -> Result<Value, ApiError> {
    call_with_approval(space, primary, action, call, true).await
}

fn create_call(name: &str, computer: Id, plugins: &[&str], skills: &[&str]) -> SpaceManagementCall {
    space_management_call(
        SPACE_CREATE_BOT,
        &json!({
            "name": name,
            "computer": computer,
            "plugins": plugins,
            "skills": skills,
        }),
    )
    .unwrap()
}

fn update_call(
    bot: Id,
    enable_plugins: &[&str],
    disable_plugins: &[&str],
    enable_skills: &[Id],
    disable_skills: &[Id],
) -> SpaceManagementCall {
    let mut arguments = json!({"bot": bot});
    if !enable_plugins.is_empty() {
        arguments["enable_plugins"] = json!(enable_plugins);
    }
    if !disable_plugins.is_empty() {
        arguments["disable_plugins"] = json!(disable_plugins);
    }
    if !enable_skills.is_empty() {
        arguments["enable_skills"] = json!(enable_skills);
    }
    if !disable_skills.is_empty() {
        arguments["disable_skills"] = json!(disable_skills);
    }
    space_management_call(SPACE_UPDATE_BOT, &arguments).unwrap()
}

/// Returns the events one command wrote, in record order.
async fn command_events(space: &TestSpace, command: Id) -> Vec<neha::record::Event> {
    space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| event.command == Some(command))
        .collect()
}

#[tokio::test]
async fn creating_a_bot_with_coding_installs_and_binds_it_atomically() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let action = Id::new();
    let arguments = create_call("Neha Dev", primary.computer, &["coding"], &[]);
    let answer = call(&space, &primary, action, arguments.clone())
        .await
        .expect("the Admin installs and binds coding in one call");
    assert_eq!(answer["installed_plugins"], json!(["coding"]));
    assert_eq!(answer["enabled_plugins"], json!(["coding"]));
    assert_eq!(answer["enabled_skills"], json!(["coding"]));
    assert_eq!(answer["disabled_plugins"], json!([]));
    assert_eq!(answer["disabled_skills"], json!([]));
    assert_eq!(answer["needs_connection"], json!([]));
    let new_bot: Id = serde_json::from_value(answer["bot"]["id"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        let plugin = &state.plugins[0];
        assert_eq!(plugin.name, "coding");
        assert_eq!(plugin.source, crate::builtin_plugins::OFFICIAL);
        assert!(plugin.enabled);
        let skills = state.skills_of(new_bot);
        assert_eq!(
            skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"]
        );
        let coding = state
            .skills
            .iter()
            .find(|skill| skill.name == "coding")
            .expect("coding carries its Skill");
        assert_eq!(
            coding
                .scripts
                .iter()
                .map(|script| (script.name.as_str(), script.read_only))
                .collect::<Vec<_>>(),
            vec![("coding-observe.mjs", true)],
            "coding carries only its read-only observer"
        );
    }
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    let created = events
        .iter()
        .find(|event| event.kind == EventKind::BotCreated && event.data["bot"] == json!(new_bot))
        .expect("the new Bot is recorded");
    let command = created
        .command
        .expect("the tool's command names its events");
    let kinds = command_events(&space, command)
        .await
        .into_iter()
        .map(|event| event.kind)
        .collect::<Vec<_>>();
    for expected in [
        EventKind::PluginInstalled,
        EventKind::SkillAdded,
        EventKind::BotCreated,
        EventKind::ChatCreated,
        EventKind::BotSkillEnabled,
    ] {
        assert!(
            kinds.contains(&expected),
            "the one append holds {expected:?}: {kinds:?}"
        );
    }
    assert!(
        !kinds.contains(&EventKind::McpServerAdded),
        "coding brings no MCP server: {kinds:?}"
    );

    // Replaying the same action answers from the recorded result and writes
    // no second install or enablement.
    let before = command_events(&space, command).await.len();
    let replay = call(&space, &primary, action, arguments)
        .await
        .expect("the recorded action replays");
    assert_eq!(replay, answer);
    assert_eq!(command_events(&space, command).await.len(), before);
}

#[tokio::test]
async fn an_mcp_plugin_reports_needs_connection_and_list_capabilities() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let answer = call(
        &space,
        &primary,
        Id::new(),
        create_call("Neha Dev", primary.computer, &["github"], &[]),
    )
    .await
    .expect("the Admin installs and binds github in one call");
    assert_eq!(answer["installed_plugins"], json!(["github"]));
    assert_eq!(answer["enabled_plugins"], json!(["github"]));
    assert_eq!(answer["enabled_skills"], json!(["github"]));
    assert_eq!(answer["needs_connection"], json!(["github"]));
    let new_bot: Id = serde_json::from_value(answer["bot"]["id"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let server_id = state.bots[&new_bot].mcps[0];
        let server = state.mcp(server_id).unwrap();
        assert_eq!(server.name, "github-mcp");
        assert!(server.auth_required);
    }

    let listed = call_with_approval(
        &space,
        &primary,
        Id::new(),
        SpaceManagementCall::ListCapabilities,
        false,
    )
    .await
    .expect("the installed Plugin is listed");
    let installed = listed["installed_plugins"].as_array().unwrap();
    let github = installed
        .iter()
        .find(|plugin| plugin["name"] == "github")
        .expect("github is installed");
    assert_eq!(github["enabled"], json!(true));
    assert_eq!(github["requires_confirmation"], json!(true));
    assert_eq!(github["skills"], json!(["github"]));
    assert_eq!(
        github["mcps"],
        json!([{"name": "github-mcp", "connected": false}])
    );
    assert!(
        github["description"]
            .as_str()
            .is_some_and(|text| text.contains("GitHub")),
        "{github}"
    );
    assert!(
        !listed["available_plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|plugin| plugin["name"] == "github"),
        "an installed official Plugin leaves available_plugins: {listed}"
    );

    // A sign-in-required package that does not rely on a lazy handshake still
    // reports the connection need and shows as unconnected.
    let linear = call(
        &space,
        &primary,
        Id::new(),
        create_call("Linear Dev", primary.computer, &["linear"], &[]),
    )
    .await
    .expect("the Admin installs and binds linear in one call");
    assert_eq!(linear["installed_plugins"], json!(["linear"]));
    assert_eq!(linear["needs_connection"], json!(["linear"]));
    assert_eq!(linear["enabled_skills"], json!([]));
    let linear_bot: Id = serde_json::from_value(linear["bot"]["id"].clone()).unwrap();
    let linear_server = {
        let state = space.plane.state.read().unwrap();
        state.bots[&linear_bot].mcps[0]
    };
    space
        .plane
        .secrets
        .store_mcp_credential(linear_server, Some(owner), "linear-token")
        .await
        .unwrap();
    let listed = call_with_approval(
        &space,
        &primary,
        Id::new(),
        SpaceManagementCall::ListCapabilities,
        false,
    )
    .await
    .unwrap();
    let listed_linear = listed["installed_plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|plugin| plugin["name"] == "linear")
        .expect("linear is installed");
    assert_eq!(
        listed_linear["mcps"],
        json!([{"name": "linear-mcp", "connected": true}])
    );
    let second = call(
        &space,
        &primary,
        Id::new(),
        create_call("Linear Dev Two", primary.computer, &["linear"], &[]),
    )
    .await
    .expect("an already connected Plugin binds without a login prompt");
    assert_eq!(second["enabled_plugins"], json!(["linear"]));
    assert_eq!(second["needs_connection"], json!([]));
}

#[tokio::test]
async fn a_member_cannot_install_an_official_plugin_but_can_enable_an_installed_one() {
    let space = TestSpace::open().await;
    let admin_id = Id::new();
    let admin = primary(&space, admin_id, "Ada", true).await;
    call(
        &space,
        &admin,
        Id::new(),
        create_call("Neha Dev", admin.computer, &["coding"], &[]),
    )
    .await
    .expect("the Admin installs coding");

    let member_id = Id::new();
    let member = primary(&space, member_id, "Eve", false).await;
    // `coding` carries its read-only observer script, so enabling it is a
    // reviewed change even for an installed Space Plugin; the Member keeps
    // the authority to enable it.
    let enabled = call_with_approval(
        &space,
        &member,
        Id::new(),
        create_call("Member Dev", member.computer, &["coding"], &[]),
        true,
    )
    .await
    .expect("a Member enables an installed Space Plugin");
    assert_eq!(enabled["installed_plugins"], json!([]));
    assert_eq!(enabled["enabled_plugins"], json!(["coding"]));
    assert_eq!(enabled["enabled_skills"], json!(["coding"]));

    let refused = call_with_approval(
        &space,
        &member,
        Id::new(),
        create_call("Member Dev 2", member.computer, &["linear"], &[]),
        false,
    )
    .await
    .expect_err("a Member cannot install an uninstalled official Plugin");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
    assert!(
        refused.message().contains("Admin"),
        "the refusal says who can install: {}",
        refused.message()
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.plugins.iter().all(|plugin| plugin.name != "linear"));
    }

    let admin_bot: Id = {
        let state = space.plane.state.read().unwrap();
        state
            .bots
            .iter()
            .find(|(_, bot)| bot.owner == admin.owner && bot.name == "Neha Dev")
            .map(|(id, _)| *id)
            .unwrap()
    };
    let refused = call(
        &space,
        &member,
        Id::new(),
        update_call(admin_bot, &["coding"], &[], &[], &[]),
    )
    .await
    .expect_err("a Member cannot change another User's Bot");
    assert_eq!(refused.code(), neha::error::ErrorCode::NotFound);
}

#[tokio::test]
async fn updating_a_bot_changes_only_its_own_plugins_and_skills() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let first = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev One", primary.computer, &["coding"], &[]),
    )
    .await
    .expect("the first Bot installs and enables coding");
    let first_bot: Id = serde_json::from_value(first["bot"]["id"].clone()).unwrap();
    let second = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev Two", primary.computer, &[], &[]),
    )
    .await
    .expect("the second Bot starts bare");
    let second_bot: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();

    let action = Id::new();
    let enable = update_call(second_bot, &["coding"], &[], &[], &[]);
    let enabled = call(&space, &primary, action, enable.clone())
        .await
        .expect("the second Bot enables coding");
    assert_eq!(enabled["installed_plugins"], json!([]));
    assert_eq!(enabled["enabled_plugins"], json!(["coding"]));
    assert_eq!(enabled["enabled_skills"], json!(["coding"]));
    let expected_skills = {
        let state = space.plane.state.read().unwrap();
        state.bots[&second_bot].skills.clone()
    };
    assert_eq!(
        enabled["skills"],
        json!(expected_skills),
        "the Bot view in the answer names the skills the call enabled"
    );
    assert_eq!(enabled["mcps"], json!([]));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state
                .skills_of(second_bot)
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"]
        );
        assert_eq!(
            state
                .skills_of(first_bot)
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"]
        );
        assert_eq!(state.plugins.len(), 1);
        assert!(state.plugins[0].enabled);
    }

    // Replaying the update answers from the record without another event.
    let events_before = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events
        .iter()
        .filter(|event| {
            event.kind == EventKind::BotSkillEnabled && event.data["bot"] == json!(second_bot)
        })
        .count();
    let replay = call(&space, &primary, action, enable)
        .await
        .expect("the recorded update replays");
    assert_eq!(replay, enabled);
    let after_events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    assert_eq!(
        after_events
            .iter()
            .filter(|event| {
                event.kind == EventKind::BotSkillEnabled && event.data["bot"] == json!(second_bot)
            })
            .count(),
        events_before,
        "a replay writes no second enablement"
    );

    let disable = update_call(second_bot, &[], &["coding"], &[], &[]);
    let disabled = call(&space, &primary, Id::new(), disable)
        .await
        .expect("the second Bot stops using coding");
    assert_eq!(disabled["disabled_plugins"], json!(["coding"]));
    assert_eq!(disabled["disabled_skills"], json!(["coding"]));
    assert_eq!(disabled["skills"], json!([]));
    assert_eq!(disabled["mcps"], json!([]));
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.skills_of(second_bot).is_empty());
        assert_eq!(
            state
                .skills_of(first_bot)
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"],
            "disabling one Bot leaves the other Bot and the Space package alone"
        );
        assert_eq!(state.plugins.len(), 1);
        assert!(state.plugins[0].enabled);
    }
}

#[tokio::test]
async fn updating_a_bot_installs_an_official_plugin_atomically() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let created = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev", primary.computer, &[], &[]),
    )
    .await
    .unwrap();
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let updated = call(
        &space,
        &primary,
        Id::new(),
        update_call(bot, &["coding"], &[], &[], &[]),
    )
    .await
    .expect("an Admin installs and enables coding on an existing Bot");
    assert_eq!(updated["installed_plugins"], json!(["coding"]));
    assert_eq!(updated["enabled_plugins"], json!(["coding"]));
    assert_eq!(updated["enabled_skills"], json!(["coding"]));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.plugins.len(), 1);
        assert!(
            state
                .skills_of(bot)
                .iter()
                .any(|skill| skill.name == "coding"),
            "the new package and the Bot binding land together"
        );
    }
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    let enabled = events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::BotSkillEnabled)
        .expect("the Bot's skill enablement is recorded");
    let command = enabled.command.unwrap();
    let kinds = command_events(&space, command)
        .await
        .into_iter()
        .map(|event| event.kind)
        .collect::<Vec<_>>();
    for expected in [
        EventKind::PluginInstalled,
        EventKind::SkillAdded,
        EventKind::BotSkillEnabled,
    ] {
        assert!(
            kinds.contains(&expected),
            "one append holds {expected:?}: {kinds:?}"
        );
    }
    assert!(
        !kinds.contains(&EventKind::BotCreated),
        "an update records no second Bot: {kinds:?}"
    );
}

#[tokio::test]
async fn a_bot_update_refuses_foreign_skills_conflicts_and_foreign_servers() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let first = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev One", primary.computer, &[], &[]),
    )
    .await
    .unwrap();
    let first_bot: Id = serde_json::from_value(first["bot"]["id"].clone()).unwrap();
    let second = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev Two", primary.computer, &[], &[]),
    )
    .await
    .unwrap();
    let second_bot: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();

    // Another Bot's private Skill is refused by identifier.
    let private_skill = Id::new();
    space
        .record(
            Id::new(),
            "private-skill",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner),
                json!({
                    "skill": private_skill,
                    "library": "bot",
                    "bot": first_bot,
                    "name": "first-only",
                    "description": "Only for the first Bot.",
                    "body": "Private.",
                    "scripts": [],
                    "plugin": null,
                }),
            )],
            json!({}),
        )
        .await;
    let refused = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &[], &[], &[private_skill], &[]),
    )
    .await
    .expect_err("another Bot's private Skill is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);

    // A Space Skill cannot join a Bot that already holds a Skill under the
    // same name.
    let own_skill = Id::new();
    let space_skill = Id::new();
    space
        .record(
            Id::new(),
            "conflicting-skills",
            vec![
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner),
                    json!({
                        "skill": own_skill,
                        "library": "bot",
                        "bot": second_bot,
                        "name": "shared",
                        "description": "The Bot's own.",
                        "body": "Own.",
                        "scripts": [],
                        "plugin": null,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotSkillEnabled,
                    Author::User(owner),
                    json!({"bot": second_bot, "skill": own_skill}),
                ),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner),
                    json!({
                        "skill": space_skill,
                        "library": "space",
                        "bot": null,
                        "name": "shared",
                        "description": "The Space's.",
                        "body": "Space.",
                        "scripts": [],
                        "plugin": null,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let refused = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &[], &[], &[space_skill], &[]),
    )
    .await
    .expect_err("two Skills under one name are refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        refused.message().contains("skill under this name"),
        "{}",
        refused.message()
    );

    // A server another User connected is not a Bot's to enable through a
    // package.
    let foreign_user = Id::new();
    let foreign_server = Id::new();
    let foreign_plugin = Id::new();
    space
        .record(
            Id::new(),
            "foreign-server",
            vec![
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(foreign_user),
                    json!({
                        "server": foreign_server,
                        "name": "foreign-mcp",
                        "url": "https://example.com/mcp",
                        "scope": "user",
                        "user": foreign_user,
                        "by": foreign_user,
                    }),
                ),
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(foreign_user),
                    json!({
                        "plugin": foreign_plugin,
                        "name": "foreign-plugin",
                        "version": "1.0.0",
                        "digest": "c".repeat(64),
                        "source": "https://example.com/acme/foreign@abc1234",
                        "servers": [foreign_server],
                        "skills": [],
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let refused = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &["foreign-plugin"], &[], &[], &[]),
    )
    .await
    .expect_err("another User's personal MCP server is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
}

#[tokio::test]
async fn official_install_refuses_collisions_and_same_call_binding_works() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let first_primary = primary(&space, owner, "Ada", true).await;
    let existing = Id::new();
    space
        .record(
            Id::new(),
            "space-skill-coding",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner),
                json!({
                    "skill": existing,
                    "library": "space",
                    "bot": null,
                    "name": "coding",
                    "description": "An existing Space skill.",
                    "body": "Mine.",
                    "scripts": [],
                    "plugin": null,
                }),
            )],
            json!({}),
        )
        .await;
    let refused = call(
        &space,
        &first_primary,
        Id::new(),
        create_call("Dev", first_primary.computer, &["coding"], &[]),
    )
    .await
    .expect_err("a colliding Skill refuses the official install");
    assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        refused
            .message()
            .contains("could not be installed completely"),
        "{}",
        refused.message()
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.plugins.is_empty());
        assert!(state.bots.values().all(|bot| bot.name != "Dev"));
    }

    // A Plugin and an explicit Skill from the same fresh install resolve
    // together, and the skill is enabled once.
    let fresh = TestSpace::open().await;
    let owner = Id::new();
    let fresh_primary = primary(&fresh, owner, "Ada", true).await;
    let answer = call(
        &fresh,
        &fresh_primary,
        Id::new(),
        create_call("Dev", fresh_primary.computer, &["coding"], &["coding"]),
    )
    .await
    .expect("a Plugin and its Skill are requested in one call");
    assert_eq!(answer["installed_plugins"], json!(["coding"]));
    assert_eq!(answer["enabled_plugins"], json!(["coding"]));
    assert_eq!(answer["enabled_skills"], json!(["coding"]));
    let bot: Id = serde_json::from_value(answer["bot"]["id"].clone()).unwrap();
    {
        let state = fresh.plane.state.read().unwrap();
        assert_eq!(
            state
                .skills_of(bot)
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["coding"]
        );
    }
    let events = fresh
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::BotSkillEnabled && event.data["bot"] == json!(bot)
            })
            .count(),
        1,
        "the Skill is enabled once even when named twice"
    );
}

#[tokio::test]
async fn plugin_components_respect_skill_and_server_ownership() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let first = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev One", primary.computer, &[], &[]),
    )
    .await
    .unwrap();
    let first_bot: Id = serde_json::from_value(first["bot"]["id"].clone()).unwrap();
    let second = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev Two", primary.computer, &[], &[]),
    )
    .await
    .unwrap();
    let second_bot: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();

    let private_skill = Id::new();
    let foreign_user = Id::new();
    let foreign_server = Id::new();
    let leaky_skill_plugin = Id::new();
    let leaky_mcp_plugin = Id::new();
    space
        .record(
            Id::new(),
            "leaky-plugins",
            vec![
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner),
                    json!({
                        "skill": private_skill,
                        "library": "bot",
                        "bot": first_bot,
                        "name": "first-only",
                        "description": "Only for the first Bot.",
                        "body": "Private.",
                        "scripts": [],
                        "plugin": null,
                    }),
                ),
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(foreign_user),
                    json!({
                        "server": foreign_server,
                        "name": "foreign-mcp",
                        "url": "https://example.com/mcp",
                        "scope": "user",
                        "user": foreign_user,
                        "by": foreign_user,
                    }),
                ),
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(owner),
                    json!({
                        "plugin": leaky_skill_plugin,
                        "name": "leaky-skill",
                        "version": "1.0.0",
                        "digest": "d".repeat(64),
                        "source": "https://example.com/acme/leaky-skill@abc1234",
                        "servers": [],
                        "skills": [private_skill],
                    }),
                ),
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(owner),
                    json!({
                        "plugin": leaky_mcp_plugin,
                        "name": "leaky-mcp",
                        "version": "1.0.0",
                        "digest": "e".repeat(64),
                        "source": "https://example.com/acme/leaky-mcp@abc1234",
                        "servers": [foreign_server],
                        "skills": [],
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let refused = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &["leaky-skill"], &[], &[], &[]),
    )
    .await
    .expect_err("a plugin-linked private Skill is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
    let refused = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &["leaky-mcp"], &[], &[], &[]),
    )
    .await
    .expect_err("a plugin-linked foreign User MCP is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);

    let listed = call_with_approval(
        &space,
        &primary,
        Id::new(),
        SpaceManagementCall::ListCapabilities,
        false,
    )
    .await
    .unwrap();
    let installed = listed["installed_plugins"].as_array().unwrap();
    let leaky_skill = installed
        .iter()
        .find(|plugin| plugin["name"] == "leaky-skill")
        .unwrap();
    assert_eq!(
        leaky_skill["skills"],
        json!([]),
        "another Bot's private Skill stays out of installed_plugins"
    );
    let leaky_mcp = installed
        .iter()
        .find(|plugin| plugin["name"] == "leaky-mcp")
        .unwrap();
    assert_eq!(
        leaky_mcp["mcps"],
        json!([]),
        "another User's personal MCP stays out of installed_plugins"
    );

    // The owner's own personal MCP and a skill-only create both work.
    let own_server = Id::new();
    let own_plugin = Id::new();
    let notes = Id::new();
    space
        .record(
            Id::new(),
            "own-components",
            vec![
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(owner),
                    json!({
                        "server": own_server,
                        "name": "own-mcp",
                        "url": "https://example.com/mcp",
                        "scope": "user",
                        "user": owner,
                        "by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(owner),
                    json!({
                        "plugin": own_plugin,
                        "name": "own-mcp-plugin",
                        "version": "1.0.0",
                        "digest": "f".repeat(64),
                        "source": "https://example.com/acme/own@abc1234",
                        "servers": [own_server],
                        "skills": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner),
                    json!({
                        "skill": notes,
                        "library": "space",
                        "bot": null,
                        "name": "notes",
                        "description": "Write notes.",
                        "body": "Take notes.",
                        "scripts": [],
                        "plugin": null,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let updated = call(
        &space,
        &primary,
        Id::new(),
        update_call(second_bot, &["own-mcp-plugin"], &[], &[], &[]),
    )
    .await
    .expect("the owner's own User MCP is bindable");
    assert_eq!(updated["enabled_plugins"], json!(["own-mcp-plugin"]));
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.bots[&second_bot].mcps.contains(&own_server));
    }
    let created = call_with_approval(
        &space,
        &primary,
        Id::new(),
        create_call("Notes Bot", primary.computer, &[], &["notes"]),
        false,
    )
    .await
    .expect("a scriptless Skill binds without a card");
    assert_eq!(created["enabled_skills"], json!(["notes"]));
}

#[tokio::test]
async fn capability_changes_without_an_approved_card_are_refused() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let primary = primary(&space, owner, "Ada", true).await;
    let notes = Id::new();
    space
        .record(
            Id::new(),
            "notes-skill",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner),
                json!({
                    "skill": notes,
                    "library": "space",
                    "bot": null,
                    "name": "notes",
                    "description": "Write notes.",
                    "body": "Take notes.",
                    "scripts": [],
                    "plugin": null,
                }),
            )],
            json!({}),
        )
        .await;
    call_with_approval(
        &space,
        &primary,
        Id::new(),
        create_call("Safe Bot", primary.computer, &[], &["notes"]),
        false,
    )
    .await
    .expect("a safe installed binding needs no card");

    let refused = call_with_approval(
        &space,
        &primary,
        Id::new(),
        create_call("Dev", primary.computer, &["coding"], &[]),
        false,
    )
    .await
    .expect_err("an install without an approved card is refused");
    assert_eq!(refused.code(), neha::error::ErrorCode::Conflict);
    assert!(
        refused.message().contains("approved"),
        "{}",
        refused.message()
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.plugins.is_empty());
        assert!(state.bots.values().all(|bot| bot.name != "Dev"));
    }

    let installed = call(
        &space,
        &primary,
        Id::new(),
        create_call("Dev", primary.computer, &["coding"], &[]),
    )
    .await
    .expect("an approved install succeeds");
    assert_eq!(installed["installed_plugins"], json!(["coding"]));
}
