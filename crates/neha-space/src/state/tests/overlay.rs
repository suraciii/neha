//! Direct State and OverlayState equivalence at the reducer boundary.

use neha::record::{QuestionInput, RunStatus, TaskState};

use super::*;
use crate::state::access::StateCollections;
use crate::state::{QuestionView, TaskView};

fn first_difference<'a>(
    left: &'a serde_json::Value,
    right: &'a serde_json::Value,
    path: &str,
) -> Option<(&'a serde_json::Value, &'a serde_json::Value, String)> {
    if left == right {
        return None;
    }
    match (left, right) {
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            for key in left.keys().chain(right.keys()) {
                let next = format!("{path}.{key}");
                match (left.get(key), right.get(key)) {
                    (Some(left), Some(right)) => {
                        if let Some(difference) = first_difference(left, right, &next) {
                            return Some(difference);
                        }
                    }
                    (Some(left), None) => return Some((left, &serde_json::Value::Null, next)),
                    (None, Some(right)) => return Some((&serde_json::Value::Null, right, next)),
                    (None, None) => {}
                }
            }
            None
        }
        (serde_json::Value::Array(left), serde_json::Value::Array(right)) => {
            for index in 0..left.len().max(right.len()) {
                let next = format!("{path}[{index}]");
                match (left.get(index), right.get(index)) {
                    (Some(left), Some(right)) => {
                        if let Some(difference) = first_difference(left, right, &next) {
                            return Some(difference);
                        }
                    }
                    (Some(left), None) => return Some((left, &serde_json::Value::Null, next)),
                    (None, Some(right)) => return Some((&serde_json::Value::Null, right, next)),
                    (None, None) => {}
                }
            }
            None
        }
        _ => Some((left, right, path.to_owned())),
    }
}

fn apply_both(direct: &mut State, overlay: &mut OverlayState<'_>, event: &Event) {
    let base_before = overlay.base().clone();
    let overlay_before = overlay.materialize();
    let direct_result = apply_event::<State>(direct, event);
    let overlay_result = apply_event::<OverlayState<'_>>(overlay, event);
    assert_eq!(
        direct_result,
        overlay_result,
        "different result for {} at {}",
        event.kind.as_str(),
        event.seq
    );
    assert_eq!(overlay.base(), &base_before, "the immutable base changed");
    if overlay_result.is_ok() {
        let materialized = overlay.materialize();
        if direct != &materialized {
            let left = serde_json::to_value(direct).unwrap();
            let right = serde_json::to_value(&materialized).unwrap();
            if let Some((left, right, path)) = first_difference(&left, &right, "$") {
                panic!(
                    "different state after {} at {}: {path}: direct={left:?} overlay={right:?}",
                    event.kind.as_str(),
                    event.seq
                );
            }
            panic!(
                "different skipped state after {} at {}",
                event.kind.as_str(),
                event.seq
            );
        }
    } else {
        assert_eq!(
            overlay.materialize(),
            overlay_before,
            "a rejected event left a partial overlay update"
        );
        // Legacy direct application may already have mutated before its error.
        // Reset it to the last committed overlay state so later prefixes still
        // compare the same accepted record.
        *direct = overlay.materialize();
    }
}

#[test]
fn read_set_distinguishes_absent_from_unloaded_and_writes_copy_on_write() {
    let (mut base, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut base, owner, bot, chat, run, 4);
    let message = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": message, "chat": chat, "text": "hello"}),
        5,
    ))
    .unwrap();
    let page = Id::new();
    base.apply(&acted_event(
        EventKind::PageCreated,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Report",
        }),
        6,
    ))
    .unwrap();

    let overlay = OverlayState::new(&base, ReadSet::default());
    assert!(matches!(overlay.message(&message), Lookup::NotLoaded(_)));
    assert!(matches!(overlay.run(&run), Lookup::NotLoaded(_)));
    assert!(matches!(overlay.page(&page), Lookup::NotLoaded(_)));
    assert!(matches!(overlay.message(&Id::new()), Lookup::NotLoaded(_)));

    let mut overlay = OverlayState::new(
        &base,
        ReadSet::default()
            .with_message(message)
            .with_run(run)
            .with_page(page),
    );
    assert!(matches!(overlay.message(&message), Lookup::Loaded(_)));
    assert!(matches!(overlay.run(&run), Lookup::Loaded(_)));
    assert!(matches!(overlay.page(&page), Lookup::Loaded(_)));
    assert!(matches!(overlay.message(&Id::new()), Lookup::NotLoaded(_)));

    overlay.user_mut(&owner).unwrap().display_name = "Changed".to_owned();
    overlay.set_standing_work_paused(true);
    overlay.push_user_order(Id::new());
    overlay.retain_messages(|_| false);
    assert_eq!(base.users[&owner].display_name, "Ada");
    assert!(!base.standing_work_paused);
    assert_eq!(base.messages.len(), 1);
    let materialized = overlay.materialize();
    assert_eq!(materialized.users[&owner].display_name, "Changed");
    assert!(materialized.standing_work_paused);
    assert!(materialized.messages.is_empty());
}

#[test]
fn a_rejected_event_rolls_back_overlay_but_preserves_legacy_direct_behavior() {
    let (mut direct, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut direct, owner, bot, chat, run, 4);
    let missing = Id::new();
    direct.replies.insert(missing, Vec::new());
    let base = direct.clone();
    let overlay = OverlayState::new(&base, ReadSet::all());
    let event = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": missing, "status": "succeeded"}),
        5,
    );
    let direct_result = apply_event::<State>(&mut direct, &event);
    assert!(direct_result.is_err());
    // The old reducer touches replay/token collections before checking the Run.
    assert_ne!(&direct, overlay.base());
    let mut overlay = overlay;
    let overlay_result = apply_event::<OverlayState<'_>>(&mut overlay, &event);
    assert_eq!(direct_result, overlay_result);
    assert_eq!(overlay.materialize(), *overlay.base());
}

#[test]
fn every_event_kind_has_the_same_direct_and_overlay_outcome() {
    let base = State::default();
    for kind in EventKind::ALL {
        let event = event(*kind, Author::User(Id::new()), serde_json::json!({}), 1);
        let mut direct = base.clone();
        let mut overlay = OverlayState::new(&base, ReadSet::all());
        apply_both(&mut direct, &mut overlay, &event);
    }
}

#[test]
fn representative_success_prefixes_match_including_cascades() {
    let (mut base, owner, bot, chat) = vault_state();
    let member = Id::new();
    a_user(&mut base, member, 1);
    let group = Id::new();
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        2,
    ))
    .unwrap();
    for (member, seq) in [(member, 3), (bot, 4)] {
        base.apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": if member == bot {
                    serde_json::json!({"kind": "bot", "id": bot})
                } else {
                    serde_json::json!({"kind": "user", "id": member})
                },
                "added_by": owner,
            }),
            seq,
        ))
        .unwrap();
    }
    let root = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": root, "chat": group, "text": "root"}),
        5,
    ))
    .unwrap();
    let page = Id::new();
    base.apply(&acted_event(
        EventKind::PageCreated,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Report",
        }),
        6,
    ))
    .unwrap();
    let work = Id::new();
    base
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "daily",
                "trigger": {"kind": "schedule", "at": Timestamp::from_microseconds(300_000_000).unwrap()},
                "prompt": "do it",
                "time_zone": "UTC",
            }),
            7,
        ))
        .unwrap();
    let run = Id::new();
    base.apply(&acted_event(
        EventKind::RunQueued,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
            "origin": "standing_work",
            "standing_work": work,
            "standing_scheduled_at": Timestamp::from_microseconds(300_000_000).unwrap(),
        }),
        8,
    ))
    .unwrap();
    base.apply(&acted_event(
        EventKind::StandingWorkFired,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "work": work,
            "scheduled_at": Timestamp::from_microseconds(300_000_000).unwrap(),
            "outcome": {"kind": "started", "run": run, "check": null},
        }),
        9,
    ))
    .unwrap();
    base.apply(&acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        owner,
        run_data(chat, bot, run),
        10,
    ))
    .unwrap();
    let approval = Id::new();
    base.apply(&acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        approval_requested(chat, bot, base.bots[&bot].computer, owner, run, approval),
        12,
    ))
    .unwrap();
    let task = Id::new();
    base.tasks.insert(
        task,
        TaskView {
            task,
            group,
            root_message: root,
            thread: root,
            owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Claimed,
            active_run: Some(run),
            claimed_by: Some(bot),
            created: Timestamp::from_microseconds(0).unwrap(),
            changed_seq: Seq::from_i64(0).unwrap(),
        },
    );
    let question = Id::new();
    base.questions.insert(
        question,
        QuestionView {
            question,
            message: Id::new(),
            run,
            chat,
            bot,
            acting: owner,
            step: 1,
            index: 0,
            call: "question".to_owned(),
            input: QuestionInput {
                text: "Continue?".to_owned(),
                options: None,
                detail: None,
            },
            decision: None,
            answer: None,
            expired: false,
            closed: false,
            expires_at: None,
            seq: Seq::from_i64(13).unwrap(),
        },
    );
    base.runs.get_mut(&run).unwrap().question = Some(question);

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    let mut seq = 14;
    let mut events = Vec::new();
    events.push(acted_event(
        EventKind::ApprovalDecided,
        Author::User(owner),
        owner,
        approval_decided(run, approval, true, owner),
        seq,
    ));
    seq += 1;
    events.push(acted_event(
        EventKind::PageSaved,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "version": 1,
            "media_type": "text/html",
            "size": 5,
            "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::MessageAdded,
        Author::User(member),
        serde_json::json!({"message": Id::new(), "chat": group, "text": "reply", "reply_to": root}),
        seq,
    ));
    seq += 1;
    events.push(acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "status": "failed", "error": "boom"}),
        seq,
    ));
    seq += 1;
    let mut former_members = vec![member, owner];
    former_members.sort_unstable();
    events.push(event(
        EventKind::GroupDeleted,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "deleted_by": owner,
            "members": former_members,
            "was_public": false,
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::PageDeleted,
        Author::User(owner),
        serde_json::json!({
            "page": page,
            "access": {"kind": "owner_only"},
            "source_chat": chat,
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::BotDeleted,
        Author::User(owner),
        serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::UserRemoved,
        Author::User(member),
        serde_json::json!({"user": member, "owner": owner}),
        seq,
    ));
    for event in events {
        apply_both(&mut direct, &mut overlay, &event);
        if event.kind == EventKind::RunFinished {
            assert_eq!(direct.standing_work[&work].failures, 1);
        }
    }
    assert_eq!(direct.tasks[&task].state, TaskState::Failed);
    assert!(direct.questions[&question].closed);
    assert!(direct.messages.iter().any(|message| message.chat == group));
}

#[test]
fn a_seeded_two_hundred_event_sequence_matches_at_every_prefix() {
    let (base, owner, bot, chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    let mut seed = 0x5eed_u64;
    for (index, seq) in (0..200).zip(4_i64..) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let event = match index % 10 {
            0 => {
                let run = Id::new();
                acted_event(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            1 => {
                let run = direct
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Queued)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            2 => {
                let run = direct
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    owner,
                    run_finished(run, "succeeded"),
                    seq,
                )
            }
            3 => event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "space"},
                    "muted": seed & 1 == 0,
                }),
                seq,
            ),
            4 => event(
                EventKind::UserInFlightMode,
                Author::User(owner),
                serde_json::json!({"user": owner, "in_flight_mode": if seed & 1 == 0 {"steer"} else {"queue"}}),
                seq,
            ),
            5 => event(
                EventKind::UserPrimaryBotSet,
                Author::User(owner),
                serde_json::json!({"user": owner, "bot": bot}),
                seq,
            ),
            6 => event(
                EventKind::SpaceUpdated,
                Author::User(owner),
                serde_json::json!({
                    "welcome_bot": seed & 1 == 0,
                    "standing_work_paused": seed & 2 == 0,
                }),
                seq,
            ),
            _ => event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("message {index} {}", seed % 997),
                }),
                seq,
            ),
        };
        apply_both(&mut direct, &mut overlay, &event);
    }
}

#[test]
fn entities_created_and_deleted_in_one_batch_match_at_every_prefix() {
    let (base, owner, _bot, _chat) = vault_state();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let page = Id::new();
    let group = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    let events = [
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            4,
        ),
        event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Batch",
                "computer": computer,
                "chat": chat,
            }),
            5,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            6,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": chat, "text": "batch"}),
            7,
        ),
        acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Batch",
            }),
            8,
        ),
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Batch"}),
            9,
        ),
        event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            10,
        ),
        event(
            EventKind::PageDeleted,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "access": {"kind": "owner_only"},
                "source_chat": chat,
            }),
            11,
        ),
        event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            12,
        ),
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            13,
        ),
        event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": computer}),
            14,
        ),
    ];
    for event in events {
        apply_both(&mut direct, &mut overlay, &event);
    }
    assert!(!direct.bots.contains_key(&bot));
    assert!(!direct.computers.contains_key(&computer));
    assert!(direct.messages.is_empty());
    assert!(direct.pages.is_empty());
    assert!(direct.groups.is_empty());
}

#[test]
fn additional_success_variants_match_between_state_and_overlay() {
    let (base, owner, bot, chat) = vault_state();
    let computer = base.bots[&bot].computer;
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    let mut seq = 4;
    let mut events = Vec::new();
    let mut push = |kind, author, data| {
        events.push(event(kind, author, data, seq));
        seq += 1;
    };

    let provider = Id::new();
    let model = Id::new();
    push(
        EventKind::ProviderAdded,
        Author::User(owner),
        serde_json::json!({
            "provider": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9000/v1",
            "models": [],
            "default_model": null,
        }),
    );
    push(
        EventKind::ProviderKeyReplaced,
        Author::User(owner),
        serde_json::json!({"provider": provider}),
    );
    push(
        EventKind::ProviderModelsUpdated,
        Author::User(owner),
        serde_json::json!({
            "provider": provider,
            "models": [legacy_model(model, "model", false, serde_json::json!([]), 1000)],
            "default_model": model,
        }),
    );
    push(
        EventKind::ProviderRemoved,
        Author::User(owner),
        serde_json::json!({"provider": provider}),
    );

    let rule = Id::new();
    push(
        EventKind::RuleAdded,
        Author::User(owner),
        serde_json::json!({
            "rule": rule,
            "bot": bot,
            "user": owner,
            "effect": "allow",
            "tool": "search",
        }),
    );
    push(
        EventKind::RuleRemoved,
        Author::User(owner),
        serde_json::json!({"rule": rule, "bot": bot, "user": owner}),
    );

    let skill = Id::new();
    let skill_data = |description: &str| {
        serde_json::json!({
            "skill": skill,
            "library": "space",
            "name": "weekly-report",
            "description": description,
            "body": "body",
            "scripts": [],
            "references": [],
            "assets": [],
        })
    };
    push(
        EventKind::SkillAdded,
        Author::User(owner),
        skill_data("one"),
    );
    push(
        EventKind::SkillUpdated,
        Author::User(owner),
        skill_data("two"),
    );
    push(
        EventKind::BotSkillEnabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "skill": skill}),
    );
    push(
        EventKind::BotSkillDisabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "skill": skill}),
    );
    push(
        EventKind::SkillRemoved,
        Author::User(owner),
        serde_json::json!({"skill": skill}),
    );

    let server = Id::new();
    push(
        EventKind::McpServerAdded,
        Author::User(owner),
        serde_json::json!({
            "server": server,
            "name": "docs",
            "url": "https://example.com/mcp",
            "scope": "space",
            "by": owner,
        }),
    );
    push(
        EventKind::McpServerUpdated,
        Author::User(owner),
        serde_json::json!({"server": server, "url": "https://example.com/new"}),
    );
    push(
        EventKind::BotMcpEnabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "server": server}),
    );
    push(
        EventKind::BotMcpDisabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "server": server}),
    );
    push(
        EventKind::McpServerRemoved,
        Author::User(owner),
        serde_json::json!({"server": server}),
    );

    let plugin = Id::new();
    let plugin_data = |version: &str| {
        serde_json::json!({
            "plugin": plugin,
            "name": "reports",
            "version": version,
            "digest": "a".repeat(64),
            "source": "https://example.com/reports",
            "servers": [],
            "skills": [],
        })
    };
    push(
        EventKind::PluginInstalled,
        Author::User(owner),
        plugin_data("1.0.0"),
    );
    push(
        EventKind::PluginUpdated,
        Author::User(owner),
        plugin_data("2.0.0"),
    );
    push(
        EventKind::PluginReported,
        Author::User(owner),
        serde_json::json!({"plugin": plugin, "skipped": []}),
    );
    push(
        EventKind::PluginDisabled,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );
    push(
        EventKind::PluginEnabled,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );
    push(
        EventKind::PluginRemoved,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );

    let run = Id::new();
    push(
        EventKind::RunQueued,
        Author::Bot(bot),
        run_data(chat, bot, run),
    );
    push(
        EventKind::RunStarted,
        Author::Bot(bot),
        run_data(chat, bot, run),
    );
    let memory = Id::new();
    push(
        EventKind::MemoryAdded,
        Author::Bot(bot),
        memory_added(
            memory,
            bot,
            "note",
            "owner",
            None,
            owner,
            false,
            owner,
            "note",
            &[],
        ),
    );
    push(
        EventKind::MemoryAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "memory", "answer": "ok"}),
    );
    push(
        EventKind::MemoryRemoved,
        Author::User(owner),
        serde_json::json!({"memory": memory}),
    );

    let entry = Id::new();
    push(
        EventKind::VaultSaved,
        Author::User(owner),
        vault_saved(entry, owner, "site", VaultBots::All, None, None),
    );
    push(
        EventKind::VaultUpdated,
        Author::User(owner),
        serde_json::json!({
            "entry": entry,
            "owner": owner,
            "label": "Updated",
            "hint": "hint",
            "bots": "all",
        }),
    );
    push(
        EventKind::VaultUsed,
        Author::Bot(bot),
        serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
    );
    push(
        EventKind::VaultRemoved,
        Author::User(owner),
        serde_json::json!({"entry": entry}),
    );

    let work = Id::new();
    push(
        EventKind::StandingWorkAdded,
        Author::Bot(bot),
        serde_json::json!({
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "daily",
            "trigger": {"kind": "schedule", "every_seconds": 300},
            "prompt": "do it",
            "time_zone": "UTC",
        }),
    );
    push(
        EventKind::StandingWorkUpdated,
        Author::Bot(bot),
        serde_json::json!({"work": work, "name": "weekly"}),
    );
    push(
        EventKind::StandingWorkFingerprint,
        Author::Bot(bot),
        serde_json::json!({"work": work, "fingerprint": "abc"}),
    );
    push(
        EventKind::StandingWorkAutoPaused,
        Author::Bot(bot),
        serde_json::json!({"work": work, "failures": 5}),
    );
    push(
        EventKind::StandingWorkRemoved,
        Author::Bot(bot),
        serde_json::json!({"work": work}),
    );

    let question = Id::new();
    let card_message = Id::new();
    push(
        EventKind::MessageAdded,
        Author::Bot(bot),
        serde_json::json!({
            "message": card_message,
            "chat": chat,
            "text": "Continue?",
            "run": run,
            "card": {"kind": "question", "question": question, "input": {"text": "Continue?"}},
        }),
    );
    push(
        EventKind::QuestionRequested,
        Author::Bot(bot),
        serde_json::json!({
            "question": question,
            "message": card_message,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "question",
            "input": {"text": "Continue?"},
            "expires_at": null,
        }),
    );
    let answer = Id::new();
    push(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": answer, "chat": chat, "text": "yes", "run": run}),
    );
    push(
        EventKind::QuestionDecided,
        Author::User(owner),
        serde_json::json!({
            "question": question,
            "run": run,
            "user": owner,
            "message": answer,
            "decision": {"kind": "answered", "text": "yes"},
        }),
    );

    push(
        EventKind::BotUpdated,
        Author::User(owner),
        serde_json::json!({"bot": bot, "manage_bots": true}),
    );
    push(
        EventKind::BotRenamed,
        Author::User(owner),
        serde_json::json!({"bot": bot, "name": "Renamed"}),
    );
    push(
        EventKind::BotAccessChanged,
        Author::User(owner),
        serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
    );
    push(
        EventKind::ComputerUpdated,
        Author::User(owner),
        serde_json::json!({"computer": computer, "sharing": "shared"}),
    );
    push(
        EventKind::ComputerRenamed,
        Author::User(owner),
        serde_json::json!({"computer": computer, "name": "Renamed"}),
    );
    push(
        EventKind::ScreenControl,
        Author::User(owner),
        serde_json::json!({
            "session": "session",
            "bot": bot,
            "controller": owner,
            "action": "claimed",
        }),
    );
    push(
        EventKind::RunFinished,
        Author::Bot(bot),
        run_finished(run, "succeeded"),
    );

    for event in events {
        apply_both(&mut direct, &mut overlay, &event);
    }
}
