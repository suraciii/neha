use super::{
    APP_CARD_KIND, APP_CARD_PERMISSION_CLIPBOARD_WRITE, ActionFinished, ActionStatus, Author,
    BotAccess, BotAccessChanged, BotMoved, BotRenamed, BotUpdated, CardData, Compacted,
    ComputerKind, ComputerSharing, ComputerUpdated, EventData, EventDataError, EventDraft,
    EventKind, FileAdded, FileError, GroupCanvasSaved, Handoff, MAX_APP_CONTEXT_ENTRY_BYTES,
    MAX_CARD_CSP_BYTES, MAX_CARD_PERMISSIONS, MAX_CARD_VALUE_BYTES, MAX_DESCRIPTION_CHARS,
    MAX_GROUP_CANVAS_BYTES, MAX_HANDOFF_HOPS, MAX_INSTRUCTIONS_BYTES, MAX_PLAN_ENTRIES,
    MAX_PLAN_TITLE_BYTES, MAX_PLUGIN_SKIPPED_LINE_BYTES, MAX_PLUGIN_SKIPPED_LINES,
    MAX_PLUGIN_SOURCE_IDENTITY_BYTES, MAX_RESUME_INSTRUCTION_BYTES, MAX_TAKEOVER_TEXT_BYTES,
    MemoryAdded, MemoryAnswered, MemoryRemoved, MessageAdded, PAGE_CARD_KIND, PlanEntry, PlanState,
    PluginInstalled, PluginReported, QUESTION_CARD_KIND, QuestionDecided, QuestionDecision,
    QuestionInput, QuestionRequested, RetiredField, RunAccess, RunPlanned, RunQueued,
    RunResumeReason, RunResumed, RunStep, RunWaitReason, RunWaiting, ScreenControl,
    ScreenControlAction, ScreenGeometry, SkillAdded, SkillFile, SkillLibrary, SkillScript,
    SkillUpdated, SkippedCall, SpaceReviewModel, TASK_CARD_KIND, TakeoverAnswer, TaskState,
    VaultAnswered, VaultDeclined, VaultRemoved, VaultRequestGranted, VaultRequested, VaultSaved,
    VaultUpdated, VaultUsed,
};
use crate::event::EventClass;
use crate::file::MAX_FILE_BYTES;
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use crate::time::Timestamp;
use crate::vault::{VaultBots, VaultFieldSpec, VaultKind, VaultSchema, VaultTemplate};

#[test]
fn a_package_report_is_bounded() {
    let mut data = PluginReported {
        plugin: Id::new(),
        skipped: Vec::new(),
    };
    assert!(data.validate().is_ok());

    data.skipped = vec!["x".repeat(MAX_PLUGIN_SKIPPED_LINE_BYTES + 1)];
    assert!(data.validate().is_err());
    data.skipped = (0..=MAX_PLUGIN_SKIPPED_LINES)
        .map(|index| format!("skipped part {index}"))
        .collect();
    assert!(data.validate().is_err());
    data.skipped = vec!["a\ncontrol character".to_owned()];
    assert!(data.validate().is_err());
}

#[test]
fn a_package_source_identity_is_optional_and_bounded() {
    let mut value = serde_json::json!({
        "plugin": Id::new(),
        "name": "reports",
        "digest": "a".repeat(64),
        "source": "https://packages.example.com/catalog/archive.tar.gz",
    });
    let old: PluginInstalled = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(old.source_identity, None);
    assert!(old.validate().is_ok());

    value["source_identity"] = serde_json::json!("x".repeat(MAX_PLUGIN_SOURCE_IDENTITY_BYTES));
    let current: PluginInstalled = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        current.source_identity.as_ref().map(String::len),
        Some(MAX_PLUGIN_SOURCE_IDENTITY_BYTES)
    );
    assert!(current.validate().is_ok());

    for invalid in [
        String::new(),
        "x".repeat(MAX_PLUGIN_SOURCE_IDENTITY_BYTES + 1),
        "identity\nwith a control character".to_owned(),
    ] {
        value["source_identity"] = serde_json::json!(invalid);
        let data: PluginInstalled = serde_json::from_value(value.clone()).unwrap();
        assert!(data.validate().is_err());
    }
}

#[test]
fn skill_added_accepts_v1_and_v2_but_rejects_a_future_version() {
    let data = serde_json::json!({
        "skill": Id::new(),
        "library": "space",
        "name": "weekly-report",
        "description": "Write the weekly report.",
        "body": "Collect and summarize.",
        "scripts": [],
    });
    let author = Author::User(Id::new());
    assert_eq!(EventKind::SkillAdded.supported_version(), 2);
    assert_eq!(EventKind::PluginUpdated.supported_version(), 1);
    assert!(
        EventDraft::new(EventKind::SkillAdded, author, data.clone())
            .validate()
            .is_ok()
    );
    for field in ["references", "assets"] {
        let mut attached = data.clone();
        attached[field] = serde_json::json!([]);
        assert!(matches!(
            EventDraft::new(EventKind::SkillAdded, author, attached.clone()).validate(),
            Err(EventDataError::Data(_))
        ));
        assert!(
            EventDraft::new(EventKind::SkillAdded, author, attached)
                .at_version(2)
                .validate()
                .is_ok()
        );
    }
    assert!(matches!(
        EventDraft::new(EventKind::SkillAdded, author, data.clone())
            .at_version(0)
            .validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(matches!(
        EventDraft::new(EventKind::SkillAdded, author, data)
            .at_version(3)
            .validate(),
        Err(EventDataError::Version(3))
    ));
}

#[test]
fn a_configured_run_context_requires_event_version_two() {
    assert_eq!(EventKind::RunContext.supported_version(), 2);
    let configured = serde_json::json!({
        "run": Id::new(),
        "working_dir": "/home/ada/project",
        "configured": true,
    });
    assert!(matches!(
        EventKind::RunContext.check_version(1, &configured),
        Err(EventDataError::Data(_))
    ));
    assert!(EventKind::RunContext.check_version(2, &configured).is_ok());
    assert!(matches!(
        EventKind::RunContext.check_version(3, &configured),
        Err(EventDataError::Version(3))
    ));

    let explicit = serde_json::json!({
        "run": Id::new(),
        "working_dir": "/home/ada/named",
        "writable": true,
    });
    assert!(EventKind::RunContext.check_version(1, &explicit).is_ok());
    assert!(EventKind::RunContext.check_version(2, &explicit).is_ok());

    let contradictory = serde_json::json!({
        "run": Id::new(),
        "working_dir": "/home/ada/both",
        "writable": true,
        "configured": true,
    });
    assert!(matches!(
        EventKind::RunContext.decode(&contradictory),
        Err(EventDataError::Data(_))
    ));
}

#[test]
fn a_user_skill_cannot_take_the_built_in_guide_namespace() {
    // The built-in guide is `neha:doc`; its references (`computers`,
    // `collaboration`, and `primary-bot`) are plain names, not skills of their
    // own. A user Skill name allows only lowercase letters, digits, and
    // hyphens, so no Skill can carry the `neha:` colon and shadow the guide.
    let data = serde_json::json!({
        "skill": Id::new(),
        "library": "space",
        "name": "neha:doc",
        "description": "Shadow a built-in guide.",
        "body": "This must never load.",
        "scripts": [],
    });
    assert!(
        matches!(
            EventDraft::new(EventKind::SkillAdded, Author::User(Id::new()), data).validate(),
            Err(EventDataError::Data(_))
        ),
        "neha:doc stays reserved"
    );
    assert!(!crate::record::SkillAdded::valid_name("neha:doc"));
    // A reference name contains no colon, so it can never be a guide's name;
    // it is still a legal user Skill name and does not shadow a reference.
    for name in ["computers", "collaboration", "primary-bot"] {
        assert!(crate::record::SkillAdded::valid_name(name), "{name}");
    }
}

#[test]
fn a_notification_mute_is_written_only_by_the_user_it_names() {
    let user = Id::new();
    let draft = EventDraft::new(
        EventKind::NotificationMuted,
        Author::User(user),
        serde_json::json!({
            "user": user,
            "scope": {"kind": "space"},
            "muted": true,
        }),
    );
    draft.validate().unwrap();
    let mut other = draft.clone();
    other.author = Author::User(Id::new());
    assert!(other.validate().is_err());
    let mut bot = draft.clone();
    bot.author = Author::Bot(Id::new());
    bot.acting = Some(user);
    assert!(bot.validate().is_err());
    for scope in [
        serde_json::json!({"kind": "space", "group": Id::new()}),
        serde_json::json!({"kind": "group", "group": Id::new(), "extra": 1}),
        serde_json::json!({"kind": "bot", "bot": Id::new(), "extra": 1}),
    ] {
        let mut unknown = draft.clone();
        unknown.data["scope"] = scope;
        assert!(unknown.validate().is_err());
    }
}

#[test]
fn a_board_mute_accepts_only_its_tagged_scope() {
    use super::NotificationScope;
    use serde_json::json;

    let board = Id::new();
    let scope = NotificationScope::Board { board };
    let wire = json!({"kind": "board", "board": board});
    assert_eq!(serde_json::to_value(scope).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<NotificationScope>(wire).unwrap(),
        scope
    );
    for malformed in [
        json!({"kind": "board"}),
        json!({"scope": "board", "board": board}),
        json!({"kind": "board", "group": board}),
        json!({"kind": "board", "board": board, "extra": 1}),
    ] {
        assert!(serde_json::from_value::<NotificationScope>(malformed).is_err());
    }
}

#[test]
fn board_canvas_saves_bound_the_revision_and_utf8_content() {
    use super::MAX_BOARD_CANVAS_BYTES;
    use serde_json::json;

    let kind = EventKind::BoardCanvasSaved;
    assert_eq!(kind.class(), EventClass::Authority);
    let board = Id::new();
    let save = |revision: u64, content: &str| {
        kind.decode(&json!({"board": board, "revision": revision, "content": content}))
    };
    let content = "é".repeat(MAX_BOARD_CANVAS_BYTES / 2);
    assert!(save(1, &content).is_ok());
    assert!(save(1, &format!("{content}x")).is_err());
    assert!(save(1, "text\0").is_err());
    assert!(save(0, "").is_err());
    // Legacy events carrying a bounded `doc` name still decode for Record replay.
    assert!(
        kind.decode(&json!({"board": board, "doc": "Overview", "revision": 1, "content": "hi"}))
            .is_ok()
    );
    assert!(
        kind.decode(&json!({"board": board, "doc": "  ", "revision": 1, "content": "hi"}))
            .is_err()
    );
    assert_eq!(EventKind::FileDeleted.class(), EventClass::Authority);
    assert!(
        EventKind::FileDeleted
            .decode(&json!({"file": Id::new(), "chat": board}))
            .is_ok()
    );
}

#[test]
fn task_promotion_references_round_trip_and_old_tasks_keep_their_shape() {
    use super::TaskCreated;
    use serde_json::json;

    let mut data = json!({
        "task": Id::new(), "group": Id::new(), "root_message": Id::new(),
        "owner": Id::new(), "tags": [], "needs": [], "state": "ready",
    });
    let old: TaskCreated = serde_json::from_value(data.clone()).unwrap();
    assert_eq!((old.source_group, old.source_message), (None, None));
    assert_eq!(serde_json::to_value(old).unwrap(), data);

    let (group, message) = (Id::new(), Id::new());
    data["source_group"] = json!(group);
    data["source_message"] = json!(message);
    let promoted: TaskCreated = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(promoted.source_group, Some(group));
    assert_eq!(promoted.source_message, Some(message));
    assert_eq!(serde_json::to_value(promoted).unwrap(), data);
}

#[test]
fn wire_names_round_trip() {
    // The wire name is the only spelling a record carries, so every kind this
    // version knows must parse back and serialize to that same name.
    for kind in EventKind::ALL {
        assert_eq!(kind.as_str().parse::<EventKind>().unwrap(), *kind);
        assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
    }

    let mut names: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
    let total = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), total, "two kinds share one wire name");
    assert!("neha.future.thing".parse::<EventKind>().is_err());
}

#[test]
fn wire_names_keep_their_bytes() {
    // Pinned samples: the parser and the serializer both come from the one
    // table, so a rename that keeps them in step would still change the
    // record's on-disk vocabulary. These strings are that vocabulary.
    for (kind, name) in [
        (EventKind::UserJoined, "neha.user.joined"),
        (EventKind::UserRemoved, "neha.user.removed"),
        (EventKind::MessageAdded, "neha.message.added"),
        (EventKind::RunFinished, "neha.run.finished"),
        (EventKind::ApprovalRequested, "neha.approval.requested"),
        (EventKind::StandingWorkStopped, "neha.standing_work.stopped"),
        (EventKind::NotificationMuted, "neha.notification.muted"),
        (EventKind::UserPrimaryBotSet, "neha.user.primary_bot_set"),
        (EventKind::SpaceReviewModel, "neha.space.review_model"),
        (EventKind::GroupCanvasSaved, "neha.group.canvas_saved"),
        (EventKind::GroupUpdated, "neha.group.updated"),
    ] {
        assert_eq!(kind.as_str(), name);
        assert_eq!(name.parse::<EventKind>().unwrap(), kind);
    }
}

#[test]
fn a_space_review_model_names_a_model_or_clears_it_and_only_a_user_authors_it() {
    let kind = EventKind::SpaceReviewModel;
    assert_eq!(kind.class(), EventClass::Authority);
    let model = Id::new();

    let set = kind
        .decode(&serde_json::json!({"model": model}))
        .expect("a set payload decodes");
    assert_eq!(
        set,
        EventData::SpaceReviewModel(SpaceReviewModel { model: Some(model) })
    );
    let clear = kind
        .decode(&serde_json::json!({"model": null}))
        .expect("a clear payload decodes");
    assert_eq!(
        clear,
        EventData::SpaceReviewModel(SpaceReviewModel { model: None })
    );
    assert_eq!(
        kind.decode(&serde_json::json!({})).unwrap(),
        clear,
        "an absent field clears the choice"
    );
    assert!(
        kind.decode(&serde_json::json!({"model": model, "extra": true}))
            .is_err()
    );

    let user = Id::new();
    assert!(kind.validate_author(Author::User(user), None).is_ok());
    assert!(
        kind.validate_author(Author::Bot(Id::new()), Some(user))
            .is_err()
    );
    assert!(
        kind.validate_author(Author::User(user), Some(Id::new()))
            .is_err()
    );
    assert!(
        EventDraft::new(
            kind,
            Author::User(user),
            serde_json::json!({"model": model})
        )
        .validate()
        .is_ok()
    );
    assert!(
        EventDraft::new(
            kind,
            Author::Bot(Id::new()),
            serde_json::json!({"model": model})
        )
        .acting(user)
        .validate()
        .is_err()
    );
}

#[test]
fn message_and_run_events_are_presentation() {
    assert_eq!(EventKind::MessageAdded.class(), EventClass::Presentation);
    assert_eq!(EventKind::FileAdded.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunQueued.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunStarted.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunFinished.class(), EventClass::Presentation);
    assert_eq!(EventKind::BotRenamed.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunWaiting.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunResumed.class(), EventClass::Presentation);
    assert_eq!(EventKind::RunAccess.class(), EventClass::Authority);
    assert_eq!(EventKind::RunStep.class(), EventClass::Authority);
    assert_eq!(EventKind::ActionStarted.class(), EventClass::Authority);
    assert_eq!(EventKind::ActionFinished.class(), EventClass::Authority);
    assert_eq!(EventKind::BotCreated.class(), EventClass::Authority);
    assert_eq!(EventKind::BotMoved.class(), EventClass::Authority);
    assert_eq!(EventKind::BotAccessChanged.class(), EventClass::Authority);
    assert_eq!(EventKind::RunReply.class(), EventClass::Authority);
    assert_eq!(EventKind::UserJoined.class(), EventClass::Authority);
    assert_eq!(EventKind::UserRemoved.class(), EventClass::Authority);
    assert_eq!(EventKind::PageTransferred.class(), EventClass::Authority);
    assert_eq!(EventKind::PageArchived.class(), EventClass::Authority);
    assert_eq!(EventKind::UserUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::UserTransferred.class(), EventClass::Authority);
    assert_eq!(EventKind::SpaceUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::SpaceQuotasUpdated.class(), EventClass::Authority);
    assert_eq!(
        EventKind::UserPrimaryBotSet.class(),
        EventClass::Presentation
    );
    assert_eq!(
        EventKind::InvitationChanged.class(),
        EventClass::Presentation
    );
    assert_eq!(EventKind::ApprovalRequested.class(), EventClass::Authority);
    assert_eq!(EventKind::ApprovalDecided.class(), EventClass::Authority);
    assert_eq!(EventKind::RuleAdded.class(), EventClass::Authority);
    assert_eq!(EventKind::RuleRemoved.class(), EventClass::Authority);
    assert_eq!(EventKind::SkillAdded.class(), EventClass::Authority);
    assert_eq!(EventKind::SkillUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::SkillRemoved.class(), EventClass::Authority);
    assert_eq!(EventKind::PluginUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::BotSkillEnabled.class(), EventClass::Authority);
    assert_eq!(EventKind::BotSkillDisabled.class(), EventClass::Authority);
    assert_eq!(EventKind::MemoryAdded.class(), EventClass::Presentation);
    assert_eq!(EventKind::MemoryRemoved.class(), EventClass::Presentation);
    assert_eq!(EventKind::MemoryAnswered.class(), EventClass::Presentation);
    assert_eq!(EventKind::ChatCompacted.class(), EventClass::Presentation);
    // The install's report only states what the page shows, so a reader
    // that does not know it skips it and keeps the installation it read.
    assert_eq!(EventKind::PluginReported.class(), EventClass::Presentation);
    for kind in [
        EventKind::VaultRequested,
        EventKind::VaultSaved,
        EventKind::VaultAnswered,
        EventKind::VaultDeclined,
        EventKind::VaultRemoved,
        EventKind::VaultUsed,
        EventKind::VaultUpdated,
    ] {
        assert_eq!(kind.class(), EventClass::Presentation);
    }
}
#[test]
fn a_skill_round_trips_and_rejects_what_it_cannot_hold() {
    let data = SkillAdded {
        skill: Id::new(),
        library: SkillLibrary::Space,
        bot: None,
        name: "weekly-report".to_owned(),
        description: "Write the weekly status report.".to_owned(),
        body: "1. Collect the docs.\n2. Summarize.".to_owned(),
        scripts: vec![SkillScript {
            name: "collect.sh".to_owned(),
            sha256: "a".repeat(64),
        }],
        references: vec![SkillFile {
            name: "runbook.md".to_owned(),
            sha256: "b".repeat(64),
        }],
        assets: vec![SkillFile {
            name: "logo.svg".to_owned(),
            sha256: "c".repeat(64),
        }],
        plugin: None,
    };
    let value = serde_json::to_value(&data).unwrap();
    assert_eq!(
        EventKind::SkillAdded.decode(&value).unwrap(),
        EventData::SkillAdded(data.clone())
    );
    let mut space_with_bot = value.clone();
    space_with_bot["bot"] = serde_json::json!(Id::new());
    assert!(EventKind::SkillAdded.decode(&space_with_bot).is_err());
    let mut bad_name = value.clone();
    bad_name["name"] = serde_json::json!("Weekly Report");
    assert!(EventKind::SkillAdded.decode(&bad_name).is_err());
    let mut bad_script = value.clone();
    bad_script["scripts"] = serde_json::json!([{"name": "../x.sh", "sha256": "a".repeat(64)}]);
    assert!(EventKind::SkillAdded.decode(&bad_script).is_err());
    let EventData::SkillAdded(old) = EventKind::SkillAdded
        .decode(&serde_json::json!({
            "skill": data.skill,
            "library": "space",
            "name": data.name,
            "description": data.description,
            "body": data.body,
            "scripts": [],
        }))
        .unwrap()
    else {
        panic!("the old skill still decodes");
    };
    assert!(old.references.is_empty());
    assert!(old.assets.is_empty());
    let mut old_rule = serde_json::json!({
        "rule": Id::new(), "bot": Id::new(), "user": Id::new(),
        "effect": "allow", "tool": "shell", "command_prefix": "ls"
    });
    let EventData::RuleAdded(rule) = EventKind::RuleAdded.decode(&old_rule).unwrap() else {
        unreachable!("the data is a rule");
    };
    assert_eq!((rule.skill, rule.script), (None, None));
    old_rule["skill"] = serde_json::json!(Id::new());
    old_rule["script"] = serde_json::json!("collect.sh");
    let EventData::RuleAdded(rule) = EventKind::RuleAdded.decode(&old_rule).unwrap() else {
        unreachable!("the data is a rule");
    };
    assert!(rule.skill.is_some());
    assert_eq!(rule.script.as_deref(), Some("collect.sh"));
}

#[test]
fn empty_skill_companions_keep_the_old_payload_shape() {
    let skill = Id::new();
    let added = SkillAdded {
        skill,
        library: SkillLibrary::Space,
        bot: None,
        name: "weekly-report".to_owned(),
        description: "Write the weekly report.".to_owned(),
        body: "Collect and summarize.".to_owned(),
        scripts: Vec::new(),
        references: Vec::new(),
        assets: Vec::new(),
        plugin: None,
    };
    let value = serde_json::to_value(&added).unwrap();
    assert!(value.get("references").is_none());
    assert!(value.get("assets").is_none());
    assert_eq!(
        EventKind::SkillAdded.decode(&value).unwrap(),
        EventData::SkillAdded(added)
    );

    let updated = SkillUpdated {
        skill,
        library: SkillLibrary::Space,
        bot: None,
        name: "weekly-report".to_owned(),
        description: "Write the weekly report.".to_owned(),
        body: "Collect and summarize.".to_owned(),
        scripts: Vec::new(),
        references: Vec::new(),
        assets: Vec::new(),
        plugin: None,
    };
    let value = serde_json::to_value(&updated).unwrap();
    assert!(value.get("references").is_none());
    assert!(value.get("assets").is_none());
    assert_eq!(
        EventKind::SkillUpdated.decode(&value).unwrap(),
        EventData::SkillUpdated(updated)
    );
}

#[test]
fn a_skill_update_round_trips_its_complete_contents() {
    let added = SkillAdded {
        skill: Id::new(),
        library: SkillLibrary::Space,
        bot: None,
        name: "weekly-report".to_owned(),
        description: "Write the weekly status report.".to_owned(),
        body: "1. Collect the docs.\n2. Summarize.".to_owned(),
        scripts: vec![SkillScript {
            name: "collect.sh".to_owned(),
            sha256: "a".repeat(64),
        }],
        references: vec![SkillFile {
            name: "guides/runbook.md".to_owned(),
            sha256: "b".repeat(64),
        }],
        assets: vec![SkillFile {
            name: "logo.svg".to_owned(),
            sha256: "c".repeat(64),
        }],
        plugin: Some(Id::new()),
    };
    let updated = SkillUpdated {
        skill: added.skill,
        library: added.library,
        bot: added.bot,
        name: added.name.clone(),
        description: added.description.clone(),
        body: added.body.clone(),
        scripts: added.scripts.clone(),
        references: added.references.clone(),
        assets: added.assets.clone(),
        plugin: added.plugin,
    };
    let value = serde_json::to_value(&updated).unwrap();
    assert_eq!(
        EventKind::SkillUpdated.decode(&value).unwrap(),
        EventData::SkillUpdated(updated)
    );
    assert!(
        EventKind::SkillUpdated
            .validate_author(Author::User(Id::new()), None)
            .is_ok()
    );
    assert!(
        EventKind::SkillUpdated
            .validate_author(Author::Bot(Id::new()), Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_package_update_round_trips_the_installed_shape() {
    let value = serde_json::json!({
        "plugin": Id::new(),
        "name": "reports",
        "version": "2.0.0",
        "digest": "a".repeat(64),
        "commit": "abc1234",
        "source": "https://example.com/acme/reports@abc1234",
        "source_identity": "repository:https://example.com/acme/reports",
        "servers": [Id::new()],
        "skills": [Id::new()],
    });
    let EventData::PluginUpdated(updated) = EventKind::PluginUpdated.decode(&value).unwrap() else {
        panic!("the data is a package update");
    };
    assert_eq!(updated.version.as_deref(), Some("2.0.0"));
    assert_eq!(
        updated.source_identity.as_deref(),
        Some("repository:https://example.com/acme/reports")
    );
    assert_eq!(updated.servers.len(), 1);
    assert_eq!(updated.skills.len(), 1);
    assert!(
        EventKind::PluginUpdated
            .validate_author(Author::User(Id::new()), None)
            .is_ok()
    );
}

#[test]
fn a_shared_change_carries_its_scope_and_an_old_one_still_decodes() {
    let skill = Id::new();
    let old_removal = serde_json::json!({"skill": skill});
    let EventData::SkillRemoved(removal) = EventKind::SkillRemoved.decode(&old_removal).unwrap()
    else {
        panic!("the data is a skill removal");
    };
    assert_eq!(removal.library, None);
    for (library, expected) in [("space", SkillLibrary::Space), ("bot", SkillLibrary::Bot)] {
        let mut value = old_removal.clone();
        value["library"] = serde_json::json!(library);
        let EventData::SkillRemoved(removal) = EventKind::SkillRemoved.decode(&value).unwrap()
        else {
            panic!("the data is a skill removal");
        };
        assert_eq!(removal.library, Some(expected));
    }
}

#[test]
fn a_run_queued_round_trips() {
    let data = RunQueued {
        run: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        command: Id::new(),
        message: Id::new(),
        settles_command: true,
        allow_silent: false,
        origin: crate::record::RunOrigin::User,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
    };
    let value = serde_json::json!({
        "run": data.run,
        "chat": data.chat,
        "bot": data.bot,
        "command": data.command,
        "message": data.message,
    });

    assert_eq!(
        EventKind::RunQueued.decode(&value).unwrap(),
        EventData::RunQueued(data)
    );

    let mut unknown = value.clone();
    unknown["position"] = serde_json::json!(1);
    assert!(EventKind::RunQueued.decode(&unknown).is_err());
}

#[test]
fn a_handoff_stops_at_the_hard_ceiling() {
    let run = Id::new();
    let target = Id::new();
    let path = (0..=MAX_HANDOFF_HOPS)
        .map(|_| Id::new())
        .collect::<Vec<_>>();
    let message = MessageAdded {
        message: Id::new(),
        chat: Id::new(),
        text: "continue".to_owned(),
        file: None,
        run: Some(run),
        runs: vec![target],
        mentions: vec![target],
        all_bots: false,
        reply_to: None,
        card: None,
        app_context: Vec::new(),
        automation: None,
        handoff: Some(Handoff {
            root: Id::new(),
            hop: MAX_HANDOFF_HOPS,
            path,
            command: Id::new(),
        }),
    };
    assert!(message.validate().is_ok());
    let mut beyond = message;
    let handoff = beyond.handoff.as_mut().unwrap();
    handoff.hop = MAX_HANDOFF_HOPS + 1;
    handoff.path.push(Id::new());
    assert!(beyond.validate().is_err());
}

#[test]
fn a_handoff_may_return_to_a_bot_on_its_path() {
    let source = Id::new();
    let peer = Id::new();
    let message = MessageAdded {
        message: Id::new(),
        chat: Id::new(),
        text: "return".to_owned(),
        file: None,
        run: Some(Id::new()),
        runs: vec![Id::new()],
        mentions: vec![source],
        all_bots: false,
        reply_to: None,
        card: None,
        app_context: Vec::new(),
        automation: None,
        handoff: Some(Handoff {
            root: Id::new(),
            hop: 2,
            path: vec![source, peer, source],
            command: Id::new(),
        }),
    };
    assert!(message.validate().is_ok());
}

#[test]
fn an_old_message_and_run_decode_without_group_fields() {
    let message = EventKind::MessageAdded
        .decode(&serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "hello",
            "run": null,
        }))
        .unwrap();
    let EventData::MessageAdded(message) = message else {
        panic!("the old Message still decodes");
    };
    assert!(message.runs.is_empty());
    assert!(message.mentions.is_empty());
    assert!(!message.all_bots);
    assert_eq!(message.reply_to, None);

    let queued = EventKind::RunQueued
        .decode(&serde_json::json!({
            "run": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
        }))
        .unwrap();
    let EventData::RunQueued(queued) = queued else {
        panic!("the old queued Run still decodes");
    };
    assert!(queued.settles_command);
}

#[test]
fn an_old_message_with_nul_remains_decodable() {
    let value = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "before\0after",
    });
    let EventData::MessageAdded(message) = EventKind::MessageAdded.decode(&value).unwrap() else {
        panic!("the old Message still decodes");
    };
    assert_eq!(message.text, "before\0after");
}

#[test]
fn a_queued_run_takes_the_authors_a_started_run_takes() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    for kind in [
        EventKind::RunQueued,
        EventKind::RunStarted,
        EventKind::RunAccess,
    ] {
        assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
        assert!(kind.validate_author(user, None).is_err());
        assert!(kind.validate_author(user, Some(Id::new())).is_err());
        assert!(kind.validate_author(bot, None).is_err());
    }
}

#[test]
fn a_run_access_round_trips() {
    let run = Id::new();
    let value = serde_json::json!({
        "run": run,
        "full_access": false,
        "grants": ["/data/shared", "/var/tmp/notes"],
        "read_grants": ["/data/library"],
        "cwd_writable": true,
    });

    let EventData::RunAccess(access) = EventKind::RunAccess.decode(&value).unwrap() else {
        panic!("a run's access decodes to its data");
    };
    assert_eq!(
        access,
        RunAccess {
            run,
            full_access: false,
            grants: vec!["/data/shared".to_owned(), "/var/tmp/notes".to_owned()],
            read_grants: vec!["/data/library".to_owned()],
            cwd_writable: true,
            computers: Vec::new(),
        }
    );

    // An event written before read-only grants existed carries none, so an
    // older Run never claims a read reach it did not have.
    let mut older = value.clone();
    older.as_object_mut().unwrap().remove("read_grants");
    let EventData::RunAccess(older) = EventKind::RunAccess.decode(&older).unwrap() else {
        panic!("a run's access decodes to its data");
    };
    assert!(older.read_grants.is_empty());

    let mut unknown = value.clone();
    unknown["write_roots"] = serde_json::json!(["/data/shared"]);
    assert!(
        EventKind::RunAccess.decode(&unknown).is_err(),
        "an access event carries exactly the pinned permission"
    );

    // Retired `cli_bridges` inside `computers` still decodes for historical
    // replay, while any other unknown field on `RunComputerAccess` is refused.
    let computer = Id::new();
    let mut historical = value.clone();
    historical["computers"] = serde_json::json!([{
        "computer": computer,
        "full_access": false,
        "grants": ["/data/shared"],
        "cli_bridges": ["codex"],
    }]);
    let EventData::RunAccess(decoded) = EventKind::RunAccess.decode(&historical).unwrap() else {
        panic!("historical run access decodes");
    };
    assert_eq!(decoded.computers.len(), 1);
    assert_eq!(decoded.computers[0].computer, computer);

    let mut bad_computer = value;
    bad_computer["computers"] = serde_json::json!([{
        "computer": computer,
        "full_access": false,
        "bogus_field": true,
    }]);
    assert!(
        EventKind::RunAccess.decode(&bad_computer).is_err(),
        "RunComputerAccess still rejects arbitrary unknown fields"
    );
}

#[test]
fn a_finished_action_round_trips_its_picture() {
    let image = "ab".repeat(32);
    let run = Id::new();
    let step = 2;
    let action = Id::new();
    let value = serde_json::json!({
        "run": run,
        "step": step,
        "action": action,
        "tool": "screenshot",
        "status": "succeeded",
        "output": "screenshot 1280x800 (4096 bytes)",
        "truncated": false,
        "omitted_bytes": 0,
        "error": null,
        "image": image.clone(),
    });

    assert_eq!(
        EventKind::ActionFinished.decode(&value).unwrap(),
        EventData::ActionFinished(ActionFinished {
            run,
            step,
            action,
            tool: "screenshot".to_owned(),
            server: None,
            status: ActionStatus::Succeeded,
            output: "screenshot 1280x800 (4096 bytes)".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: Some(image.clone()),
            observation_required: false,
        })
    );

    // A record written before an action could make a picture has no field.
    let mut older = value;
    older["image"] = serde_json::Value::Null;
    assert_eq!(
        EventKind::ActionFinished.decode(&older).unwrap(),
        EventData::ActionFinished(ActionFinished {
            run,
            step,
            action,
            tool: "screenshot".to_owned(),
            server: None,
            status: ActionStatus::Succeeded,
            output: "screenshot 1280x800 (4096 bytes)".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            observation_required: false,
        })
    );
    let mut absent = older;
    absent.as_object_mut().unwrap().remove("image");
    let EventData::ActionFinished(data) = EventKind::ActionFinished.decode(&absent).unwrap() else {
        panic!("a finished action decodes to its data");
    };
    assert_eq!(data.image, None);
    assert!(!data.observation_required, "an old record owes nothing");

    // A refusal records the requirement it leaves; the field is the only
    // source a restart reads.
    let mut refused = absent;
    refused["observation_required"] = serde_json::json!(true);
    let EventData::ActionFinished(data) = EventKind::ActionFinished.decode(&refused).unwrap()
    else {
        panic!("a refused action decodes to its data");
    };
    assert!(data.observation_required);
}

#[test]
fn a_bot_moved_round_trips() {
    let data = BotMoved {
        bot: Id::new(),
        from: Id::new(),
        to: Id::new(),
    };
    let value = serde_json::json!({
        "bot": data.bot,
        "from": data.from,
        "to": data.to,
    });

    assert_eq!(
        EventKind::BotMoved.decode(&value).unwrap(),
        EventData::BotMoved(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<BotMoved>(value.clone()).unwrap(),
        data
    );

    let mut unknown = value;
    unknown["computer"] = serde_json::json!(Id::new());
    assert!(
        EventKind::BotMoved.decode(&unknown).is_err(),
        "a move names exactly its Bot and two Computers"
    );
}

#[test]
fn a_bot_moved_takes_a_user_author() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    assert!(EventKind::BotMoved.validate_author(user, None).is_ok());
    assert!(EventKind::BotMoved.validate_author(bot, None).is_err());
    assert!(
        EventKind::BotMoved
            .validate_author(user, Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_bot_renamed_round_trips() {
    let data = BotRenamed {
        bot: Id::new(),
        name: "Scout".to_owned(),
    };
    let value = serde_json::json!({"bot": data.bot, "name": "Scout"});

    assert_eq!(
        EventKind::BotRenamed.decode(&value).unwrap(),
        EventData::BotRenamed(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<BotRenamed>(value.clone()).unwrap(),
        data
    );

    let mut unknown = value;
    unknown["computer"] = serde_json::json!(Id::new());
    assert!(
        EventKind::BotRenamed.decode(&unknown).is_err(),
        "a rename names exactly its Bot and new name"
    );
}

#[test]
fn a_bot_renamed_takes_a_user_author() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    assert!(EventKind::BotRenamed.validate_author(user, None).is_ok());
    assert!(EventKind::BotRenamed.validate_author(bot, None).is_err());
    assert!(
        EventKind::BotRenamed
            .validate_author(user, Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_bot_access_change_round_trips() {
    let bot = Id::new();
    let user = Id::new();
    let data = BotAccessChanged {
        bot,
        access: BotAccess::Named { users: vec![user] },
    };
    let value = serde_json::json!({
        "bot": bot,
        "access": {"kind": "named", "users": [user]},
    });
    assert_eq!(
        EventKind::BotAccessChanged.decode(&value).unwrap(),
        EventData::BotAccessChanged(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<BotAccessChanged>(value.clone()).unwrap(),
        data
    );

    let mut unknown = value;
    unknown["computer"] = serde_json::json!(Id::new());
    assert!(
        EventKind::BotAccessChanged.decode(&unknown).is_err(),
        "an access change names exactly its Bot and access"
    );
}

#[test]
fn a_bot_access_change_needs_users_when_named() {
    let bot = Id::new();
    let user = Id::new();
    let empty = serde_json::json!({"bot": bot, "access": {"kind": "named", "users": []}});
    assert!(EventKind::BotAccessChanged.decode(&empty).is_err());

    let repeated = serde_json::json!({
        "bot": bot,
        "access": {"kind": "named", "users": [user, user]},
    });
    assert!(EventKind::BotAccessChanged.decode(&repeated).is_err());
    assert!(
        EventKind::BotAccessChanged
            .decode(&serde_json::json!({
                "bot": bot,
                "access": {"kind": "owner_only"},
            }))
            .is_ok()
    );
}

#[test]
fn bot_access_lets_the_owner_and_the_names_it_lists() {
    let owner = Id::new();
    let named = Id::new();
    let other = Id::new();
    assert!(BotAccess::OwnerOnly.allows(owner, owner));
    assert!(!BotAccess::OwnerOnly.allows(owner, other));
    assert!(BotAccess::Everyone.allows(owner, other));
    let access = BotAccess::Named { users: vec![named] };
    assert!(access.allows(owner, named));
    assert!(!access.allows(owner, other));
    assert_eq!(access.named(), &[named]);
    assert!(BotAccess::Everyone.named().is_empty());
}

#[test]
fn a_bot_access_change_takes_a_user_author() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    assert!(
        EventKind::BotAccessChanged
            .validate_author(user, None)
            .is_ok()
    );
    assert!(
        EventKind::BotAccessChanged
            .validate_author(bot, None)
            .is_err()
    );
    assert!(
        EventKind::BotAccessChanged
            .validate_author(user, Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_bot_update_reset_is_additive() {
    let bot = Id::new();
    // An update written before the reset fields names neither: it must
    // replay as not resetting anything.
    let old = serde_json::json!({"bot": bot, "model": null});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&old).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert!(!update.reset_model);
    assert!(!update.reset_thinking);
    assert_eq!(update.manage_bots, None);

    let reset = serde_json::json!({"bot": bot, "reset_model": true, "reset_thinking": true});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&reset).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert!(update.reset_model);
    assert!(update.reset_thinking);
    assert_eq!(serde_json::from_value::<BotUpdated>(reset).unwrap(), update);
}

#[test]
fn a_bot_update_picture_is_additive() {
    let bot = Id::new();
    let old = serde_json::json!({"bot": bot, "grants": []});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&old).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.picture, None);

    let picture = serde_json::json!({"engine": "dice", "colour": "cyan", "value": 7});
    let changed = serde_json::json!({"bot": bot, "picture": picture});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&changed).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(
        update.picture,
        Some(crate::surface::BotPicture::Dice {
            colour: crate::surface::BotPictureColour::Cyan,
            value: 7,
        })
    );
    assert_eq!(serde_json::to_value(&update).unwrap(), changed);
}

#[test]
fn an_old_bot_create_has_space_management_off() {
    let value = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "My Bot",
        "computer": Id::new(),
        "chat": Id::new(),
    });
    let EventData::BotCreated(created) = EventKind::BotCreated.decode(&value).unwrap() else {
        panic!("bot_created decodes to its data");
    };
    assert!(!created.manage_bots);
}

#[test]
fn bot_instructions_are_additive() {
    let bot = Id::new();
    // A record written before instructions replays with none.
    let old = serde_json::json!({"bot": bot, "grants": []});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&old).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.instructions, None);
    assert!(!update.clear_instructions);

    let set = serde_json::json!({"bot": bot, "instructions": "Keep answers short."});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&set).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.instructions.as_deref(), Some("Keep answers short."));
    assert!(!update.clear_instructions);

    let clear = serde_json::json!({"bot": bot, "clear_instructions": true});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&clear).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.instructions, None);
    assert!(update.clear_instructions);

    let created = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "Scout",
        "computer": Id::new(),
        "chat": Id::new(),
    });
    let EventData::BotCreated(created) = EventKind::BotCreated.decode(&created).unwrap() else {
        panic!("bot_created decodes to its data");
    };
    assert_eq!(created.instructions, None);

    let both = serde_json::json!({
        "bot": bot,
        "instructions": "Keep answers short.",
        "clear_instructions": true,
    });
    assert!(EventKind::BotUpdated.decode(&both).is_err());
    let empty = serde_json::json!({"bot": bot, "instructions": "   "});
    assert!(EventKind::BotUpdated.decode(&empty).is_err());
    let over = serde_json::json!({
        "bot": bot,
        "instructions": "x".repeat(MAX_INSTRUCTIONS_BYTES + 1),
    });
    assert!(EventKind::BotUpdated.decode(&over).is_err());
    let created_empty = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "Scout",
        "computer": Id::new(),
        "chat": Id::new(),
        "instructions": " ",
    });
    assert!(EventKind::BotCreated.decode(&created_empty).is_err());
}

#[test]
fn a_discovery_description_is_additive_and_one_line() {
    let bot = Id::new();
    // A record written before the field replays with none.
    let old = serde_json::json!({"bot": bot, "grants": []});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&old).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.description, None);
    assert!(!update.clear_description);

    let set = serde_json::json!({"bot": bot, "description": "Owns the parser."});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&set).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.description.as_deref(), Some("Owns the parser."));
    assert_eq!(serde_json::to_value(&update).unwrap(), set);

    let clear = serde_json::json!({"bot": bot, "clear_description": true});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&clear).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(update.description, None);
    assert!(update.clear_description);

    for refused in [
        serde_json::json!({
            "bot": bot,
            "description": "Owns the parser.",
            "clear_description": true,
        }),
        serde_json::json!({"bot": bot, "description": "  "}),
        serde_json::json!({"bot": bot, "description": "two\nlines"}),
        serde_json::json!({"bot": bot, "description": "two\u{2028}lines"}),
        serde_json::json!({"bot": bot, "description": "x".repeat(MAX_DESCRIPTION_CHARS + 1)}),
    ] {
        assert!(
            EventKind::BotUpdated.decode(&refused).is_err(),
            "a description is one bounded non-empty line: {refused}"
        );
    }

    let created = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "Scout",
        "computer": Id::new(),
        "chat": Id::new(),
    });
    let EventData::BotCreated(created) = EventKind::BotCreated.decode(&created).unwrap() else {
        panic!("bot_created decodes to its data");
    };
    assert_eq!(created.description, None);
}

#[test]
fn a_group_update_is_authority_and_replays_additively() {
    assert_eq!(EventKind::GroupUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::GroupUpdated.as_str(), "neha.group.updated");

    let group = Id::new();
    let old = serde_json::json!({
        "group": group,
        "owner": Id::new(),
        "name": "Research",
    });
    let EventData::GroupCreated(created) = EventKind::GroupCreated.decode(&old).unwrap() else {
        panic!("group_created decodes to its data");
    };
    assert_eq!(created.description, None);

    let set = serde_json::json!({
        "group": group,
        "name": "Deep research",
        "description": "Long-running source gathering.",
    });
    let EventData::GroupUpdated(updated) = EventKind::GroupUpdated.decode(&set).unwrap() else {
        panic!("group_updated decodes to its data");
    };
    assert_eq!(updated.name.as_deref(), Some("Deep research"));
    assert_eq!(
        updated.description.as_deref(),
        Some("Long-running source gathering.")
    );
    assert_eq!(serde_json::to_value(&updated).unwrap(), set);

    // A Group name keeps the one authority that already bounded it.
    let empty_name = serde_json::json!({"group": group, "name": ""});
    assert!(EventKind::GroupUpdated.decode(&empty_name).is_err());
    let long_name = serde_json::json!({"group": group, "name": "x".repeat(81)});
    assert!(EventKind::GroupUpdated.decode(&long_name).is_err());
    let both = serde_json::json!({
        "group": group,
        "description": "Long-running source gathering.",
        "clear_description": true,
    });
    assert!(EventKind::GroupUpdated.decode(&both).is_err());

    // Only a User writes it, as every authority event does.
    assert!(
        EventKind::GroupUpdated
            .validate_author(Author::User(Id::new()), None)
            .is_ok()
    );
    assert!(
        EventKind::GroupUpdated
            .validate_author(Author::Bot(Id::new()), Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_finished_run_is_not_queued() {
    let run = Id::new();
    let queued = serde_json::json!({"run": run, "status": "queued"});
    assert!(EventKind::RunFinished.decode(&queued).is_err());
    let waiting = serde_json::json!({"run": run, "status": "waiting"});
    assert!(
        EventKind::RunFinished.decode(&waiting).is_err(),
        "a finished run cannot be waiting"
    );

    for status in ["running", "succeeded", "failed", "cancelled"] {
        let data = serde_json::json!({"run": run, "status": status});
        assert!(
            EventKind::RunFinished.decode(&data).is_ok(),
            "{status} is a status a finished run may carry"
        );
    }
}

#[test]
fn an_old_model_data_is_still_tool_capable() {
    let provider = Id::new();
    let model = Id::new();
    let value = serde_json::json!({
        "provider": provider,
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9000/v1",
        "models": [{
            "id": model,
            "name": "old-model",
            "context_limit": 8192,
            "max_output": 1024,
            "reads_images": false,
        }],
    });
    let EventData::ProviderAdded(data) = EventKind::ProviderAdded.decode(&value).unwrap() else {
        panic!("expected a Provider");
    };
    assert_eq!(data.vendor, None);
    assert!(data.models[0].tools, "old Models could call tools");
    assert!(data.models[0].thinking_levels.is_empty());

    let updated = serde_json::json!({
        "provider": provider,
        "models": [{
            "id": model,
            "name": "new-model",
            "context_limit": 128000,
            "max_output": 8192,
            "reads_images": true,
            "thinks": true,
            "tools": false,
            "thinking_levels": ["low", "high"],
        }],
        "default_model": model,
    });
    let EventData::ProviderModelsUpdated(data) =
        EventKind::ProviderModelsUpdated.decode(&updated).unwrap()
    else {
        panic!("expected refreshed Models");
    };
    assert_eq!(data.provider, provider);
    assert_eq!(data.default_model, Some(model));
    assert!(!data.models[0].tools);
    assert_eq!(data.models[0].thinking_levels.len(), 2);
}

#[test]
fn a_provider_update_decodes_its_fields_and_is_an_authority_event() {
    let provider = Id::new();
    let owner = Id::new();
    let value = serde_json::json!({
        "provider": provider,
        "owner": owner,
        "name": "Atlas",
        "enabled": false,
        "base_url": "http://127.0.0.1:9000/v2",
        "protocol": "openai_responses",
        "metadata_vendor": "openai",
    });
    let EventData::ProviderUpdated(update) = EventKind::ProviderUpdated.decode(&value).unwrap()
    else {
        panic!("the event decodes as ProviderUpdated");
    };
    assert_eq!(update.provider, provider);
    assert_eq!(update.owner, Some(owner));
    assert_eq!(update.name.as_deref(), Some("Atlas"));
    assert_eq!(update.enabled, Some(false));
    assert_eq!(update.base_url.as_deref(), Some("http://127.0.0.1:9000/v2"));
    assert_eq!(update.protocol.as_deref(), Some("openai_responses"));
    assert_eq!(update.metadata_vendor.as_deref(), Some("openai"));

    // Each field is optional: an update may name only what changed.
    let EventData::ProviderUpdated(minimal) = EventKind::ProviderUpdated
        .decode(&serde_json::json!({"provider": provider}))
        .unwrap()
    else {
        panic!("the minimal event decodes as ProviderUpdated");
    };
    assert_eq!(minimal.owner, None);
    assert_eq!(minimal.name, None);
    assert_eq!(minimal.enabled, None);

    // The kind is part of the published vocabulary and decides authority.
    assert_eq!(EventKind::ProviderUpdated.as_str(), "neha.provider.updated");
    assert_eq!(EventKind::ProviderUpdated.class(), EventClass::Authority);

    let mut with_unknown = value;
    with_unknown["invented"] = serde_json::json!(true);
    assert!(EventKind::ProviderUpdated.decode(&with_unknown).is_err());
}

fn file(name: &str, media_type: &str, size: u64, sha256: &str) -> FileAdded {
    FileAdded {
        file: Id::new(),
        chat: Id::new(),
        name: name.to_owned(),
        media_type: media_type.to_owned(),
        size,
        sha256: sha256.to_owned(),
    }
}

#[test]
fn a_file_added_round_trips() {
    let data = file("report.csv", "text/csv", 2048, &"ab".repeat(32));
    let value = serde_json::to_value(&data).unwrap();

    assert_eq!(
        EventKind::FileAdded.decode(&value).unwrap(),
        EventData::FileAdded(data)
    );

    let mut unknown = value.clone();
    unknown["path"] = serde_json::json!("/tmp/report.csv");
    assert!(EventKind::FileAdded.decode(&unknown).is_err());
}

#[test]
fn a_file_keeps_the_bounds_a_space_accepts() {
    let digest = "ab".repeat(32);
    let edge = file(&"a".repeat(255), &"m".repeat(127), MAX_FILE_BYTES, &digest);
    assert_eq!(edge.validate(), Ok(()));

    let long_name = file(&"a".repeat(256), "text/plain", 1, &digest);
    assert_eq!(long_name.validate(), Err(FileError::Name));
    for name in ["", "a/b", "a\\b", "a\0b", ".", ".."] {
        assert_eq!(
            file(name, "text/plain", 1, &digest).validate(),
            Err(FileError::Name)
        );
    }

    let long_type = file("a.txt", &"m".repeat(128), 1, &digest);
    assert_eq!(long_type.validate(), Err(FileError::MediaType));
    for media_type in ["", "text/plain\n", "tëxt/plain"] {
        assert_eq!(
            file("a.txt", media_type, 1, &digest).validate(),
            Err(FileError::MediaType)
        );
    }

    let large = file(
        "a.bin",
        "application/octet-stream",
        MAX_FILE_BYTES + 1,
        &digest,
    );
    assert_eq!(large.validate(), Err(FileError::Size));

    for sha256 in ["ab".repeat(31), "AB".repeat(32), "not a digest".to_owned()] {
        assert_eq!(
            file("a.txt", "text/plain", 1, &sha256).validate(),
            Err(FileError::Digest)
        );
    }
}

#[test]
fn a_file_out_of_bounds_never_reaches_the_record() {
    let draft = EventDraft::new(
        EventKind::FileAdded,
        Author::User(Id::new()),
        serde_json::to_value(file("../secret", "text/plain", 1, &"ab".repeat(32))).unwrap(),
    );

    assert!(draft.validate().is_err());
}

#[test]
fn a_file_event_takes_the_authors_a_message_takes() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    for kind in [EventKind::MessageAdded, EventKind::FileAdded] {
        assert!(kind.validate_author(user, None).is_ok());
        assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
        assert!(kind.validate_author(user, Some(Id::new())).is_err());
        assert!(kind.validate_author(bot, None).is_err());
    }
}

#[test]
fn a_message_may_carry_a_file() {
    let chat = Id::new();
    let file = Id::new();
    let carried = serde_json::json!({"message": Id::new(), "chat": chat, "text": "see attached", "file": file});
    let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&carried).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(data.file, Some(file));

    // A record written before a Message could carry a Card still decodes.
    let plain = serde_json::json!({"message": Id::new(), "chat": chat, "text": "hi"});
    let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&plain).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(data.file, None);
    assert_eq!(data.card, None);
}

fn app_card(file: Id) -> serde_json::Value {
    serde_json::json!({
        "kind": "app",
        "file": file,
        "input": {"query": "hi"},
        "result": {"content": [{"type": "text", "text": "the answer"}]},
        "csp": "default-src 'none'; connect-src https://example.com",
    })
}

#[test]
fn a_message_may_carry_an_app_card() {
    let chat = Id::new();
    let file = Id::new();
    let value = serde_json::json!({
        "message": Id::new(),
        "chat": chat,
        "text": "",
        "card": app_card(file),
    });

    let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
        panic!("expected a Message");
    };
    let card = data.card.as_ref().expect("the Message carries its Card");
    assert_eq!(card.kind, APP_CARD_KIND);
    assert_eq!(card.file, Some(file));
    assert_eq!(card.input, Some(serde_json::json!({"query": "hi"})));
    assert_eq!(
        card.result,
        Some(serde_json::json!({"content": [{"type": "text", "text": "the answer"}]}))
    );
    assert!(card.csp.is_some());
    // A Card of a kind this build does not know still decodes with its
    // fields, so a newer Space's Card replays instead of corrupting the
    // record; a client shows a placeholder.
    let unknown = serde_json::json!({
        "message": Id::new(),
        "chat": chat,
        "text": "",
        "card": {
            "kind": "future",
            "file": Id::new(),
            "input": {"query": "hi"},
            "result": [1, 2],
            "csp": "default-src 'none'",
        },
    });
    let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&unknown).unwrap() else {
        panic!("expected a Message");
    };
    let card = data.card.as_ref().expect("the Message carries its Card");
    assert_eq!(card.kind, "future");
    assert_eq!(card.input, Some(serde_json::json!({"query": "hi"})));
}

#[test]
fn a_card_keeps_the_bounds_a_space_accepts() {
    let file = Id::new();
    let decoded = |card: serde_json::Value| {
        EventKind::MessageAdded.decode(&serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "",
            "card": card,
        }))
    };

    let fit = CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(file),
        input: Some(serde_json::json!([1, 2])),
        result: Some(serde_json::Value::Null),
        csp: Some("default-src 'none'".to_owned()),
        server: None,
        permissions: None,
        question: None,
        task: None,
    };
    assert!(fit.validate().is_ok());

    // An app Card names the File that holds its HTML.
    let mut no_file = fit.clone();
    no_file.file = None;
    assert!(no_file.validate().is_err());

    // A kind this build does not know keeps its fields as bounded opaque
    // data, so a newer Space's Card replays instead of a reader reporting
    // the record corrupt. The same bounds apply to those fields.
    let future = serde_json::json!({
        "kind": "future",
        "file": file,
        "input": {"query": "hi"},
        "result": [1, 2],
        "csp": "default-src 'none'",
    });
    let EventData::MessageAdded(data) = decoded(future).unwrap() else {
        panic!("expected a Message");
    };
    let card = data.card.as_ref().expect("the Message carries its Card");
    assert_eq!(card.kind, "future");
    assert_eq!(card.file, Some(file));
    assert_eq!(card.csp.as_deref(), Some("default-src 'none'"));
    assert!(
        decoded(serde_json::json!({"kind": "future", "input": "text"})).is_err(),
        "a Card's input is an object, an array, or null whatever its kind"
    );
    assert!(
        decoded(serde_json::json!({
            "kind": "future",
            "result": {"padding": "a".repeat(MAX_CARD_VALUE_BYTES)},
        }))
        .is_err(),
        "an unknown kind's payload is bounded"
    );
    assert!(
        decoded(serde_json::json!({
            "kind": "future",
            "csp": "a".repeat(MAX_CARD_CSP_BYTES + 1),
        }))
        .is_err(),
        "an unknown kind's policy is bounded"
    );

    // An input or result is an object, an array, or null.
    for value in [
        serde_json::json!("text"),
        serde_json::json!(1),
        serde_json::json!(true),
    ] {
        let mut card = fit.clone();
        card.input = Some(value.clone());
        assert!(card.validate().is_err(), "{value}");
        let mut card = fit.clone();
        card.result = Some(value);
        assert!(card.validate().is_err());
    }

    // A value over the bound is refused.
    let large = serde_json::json!({"padding": "a".repeat(MAX_CARD_VALUE_BYTES)});
    let mut card = fit.clone();
    card.result = Some(large.clone());
    assert!(card.validate().is_err());
    assert!(
        decoded(serde_json::json!({
            "kind": "app",
            "file": file,
            "result": large,
        }))
        .is_err()
    );

    // A policy is printable ASCII within the bound.
    for csp in [
        "a\nb".to_owned(),
        "é".to_owned(),
        "a".repeat(MAX_CARD_CSP_BYTES + 1),
    ] {
        let mut card = fit.clone();
        card.csp = Some(csp.clone());
        assert!(card.validate().is_err(), "{csp:?}");
    }
    let mut edge = fit.clone();
    edge.csp = Some("a".repeat(MAX_CARD_CSP_BYTES));
    assert!(edge.validate().is_ok());

    // CardData is embedded in server-to-client MessageView payloads, so it
    // ignores additive fields from a newer release; the enclosing MessageAdded
    // event still rejects unknown top-level fields.
    let mut extra = app_card(file);
    extra["text"] = serde_json::json!("no");
    assert!(decoded(extra).is_ok());
    assert!(
        EventKind::MessageAdded
            .decode(&serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "",
                "card": app_card(file),
                "unexpected": true,
            }))
            .is_err()
    );
}

#[test]
fn an_app_card_names_a_server_and_supported_permissions() {
    let file = Id::new();
    let server = Id::new();

    // An app Card may name the server that made it and the one sandbox
    // permission this build knows; both survive a decode.
    let EventData::MessageAdded(data) = EventKind::MessageAdded
        .decode(&serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "",
            "card": {
                "kind": "app",
                "file": file,
                "server": server,
                "permissions": [APP_CARD_PERMISSION_CLIPBOARD_WRITE],
            },
        }))
        .unwrap()
    else {
        panic!("expected a Message");
    };
    let card = data.card.as_ref().expect("the Message carries its Card");
    assert_eq!(card.server, Some(server));
    assert_eq!(
        card.permissions,
        Some(vec![APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned()])
    );
    assert!(card.validate().is_ok());

    // Each non-app kind starts from a valid Card of its own; adding either
    // app-only field is the one change that makes it invalid.
    let page = CardData {
        kind: PAGE_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::json!({"page": Id::new(), "version": 1})),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
        task: None,
    };
    let task = CardData {
        kind: TASK_CARD_KIND.to_owned(),
        file: None,
        input: None,
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
        task: Some(Id::new()),
    };
    let question = CardData {
        kind: QUESTION_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::json!({
            "text": "Which environment?",
            "options": ["Staging", "Production"],
        })),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: Some(Id::new()),
        task: None,
    };
    for base in [page, task, question] {
        assert!(base.validate().is_ok(), "{base:?}");
        let mut with_server = base.clone();
        with_server.server = Some(server);
        assert!(
            with_server.validate().is_err(),
            "{} names a server",
            base.kind
        );
        let mut with_permission = base.clone();
        with_permission.permissions = Some(vec![APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned()]);
        assert!(
            with_permission.validate().is_err(),
            "{} names a permission",
            base.kind
        );
    }
    // A kind this build does not know is opaque bounded data, but it takes no
    // app-only field either.
    let mut future = CardData {
        kind: "future".to_owned(),
        file: None,
        input: None,
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
        task: None,
    };
    assert!(future.validate().is_ok());
    future.server = Some(server);
    assert!(future.validate().is_err());

    // An app Card carries only a permission this build supports, once each,
    // and never more than its bound.
    let app = |permissions: Option<Vec<String>>| CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(file),
        input: None,
        result: None,
        csp: None,
        server: Some(server),
        permissions,
        question: None,
        task: None,
    };
    assert!(app(None).validate().is_ok());
    assert!(
        app(Some(vec!["camera".to_owned()])).validate().is_err(),
        "an unknown permission is refused"
    );
    assert!(
        app(Some(vec![
            APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned(),
            APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned(),
        ]))
        .validate()
        .is_err(),
        "a repeated permission is refused"
    );
    assert!(
        app(Some(vec![
            APP_CARD_PERMISSION_CLIPBOARD_WRITE.to_owned();
            MAX_CARD_PERMISSIONS + 1
        ]))
        .validate()
        .is_err(),
        "more permissions than a Card carries are refused"
    );

    // An app Card that names its server must be written as a newer version:
    // a reader that predates the fields refuses the version instead of
    // reporting the payload corrupt.
    let named = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "",
        "card": {"kind": "app", "file": file, "server": server},
    });
    assert!(
        matches!(
            EventKind::MessageAdded.check_version(1, &named),
            Err(EventDataError::Data(_))
        ),
        "version 1 carries no app server"
    );
    assert!(EventKind::MessageAdded.check_version(2, &named).is_ok());
    let historical = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "",
        "card": {"kind": "app", "file": file},
    });
    assert!(
        EventKind::MessageAdded
            .check_version(1, &historical)
            .is_ok()
    );
}

#[test]
fn a_message_carries_app_context_under_the_newer_version() {
    let card_message = Id::new();
    let data = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "What changed?",
        "app_context": [{"message": card_message, "text": "Edited the diagram."}],
    });
    // Version 3 carries the app context; older versions refuse the field.
    for version in [1, 2] {
        assert!(
            matches!(
                EventKind::MessageAdded.check_version(version, &data),
                Err(EventDataError::Data(_))
            ),
            "version {version} carries no app context"
        );
    }
    assert!(EventKind::MessageAdded.check_version(3, &data).is_ok());
    let EventData::MessageAdded(added) = EventKind::MessageAdded.decode(&data).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(added.app_context.len(), 1);
    assert_eq!(added.app_context[0].message, card_message);
    assert!(added.validate().is_ok());

    // The record itself bounds the context, whatever writer produced it.
    let invalid = |entries: serde_json::Value| {
        EventKind::MessageAdded
            .decode(&serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "text",
                "app_context": entries,
            }))
            .is_err()
    };
    assert!(
        invalid(serde_json::json!([
            {"message": Id::new(), "text": "one"},
            {"message": Id::new(), "text": "two"},
            {"message": Id::new(), "text": "three"},
            {"message": Id::new(), "text": "four"},
            {"message": Id::new(), "text": "five"},
        ])),
        "more entries than a Message carries"
    );
    assert!(
        invalid(serde_json::json!([
            {"message": card_message, "text": "same"},
            {"message": card_message, "text": "same"},
        ])),
        "one Message is named once"
    );
    assert!(
        invalid(serde_json::json!([
            {"message": card_message, "text": "x".repeat(MAX_APP_CONTEXT_ENTRY_BYTES + 1)},
        ])),
        "one entry over its bound"
    );
    assert!(
        invalid(serde_json::json!([
            {"message": card_message, "text": "   "},
        ])),
        "an empty entry"
    );
    assert!(
        invalid(serde_json::json!([
            {"message": card_message, "text": "before\0after"},
        ])),
        "an entry with NUL"
    );
}

#[test]
fn a_message_carries_its_automation_under_the_newer_version() {
    let automation = Id::new();
    let data = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "Time to stretch",
        "automation": {"id": automation, "name": "Stretch break"},
    });
    // Version 4 carries the attribution; older versions refuse the field.
    for version in [1, 2, 3] {
        assert!(
            matches!(
                EventKind::MessageAdded.check_version(version, &data),
                Err(EventDataError::Data(_))
            ),
            "version {version} carries no Automation attribution"
        );
    }
    assert!(EventKind::MessageAdded.check_version(4, &data).is_ok());
    let EventData::MessageAdded(added) = EventKind::MessageAdded.decode(&data).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(added.automation.as_ref().map(|a| a.id), Some(automation));
    assert_eq!(
        added.automation.as_ref().map(|a| a.name.as_str()),
        Some("Stretch break")
    );
}

fn computer_created_data(kind: &str) -> serde_json::Value {
    serde_json::json!({
        "computer": Id::new(),
        "owner": Id::new(),
        "kind": kind,
        "workspace": "/tmp/workspace",
    })
}

#[test]
fn a_computer_kind_reads_its_old_names_and_writes_the_new_ones() {
    for (recorded, expected) in [
        ("local", ComputerKind::Local),
        ("real", ComputerKind::Local),
        ("hosted", ComputerKind::Hosted),
        ("managed", ComputerKind::Hosted),
        ("ssh", ComputerKind::Ssh),
    ] {
        let decoded = EventKind::ComputerCreated
            .decode(&computer_created_data(recorded))
            .unwrap();
        let EventData::ComputerCreated(created) = decoded else {
            panic!("a ComputerCreated event decodes to its data")
        };
        assert_eq!(created.kind, expected, "{recorded} reads as {expected:?}");
    }

    assert_eq!(
        serde_json::to_value(ComputerKind::Local).unwrap(),
        serde_json::json!("local"),
        "new events write canonical names"
    );
    assert_eq!(
        serde_json::to_value(ComputerKind::Hosted).unwrap(),
        serde_json::json!("hosted")
    );
    assert_eq!(
        serde_json::to_value(ComputerKind::Ssh).unwrap(),
        serde_json::json!("ssh")
    );
    let error = EventKind::ComputerCreated
        .decode(&computer_created_data("mainframe"))
        .unwrap_err();
    assert!(matches!(error, EventDataError::Data(_)), "{error}");
}

#[test]
fn a_screen_geometry_update_round_trips_and_refuses_an_unknown_tier() {
    let computer = Id::new();
    let data = ComputerUpdated {
        computer,
        sharing: ComputerSharing::Shared,
        ssh: None,
        workspace: None,
        screen_geometry: Some(ScreenGeometry::Hd),
        _default_working_dir: RetiredField,
        _clear_default_working_dir: RetiredField,
    };
    let value = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "screen_geometry": "hd",
    });
    assert_eq!(EventKind::ComputerUpdated.supported_version(), 2);
    assert!(
        EventKind::ComputerUpdated.check_version(1, &value).is_err(),
        "a screen geometry requires version 2"
    );
    assert!(EventKind::ComputerUpdated.check_version(2, &value).is_ok());
    let folder_value = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "default_working_dir": "/home/ada/project",
    });
    assert!(
        EventKind::ComputerUpdated
            .check_version(1, &folder_value)
            .is_ok(),
        "a working-folder update from the approved parent remains replayable at version 1"
    );
    assert!(
        EventKind::ComputerUpdated
            .check_version(2, &folder_value)
            .is_ok()
    );
    assert!(matches!(
        EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(Id::new()),
            value.clone()
        )
        .validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(Id::new()),
            value.clone()
        )
        .at_version(2)
        .validate()
        .is_ok()
    );
    assert!(matches!(
        EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(Id::new()),
            value.clone()
        )
        .at_version(3)
        .validate(),
        Err(EventDataError::Version(3))
    ));
    assert_eq!(
        EventKind::ComputerUpdated.decode(&value).unwrap(),
        EventData::ComputerUpdated(data)
    );
    assert_eq!(
        serde_json::to_value(ScreenGeometry::Standard).unwrap(),
        serde_json::json!("standard")
    );
    assert_eq!(ScreenGeometry::Standard.pixels(), (1280, 800));
    assert_eq!(ScreenGeometry::Hd.pixels(), (1920, 1080));
    assert!(
        EventKind::ComputerUpdated
            .decode(&serde_json::json!({
                "computer": computer,
                "sharing": "shared",
                "screen_geometry": "ultrawide",
            }))
            .is_err(),
        "only the allowlisted tiers decode"
    );
}

#[test]
fn a_computer_sharing_change_round_trips() {
    let computer = Id::new();
    let data = ComputerUpdated {
        computer,
        sharing: ComputerSharing::Shared,
        ssh: None,
        workspace: None,
        screen_geometry: None,
        _default_working_dir: RetiredField,
        _clear_default_working_dir: RetiredField,
    };
    let value = serde_json::json!({"computer": computer, "sharing": "shared"});
    assert!(EventKind::ComputerUpdated.check_version(1, &value).is_ok());
    assert!(EventKind::ComputerUpdated.check_version(2, &value).is_ok());
    assert_eq!(
        EventKind::ComputerUpdated.decode(&value).unwrap(),
        EventData::ComputerUpdated(data)
    );
    assert_eq!(
        serde_json::to_value(ComputerSharing::Exclusive).unwrap(),
        serde_json::json!("exclusive")
    );
    assert_eq!(ComputerSharing::Shared.as_str(), "shared");
    assert_eq!(ComputerSharing::Exclusive.as_str(), "exclusive");
    assert!(
        EventKind::ComputerUpdated
            .validate_author(Author::User(Id::new()), None)
            .is_ok()
    );
    assert!(
        EventKind::ComputerUpdated
            .validate_author(Author::Bot(Id::new()), None)
            .is_err()
    );
}

#[test]
fn retired_bot_working_folder_events_replay_and_the_locked_folder_validates() {
    let bot = Id::new();
    // Historical updates that set or clear the per-Bot working folder still
    // decode; the retired keys are ignored and never written back.
    for legacy in [
        serde_json::json!({
            "bot": bot,
            "working_dir": "/home/ada/project",
            "clear_working_dir": true,
        }),
        serde_json::json!({"bot": bot, "working_dir": "  "}),
        serde_json::json!({"bot": bot, "clear_working_dir": true}),
    ] {
        let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&legacy).unwrap() else {
            panic!("bot_update decodes to its data");
        };
        assert!(update.validate().is_ok());
        let value = serde_json::to_value(&update).unwrap();
        assert!(value.get("working_dir").is_none(), "{value}");
        assert!(value.get("clear_working_dir").is_none(), "{value}");
    }

    let created = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "Scout",
        "computer": Id::new(),
        "chat": Id::new(),
        "working_dir": "/home/ada/project",
    });
    let EventData::BotCreated(created) = EventKind::BotCreated.decode(&created).unwrap() else {
        panic!("bot_created decodes to its data");
    };
    assert_eq!(created.workspace_dir, None);
    let value = serde_json::to_value(&created).unwrap();
    assert!(value.get("working_dir").is_none(), "{value}");
    assert!(value.get("workspace_dir").is_none(), "{value}");

    // A locked folder name travels in the base shape and must be one safe
    // component.
    let locked = serde_json::json!({
        "bot": Id::new(),
        "owner": Id::new(),
        "name": "Scout",
        "computer": Id::new(),
        "chat": Id::new(),
        "workspace_dir": "Scout",
    });
    let EventData::BotCreated(created) = EventKind::BotCreated.decode(&locked).unwrap() else {
        panic!("bot_created decodes to its data");
    };
    assert_eq!(created.workspace_dir.as_deref(), Some("Scout"));
    assert!(created.validate().is_ok());
    for unsafe_name in ["shared", "../escape", "a/b", "CON", ".hidden", ""] {
        assert!(
            EventKind::BotCreated
                .decode(&serde_json::json!({
                    "bot": Id::new(),
                    "owner": Id::new(),
                    "name": "Scout",
                    "computer": Id::new(),
                    "chat": Id::new(),
                    "workspace_dir": unsafe_name,
                }))
                .is_err(),
            "{unsafe_name:?}"
        );
    }

    // The strict decoder still refuses an unknown key.
    assert!(
        EventKind::BotUpdated
            .decode(&serde_json::json!({"bot": bot, "future": true}))
            .is_err()
    );
}

#[test]
fn a_computer_workspace_update_round_trips_and_retired_folders_replay() {
    let computer = Id::new();
    let old = serde_json::json!({"computer": computer, "sharing": "shared"});
    let EventData::ComputerUpdated(update) = EventKind::ComputerUpdated.decode(&old).unwrap()
    else {
        panic!("computer_updated decodes to its data");
    };
    assert_eq!(update.workspace, None);
    assert!(update.validate().is_ok());

    let set = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "workspace": "/home/ada/project",
    });
    let EventData::ComputerUpdated(update) = EventKind::ComputerUpdated.decode(&set).unwrap()
    else {
        panic!("computer_updated decodes to its data");
    };
    assert_eq!(update.workspace.as_deref(), Some("/home/ada/project"));
    assert_eq!(serde_json::to_value(&update).unwrap(), set);
    assert!(update.validate().is_ok());

    // Historical default-working-folder records replay and are ignored.
    for legacy in [
        serde_json::json!({
            "computer": computer,
            "sharing": "shared",
            "default_working_dir": "/home/ada/project",
        }),
        serde_json::json!({
            "computer": computer,
            "sharing": "shared",
            "clear_default_working_dir": true,
        }),
        serde_json::json!({
            "computer": computer,
            "sharing": "shared",
            "default_working_dir": " ",
            "clear_default_working_dir": true,
        }),
    ] {
        let EventData::ComputerUpdated(update) =
            EventKind::ComputerUpdated.decode(&legacy).unwrap()
        else {
            panic!("computer_updated decodes to its data");
        };
        assert!(update.validate().is_ok());
        let value = serde_json::to_value(&update).unwrap();
        assert!(value.get("default_working_dir").is_none(), "{value}");
        assert!(value.get("clear_default_working_dir").is_none(), "{value}");
    }

    // An SSH Computer clears its default remote directory with an empty
    // string; the Space validates a Local Computer's directory on the machine.
    let cleared = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "workspace": "",
    });
    let EventData::ComputerUpdated(update) = EventKind::ComputerUpdated.decode(&cleared).unwrap()
    else {
        panic!("computer_updated decodes to its data");
    };
    assert_eq!(update.workspace.as_deref(), Some(""));
    assert!(update.validate().is_ok());

    // `deny_unknown_fields` still refuses an unknown key.
    assert!(
        EventKind::ComputerUpdated
            .decode(&serde_json::json!({
                "computer": computer,
                "sharing": "shared",
                "future": true,
            }))
            .is_err()
    );
}

#[test]
fn every_task_state_names_its_wire_value() {
    for state in [
        TaskState::Waiting,
        TaskState::Ready,
        TaskState::Claimed,
        TaskState::Blocked,
        TaskState::Completed,
        TaskState::Failed,
        TaskState::Canceled,
    ] {
        assert_eq!(
            serde_json::to_value(state).unwrap(),
            serde_json::json!(state.as_str())
        );
    }
}

#[test]
fn a_computer_created_before_sharing_replays_without_it() {
    let decoded = EventKind::ComputerCreated
        .decode(&computer_created_data("hosted"))
        .unwrap();
    let EventData::ComputerCreated(created) = decoded else {
        panic!("a ComputerCreated event decodes to its data");
    };
    assert_eq!(created.sharing, None);
    assert!(!created.space);
    assert!(created.name.is_empty());
}

#[test]
fn a_run_reply_round_trips() {
    let run = Id::new();
    let value = serde_json::json!({
        "run": run,
        "step": 2,
        "content": "Let me look",
        "calls": [
            {
                "call": "call-2-0",
                "tool": "shell",
                "arguments": {"command": "pwd"},
                "refused": null,
            },
        ],
        "usage": {
            "uncached_input": 11,
            "cache_read": 2,
            "cache_write": 0,
            "output": 5,
            "reasoning": 0,
        },
    });

    let EventData::RunReply(reply) = EventKind::RunReply.decode(&value).unwrap() else {
        panic!("a reply decodes to its data");
    };
    assert_eq!(reply.run, run);
    assert_eq!(reply.step, 2);
    assert_eq!(reply.content.as_deref(), Some("Let me look"));
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].call, "call-2-0");
    assert_eq!(reply.calls[0].tool, "shell");
    assert!(reply.usage.is_some());

    let mut unknown = value;
    unknown["text"] = serde_json::json!("no");
    assert!(EventKind::RunReply.decode(&unknown).is_err());
}

#[test]
fn a_rule_added_and_removed_round_trip() {
    let (rule, bot, user) = (Id::new(), Id::new(), Id::new());
    let added = serde_json::json!({
        "rule": rule,
        "bot": bot,
        "user": user,
        "effect": "allow",
        "tool": "shell",
        "command_prefix": "git",
    });
    let EventData::RuleAdded(data) = EventKind::RuleAdded.decode(&added).unwrap() else {
        panic!("a rule decodes to its data");
    };
    assert_eq!(data.rule, rule);
    assert_eq!(data.bot, bot);
    assert_eq!(data.user, user);
    assert_eq!(data.effect, super::RuleEffect::Allow);
    assert_eq!(data.tool, "shell");
    assert_eq!(data.command_prefix.as_deref(), Some("git"));
    assert_eq!(data.path_prefix, None);

    let removed = serde_json::json!({"rule": rule, "bot": bot, "user": user});
    let EventData::RuleRemoved(data) = EventKind::RuleRemoved.decode(&removed).unwrap() else {
        panic!("a removed rule decodes to its data");
    };
    assert_eq!((data.rule, data.bot, data.user), (rule, bot, user));
}

#[test]
fn a_reply_and_an_approval_take_a_bot_author() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    for kind in [EventKind::RunReply, EventKind::ApprovalRequested] {
        assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
        assert!(kind.validate_author(user, None).is_err());
        assert!(kind.validate_author(user, Some(Id::new())).is_err());
        assert!(kind.validate_author(bot, None).is_err());
    }
}

#[test]
fn a_decision_and_a_rule_take_their_user_as_acting() {
    let owner = Id::new();
    let user = Author::User(owner);
    let bot = Author::Bot(Id::new());
    for kind in [
        EventKind::ApprovalDecided,
        EventKind::RuleAdded,
        EventKind::RuleRemoved,
    ] {
        assert!(kind.validate_author(user, Some(owner)).is_ok());
        assert!(kind.validate_author(user, None).is_err());
        assert!(kind.validate_author(bot, Some(owner)).is_err());
    }
}

#[test]
fn a_skill_takes_a_user_author_who_acts_for_nobody() {
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    for kind in [
        EventKind::SkillAdded,
        EventKind::SkillRemoved,
        EventKind::BotSkillEnabled,
        EventKind::BotSkillDisabled,
    ] {
        assert!(kind.validate_author(user, None).is_ok());
        assert!(kind.validate_author(user, Some(Id::new())).is_err());
        assert!(kind.validate_author(bot, None).is_err());
    }
}

#[test]
fn an_oauth_client_change_is_the_configuring_users_own_authority_event() {
    let user = Id::new();
    let stranger = Id::new();
    let server = Id::new();
    let bot = Author::Bot(Id::new());
    for (kind, value) in [
        (
            EventKind::McpOAuthClientSet,
            serde_json::json!({
                "server": server,
                "client_id": "client",
                "has_secret": false,
                "auth_method": "none",
                "by": user,
                "scope": "space",
            }),
        ),
        (
            EventKind::McpOAuthClientCleared,
            serde_json::json!({"server": server, "by": user, "scope": "space"}),
        ),
    ] {
        // A User writes its own configuration; no other User or Bot may put
        // another account's identifier in the payload.
        let own = EventDraft::new(kind, Author::User(user), value.clone());
        own.validate().unwrap();
        // A preconfigured sign-in client grants no access: an older reader
        // skips the kind and reads on.
        assert_eq!(own.kind.class(), EventClass::Presentation);
        for author in [Author::User(stranger), bot] {
            assert!(
                EventDraft::new(kind, author, value.clone())
                    .validate()
                    .is_err(),
                "{kind:?} takes the configuring User as its author"
            );
        }
        // The command is the person's own act, not one performed for someone.
        assert!(
            EventDraft::new(kind, Author::User(user), value.clone())
                .acting(user)
                .validate()
                .is_err()
        );
    }
}

fn memory_added(kind: MemoryKind, scope: MemoryScope, author_bot: bool) -> MemoryAdded {
    let bot = Id::new();
    let acting = Id::new();
    MemoryAdded {
        memory: Id::new(),
        bot,
        kind,
        scope,
        scope_id: match scope {
            MemoryScope::Owner => None,
            MemoryScope::User | MemoryScope::Group | MemoryScope::Board => Some(Id::new()),
        },
        author: if author_bot { bot } else { acting },
        author_bot,
        acting,
        source: Id::new(),
        source_kind: MemorySourceKind::Run,
        text: "the deploy notes live in eng/deploy.md".to_owned(),
        replaces: Vec::new(),
    }
}

#[test]
fn a_memory_added_round_trips() {
    let mut data = memory_added(MemoryKind::Rule, MemoryScope::User, false);
    data.replaces = vec![Id::new()];
    let value = serde_json::json!({
        "memory": data.memory,
        "bot": data.bot,
        "kind": "rule",
        "scope": "user",
        "scope_id": data.scope_id,
        "author": data.author,
        "author_bot": false,
        "acting": data.acting,
        "source": data.source,
        "source_kind": "run",
        "text": data.text,
        "replaces": data.replaces,
    });

    assert_eq!(
        EventKind::MemoryAdded.decode(&value).unwrap(),
        EventData::MemoryAdded(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<MemoryAdded>(value.clone()).unwrap(),
        data
    );

    let mut unknown = value;
    unknown["weight"] = serde_json::json!(1);
    assert!(
        EventKind::MemoryAdded.decode(&unknown).is_err(),
        "an entry carries exactly its fields"
    );
}

#[test]
fn a_memory_entry_names_the_scope_it_applies_in() {
    // An owner entry applies in every Chat, so it names none.
    let mut owner = memory_added(MemoryKind::Rule, MemoryScope::Owner, false);
    owner.scope_id = Some(Id::new());
    assert!(owner.validate().is_err());

    // A user entry names the Chat it was written in.
    let mut user = memory_added(MemoryKind::Note, MemoryScope::User, true);
    user.scope_id = None;
    assert!(user.validate().is_err());
}

#[test]
fn a_memory_entrys_author_follows_its_kind() {
    // A rule is the User's words and a note is the Bot's.
    let mut rule = memory_added(MemoryKind::Rule, MemoryScope::Owner, false);
    rule.author_bot = true;
    assert!(rule.validate().is_err());

    let mut note = memory_added(MemoryKind::Note, MemoryScope::Owner, true);
    note.author_bot = false;
    assert!(note.validate().is_err());
}

#[test]
fn a_memory_write_replaces_an_entry_once() {
    let mut data = memory_added(MemoryKind::Note, MemoryScope::Owner, true);
    let target = Id::new();
    data.replaces = vec![target, target];
    assert!(data.validate().is_err());
}

#[test]
fn a_memory_removed_round_trips() {
    let memory = Id::new();
    let value = serde_json::json!({"memory": memory});

    assert_eq!(
        EventKind::MemoryRemoved.decode(&value).unwrap(),
        EventData::MemoryRemoved(MemoryRemoved { memory })
    );

    let mut unknown = value;
    unknown["bot"] = serde_json::json!(Id::new());
    assert!(EventKind::MemoryRemoved.decode(&unknown).is_err());
}

#[test]
fn a_memory_answered_round_trips() {
    let data = MemoryAnswered {
        run: Id::new(),
        step: 2,
        call: "call-1".to_owned(),
        answer: "{\"removed\": []}".to_owned(),
    };
    let value = serde_json::json!({
        "run": data.run,
        "step": data.step,
        "call": data.call,
        "answer": data.answer,
    });

    assert_eq!(
        EventKind::MemoryAnswered.decode(&value).unwrap(),
        EventData::MemoryAnswered(data)
    );

    let mut unknown = value;
    unknown["bot"] = serde_json::json!(Id::new());
    assert!(EventKind::MemoryAnswered.decode(&unknown).is_err());
}

#[test]
fn a_plan_write_round_trips() {
    let data = RunPlanned {
        run: Id::new(),
        step: 2,
        call: "call-1".to_owned(),
        entries: vec![
            PlanEntry {
                title: "Read the receipts".to_owned(),
                state: PlanState::Done,
            },
            PlanEntry {
                title: "Buy the pass".to_owned(),
                state: PlanState::Doing,
            },
        ],
    };
    let value = serde_json::json!({
        "run": data.run,
        "step": data.step,
        "call": data.call,
        "entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
        ],
    });

    assert_eq!(
        EventKind::RunPlanned.decode(&value).unwrap(),
        EventData::RunPlanned(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<RunPlanned>(value.clone()).unwrap(),
        data
    );
    assert_eq!(EventKind::RunPlanned.as_str(), "neha.run.planned");
    assert_eq!(
        EventKind::RunPlanned.class(),
        EventClass::Presentation,
        "a reader that does not know the kind skips it"
    );

    // An empty list is a legal clear.
    let cleared = serde_json::json!({
        "run": Id::new(),
        "step": 1,
        "call": "call-1",
        "entries": [],
    });
    assert!(EventKind::RunPlanned.decode(&cleared).is_ok());
}

#[test]
fn a_run_wait_round_trips_and_names_why_it_stood_aside() {
    let run = Id::new();
    let request_id = Id::new();
    let request = serde_json::json!({
        "run": run,
        "reason": "takeover",
        "text": "Sign in to the bank, then tell me.",
        "request": request_id,
    });
    let data = RunWaiting {
        run,
        reason: RunWaitReason::Takeover,
        text: Some("Sign in to the bank, then tell me.".to_owned()),
        answer: None,
        request: Some(request_id),
        skipped: Vec::new(),
        decision: None,
        computer: None,
    };

    assert_eq!(
        EventKind::RunWaiting.decode(&request).unwrap(),
        EventData::RunWaiting(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<RunWaiting>(request.clone()).unwrap(),
        data
    );
    assert_eq!(EventKind::RunWaiting.as_str(), "neha.run.waiting");
    assert_eq!(
        EventKind::RunWaiting.class(),
        EventClass::Presentation,
        "the Space keeps the wait; a reader that does not know the kind reads on"
    );
    assert_eq!(
        EventKind::RunWaiting.as_str().parse::<EventKind>().unwrap(),
        EventKind::RunWaiting
    );

    // A wait for control carries no request text, and a takeover request
    // is answered Not now or accepted, which keeps it answerable until
    // the User's claim takes the screen.
    let control = serde_json::json!({"run": run, "reason": "control"});
    assert_eq!(
        EventKind::RunWaiting.decode(&control).unwrap(),
        EventData::RunWaiting(RunWaiting {
            run,
            reason: RunWaitReason::Control,
            text: None,
            answer: None,
            request: None,
            skipped: Vec::new(),
            decision: None,
            computer: None,
        })
    );
    let answered = serde_json::json!({
        "run": run,
        "reason": "takeover",
        "text": "Sign in, then tell me.",
        "answer": "not_now",
        "request": request_id,
    });
    assert_eq!(
        EventKind::RunWaiting.decode(&answered).unwrap(),
        EventData::RunWaiting(RunWaiting {
            run,
            reason: RunWaitReason::Takeover,
            text: Some("Sign in, then tell me.".to_owned()),
            answer: Some(TakeoverAnswer::NotNow),
            request: Some(request_id),
            skipped: Vec::new(),
            decision: None,
            computer: None,
        })
    );
    let accepted = serde_json::json!({
        "run": run,
        "reason": "takeover",
        "text": "Sign in, then tell me.",
        "answer": "take_control",
        "request": request_id,
    });
    assert_eq!(
        EventKind::RunWaiting.decode(&accepted).unwrap(),
        EventData::RunWaiting(RunWaiting {
            run,
            reason: RunWaitReason::Takeover,
            text: Some("Sign in, then tell me.".to_owned()),
            answer: Some(TakeoverAnswer::TakeControl),
            request: Some(request_id),
            skipped: Vec::new(),
            decision: None,
            computer: None,
        })
    );
    // A record written before requests had an identity still reads: the
    // request field is absent, not required.
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
            }))
            .is_ok()
    );
    // A takeover request must say what the User should do, and its text is
    // bounded like every other string the record keeps.
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({"run": run, "reason": "takeover"}))
            .is_err()
    );
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "x".repeat(MAX_TAKEOVER_TEXT_BYTES + 1),
            }))
            .is_err()
    );
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({
                "run": run,
                "reason": "control",
                "text": "take it",
            }))
            .is_err()
    );
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({
                "run": run,
                "reason": "control",
                "answer": "not_now",
            }))
            .is_err()
    );
    // A wait's data names no field the schema does not know.
    assert!(
        EventKind::RunWaiting
            .decode(&serde_json::json!({
                "run": run,
                "reason": "control",
                "since": 1,
            }))
            .is_err()
    );
}

#[test]
fn a_resumed_run_round_trips_with_its_reason_and_sentence() {
    let run = Id::new();
    let value = serde_json::json!({
        "run": run,
        "reason": "takeover_declined",
        "instruction": "The User cannot take over now; continue without them.",
    });
    let data = RunResumed {
        run,
        reason: RunResumeReason::TakeoverDeclined,
        instruction: "The User cannot take over now; continue without them.".to_owned(),
    };

    assert_eq!(
        EventKind::RunResumed.decode(&value).unwrap(),
        EventData::RunResumed(data.clone())
    );
    assert_eq!(serde_json::from_value::<RunResumed>(value).unwrap(), data);
    assert_eq!(EventKind::RunResumed.as_str(), "neha.run.resumed");
    assert_eq!(
        EventKind::RunResumed.class(),
        EventClass::Presentation,
        "the wait is live state; a reader that does not know the kind reads on"
    );
    assert_eq!(
        EventKind::RunResumed.as_str().parse::<EventKind>().unwrap(),
        EventKind::RunResumed
    );
    // The reason is one of the three a resume has, the sentence is
    // required, and it is bounded like every other string the record keeps.
    for reason in ["control", "takeover_declined", "takeover_accepted"] {
        assert!(
            EventKind::RunResumed
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": reason,
                    "instruction": "look again",
                }))
                .is_ok()
        );
    }
    assert!(
        EventKind::RunResumed
            .decode(&serde_json::json!({
                "run": run,
                "reason": "timeout",
                "instruction": "look again",
            }))
            .is_err()
    );
    assert!(
        EventKind::RunResumed
            .decode(&serde_json::json!({"run": run, "reason": "control"}))
            .is_err()
    );
    assert!(
        EventKind::RunResumed
            .decode(&serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": "x".repeat(MAX_RESUME_INSTRUCTION_BYTES + 1),
            }))
            .is_err()
    );
    // The resume is the run's own event: the Bot writes it acting for the
    // User, and a User's own event is not one.
    assert!(
        EventKind::RunResumed
            .validate_author(Author::Bot(Id::new()), Some(run))
            .is_ok()
    );
    assert!(
        EventKind::RunResumed
            .validate_author(Author::User(run), None)
            .is_err()
    );
}

#[test]
fn a_step_keeps_the_calls_it_did_not_run() {
    let run = Id::new();
    let skipped = SkippedCall {
        call: "call-1".to_owned(),
        text: "the screen was handed to the User, so it did not run".to_owned(),
        index: Some(0),
    };
    let value = serde_json::json!({
        "run": run,
        "step": 1,
        "tool_calls": 1,
        "skipped": [{"call": "call-1", "text": skipped.text, "index": 0}],
    });
    assert_eq!(
        EventKind::RunStep.decode(&value).unwrap(),
        EventData::RunStep(RunStep {
            run,
            step: 1,
            usage: None,
            tool_calls: 1,
            skipped: vec![skipped],
        })
    );
    // A step written before a call could be skipped reads with none, and
    // a skip without a call or a text is refused.
    assert_eq!(
        EventKind::RunStep
            .decode(&serde_json::json!({"run": run, "step": 1, "tool_calls": 0}))
            .unwrap(),
        EventData::RunStep(RunStep {
            run,
            step: 1,
            usage: None,
            tool_calls: 0,
            skipped: Vec::new(),
        })
    );
    assert!(
        EventKind::RunStep
            .decode(&serde_json::json!({
                "run": run,
                "step": 1,
                "tool_calls": 1,
                "skipped": [{"call": "", "text": "x"}],
            }))
            .is_err()
    );
}

#[test]
fn an_action_start_keeps_the_calls_already_skipped() {
    let run = Id::new();
    let action = Id::new();
    let skipped = SkippedCall {
        call: "call-1".to_owned(),
        text: "the screen was handed to the User, so it did not run".to_owned(),
        index: Some(0),
    };
    let value = serde_json::json!({
        "run": run,
        "step": 1,
        "action": action,
        "tool": "screenshot",
        "arguments": {},
        "skipped": [{"call": "call-1", "text": skipped.text, "index": 0}],
    });
    let EventData::ActionStarted(data) = EventKind::ActionStarted.decode(&value).unwrap() else {
        panic!("an action start decodes as one");
    };
    assert_eq!(data.skipped, vec![skipped]);
    // A start written before skips were checkpointed reads with none, and
    // a skip without a text is refused.
    let EventData::ActionStarted(older) = EventKind::ActionStarted
        .decode(&serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "screenshot",
            "arguments": {},
        }))
        .unwrap()
    else {
        panic!("an action start decodes as one");
    };
    assert!(older.skipped.is_empty());
    assert!(
        EventKind::ActionStarted
            .decode(&serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "arguments": {},
                "skipped": [{"call": "call-1", "text": ""}],
            }))
            .is_err()
    );
}

#[test]
fn a_screen_control_event_names_who_held_the_screen() {
    let bot = Id::new();
    let controller = Id::new();
    let value = serde_json::json!({
        "session": "session-1",
        "bot": bot,
        "controller": controller,
        "action": "claimed",
    });
    let data = ScreenControl {
        session: "session-1".to_owned(),
        bot,
        controller,
        action: ScreenControlAction::Claimed,
        computer: None,
    };

    assert_eq!(
        EventKind::ScreenControl.decode(&value).unwrap(),
        EventData::ScreenControl(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<ScreenControl>(value.clone()).unwrap(),
        data
    );
    assert_eq!(EventKind::ScreenControl.as_str(), "neha.computer.control");
    assert_eq!(
        EventKind::ScreenControl.class(),
        EventClass::Presentation,
        "the live screens hold the control; a reader that does not know the kind skips it"
    );
    assert_eq!(
        EventKind::ScreenControl
            .as_str()
            .parse::<EventKind>()
            .unwrap(),
        EventKind::ScreenControl
    );

    // A move ends the control of the screen the Bot leaves, and an old
    // record still reads as the change it recorded.
    assert_eq!(
        EventKind::ScreenControl
            .decode(&serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": controller,
                "action": "moved",
            }))
            .unwrap(),
        EventData::ScreenControl(ScreenControl {
            action: ScreenControlAction::Moved,
            ..data.clone()
        })
    );
    assert_eq!(
        serde_json::from_value::<ScreenControl>(value.clone()).unwrap(),
        data,
        "a record written before the move action still reads"
    );
    // The action is one of the four a control change has.
    assert!(
        EventKind::ScreenControl
            .decode(&serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": controller,
                "action": "assumed",
            }))
            .is_err()
    );
    // The event carries no field the schema does not name.
    let mut unknown = value;
    unknown["keysym"] = serde_json::json!(97);
    assert!(EventKind::ScreenControl.decode(&unknown).is_err());
    // A Bot controls nothing: a control change is a User's event.
    assert!(
        EventKind::ScreenControl
            .validate_author(Author::Bot(bot), Some(controller))
            .is_err()
    );
    assert!(
        EventKind::ScreenControl
            .validate_author(Author::User(controller), None)
            .is_ok()
    );
}

#[test]
fn a_plan_write_rejects_what_its_schema_forbids() {
    let value = |entries: serde_json::Value| {
        serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "call-1",
            "entries": entries,
        })
    };
    // An unknown state or missing title is refused; PlanEntry is embedded in
    // server-to-client RunView/RunShowResult payloads so additive entry fields
    // are ignored, while unknown top-level RunPlanned fields stay refused.
    assert!(
        EventKind::RunPlanned
            .decode(&value(
                serde_json::json!([{"title": "x", "state": "blocked"}])
            ))
            .is_err()
    );
    assert!(
        EventKind::RunPlanned
            .decode(&value(
                serde_json::json!([{"title": "x", "state": "done", "future": "y"}])
            ))
            .is_ok()
    );
    let mut extra_top = value(serde_json::json!([{"title": "x", "state": "done"}]));
    extra_top["unexpected"] = serde_json::json!(true);
    assert!(EventKind::RunPlanned.decode(&extra_top).is_err());
    assert!(
        EventKind::RunPlanned
            .decode(&value(serde_json::json!([{"state": "done"}])))
            .is_err()
    );
    assert!(
        EventKind::RunPlanned
            .decode(&value(
                serde_json::json!([{"title": "   ", "state": "done"}])
            ))
            .is_err(),
        "a title holds a line of work"
    );
    let long = "x".repeat(MAX_PLAN_TITLE_BYTES + 1);
    assert!(
        EventKind::RunPlanned
            .decode(&value(
                serde_json::json!([{"title": long, "state": "done"}])
            ))
            .is_err()
    );
    let too_many: Vec<serde_json::Value> = (0..MAX_PLAN_ENTRIES + 1)
        .map(|index| serde_json::json!({"title": format!("line {index}"), "state": "pending"}))
        .collect();
    assert!(
        EventKind::RunPlanned
            .decode(&value(serde_json::Value::Array(too_many)))
            .is_err()
    );

    // A plan write names its call.
    let blank = serde_json::json!({
        "run": Id::new(),
        "step": 1,
        "call": "  ",
        "entries": [],
    });
    assert!(EventKind::RunPlanned.decode(&blank).is_err());
}

#[test]
fn a_plan_write_is_the_bots_record_operation() {
    let bot = Id::new();
    let user = Id::new();
    assert!(
        EventKind::RunPlanned
            .validate_author(Author::Bot(bot), Some(user))
            .is_ok()
    );
    assert!(
        EventKind::RunPlanned
            .validate_author(Author::Bot(bot), None)
            .is_err(),
        "the acting User is named"
    );
    assert!(
        EventKind::RunPlanned
            .validate_author(Author::User(user), None)
            .is_err(),
        "a User does not write the Bot's plan"
    );
}

#[test]
fn a_memory_answer_rejects_a_blank_call() {
    let value = serde_json::json!({
        "run": Id::new(),
        "step": 1,
        "call": "   ",
        "answer": "{}",
    });

    assert!(
        EventKind::MemoryAnswered.decode(&value).is_err(),
        "a blank call names no tool result"
    );
}

#[test]
fn a_chat_compacted_round_trips() {
    let data = Compacted {
        chat: Id::new(),
        thread: None,
        bot: Id::new(),
        up_to_seq: crate::seq::Seq::from_i64(7).unwrap(),
        summary: "The deploy notes live in eng/deploy.md.".to_owned(),
    };
    let value = serde_json::json!({
        "chat": data.chat,
        "bot": data.bot,
        "up_to_seq": data.up_to_seq,
        "summary": data.summary,
    });

    assert_eq!(
        EventKind::ChatCompacted.decode(&value).unwrap(),
        EventData::ChatCompacted(data.clone())
    );
    assert_eq!(
        serde_json::from_value::<Compacted>(value.clone()).unwrap(),
        data
    );

    let mut unknown = value;
    unknown["messages"] = serde_json::json!([]);
    assert!(
        EventKind::ChatCompacted.decode(&unknown).is_err(),
        "a compaction carries exactly its fields"
    );
}

#[test]
fn a_compaction_takes_a_bot_author_and_its_acting_user() {
    let bot = Author::Bot(Id::new());
    let user = Author::User(Id::new());
    assert!(
        EventKind::ChatCompacted
            .validate_author(bot, Some(Id::new()))
            .is_ok()
    );
    assert!(EventKind::ChatCompacted.validate_author(bot, None).is_err());
    assert!(
        EventKind::ChatCompacted
            .validate_author(user, Some(Id::new()))
            .is_err()
    );
}

#[test]
fn memory_events_take_their_authors() {
    let bot = Author::Bot(Id::new());
    let user = Author::User(Id::new());
    let acting = Id::new();

    // A write is the Bot's record operation, acting for a User.
    assert!(
        EventKind::MemoryAdded
            .validate_author(bot, Some(acting))
            .is_ok()
    );
    assert!(EventKind::MemoryAdded.validate_author(bot, None).is_err());
    assert!(
        EventKind::MemoryAdded
            .validate_author(user, Some(acting))
            .is_err()
    );
    // An answer is the Bot's record operation too, acting for a User.
    assert!(
        EventKind::MemoryAnswered
            .validate_author(bot, Some(acting))
            .is_ok()
    );
    assert!(
        EventKind::MemoryAnswered
            .validate_author(bot, None)
            .is_err()
    );
    assert!(
        EventKind::MemoryAnswered
            .validate_author(user, Some(acting))
            .is_err()
    );

    // A removal is the removing User's, or the Bot's when it removes a
    // note for that User.
    assert!(EventKind::MemoryRemoved.validate_author(user, None).is_ok());
    assert!(
        EventKind::MemoryRemoved
            .validate_author(user, Some(acting))
            .is_err(),
        "a User removal's acting User is the User"
    );
    let removing = Author::User(acting);
    assert!(
        EventKind::MemoryRemoved
            .validate_author(removing, Some(acting))
            .is_ok()
    );
    assert!(
        EventKind::MemoryRemoved
            .validate_author(bot, Some(acting))
            .is_ok()
    );
    assert!(EventKind::MemoryRemoved.validate_author(bot, None).is_err());
}

#[test]
fn an_older_provider_event_keeps_its_legacy_thinking_levels() {
    use crate::surface::ThinkingLevel;

    let provider = Id::new();
    let model = Id::new();
    let models = serde_json::json!([{
        "id": model,
        "name": "legacy",
        "context_limit": 1000,
        "max_output": 100,
        "reads_images": false,
        "thinks": true,
        "thinking_levels": ["low", "high"],
    }]);

    // A Provider event written before a Model carried a mapping still
    // decodes; the level list is the only thinking information it has.
    let data = serde_json::json!({
        "provider": provider,
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9000/v1",
        "models": models.clone(),
    });
    let EventData::ProviderAdded(added) = EventKind::ProviderAdded.decode(&data).unwrap() else {
        panic!("the event decodes as ProviderAdded");
    };
    assert_eq!(added.models[0].thinking, None);
    assert_eq!(
        added.models[0].thinking_levels,
        vec![ThinkingLevel::Low, ThinkingLevel::High]
    );

    let data = serde_json::json!({
        "provider": provider,
        "models": models,
    });
    let EventData::ProviderModelsUpdated(updated) =
        EventKind::ProviderModelsUpdated.decode(&data).unwrap()
    else {
        panic!("the event decodes as ProviderModelsUpdated");
    };
    assert_eq!(updated.models[0].thinking, None);
    assert_eq!(
        updated.models[0].thinking_levels,
        vec![ThinkingLevel::Low, ThinkingLevel::High]
    );
}
fn vault_requested() -> VaultRequested {
    VaultRequested {
        request: Id::new(),
        run: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        step: 1,
        index: 0,
        call: "call-1-0".to_owned(),
        kind: VaultKind::Secret,
        name: "site-api-key".to_owned(),
        label: "Site API key".to_owned(),
        purpose: "Call the site's API".to_owned(),
        replace: None,
        expires_at: None,
        template: None,
        schema: None,
        defaults: None,
        ephemeral_only: false,
    }
}

fn vault_saved() -> VaultSaved {
    VaultSaved {
        entry: Id::new(),
        owner: Id::new(),
        kind: VaultKind::Secret,
        name: "site-api-key".to_owned(),
        label: "Site API key".to_owned(),
        hint: "For the site's API".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(Id::new()),
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
    }
}

fn vault_updated() -> VaultUpdated {
    VaultUpdated {
        entry: Id::new(),
        owner: Id::new(),
        label: "Site API key".to_owned(),
        hint: "For the site's API".to_owned(),
        bots: VaultBots::All,
        value_replaced: false,
        sealed: None,
        values: None,
    }
}

#[test]
fn vault_events_round_trip() {
    let mut requested = vault_requested();
    requested.replace = Some(Id::new());
    assert_eq!(
        EventKind::VaultRequested
            .decode(&serde_json::to_value(&requested).unwrap())
            .unwrap(),
        EventData::VaultRequested(requested.clone())
    );

    let bot = Id::new();
    let mut saved = vault_saved();
    saved.bots = VaultBots::Chosen(vec![bot]);
    saved.request = Some(Id::new());
    saved.replaced = Some(Id::new());
    assert_eq!(
        EventKind::VaultSaved
            .decode(&serde_json::to_value(&saved).unwrap())
            .unwrap(),
        EventData::VaultSaved(saved.clone())
    );
    // A Save names the sealed generation it activates; a record written
    // before generations existed names none and has no imported value.
    assert_eq!(
        serde_json::to_value(&saved).unwrap()["sealed"],
        serde_json::to_value(saved.sealed.unwrap()).unwrap()
    );
    let mut legacy = serde_json::to_value(&saved).unwrap();
    legacy.as_object_mut().unwrap().remove("sealed");
    let EventData::VaultSaved(legacy) = EventKind::VaultSaved.decode(&legacy).unwrap() else {
        panic!("a saved entry decodes to its data");
    };
    let mut expected = saved.clone();
    expected.sealed = None;
    assert_eq!(legacy, expected);
    // A Bot list is `all` or a list of ids, which the client reads the same
    // way the record spells it.
    assert_eq!(
        serde_json::to_value(VaultBots::All).unwrap(),
        serde_json::json!("all")
    );
    assert_eq!(
        serde_json::to_value(&saved.bots).unwrap(),
        serde_json::json!({"chosen": [bot]})
    );

    let answered = VaultAnswered {
        run: Id::new(),
        step: 2,
        call: "call-2-0".to_owned(),
        answer: "Saved the Vault entry \"site-api-key\".".to_owned(),
    };
    assert_eq!(
        EventKind::VaultAnswered
            .decode(&serde_json::to_value(&answered).unwrap())
            .unwrap(),
        EventData::VaultAnswered(answered.clone())
    );

    let declined = VaultDeclined {
        request: Id::new(),
        run: Id::new(),
        user: Id::new(),
    };
    assert_eq!(
        EventKind::VaultDeclined
            .decode(&serde_json::to_value(&declined).unwrap())
            .unwrap(),
        EventData::VaultDeclined(declined.clone())
    );

    let removed = VaultRemoved { entry: Id::new() };
    assert_eq!(
        EventKind::VaultRemoved
            .decode(&serde_json::to_value(&removed).unwrap())
            .unwrap(),
        EventData::VaultRemoved(removed.clone())
    );

    let used = VaultUsed {
        entry: Id::new(),
        bot: Id::new(),
        computer: Id::new(),
    };
    assert_eq!(
        EventKind::VaultUsed
            .decode(&serde_json::to_value(&used).unwrap())
            .unwrap(),
        EventData::VaultUsed(used.clone())
    );

    // A metadata edit names no bytes, so it names no generation and the
    // wire spells none.
    let mut updated = vault_updated();
    updated.bots = VaultBots::Chosen(vec![bot]);
    assert_eq!(
        EventKind::VaultUpdated
            .decode(&serde_json::to_value(&updated).unwrap())
            .unwrap(),
        EventData::VaultUpdated(updated.clone())
    );
    assert!(
        !serde_json::to_value(&updated)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("sealed"),
        "a metadata edit names no generation"
    );

    // A replacement names the generation the record makes active.
    let mut replaced = vault_updated();
    replaced.bots = VaultBots::Chosen(vec![bot]);
    replaced.value_replaced = true;
    replaced.sealed = Some(Id::new());
    assert_eq!(
        EventKind::VaultUpdated
            .decode(&serde_json::to_value(&replaced).unwrap())
            .unwrap(),
        EventData::VaultUpdated(replaced.clone())
    );
    assert!(
        serde_json::to_value(&replaced)
            .unwrap()
            .get("sealed")
            .is_some(),
        "a replacement spells its generation"
    );
}

#[test]
fn a_vault_event_carries_exactly_its_fields() {
    let events = [
        (
            EventKind::VaultRequested,
            serde_json::to_value(vault_requested()).unwrap(),
        ),
        (
            EventKind::VaultSaved,
            serde_json::to_value(vault_saved()).unwrap(),
        ),
        (
            EventKind::VaultAnswered,
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1-0",
                "answer": "{}",
            }),
        ),
        (
            EventKind::VaultDeclined,
            serde_json::json!({"request": Id::new(), "run": Id::new(), "user": Id::new()}),
        ),
        (
            EventKind::VaultRemoved,
            serde_json::json!({"entry": Id::new()}),
        ),
        (
            EventKind::VaultUsed,
            serde_json::json!({
                "entry": Id::new(),
                "bot": Id::new(),
                "computer": Id::new(),
            }),
        ),
        (
            EventKind::VaultUpdated,
            serde_json::to_value(vault_updated()).unwrap(),
        ),
    ];
    for (kind, mut value) in events {
        // The value is sealed in the Space's store: no Vault event may
        // carry it, and a field the record does not know is refused.
        value["value"] = serde_json::json!("sk-live-never-in-the-record");
        assert!(kind.decode(&value).is_err(), "{kind:?} carries its fields");
    }
}

#[test]
fn a_vault_event_is_validated_where_it_decodes() {
    let requested = serde_json::to_value(vault_requested()).unwrap();
    for (field, refused) in [
        ("kind", serde_json::json!("login")),
        ("name", serde_json::json!("Site API key")),
        ("label", serde_json::json!("")),
        ("purpose", serde_json::json!("\n")),
        ("step", serde_json::json!(0)),
        ("call", serde_json::json!("   ")),
    ] {
        let mut value = requested.clone();
        value[field] = refused;
        assert!(
            EventKind::VaultRequested.decode(&value).is_err(),
            "{field} is checked"
        );
    }

    let saved = serde_json::to_value(vault_saved()).unwrap();
    let repeated_bot = Id::new();
    for (field, refused) in [
        ("kind", serde_json::json!("card")),
        ("name", serde_json::json!("api_key")),
        ("label", serde_json::json!(" ")),
        ("hint", serde_json::json!("")),
        (
            "bots",
            serde_json::json!({"chosen": [repeated_bot, repeated_bot]}),
        ),
    ] {
        let mut value = saved.clone();
        value[field] = refused;
        assert!(
            EventKind::VaultSaved.decode(&value).is_err(),
            "{field} is checked"
        );
    }

    let answered = serde_json::json!({
        "run": Id::new(),
        "step": 1,
        "call": "   ",
        "answer": "{}",
    });
    assert!(EventKind::VaultAnswered.decode(&answered).is_err());

    let updated = serde_json::to_value(vault_updated()).unwrap();
    for (field, refused) in [
        ("label", serde_json::json!("")),
        ("hint", serde_json::json!("two\nlines")),
    ] {
        let mut value = updated.clone();
        value[field] = refused;
        assert!(
            EventKind::VaultUpdated.decode(&value).is_err(),
            "{field} is checked"
        );
    }
    let bot = Id::new();
    let mut duplicate = updated;
    duplicate["bots"] = serde_json::json!({"chosen": [bot, bot]});
    assert!(EventKind::VaultUpdated.decode(&duplicate).is_err());

    // A replacement names the generation it makes active, and a metadata
    // edit names no bytes, so neither may disagree with its flag.
    let metadata = serde_json::to_value(vault_updated()).unwrap();
    let mut replacement = metadata.clone();
    replacement["value_replaced"] = serde_json::json!(true);
    assert!(
        EventKind::VaultUpdated.decode(&replacement).is_err(),
        "a replacement names its sealed generation"
    );
    let mut named = metadata;
    named["sealed"] = serde_json::json!(Id::new());
    assert!(
        EventKind::VaultUpdated.decode(&named).is_err(),
        "a metadata edit names no sealed generation"
    );
}

#[test]
fn vault_events_take_their_authors() {
    let bot = Author::Bot(Id::new());
    let user = Author::User(Id::new());
    let acting = Id::new();

    // A request, an answer, and a use are the Bot's record operations,
    // acting for a User.
    for kind in [
        EventKind::VaultRequested,
        EventKind::VaultAnswered,
        EventKind::VaultUsed,
    ] {
        assert!(kind.validate_author(bot, Some(acting)).is_ok(), "{kind:?}");
        assert!(kind.validate_author(bot, None).is_err(), "{kind:?}");
        assert!(
            kind.validate_author(user, Some(acting)).is_err(),
            "{kind:?}"
        );
    }
    // Saving and declining are the acting User's answers.
    for kind in [EventKind::VaultSaved, EventKind::VaultDeclined] {
        assert!(kind.validate_author(user, Some(acting)).is_ok(), "{kind:?}");
        assert!(kind.validate_author(user, None).is_err(), "{kind:?}");
        assert!(kind.validate_author(bot, Some(acting)).is_err(), "{kind:?}");
    }

    // A removal is the removing User's, or the Bot's when it removes one
    // for that User.
    assert!(EventKind::VaultRemoved.validate_author(user, None).is_ok());
    let removing = Author::User(acting);
    assert!(
        EventKind::VaultRemoved
            .validate_author(removing, Some(acting))
            .is_ok()
    );
    assert!(
        EventKind::VaultRemoved
            .validate_author(user, Some(acting))
            .is_err(),
        "a User removal's acting User is the User"
    );
    assert!(
        EventKind::VaultRemoved
            .validate_author(bot, Some(acting))
            .is_ok()
    );
    assert!(EventKind::VaultRemoved.validate_author(bot, None).is_err());

    // An update is the User's own change to an entry they own.
    assert!(EventKind::VaultUpdated.validate_author(user, None).is_ok());
    let updating = Author::User(acting);
    assert!(
        EventKind::VaultUpdated
            .validate_author(updating, Some(acting))
            .is_ok()
    );
    assert!(
        EventKind::VaultUpdated
            .validate_author(user, Some(acting))
            .is_err(),
        "an update's acting User is the User"
    );
    assert!(
        EventKind::VaultUpdated
            .validate_author(bot, Some(acting))
            .is_err()
    );
    assert!(EventKind::VaultUpdated.validate_author(bot, None).is_err());
}

#[test]
fn question_input_enforces_its_character_and_option_bounds() {
    let valid = QuestionInput {
        text: "Which environment?".to_owned(),
        options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
        detail: Some("Pick the one this run should change.".to_owned()),
    };
    assert!(valid.validate().is_ok());
    for invalid in [
        QuestionInput {
            text: String::new(),
            options: None,
            detail: None,
        },
        QuestionInput {
            text: "x".repeat(2001),
            options: None,
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some(vec!["only one".to_owned()]),
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some((0..7).map(|_| "option".to_owned()).collect()),
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some(vec!["x".repeat(81), "ok".to_owned()]),
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: None,
            detail: Some("x".repeat(4001)),
        },
    ] {
        assert!(invalid.validate().is_err());
    }
    let boundary = QuestionInput {
        text: "x".repeat(2000),
        options: Some(vec!["x".repeat(80); 6]),
        detail: Some("x".repeat(4000)),
    };
    assert!(boundary.validate().is_ok());
}

#[test]
fn question_events_round_trip_and_take_their_authors() {
    let requested = QuestionRequested {
        question: Id::new(),
        message: Id::new(),
        run: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        step: 1,
        index: 0,
        call: "call-1-0".to_owned(),
        input: QuestionInput {
            text: "Continue?".to_owned(),
            options: Some(vec!["Yes".to_owned(), "No".to_owned()]),
            detail: None,
        },
        expires_at: Some(Timestamp::from_microseconds(1_764_112_704_123_456).unwrap()),
    };
    let value = serde_json::to_value(&requested).unwrap();
    assert_eq!(
        EventKind::QuestionRequested.decode(&value).unwrap(),
        EventData::QuestionRequested(requested.clone())
    );
    let decided = QuestionDecided {
        question: requested.question,
        run: requested.run,
        user: requested.acting,
        message: Some(Id::new()),
        decision: QuestionDecision::Answered {
            text: "Yes".to_owned(),
            option: Some(0),
        },
    };
    assert_eq!(
        EventKind::QuestionDecided
            .decode(&serde_json::to_value(&decided).unwrap())
            .unwrap(),
        EventData::QuestionDecided(decided)
    );
    assert!(
        serde_json::from_value::<QuestionDecision>(serde_json::json!({
            "kind": "answered",
            "text": "Yes",
            "extra": true,
        }))
        .is_err()
    );
    let bot = Author::Bot(requested.bot);
    let user = Author::User(requested.acting);
    for kind in [EventKind::QuestionRequested, EventKind::QuestionExpired] {
        assert!(kind.validate_author(bot, Some(requested.acting)).is_ok());
        assert!(kind.validate_author(bot, None).is_err());
        assert!(kind.validate_author(user, Some(requested.acting)).is_err());
    }
    assert!(
        EventKind::QuestionDecided
            .validate_author(user, Some(requested.acting))
            .is_ok()
    );
    assert!(
        EventKind::QuestionDecided
            .validate_author(bot, Some(requested.acting))
            .is_err()
    );
    for kind in [
        EventKind::QuestionRequested,
        EventKind::QuestionDecided,
        EventKind::QuestionExpired,
    ] {
        assert_eq!(kind.class(), EventClass::Presentation);
        assert_eq!(
            crate::surface::event_capability(kind),
            Some(crate::surface::QUESTION_CAPABILITY)
        );
    }
}

#[test]
fn a_canvas_save_is_an_authority_event_a_user_or_acting_bot_writes() {
    let group = Id::new();
    let payload = serde_json::json!({"group": group, "revision": 1, "content": "## Notes"});

    assert_eq!(
        EventKind::GroupCanvasSaved.as_str(),
        "neha.group.canvas_saved"
    );
    assert_eq!(EventKind::GroupCanvasSaved.class(), EventClass::Authority);
    let EventData::GroupCanvasSaved(data) = EventKind::GroupCanvasSaved.decode(&payload).unwrap()
    else {
        panic!("a Canvas save decodes to its data");
    };
    assert_eq!(
        data,
        GroupCanvasSaved {
            group,
            revision: 1,
            content: "## Notes".to_owned(),
        }
    );

    // A person's command writes the User alone; a Group Bot's tool writes the
    // Bot on the acting User's behalf.
    let user = Author::User(Id::new());
    let bot = Author::Bot(Id::new());
    assert!(
        EventKind::GroupCanvasSaved
            .validate_author(user, None)
            .is_ok()
    );
    assert!(
        EventKind::GroupCanvasSaved
            .validate_author(bot, Some(Id::new()))
            .is_ok()
    );
    assert!(
        EventKind::GroupCanvasSaved
            .validate_author(user, Some(Id::new()))
            .is_err()
    );
    assert!(
        EventKind::GroupCanvasSaved
            .validate_author(bot, None)
            .is_err()
    );

    for invalid in [
        serde_json::json!({"group": group, "revision": 0, "content": "notes"}),
        serde_json::json!({
            "group": group,
            "revision": 1,
            "content": "x".repeat(MAX_GROUP_CANVAS_BYTES + 1),
        }),
        serde_json::json!({"group": group, "revision": 1, "content": "a\0b"}),
        serde_json::json!({"group": group, "revision": 1, "content": "notes", "extra": 1}),
    ] {
        assert!(
            EventKind::GroupCanvasSaved.decode(&invalid).is_err(),
            "a record refuses {invalid}"
        );
    }
}

#[test]
fn a_schema_shaped_vault_entry_needs_version_two() {
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec::text("host", "Host"),
            VaultFieldSpec::secret_text("password", "Password"),
        ],
        vec!["host".to_owned(), "password".to_owned()],
    );
    let saved = serde_json::to_value(VaultSaved {
        entry: Id::new(),
        owner: Id::new(),
        kind: VaultKind::Secret,
        name: "prod-db".to_owned(),
        label: "Production database".to_owned(),
        hint: "Read the replica".to_owned(),
        bots: VaultBots::Chosen(Vec::new()),
        request: None,
        replaced: None,
        sealed: Some(Id::new()),
        template: Some(VaultTemplate::Custom),
        schema: Some(Box::new(schema.clone())),
        values: Some(std::collections::BTreeMap::from([(
            "host".to_owned(),
            serde_json::json!("db.test"),
        )])),
        ephemeral_run: None,
    })
    .unwrap();

    assert!(matches!(
        EventKind::VaultSaved.check_version(1, &saved),
        Err(EventDataError::Data(_))
    ));
    assert!(EventKind::VaultSaved.check_version(2, &saved).is_ok());
    let EventData::VaultSaved(decoded) = EventKind::VaultSaved
        .decode(&saved)
        .expect("a version two save decodes")
    else {
        panic!("the save decodes as a save");
    };
    assert_eq!(decoded.schema.as_deref(), Some(&schema));
    assert_eq!(decoded.template, Some(VaultTemplate::Custom));
}

#[test]
fn a_saved_vault_entry_with_an_empty_required_string_still_replays() {
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec::text("host", "Host"),
            VaultFieldSpec::secret_text("password", "Password"),
        ],
        vec!["host".to_owned(), "password".to_owned()],
    );
    let values = std::collections::BTreeMap::from([("host".to_owned(), serde_json::json!(""))]);
    assert!(
        schema.check_public_save(&values).is_err(),
        "a command write refuses an empty required string"
    );
    assert_eq!(
        schema.check_public_save_legacy(&values),
        Ok(()),
        "a record written before that rule decodes"
    );

    let saved = serde_json::to_value(VaultSaved {
        entry: Id::new(),
        owner: Id::new(),
        kind: VaultKind::Secret,
        name: "prod-db".to_owned(),
        label: "Production database".to_owned(),
        hint: "Read the replica".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(Id::new()),
        template: Some(VaultTemplate::Custom),
        schema: Some(Box::new(schema)),
        values: Some(values),
        ephemeral_run: None,
    })
    .unwrap();

    assert!(EventKind::VaultSaved.check_version(2, &saved).is_ok());
    let EventData::VaultSaved(decoded) = EventKind::VaultSaved
        .decode(&saved)
        .expect("a version two save with an empty required string decodes")
    else {
        panic!("a saved entry decodes to its data");
    };
    assert_eq!(
        decoded
            .values
            .as_ref()
            .and_then(|values| values.get("host")),
        Some(&serde_json::json!(""))
    );
}

#[test]
fn a_saved_vault_entry_without_a_secret_field_decodes() {
    // A schema of public fields only is a valid entry; replaying its save must
    // not fall back to the rule that every schema declares a secret.
    let schema = VaultSchema::new(vec![VaultFieldSpec::text("notes", "Notes")], Vec::new());
    let values = std::collections::BTreeMap::from([(
        "notes".to_owned(),
        serde_json::json!("Met at the conference."),
    )]);
    let saved = serde_json::to_value(VaultSaved {
        entry: Id::new(),
        owner: Id::new(),
        kind: VaultKind::Secret,
        name: "ada-contact".to_owned(),
        label: "Ada's contact".to_owned(),
        hint: "Reach Ada.".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(Id::new()),
        template: Some(VaultTemplate::Custom),
        schema: Some(Box::new(schema)),
        values: Some(values),
        ephemeral_run: None,
    })
    .unwrap();

    assert!(EventKind::VaultSaved.check_version(2, &saved).is_ok());
    let EventData::VaultSaved(decoded) = EventKind::VaultSaved
        .decode(&saved)
        .expect("a version two save without a secret decodes")
    else {
        panic!("a saved entry decodes to its data");
    };
    assert_eq!(
        decoded
            .values
            .as_ref()
            .and_then(|values| values.get("notes")),
        Some(&serde_json::json!("Met at the conference."))
    );
}

#[test]
fn a_granted_vault_request_round_trips() {
    let granted = VaultRequestGranted {
        request: Id::new(),
        run: Id::new(),
        entry: Id::new(),
        bot: Id::new(),
        persistent: true,
    };
    let value = serde_json::to_value(&granted).unwrap();
    assert_eq!(
        EventKind::VaultRequestGranted
            .decode(&value)
            .expect("a grant decodes"),
        EventData::VaultRequestGranted(granted.clone())
    );
    assert_eq!(
        EventKind::VaultRequestGranted.class(),
        EventClass::Presentation
    );
    assert!(
        EventKind::VaultRequestGranted
            .validate_author(Author::User(Id::new()), Some(Id::new()))
            .is_ok()
    );
    assert!(
        EventKind::VaultRequestGranted
            .validate_author(Author::Bot(Id::new()), Some(Id::new()))
            .is_err()
    );
}

#[test]
fn a_projected_builtin_request_carrying_its_schema_decodes() {
    // A schema-aware projection fills the resolved shape beside the template.
    // The event decoder accepts the pair when it names the template's own
    // fields, so a strict client reads the projected event.
    let mut requested = vault_requested();
    requested.template = Some(VaultTemplate::Ssh);
    requested.schema = Some(Box::new(VaultSchema::ssh()));
    let value = serde_json::to_value(&requested).unwrap();
    let EventData::VaultRequested(decoded) = EventKind::VaultRequested
        .decode(&value)
        .expect("the projected request decodes")
    else {
        panic!("the request decodes as a request");
    };
    assert_eq!(decoded.schema.as_deref(), Some(&VaultSchema::ssh()));

    // A different shape is still refused.
    let mut other = requested;
    other.template = Some(VaultTemplate::Ssh);
    other.schema = Some(Box::new(VaultSchema::login()));
    let value = serde_json::to_value(&other).unwrap();
    assert!(EventKind::VaultRequested.decode(&value).is_err());
}

#[test]
fn a_v1_vault_requested_rejects_ephemeral_only() {
    let mut requested = vault_requested();
    requested.ephemeral_only = true;
    let value = serde_json::to_value(&requested).unwrap();
    assert!(
        EventKind::VaultRequested.check_version(1, &value).is_err(),
        "ephemeral_only requires VaultRequested v2"
    );
    assert!(EventKind::VaultRequested.check_version(2, &value).is_ok());
}
