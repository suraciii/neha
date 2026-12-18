//! In-place package and skill update replay tests.

use super::*;

#[test]
fn package_and_skill_updates_keep_identities_bindings_and_rules_on_replay() {
    let owner = Id::new();
    let mut state = State::default();
    let bot = a_bot(&mut state, owner, 1);
    let computer = state.bots[&bot].computer;
    let chat = state.bots[&bot].chat;
    let plugin = Id::new();
    let server = Id::new();
    let skill = Id::new();
    let server_rule = Id::new();
    let skill_rule = Id::new();
    let skill_data = |description: &str, body: &str, sha256: &str| {
        serde_json::json!({
            "skill": skill,
            "library": "space",
            "name": "weekly-report",
            "description": description,
            "body": body,
            "scripts": [{"name": "collect.sh", "sha256": sha256}],
            "references": [{"name": "guides/runbook.md", "sha256": "b".repeat(64)}],
            "assets": [{"name": "logo.svg", "sha256": "c".repeat(64)}],
            "plugin": plugin,
        })
    };
    let record = [
        event(
            EventKind::PluginInstalled,
            Author::User(owner),
            serde_json::json!({
                "plugin": plugin,
                "name": "reports",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": "https://example.com/reports@old",
                "servers": [server],
                "skills": [skill],
            }),
            3,
        ),
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": "reports-docs",
                "url": "https://example.com/old",
                "scope": "space",
                "by": owner,
                "plugin": plugin,
            }),
            4,
        ),
        event(
            EventKind::SkillAdded,
            Author::User(owner),
            skill_data("Old description.", "Old body.", &"d".repeat(64)),
            5,
        ),
        event(
            EventKind::BotMcpEnabled,
            Author::User(owner),
            serde_json::json!({"bot": bot, "server": server}),
            6,
        ),
        event(
            EventKind::BotSkillEnabled,
            Author::User(owner),
            serde_json::json!({"bot": bot, "skill": skill}),
            7,
        ),
        acted_event(
            EventKind::RuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": server_rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "search",
                "server": server,
            }),
            8,
        ),
        acted_event(
            EventKind::RuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": skill_rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "run_skill_script",
                "skill": skill,
                "script": "collect.sh",
            }),
            9,
        ),
        event(
            EventKind::PluginUpdated,
            Author::User(owner),
            serde_json::json!({
                "plugin": plugin,
                "name": "reports",
                "version": "2.0.0",
                "digest": "e".repeat(64),
                "source": "https://example.com/reports@new",
                "servers": [server],
                "skills": [skill],
            }),
            10,
        ),
        event(
            EventKind::SkillUpdated,
            Author::User(owner),
            skill_data("New description.", "New body.", &"f".repeat(64)),
            11,
        ),
    ];
    for event in &record {
        state.apply(event).unwrap();
    }

    assert_eq!(state.plugins.len(), 1);
    assert_eq!(state.plugins[0].plugin, plugin);
    assert_eq!(state.plugins[0].version.as_deref(), Some("2.0.0"));
    assert_eq!(state.plugins[0].digest, "e".repeat(64));
    assert_eq!(state.plugins[0].servers, [server]);
    assert_eq!(state.plugins[0].skills, [skill]);
    assert_eq!(state.bots[&bot].mcps, [server]);
    assert_eq!(state.bots[&bot].skills, [skill]);
    assert_eq!(state.rules.len(), 2);
    assert_eq!(state.rules[0].server, Some(server));
    assert_eq!(state.rules[1].skill, Some(skill));
    let updated = state.skill(skill).unwrap();
    assert_eq!(updated.description, "New description.");
    assert_eq!(updated.body, "New body.");
    assert_eq!(updated.scripts[0].sha256, "f".repeat(64));
    assert_eq!(updated.references[0].name, "guides/runbook.md");
    assert_eq!(updated.assets[0].name, "logo.svg");

    let mut replayed = State::default();
    replayed
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    replayed
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ))
        .unwrap();
    for event in &record {
        replayed.apply(event).unwrap();
    }
    assert_eq!(replayed.plugins, state.plugins);
    assert_eq!(replayed.mcps, state.mcps);
    assert_eq!(replayed.skills, state.skills);
    assert_eq!(replayed.bots[&bot].mcps, state.bots[&bot].mcps);
    assert_eq!(replayed.bots[&bot].skills, state.bots[&bot].skills);
    assert_eq!(replayed.rules, state.rules);

    // A record written before either update kind existed still replays.
    let mut old = State::default();
    old.apply(&event(
        EventKind::ComputerCreated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": "hosted",
            "workspace": "/tmp/workspace",
        }),
        1,
    ))
    .unwrap();
    old.apply(&event(
        EventKind::BotCreated,
        Author::User(owner),
        serde_json::json!({
            "bot": bot,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
        }),
        2,
    ))
    .unwrap();
    for event in &record[..7] {
        old.apply(event).unwrap();
    }
    assert_eq!(old.plugins[0].version.as_deref(), Some("1.0.0"));
    assert_eq!(old.skill(skill).unwrap().description, "Old description.");
}

#[test]
fn script_external_read_history_survives_restoring_the_same_bytes() {
    let owner = Id::new();
    let mut state = State::default();
    let skill = Id::new();
    let x_sha = "a".repeat(64);
    let y_sha = "b".repeat(64);
    let apply = |state: &mut State,
                 kind: EventKind,
                 sha: &str,
                 external_read: bool,
                 always_ask: bool,
                 outgoing_draft: bool,
                 seq: i64| {
        let mut script = serde_json::json!({
            "name": "mail-read.sh",
            "sha256": sha,
            "external_read": external_read,
            "always_ask": always_ask,
        });
        if outgoing_draft {
            script["outgoing_draft"] = serde_json::json!({
                "source": "email",
                "kind": "email",
                "flags": {
                    "to": "--to",
                    "subject": "--subject",
                    "body": "--body",
                },
            });
        }
        state
            .apply(&event(
                kind,
                Author::User(owner),
                serde_json::json!({
                    "skill": skill,
                    "library": "space",
                    "name": "email",
                    "description": "Mail",
                    "body": "Mail",
                    "scripts": [script],
                }),
                seq,
            ))
            .unwrap();
    };
    apply(
        &mut state,
        EventKind::SkillAdded,
        &x_sha,
        true,
        true,
        true,
        1,
    );
    assert!(state.skills[0].scripts[0].external_read);
    apply(
        &mut state,
        EventKind::SkillUpdated,
        &y_sha,
        false,
        false,
        false,
        2,
    );
    assert!(
        !state.skills[0].scripts[0].external_read
            && !state.skills[0].scripts[0].always_ask
            && state.skills[0].scripts[0].outgoing_draft.is_none(),
        "new bytes that never declared protection stay ordinary"
    );
    assert!(!crate::state::taint::skill_script_external_read(
        &state,
        Some(skill),
        Some("mail-read.sh"),
        Some(&y_sha)
    ));
    apply(
        &mut state,
        EventKind::SkillUpdated,
        &x_sha,
        false,
        false,
        false,
        3,
    );

    assert!(
        state.skills[0].scripts[0].external_read
            && state.skills[0].scripts[0].always_ask
            && state.skills[0].scripts[0].outgoing_draft.is_some(),
        "restoring the earlier bytes restores their full safety metadata"
    );
    assert!(
        crate::state::taint::skill_script_external_read(
            &state,
            Some(skill),
            Some("mail-read.sh"),
            Some(&x_sha)
        ),
        "restoring the earlier bytes must not erase their external-read history"
    );
}

#[test]
fn script_outgoing_draft_history_keeps_the_strongest_declaration() {
    let owner = Id::new();
    let skill = Id::new();
    let sha = "c".repeat(64);
    let mut state = State::default();
    let apply = |state: &mut State, kind: EventKind, fields: &[(&str, &str)], seq: i64| {
        let flags: serde_json::Map<String, serde_json::Value> = fields
            .iter()
            .map(|(field, flag)| ((*field).to_owned(), serde_json::json!(flag)))
            .collect();
        state
            .apply(&event(
                kind,
                Author::User(owner),
                serde_json::json!({
                    "skill": skill,
                    "library": "space",
                    "name": "email",
                    "description": "Mail",
                    "body": "Mail",
                    "scripts": [{
                        "name": "mail-send.sh",
                        "sha256": sha,
                        "outgoing_draft": {
                            "source": "email",
                            "kind": "email",
                            "flags": flags,
                        },
                    }],
                }),
                seq,
            ))
            .unwrap();
    };
    apply(
        &mut state,
        EventKind::SkillAdded,
        &[("to", "--to"), ("subject", "--subject")],
        1,
    );
    apply(
        &mut state,
        EventKind::SkillUpdated,
        &[("to", "--to"), ("subject", "--subject"), ("body", "--body")],
        2,
    );
    let strong = state.skills[0].scripts[0]
        .outgoing_draft
        .as_ref()
        .expect("a stronger declaration is kept");
    assert!(strong.flags.contains_key("body"));

    apply(
        &mut state,
        EventKind::SkillUpdated,
        &[("to", "--to"), ("subject", "--subject")],
        3,
    );
    let current = state.skills[0].scripts[0]
        .outgoing_draft
        .as_ref()
        .expect("a weaker declaration cannot downgrade the recorded one");
    assert!(current.flags.contains_key("body"));
}
