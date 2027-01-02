use super::super::*;
use super::test_support::*;
use neha::surface::SkillUpdate;

async fn space_with_bot() -> (TestSpace, Account, Id, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let bot = Id::new();
    let computer = Id::new();
    space
        .record(
            Id::new(),
            "owner",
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
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    (space, owner, bot, computer)
}

async fn recorded_skill(
    space: &TestSpace,
    author: Id,
    library: SkillLibrary,
    bot: Option<Id>,
    plugin: Option<Id>,
    script: (&str, &str),
) -> Id {
    let skill = Id::new();
    let sha256 = space
        .plane
        .blobs
        .put_slice(script.1.as_bytes())
        .await
        .unwrap();
    let reference = space
        .plane
        .blobs
        .put_slice(b"Reference text.")
        .await
        .unwrap();
    let asset = space.plane.blobs.put_slice(b"<svg/>").await.unwrap();
    space
        .record(
            Id::new(),
            "skill",
            vec![
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(author),
                    json!({
                        "skill": skill,
                        "library": library,
                        "bot": bot,
                        "name": "weekly-report",
                        "description": "Write the weekly report.",
                        "body": "Collect the docs.",
                        "scripts": [{"name": script.0, "sha256": sha256}],
                        "references": [{"name": "guides/runbook.md", "sha256": reference}],
                        "assets": [{"name": "logo.svg", "sha256": asset}],
                        "plugin": plugin,
                    }),
                )
                .at_version(2),
            ],
            json!({}),
        )
        .await;

    skill
}

fn update(skill: Id, scripts: Option<Vec<neha::surface::SkillAddScript>>) -> SkillUpdate {
    SkillUpdate {
        skill,
        description: "Updated description.".to_owned(),
        body: "Updated body.".to_owned(),
        scripts,
    }
}

#[tokio::test]
async fn skill_detail_reads_scripts_and_keeps_bot_skills_private() {
    let (space, owner, bot, _computer) = space_with_bot().await;
    let stranger = account(false);
    let skill = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Bot,
        Some(bot),
        None,
        ("collect.sh", "printf collected"),
    )
    .await;
    let context = space.context();
    let context = context.skill_env();

    let shown = super::super::skill_detail(&context, &owner, skill, None)
        .await
        .unwrap();
    assert_eq!(shown.result["skill"], json!(skill));
    assert_eq!(shown.result["library"], json!("bot"));
    assert_eq!(shown.result["bot"], json!(bot));
    assert_eq!(shown.result["body"], json!("Collect the docs."));
    assert_eq!(
        shown.result["scripts"],
        json!([{
            "name": "collect.sh",
            "sha256": neha::blob::digest(b"printf collected"),
            "content": "printf collected",
        }])
    );
    assert_eq!(
        shown.result["references"],
        json!([{
            "name": "guides/runbook.md",
            "sha256": neha::blob::digest(b"Reference text."),
        }])
    );
    assert_eq!(
        shown.result["assets"],
        json!([{
            "name": "logo.svg",
            "sha256": neha::blob::digest(b"<svg/>"),
        }])
    );
    assert_eq!(
        refused(super::super::skill_detail(&context, &stranger, skill, None).await).code(),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn skill_detail_refuses_bytes_that_do_not_match_the_record() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let skill = Id::new();
    let expected = neha::blob::digest(b"expected");
    space
        .plane
        .blobs
        .put_unchecked(&expected, b"tampered")
        .await
        .unwrap();
    space
        .record(
            Id::new(),
            "tampered",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner.id),
                json!({
                    "skill": skill,
                    "library": "space",
                    "name": "tampered",
                    "description": "Tampered script.",
                    "body": "Body.",
                    "scripts": [{"name": "run.sh", "sha256": expected}],
                }),
            )],
            json!({}),
        )
        .await;

    let error = refused(
        super::super::skill_detail(&space.context().skill_env(), &owner, skill, None).await,
    );

    assert_eq!(error.code(), ErrorCode::Internal);
    assert!(!error.to_string().contains("tampered"), "{error}");
}

#[tokio::test]
async fn skill_detail_rejects_an_oversized_script_in_summary_and_by_name() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let skill = Id::new();
    let content = "x".repeat(neha::record::MAX_SKILL_BODY_BYTES + 1);
    assert_eq!(content.len(), 65_537);
    assert!(std::str::from_utf8(content.as_bytes()).is_ok());
    let sha256 = space
        .plane
        .blobs
        .put_slice(content.as_bytes())
        .await
        .unwrap();
    assert_eq!(sha256, neha::blob::digest(content.as_bytes()));
    space
        .record(
            Id::new(),
            "oversized script",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner.id),
                json!({
                    "skill": skill,
                    "library": "space",
                    "name": "oversized",
                    "description": "Oversized script.",
                    "body": "Body.",
                    "scripts": [{"name": "run.sh", "sha256": sha256}],
                }),
            )],
            json!({}),
        )
        .await;

    // The digest and UTF-8 are valid, so only the 64 KiB script bound refuses
    // these reads.
    for script in [None, Some("run.sh".to_owned())] {
        let error = refused(
            super::super::skill_detail(&space.context().skill_env(), &owner, skill, script).await,
        );
        assert_eq!(error.code(), ErrorCode::Internal);
    }
}

#[tokio::test]
async fn skill_detail_keeps_metadata_and_reads_large_scripts_on_demand() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let skill = Id::new();
    let content = "x".repeat(neha::record::MAX_SKILL_BODY_BYTES);
    let sha256 = space
        .plane
        .blobs
        .put_slice(content.as_bytes())
        .await
        .unwrap();
    let scripts: Vec<Value> = (0..20)
        .map(|index| json!({"name": format!("run-{index}.sh"), "sha256": sha256}))
        .collect();
    space
        .record(
            Id::new(),
            "large skill",
            vec![EventDraft::new(
                EventKind::SkillAdded,
                Author::User(owner.id),
                json!({
                    "skill": skill,
                    "library": "space",
                    "name": "large",
                    "description": "Large skill.",
                    "body": "Body.",
                    "scripts": scripts,
                }),
            )],
            json!({}),
        )
        .await;

    let shown = super::super::skill_detail(&space.context().skill_env(), &owner, skill, None)
        .await
        .unwrap();
    assert_eq!(shown.result["body"], json!("Body."));
    assert_eq!(shown.result["truncated"], json!(true));
    let scripts = shown.result["scripts"].as_array().unwrap();
    assert_eq!(scripts.len(), 20);
    assert!(scripts.iter().all(|script| script["name"].is_string()));
    assert!(scripts.iter().all(|script| script["sha256"].is_string()));
    assert!(scripts.iter().any(|script| script.get("content").is_none()));
    assert!(scripts.iter().any(|script| script.get("content").is_some()));
    assert!(
        serde_json::to_vec(&shown.result).unwrap().len() <= super::super::MAX_COMMAND_RESULT_BYTES
    );

    let last = super::super::skill_detail(
        &space.context().skill_env(),
        &owner,
        skill,
        Some("run-19.sh".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(last.result["body"], json!("Body."));
    assert_eq!(last.result["truncated"], json!(false));
    assert_eq!(last.result["scripts"].as_array().unwrap().len(), 1);
    assert_eq!(last.result["scripts"][0]["name"], json!("run-19.sh"));
    assert_eq!(last.result["scripts"][0]["content"], json!(content));
    assert_eq!(
        refused(
            super::super::skill_detail(
                &space.context().skill_env(),
                &owner,
                skill,
                Some("../run-19.sh".to_owned()),
            )
            .await
        )
        .code(),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn skill_update_preserves_bindings_and_scripts_have_three_states() {
    let (space, owner, bot, _computer) = space_with_bot().await;
    let skill = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Bot,
        Some(bot),
        None,
        ("collect.sh", "printf old"),
    )
    .await;
    space
        .record(
            Id::new(),
            "enable",
            vec![EventDraft::new(
                EventKind::BotSkillEnabled,
                Author::User(owner.id),
                json!({"bot": bot, "skill": skill}),
            )],
            json!({}),
        )
        .await;
    let rule = ask(neha_loop::tools::RUN_SKILL_SCRIPT, None, None);
    {
        let mut state = space.plane.state.write().unwrap();
        let mut rule = rule;
        rule.bot = bot;
        rule.skill = Some(skill);
        rule.script = Some("collect.sh".to_owned());
        state.rules.push(rule);
        state
            .script_runs
            .insert((bot, owner.id, skill, "collect.sh".to_owned()));
    }
    let context = space.context();
    let context = context.skill_env();

    let kept = super::super::skill_update(
        &context,
        &owner,
        Id::new(),
        "keep".to_owned(),
        update(skill, None),
    )
    .await
    .unwrap();
    assert_eq!(kept.result["description"], json!("Updated description."));
    let shown = super::super::skill_detail(&context, &owner, skill, None)
        .await
        .unwrap();
    assert_eq!(shown.result["scripts"][0]["content"], json!("printf old"));
    assert_eq!(
        shown.result["references"][0]["name"],
        json!("guides/runbook.md")
    );
    assert_eq!(shown.result["assets"][0]["name"], json!("logo.svg"));
    assert_eq!(shown.result["bot"], json!(bot));
    assert!(shown.result["plugin"].is_null());
    assert!(
        space.plane.state.read().unwrap().bots[&bot]
            .skills
            .contains(&skill)
    );

    let cleared = super::super::skill_update(
        &context,
        &owner,
        Id::new(),
        "clear".to_owned(),
        update(skill, Some(Vec::new())),
    )
    .await
    .unwrap();
    assert_eq!(cleared.result["scripts"], json!([]));
    let shown = super::super::skill_detail(&context, &owner, skill, None)
        .await
        .unwrap();
    assert_eq!(shown.result["scripts"], json!([]));

    let replacement = vec![neha::surface::SkillAddScript {
        name: "collect.sh".to_owned(),
        content: "printf new".to_owned(),
    }];
    let command = Id::new();
    let changed = super::super::skill_update(
        &context,
        &owner,
        command,
        "replace".to_owned(),
        update(skill, Some(replacement.clone())),
    )
    .await
    .unwrap();
    let shown = super::super::skill_detail(&context, &owner, skill, None)
        .await
        .unwrap();
    assert_eq!(shown.result["scripts"][0]["content"], json!("printf new"));
    assert_eq!(
        shown.result["scripts"][0]["sha256"],
        json!(neha::blob::digest(b"printf new"))
    );
    {
        let state = space.plane.state.read().unwrap();
        assert!(state.bots[&bot].skills.contains(&skill));
        assert!(
            state
                .script_runs
                .contains(&(bot, owner.id, skill, "collect.sh".to_owned()))
        );
        assert!(state.rules.iter().any(|rule| rule.skill == Some(skill)));
    }

    // The same command replays its recorded answer and writes no second event.
    let cursor = space.plane.store.last_seq().await.unwrap();
    let replayed = super::super::skill_update(
        &context,
        &owner,
        command,
        "replace".to_owned(),
        update(skill, Some(replacement)),
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, changed.result);
    assert!(replayed.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);

    // A fresh projection sees the same final skill and Bot enablement.
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let mut replay = State::default();
    for event in &events {
        replay.apply(event).unwrap();
    }
    let skill_view = replay.skill(skill).unwrap();
    assert_eq!(skill_view.description, "Updated description.");
    assert_eq!(skill_view.body, "Updated body.");
    assert_eq!(skill_view.scripts.len(), 1);
    assert!(replay.bots[&bot].skills.contains(&skill));
}

#[tokio::test]
async fn skill_update_keeps_recorded_safety_metadata_in_a_v3_event() {
    let (space, owner, _bot, _computer) = space_with_bot().await;
    let skill = Id::new();
    let sha256 = space
        .plane
        .blobs
        .put_slice(b"printf protected")
        .await
        .unwrap();
    space
        .record(
            Id::new(),
            "protected-skill",
            vec![
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner.id),
                    json!({
                        "skill": skill,
                        "library": "space",
                        "name": "protected",
                        "description": "Protected.",
                        "body": "Protected.",
                        "scripts": [{
                            "name": "mail-send.sh",
                            "sha256": sha256,
                            "external_read": true,
                            "always_ask": true,
                            "outgoing_draft": {
                                "source": "email",
                                "kind": "email",
                                "flags": {
                                    "to": "--to",
                                    "subject": "--subject",
                                    "body": "--body"
                                }
                            }
                        }],
                    }),
                )
                .at_version(3),
            ],
            json!({}),
        )
        .await;

    let context = space.context();
    let context = context.skill_env();
    super::super::skill_update(
        &context,
        &owner,
        Id::new(),
        "edit-protected".to_owned(),
        update(skill, None),
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert!(view.scripts[0].external_read);
        assert!(view.scripts[0].always_ask);
        assert!(view.scripts[0].outgoing_draft.is_some());
    }
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let updated = events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::SkillUpdated)
        .expect("the manual update records a SkillUpdated event");
    assert_eq!(updated.version, 3);
}

#[tokio::test]
async fn skill_update_enforces_custom_space_and_bot_authority() {
    let (space, owner, bot, _computer) = space_with_bot().await;
    let member = account(false);
    let stranger = account(false);
    let context = space.context();
    let context = context.skill_env();
    let shared = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Space,
        None,
        None,
        ("run.sh", "true"),
    )
    .await;
    assert_eq!(
        refused(
            super::super::skill_update(
                &context,
                &member,
                Id::new(),
                "member".to_owned(),
                update(shared, None),
            )
            .await
        )
        .code(),
        ErrorCode::Forbidden
    );
    super::super::skill_update(
        &context,
        &owner,
        Id::new(),
        "admin".to_owned(),
        update(shared, None),
    )
    .await
    .unwrap();

    let own = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Bot,
        Some(bot),
        None,
        ("run.sh", "true"),
    )
    .await;
    assert_eq!(
        refused(
            super::super::skill_update(
                &context,
                &stranger,
                Id::new(),
                "stranger".to_owned(),
                update(own, None),
            )
            .await
        )
        .code(),
        ErrorCode::Forbidden
    );

    let package_space = TestSpace::open().await;
    let package = recorded_skill(
        &package_space,
        owner.id,
        SkillLibrary::Space,
        None,
        Some(Id::new()),
        ("run.sh", "true"),
    )
    .await;
    assert_eq!(
        refused(
            super::super::skill_update(
                &package_space.context().skill_env(),
                &owner,
                Id::new(),
                "package".to_owned(),
                update(package, None),
            )
            .await
        )
        .code(),
        ErrorCode::Forbidden
    );
}

#[tokio::test]
async fn skill_remove_refuses_a_package_owned_skill() {
    let (space, owner, _bot, _computer) = space_with_bot().await;
    let skill = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Space,
        None,
        Some(Id::new()),
        ("run.sh", "true"),
    )
    .await;
    let context = space.context();
    let context = context.skill_env();
    let cursor = space.plane.store.last_seq().await.unwrap();

    let error = refused(
        super::super::skill_remove(&context, &owner, Id::new(), "package".to_owned(), skill).await,
    );
    assert_eq!(error.code(), ErrorCode::Forbidden);
    let message = error.to_string();
    assert!(
        message.contains("package") && message.contains("plugin_remove"),
        "the refusal names the package route: {message}"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "a refused removal appends nothing"
    );
    assert!(space.plane.state.read().unwrap().skill(skill).is_some());
}

#[tokio::test]
async fn removing_a_standalone_skill_removes_the_rules_that_name_it() {
    let (space, owner, bot, _computer) = space_with_bot().await;
    let skill = recorded_skill(
        &space,
        owner.id,
        SkillLibrary::Bot,
        Some(bot),
        None,
        ("collect.sh", "printf collected"),
    )
    .await;
    let rule = Id::new();
    let other_rule = Id::new();
    space
        .record(
            Id::new(),
            "skill-rules",
            vec![
                EventDraft::new(
                    EventKind::BotSkillEnabled,
                    Author::User(owner.id),
                    json!({"bot": bot, "skill": skill}),
                ),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner.id),
                    json!({
                        "rule": rule,
                        "bot": bot,
                        "user": owner.id,
                        "effect": "allow",
                        "tool": neha_loop::tools::RUN_SKILL_SCRIPT,
                        "skill": skill,
                        "script": "collect.sh",
                    }),
                )
                .acting(owner.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner.id),
                    json!({
                        "rule": other_rule,
                        "bot": bot,
                        "user": owner.id,
                        "effect": "allow",
                        "tool": "shell",
                    }),
                )
                .acting(owner.id),
            ],
            json!({}),
        )
        .await;
    let context = space.context();
    let context = context.skill_env();

    let removed = super::super::skill_remove(
        &context,
        &owner,
        Id::new(),
        "remove-skill-rules".to_owned(),
        skill,
    )
    .await
    .unwrap();
    assert_eq!(removed.result["skill"], json!(skill));

    let kinds: Vec<EventKind> = removed.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [EventKind::RuleRemoved, EventKind::SkillRemoved],
        "the rule naming the skill leaves in the same append as the skill"
    );
    let rule_removed = &removed.events[0];
    assert_eq!(rule_removed.data["rule"], json!(rule));
    assert_eq!(rule_removed.data["bot"], json!(bot));
    assert_eq!(rule_removed.data["user"], json!(owner.id));
    assert_eq!(removed.events[1].data["skill"], json!(skill));

    {
        let state = space.plane.state.read().unwrap();
        assert!(state.skill(skill).is_none());
        assert!(!state.bots[&bot].skills.contains(&skill));
        assert_eq!(
            state.rules.iter().map(|rule| rule.rule).collect::<Vec<_>>(),
            vec![other_rule],
            "a rule not naming the skill stays"
        );
    }
    let again = refused(
        super::super::skill_remove(
            &context,
            &owner,
            Id::new(),
            "remove-skill-rules-again".to_owned(),
            skill,
        )
        .await,
    );
    assert_eq!(again.code(), ErrorCode::NotFound);
}

async fn rule_add_for_test(
    context: &crate::commands::ApprovalsEnv<'_>,
    account: &Account,
    bot: Id,
    fingerprint: &str,
    tool: &str,
    skill: Option<&str>,
    script: Option<&str>,
) -> Result<super::super::Outcome, crate::error::ApiError> {
    super::super::rule_add(
        super::super::CommandEnvelope {
            context,
            account,
            command_id: Id::new(),
            fingerprint: fingerprint.to_owned(),
        },
        bot,
        neha::record::RuleEffect::Ask,
        crate::commands::approvals::RuleInput {
            tool: tool.to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: skill.map(str::to_owned),
            script: script.map(str::to_owned),
            server: None,
            computer: None,
        },
    )
    .await
}

#[tokio::test]
async fn skill_add_refuses_duplicates_invalid_documents_and_escaped_scripts() {
    let (space, owner, _bot, _computer) = space_with_bot().await;
    let context = space.context();
    let context = context.skill_env();
    let document = "---\nname: weekly-report\ndescription: Write the weekly report.\n---\nBody.";

    let first = super::super::skill_add(
        &context,
        &owner,
        Id::new(),
        "skill-add:first".to_owned(),
        neha::surface::SkillAdd {
            library: SkillLibrary::Space,
            bot: None,
            document: document.to_owned(),
            scripts: Vec::new(),
        },
    )
    .await
    .expect("the first skill add records");
    assert!(first.result["skill"].is_string(), "{}", first.result);

    let duplicate = refused(
        super::super::skill_add(
            &context,
            &owner,
            Id::new(),
            "skill-add:duplicate".to_owned(),
            neha::surface::SkillAdd {
                library: SkillLibrary::Space,
                bot: None,
                document: document.to_owned(),
                scripts: Vec::new(),
            },
        )
        .await,
    );
    assert_eq!(duplicate.code(), ErrorCode::InvalidArgument);

    let invalid = refused(
        super::super::skill_add(
            &context,
            &owner,
            Id::new(),
            "skill-add:invalid-name".to_owned(),
            neha::surface::SkillAdd {
                library: SkillLibrary::Space,
                bot: None,
                document: "---\nname: Bad Name\ndescription: d\n---\n".to_owned(),
                scripts: Vec::new(),
            },
        )
        .await,
    );
    assert_eq!(invalid.code(), ErrorCode::InvalidArgument);

    let escaped = refused(
        super::super::skill_add(
            &context,
            &owner,
            Id::new(),
            "skill-add:escaped-script".to_owned(),
            neha::surface::SkillAdd {
                library: SkillLibrary::Space,
                bot: None,
                document: "---\nname: escaped\ndescription: d\n---\n".to_owned(),
                scripts: vec![neha::surface::SkillAddScript {
                    name: "../escape.sh".to_owned(),
                    content: "true".to_owned(),
                }],
            },
        )
        .await,
    );
    assert_eq!(escaped.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn rule_add_validates_script_pairs_and_refuses_record_tools() {
    let (space, owner, bot, _computer) = space_with_bot().await;
    let context = space.context();
    let skill_context = context.skill_env();
    let added = super::super::skill_add(
        &skill_context,
        &owner,
        Id::new(),
        "skill-add:hello".to_owned(),
        neha::surface::SkillAdd {
            library: SkillLibrary::Space,
            bot: None,
            document: "---\nname: hello\ndescription: Say hello.\n---\nRun it.".to_owned(),
            scripts: vec![neha::surface::SkillAddScript {
                name: "hello.sh".to_owned(),
                content: "printf 'hello'".to_owned(),
            }],
        },
    )
    .await
    .expect("the skill records");
    let skill: Id = serde_json::from_value(added.result["skill"].clone()).unwrap();
    super::super::bot_skill(
        &skill_context,
        &owner,
        Id::new(),
        "bot-skill:enable-hello".to_owned(),
        bot,
        skill,
        true,
    )
    .await
    .expect("the Bot enables the skill");

    let approvals = context.approvals_env();
    let missing_pair = refused(
        rule_add_for_test(
            &approvals,
            &owner,
            bot,
            "rule-add:missing-pair",
            "run_skill_script",
            None,
            None,
        )
        .await,
    );
    assert_eq!(missing_pair.code(), ErrorCode::InvalidArgument);

    let missing_script = refused(
        rule_add_for_test(
            &approvals,
            &owner,
            bot,
            "rule-add:missing-script",
            "run_skill_script",
            Some("hello"),
            Some("other.sh"),
        )
        .await,
    );
    assert_eq!(missing_script.code(), ErrorCode::InvalidArgument);

    let missing_skill = refused(
        rule_add_for_test(
            &approvals,
            &owner,
            bot,
            "rule-add:missing-skill",
            "run_skill_script",
            Some("missing"),
            Some("hello.sh"),
        )
        .await,
    );
    assert_eq!(missing_skill.code(), ErrorCode::NotFound);

    let wrong_tool = refused(
        rule_add_for_test(
            &approvals,
            &owner,
            bot,
            "rule-add:wrong-tool",
            "shell",
            Some("hello"),
            Some("hello.sh"),
        )
        .await,
    );
    assert_eq!(wrong_tool.code(), ErrorCode::InvalidArgument);

    let added_rule = rule_add_for_test(
        &approvals,
        &owner,
        bot,
        "rule-add:valid-pair",
        "run_skill_script",
        Some("hello"),
        Some("hello.sh"),
    )
    .await
    .expect("a pair naming an installed script records");
    assert_eq!(added_rule.result["skill"], serde_json::json!(skill));
    assert_eq!(added_rule.result["skill_name"], serde_json::json!("hello"));
    assert_eq!(added_rule.result["script"], serde_json::json!("hello.sh"));

    for tool in ["plan", "remember", "forget", "list_memories"] {
        let error = refused(
            rule_add_for_test(
                &approvals,
                &owner,
                bot,
                &format!("rule-add:record-tool:{tool}"),
                tool,
                None,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{tool}");
    }
    let listed = crate::commands::approvals::rule_list_command(&approvals, &owner, Some(bot))
        .expect("the rule list reads");
    let rules = listed.result.as_array().unwrap();
    assert_eq!(
        rules.len(),
        1,
        "only the valid pair was recorded: {rules:?}"
    );
    assert_eq!(rules[0]["skill_name"], serde_json::json!("hello"));
}

#[tokio::test]
async fn script_safety_history_cap_allows_metadata_updates_and_refuses_new_overflow() {
    use neha_record::state::skills::{
        MAX_SCRIPT_SAFETY_HISTORY_ENTRIES, record_script_safety_history,
    };

    let (mut space, owner, _bot, _computer) = space_with_bot().await;
    let pkg_parent = tempfile::tempdir().unwrap();
    let pkg_dir = pkg_parent.path().join("cap-plugin");
    space.set_plugins_config(crate::config::PluginsConfig {
        sources: vec![format!("{}/", pkg_parent.path().display())],
        ..crate::config::PluginsConfig::default()
    });

    // 1. Custom Skill at 256 (and even >256 replayed) history entries still accepts
    //    metadata-only updates without evicting any existing history entry.
    let custom_skill = Id::new();
    let initial_sha = space
        .plane
        .blobs
        .put_slice(b"#!/bin/sh\necho ok\n")
        .await
        .unwrap();
    space
        .record(
            Id::new(),
            "custom-protected",
            vec![
                EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(owner.id),
                    json!({
                        "skill": custom_skill,
                        "library": "space",
                        "name": "custom-cap",
                        "description": "Initial.",
                        "body": "Initial.",
                        "scripts": [{
                            "name": "read.sh",
                            "sha256": initial_sha,
                            "external_read": true,
                        }],
                    }),
                )
                .at_version(3),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        let view = state
            .skills
            .iter_mut()
            .find(|view| view.id == custom_skill)
            .unwrap();
        for index in 0..=MAX_SCRIPT_SAFETY_HISTORY_ENTRIES {
            record_script_safety_history(
                &mut view.script_safety_history,
                &[neha::record::SkillScript {
                    name: "read.sh".to_owned(),
                    sha256: format!("{index:064x}"),
                    external_read: true,
                    always_ask: false,
                    read_only: false,
                    outgoing_draft: None,
                }],
            );
        }
        assert!(view.script_safety_history.len() > MAX_SCRIPT_SAFETY_HISTORY_ENTRIES);
    }
    let before_len = space
        .plane
        .state
        .read()
        .unwrap()
        .skill(custom_skill)
        .unwrap()
        .script_safety_history
        .len();
    super::super::skill_update(
        &space.context().skill_env(),
        &owner,
        Id::new(),
        "meta-only".to_owned(),
        update(custom_skill, None),
    )
    .await
    .expect("metadata-only update succeeds even when history is already past 256");
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .skill(custom_skill)
            .unwrap()
            .script_safety_history
            .len(),
        before_len,
        "metadata-only update never evicts existing history entries"
    );

    // 2. Plugin update at exactly 256 history entries allows a metadata-only update
    //    and refuses a 257th distinct protective script hash before append.
    let write_pkg = |version: &str, description: &str, script_body: &str| {
        let scripts_dir = pkg_dir.join("skills/cap-skill/scripts");
        std::fs::create_dir_all(&scripts_dir).unwrap();
        std::fs::write(
            pkg_dir.join("plugin.json"),
            json!({
                "$schema": "https://agent-plugins.org/schemas/1.1.0/plugin.schema.json",
                "name": "cap-plugin",
                "version": version,
                "description": description,
                "extensions": {
                    "ai.neha": {
                        "engines": {"neha": ">=2026.12.0"},
                        "scripts": {
                            "cap-skill/read.sh": {"externalRead": true}
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("skills/cap-skill/SKILL.md"),
            format!("---\nname: cap-skill\ndescription: {description}\n---\nBody.\n"),
        )
        .unwrap();
        std::fs::write(scripts_dir.join("read.sh"), script_body).unwrap();
    };

    write_pkg("1.0.0", "First.", "#!/bin/sh\necho v1\n");
    let installed = super::super::unpinned_plugin_install_for_test(
        &space.context().plugins_env(),
        &owner,
        Id::new(),
        "install-v1".to_owned(),
        pkg_dir.display().to_string(),
        None,
    )
    .await
    .unwrap();
    let pkg_skill: Id = serde_json::from_value(installed.result["skills"][0]["skill"].clone())
        .expect("installed skill id");

    // Seed script_safety_history to exactly 256 distinct entries (1 already present + 255 more).
    {
        let mut state = space.plane.state.write().unwrap();
        let view = state
            .skills
            .iter_mut()
            .find(|view| view.id == pkg_skill)
            .unwrap();
        assert_eq!(view.script_safety_history.len(), 1);
        for index in 0..(MAX_SCRIPT_SAFETY_HISTORY_ENTRIES - 1) {
            record_script_safety_history(
                &mut view.script_safety_history,
                &[neha::record::SkillScript {
                    name: "read.sh".to_owned(),
                    sha256: format!("{index:064x}"),
                    external_read: true,
                    always_ask: false,
                    read_only: false,
                    outgoing_draft: None,
                }],
            );
        }
        assert_eq!(
            view.script_safety_history.len(),
            MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        );
    }

    // Metadata-only package update (same script bytes) succeeds and preserves all 256 entries.
    write_pkg("1.0.1", "Updated metadata.", "#!/bin/sh\necho v1\n");
    super::super::unpinned_plugin_install_for_test(
        &space.context().plugins_env(),
        &owner,
        Id::new(),
        "install-v1-meta".to_owned(),
        pkg_dir.display().to_string(),
        None,
    )
    .await
    .expect("metadata-only package update succeeds at 256 entries");
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .skill(pkg_skill)
            .unwrap()
            .script_safety_history
            .len(),
        MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
    );

    // Changing the protected script bytes adds a 257th distinct hash and is refused before append.
    let cursor = space.plane.store.last_seq().await.unwrap();
    write_pkg("1.0.2", "New protected hash.", "#!/bin/sh\necho v2\n");
    let error = refused(
        super::super::unpinned_plugin_install_for_test(
            &space.context().plugins_env(),
            &owner,
            Id::new(),
            "install-v2-overflow".to_owned(),
            pkg_dir.display().to_string(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "refused update appends no event"
    );
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .skill(pkg_skill)
            .unwrap()
            .script_safety_history
            .len(),
        MAX_SCRIPT_SAFETY_HISTORY_ENTRIES,
        "existing 256 entries remain intact"
    );
}
