use super::{
    APP_CARD_KIND, APP_CARD_PERMISSION_CLIPBOARD_WRITE, ActionFinished, ActionStatus, Author,
    BotAccess, BotUpdated, CardData, ComputerKind, ComputerSharing, ComputerUpdatePolicy,
    ComputerUpdated, ControlAnswer, EventData, EventDataError, EventDraft, EventKind, FileAdded,
    FileError, GroupCanvasSaved, Handoff, MAX_APP_CONTEXT_ENTRY_BYTES, MAX_CARD_CSP_BYTES,
    MAX_CARD_PERMISSIONS, MAX_CARD_VALUE_BYTES, MAX_CONTROL_REQUEST_TEXT_BYTES,
    MAX_DESCRIPTION_CHARS, MAX_GROUP_CANVAS_BYTES, MAX_HANDOFF_HOPS, MAX_INSTRUCTIONS_BYTES,
    MAX_MESSAGE_FILES, MAX_PLAN_ENTRIES, MAX_PLAN_NOTE_CHARS, MAX_PLAN_TITLE_BYTES,
    MAX_PLUGIN_SKIPPED_LINE_BYTES, MAX_PLUGIN_SKIPPED_LINES, MAX_PLUGIN_SOURCE_IDENTITY_BYTES,
    MAX_RESUME_INSTRUCTION_BYTES, MemoryAdded, MessageAdded, MessageSourceChannel, PAGE_CARD_KIND,
    PlanEntry, PlanState, PluginInstalled, PluginReported, QUESTION_CARD_KIND, QuestionAnswer,
    QuestionDecision, QuestionInput, RetiredField, RunAccess, RunResumeReason, RunResumed, RunStep,
    RunWaitReason, RunWaiting, ScreenGeometry, SkillAdded, SkillFile, SkillLibrary, SkillScript,
    SkillUpdated, SkippedCall, SpaceReviewModel, TaskState, VaultRequested, VaultSaved,
    VaultUpdated,
};
use crate::event::EventClass;
use crate::file::MAX_FILE_BYTES;
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use crate::record::canonical_message_files;
use crate::vault::{VaultBots, VaultFieldSpec, VaultKind, VaultSchema, VaultTemplate};
use serde_json::json;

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
fn plugin_mcp_outgoing_drafts_require_version_two_and_validate() {
    let author = Author::User(Id::new());
    let data = serde_json::json!({
        "plugin": Id::new(),
        "name": "fastmail",
        "version": "1.0.1",
        "digest": "a".repeat(64),
        "source": "builtin://official",
        "servers": [],
        "skills": [],
        "mcp_outgoing_drafts": {
            "send_email": {
                "source": "fastmail",
                "kind": "email",
                "keys": {"to": "to", "subject": "subject", "body": "body"}
            }
        }
    });
    assert!(matches!(
        EventDraft::new(EventKind::PluginInstalled, author, data.clone()).validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(EventKind::PluginInstalled, author, data.clone())
            .at_version(2)
            .validate()
            .is_ok()
    );
    assert!(
        EventDraft::new(EventKind::PluginUpdated, author, data.clone())
            .at_version(2)
            .validate()
            .is_ok()
    );
    let forced = serde_json::json!({
        "plugin": Id::new(),
        "name": "fastmail",
        "digest": "a".repeat(64),
        "source": "builtin://official",
        "servers": [],
        "skills": [],
        "mcp_outgoing_drafts_forced": true
    });
    assert!(matches!(
        EventDraft::new(EventKind::PluginUpdated, author, forced.clone()).validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(EventKind::PluginUpdated, author, forced)
            .at_version(2)
            .validate()
            .is_ok()
    );
    let mut invalid = data;
    invalid["mcp_outgoing_drafts"]["send_email"] = serde_json::json!({"source": "fastmail"});
    assert!(matches!(
        EventDraft::new(EventKind::PluginInstalled, author, invalid)
            .at_version(2)
            .validate(),
        Err(EventDataError::Data(_))
    ));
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
    assert_eq!(EventKind::SkillAdded.supported_version(), 3);
    assert_eq!(EventKind::SkillUpdated.supported_version(), 3);
    assert_eq!(EventKind::PluginUpdated.supported_version(), 2);
    assert_eq!(EventKind::PluginInstalled.supported_version(), 2);
    assert_eq!(EventKind::McpServerAdded.supported_version(), 2);
    assert_eq!(EventKind::McpServerUpdated.supported_version(), 3);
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
        EventDraft::new(EventKind::SkillAdded, author, data.clone())
            .at_version(4)
            .validate(),
        Err(EventDataError::Version(4))
    ));
    let mut script_metadata = data;
    script_metadata["scripts"] = serde_json::json!([{
        "name": "mail-send.sh",
        "sha256": "a".repeat(64),
        "external_read": true,
    }]);
    assert!(matches!(
        EventDraft::new(EventKind::SkillAdded, author, script_metadata.clone())
            .at_version(2)
            .validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(EventKind::SkillAdded, author, script_metadata.clone())
            .at_version(3)
            .validate()
            .is_ok()
    );
    assert!(matches!(
        EventDraft::new(EventKind::SkillUpdated, author, script_metadata)
            .at_version(2)
            .validate(),
        Err(EventDataError::Data(_))
    ));
    let read_only_metadata = serde_json::json!({
        "skill": Id::new(),
        "library": "space",
        "name": "weekly-report",
        "description": "Write the weekly report.",
        "body": "Collect and summarize.",
        "scripts": [{
            "name": "mail-read.sh",
            "sha256": "a".repeat(64),
            "read_only": true,
        }],
    });
    assert!(matches!(
        EventDraft::new(EventKind::SkillAdded, author, read_only_metadata.clone())
            .at_version(2)
            .validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(EventKind::SkillAdded, author, read_only_metadata.clone())
            .at_version(3)
            .validate()
            .is_ok()
    );
    assert!(matches!(
        EventDraft::new(EventKind::SkillUpdated, author, read_only_metadata)
            .at_version(2)
            .validate(),
        Err(EventDataError::Data(_))
    ));
}

#[test]
fn a_bot_mcp_credential_update_requires_version_three() {
    let by = Id::new();
    let author = Author::User(by);
    let bot = Id::new();
    let with_bot = serde_json::json!({
        "server": Id::new(),
        "url": null,
        "credential": true,
        "by": by,
        "scope": "space",
        "bot": bot,
    });
    assert_eq!(EventKind::McpServerUpdated.supported_version(), 3);
    assert!(matches!(
        EventKind::McpServerUpdated.check_version(1, &with_bot),
        Err(EventDataError::Version(3))
    ));
    assert!(matches!(
        EventKind::McpServerUpdated.check_version(2, &with_bot),
        Err(EventDataError::Version(3))
    ));
    assert!(
        EventKind::McpServerUpdated
            .check_version(3, &with_bot)
            .is_ok()
    );
    assert!(matches!(
        EventDraft::new(EventKind::McpServerUpdated, author, with_bot.clone()).validate(),
        Err(EventDataError::Version(3))
    ));
    assert!(matches!(
        EventDraft::new(EventKind::McpServerUpdated, author, with_bot.clone())
            .at_version(2)
            .validate(),
        Err(EventDataError::Version(3))
    ));
    assert!(
        EventDraft::new(EventKind::McpServerUpdated, author, with_bot.clone())
            .at_version(3)
            .validate()
            .is_ok()
    );
    assert!(matches!(
        EventDraft::new(EventKind::McpServerUpdated, author, with_bot)
            .at_version(4)
            .validate(),
        Err(EventDataError::Version(4))
    ));

    // A historical update without a Bot stays valid at every version.
    let plain = serde_json::json!({
        "server": Id::new(),
        "url": null,
        "credential": false,
        "by": by,
        "scope": "space",
    });
    for version in 1..=3 {
        assert!(
            EventKind::McpServerUpdated
                .check_version(version, &plain)
                .is_ok(),
            "a server update without a Bot stays valid at version {version}"
        );
    }
    let mut null_bot = plain;
    null_bot["bot"] = serde_json::Value::Null;
    assert!(
        EventKind::McpServerUpdated
            .check_version(1, &null_bot)
            .is_ok(),
        "a null Bot field is no Bot marker"
    );
}

#[test]
fn read_only_is_not_preserved_as_a_script_safety_gate() {
    let previous = SkillScript {
        name: "mail-read.sh".to_owned(),
        sha256: "a".repeat(64),
        external_read: true,
        always_ask: false,
        read_only: true,
        outgoing_draft: None,
    };
    let mut incoming = vec![SkillScript {
        name: "mail-read.sh".to_owned(),
        sha256: "a".repeat(64),
        external_read: false,
        always_ask: false,
        read_only: false,
        outgoing_draft: None,
    }];

    super::preserve_script_safety_metadata(&[previous], &mut incoming);

    assert!(
        incoming[0].external_read,
        "the external-read gate is preserved"
    );
    assert!(
        !incoming[0].read_only,
        "removing readOnly takes effect on unchanged script bytes"
    );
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
fn an_automation_workdays_trigger_requires_event_version_two() {
    assert_eq!(EventKind::AutomationAdded.supported_version(), 3);
    assert_eq!(EventKind::AutomationUpdated.supported_version(), 3);
    assert_eq!(EventKind::AutomationRemoved.supported_version(), 1);

    let author = Author::Bot(Id::new());
    let acting = Id::new();
    let workdays = serde_json::json!({
        "kind": "schedule",
        "workdays": {"calendar": "CN", "time": "07:30"}
    });
    let added = serde_json::json!({
        "work": Id::new(),
        "bot": Id::new(),
        "conversation": Id::new(),
        "creator": Id::new(),
        "name": "Morning",
        "trigger": workdays.clone(),
        "prompt": "Prepare the lesson.",
        "time_zone": "UTC",
    });
    assert!(matches!(
        EventKind::AutomationAdded.check_version(1, &added),
        Err(EventDataError::Data(_))
    ));
    EventKind::AutomationAdded
        .check_version(2, &added)
        .expect("a workdays AutomationAdded is valid at version 2");
    let updated = serde_json::json!({"work": Id::new(), "trigger": workdays.clone()});
    assert!(matches!(
        EventDraft::new(EventKind::AutomationUpdated, author, updated.clone())
            .acting(acting)
            .validate(),
        Err(EventDataError::Data(_))
    ));
    assert!(
        EventDraft::new(EventKind::AutomationUpdated, author, updated)
            .acting(acting)
            .at_version(2)
            .validate()
            .is_ok()
    );
    // Payloads without a workdays trigger stay valid at the base version.
    assert!(
        EventDraft::new(
            EventKind::AutomationUpdated,
            author,
            serde_json::json!({"work": Id::new(), "paused": true}),
        )
        .acting(acting)
        .validate()
        .is_ok()
    );
}

#[test]
fn an_automation_webhook_trigger_requires_event_version_three() {
    let author = Author::Bot(Id::new());
    let acting = Id::new();
    let webhook = serde_json::json!({"kind": "webhook", "auth_mode": "standard_webhooks"});
    let added = serde_json::json!({
        "work": Id::new(),
        "bot": Id::new(),
        "conversation": Id::new(),
        "creator": Id::new(),
        "name": "External event",
        "trigger": webhook.clone(),
        "prompt": "Summarize the event.",
        "time_zone": "UTC",
    });
    assert!(matches!(
        EventKind::AutomationAdded.check_version(2, &added),
        Err(EventDataError::Data(_))
    ));
    EventKind::AutomationAdded
        .check_version(3, &added)
        .expect("a webhook AutomationAdded is valid at version 3");
    let updated = serde_json::json!({"work": Id::new(), "trigger": webhook});
    assert!(
        EventDraft::new(EventKind::AutomationUpdated, author, updated.clone())
            .acting(acting)
            .validate()
            .is_err()
    );
    assert!(
        EventDraft::new(EventKind::AutomationUpdated, author, updated)
            .acting(acting)
            .at_version(3)
            .validate()
            .is_ok()
    );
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
        (EventKind::AutomationStopped, "neha.automation.stopped"),
        (EventKind::NotificationMuted, "neha.notification.muted"),
        (EventKind::SummonAdded, "neha.summon.added"),
        (EventKind::SummonDismissed, "neha.summon.dismissed"),
        (EventKind::UserPrimaryBotSet, "neha.user.primary_bot_set"),
        (
            EventKind::ApprovalExceptionAdded,
            "neha.approval_exception.added",
        ),
        (
            EventKind::ApprovalExceptionRemoved,
            "neha.approval_exception.removed",
        ),
        (
            EventKind::ApprovalExceptionToggled,
            "neha.approval_exception.toggled",
        ),
        (EventKind::SpaceReviewModel, "neha.space.review_model"),
        (EventKind::GroupCanvasSaved, "neha.group.canvas_saved"),
        (EventKind::ThreadArchived, "neha.thread.archived"),
        (EventKind::GroupUpdated, "neha.group.updated"),
        (EventKind::ProviderUpdated, "neha.provider.updated"),
        (
            EventKind::ComputerAppGrantSet,
            "neha.computer.app_grant_set",
        ),
        (
            EventKind::ComputerAppGrantRevoked,
            "neha.computer.app_grant_revoked",
        ),
        (
            EventKind::ComputerAppForegroundPolicySet,
            "neha.computer.foreground_policy_set",
        ),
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
fn computer_app_policy_events_are_owner_authored_authority() {
    use super::{
        ComputerAppForegroundPolicySet, ComputerAppGrantRevoked, ComputerAppGrantSet,
        MAX_APP_ID_CHARS, MAX_APP_NAME_CHARS,
    };
    use serde_json::json;

    for kind in [
        EventKind::ComputerAppGrantSet,
        EventKind::ComputerAppGrantRevoked,
        EventKind::ComputerAppForegroundPolicySet,
    ] {
        assert_eq!(kind.class(), EventClass::Authority);
        assert_eq!(kind.supported_version(), 1);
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
    }

    let computer = Id::new();
    let grant = json!({
        "computer": computer,
        "app_id": "com.apple.notes",
        "app_name": "Notes",
        "allow_foreground": false,
    });
    let EventData::ComputerAppGrantSet(set) =
        EventKind::ComputerAppGrantSet.decode(&grant).unwrap()
    else {
        panic!("an app grant decodes to its data");
    };
    assert_eq!(
        set,
        ComputerAppGrantSet {
            computer,
            app_id: "com.apple.notes".to_owned(),
            app_name: "Notes".to_owned(),
            allow_foreground: false,
        }
    );
    assert_eq!(serde_json::to_value(&set).unwrap(), grant);

    let revoke = json!({"computer": computer, "app_id": "com.apple.notes"});
    let EventData::ComputerAppGrantRevoked(revoked) =
        EventKind::ComputerAppGrantRevoked.decode(&revoke).unwrap()
    else {
        panic!("an app grant revoke decodes to its data");
    };
    assert_eq!(
        revoked,
        ComputerAppGrantRevoked {
            computer,
            app_id: "com.apple.notes".to_owned(),
        }
    );

    let policy = json!({"computer": computer, "require_foreground_consent": true});
    let EventData::ComputerAppForegroundPolicySet(set) = EventKind::ComputerAppForegroundPolicySet
        .decode(&policy)
        .unwrap()
    else {
        panic!("a foreground policy decodes to its data");
    };
    assert_eq!(
        set,
        ComputerAppForegroundPolicySet {
            computer,
            require_foreground_consent: true,
        }
    );

    // The owner writes these events as a User, never acting for someone else.
    let author = Author::User(Id::new());
    assert!(
        EventDraft::new(EventKind::ComputerAppGrantSet, author, grant)
            .validate()
            .is_ok()
    );
    assert!(
        EventDraft::new(EventKind::ComputerAppGrantRevoked, author, revoke)
            .validate()
            .is_ok()
    );
    assert!(
        EventDraft::new(EventKind::ComputerAppForegroundPolicySet, author, policy)
            .validate()
            .is_ok()
    );

    // Both fields name an application in bounded text.
    for bad in [
        json!({
            "computer": computer,
            "app_id": " ",
            "app_name": "Notes",
            "allow_foreground": false,
        }),
        json!({
            "computer": computer,
            "app_id": "com.apple.notes",
            "app_name": "",
            "allow_foreground": false,
        }),
        json!({
            "computer": computer,
            "app_id": "a".repeat(MAX_APP_ID_CHARS + 1),
            "app_name": "Notes",
            "allow_foreground": false,
        }),
        json!({
            "computer": computer,
            "app_id": "com.apple.notes",
            "app_name": "n".repeat(MAX_APP_NAME_CHARS + 1),
            "allow_foreground": false,
        }),
        json!({
            "computer": computer,
            "app_id": "com.apple.notes\t",
            "app_name": "Notes",
            "allow_foreground": false,
        }),
    ] {
        assert!(
            EventKind::ComputerAppGrantSet.decode(&bad).is_err(),
            "a grant names one application in bounded text: {bad}"
        );
    }
    for bad in [
        json!({"computer": computer, "app_id": ""}),
        json!({"computer": computer, "app_id": "a".repeat(MAX_APP_ID_CHARS + 1)}),
    ] {
        assert!(
            EventKind::ComputerAppGrantRevoked.decode(&bad).is_err(),
            "a revoke names one bounded application: {bad}"
        );
    }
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
    assert_eq!(
        EventKind::PagePublicLinkEnabled.class(),
        EventClass::Authority
    );
    assert_eq!(
        EventKind::PagePublicLinkRevoked.class(),
        EventClass::Authority
    );
    assert_eq!(EventKind::UserUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::UserTransferred.class(), EventClass::Authority);
    assert_eq!(EventKind::SpaceUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::SpaceQuotasUpdated.class(), EventClass::Authority);
    assert_eq!(EventKind::SpaceLimitsUpdated.class(), EventClass::Authority);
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
    assert_eq!(EventKind::ProviderUpdated.class(), EventClass::Authority);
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
fn approval_exception_events_are_presentation_for_older_readers() {
    // A reader that predates these kinds only knows them as unknown names. The
    // record stores each row's class beside the name; Presentation lets that
    // reader skip the event and read on instead of stopping the record.
    for (kind, wire) in [
        (
            EventKind::ApprovalExceptionAdded,
            "neha.approval_exception.added",
        ),
        (
            EventKind::ApprovalExceptionRemoved,
            "neha.approval_exception.removed",
        ),
        (
            EventKind::ApprovalExceptionToggled,
            "neha.approval_exception.toggled",
        ),
    ] {
        assert_eq!(kind.as_str(), wire);
        assert_eq!(kind.class(), EventClass::Presentation);
        assert_eq!(kind.class().as_str(), "presentation");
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
            external_read: false,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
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
        files: Vec::new(),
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
        source_channel: None,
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
        files: Vec::new(),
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
        source_channel: None,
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
    assert_eq!(queued.locale, None);
}

#[test]
fn a_queued_run_keeps_an_optional_locale_without_changing_old_records() {
    let mut value = serde_json::json!({
        "run": Id::new(),
        "chat": Id::new(),
        "bot": Id::new(),
        "command": Id::new(),
        "message": Id::new(),
    });
    let old = EventKind::RunQueued.decode(&value).unwrap();
    let EventData::RunQueued(old) = old else {
        panic!("the old queued Run still decodes");
    };
    assert_eq!(
        serde_json::to_value(&old).unwrap().get("locale"),
        None,
        "a Run without a locale omits the additive field"
    );

    value["locale"] = serde_json::json!("zh-CN");
    let queued = EventKind::RunQueued.decode(&value).unwrap();
    let EventData::RunQueued(queued) = queued else {
        panic!("a queued Run with a locale decodes");
    };
    assert_eq!(queued.locale.as_deref(), Some("zh-CN"));
    assert_eq!(
        EventKind::RunQueued.decode(&value).unwrap(),
        EventData::RunQueued(queued)
    );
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
            refused_reason: None,
            refused_computer: None,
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
            refused_reason: None,
            refused_computer: None,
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

    let picture = serde_json::json!({"engine": "gummy", "material": "sea_salt"});
    let changed = serde_json::json!({"bot": bot, "picture": picture});
    let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&changed).unwrap() else {
        panic!("bot_update decodes to its data");
    };
    assert_eq!(
        update.picture,
        Some(crate::surface::BotPicture::Gummy {
            material: crate::surface::GummyMaterial::SeaSalt,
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
fn a_file_keeps_the_bounds_a_space_accepts() {
    let digest = "ab".repeat(32);
    let edge_type = format!("text/plain; x={}", "a".repeat(113));
    assert_eq!(edge_type.len(), 127);
    let edge = file(&"a".repeat(255), &edge_type, MAX_FILE_BYTES, &digest);
    assert_eq!(edge.validate(), Ok(()));

    for media_type in [
        "text/plain",
        "text/plain; charset=utf-8",
        "application/pdf ; version=1",
        "application/pdf ; version=1 ; charset=utf-8",
        "application/vnd.example+json; version=1",
        "text/plain; charset=\"utf-8\"",
        "text/plain; note=\"a b;c\\\"d\\\\e\"",
        "text/plain; note=\"\"",
    ] {
        assert_eq!(
            FileAdded::check_media_type(media_type),
            Ok(()),
            "{media_type:?}"
        );
    }

    let long_name = file(&"a".repeat(256), "text/plain", 1, &digest);
    assert_eq!(long_name.validate(), Err(FileError::Name));
    for name in ["", "a/b", "a\\b", "a\0b", ".", ".."] {
        assert_eq!(
            file(name, "text/plain", 1, &digest).validate(),
            Err(FileError::Name)
        );
    }

    let long_type = file(
        "a.txt",
        &format!("text/plain; x={}", "a".repeat(114)),
        1,
        &digest,
    );
    assert_eq!(long_type.validate(), Err(FileError::MediaType));
    assert_eq!(
        FileAdded::check_media_type(&long_type.media_type),
        Err(FileError::MediaType)
    );
    for media_type in [
        "",
        "text/plain\n",
        "text/plain\t; charset=utf-8",
        "tëxt/plain",
        " text/plain",
        "text/plain ",
        "text/plain; charset=utf-8 ",
        "textplain",
        "text/",
        "/plain",
        "text /plain",
        "text/ plain",
        "text/plain/extra",
        "text/pl@in",
        "image/png; , text/html",
        "image/png, text/html",
        "text/plain;",
        "text/plain; charset",
        "text/plain; charset=",
        "text/plain; =utf-8",
        "text/plain; charset=utf 8",
        "text/plain; charset=\"unterminated",
        "text/plain; charset=\"bad\\\"",
        "text/plain; charset=\"utf-8\"junk",
        "text/plain; note=\"a,b\"",
    ] {
        assert_eq!(
            FileAdded::check_media_type(media_type),
            Err(FileError::MediaType),
            "{media_type:?}"
        );
    }

    // Historical events recorded before strict upload MIME checks must keep
    // validating and decoding cleanly during record replay and Space import,
    // while empty, oversized, or non-ASCII/control values remain rejected.
    for historical in ["text/plain ", "pdf", "video/mp4; codecs=\"avc1, mp4a\""] {
        let entry = file("a.bin", historical, 1, &digest);
        assert_eq!(entry.validate(), Ok(()), "{historical:?}");
        let encoded = serde_json::to_value(&entry).unwrap();
        assert_eq!(
            EventKind::FileAdded.decode(&encoded).unwrap(),
            EventData::FileAdded(entry),
            "{historical:?}"
        );
    }
    for invalid_envelope in [
        "",
        "text/plain\n",
        "text/plain\t; charset=utf-8",
        "tëxt/plain",
    ] {
        assert_eq!(
            file("a.txt", invalid_envelope, 1, &digest).validate(),
            Err(FileError::MediaType),
            "{invalid_envelope:?}"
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
fn a_historical_task_card_replays_as_an_unknown_kind() {
    // No build writes a `task` Card any more: a Task is work state on a Thread
    // Root, not a Card. A record that still holds one replays, and its kind
    // reaches the reader so a client shows the unknown-kind placeholder.
    let EventData::MessageAdded(data) = EventKind::MessageAdded
        .decode(&serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "Ship the release",
            "card": {"kind": "task", "task": Id::new()},
        }))
        .expect("a historical task Card replays")
    else {
        panic!("expected a Message");
    };
    let card = data.card.as_ref().expect("the Message keeps its Card");
    assert_eq!(card.kind, "task");
    assert!(card.validate().is_ok());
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
    };
    for base in [page, question] {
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
fn a_message_from_an_external_channel_names_it_under_version_six() {
    let message = MessageAdded {
        message: Id::new(),
        chat: Id::new(),
        text: "from the phone".to_owned(),
        file: None,
        files: Vec::new(),
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        card: None,
        app_context: Vec::new(),
        handoff: None,
        automation: None,
        source_channel: None,
    };
    assert!(
        serde_json::to_value(&message)
            .unwrap()
            .get("source_channel")
            .is_none(),
        "a Message with no channel omits the key"
    );
    for (channel, wire) in [
        (MessageSourceChannel::Weixin, "weixin"),
        (MessageSourceChannel::Telegram, "telegram"),
    ] {
        let mut attributed = message.clone();
        attributed.source_channel = Some(channel);
        let value = serde_json::to_value(&attributed).unwrap();
        assert_eq!(value["source_channel"], serde_json::json!(wire));
        let EventData::MessageAdded(decoded) = EventKind::MessageAdded
            .decode(&value)
            .expect("a channel Message decodes")
        else {
            panic!("expected a Message");
        };
        assert_eq!(decoded.source_channel, Some(channel));
        assert!(
            EventKind::MessageAdded.check_version(6, &value).is_ok(),
            "version 6 carries the channel attribution"
        );
        for version in [1, 2, 3, 4, 5] {
            assert!(
                matches!(
                    EventKind::MessageAdded.check_version(version, &value),
                    Err(EventDataError::Data(_))
                ),
                "version {version} carries no channel attribution"
            );
        }
    }
    // An unknown channel name is refused rather than silently dropped, and
    // an attributed Message still carries no attribution on a Bot's behalf.
    assert!(
        EventKind::MessageAdded
            .decode(&serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "hi",
                "source_channel": "slack",
            }))
            .is_err()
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

#[test]
fn a_message_carries_several_files_under_version_five_and_older_messages_stay_valid() {
    let (first, second) = (Id::new(), Id::new());
    let data = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "",
        "file": first,
        "files": [first, second],
    });
    // Version 5 carries the File list; older versions refuse the field.
    for version in [1, 2, 3, 4] {
        assert!(
            matches!(
                EventKind::MessageAdded.check_version(version, &data),
                Err(EventDataError::Data(_))
            ),
            "version {version} carries no File list"
        );
    }
    assert!(EventKind::MessageAdded.check_version(5, &data).is_ok());
    let EventData::MessageAdded(added) = EventKind::MessageAdded.decode(&data).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(added.file, Some(first));
    assert_eq!(added.files, vec![first, second]);
    assert!(added.validate().is_ok());

    // A Message written before `files` existed keeps its single File.
    let legacy = serde_json::json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "one file",
        "file": first,
    });
    assert!(EventKind::MessageAdded.check_version(4, &legacy).is_ok());
    let EventData::MessageAdded(added) = EventKind::MessageAdded.decode(&legacy).unwrap() else {
        panic!("expected a Message");
    };
    assert_eq!(added.file, Some(first));
    assert!(added.files.is_empty());
    assert!(added.validate().is_ok());
}

#[test]
fn a_message_file_list_is_bounded_deduplicated_and_names_its_first_file() {
    let file = Id::new();
    let other = Id::new();
    let message = |file, files| MessageAdded {
        message: Id::new(),
        chat: Id::new(),
        text: String::new(),
        file,
        files,
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        card: None,
        app_context: Vec::new(),
        handoff: None,
        automation: None,
        source_channel: None,
    };
    assert!(message(Some(file), vec![file, other]).validate().is_ok());
    assert!(message(None, vec![file, other]).validate().is_ok());
    assert!(
        message(Some(file), vec![file, file]).validate().is_err(),
        "a Message lists a File once"
    );
    assert!(
        message(Some(other), vec![file, other]).validate().is_err(),
        "the legacy file is the first listed File"
    );
    assert!(
        message(None, vec![file; MAX_MESSAGE_FILES + 1])
            .validate()
            .is_err(),
        "more Files than a Message carries"
    );

    // The canonical list keeps the list's order and puts a legacy `file` that
    // is missing from it first.
    assert_eq!(canonical_message_files(Some(file), &[]), vec![file]);
    assert_eq!(
        canonical_message_files(Some(file), &[other, other]),
        vec![file, other]
    );
    assert_eq!(
        canonical_message_files(Some(other), &[file, other]),
        vec![file, other]
    );
    assert_eq!(
        canonical_message_files(None, &[file, other, file]),
        vec![file, other]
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
        update_policy: None,
        _default_working_dir: RetiredField,
        _clear_default_working_dir: RetiredField,
    };
    let value = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "screen_geometry": "hd",
    });
    assert_eq!(EventKind::ComputerUpdated.supported_version(), 3);
    assert!(
        EventKind::ComputerUpdated.check_version(1, &value).is_err(),
        "a screen geometry requires version 2"
    );
    assert!(EventKind::ComputerUpdated.check_version(2, &value).is_ok());
    let policy_value = serde_json::json!({
        "computer": computer,
        "sharing": "shared",
        "update_policy": "auto",
    });
    assert!(
        EventKind::ComputerUpdated
            .check_version(2, &policy_value)
            .is_err(),
        "an update policy requires version 3"
    );
    assert!(
        EventKind::ComputerUpdated
            .check_version(3, &policy_value)
            .is_ok()
    );
    let EventData::ComputerUpdated(policy) =
        EventKind::ComputerUpdated.decode(&policy_value).unwrap()
    else {
        panic!("an update policy decodes as a Computer update");
    };
    assert_eq!(policy.update_policy, Some(ComputerUpdatePolicy::Auto));
    assert_eq!(
        serde_json::to_value(ComputerUpdatePolicy::Ask).unwrap(),
        serde_json::json!("ask")
    );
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
        .at_version(4)
        .validate(),
        Err(EventDataError::Version(4))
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
        TaskState::Draft,
        TaskState::Waiting,
        TaskState::Ready,
        TaskState::Claimed,
        TaskState::InProgress,
        TaskState::Blocked,
        TaskState::Paused,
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
fn task_state_changed_source_is_optional_and_serialized_when_present() {
    let task = Id::new();
    let by = Id::new();
    let historical: super::TaskStateChanged = serde_json::from_value(serde_json::json!({
        "task": task,
        "state": "in_progress",
        "by": by,
    }))
    .expect("a schema 80 TaskStateChanged without source decodes");
    assert_eq!(historical.state, TaskState::InProgress);
    assert_eq!(historical.source, None);
    assert_eq!(
        serde_json::to_value(&historical).unwrap().get("source"),
        None,
        "an absent source is skipped"
    );
    let attributed = super::TaskStateChanged {
        task,
        state: TaskState::Blocked,
        run: None,
        bot: None,
        by,
        reason: Some("waiting on owner".to_owned()),
        source: Some(super::TaskTransitionSource::Runtime),
    };
    attributed.validate().unwrap();
    let encoded = serde_json::to_value(&attributed).unwrap();
    assert_eq!(encoded["source"], "runtime");
    // An unknown source string is rejected.
    assert!(
        serde_json::from_value::<super::TaskStateChanged>(serde_json::json!({
            "task": task,
            "state": "blocked",
            "by": by,
            "source": "unknown",
        }))
        .is_err()
    );
    assert!(
        super::TaskStateChanged {
            task,
            state: TaskState::Blocked,
            run: None,
            bot: None,
            by,
            reason: Some("line1\nline2".to_owned()),
            source: Some(super::TaskTransitionSource::Bot),
        }
        .validate()
        .is_err(),
        "schema 81 transitions with source set still reject multiline reasons"
    );

    // Pre-81 historical events (`source: None`) may carry multiline, blank, or
    // unbounded failure reasons and must keep decoding cleanly on replay.
    for legacy_reason in ["line1\nline2".to_owned(), "   ".to_owned(), "x".repeat(200)] {
        let decoded = EventKind::TaskStateChanged
            .decode(&serde_json::json!({
                "task": task,
                "state": "failed",
                "by": by,
                "reason": legacy_reason,
            }))
            .expect("pre-81 TaskStateChanged without source decodes cleanly");
        let EventData::TaskStateChanged(changed) = decoded else {
            panic!("expected TaskStateChanged");
        };
        assert_eq!(changed.source, None);
        assert_eq!(changed.reason.as_deref(), Some(legacy_reason.as_str()));
    }
}

#[test]
fn task_state_can_transition_to_covers_allowed_and_disallowed_edges() {
    let all = [
        TaskState::Draft,
        TaskState::Waiting,
        TaskState::Ready,
        TaskState::Claimed,
        TaskState::InProgress,
        TaskState::Blocked,
        TaskState::Paused,
        TaskState::Completed,
        TaskState::Failed,
        TaskState::Canceled,
    ];
    for target in all {
        assert!(
            !TaskState::Canceled.can_transition_to(target),
            "Canceled is terminal and rejects {target:?}"
        );
    }
    for state in all {
        if state != TaskState::Canceled {
            assert!(
                state.can_transition_to(state),
                "non-canceled state {state:?} accepts same-state updates"
            );
        }
    }
    for (from, to) in [
        (TaskState::Draft, TaskState::Blocked),
        (TaskState::Draft, TaskState::Claimed),
        (TaskState::Draft, TaskState::Failed),
        (TaskState::Waiting, TaskState::InProgress),
        (TaskState::Waiting, TaskState::Blocked),
        (TaskState::Waiting, TaskState::Claimed),
        (TaskState::Waiting, TaskState::Failed),
        (TaskState::Ready, TaskState::Failed),
        (TaskState::Ready, TaskState::Paused),
        (TaskState::Draft, TaskState::Paused),
        (TaskState::Waiting, TaskState::Paused),
        (TaskState::Claimed, TaskState::Waiting),
        (TaskState::Completed, TaskState::Blocked),
        (TaskState::Completed, TaskState::Claimed),
        (TaskState::Completed, TaskState::Failed),
        (TaskState::Completed, TaskState::Canceled),
        (TaskState::Completed, TaskState::Paused),
        (TaskState::Failed, TaskState::Paused),
        (TaskState::Paused, TaskState::Claimed),
        (TaskState::Paused, TaskState::Completed),
        (TaskState::Paused, TaskState::Failed),
        (TaskState::Failed, TaskState::Blocked),
        (TaskState::Failed, TaskState::Claimed),
    ] {
        assert!(
            !from.can_transition_to(to),
            "disallowed transition {from:?} -> {to:?} must be rejected"
        );
    }
    for (from, to) in [
        (TaskState::Draft, TaskState::InProgress),
        (TaskState::InProgress, TaskState::Waiting),
        (TaskState::Blocked, TaskState::Waiting),
        (TaskState::Ready, TaskState::Waiting),
        (TaskState::Claimed, TaskState::Paused),
        (TaskState::InProgress, TaskState::Paused),
        (TaskState::Blocked, TaskState::Paused),
        (TaskState::Paused, TaskState::Draft),
        (TaskState::Paused, TaskState::Waiting),
        (TaskState::Paused, TaskState::Ready),
        (TaskState::Paused, TaskState::InProgress),
        (TaskState::Paused, TaskState::Canceled),
        (TaskState::Completed, TaskState::InProgress),
        (TaskState::Failed, TaskState::InProgress),
    ] {
        assert!(
            from.can_transition_to(to),
            "allowed transition {from:?} -> {to:?} must be accepted"
        );
    }
}

#[test]
fn paused_and_user_stop_versions_gate_writers_but_keep_n_minus_one_records_readable() {
    let task = Id::new();
    let by = Id::new();
    let paused = json!({"task": task, "state": "paused", "by": by});
    // Readers accept the v1/v2 N-1 records and the new versions.
    assert!(
        EventKind::TaskStateChanged
            .check_version(1, &paused)
            .is_ok()
    );
    assert!(
        EventKind::TaskStateChanged
            .check_version(2, &paused)
            .is_ok()
    );
    assert!(
        EventKind::TaskStateChanged
            .check_version(3, &paused)
            .is_ok()
    );
    // Writers must name the version that introduced the value.
    let bad_paused = EventDraft::new(
        EventKind::TaskStateChanged,
        Author::User(by),
        paused.clone(),
    )
    .at_version(2);
    assert!(matches!(
        bad_paused.validate(),
        Err(EventDataError::Data(message)) if message.contains("paused")
    ));
    let good_paused =
        EventDraft::new(EventKind::TaskStateChanged, Author::User(by), paused).at_version(3);
    assert!(good_paused.validate().is_ok());

    let stopped = json!({
        "run": task,
        "status": "cancelled",
        "reply": null,
        "usage": null,
        "error": null,
        "stop_cause": "user_stop",
        "tainted": false,
        "external_taint": false,
        "subagents_pending": false,
    });
    assert!(EventKind::RunFinished.check_version(1, &stopped).is_ok());
    assert!(EventKind::RunFinished.check_version(2, &stopped).is_ok());
    let bad_stopped = EventDraft::new(EventKind::RunFinished, Author::Bot(by), stopped.clone())
        .at_version(1)
        .acting(by);
    assert!(matches!(
        bad_stopped.validate(),
        Err(EventDataError::Data(message)) if message.contains("User")
    ));
    let good_stopped = EventDraft::new(EventKind::RunFinished, Author::Bot(by), stopped)
        .at_version(2)
        .acting(by);
    assert!(good_stopped.validate().is_ok());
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
    assert_eq!(
        serde_json::to_value(super::ComputerSharing::Exclusive).unwrap(),
        serde_json::json!("exclusive")
    );
    assert_eq!(super::ComputerSharing::Shared.as_str(), "shared");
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
fn a_run_wait_round_trips_and_names_why_it_stood_aside() {
    let run = Id::new();
    let request_id = Id::new();
    let request = serde_json::json!({
        "run": run,
        "reason": "control_request",
        "text": "Sign in to the bank, then tell me.",
        "request": request_id,
    });
    let data = RunWaiting {
        run,
        reason: RunWaitReason::ControlRequest,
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
            reason: RunWaitReason::ControlRequest,
            text: Some("Sign in, then tell me.".to_owned()),
            answer: Some(ControlAnswer::NotNow),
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
            reason: RunWaitReason::ControlRequest,
            text: Some("Sign in, then tell me.".to_owned()),
            answer: Some(ControlAnswer::TakeControl),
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
                "text": "x".repeat(MAX_CONTROL_REQUEST_TEXT_BYTES + 1),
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
        "reason": "control_request_declined",
        "instruction": "The User cannot take over now; continue without them.",
    });
    let data = RunResumed {
        run,
        reason: RunResumeReason::ControlRequestDeclined,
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
    for reason in [
        "control",
        "control_request_declined",
        "control_request_accepted",
    ] {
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
    // Historical records written before the rename still decode via serde aliases.
    for (legacy, expected) in [
        ("takeover_declined", RunResumeReason::ControlRequestDeclined),
        ("takeover_accepted", RunResumeReason::ControlRequestAccepted),
    ] {
        let decoded = EventKind::RunResumed
            .decode(&serde_json::json!({
                "run": run,
                "reason": legacy,
                "instruction": "look again",
            }))
            .unwrap();
        assert_eq!(
            decoded,
            EventData::RunResumed(RunResumed {
                run,
                reason: expected,
                instruction: "look again".to_owned(),
            })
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
fn space_quotas_updated_decodes_canonical_and_legacy_desktop_field_names() {
    use super::SpaceQuotasUpdated;
    let canonical = EventKind::SpaceQuotasUpdated
        .decode(&serde_json::json!({
            "hosted_computers_per_user": 2,
            "hosted_computers_per_space": 6,
        }))
        .unwrap();
    assert_eq!(
        canonical,
        EventData::SpaceQuotasUpdated(SpaceQuotasUpdated {
            hosted_computers_per_user: 2,
            hosted_computers_per_space: 6,
        })
    );
    let legacy = EventKind::SpaceQuotasUpdated
        .decode(&serde_json::json!({
            "desktops_per_user": 3,
            "desktops_per_space": 8,
        }))
        .unwrap();
    assert_eq!(
        legacy,
        EventData::SpaceQuotasUpdated(SpaceQuotasUpdated {
            hosted_computers_per_user: 3,
            hosted_computers_per_space: 8,
        })
    );
}

#[test]
fn space_limits_updated_decodes_optional_overrides_and_rejects_unknown_fields() {
    let decoded = EventKind::SpaceLimitsUpdated
        .decode(&serde_json::json!({
            "max_concurrent_runs_per_bot": 4,
            "automations_concurrent": 5,
        }))
        .unwrap();
    assert_eq!(
        decoded,
        EventData::SpaceLimitsUpdated(super::SpaceLimitsUpdated {
            max_concurrent_runs_per_bot: Some(4),
            max_concurrent_subagents: None,
            automations_concurrent: Some(5),
        })
    );
    assert!(
        EventKind::SpaceLimitsUpdated
            .decode(&serde_json::json!({}))
            .is_ok()
    );
    assert!(
        EventKind::SpaceLimitsUpdated
            .decode(&serde_json::json!({"max_concurrent_runs_per_bot": 0}))
            .is_err()
    );
    assert!(
        EventKind::SpaceLimitsUpdated
            .decode(&serde_json::json!({"max_concurrent_runs_per_bot": 4, "extra": 1}))
            .is_err()
    );
    assert!(
        EventKind::SpaceLimitsUpdated
            .validate_author(Author::User(Id::new()), None)
            .is_ok()
    );
    assert!(
        EventKind::SpaceLimitsUpdated
            .validate_author(Author::Bot(Id::new()), None)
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

            web_activities: Vec::new(),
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
            web_activities: Vec::new(),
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
fn a_plan_entry_note_is_optional_one_line_and_bounded() {
    let entry = |note: Option<&str>| PlanEntry {
        title: "Ship the report".to_owned(),
        state: PlanState::Doing,
        note: note.map(str::to_owned),
    };
    assert!(entry(None).validate().is_ok());
    assert!(entry(Some("PR #12 merged")).validate().is_ok());
    // The limit counts Unicode characters, not bytes.
    assert!(
        entry(Some(&"证".repeat(MAX_PLAN_NOTE_CHARS)))
            .validate()
            .is_ok()
    );
    assert!(
        entry(Some(&"x".repeat(MAX_PLAN_NOTE_CHARS + 1)))
            .validate()
            .is_err()
    );
    for invalid in ["", "   ", "two\nlines", "tab\there", "bell\u{7}"] {
        assert!(
            entry(Some(invalid)).validate().is_err(),
            "note {invalid:?} must be refused"
        );
    }
    // A record written before the note field existed decodes with none, and
    // an omitted note is not serialized.
    let old: PlanEntry = serde_json::from_value(serde_json::json!({
        "title": "Old step",
        "state": "done",
    }))
    .unwrap();
    assert_eq!(old.note, None);
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        serde_json::json!({"title": "Old step", "state": "done"})
    );
}

#[test]
fn a_work_plan_event_validates_writes_and_clears() {
    let chat = Id::new();
    let thread = Id::new();
    let run = Id::new();
    let write =
        |run: Option<Id>, step: Option<u32>, call: Option<&str>, entries: serde_json::Value| {
            let mut value = serde_json::json!({
                "chat": chat,
                "thread": thread,
                "entries": entries,
            });
            if let Some(run) = run {
                value["run"] = serde_json::json!(run);
            }
            if let Some(step) = step {
                value["step"] = serde_json::json!(step);
            }
            if let Some(call) = call {
                value["call"] = serde_json::json!(call);
            }
            value
        };
    let entries = serde_json::json!([
        {"title": "Read the logs", "state": "done", "note": "found the cause"},
        {"title": "Ship the fix", "state": "doing"},
    ]);
    assert!(
        EventKind::PlanUpdated
            .decode(&write(Some(run), Some(1), Some("call-1"), entries.clone()))
            .is_ok()
    );
    // A User clear names no Run, step, or call and holds an empty list.
    let clear = serde_json::json!({"chat": chat, "entries": []});
    assert!(EventKind::PlanUpdated.decode(&clear).is_ok());
    let thread_clear = serde_json::json!({"chat": chat, "thread": thread, "entries": []});
    assert!(EventKind::PlanUpdated.decode(&thread_clear).is_ok());
    // A clear holds no entries: a non-empty list must name its Run.
    assert!(
        EventKind::PlanUpdated
            .decode(&write(None, None, None, entries.clone()))
            .is_err()
    );

    // A write needs its run, step, and non-blank call; a clear names none.
    assert!(
        EventKind::PlanUpdated
            .decode(&write(Some(run), None, Some("call-1"), entries.clone()))
            .is_err()
    );
    assert!(
        EventKind::PlanUpdated
            .decode(&write(Some(run), Some(1), Some("  "), entries.clone()))
            .is_err()
    );
    assert!(
        EventKind::PlanUpdated
            .decode(&write(None, Some(1), None, entries.clone()))
            .is_err()
    );
    // Unknown top-level fields stay refused, and notes keep the entry bounds.
    let mut extra = write(Some(run), Some(1), Some("call-1"), entries);
    extra["unexpected"] = serde_json::json!(true);
    assert!(EventKind::PlanUpdated.decode(&extra).is_err());
    let bad_note = serde_json::json!([
        {"title": "Ship", "state": "done", "note": "line\nbreak"}
    ]);
    assert!(
        EventKind::PlanUpdated
            .decode(&write(Some(run), Some(1), Some("call-1"), bad_note))
            .is_err()
    );
}

#[test]
fn a_work_plan_event_enforces_its_author_boundary() {
    let user = Id::new();
    let bot = Id::new();
    let write = serde_json::json!({
        "chat": Id::new(),
        "run": Id::new(),
        "step": 1,
        "call": "call-1",
        "entries": [],
    });
    let clear = serde_json::json!({"chat": Id::new(), "entries": []});
    assert!(
        EventDraft::new(EventKind::PlanUpdated, Author::Bot(bot), write.clone())
            .acting(user)
            .validate()
            .is_ok()
    );
    assert!(
        EventDraft::new(EventKind::PlanUpdated, Author::Bot(bot), write.clone())
            .validate()
            .is_err()
    );
    assert!(
        EventDraft::new(EventKind::PlanUpdated, Author::User(user), clear.clone())
            .validate()
            .is_ok()
    );
    assert!(
        EventDraft::new(EventKind::PlanUpdated, Author::User(user), clear)
            .acting(user)
            .validate()
            .is_err()
    );
    // The author and the Run binding must agree: a Bot write names its Run,
    // and a User clear names none.
    let bot_clear = serde_json::json!({"chat": Id::new(), "entries": []});
    assert!(matches!(
        EventDraft::new(EventKind::PlanUpdated, Author::Bot(bot), bot_clear)
            .acting(user)
            .validate(),
        Err(EventDataError::Author)
    ));
    assert!(matches!(
        EventDraft::new(EventKind::PlanUpdated, Author::User(user), write).validate(),
        Err(EventDataError::Author)
    ));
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
fn a_vault_event_carries_exactly_its_fields() {
    // A Save names the sealed generation it activates; a record written
    // before generations existed names none and has no imported value.
    let saved = vault_saved();
    let sealed = serde_json::to_value(&saved).unwrap();
    assert_eq!(
        sealed["sealed"],
        serde_json::to_value(saved.sealed.unwrap()).unwrap()
    );
    let mut legacy = sealed;
    legacy.as_object_mut().unwrap().remove("sealed");
    let EventData::VaultSaved(decoded) = EventKind::VaultSaved.decode(&legacy).unwrap() else {
        panic!("a saved entry decodes to its data");
    };
    let mut expected = saved.clone();
    expected.sealed = None;
    assert_eq!(decoded, expected);
    // A Bot list is `all` or a list of ids, which the client reads the same
    // way the record spells it.
    assert_eq!(
        serde_json::to_value(VaultBots::All).unwrap(),
        serde_json::json!("all")
    );
    let bot = Id::new();
    assert_eq!(
        serde_json::to_value(VaultBots::Chosen(vec![bot])).unwrap(),
        serde_json::json!({"chosen": [bot]})
    );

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
    let mut empty_hint = saved.clone();
    empty_hint["hint"] = serde_json::json!("");
    assert!(
        EventKind::VaultSaved.decode(&empty_hint).is_ok(),
        "empty hint is allowed on saved entries"
    );
    assert!(
        EventKind::VaultSaved.check_version(1, &empty_hint).is_err(),
        "empty hint requires version 2 on VaultSaved"
    );
    assert!(
        EventKind::VaultSaved.check_version(2, &empty_hint).is_ok(),
        "version 2 VaultSaved accepts an empty hint"
    );
    let mut empty_hint_update = serde_json::to_value(vault_updated()).unwrap();
    empty_hint_update["hint"] = serde_json::json!("");
    assert!(
        EventKind::VaultUpdated
            .check_version(1, &empty_hint_update)
            .is_err(),
        "empty hint requires version 2 on VaultUpdated"
    );
    assert!(
        EventKind::VaultUpdated
            .check_version(2, &empty_hint_update)
            .is_ok(),
        "version 2 VaultUpdated accepts an empty hint"
    );

    let repeated_bot = Id::new();
    for (field, refused) in [
        ("kind", serde_json::json!("card")),
        ("name", serde_json::json!("api_key")),
        ("label", serde_json::json!(" ")),
        ("hint", serde_json::json!("   ")),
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
fn question_input_enforces_its_character_and_option_bounds() {
    let valid = QuestionInput {
        text: "Which environment?".to_owned(),
        options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
        multi: None,
        fields: None,
        detail: Some("Pick the one this run should change.".to_owned()),
    };
    assert!(valid.validate().is_ok());
    for invalid in [
        QuestionInput {
            text: String::new(),
            options: None,
            multi: None,
            fields: None,
            detail: None,
        },
        QuestionInput {
            text: "x".repeat(2001),
            options: None,
            multi: None,
            fields: None,
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some(vec!["only one".to_owned()]),
            multi: None,
            fields: None,
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some((0..7).map(|_| "option".to_owned()).collect()),
            multi: None,
            fields: None,
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: Some(vec!["x".repeat(81), "ok".to_owned()]),
            multi: None,
            fields: None,
            detail: None,
        },
        QuestionInput {
            text: "Pick one".to_owned(),
            options: None,
            multi: None,
            fields: None,
            detail: Some("x".repeat(4001)),
        },
    ] {
        assert!(invalid.validate().is_err());
    }
    let boundary = QuestionInput {
        text: "x".repeat(2000),
        options: Some(vec!["x".repeat(80); 6]),
        multi: None,
        fields: None,
        detail: Some("x".repeat(4000)),
    };
    assert!(boundary.validate().is_ok());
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

#[test]
fn every_event_kind_enforces_its_author_boundary() {
    let user = Id::new();
    let other = Id::new();
    let bot = Id::new();

    #[derive(Clone, Copy)]
    enum AuthorRule {
        /// Only a User, acting for nobody.
        UserOnly,
        /// Only a Bot, acting for a User.
        BotActing,
        /// Only a User, acting for a User.
        UserActing,
        /// Any author.
        Open,
        /// A User acting for nobody, or a Bot acting for a User.
        UserOrActingBot,
        /// A User removing their own entry, or a Bot acting for that User.
        Removed,
        /// A User editing their own entry.
        VaultUpdated,
        /// A Bot or User answering, always acting for a User.
        RunWaiting,
    }

    let rule = |kind: EventKind| match kind {
        EventKind::UserJoined
        | EventKind::UserRemoved
        | EventKind::UserUpdated
        | EventKind::UserTransferred
        | EventKind::InvitationChanged
        | EventKind::SpaceUpdated
        | EventKind::SpaceQuotasUpdated
        | EventKind::SpaceLimitsUpdated
        | EventKind::SpaceReviewModel
        | EventKind::ProviderAdded
        | EventKind::ProviderUpdated
        | EventKind::ProviderModelsUpdated
        | EventKind::ProviderKeyReplaced
        | EventKind::ProviderRemoved
        | EventKind::BotCreated
        | EventKind::BotMoved
        | EventKind::BotUpdated
        | EventKind::BotRenamed
        | EventKind::BotAccessChanged
        | EventKind::BotDeleted
        | EventKind::BotTemplateLinkPublished
        | EventKind::BotTemplateLinkRevoked
        | EventKind::ComputerCreated
        | EventKind::ComputerUpdated
        | EventKind::ComputerRenamed
        | EventKind::ComputerDeleted
        | EventKind::ComputerGrantAdded
        | EventKind::ComputerGrantRemoved
        | EventKind::LocalExecutionPolicySet
        | EventKind::ComputerAppGrantSet
        | EventKind::ComputerAppGrantRevoked
        | EventKind::ComputerAppForegroundPolicySet
        | EventKind::ChatCreated
        | EventKind::GroupCreated
        | EventKind::GroupMemberAdded
        | EventKind::GroupMemberRemoved
        | EventKind::GroupArchived
        | EventKind::GroupDeleted
        | EventKind::GroupGrantSet
        | EventKind::GroupGrantRevoked
        | EventKind::GroupBotSubscriptionSet
        | EventKind::GroupBoardSet
        | EventKind::GroupUpdated
        | EventKind::BoardCreated
        | EventKind::BoardUpdated
        | EventKind::BoardGrantSet
        | EventKind::BoardGrantRevoked
        | EventKind::BoardArchived
        | EventKind::BoardDeleted
        | EventKind::FileDeleted
        | EventKind::SkillAdded
        | EventKind::SkillUpdated
        | EventKind::SkillRemoved
        | EventKind::BotSkillEnabled
        | EventKind::BotSkillDisabled
        | EventKind::McpServerAdded
        | EventKind::McpServerUpdated
        | EventKind::McpServerRemoved
        | EventKind::McpServerAuthRequired
        | EventKind::McpOAuthClientSet
        | EventKind::McpOAuthClientCleared
        | EventKind::BotMcpEnabled
        | EventKind::BotMcpDisabled
        | EventKind::PluginInstalled
        | EventKind::PluginUpdated
        | EventKind::PluginRemoved
        | EventKind::PluginEnabled
        | EventKind::PluginDisabled
        | EventKind::PluginReported
        | EventKind::ScreenControl
        | EventKind::NotificationMuted
        | EventKind::UserInFlightMode
        | EventKind::UserApprovalMode
        | EventKind::UserWebSearchSet
        | EventKind::UserPrimaryBotSet
        | EventKind::ApprovalExceptionAdded
        | EventKind::ApprovalExceptionRemoved
        | EventKind::ApprovalExceptionToggled
        | EventKind::LabsFlagSet
        | EventKind::PageRenamed
        | EventKind::PageAccessChanged
        | EventKind::PageDeleted
        | EventKind::PageTransferred
        | EventKind::PageArchived
        | EventKind::PagePublicLinkEnabled
        | EventKind::PagePublicLinkRevoked
        | EventKind::RunSteered
        | EventKind::SummonDismissed => AuthorRule::UserOnly,
        EventKind::AutomationAdded
        | EventKind::AutomationUpdated
        | EventKind::AutomationRemoved
        | EventKind::AutomationFired
        | EventKind::AutomationFingerprint
        | EventKind::AutomationAutoPaused
        | EventKind::AutomationStopped
        | EventKind::PageCreated
        | EventKind::PageSaved
        | EventKind::RunQueued
        | EventKind::RunStarted
        | EventKind::RunContext
        | EventKind::RunAccess
        | EventKind::RunFinished
        | EventKind::RunStep
        | EventKind::ActionStarted
        | EventKind::ActionFinished
        | EventKind::RunReply
        | EventKind::SubagentAnswered
        | EventKind::ApprovalRequested
        | EventKind::QuestionRequested
        | EventKind::ApprovalExpired
        | EventKind::CredentialExpired
        | EventKind::QuestionExpired
        | EventKind::RunResumed
        | EventKind::MemoryAdded
        | EventKind::MemoryAnswered
        | EventKind::RunPlanned
        | EventKind::SummonAdded
        | EventKind::ChatCompacted
        | EventKind::VaultRequested
        | EventKind::VaultAnswered
        | EventKind::VaultUsed => AuthorRule::BotActing,
        EventKind::ApprovalDecided
        | EventKind::QuestionDecided
        | EventKind::RuleAdded
        | EventKind::RuleRemoved
        | EventKind::VaultSaved
        | EventKind::VaultDeclined
        | EventKind::VaultRequestGranted => AuthorRule::UserActing,
        EventKind::GroupStateChanged => AuthorRule::Open,
        EventKind::GroupCanvasSaved
        | EventKind::BoardCanvasSaved
        | EventKind::TaskCreated
        | EventKind::TaskUpdated
        | EventKind::TaskStateChanged
        | EventKind::MessageAdded
        | EventKind::FileAdded
        | EventKind::PlanUpdated => AuthorRule::UserOrActingBot,
        EventKind::ThreadArchived => AuthorRule::UserOnly,
        EventKind::MemoryRemoved | EventKind::VaultRemoved => AuthorRule::Removed,
        EventKind::VaultUpdated => AuthorRule::VaultUpdated,
        EventKind::RunWaiting => AuthorRule::RunWaiting,
    };

    for &kind in EventKind::ALL {
        let expected = match rule(kind) {
            AuthorRule::UserOnly => [true, false, false, false, false],
            AuthorRule::BotActing => [false, false, false, false, true],
            AuthorRule::UserActing => [false, true, true, false, false],
            AuthorRule::Open => [true, true, true, true, true],
            AuthorRule::UserOrActingBot => [true, false, false, false, true],
            AuthorRule::Removed => [true, true, false, false, true],
            AuthorRule::VaultUpdated => [true, true, false, false, false],
            AuthorRule::RunWaiting => [false, true, true, false, true],
        };
        let cases = [
            (Author::User(user), None),
            (Author::User(user), Some(user)),
            (Author::User(user), Some(other)),
            (Author::Bot(bot), None),
            (Author::Bot(bot), Some(user)),
        ];
        for (index, (author, acting)) in cases.into_iter().enumerate() {
            assert_eq!(
                kind.validate_author(author, acting).is_ok(),
                expected[index],
                "{kind:?} author boundary case {index}"
            );
        }
    }
}

#[test]
fn approval_exception_events_round_trip_and_validate_their_payloads() {
    use super::{
        ApprovalExceptionAdded, ApprovalExceptionRemoved, ApprovalExceptionToggled,
        BUILTIN_PAYMENTS_EXCEPTION_ID, MAX_APPROVAL_EXCEPTION_TEXT_CHARS, RuleEffect,
    };

    let user = Id::new();
    let added = ApprovalExceptionAdded {
        user,
        id: "7d5c4b4a-0000-4000-8000-000000000001".to_owned(),
        effect: RuleEffect::Ask,
        text: "Ask before emailing anyone outside the team".to_owned(),
        enabled: true,
        created_at: 1_700_000_000_000_000,
    };
    let value = serde_json::to_value(&added).unwrap();
    assert_eq!(
        EventKind::ApprovalExceptionAdded.decode(&value).unwrap(),
        EventData::ApprovalExceptionAdded(added.clone())
    );
    assert!(
        EventDraft::new(
            EventKind::ApprovalExceptionAdded,
            Author::User(user),
            value.clone()
        )
        .validate()
        .is_ok()
    );
    // Only the User the exception belongs to may author it.
    assert!(
        EventDraft::new(
            EventKind::ApprovalExceptionAdded,
            Author::User(Id::new()),
            value.clone()
        )
        .validate()
        .is_err()
    );
    assert!(
        EventDraft::new(
            EventKind::ApprovalExceptionAdded,
            Author::Bot(Id::new()),
            value.clone()
        )
        .acting(user)
        .validate()
        .is_err()
    );

    // The built-in payment exception and blank or overlong text are not
    // custom additions, and the character limit counts Unicode characters.
    for invalid in [
        ApprovalExceptionAdded {
            id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
            ..added.clone()
        },
        ApprovalExceptionAdded {
            id: String::new(),
            ..added.clone()
        },
        ApprovalExceptionAdded {
            text: "   ".to_owned(),
            ..added.clone()
        },
        ApprovalExceptionAdded {
            text: "x".repeat(MAX_APPROVAL_EXCEPTION_TEXT_CHARS + 1),
            ..added.clone()
        },
    ] {
        assert!(
            EventKind::ApprovalExceptionAdded
                .decode(&serde_json::to_value(&invalid).unwrap())
                .is_err()
        );
    }
    let multibyte = ApprovalExceptionAdded {
        text: "界".repeat(MAX_APPROVAL_EXCEPTION_TEXT_CHARS),
        ..added
    };
    assert!(
        EventKind::ApprovalExceptionAdded
            .decode(&serde_json::to_value(&multibyte).unwrap())
            .is_ok()
    );
    let mut extra = value;
    extra
        .as_object_mut()
        .unwrap()
        .insert("extra".to_owned(), serde_json::json!(true));
    assert!(EventKind::ApprovalExceptionAdded.decode(&extra).is_err());

    let removed = ApprovalExceptionRemoved {
        user,
        id: "7d5c4b4a-0000-4000-8000-000000000001".to_owned(),
    };
    let value = serde_json::to_value(&removed).unwrap();
    assert_eq!(
        EventKind::ApprovalExceptionRemoved.decode(&value).unwrap(),
        EventData::ApprovalExceptionRemoved(removed.clone())
    );
    assert!(
        EventDraft::new(
            EventKind::ApprovalExceptionRemoved,
            Author::User(user),
            value
        )
        .validate()
        .is_ok()
    );

    let toggled = ApprovalExceptionToggled {
        user,
        id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
        enabled: false,
    };
    let value = serde_json::to_value(&toggled).unwrap();
    assert_eq!(
        EventKind::ApprovalExceptionToggled.decode(&value).unwrap(),
        EventData::ApprovalExceptionToggled(toggled.clone())
    );
    assert!(
        EventDraft::new(
            EventKind::ApprovalExceptionToggled,
            Author::User(user),
            value
        )
        .validate()
        .is_ok()
    );

    for kind in [
        EventKind::ApprovalExceptionRemoved,
        EventKind::ApprovalExceptionToggled,
    ] {
        let empty = match kind {
            EventKind::ApprovalExceptionRemoved => serde_json::to_value(ApprovalExceptionRemoved {
                user,
                id: String::new(),
            })
            .unwrap(),
            _ => serde_json::to_value(ApprovalExceptionToggled {
                user,
                id: String::new(),
                enabled: false,
            })
            .unwrap(),
        };
        assert!(kind.decode(&empty).is_err(), "{kind:?} needs an id");
    }
}

#[test]
fn labs_flag_set_validates_key_scope_user_and_presentation_class() {
    use super::LabsFlagSet;
    use crate::flags::LabsScope;

    assert_eq!(EventKind::LabsFlagSet.class(), EventClass::Presentation);
    let user = Id::new();

    // Valid User-scoped opt-in (including retired/unknown key names).
    let user_set = LabsFlagSet {
        scope: LabsScope::User,
        user: Some(user),
        key: "retired_experiment_v1".to_owned(),
        enabled: Some(true),
    };
    let user_val = serde_json::to_value(&user_set).unwrap();
    assert_eq!(
        EventKind::LabsFlagSet.decode(&user_val).unwrap(),
        EventData::LabsFlagSet(user_set)
    );
    assert!(
        EventDraft::new(EventKind::LabsFlagSet, Author::User(user), user_val.clone())
            .validate()
            .is_ok()
    );
    // Another User cannot author someone else's User-scoped Labs event.
    assert!(
        EventDraft::new(
            EventKind::LabsFlagSet,
            Author::User(Id::new()),
            user_val.clone()
        )
        .validate()
        .is_err()
    );

    // Valid Space-scoped reset (`enabled: None`).
    let space_reset = LabsFlagSet {
        scope: LabsScope::Space,
        user: None,
        key: "space_experiment".to_owned(),
        enabled: None,
    };
    let space_val = serde_json::to_value(&space_reset).unwrap();
    assert_eq!(
        EventKind::LabsFlagSet.decode(&space_val).unwrap(),
        EventData::LabsFlagSet(space_reset)
    );
    assert!(
        EventDraft::new(EventKind::LabsFlagSet, Author::User(user), space_val)
            .validate()
            .is_ok()
    );

    // Invalid key or mismatched scope/user fails closed.
    for invalid in [
        LabsFlagSet {
            scope: LabsScope::User,
            user: None,
            key: "valid_key".to_owned(),
            enabled: Some(true),
        },
        LabsFlagSet {
            scope: LabsScope::Space,
            user: Some(user),
            key: "valid_key".to_owned(),
            enabled: Some(true),
        },
        LabsFlagSet {
            scope: LabsScope::Space,
            user: None,
            key: "Invalid-Key".to_owned(),
            enabled: Some(true),
        },
    ] {
        assert!(
            EventKind::LabsFlagSet
                .decode(&serde_json::to_value(&invalid).unwrap())
                .is_err()
        );
    }

    // Unknown fields are rejected.
    let mut extra = user_val;
    extra
        .as_object_mut()
        .unwrap()
        .insert("extra".to_owned(), serde_json::json!(1));
    assert!(EventKind::LabsFlagSet.decode(&extra).is_err());
}

#[test]
fn derived_event_payloads_reject_an_unknown_field() {
    use serde_json::json;

    let run = Id::new();
    let bot = Id::new();
    let user = Id::new();
    let mut cases = vec![
        (
            EventKind::RunQueued,
            json!({
                "run": run,
                "chat": Id::new(),
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
        ),
        (
            EventKind::BotMoved,
            json!({"bot": bot, "from": Id::new(), "to": Id::new()}),
        ),
        (EventKind::BotRenamed, json!({"bot": bot, "name": "Scout"})),
        (
            EventKind::BotAccessChanged,
            json!({"bot": bot, "access": {"kind": "named", "users": [user]}}),
        ),
        (
            EventKind::ProviderUpdated,
            json!({
                "provider": Id::new(),
                "owner": Id::new(),
                "name": "Atlas",
                "enabled": false,
                "base_url": "http://127.0.0.1:9000/v2",
                "protocol": "openai_responses",
                "metadata_vendor": "openai",
            }),
        ),
        (
            EventKind::FileAdded,
            json!({
                "file": Id::new(),
                "chat": Id::new(),
                "name": "report.csv",
                "media_type": "text/csv",
                "size": 2048,
                "sha256": "ab".repeat(32),
            }),
        ),
        (
            EventKind::RunReply,
            json!({"run": run, "step": 2, "content": "Let me look", "calls": []}),
        ),
        (
            EventKind::MemoryAdded,
            serde_json::to_value(memory_added(MemoryKind::Rule, MemoryScope::User, false)).unwrap(),
        ),
        (EventKind::MemoryRemoved, json!({"memory": Id::new()})),
        (
            EventKind::MemoryAnswered,
            json!({
                "run": run,
                "step": 2,
                "call": "call-1",
                "answer": "{\"removed\": []}",
            }),
        ),
        (
            EventKind::ChatCompacted,
            json!({
                "chat": Id::new(),
                "bot": bot,
                "up_to_seq": 7,
                "summary": "The deploy notes live in eng/deploy.md.",
            }),
        ),
        (
            EventKind::ScreenControl,
            json!({
                "session": "session-1",
                "bot": bot,
                "controller": user,
                "action": "claimed",
            }),
        ),
        (
            EventKind::PagePublicLinkEnabled,
            json!({
                "page": Id::new(),
                "token_hash": "ab".repeat(32),
            }),
        ),
        (
            EventKind::PagePublicLinkRevoked,
            json!({
                "page": Id::new(),
                "token_hash": "ab".repeat(32),
            }),
        ),
        (
            EventKind::ComputerAppGrantSet,
            json!({
                "computer": Id::new(),
                "app_id": "com.apple.notes",
                "app_name": "Notes",
                "allow_foreground": false,
            }),
        ),
        (
            EventKind::ComputerAppGrantRevoked,
            json!({
                "computer": Id::new(),
                "app_id": "com.apple.notes",
            }),
        ),
        (
            EventKind::ComputerAppForegroundPolicySet,
            json!({
                "computer": Id::new(),
                "require_foreground_consent": true,
            }),
        ),
        (
            EventKind::ThreadArchived,
            json!({
                "chat": Id::new(),
                "thread": Id::new(),
                "archived": true,
                "source": "manual",
            }),
        ),
    ];
    for (kind, value) in &mut cases {
        value["unexpected"] = json!(true);
        assert!(
            kind.decode(value).is_err(),
            "{kind:?} carries exactly its fields"
        );
    }

    // A Question's recorded and answered decision is a server-to-client and
    // record type: a reader ignores fields a later release adds. The command
    // request stays strict.
    let decision: QuestionDecision = serde_json::from_value(json!({
        "kind": "answered",
        "text": "Yes",
        "extra": true,
    }))
    .expect("a response or record may carry a field this build does not know");
    assert_eq!(
        decision,
        QuestionDecision::Answered {
            text: "Yes".to_owned(),
            option: None,
            options: None,
            answers: None,
        }
    );
    assert!(
        serde_json::from_value::<QuestionAnswer>(json!({
            "kind": "answered",
            "text": "Yes",
            "extra": true,
        }))
        .is_err()
    );
}

#[test]
fn a_user_web_search_set_is_authored_by_the_user_it_changes() {
    let owner = Id::new();
    let other = Id::new();
    let data = json!({
        "user": owner,
        "web_search": {"mode": "off", "provider": "auto"},
    });
    let forged = EventDraft::new(
        EventKind::UserWebSearchSet,
        Author::User(other),
        data.clone(),
    );
    assert!(
        matches!(forged.validate(), Err(EventDataError::Author)),
        "another User's web search preference is refused"
    );
    let own = EventDraft::new(EventKind::UserWebSearchSet, Author::User(owner), data);
    assert!(own.validate().is_ok());
}

#[test]
fn task_v2_fields_and_task_ref_card_enforce_version_and_title_invariants() {
    use crate::record::{MAX_TASK_TITLE_CHARS, TASK_CARD_KIND, validate_task_title};

    let task = Id::new();
    let group = Id::new();
    let root = Id::new();
    let owner = Id::new();

    // v1 rejects Draft state and title / clear_title; v2 accepts them.
    let draft_created = json!({
        "task": task,
        "group": group,
        "root_message": root,
        "title": "Unified Group Board",
        "owner": owner,
        "state": "draft",
    });
    assert!(
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            draft_created.clone()
        )
        .validate()
        .is_err(),
        "v1 TaskCreated must reject draft state and title"
    );
    assert!(
        EventDraft::new(EventKind::TaskCreated, Author::User(owner), draft_created)
            .at_version(2)
            .validate()
            .is_ok()
    );

    let title_updated = json!({"task": task, "title": "Renamed"});
    assert!(
        EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(owner),
            title_updated.clone()
        )
        .validate()
        .is_err(),
        "v1 TaskUpdated must reject title"
    );
    assert!(
        EventDraft::new(EventKind::TaskUpdated, Author::User(owner), title_updated)
            .at_version(2)
            .validate()
            .is_ok()
    );
    let clear_title_updated = json!({"task": task, "clear_title": true});
    assert!(
        EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(owner),
            clear_title_updated.clone()
        )
        .validate()
        .is_err(),
        "v1 TaskUpdated must reject clear_title"
    );
    assert!(
        EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(owner),
            clear_title_updated
        )
        .at_version(2)
        .validate()
        .is_ok()
    );

    let state_draft = json!({"task": task, "state": "draft", "by": owner});
    assert!(
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(owner),
            state_draft.clone()
        )
        .validate()
        .is_err(),
        "v1 TaskStateChanged must reject draft"
    );
    assert!(
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(owner),
            state_draft
        )
        .at_version(2)
        .validate()
        .is_ok()
    );

    // Title validation: empty, over-long, control char, bare @mention rejected;
    // emails and normal titles accepted.
    assert!(validate_task_title(Some(""), false).is_err());
    assert!(validate_task_title(Some(&"a".repeat(MAX_TASK_TITLE_CHARS + 1)), false).is_err());
    assert!(validate_task_title(Some("line1\nline2"), false).is_err());
    assert!(validate_task_title(Some("@neha-dev"), false).is_err());
    assert!(validate_task_title(Some("@neha-dev "), false).is_err());
    assert!(validate_task_title(Some("Fix alice@example.com login"), false).is_ok());
    assert!(validate_task_title(Some(&"a".repeat(MAX_TASK_TITLE_CHARS)), false).is_ok());

    // TaskCardReference strict validation via MessageAdded.
    let valid_card = json!({
        "message": Id::new(),
        "chat": Id::new(),
        "text": "",
        "card": {
            "kind": TASK_CARD_KIND,
            "input": {
                "task": task,
                "group": group,
                "thread": root,
                "title": "Design onboarding",
                "state": "draft",
            },
        },
    });
    assert!(
        EventDraft::new(EventKind::MessageAdded, Author::User(owner), valid_card)
            .validate()
            .is_ok()
    );

    for bad_input in [
        json!({
            "task": task,
            "group": group,
            "thread": root,
            "title": "@neha-dev",
            "state": "draft",
        }),
        json!({
            "task": task,
            "group": group,
            "thread": root,
            "title": "Valid",
            "state": "draft",
            "extra": true,
        }),
    ] {
        let msg = json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "",
            "card": {
                "kind": TASK_CARD_KIND,
                "input": bad_input,
            },
        });
        assert!(
            EventDraft::new(EventKind::MessageAdded, Author::User(owner), msg)
                .validate()
                .is_err()
        );
    }
}

#[test]
fn legacy_standing_work_event_kinds_and_payloads_decode_as_automation() {
    use super::{RunOrigin, RunQueued, SpaceUpdated};
    use crate::time::Timestamp;

    for (legacy, expected) in [
        ("neha.standing_work.added", EventKind::AutomationAdded),
        ("neha.standing_work.updated", EventKind::AutomationUpdated),
        ("neha.standing_work.removed", EventKind::AutomationRemoved),
        ("neha.standing_work.fired", EventKind::AutomationFired),
        (
            "neha.standing_work.fingerprint",
            EventKind::AutomationFingerprint,
        ),
        (
            "neha.standing_work.auto_paused",
            EventKind::AutomationAutoPaused,
        ),
        ("neha.standing_work.stopped", EventKind::AutomationStopped),
    ] {
        assert_eq!(legacy.parse::<EventKind>().unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<EventKind>(json!(legacy)).unwrap(),
            expected
        );
        assert_eq!(serde_json::to_value(expected).unwrap(), expected.as_str());
    }

    let run = Id::new();
    let chat = Id::new();
    let bot = Id::new();
    let command = Id::new();
    let message = Id::new();
    let work = Id::new();
    let origin_work = Id::new();
    let scheduled_at = Timestamp::from_microseconds(1_735_000_000_000_000).unwrap();
    let legacy_queued = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
        "origin": "standing_work",
        "standing_work": work,
        "origin_standing_work": origin_work,
        "quiet": true,
        "standing_command": "echo ok",
        "standing_interval": 300,
        "standing_generation": 2,
        "standing_scheduled_at": scheduled_at,
        "standing_manual": true,
        "standing_instruction": "Check status",
    });
    let EventData::RunQueued(decoded) = EventKind::RunQueued
        .decode(&legacy_queued)
        .expect("legacy standing_work RunQueued decodes cleanly")
    else {
        panic!("expected RunQueued");
    };
    assert_eq!(decoded.origin, RunOrigin::Automation);
    assert_eq!(decoded.automation, Some(work));
    assert_eq!(decoded.origin_automation, Some(origin_work));
    assert_eq!(decoded.automation_command.as_deref(), Some("echo ok"));
    assert_eq!(decoded.automation_interval, Some(300));
    assert_eq!(decoded.automation_generation, Some(2));
    assert_eq!(decoded.automation_scheduled_at, Some(scheduled_at));
    assert!(decoded.automation_manual);
    assert_eq!(
        decoded.automation_instruction.as_deref(),
        Some("Check status")
    );
    let reencoded = serde_json::to_value(&decoded).unwrap();
    assert_eq!(reencoded["origin"], "automation");
    assert_eq!(reencoded["automation"], json!(work));
    assert!(reencoded.get("standing_work").is_none());
    assert_eq!(
        serde_json::from_value::<RunQueued>(reencoded).unwrap(),
        decoded
    );

    let legacy_space = json!({
        "welcome_bot": true,
        "standing_work_paused": true,
    });
    let EventData::SpaceUpdated(space) = EventKind::SpaceUpdated
        .decode(&legacy_space)
        .expect("legacy standing_work_paused SpaceUpdated decodes cleanly")
    else {
        panic!("expected SpaceUpdated");
    };
    assert_eq!(
        space,
        SpaceUpdated {
            welcome_bot: true,
            automations_paused: true,
            allow_personal_providers: None,
            web_search: None,
        }
    );
}
