use super::*;
use crate::commands::fixtures::TestSpace;
use neha::error::ErrorCode;
use neha::surface::{BotComputer, BotCreate, BotUpdate};
use serde_json::json;

/// A Space with an active Model beside every disabled selection a Bot
/// could try to take.
struct DisabledSelections {
    space: TestSpace,
    owner: Account,
    active: Id,
    enabled_beside_paused: Id,
    disabled_provider_model: Id,
    disabled_model: Id,
    foreign_personal_model: Id,
}

/// Seeds one active Provider, one paused Provider, one paused Model, and
/// another User's Personal Model.
async fn space_with_disabled_selections() -> DisabledSelections {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let active_provider = Id::new();
    let active = Id::new();
    let paused_provider = Id::new();
    let disabled_provider_model = Id::new();
    let mixed_provider = Id::new();
    let enabled_beside_paused = Id::new();
    let disabled_model = Id::new();
    let foreign_owner = Id::new();
    let foreign_provider = Id::new();
    let foreign_personal_model = Id::new();
    space
        .record(
            Id::new(),
            "disabled-selections",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner),
                    json!({
                        "provider": active_provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:9/v1",
                        "models": [{
                            "id": active,
                            "name": "active",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": false,
                            "thinks": false,
                            "thinking_levels": [],
                        }],
                        "default_model": active,
                    }),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner),
                    json!({
                        "provider": paused_provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:10/v1",
                        "models": [{
                            "id": disabled_provider_model,
                            "name": "paused-provider-model",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": false,
                            "thinks": false,
                            "thinking_levels": [],
                        }],
                        "default_model": null,
                    }),
                ),
                EventDraft::new(
                    EventKind::ProviderUpdated,
                    Author::User(owner),
                    json!({"provider": paused_provider, "enabled": false}),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner),
                    json!({
                        "provider": mixed_provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:11/v1",
                        "models": [
                            {
                                "id": enabled_beside_paused,
                                "name": "enabled-beside-paused",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                            },
                            {
                                "id": disabled_model,
                                "name": "paused-model",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "thinking_levels": [],
                                "overrides": {"enabled": false},
                            }
                        ],
                        "default_model": null,
                    }),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(foreign_owner),
                    json!({
                        "provider": foreign_provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:12/v1",
                        "owner": foreign_owner,
                        "models": [{
                            "id": foreign_personal_model,
                            "name": "foreign-personal",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": false,
                            "thinks": false,
                            "thinking_levels": [],
                        }],
                        "default_model": null,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    DisabledSelections {
        space,
        owner: Account {
            id: owner,
            display_name: "Ada".to_owned(),
            is_admin: true,
            role: neha::role::Role::Owner,
        },
        active,
        enabled_beside_paused,
        disabled_provider_model,
        disabled_model,
        foreign_personal_model,
    }
}

async fn create_bot(
    space: &TestSpace,
    account: &Account,
    model: Option<Id>,
    fingerprint: &str,
) -> Result<Outcome, ApiError> {
    bot_create(
        &space.context().bots_env(),
        account,
        Id::new(),
        fingerprint.to_owned(),
        BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Hosted),
            thinking: None,
            model,
            picture: None,
            instructions: None,
        },
    )
    .await
}

/// A Bot update that names no change yet.
fn empty_update(bot: Id) -> BotUpdate {
    BotUpdate {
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
        instructions: None,
        clear_instructions: false,
        computer: None,
    }
}

fn model_update(bot: Id, model: Id) -> BotUpdate {
    BotUpdate {
        model: Some(model),
        ..empty_update(bot)
    }
}

#[tokio::test]
async fn bot_create_refuses_a_disabled_provider_or_model() {
    let selections = space_with_disabled_selections().await;

    let error = create_bot(
        &selections.space,
        &selections.owner,
        Some(selections.disabled_provider_model),
        "create:paused-provider",
    )
    .await
    .err()
    .expect("a paused Provider cannot be selected");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("Provider is disabled"),
        "the refusal names the paused Provider: {error}"
    );

    let error = create_bot(
        &selections.space,
        &selections.owner,
        Some(selections.disabled_model),
        "create:paused-model",
    )
    .await
    .err()
    .expect("a paused Model cannot be selected");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("Model is disabled"),
        "the refusal names the paused Model: {error}"
    );

    // The owner check still hides another User's Personal Provider before
    // its pause state is even read.
    let error = create_bot(
        &selections.space,
        &selections.owner,
        Some(selections.foreign_personal_model),
        "create:foreign-personal",
    )
    .await
    .err()
    .expect("another User's Personal Model stays hidden");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(error.message(), "the selected Model does not exist");
}

#[tokio::test]
async fn bot_update_refuses_a_disabled_provider_or_model() {
    let selections = space_with_disabled_selections().await;
    let created = create_bot(
        &selections.space,
        &selections.owner,
        Some(selections.active),
        "create:active",
    )
    .await
    .unwrap();
    let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();

    for (model, refused) in [
        (selections.disabled_provider_model, "Provider is disabled"),
        (selections.disabled_model, "Model is disabled"),
    ] {
        let error = bot_update(
            &selections.space.context().bots_env(),
            &selections.owner,
            Id::new(),
            "update:disabled".to_owned(),
            model_update(bot, model),
        )
        .await
        .err()
        .expect("a disabled selection is refused");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().contains(refused),
            "the refusal is {refused:?}: {error}"
        );
        assert_eq!(
            selections.space.plane.state.read().unwrap().bots[&bot].model,
            Some(selections.active),
            "a refused update keeps the Bot's Model"
        );
    }

    // An enabled Model beside the paused one stays selectable.
    let updated = bot_update(
        &selections.space.context().bots_env(),
        &selections.owner,
        Id::new(),
        "update:enabled".to_owned(),
        model_update(bot, selections.enabled_beside_paused),
    )
    .await
    .unwrap();
    assert_eq!(
        updated.result["model"],
        json!(selections.enabled_beside_paused)
    );
}

#[tokio::test]
async fn bot_create_and_update_refuse_a_voice_only_model() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let provider = Id::new();
    let chat = Id::new();
    let voice = Id::new();
    space
        .record(
            Id::new(),
            "voice-only-bot-model",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner),
                    json!({
                        "provider": provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:9/v1",
                        "models": [
                            {
                                "id": chat,
                                "name": "chat",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "tools": true,
                                "thinking_levels": [],
                            },
                            {
                                "id": voice,
                                "name": "gpt-realtime",
                                "context_limit": 1000,
                                "max_output": 100,
                                "reads_images": false,
                                "thinks": false,
                                "tools": true,
                                "thinking_levels": [],
                            },
                        ],
                        "default_model": chat,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    // A realtime Model is projected without tools and cannot be selected.
    let created = create_bot(&space, &account, Some(chat), "create:chat")
        .await
        .unwrap();
    let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    for (model, fingerprint) in [(voice, "create:voice"), (voice, "update:voice")] {
        let result = if fingerprint.starts_with("create") {
            create_bot(&space, &account, Some(model), fingerprint).await
        } else {
            bot_update(
                &space.context().bots_env(),
                &account,
                Id::new(),
                fingerprint.to_owned(),
                model_update(bot, model),
            )
            .await
        };
        let error = result
            .err()
            .expect("a voice-only Model cannot be a Bot Model");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("cannot call tools"),
            "a voice-only Model cannot call tools: {error}"
        );
    }
}

/// A Space where one owner has two Bots, so it has a Primary Bot and
/// another.
async fn space_with_two_owned_bots() -> (DisabledSelections, Id, Id) {
    let selections = space_with_disabled_selections().await;
    let mut bots = Vec::new();
    for fingerprint in ["create:first", "create:second"] {
        let created = create_bot(
            &selections.space,
            &selections.owner,
            Some(selections.active),
            fingerprint,
        )
        .await
        .unwrap();
        bots.push(serde_json::from_value::<Id>(created.result["bot"]["id"].clone()).unwrap());
    }
    let second = bots.pop().expect("the second Bot");
    let first = bots.pop().expect("the first Bot");
    (selections, first, second)
}

#[tokio::test]
async fn only_the_primary_bot_manages_even_when_a_historical_record_says_so() {
    let (selections, first, second) = space_with_two_owned_bots().await;
    let primary = selections
        .space
        .plane
        .state
        .read()
        .unwrap()
        .primary_bot(selections.owner.id)
        .expect("an owner with a Bot has a Primary Bot");
    let other = if primary == first { second } else { first };

    // A record written before the capability moved to the Primary Bot can
    // still say `manage_bots: true` for another Bot. Replay keeps the
    // field, but it cannot make that Bot a manager.
    selections
        .space
        .record(
            Id::new(),
            "historical-manage-bots",
            vec![EventDraft::new(
                EventKind::BotUpdated,
                Author::User(selections.owner.id),
                json!({"bot": other, "manage_bots": true}),
            )],
            json!({}),
        )
        .await;

    let state = selections.space.plane.state.read().unwrap();
    assert!(
        state.bots[&other].manage_bots,
        "the historical field still replays"
    );
    assert!(!state.bots[&primary].manage_bots);
    assert!(!state.manages_space(other, selections.owner.id));
    assert!(state.manages_space(primary, selections.owner.id));
}

async fn primary_space(
    existing_computer: bool,
) -> (
    TestSpace,
    Account,
    Option<Id>,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let model = Id::new();
    let legacy = space.home.root().join("legacy-workspace");
    let mut drafts = vec![EventDraft::new(
        EventKind::UserJoined,
        Author::User(owner),
        json!({"display_name": "Ada", "is_admin": true}),
    )];
    if existing_computer {
        drafts.push(EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": legacy,
                "name": "Space Computer",
                "sharing": "shared",
                "space": true,
            }),
        ));
    }
    drafts.push(EventDraft::new(
        EventKind::ProviderAdded,
        Author::User(owner),
        json!({
            "provider": Id::new(),
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "models": [{
                "id": model,
                "name": "model",
                "context_limit": 1000,
                "max_output": 100,
                "reads_images": false,
                "thinks": false,
                "thinking_levels": [],
            }],
            "default_model": model,
        }),
    ));
    space
        .record(Id::new(), "primary-setup", drafts, json!({}))
        .await;
    if existing_computer {
        std::fs::create_dir_all(&legacy).unwrap();
        let derived = space
            .plane
            .local_hosted
            .as_ref()
            .expect("the test Space has a local sandbox root")
            .workspace_dir(computer);
        std::fs::create_dir_all(&derived).unwrap();
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .insert_hosted_workspace(computer, derived.clone());
    }
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let derived = space
        .plane
        .local_hosted
        .as_ref()
        .expect("the test Space has a local sandbox root")
        .workspace_dir(computer);
    (
        space,
        account,
        existing_computer.then_some(computer),
        derived,
        legacy,
    )
}

async fn assert_reset_and_delete_use_runtime_root(
    space: &TestSpace,
    account: &Account,
    computer: Id,
    bot: Id,
    derived: &std::path::Path,
    legacy: &std::path::Path,
) {
    let context = space.context();
    std::fs::write(derived.join("reset-me"), "derived").unwrap();
    std::fs::write(legacy.join("keep-me"), "legacy").unwrap();
    crate::commands::computer_reset(
        &context.computers_env(),
        account,
        Id::new(),
        "reset".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert!(!derived.join("reset-me").exists());
    assert!(legacy.join("keep-me").exists());

    let primary = space
        .plane
        .state
        .read()
        .unwrap()
        .primary_bot(account.id)
        .expect("the owner has a Primary Bot");
    assert_ne!(
        primary, bot,
        "the helper deletes a non-Primary Bot on the Computer"
    );
    bot_delete(
        &context.bots_env(),
        account,
        Id::new(),
        "delete-bot".to_owned(),
        bot,
    )
    .await
    .unwrap();
    // Departure cleanup still removes the Primary Bot so the Computer can
    // be recycled.
    bot_delete_inner(
        &context.bots_env(),
        account,
        Id::new(),
        "delete-primary-bot".to_owned(),
        primary,
        None,
    )
    .await
    .unwrap();
    std::fs::write(derived.join("delete-me"), "derived").unwrap();
    std::fs::write(legacy.join("keep-me-too"), "legacy").unwrap();
    crate::commands::computer_delete_for_member_leave(
        &context.computers_env(),
        account,
        Id::new(),
        "delete-computer".to_owned(),
        computer,
    )
    .await
    .unwrap();
    assert!(!derived.exists());
    assert!(legacy.join("keep-me-too").exists());
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspace(computer)
            .is_none()
    );
}

#[tokio::test]
async fn primary_offer_keeps_the_runtime_root_of_an_existing_legacy_computer() {
    let (space, account, computer, derived, legacy) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the Owner receives the primary Bot");

    assert_eq!(
        outcome.result["computer"]["working_dir"],
        derived.to_string_lossy().as_ref()
    );
    assert_eq!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspace(computer),
        Some(&derived)
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        legacy.to_string_lossy(),
        "Hot keeps the N-1 record value"
    );
    assert_eq!(
        viewed_computer(
            &space.plane.state.read().unwrap().computers[&computer],
            &space.plane.runtime,
            &space.plane.links,
            &space.plane.ssh,
            None,
            None,
        )
        .working_dir,
        derived.to_string_lossy()
    );

    let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    assert_eq!(
        space.plane.state.read().unwrap().primary_bot(account.id),
        Some(bot)
    );
    let removed =
        create_named_bot(&space, &account, computer, "Scout", "legacy-runtime-helper").await;
    let removed: Id = serde_json::from_value(removed.result["bot"]["id"].clone()).unwrap();
    assert_reset_and_delete_use_runtime_root(
        &space, &account, computer, removed, &derived, &legacy,
    )
    .await;
}

#[tokio::test]
async fn primary_offer_fills_the_runtime_root_for_a_new_computer() {
    let (space, account, computer, _, _) = primary_space(false).await;
    assert!(computer.is_none());
    let context = space.context();
    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the Owner receives the primary Bot");
    let computer: Id = serde_json::from_value(outcome.result["computer"]["id"].clone()).unwrap();
    let derived = space
        .plane
        .local_hosted
        .as_ref()
        .expect("the test Space has a local sandbox root")
        .workspace_dir(computer);

    assert_eq!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspace(computer),
        Some(&derived)
    );
    assert_eq!(
        outcome.result["computer"]["working_dir"],
        derived.to_string_lossy().as_ref()
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        derived.to_string_lossy()
    );
}

#[tokio::test]
async fn bot_create_heals_a_missing_runtime_root_for_an_existing_legacy_computer() {
    let (space, account, computer, derived, legacy) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    // Give the owner their Primary Bot first, so the Bot under test is a
    // non-Primary Bot the owner may delete.
    let primary = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the Owner receives the primary Bot");
    let primary_id: Id = serde_json::from_value(primary.result["bot"]["id"].clone()).unwrap();
    space
        .plane
        .runtime
        .lock()
        .unwrap()
        .remove_hosted_workspace(computer);
    let outcome = bot_create(
        &context.bots_env(),
        &account,
        Id::new(),
        "create-bot".to_owned(),
        neha::surface::BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        outcome.result["computer"]["working_dir"],
        derived.to_string_lossy().as_ref()
    );
    assert_eq!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspace(computer),
        Some(&derived)
    );
    assert_eq!(
        space.plane.state.read().unwrap().computers[&computer].working_dir,
        legacy.to_string_lossy()
    );
    let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    assert_ne!(bot, primary_id, "the healing Bot is not Primary");
    assert_reset_and_delete_use_runtime_root(&space, &account, computer, bot, &derived, &legacy)
        .await;
}

#[tokio::test]
async fn a_failed_bot_create_rolls_back_its_new_computer_runtime_workspace() {
    let (space, account, _, _, _) = primary_space(false).await;
    space.record.refuse_next_append_matching_for_test("");

    let result = bot_create(
        &space.context().bots_env(),
        &account,
        Id::new(),
        "create-bot".to_owned(),
        neha::surface::BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(neha::surface::BotComputer::Hosted),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        },
    )
    .await;

    assert!(result.is_err());
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .is_empty()
    );
    assert!(space.plane.state.read().unwrap().computers.is_empty());
}

#[tokio::test]
async fn a_failed_primary_offer_rolls_back_its_new_computer_runtime_workspace() {
    let (space, account, _, _, _) = primary_space(false).await;
    space
        .record
        .refuse_next_append_matching_for_test("primary_bot_init:");

    let result = ensure_primary_bot(&space.context().workspace_env(), &account).await;

    assert!(result.is_err());
    assert!(
        space
            .plane
            .runtime
            .lock()
            .unwrap()
            .hosted_workspaces
            .is_empty()
    );
    assert!(space.plane.state.read().unwrap().computers.is_empty());
}

#[tokio::test]
async fn primary_offer_records_the_owners_machine_without_a_hosted_sandbox() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    space
        .plane
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "join-owner".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };

    // Simulate macOS / Windows / a host with no Hosted sandbox or worker.
    let context = space.context_without_hosted_backend();

    // The Owner's Chat starts on this machine even before a daemon pairs:
    // the Computer record exists, and its tools answer offline.
    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the Owner receives Neha on this machine");
    let computer: Id = serde_json::from_value(outcome.result["bot"]["computer"].clone()).unwrap();
    assert_eq!(outcome.result["bot"]["name"], "Neha");
    assert_eq!(outcome.result["computer"]["kind"], json!("local"));
    assert_eq!(outcome.result["computer"]["space"], json!(true));
    assert_eq!(outcome.result["computer"]["online"], json!(false));
    assert_eq!(
        outcome.result["bot"]["working_dir"],
        json!("Neha"),
        "the first Bot's folder is named after it, not its identifier"
    );
    let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.computers.len(), 1);
        assert!(state.computers[&computer].space);
        assert_eq!(state.primary_bot(owner), Some(bot));
        assert!(state.primary_bot_initialized(owner));
        assert_eq!(
            state.bots[&bot].working_dir.as_deref(),
            Some("Neha"),
            "the BotCreated event locks the folder"
        );
    }
    {
        let reservations = space
            .plane
            .store
            .reader()
            .bot_workspace_dir_reservations(computer, vec!["neha".to_owned()])
            .await
            .unwrap();
        assert_eq!(
            reservations.get("neha").copied().flatten(),
            Some(bot),
            "the BotCreated event reserves the folder on its Computer"
        );
    }

    // A later Bot named Neha never inherits the first Bot's folder.
    let second = create_named_bot(&space, &account, computer, "Neha", "second-neha").await;
    let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
    let suffix = &second_id.to_string()[second_id.to_string().len() - 4..];
    assert_eq!(
        second.result["bot"]["working_dir"],
        json!(format!("Neha-{suffix}"))
    );
}

#[tokio::test]
async fn primary_offer_prefers_a_paired_local_computer_without_a_hosted_sandbox() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    space
        .plane
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "join-owner".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space.context_without_hosted_backend();

    // A machine already paired through a code or an earlier ticket stays
    // the default; the offer must not record a second, offline Computer.
    let local = Id::new();
    space
        .plane
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "pair-local".to_owned(),
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": local,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "",
                    "name": "MacBook",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
        ))
        .await
        .unwrap();

    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the Owner receives Neha on the paired Local Computer");
    assert_eq!(outcome.result["bot"]["name"], "Neha");
    assert_eq!(outcome.result["bot"]["computer"], json!(local));
    assert!(outcome.result["bot"]["model"].is_null());
    assert_eq!(space.plane.state.read().unwrap().computers.len(), 1);
}

#[tokio::test]
async fn a_member_without_a_computer_gets_no_default_machine() {
    let space = TestSpace::open().await;
    let member = Id::new();
    space
        .plane
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "join-member".to_owned(),
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Bo", "is_admin": false}),
            )],
        ))
        .await
        .unwrap();
    let account = Account {
        id: member,
        display_name: "Bo".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let context = space.context_without_hosted_backend();

    // Naming this machine as a Member's Computer would be false: their
    // machine is elsewhere, and only they can pair it.
    assert!(
        ensure_primary_bot(&context.workspace_env(), &account)
            .await
            .is_err()
    );
    let state = space.plane.state.read().unwrap();
    assert!(state.computers.is_empty());
    assert!(!state.primary_bot_initialized(member));
}

#[tokio::test]
async fn primary_offer_is_unconditional_and_never_marks_manage_bots() {
    let (space, account, _, _, _) = primary_space(false).await;
    space
        .record(
            Id::new(),
            "historical-welcome-bot-off",
            vec![EventDraft::new(
                EventKind::SpaceUpdated,
                Author::User(account.id),
                json!({"welcome_bot": false, "automations_paused": false}),
            )],
            json!({}),
        )
        .await;

    let outcome = ensure_primary_bot(&space.context().workspace_env(), &account)
        .await
        .unwrap()
        .expect("the member receives Neha despite the historical setting");
    let bot: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    assert_eq!(outcome.result["bot"]["name"], json!("Neha"));
    assert_eq!(outcome.result["bot"]["manage_bots"], json!(false));
    let state = space.plane.state.read().unwrap();
    assert!(!state.bots[&bot].manage_bots);
    assert_eq!(state.primary_bot(account.id), Some(bot));
    assert!(state.primary_bot_initialized(account.id));
    assert!(state.manages_space(bot, account.id));
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.computers.len(), 1);
}

#[tokio::test]
async fn a_legacy_zero_bot_user_restores_one_primary_bot_through_the_restore_command() {
    let (space, account, _, _, _) = primary_space(false).await;
    let context = space.context();
    let workspace_env = context.workspace_env();
    let first = ensure_primary_bot(&workspace_env, &account)
        .await
        .unwrap()
        .expect("the initial offer");
    let first_bot: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();

    // A historical record deleted the offered Bot before the Primary Bot
    // became permanent.
    space
        .record(
            Id::new(),
            "historical-primary-delete",
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(account.id),
                json!({"bot": first_bot, "deleted_by": account.id, "groups": []}),
            )],
            json!({}),
        )
        .await;
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.primary_bot_initialized(account.id));
        assert_eq!(state.primary_bot(account.id), None);
        assert!(state.bots.is_empty());
    }

    // Two concurrent handshakes restore through the deterministic restore
    // command and create exactly one Bot.
    let (first_restore, second_restore) = tokio::join!(
        ensure_primary_bot(&workspace_env, &account),
        ensure_primary_bot(&workspace_env, &account),
    );
    let first_restore = first_restore.unwrap();
    let second_restore = second_restore.unwrap();
    assert_eq!(
        usize::from(first_restore.is_some()) + usize::from(second_restore.is_some()),
        1,
        "one concurrent handshake records the restore"
    );
    let restored = first_restore
        .or(second_restore)
        .expect("the restore happened");
    assert_eq!(restored.result["bot"]["name"], json!("Neha"));
    assert_eq!(restored.result["bot"]["manage_bots"], json!(false));
    let restored_bot: Id = serde_json::from_value(restored.result["bot"]["id"].clone()).unwrap();
    assert_ne!(restored_bot, first_bot);
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.primary_bot(account.id), Some(restored_bot));
        assert!(state.primary_bot_initialized(account.id));
        assert_eq!(state.bots.len(), 1);
        assert!(!state.bots[&restored_bot].manage_bots);
    }
    let events = space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let restore_events: Vec<_> = events
        .iter()
        .filter(|event| event.command == Some(primary_bot_restore_command(account.id)))
        .collect();
    assert_eq!(
        restore_events.len(),
        3,
        "the restore records BotCreated, ChatCreated, and UserPrimaryBotSet"
    );
    assert_eq!(
        restore_events
            .iter()
            .filter(|event| event.kind == EventKind::UserPrimaryBotSet)
            .count(),
        1
    );

    // A repeated handshake creates nothing more.
    assert!(
        ensure_primary_bot(&workspace_env, &account)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(space.plane.state.read().unwrap().bots.len(), 1);
}

#[tokio::test]
async fn a_rejoined_member_whose_offer_receipt_survives_receives_a_primary_bot() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let member = Id::new();
    space
        .record(
            Id::new(),
            "join-owner-and-member",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Bo", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;
    let context = space.context();
    let account = Account {
        id: member,
        display_name: "Bo".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let first = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the member receives Neha");
    let first_bot: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();

    // The member's departure removes the Bot and clears the initialized
    // flag, while the deterministic offer command receipt stays recorded.
    space
        .record(
            Id::new(),
            "leave-deletes-bot",
            vec![EventDraft::new(
                EventKind::BotDeleted,
                Author::User(member),
                json!({"bot": first_bot, "deleted_by": member, "groups": []}),
            )],
            json!({}),
        )
        .await;
    space
        .record(
            Id::new(),
            "member-leaves",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
            json!({}),
        )
        .await;
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.primary_bot(member).is_none());
        assert!(!state.primary_bot_initialized(member));
    }

    space
        .record(
            Id::new(),
            "member-rejoins",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Bo", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let rejoined = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the rejoined member receives a fresh Neha");
    let rejoined_bot: Id = serde_json::from_value(rejoined.result["bot"]["id"].clone()).unwrap();
    assert_ne!(rejoined_bot, first_bot);
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.primary_bot(member), Some(rejoined_bot));
    assert_eq!(state.bots.len(), 1);
    assert_eq!(state.bots[&rejoined_bot].name, "Neha");
}

#[tokio::test]
async fn the_primary_bot_cannot_be_deleted_but_other_bots_can() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the primary Bot");
    let primary: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    let created = create_named_bot(&space, &account, computer, "Scout", "delete-other").await;
    let other: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();

    let error = bot_delete(
        &context.bots_env(),
        &account,
        Id::new(),
        "delete-primary".to_owned(),
        primary,
    )
    .await
    .err()
    .expect("the Primary Bot cannot be deleted");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(error.message(), "Primary Bot cannot be deleted");
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.bots.contains_key(&primary));
        assert_eq!(state.primary_bot(account.id), Some(primary));
    }

    bot_delete(
        &context.bots_env(),
        &account,
        Id::new(),
        "delete-other".to_owned(),
        other,
    )
    .await
    .unwrap();
    let state = space.plane.state.read().unwrap();
    assert!(state.bots.contains_key(&primary));
    assert!(!state.bots.contains_key(&other));
}

#[tokio::test]
async fn the_primary_bot_cannot_be_shared_but_a_historical_share_can_be_reclaimed() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    let outcome = ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the primary Bot");
    let primary: Id = serde_json::from_value(outcome.result["bot"]["id"].clone()).unwrap();
    let created = create_named_bot(&space, &account, computer, "Scout", "share-other").await;
    let other: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    let member = Id::new();
    space
        .record(
            Id::new(),
            "add-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Bo", "is_admin": false}),
            )],
            json!({}),
        )
        .await;

    for access in [
        BotAccess::Everyone,
        BotAccess::Named {
            users: vec![member],
        },
    ] {
        let error = bot_sharing(
            &context.bots_env(),
            &account,
            Id::new(),
            "share-primary".to_owned(),
            BotSharing {
                bot: primary,
                access,
            },
        )
        .await
        .err()
        .expect("the Primary Bot cannot be shared");
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), "Primary Bot cannot be shared");
    }
    assert_eq!(
        space.plane.state.read().unwrap().bots[&primary].access,
        BotAccess::OwnerOnly
    );

    // A historical record already shared the Primary Bot: replay accepts
    // it, and the owner may take it back to OwnerOnly.
    space
        .record(
            Id::new(),
            "historical-primary-share",
            vec![EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(account.id),
                json!({"bot": primary, "access": {"kind": "named", "users": [member]}}),
            )],
            json!({}),
        )
        .await;
    assert_eq!(
        space.plane.state.read().unwrap().bots[&primary].access,
        BotAccess::Named {
            users: vec![member]
        }
    );
    let reclaimed = bot_sharing(
        &context.bots_env(),
        &account,
        Id::new(),
        "reclaim-primary".to_owned(),
        BotSharing {
            bot: primary,
            access: BotAccess::OwnerOnly,
        },
    )
    .await
    .unwrap();
    assert_eq!(reclaimed.result["access"], json!({"kind": "owner_only"}));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.bots[&primary].access, BotAccess::OwnerOnly);
        assert_eq!(state.primary_bot(account.id), Some(primary));
    }

    // Another Bot still shares normally.
    let shared = bot_sharing(
        &context.bots_env(),
        &account,
        Id::new(),
        "share-other".to_owned(),
        BotSharing {
            bot: other,
            access: BotAccess::Everyone,
        },
    )
    .await
    .unwrap();
    assert_eq!(shared.result["access"], json!({"kind": "everyone"}));
}

#[tokio::test]
async fn bot_sharing_serializes_with_member_removal_and_reads_hide_legacy_departed_users() {
    let (space, owner, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    let bots_env = context.bots_env();
    ensure_primary_bot(&context.workspace_env(), &owner)
        .await
        .unwrap()
        .expect("the owner has a Primary Bot");
    let shared = create_named_bot(&space, &owner, computer, "Shared", "race-shared").await;
    let shared: Id = serde_json::from_value(shared.result["bot"]["id"].clone()).unwrap();
    let last = create_named_bot(&space, &owner, computer, "Last", "race-last").await;
    let last: Id = serde_json::from_value(last.result["bot"]["id"].clone()).unwrap();
    let departing = Id::new();
    let survivor = Account {
        id: Id::new(),
        display_name: "Bo".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    space
        .record(
            Id::new(),
            "race-members",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(departing),
                    json!({"display_name": "Leaving", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(survivor.id),
                    json!({"display_name": "Bo", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;

    let command = Id::new();
    let fingerprint = "race-initial-share".to_owned();
    // Hold the next lock so the share pauses after taking roles. Checking
    // roles here is deterministic and does not depend on SQLite's first poll.
    let _approvals = context.locks().approvals().await;
    let mut initial = Box::pin(crate::commands::command_root(bot_sharing(
        &bots_env,
        &owner,
        command,
        fingerprint.clone(),
        BotSharing {
            bot: shared,
            access: BotAccess::Named {
                users: vec![survivor.id, owner.id, departing, survivor.id],
            },
        },
    )));
    assert!(
        futures_util::poll!(&mut initial).is_pending(),
        "the held approvals lock pauses the share"
    );
    let mut roles = Box::pin(context.locks().roles());
    assert!(
        futures_util::poll!(&mut roles).is_pending(),
        "the share already holds roles before it waits for approvals"
    );
    drop(roles);
    drop(_approvals);
    let initial = initial.await.unwrap();
    let mut expected_users = vec![departing, survivor.id];
    expected_users.sort_by_key(|user| user.to_string());
    assert_eq!(initial.result["access"]["users"], json!(expected_users));
    let replayed = bot_sharing(
        &bots_env,
        &owner,
        command,
        fingerprint,
        BotSharing {
            bot: shared,
            access: BotAccess::Named {
                users: vec![survivor.id, owner.id, departing, survivor.id],
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, initial.result, "a retry keeps its receipt");
    assert!(
        replayed.events.is_empty(),
        "a retry appends no second share"
    );
    bot_sharing(
        &bots_env,
        &owner,
        Id::new(),
        "race-last-share".to_owned(),
        BotSharing {
            bot: last,
            access: BotAccess::Named {
                users: vec![departing],
            },
        },
    )
    .await
    .unwrap();

    // Hold the exact lock member_leave takes across UserRemoved. The share
    // must wait here, then recheck the roster after the departure commits.
    let _roles = context.locks().roles().await;
    let mut waiting = Box::pin(crate::commands::command_root(bot_sharing(
        &bots_env,
        &owner,
        Id::new(),
        "race-after-leave".to_owned(),
        BotSharing {
            bot: shared,
            access: BotAccess::Named {
                users: vec![departing, survivor.id],
            },
        },
    )));
    assert!(
        futures_util::poll!(&mut waiting).is_pending(),
        "sharing cannot read the roster while departure holds roles"
    );
    space
        .record(
            Id::new(),
            "race-member-leaves",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(departing),
                json!({"user": departing, "owner": owner.id}),
            )],
            json!({}),
        )
        .await;
    drop(_roles);
    let error = waiting
        .await
        .err()
        .expect("the departed User cannot be added");
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.message().contains(&departing.to_string()));
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.bots[&shared].access,
            BotAccess::Named {
                users: vec![survivor.id]
            }
        );
        assert_eq!(state.bots[&last].access, BotAccess::OwnerOnly);
    }

    // Simulate projection rows written before UserRemoved cleaned Named
    // access. No migration rebuilds them, so every read must normalize.
    {
        let mut state = space.plane.state.write().unwrap();
        state.bots.get_mut(&shared).unwrap().access = BotAccess::Named {
            users: vec![departing, survivor.id],
        };
        state.bots.get_mut(&last).unwrap().access = BotAccess::Named {
            users: vec![departing],
        };
    }
    let listed = bot_list(&bots_env, &owner).await.unwrap();
    let owner_entry = |bot: Id| {
        listed
            .result
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(bot))
            .expect("the owner lists the Bot")
            .clone()
    };
    assert_eq!(
        owner_entry(shared)["access"],
        json!({"kind": "named", "users": [survivor.id]})
    );
    assert_eq!(owner_entry(last)["access"], json!({"kind": "owner_only"}));
    let shown = bot_show(&bots_env, &owner, shared).await.unwrap();
    assert_eq!(
        shown.result["bot"]["access"],
        json!({"kind": "named", "users": [survivor.id]})
    );
    let survivor_list = bot_list(&bots_env, &survivor).await.unwrap();
    assert_eq!(survivor_list.result.as_array().unwrap().len(), 1);
    assert_eq!(survivor_list.result[0]["id"], json!(shared));
    assert_eq!(
        survivor_list.result[0]["access"],
        json!({"kind": "named", "users": [survivor.id]})
    );
    let survivor_shown = bot_show(&bots_env, &survivor, shared).await.unwrap();
    assert_eq!(
        survivor_shown.result["bot"]["access"],
        json!({"kind": "named", "users": [survivor.id]})
    );
    assert!(
        bot_show(&bots_env, &survivor, last)
            .await
            .is_err_and(|error| error.code() == ErrorCode::NotFound)
    );
    let updated = bot_update(
        &bots_env,
        &owner,
        Id::new(),
        "legacy-access-update".to_owned(),
        BotUpdate {
            name: Some("Renamed".to_owned()),
            ..empty_update(shared)
        },
    )
    .await
    .unwrap();
    assert_eq!(
        updated.result["access"],
        json!({"kind": "named", "users": [survivor.id]})
    );
    let target = Id::new();
    space
        .record(
            Id::new(),
            "legacy-move-target",
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner.id),
                json!({
                    "computer": target,
                    "owner": owner.id,
                    "kind": "hosted",
                    "workspace": space
                        .home
                        .root()
                        .join("legacy-move-target")
                        .to_string_lossy()
                        .into_owned(),
                    "name": "Move Target",
                    "sharing": "shared",
                    "space": true,
                }),
            )],
            json!({}),
        )
        .await;
    let moved = bot_move(
        &bots_env,
        &owner,
        Id::new(),
        "legacy-access-move".to_owned(),
        last,
        target,
    )
    .await
    .unwrap();
    assert_eq!(moved.result["bot"]["access"], json!({"kind": "owner_only"}));
    assert!(
        space.plane.state.read().unwrap().bots[&shared]
            .access
            .named()
            .contains(&departing),
        "the read normalization does not pretend to migrate the projection"
    );
}

#[tokio::test]
async fn bot_create_without_a_computer_prefers_a_paired_local_computer_without_a_hosted_sandbox() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let local = Id::new();
    space
        .record(
            Id::new(),
            "paired-local-owner",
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
                        "computer": local,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "",
                        "name": "MacBook",
                        "sharing": "shared",
                        "space": false,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space.context_without_hosted_backend();

    let created = bot_create(
        &context.bots_env(),
        &account,
        Id::new(),
        "create-paired-local".to_owned(),
        BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        },
    )
    .await
    .unwrap();
    let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    assert_eq!(created.result["bot"]["computer"], json!(local));
    let state = space.plane.state.read().unwrap();
    assert_eq!(state.computers.len(), 1);
    assert_eq!(state.computers[&local].kind, "local");
    assert_eq!(state.bots[&bot].computer, local);
}

#[tokio::test]
async fn a_non_default_hosted_computer_tracks_assignment_for_archive() {
    use neha_record_sql::store::archive::{WorkspaceArchiveRow, WorkspaceArchiveState};

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let now = neha::time::Timestamp::now().as_microseconds();
    space
        .record(
            Id::new(),
            "archive-assignment-setup",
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
                        "workspace": format!("workspaces/{computer}"),
                        "name": "Desktop",
                        "sharing": "shared",
                        "space": false,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    ensure_primary_bot(&space.context().workspace_env(), &account)
        .await
        .unwrap()
        .expect("the owner has a Primary Bot");
    space.plane.store.set_workspace_archive_idle_days(7);
    space.plane.store.set_workspace_archive_enabled(true);
    space
        .plane
        .store
        .archives()
        .upsert_workspace_archive(WorkspaceArchiveRow {
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: now - 10 * 86_400_000_000,
            unassigned_since: Some(now - 10 * 86_400_000_000),
            archive_generation: 0,
            multipart_upload_id: None,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: now - 10 * 86_400_000_000,
        })
        .await
        .unwrap();

    let created = bot_create(
        &space.context().bots_env(),
        &account,
        Id::new(),
        "archive-assignment-create".to_owned(),
        BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        },
    )
    .await
    .unwrap();
    let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    let row = space
        .plane
        .store
        .archives()
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.unassigned_since, None,
        "assigning a Bot clears the accelerated archive deadline"
    );

    bot_delete(
        &space.context().bots_env(),
        &account,
        Id::new(),
        "archive-assignment-delete".to_owned(),
        bot,
    )
    .await
    .unwrap();
    let row = space
        .plane
        .store
        .archives()
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert!(
        row.unassigned_since.is_some_and(|at| at > now),
        "removing the last Bot records when the Computer became unassigned"
    );
}

async fn create_named_bot(
    space: &TestSpace,
    account: &Account,
    computer: Id,
    name: &str,
    fingerprint: &str,
) -> Outcome {
    bot_create(
        &space.context().bots_env(),
        account,
        Id::new(),
        fingerprint.to_owned(),
        BotCreate {
            name: name.to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn bot_create_locks_a_unique_workspace_folder_that_renaming_and_moving_keep() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    let first = create_named_bot(&space, &account, computer, "Scout", "folder-first").await;
    let first_id: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();
    assert_eq!(first.result["bot"]["working_dir"], json!("Scout"));
    assert_eq!(
        space.plane.state.read().unwrap().bots[&first_id]
            .working_dir
            .as_deref(),
        Some("Scout")
    );

    // A second Bot with the same name never shares the first one's folder.
    let second = create_named_bot(&space, &account, computer, "Scout", "folder-second").await;
    let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
    let folder = second.result["bot"]["working_dir"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(folder, "Scout");
    assert!(folder.starts_with("Scout-"), "{folder}");
    assert!(neha::folder::is_safe_bot_folder_name(&folder), "{folder}");
    assert_eq!(
        space.plane.state.read().unwrap().bots[&second_id]
            .working_dir
            .as_deref(),
        Some(folder.as_str())
    );

    // A rename keeps the locked folder.
    let renamed = bot_update(
        &context.bots_env(),
        &account,
        Id::new(),
        "folder-rename".to_owned(),
        BotUpdate {
            name: Some("Renamed".to_owned()),
            ..empty_update(first_id)
        },
    )
    .await
    .unwrap();
    assert_eq!(renamed.result["name"], json!("Renamed"));
    assert_eq!(renamed.result["working_dir"], json!("Scout"));

    // A move to another Computer keeps the locked folder.
    let created_computer = crate::commands::computers::computer_create(
        &context.computers_env(),
        &account,
        Id::new(),
        "folder-target".to_owned(),
        neha::surface::ComputerCreate {
            name: "Target".to_owned(),
            sharing: neha::record::ComputerSharing::Exclusive,
        },
    )
    .await
    .unwrap();
    let target: Id = serde_json::from_value(created_computer.result["id"].clone()).unwrap();
    let moved = bot_move(
        &context.bots_env(),
        &account,
        Id::new(),
        "folder-move".to_owned(),
        first_id,
        target,
    )
    .await
    .unwrap();
    assert_eq!(moved.result["bot"]["working_dir"], json!("Scout"));
    assert_eq!(
        space.plane.state.read().unwrap().bots[&first_id]
            .working_dir
            .as_deref(),
        Some("Scout")
    );
}

#[tokio::test]
async fn replaying_bot_deletion_retries_cleanup_of_the_original_folder() {
    let (space, account, computer, workspace, _) = primary_space(true).await;
    let computer = computer.unwrap();
    let context = space.context();
    let bots_env = context.bots_env();
    ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap();
    let created = create_named_bot(&space, &account, computer, "Scout", "cleanup-create").await;
    let bot = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    let folder = workspace.join("Scout");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("keep.txt");
    std::fs::write(&file, "keep").unwrap();
    let command = Id::new();
    let delete = || {
        bot_delete(
            &bots_env,
            &account,
            command,
            "cleanup-delete".to_owned(),
            bot,
        )
    };
    delete().await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    std::fs::remove_file(file).unwrap();
    delete().await.unwrap();
    assert!(
        !folder.exists(),
        "replay cleans the now empty folder after the Bot is gone"
    );
}

#[tokio::test]
async fn a_deleted_bots_folder_stays_taken_for_a_new_bot() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    // Give the owner a Primary Bot so the deleted Bot is not Primary.
    ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the owner has a Primary Bot");
    let first = create_named_bot(&space, &account, computer, "Scout", "tombstone-first").await;
    let first_id: Id = serde_json::from_value(first.result["bot"]["id"].clone()).unwrap();
    assert_eq!(first.result["bot"]["working_dir"], json!("Scout"));
    bot_delete(
        &context.bots_env(),
        &account,
        Id::new(),
        "tombstone-delete".to_owned(),
        first_id,
    )
    .await
    .unwrap();

    // The deleted Bot's folder may still hold its files, so a new Bot
    // named Scout takes a suffixed folder instead of inheriting them.
    let second = create_named_bot(&space, &account, computer, "Scout", "tombstone-second").await;
    let second_id: Id = serde_json::from_value(second.result["bot"]["id"].clone()).unwrap();
    let suffix = &second_id.to_string()[second_id.to_string().len() - 4..];
    assert_eq!(
        second.result["bot"]["working_dir"],
        json!(format!("Scout-{suffix}"))
    );
}

#[tokio::test]
async fn a_bot_list_keeps_the_null_viewer_chat_and_empty_granted_computers() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let context = space.context();
    ensure_primary_bot(&context.workspace_env(), &account)
        .await
        .unwrap()
        .expect("the primary Bot");
    let created = create_named_bot(&space, &account, computer, "Scout", "null-viewer-chat").await;
    let bot: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    let member = Id::new();
    space
        .record(
            Id::new(),
            "add-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Bo", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    bot_sharing(
        &space.context().bots_env(),
        &account,
        Id::new(),
        "share-null-viewer-chat".to_owned(),
        BotSharing {
            bot,
            access: BotAccess::Everyone,
        },
    )
    .await
    .unwrap();
    let member_account = Account {
        id: member,
        display_name: "Bo".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let listed = bot_list(&space.context().bots_env(), &member_account)
        .await
        .unwrap();
    let entry = listed
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(bot))
        .expect("the member lists the shared Bot");
    assert!(
        entry.get("viewer_chat").is_some(),
        "a list keeps the null viewer_chat: {entry}"
    );
    assert!(entry["viewer_chat"].is_null(), "{entry}");
    assert_eq!(entry["granted_computers"], json!([]), "{entry}");

    let owned = bot_list(&space.context().bots_env(), &account)
        .await
        .unwrap();
    let owned_entry = owned
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(bot))
        .expect("the owner lists the Bot");
    assert_eq!(
        owned_entry["granted_computers"],
        json!([]),
        "an owner with no Computer grants still reads an empty array: {owned_entry}"
    );
}

#[tokio::test]
async fn a_shared_reader_never_sees_the_bots_workspace_folder() {
    let (space, account, computer, _, _) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let created = create_named_bot(&space, &account, computer, "Scout", "folder-reader").await;
    let bot_id: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    let state = space.plane.state.read().unwrap();
    let bot = state.bots[&bot_id].clone();
    let owner_view = viewed_bot(
        &state,
        &bot,
        account.id,
        None,
        BotUsage::default(),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(owner_view.bot.working_dir.as_deref(), Some("Scout"));
    let other = Id::new();
    let shared_view = viewed_bot(
        &state,
        &bot,
        other,
        None,
        BotUsage::default(),
        &HashMap::new(),
    )
    .unwrap();
    assert!(
        shared_view.bot.working_dir.is_none(),
        "another reader never sees the folder: {shared_view:?}"
    );
    assert_eq!(owner_view.bot.owner_memory_count, Some(0));
    assert_eq!(owner_view.bot.uses_personal_model, Some(false));
    assert!(shared_view.bot.owner_memory_count.is_none());
    assert!(shared_view.bot.uses_personal_model.is_none());
}
#[tokio::test]
async fn an_ssh_computer_never_shows_a_local_locked_folder() {
    let (space, _account, computer, ..) = primary_space(true).await;
    let computer = computer.expect("the existing Space Computer");
    let view = space.plane.state.read().unwrap().computers[&computer].clone();

    let mut hosted = State::default();
    hosted.computers.insert(computer, view.clone());
    assert!(workspace_folder_visible(&hosted, computer));

    let mut ssh = view;
    ssh.kind = "ssh".to_owned();
    let mut state = State::default();
    state.computers.insert(computer, ssh);
    assert!(
        !workspace_folder_visible(&state, computer),
        "an SSH Computer has no readable local folder to advertise"
    );
}

/// A Local Computer serves the Bot's locked folder name in bot views.
#[tokio::test]
async fn a_local_computers_bot_views_name_the_locked_folder() {
    let space = TestSpace::open().await;
    let account = Account {
        id: Id::new(),
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "local-bot-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(account.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account.id),
                    json!({
                        "computer": computer,
                        "owner": account.id,
                        "kind": "local",
                        "workspace": "/home/ada/Neha",
                        "name": "Laptop",
                        "sharing": "shared",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let links = crate::computer_link::ComputerLinks::new();
    let (frames, outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    links.connect(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::SUPPORTED,
    );
    drop(outgoing);
    let context = space.context_builder().links(&links).build();
    let created = bot_create(
        &context.bots_env(),
        &account,
        Id::new(),
        "local-bot".to_owned(),
        BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
            description: None,
        },
    )
    .await
    .unwrap();
    let bot_id: Id = serde_json::from_value(created.result["bot"]["id"].clone()).unwrap();
    assert_eq!(
        created.result["bot"]["working_dir"],
        json!("Scout"),
        "the create answer names the locked folder: {}",
        created.result["bot"]
    );
    let event = created
        .events
        .iter()
        .find(|event| event.kind == EventKind::BotCreated)
        .expect("the create records BotCreated");
    assert_eq!(event.data["workspace_dir"], json!("Scout"));
    assert_eq!(
        space.plane.state.read().unwrap().bots[&bot_id]
            .working_dir
            .as_deref(),
        Some("Scout")
    );

    let shown = bot_show(&context.bots_env(), &account, bot_id)
        .await
        .unwrap();
    assert_eq!(shown.result["bot"]["working_dir"], json!("Scout"));
    let listed = bot_list(&context.bots_env(), &account).await.unwrap();
    assert_eq!(listed.result[0]["working_dir"], json!("Scout"));
    let renamed = bot_update(
        &context.bots_env(),
        &account,
        Id::new(),
        "local-bot-rename".to_owned(),
        BotUpdate {
            name: Some("Renamed".to_owned()),
            ..empty_update(bot_id)
        },
    )
    .await
    .unwrap();
    assert_eq!(renamed.result["working_dir"], json!("Scout"));
}

#[tokio::test]
async fn deleting_a_channel_target_clears_it_and_keeps_the_connection_and_secret() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let account = Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let primary = Id::new();
    let other = Id::new();
    let third = Id::new();
    let now = crate::channel::now_micros();
    let mut drafts = vec![EventDraft::new(
        EventKind::UserJoined,
        Author::User(owner),
        json!({"display_name": "Ada", "is_admin": true}),
    )];
    for (bot, name, chat) in [
        (primary, "Primary", Id::new()),
        (other, "Other", Id::new()),
        (third, "Third", Id::new()),
    ] {
        let computer = Id::new();
        drafts.push(EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": format!("/tmp/{name}"),
            }),
        ));
        drafts.push(EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": name,
                "computer": computer,
                "chat": chat,
            }),
        ));
        drafts.push(EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ));
    }
    drafts.push(EventDraft::new(
        EventKind::UserPrimaryBotSet,
        Author::User(owner),
        json!({"user": owner, "bot": primary}),
    ));
    space
        .record(Id::new(), "channel-target-bots", drafts, json!({}))
        .await;

    let connection = Id::new();
    let secret = crate::channel::secret_name(connection);
    space
        .plane
        .secrets
        .put_named_secret(&secret, b"token")
        .await
        .unwrap();
    space
        .plane
        .store
        .record()
        .save_channel_connection(neha_record_sql::store::StoredChannelConnection {
            id: connection,
            user_id: owner,
            channel_kind: "weixin".to_owned(),
            target_bot_id: Some(other),
            external_bot_id: "bot@external.example".to_owned(),
            external_user_id: "user@external.example".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            sync_cursor: String::new(),
            last_context_token: String::new(),
            last_inbound_at: Some(now),
            sync_mode: "smart".to_owned(),
            status: "active".to_owned(),
            token_generation: 1,
            paused_until: None,
            last_error: None,
            poller_pod_id: None,
            poller_lease_until: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let channels = crate::channel::Channels::open_with_enabled(
        space.plane.store.record(),
        std::sync::Arc::clone(&space.plane.secrets),
        &crate::config::SecurityPolicy::default(),
        true,
    )
    .await;
    let context = space.context_builder().channels(Some(&channels)).build();

    // Deleting the explicit target clears the target, keeping the row and
    // its sealed token as a connection following the Primary Bot.
    bot_delete(
        &context.bots_env(),
        &account,
        Id::new(),
        "channel-target-delete".to_owned(),
        other,
    )
    .await
    .unwrap();
    let rows = space
        .plane
        .store
        .record()
        .channel_connections()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the channel connection survives its target");
    assert_eq!(
        rows[0].target_bot_id, None,
        "the explicit target is cleared"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .get_named_secret(&secret)
            .await
            .unwrap()
            .as_deref(),
        Some("token"),
        "the sealed token survives"
    );
    let cached = channels
        .connection(connection)
        .expect("the live connection survives");
    assert_eq!(cached.target_bot_id, None);
    assert!(cached.follows_primary());
    {
        let state = space.state.read().unwrap();
        assert_eq!(cached.target_bot(&state), Some(primary));
    }

    // An owner's delete refuses the Primary Bot.
    let refused = bot_delete(
        &context.bots_env(),
        &account,
        Id::new(),
        "primary-target-delete".to_owned(),
        primary,
    )
    .await
    .err()
    .expect("the Primary Bot cannot be deleted");
    assert_eq!(refused.code(), ErrorCode::InvalidArgument);
    assert_eq!(refused.message(), "Primary Bot cannot be deleted");

    // Departure cleanup deletes the Primary Bot without a row write: the
    // same connection follows the next Primary Bot.
    bot_delete_inner(
        &context.bots_env(),
        &account,
        Id::new(),
        "primary-leave-delete".to_owned(),
        primary,
        None,
    )
    .await
    .unwrap();
    let rows = space
        .plane
        .store
        .record()
        .channel_connections()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].target_bot_id, None);
    assert!(
        space
            .plane
            .secrets
            .get_named_secret(&secret)
            .await
            .unwrap()
            .is_some(),
        "the sealed token still survives"
    );
    let cached = channels
        .connection(connection)
        .expect("the connection stays live");
    let state = space.state.read().unwrap();
    assert_eq!(
        cached.target_bot(&state),
        Some(third),
        "the connection follows the next Primary Bot"
    );
}
#[test]
fn deletion_drafts_keep_the_planned_order_and_fields() {
    let account = Id::new();
    let bot = Id::new();
    let task = Id::new();
    let owner = Id::new();
    let other_task = Id::new();
    let group = Id::new();
    let board = Id::new();
    let claimant = Id::new();
    let page = Id::new();
    let computer = Id::new();
    let notice_work = Id::new();
    let run_draft = EventDraft::new(
        EventKind::RunFinished,
        Author::User(account),
        json!({"run": Id::new()}),
    );
    let resumed_draft = EventDraft::new(
        EventKind::RunResumed,
        Author::Bot(bot),
        json!({"run": Id::new()}),
    );
    let notice_draft = EventDraft::new(
        EventKind::AutomationStopped,
        Author::Bot(bot),
        json!({"work": notice_work}),
    );
    let plan = BotDeletePlan {
        member_groups: vec![group],
        tombstone_groups: vec![group],
        deleted_bot_pages: vec![page],
        archived_pages: vec![page],
        bound_tasks: vec![(task, group, Id::new(), owner)],
        assigned_tasks: vec![(other_task, group)],
        board_grants: vec![board],
        board_claimants: vec![(board, vec![claimant])],
        scheduled_boards: [board].into_iter().collect(),
        run_drafts: vec![run_draft],
        notice_drafts: vec![vec![notice_draft]],
    };
    let control = crate::screens::EndedControl {
        computer,
        session: "session-1".to_owned(),
        controller: account,
    };

    let drafts =
        build_bot_delete_drafts(account, bot, &plan, Some(&control), vec![resumed_draft]).unwrap();

    let kinds: Vec<EventKind> = drafts.iter().map(|draft| draft.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::TaskStateChanged,
            EventKind::TaskUpdated,
            EventKind::RunFinished,
            EventKind::GroupGrantRevoked,
            EventKind::BoardGrantRevoked,
            EventKind::BoardUpdated,
            EventKind::PageArchived,
            EventKind::ScreenControl,
            EventKind::RunResumed,
            EventKind::BotDeleted,
            EventKind::AutomationStopped,
        ]
    );
    assert_eq!(drafts[0].data["task"], json!(task));
    assert_eq!(drafts[0].data["by"], json!(owner));
    assert_eq!(drafts[1].data["task"], json!(other_task));
    assert_eq!(drafts[1].data["assignee"], Value::Null);
    assert_eq!(drafts[3].data["group"], json!(group));
    assert_eq!(drafts[4].data["board"], json!(board));
    assert_eq!(drafts[5].data["claimants"], json!([claimant]));
    assert_eq!(drafts[6].data["page"], json!(page));
    assert_eq!(drafts[7].data["action"], json!("released"));
    assert_eq!(drafts[9].data["bot"], json!(bot));
    assert_eq!(drafts[9].data["groups"], json!([group]));
    assert_eq!(drafts[10].data["work"], json!(notice_work));
}

#[test]
fn deletion_drafts_omit_a_control_release_without_a_held_screen() {
    let account = Id::new();
    let bot = Id::new();
    let plan = BotDeletePlan {
        member_groups: Vec::new(),
        tombstone_groups: Vec::new(),
        deleted_bot_pages: Vec::new(),
        archived_pages: Vec::new(),
        bound_tasks: Vec::new(),
        assigned_tasks: Vec::new(),
        board_grants: Vec::new(),
        board_claimants: Vec::new(),
        scheduled_boards: std::collections::BTreeSet::new(),
        run_drafts: Vec::new(),
        notice_drafts: Vec::new(),
    };

    let drafts = build_bot_delete_drafts(account, bot, &plan, None, Vec::new()).unwrap();

    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].kind, EventKind::BotDeleted);
    assert_eq!(
        drafts[0].data,
        json!({"bot": bot, "deleted_by": account, "groups": []})
    );
}

struct PersonalFixture {
    space: TestSpace,
    owner: Account,
    other: Account,
    model: Id,
    bot: Id,
    chat: Id,
}

/// A Space with a Personal Model and one Bot using it in a 1:1 Chat.
async fn personal_fixture() -> PersonalFixture {
    let space = TestSpace::open().await;
    let (owner_id, other_id, computer, provider, model, bot, chat) = (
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
            "personal-fixture",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner_id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other_id),
                    json!({"display_name": "Bo", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": computer,
                        "owner": owner_id,
                        "kind": "local",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(owner_id),
                    json!({
                        "provider": provider,
                        "protocol": "chat_completions",
                        "base_url": "http://127.0.0.1:9/v1",
                        "owner": owner_id,
                        "models": [{
                            "id": model,
                            "name": "mine",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": false,
                            "thinks": false,
                            "thinking_levels": [],
                        }],
                        "default_model": null,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": bot,
                        "owner": owner_id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                        "model": model,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": chat, "owner": owner_id, "bot": bot}),
                ),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_provider_key(provider, "sk-personal")
        .await
        .unwrap();
    PersonalFixture {
        space,
        owner: Account {
            id: owner_id,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Owner,
            is_admin: true,
        },
        other: Account {
            id: other_id,
            display_name: "Bo".to_owned(),
            role: neha::role::Role::Member,
            is_admin: false,
        },
        model,
        bot,
        chat,
    }
}

#[tokio::test]
async fn owner_bot_view_counts_owner_memories_and_reports_personal_model() {
    let fixture = personal_fixture().await;
    let (owner, bot) = (fixture.owner.id, fixture.bot);
    let group = Id::new();
    let (m1, m2, m3, m4) = (Id::new(), Id::new(), Id::new(), Id::new());
    let memory = |memory: Id,
                  kind: &str,
                  scope: &str,
                  scope_id: Option<Id>,
                  author: Id,
                  author_bot: bool,
                  text: &str,
                  replaces: Vec<Id>| {
        let mut data = json!({
            "memory": memory,
            "bot": bot,
            "kind": kind,
            "scope": scope,
            "author": author,
            "author_bot": author_bot,
            "acting": owner,
            "source": Id::new(),
            "source_kind": "command",
            "text": text,
            "replaces": replaces,
        });
        if let Some(scope_id) = scope_id {
            data["scope_id"] = json!(scope_id);
        }
        EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(owner)
    };
    fixture
        .space
        .record(
            Id::new(),
            "owner-memories",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Solo"}),
                ),
                memory(m1, "note", "owner", None, bot, true, "first", vec![]),
                memory(m2, "note", "owner", None, bot, true, "second", vec![m1]),
                memory(m3, "rule", "owner", None, owner, false, "rule", vec![]),
                memory(m4, "note", "group", Some(group), bot, true, "group", vec![]),
            ],
            json!({}),
        )
        .await;

    let context = fixture.space.context();
    let shown = bot_show(&context.bots_env(), &fixture.owner, bot)
        .await
        .unwrap();
    // m1 was superseded and m4 belongs to a Group: two active Owner entries.
    assert_eq!(shown.result["bot"]["owner_memory_count"], json!(2));
    assert_eq!(shown.result["bot"]["uses_personal_model"], json!(true));
    let listed = bot_list(&context.bots_env(), &fixture.owner).await.unwrap();
    let entry = listed
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(bot))
        .expect("the owner lists the Bot");
    assert_eq!(entry["owner_memory_count"], json!(2));
    assert_eq!(entry["uses_personal_model"], json!(true));

    // Another reader gets neither owner-only field.
    {
        let state = fixture.space.plane.state.read().unwrap();
        let bot_view = state.bots[&bot].clone();
        let counts = HashMap::from([(bot, 2_u32)]);
        let other_view = viewed_bot(
            &state,
            &bot_view,
            fixture.other.id,
            None,
            BotUsage::default(),
            &counts,
        )
        .unwrap();
        assert!(other_view.bot.owner_memory_count.is_none());
        assert!(other_view.bot.uses_personal_model.is_none());
    }
}

#[tokio::test]
async fn a_personal_model_bot_joins_solo_containers_and_shared_runs_are_refused() {
    use crate::commands::execute;
    use crate::identity::Session;
    use neha::record::GroupMemberRef;
    use neha::surface::{CommandCall, GroupCreate};

    let fixture = personal_fixture().await;
    let context = fixture.space.context();
    let session = Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let (owner, other, bot) = (fixture.owner.id, fixture.other.id, fixture.bot);

    // A Personal Model Bot joins a solo Group.
    let created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            name: "Solo".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await
    .expect("a Personal Model Bot joins a solo Group");
    let solo_group: Id = serde_json::from_value(created.result["group"].clone()).unwrap();
    {
        let state = fixture.space.plane.state.read().unwrap();
        let bot_view = state.bots[&bot].clone();
        assert!(
            crate::model::personal::admit(&state, &bot_view, solo_group, owner).is_ok(),
            "a solo Group accepts the Personal Model"
        );
    }

    // A Group created already shared refuses a Personal Model Bot, and an
    // already-shared Group refuses it through both join commands.
    for shared_create in [
        GroupCreate {
            name: "Shared users".to_owned(),
            description: None,
            users: vec![other],
            bots: vec![bot],
            public: false,
        },
        GroupCreate {
            name: "Shared public".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            public: true,
        },
    ] {
        let error = match execute(
            &context,
            &fixture.owner,
            &session,
            Id::new(),
            CommandCall::GroupCreate(shared_create),
        )
        .await
        {
            Ok(_) => panic!("a Personal Model Bot cannot join a Group created shared"),
            Err(error) => error,
        };
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("shared Group"),
            "the refusal names the shared Group: {error}"
        );
    }
    let shared_group_created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            name: "Shared".to_owned(),
            description: None,
            users: vec![other],
            bots: Vec::new(),
            public: false,
        }),
    )
    .await
    .expect("a shared Group without a Personal Model Bot is created");
    let shared_group: Id =
        serde_json::from_value(shared_group_created.result["group"].clone()).unwrap();
    let error = match execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupGrantSet {
            group: shared_group,
            principal: neha::record::GroupPrincipal::Bot { id: bot },
            role: neha::record::GroupRole::Post,
        },
    )
    .await
    {
        Ok(_) => panic!("GroupGrantSet refuses a Personal Model Bot on a shared Group"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let error = match execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupMemberAdd {
            group: shared_group,
            member: GroupMemberRef::Bot { id: bot },
        },
    )
    .await
    {
        Ok(_) => panic!("GroupMemberAdd refuses a Personal Model Bot on a shared Group"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    // A second human still joins the solo Group; the transition to shared
    // happens and the Run boundary takes over.
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupMemberAdd {
            group: solo_group,
            member: GroupMemberRef::User { id: other },
        },
    )
    .await
    .expect("a second human joins a solo Group with a Personal Model Bot");
    // An Everyone Grant on another solo Group with the same Bot is also a
    // solo-to-shared transition and is allowed.
    let public_group_created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            name: "Solo public".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await
    .expect("a second solo Group accepts the Personal Model Bot");
    let public_group: Id =
        serde_json::from_value(public_group_created.result["group"].clone()).unwrap();
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::GroupGrantSet {
            group: public_group,
            principal: neha::record::GroupPrincipal::Everyone,
            role: neha::record::GroupRole::Read,
        },
    )
    .await
    .expect("Everyone makes the solo Group shared without removing its Bot");

    // A solo Board accepts the Bot; sharing the Board is a Board-level
    // decision owned by the Board command, so it is checked in its tests.
    let board_created = execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BoardCreate {
            name: "Solo Board".to_owned(),
            description: None,
            users: Vec::new(),
            bots: vec![bot],
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await
    .expect("a Personal Model Bot joins a solo Board");
    let solo_board: Id = serde_json::from_value(board_created.result["board"].clone()).unwrap();
    {
        let state = fixture.space.plane.state.read().unwrap();
        let bot_view = state.bots[&bot].clone();
        assert!(
            crate::model::personal::admit(&state, &bot_view, solo_board, owner).is_ok(),
            "a solo Board accepts the Personal Model"
        );
    }
    // Adding a second human to the solo Board is allowed; the Board is now
    // shared, so its Runs refuse the Personal Model while the 1:1 Chat
    // keeps working.
    execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BoardGrantSet {
            board: solo_board,
            principal: neha::record::GroupPrincipal::User { id: other },
            role: neha::record::GroupRole::Post,
        },
    )
    .await
    .expect("a second human joins a solo Board with a Personal Model Bot");

    // Sharing the Bot itself to others stays refused.
    let error = match execute(
        &context,
        &fixture.owner,
        &session,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await
    {
        Ok(_) => panic!("a Personal Model Bot cannot be shared directly"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // The Bot's own 1:1 Chat keeps working while its Groups and Board are
    // shared; each shared container refuses the Personal Model at the Run
    // boundary, and the solo containers still accept it.
    {
        let state = fixture.space.plane.state.read().unwrap();
        let bot_view = state.bots[&bot].clone();
        let refusal = crate::model::personal::admit(&state, &bot_view, solo_group, owner)
            .expect_err("the now-shared solo Group refuses the Personal Model");
        assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
        let refusal = crate::model::personal::admit(&state, &bot_view, shared_group, owner)
            .expect_err("a shared Group refuses the Personal Model");
        assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
        let refusal = crate::model::personal::admit(&state, &bot_view, solo_board, owner)
            .expect_err("the now-shared Board refuses the Personal Model");
        assert_eq!(refusal, crate::model::personal::Refusal::NotPrivate);
        assert!(
            crate::model::personal::admit(&state, &bot_view, fixture.chat, owner).is_ok(),
            "the Bot's 1:1 Chat is not affected by shared containers"
        );
        let refusal = crate::model::personal::admit(&state, &bot_view, fixture.chat, other)
            .expect_err("another User cannot run the owner's Personal Model");
        assert_eq!(refusal, crate::model::personal::Refusal::NotOwner);
    }

    let bot_view = fixture.space.plane.state.read().unwrap().bots[&bot].clone();
    let resolved = fixture
        .space
        .deps()
        .model
        .resolve_run_model(
            None,
            &fixture.space.plane.state,
            &bot_view,
            fixture.chat,
            owner,
            None,
        )
        .await
        .expect("the 1:1 Chat still resolves its Personal Model");
    assert_eq!(resolved.model.id, fixture.model);
    let error = fixture
        .space
        .deps()
        .model
        .resolve_run_model(
            None,
            &fixture.space.plane.state,
            &bot_view,
            shared_group,
            owner,
            None,
        )
        .await
        .expect_err("a Run in the shared Group refuses the Personal Model");
    assert!(
        error.message().contains("Personal Model"),
        "the refusal names the Personal Model: {error}"
    );
}
