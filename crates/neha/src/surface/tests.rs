use super::{
    BackgroundProcessInspect, BackgroundProcessList, BackgroundProcessStop, BotComputer, BotCreate,
    BotPicture, BotPictureColour, BotTemplateExport, BotTemplateImport, BotTemplatePreview,
    BotTemplatePublish, BotTemplateRevoke, BotTemplateStatus, BotUpdate, CatCoatsId, CatEarsId,
    ClientFrame, CommandCall, GrokbotGaze, GrokbotShape, GummyMaterial, MIN_PROTOCOL_VERSION,
    McpAdd, MessageSend, PROTOCOL_VERSION, PixelGuildCompanion, PixelGuildVariant,
    ProviderProtocol, QuestionAnswer, ReviewEffortSupport, ServerFrame, SpaceLimitPatch,
    SpaceLimitsUpdate, Thinking, ThinkingApi, ThinkingLevel, ThinkingOption, VaultSecret, VaultSet,
    VaultSubmission, VaultUpdate, parse_client_frame, protocol_version_supported, review_thinking,
};
use crate::id::Id;
use crate::record::QuestionFieldAnswer;

#[test]
fn process_session_requests_reject_unknown_fields() {
    let id = Id::new();
    assert!(
        serde_json::from_value::<BackgroundProcessList>(serde_json::json!({
            "computer": id,
            "unexpected": true,
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<BackgroundProcessInspect>(serde_json::json!({
            "computer": id,
            "session_id": "s1",
            "unexpected": true,
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<BackgroundProcessStop>(serde_json::json!({
            "computer": id,
            "session_id": "s1",
            "unexpected": true,
        }))
        .is_err()
    );
}

#[test]
fn space_limits_update_accepts_three_state_patches_and_rejects_unknown_fields() {
    let keep: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "space_limits_update",
        "args": {},
    }))
    .unwrap();
    let expected_keep = CommandCall::SpaceLimitsUpdate(SpaceLimitsUpdate {
        max_concurrent_runs_per_bot: SpaceLimitPatch::Keep,
        max_concurrent_subagents: SpaceLimitPatch::Keep,
        automations_concurrent: SpaceLimitPatch::Keep,
    });
    assert_eq!(keep, expected_keep);
    assert_eq!(
        serde_json::to_value(&keep).unwrap(),
        serde_json::json!({"name": "space_limits_update", "args": {}}),
    );

    let mixed: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "space_limits_update",
        "args": {
            "max_concurrent_runs_per_bot": 4,
            "max_concurrent_subagents": null,
            "automations_concurrent": 7,
        },
    }))
    .unwrap();
    assert_eq!(
        mixed,
        CommandCall::SpaceLimitsUpdate(SpaceLimitsUpdate {
            max_concurrent_runs_per_bot: SpaceLimitPatch::Set(4),
            max_concurrent_subagents: SpaceLimitPatch::Reset,
            automations_concurrent: SpaceLimitPatch::Set(7),
        }),
    );
    assert_eq!(
        serde_json::to_value(&mixed).unwrap(),
        serde_json::json!({
            "name": "space_limits_update",
            "args": {
                "max_concurrent_runs_per_bot": 4,
                "max_concurrent_subagents": null,
                "automations_concurrent": 7,
            },
        }),
    );

    let reset_one: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "space_limits_update",
        "args": {"max_concurrent_runs_per_bot": null},
    }))
    .unwrap();
    assert_eq!(
        reset_one,
        CommandCall::SpaceLimitsUpdate(SpaceLimitsUpdate {
            max_concurrent_runs_per_bot: SpaceLimitPatch::Reset,
            max_concurrent_subagents: SpaceLimitPatch::Keep,
            automations_concurrent: SpaceLimitPatch::Keep,
        }),
    );

    for invalid in [
        serde_json::json!({
            "name": "space_limits_update",
            "args": {"max_concurrent_runs_per_bot": "4"},
        }),
        serde_json::json!({
            "name": "space_limits_update",
            "args": {"max_concurrent_runs_per_bot": -1},
        }),
        serde_json::json!({
            "name": "space_limits_update",
            "args": {"max_concurrent_runs_per_bot": 1.5},
        }),
        serde_json::json!({
            "name": "space_limits_update",
            "args": {"max_concurrent_runs_per_bot": 4, "run_max_actions": 5000},
        }),
        serde_json::json!({
            "name": "space_limits_update",
            "args": {"max_concurrent_runs_per_bot": 4, "max_concurrent_run_per_bot": 6},
        }),
    ] {
        assert!(
            serde_json::from_value::<CommandCall>(invalid.clone()).is_err(),
            "an invalid or unknown field is refused: {invalid}"
        );
    }
}

#[test]
fn an_old_run_trace_without_step_count_reads_zero() {
    let trace = serde_json::json!({
        "run": {
            "run": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "message": Id::new(),
            "origin": "user",
            "status": "succeeded",
            "action_count": 4,
            "has_reasoning": false,
            "has_details": true,
            "total_tokens": 0,
        },
        "steps": [],
        "has_earlier": false,
        "has_later": false,
    });
    let old: super::RunTraceResult = serde_json::from_value(trace).unwrap();
    assert_eq!(old.step_count, 0);
    let mut current = serde_json::to_value(&old).unwrap();
    assert_eq!(current["step_count"], serde_json::json!(0));
    current["step_count"] = serde_json::json!(6);
    let parsed: super::RunTraceResult = serde_json::from_value(current).unwrap();
    assert_eq!(parsed.step_count, 6);
}

#[test]
fn board_list_defaults_to_active_boards_with_empty_arguments() {
    assert_eq!(
        serde_json::from_str::<CommandCall>(r#"{"name":"board_list","args":{}}"#).unwrap(),
        CommandCall::BoardList { archived: false },
    );
    // The former unit call has no arguments object and belongs to the old protocol.
    assert!(serde_json::from_str::<CommandCall>(r#"{"name":"board_list"}"#).is_err());
}

#[test]
fn digest_frames_accept_their_version_42_arguments_and_the_version_41_shape() {
    let id = Id::new();
    let legacy = |name: &str| {
        serde_json::to_string(&serde_json::json!({
            "type": "command",
            "id": id,
            "command": {"name": name},
        }))
        .unwrap()
    };
    // Version 41 sent the digest commands as unit variants with no `args`.
    assert_eq!(
        parse_client_frame(&legacy("digest_snapshot")).unwrap(),
        ClientFrame::Command {
            id,
            command: CommandCall::DigestSnapshot { locale: None },
        }
    );
    assert_eq!(
        parse_client_frame(&legacy("digest_ack")).unwrap(),
        ClientFrame::Command {
            id,
            command: CommandCall::DigestAck { up_to_seq: None },
        }
    );
    // The strict decoder still refuses the legacy shape for every other
    // command, so the compatibility path cannot mask a missing argument.
    assert!(
        parse_client_frame(&legacy("board_list")).is_err(),
        "only the two legacy digest frames are normalized"
    );

    let current = serde_json::to_string(&ClientFrame::Command {
        id,
        command: CommandCall::DigestSnapshot {
            locale: Some("en".to_owned()),
        },
    })
    .unwrap();
    assert_eq!(
        parse_client_frame(&current).unwrap(),
        ClientFrame::Command {
            id,
            command: CommandCall::DigestSnapshot {
                locale: Some("en".to_owned()),
            },
        }
    );
    // A Seq value round-trips through the new cursor argument as well.
    let seq = crate::seq::Seq::from_i64(7).unwrap();
    let ack = serde_json::to_string(&ClientFrame::Command {
        id,
        command: CommandCall::DigestAck {
            up_to_seq: Some(seq),
        },
    })
    .unwrap();
    assert_eq!(
        parse_client_frame(&ack).unwrap(),
        ClientFrame::Command {
            id,
            command: CommandCall::DigestAck {
                up_to_seq: Some(seq),
            },
        }
    );
}

#[test]
fn a_subscription_defaults_to_history_and_can_request_the_tail() {
    let id = Id::new();
    let legacy: ClientFrame = serde_json::from_value(serde_json::json!({
        "type": "subscribe",
        "id": id,
    }))
    .unwrap();
    assert_eq!(
        legacy,
        ClientFrame::Subscribe {
            id,
            cursor: None,
            tail: false,
            limit: None,
        }
    );

    let tail: ClientFrame = serde_json::from_value(serde_json::json!({
        "type": "subscribe",
        "id": id,
        "tail": true,
    }))
    .unwrap();
    assert_eq!(
        tail,
        ClientFrame::Subscribe {
            id,
            cursor: None,
            tail: true,
            limit: None,
        }
    );
}

#[test]
fn bot_create_keeps_its_old_shape_without_a_computer() {
    let command = CommandCall::BotCreate(BotCreate {
        description: None,
        name: "Scout".to_owned(),
        computer: None,

        thinking: None,
        model: None,
        picture: None,

        instructions: None,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert!(
        !text.contains("\"computer\""),
        "an absent Computer is omitted"
    );

    let old: CommandCall =
        serde_json::from_str("{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\"}}").unwrap();
    assert_eq!(old, command);

    for (choice, wire) in [
        (BotComputer::Local, "local"),
        (BotComputer::Hosted, "hosted"),
    ] {
        let command = CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: Some(choice),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        });
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains(&format!("\"computer\":\"{wire}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    let computer = Id::new();
    let command = CommandCall::BotCreate(BotCreate {
        description: None,
        name: "Scout".to_owned(),
        computer: Some(BotComputer::Id(computer)),
        thinking: None,
        model: None,
        picture: None,
        instructions: None,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

    let unknown: Result<CommandCall, _> = serde_json::from_str(
        "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"computer\":\"mainframe\"}}",
    );
    assert!(unknown.is_err(), "an unknown choice is refused");
}

#[test]
fn bot_template_commands_round_trip_their_strict_payloads() {
    let bot = Id::new();
    let computer = Id::new();
    // `bot_template_export` defaults to the stored draft with no file named.
    let export = CommandCall::BotTemplateExport(BotTemplateExport {
        bot,
        raw: false,
        file: None,
    });
    assert_eq!(
        serde_json::from_value::<CommandCall>(serde_json::json!({
            "name": "bot_template_export",
            "args": {"bot": bot},
        }))
        .unwrap(),
        export
    );
    let text = serde_json::to_string(&export).unwrap();
    assert!(text.contains("\"name\":\"bot_template_export\""), "{text}");
    assert!(text.contains("\"raw\":false"), "{text}");
    assert!(!text.contains("\"file\""), "an absent file is omitted");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), export);
    // Raw export and stored-file export round-trip.
    for file in [None, Some("a".repeat(64))] {
        let command = CommandCall::BotTemplateExport(BotTemplateExport {
            bot,
            raw: true,
            file: file.clone(),
        });
        let text = serde_json::to_string(&command).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
        if let Some(file) = file {
            assert!(text.contains(&file), "{text}");
        }
    }

    let preview = CommandCall::BotTemplatePreview(BotTemplatePreview {
        file: Some("b".repeat(64)),
        url: None,
    });
    let text = serde_json::to_string(&preview).unwrap();
    assert!(text.contains("\"name\":\"bot_template_preview\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), preview);
    // The older file-only payload still parses as a stored file.
    assert_eq!(
        serde_json::from_value::<CommandCall>(serde_json::json!({
            "name": "bot_template_preview",
            "args": {"file": "b".repeat(64)},
        }))
        .unwrap(),
        preview
    );
    let preview_url = CommandCall::BotTemplatePreview(BotTemplatePreview {
        file: None,
        url: Some("https://pages.example.com/t/token".to_owned()),
    });
    let text = serde_json::to_string(&preview_url).unwrap();
    assert!(
        text.contains("\"url\":\"https://pages.example.com/t/token\""),
        "{text}"
    );
    assert!(!text.contains("\"file\""), "an absent file is omitted");
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        preview_url
    );
    assert_eq!(
        serde_json::from_value::<CommandCall>(serde_json::json!({
            "name": "bot_template_preview",
            "args": {"file": null, "url": "https://pages.example.com/t/token"},
        }))
        .unwrap(),
        preview_url,
        "an explicit null file is absent"
    );
    assert_eq!(
        serde_json::from_value::<CommandCall>(serde_json::json!({
            "name": "bot_template_preview",
            "args": {},
        }))
        .unwrap(),
        CommandCall::BotTemplatePreview(BotTemplatePreview {
            file: None,
            url: None,
        }),
        "the command handler decides that neither source is set"
    );

    let import = CommandCall::BotTemplateImport(BotTemplateImport {
        file: Some("c".repeat(64)),
        url: None,
        name: Some("Cart".to_owned()),
        computer: Some(computer),
        plugins: Some(vec!["office".to_owned()]),
    });
    let text = serde_json::to_string(&import).unwrap();
    assert!(text.contains("\"name\":\"bot_template_import\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), import);
    assert_eq!(
        serde_json::from_value::<CommandCall>(serde_json::json!({
            "name": "bot_template_import",
            "args": {"file": "c".repeat(64)},
        }))
        .unwrap(),
        CommandCall::BotTemplateImport(BotTemplateImport {
            file: Some("c".repeat(64)),
            url: None,
            name: None,
            computer: None,
            plugins: None,
        })
    );
    let minimal = serde_json::to_string(&CommandCall::BotTemplateImport(BotTemplateImport {
        file: Some("c".repeat(64)),
        url: None,
        name: None,
        computer: None,
        plugins: None,
    }))
    .unwrap();
    let minimal: serde_json::Value = serde_json::from_str(&minimal).unwrap();
    let args = minimal["args"].as_object().expect("the import args object");
    assert_eq!(
        args.keys().map(String::as_str).collect::<Vec<_>>(),
        ["file"],
        "absent optional fields are omitted"
    );
    // An explicit empty selection stays distinct from no selection at all:
    // an empty list enables every plugin off, while an absent one uses the
    // Space's default of enabling installed recommended plugins.
    let empty_plugins: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "bot_template_import",
        "args": {"file": "c".repeat(64), "plugins": []},
    }))
    .unwrap();
    assert_eq!(
        empty_plugins,
        CommandCall::BotTemplateImport(BotTemplateImport {
            file: Some("c".repeat(64)),
            url: None,
            name: None,
            computer: None,
            plugins: Some(Vec::new()),
        })
    );
    let round_trip = serde_json::to_string(&empty_plugins).unwrap();
    assert!(round_trip.contains("\"plugins\":[]"), "{round_trip}");
    assert_eq!(
        serde_json::from_str::<CommandCall>(&round_trip).unwrap(),
        empty_plugins
    );
    assert_ne!(
        empty_plugins,
        CommandCall::BotTemplateImport(BotTemplateImport {
            file: Some("c".repeat(64)),
            url: None,
            name: None,
            computer: None,
            plugins: None,
        })
    );
    let import_url = CommandCall::BotTemplateImport(BotTemplateImport {
        file: None,
        url: Some("https://pages.example.com/t/token".to_owned()),
        name: None,
        computer: None,
        plugins: None,
    });
    let text = serde_json::to_string(&import_url).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["args"]
            .as_object()
            .expect("the import args object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["url"],
        "a URL-only import omits the absent file"
    );
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        import_url
    );

    // Unknown fields and wrong types are refused, never ignored.
    for (name, args) in [
        (
            "bot_template_export",
            serde_json::json!({"bot": bot, "url": "https://x"}),
        ),
        (
            "bot_template_preview",
            serde_json::json!({"file": "x", "extra": true}),
        ),
        (
            "bot_template_preview",
            serde_json::json!({"url": "https://pages.example.com/t/token", "extra": true}),
        ),
        ("bot_template_preview", serde_json::json!({"file": 7})),
        (
            "bot_template_import",
            serde_json::json!({"file": "x", "raw": true}),
        ),
        (
            "bot_template_import",
            serde_json::json!({"url": "https://pages.example.com/t/token", "extra": true}),
        ),
        (
            "bot_template_import",
            serde_json::json!({"file": "x", "plugins": "office"}),
        ),
        (
            "bot_template_export",
            serde_json::json!({"bot": "not-an-id"}),
        ),
    ] {
        assert!(
            serde_json::from_value::<CommandCall>(serde_json::json!({
                "name": name,
                "args": args,
            }))
            .is_err(),
            "{name} {args}"
        );
    }
}

#[test]
fn bot_template_link_commands_round_trip_their_strict_payloads() {
    let bot = Id::new();
    let file = "a".repeat(64);

    let publish = CommandCall::BotTemplatePublish(BotTemplatePublish {
        bot,
        file: file.clone(),
    });
    let text = serde_json::to_string(&publish).unwrap();
    assert!(text.contains("\"name\":\"bot_template_publish\""), "{text}");
    assert!(text.contains(&format!("\"file\":\"{file}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), publish);

    let status = CommandCall::BotTemplateStatus(BotTemplateStatus { bot });
    let text = serde_json::to_string(&status).unwrap();
    assert!(text.contains("\"name\":\"bot_template_status\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), status);

    let revoke = CommandCall::BotTemplateRevoke(BotTemplateRevoke { bot });
    let text = serde_json::to_string(&revoke).unwrap();
    assert!(text.contains("\"name\":\"bot_template_revoke\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), revoke);

    // Unknown, missing, and wrongly typed fields are refused.
    for (name, args) in [
        (
            "bot_template_publish",
            serde_json::json!({"bot": bot, "file": file, "url": "https://x"}),
        ),
        ("bot_template_publish", serde_json::json!({"bot": bot})),
        ("bot_template_publish", serde_json::json!({"file": file})),
        (
            "bot_template_publish",
            serde_json::json!({"bot": "not-an-id", "file": file}),
        ),
        (
            "bot_template_status",
            serde_json::json!({"bot": bot, "extra": true}),
        ),
        ("bot_template_status", serde_json::json!({})),
        (
            "bot_template_revoke",
            serde_json::json!({"bot": bot, "now": true}),
        ),
        ("bot_template_revoke", serde_json::json!({})),
    ] {
        assert!(
            serde_json::from_value::<CommandCall>(serde_json::json!({
                "name": name,
                "args": args,
            }))
            .is_err(),
            "{name} {args}"
        );
    }
    // A link command always carries its arguments object.
    assert!(
        serde_json::from_str::<CommandCall>(r#"{"name":"bot_template_status"}"#).is_err(),
        "a link command without args is refused"
    );
}

#[test]
fn bot_create_carries_an_engine_tagged_picture_and_rejects_unknown_engines() {
    let command = CommandCall::BotCreate(BotCreate {
        description: None,
        name: "Scout".to_owned(),
        computer: None,
        thinking: None,
        model: None,
        picture: Some(BotPicture::Gummy {
            material: GummyMaterial::Galaxy,
        }),

        instructions: None,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert!(
        text.contains("\"picture\":{\"engine\":\"gummy\",\"material\":\"galaxy\"}"),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

    let without_picture: CommandCall =
        serde_json::from_str("{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\"}}").unwrap();
    let CommandCall::BotCreate(without_picture) = without_picture else {
        panic!("bot_create decodes to its parameters");
    };
    assert!(without_picture.picture.is_none());

    let unknown_engine: Result<CommandCall, _> = serde_json::from_str(
        "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"picture\":{\"engine\":\"dodecahedron\",\"colour\":\"violet\"}}}",
    );
    assert!(unknown_engine.is_err(), "an unknown engine is refused");

    let retired_dice: Result<BotPicture, _> =
        serde_json::from_str("{\"engine\":\"dice\",\"colour\":\"violet\",\"value\":20}");
    assert!(retired_dice.is_err(), "retired dice engine is refused");

    let bot_create_dice: Result<CommandCall, _> = serde_json::from_str(
        "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"picture\":{\"engine\":\"dice\",\"colour\":\"cyan\",\"value\":20}}}",
    );
    assert!(
        bot_create_dice.is_err(),
        "wire BotCreate must reject retired dice engine"
    );
    let bot_update_dice: Result<CommandCall, _> = serde_json::from_str(&format!(
        "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{}\",\"picture\":{{\"engine\":\"dice\",\"colour\":\"red\",\"value\":6}}}}}}",
        Id::new()
    ));
    assert!(
        bot_update_dice.is_err(),
        "wire BotUpdate must reject retired dice engine"
    );

    // Persisted historical dice records deterministically migrate to Gummy
    // while corrupt JSON and unknown engines still fail closed.
    for (colour, expected) in [
        ("red", GummyMaterial::Raspberry),
        ("magenta", GummyMaterial::Raspberry),
        ("cyan", GummyMaterial::SeaSalt),
        ("blue", GummyMaterial::SeaSalt),
        ("violet", GummyMaterial::Galaxy),
        ("black", GummyMaterial::Galaxy),
        ("gray", GummyMaterial::Galaxy),
        ("green", GummyMaterial::Lime),
        ("yellow", GummyMaterial::Amber),
        ("brown", GummyMaterial::Amber),
        ("orange", GummyMaterial::Peach),
        ("unknown_legacy", GummyMaterial::Raspberry),
    ] {
        let migrated = BotPicture::from_persisted_json(&format!(
            "{{\"engine\":\"dice\",\"colour\":\"{colour}\",\"value\":20}}"
        ))
        .unwrap();
        assert_eq!(migrated, BotPicture::Gummy { material: expected });
    }
    assert_eq!(
        BotPicture::from_persisted_json("{\"engine\":\"dice\"}").unwrap(),
        BotPicture::Gummy {
            material: GummyMaterial::Raspberry,
        }
    );
    assert!(BotPicture::from_persisted_json("{\"engine\":\"dodecahedron\"}").is_err());
    assert!(BotPicture::from_persisted_json("not-json").is_err());

    let grokbot = BotPicture::Grokbot {
        shape: GrokbotShape::Cloud,
        gaze: GrokbotGaze::Left,
        colour: BotPictureColour::Blue,
    };
    let grokbot_json = serde_json::to_string(&grokbot).unwrap();
    assert_eq!(
        grokbot_json,
        "{\"engine\":\"grokbot\",\"shape\":\"cloud\",\"gaze\":\"left\",\"colour\":\"blue\"}"
    );
    assert_eq!(
        serde_json::from_str::<BotPicture>(&grokbot_json).unwrap(),
        grokbot
    );
    assert!(grokbot.validate().is_ok());

    let bad_shape: Result<BotPicture, _> = serde_json::from_str(
        "{\"engine\":\"grokbot\",\"shape\":\"triangle\",\"gaze\":\"up\",\"colour\":\"blue\"}",
    );
    assert!(bad_shape.is_err(), "an unknown grokbot shape is refused");

    let bad_gaze: Result<BotPicture, _> = serde_json::from_str(
        "{\"engine\":\"grokbot\",\"shape\":\"blob\",\"gaze\":\"down\",\"colour\":\"blue\"}",
    );
    assert!(bad_gaze.is_err(), "an unknown grokbot gaze is refused");

    let cat_ears = BotPicture::CatEars {
        cat: CatEarsId::Perch,
        colour: BotPictureColour::Violet,
    };
    let cat_ears_json = serde_json::to_string(&cat_ears).unwrap();
    assert_eq!(
        cat_ears_json,
        "{\"engine\":\"cat_ears\",\"cat\":\"perch\",\"colour\":\"violet\"}"
    );
    assert_eq!(
        serde_json::from_str::<BotPicture>(&cat_ears_json).unwrap(),
        cat_ears
    );
    assert!(cat_ears.validate().is_ok());

    let cat_coats = BotPicture::CatCoats {
        cat: CatCoatsId::Calico,
    };
    let cat_coats_json = serde_json::to_string(&cat_coats).unwrap();
    assert_eq!(
        cat_coats_json,
        "{\"engine\":\"cat_coats\",\"cat\":\"calico\"}"
    );
    assert_eq!(
        serde_json::from_str::<BotPicture>(&cat_coats_json).unwrap(),
        cat_coats
    );
    assert!(cat_coats.validate().is_ok());

    let bad_cat: Result<BotPicture, _> =
        serde_json::from_str("{\"engine\":\"cat_coats\",\"cat\":\"sphynx\"}");
    assert!(bad_cat.is_err(), "an unknown cat coat is refused");

    let pixel_guild = BotPicture::PixelGuild {
        companion: PixelGuildCompanion::Dragon,
        variant: PixelGuildVariant::B,
    };
    let pixel_json = serde_json::to_string(&pixel_guild).unwrap();
    assert_eq!(
        pixel_json,
        "{\"engine\":\"pixel_guild\",\"companion\":\"dragon\",\"variant\":\"b\"}"
    );
    assert_eq!(
        serde_json::from_str::<BotPicture>(&pixel_json).unwrap(),
        pixel_guild
    );
    assert!(pixel_guild.validate().is_ok());

    let bad_companion: Result<BotPicture, _> = serde_json::from_str(
        "{\"engine\":\"pixel_guild\",\"companion\":\"slime\",\"variant\":\"a\"}",
    );
    assert!(
        bad_companion.is_err(),
        "an unknown pixel guild companion is refused"
    );

    let bad_variant: Result<BotPicture, _> = serde_json::from_str(
        "{\"engine\":\"pixel_guild\",\"companion\":\"dragon\",\"variant\":\"c\"}",
    );
    assert!(
        bad_variant.is_err(),
        "an unknown pixel guild variant is refused"
    );

    let gummy = BotPicture::Gummy {
        material: GummyMaterial::SeaSalt,
    };
    let gummy_json = serde_json::to_string(&gummy).unwrap();
    assert_eq!(
        gummy_json,
        "{\"engine\":\"gummy\",\"material\":\"sea_salt\"}"
    );
    assert_eq!(
        serde_json::from_str::<BotPicture>(&gummy_json).unwrap(),
        gummy
    );
    assert!(gummy.validate().is_ok());

    let bad_material: Result<BotPicture, _> =
        serde_json::from_str("{\"engine\":\"gummy\",\"material\":\"mint\"}");
    assert!(
        bad_material.is_err(),
        "an unknown gummy material is refused"
    );
    let gummy_materials: std::collections::BTreeSet<_> = GummyMaterial::ALL
        .iter()
        .map(|material| serde_json::to_string(material).unwrap())
        .collect();
    assert_eq!(
        gummy_materials.len(),
        GummyMaterial::ALL.len(),
        "every gummy material is distinct"
    );

    let vermilion = BotPicture::Vermilion;
    let vermilion_json = serde_json::to_string(&vermilion).unwrap();
    assert_eq!(vermilion_json, "{\"engine\":\"vermilion\"}");
    assert_eq!(
        serde_json::from_str::<BotPicture>(&vermilion_json).unwrap(),
        vermilion
    );
    assert!(vermilion.validate().is_ok());
}

#[test]
fn bot_update_carries_a_model_and_thinking() {
    let (bot, model) = (Id::new(), Id::new());
    let update = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: Some(model),
        thinking: Some(ThinkingLevel::Low),
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let text = serde_json::to_string(&update).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
    let old: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        old,
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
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
            response_mode: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    );
}

#[test]
fn a_bot_update_can_reset_a_choice() {
    let bot = Id::new();
    let reset = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: None,
        reset_model: true,
        reset_thinking: true,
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
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let text = serde_json::to_string(&reset).unwrap();
    assert!(text.contains("\"reset_model\":true"), "{text}");
    assert!(text.contains("\"reset_thinking\":true"), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), reset);

    // An update written before the flags sends neither: they read false,
    // so such a client never clears a choice.
    let old: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\",\"model\":\"{}\"}}}}",
        Id::new()
    ))
    .unwrap();
    let CommandCall::BotUpdate(old) = old else {
        panic!("bot_update decodes to its parameters");
    };
    assert!(!old.reset_model);
    assert!(!old.reset_thinking);
}

#[test]
fn a_bot_update_names_its_new_name_when_it_has_one() {
    let bot = Id::new();
    let named = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: Some("Scout".to_owned()),
        reset_model: false,
        reset_thinking: false,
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
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let text = serde_json::to_string(&named).unwrap();
    assert!(text.contains("\"name\":\"Scout\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), named);

    // A client written before the name field sends the old shape: an
    // absent name leaves the Bot's name unchanged.
    let old: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        old,
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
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
            response_mode: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    );
}

#[test]
fn the_default_mapping_names_the_value_each_level_sends() {
    let openai = Thinking::defaults(ProviderProtocol::ChatCompletions);
    assert_eq!(
        openai.api_for(ThinkingLevel::High),
        Some(Some(&ThinkingApi::Text("high".to_owned())))
    );
    assert_eq!(openai.api_for(ThinkingLevel::Off), Some(None));
    assert_eq!(
        openai.api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Text("max".to_owned())))
    );
    assert_eq!(openai.levels(), ThinkingLevel::ALL.to_vec());
    assert!(openai.is_thinking());

    let responses = Thinking::defaults(ProviderProtocol::OpenAiResponses);
    assert_eq!(responses.levels(), openai.levels());
    assert_eq!(
        responses.api_for(ThinkingLevel::Low),
        Some(Some(&ThinkingApi::Text("low".to_owned())))
    );

    let anthropic = Thinking::defaults(ProviderProtocol::AnthropicMessages);
    assert_eq!(
        anthropic.api_for(ThinkingLevel::Minimal),
        Some(Some(&ThinkingApi::Tokens(1024)))
    );
    assert_eq!(
        anthropic.api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Tokens(16384)))
    );
    assert_eq!(anthropic.api_for(ThinkingLevel::Off), Some(None));

    let restricted = anthropic.restrict(&[ThinkingLevel::Off, ThinkingLevel::High]);
    assert_eq!(
        restricted.levels(),
        vec![ThinkingLevel::Off, ThinkingLevel::High]
    );
    assert_eq!(
        restricted.api_for(ThinkingLevel::Low),
        None,
        "a level outside the restriction is not offered"
    );
}

#[test]
fn review_thinking_picks_the_cheapest_control_from_the_mapping() {
    let openai = Thinking::defaults(ProviderProtocol::OpenAiResponses);
    let resolved = review_thinking(
        ProviderProtocol::OpenAiResponses,
        Some(&openai),
        ReviewEffortSupport::ExplicitNone,
    );
    assert_eq!(resolved.effort.as_deref(), Some("none"));
    assert_eq!(resolved.label, "none");
    assert!(!resolved.thinking_required);

    let anthropic = Thinking::defaults(ProviderProtocol::AnthropicMessages);
    let resolved = review_thinking(
        ProviderProtocol::AnthropicMessages,
        Some(&anthropic),
        ReviewEffortSupport::ExplicitNone,
    );
    assert_eq!(resolved.effort, None);
    assert_eq!(resolved.label, "off");
    assert!(!resolved.thinking_required);

    let resolved = review_thinking(
        ProviderProtocol::ChatCompletions,
        None,
        ReviewEffortSupport::Declared,
    );
    assert_eq!(resolved.effort, None);
    assert_eq!(resolved.label, "none");
    assert!(!resolved.thinking_required);

    // A catalog Model without an explicit `"none"` effort sends its lowest
    // declared non-Off level and reserves room for reasoning tokens.
    let resolved = review_thinking(
        ProviderProtocol::OpenAiResponses,
        Some(&openai),
        ReviewEffortSupport::Declared,
    );
    assert_eq!(resolved.effort.as_deref(), Some("minimal"));
    assert_eq!(resolved.label, "minimal");
    assert!(resolved.thinking_required);

    // A reasoning Model whose catalog entry declares no effort values omits
    // the field rather than sending an unverified `"none"` or `"minimal"`.
    let resolved = review_thinking(
        ProviderProtocol::ChatCompletions,
        Some(&openai),
        ReviewEffortSupport::Unspecified,
    );
    assert_eq!(resolved.effort, None);
    assert_eq!(resolved.label, "none");
    assert!(resolved.thinking_required);

    let forced = Thinking {
        levels: vec![
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Text("high".to_owned())),
            },
            ThinkingOption {
                level: ThinkingLevel::Low,
                api: Some(ThinkingApi::Text("low".to_owned())),
            },
        ],
    };
    let resolved = review_thinking(
        ProviderProtocol::ChatCompletions,
        Some(&forced),
        ReviewEffortSupport::Declared,
    );
    assert_eq!(resolved.effort.as_deref(), Some("low"));
    assert_eq!(resolved.label, "low");
    assert!(resolved.thinking_required);

    // Explicit none support still respects a custom mapping that does not
    // offer `Off`: the cheapest offered level is used instead.
    let resolved = review_thinking(
        ProviderProtocol::ChatCompletions,
        Some(&forced),
        ReviewEffortSupport::ExplicitNone,
    );
    assert_eq!(resolved.effort.as_deref(), Some("low"));
    assert!(resolved.thinking_required);

    // A mapping with no non-Off level omits reasoning control but keeps the
    // wider budget, because the Model is still a reasoning Model.
    let off_only = Thinking {
        levels: vec![ThinkingOption {
            level: ThinkingLevel::Off,
            api: None,
        }],
    };
    let resolved = review_thinking(
        ProviderProtocol::ChatCompletions,
        Some(&off_only),
        ReviewEffortSupport::Declared,
    );
    assert_eq!(resolved.effort, None);
    assert!(resolved.thinking_required);
}

#[test]
fn adapting_a_thinking_mapping_preserves_levels_and_compatible_values() {
    let custom_openai = Thinking {
        levels: vec![
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::Low,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Text("xhigh".to_owned())),
            },
        ],
    };
    assert!(custom_openai.is_compatible_with(ProviderProtocol::ChatCompletions));
    assert!(custom_openai.is_compatible_with(ProviderProtocol::OpenAiResponses));
    assert!(!custom_openai.is_compatible_with(ProviderProtocol::AnthropicMessages));

    // Moving across OpenAI-family protocols preserves custom effort spelling.
    assert_eq!(
        custom_openai.adapt_to_protocol(ProviderProtocol::OpenAiResponses),
        custom_openai
    );

    // Moving to Anthropic preserves offered levels and explicit `None`, while
    // converting the incompatible text effort into Anthropic's default budget.
    let adapted_anthropic = custom_openai.adapt_to_protocol(ProviderProtocol::AnthropicMessages);
    assert!(adapted_anthropic.is_compatible_with(ProviderProtocol::AnthropicMessages));
    assert_eq!(
        adapted_anthropic.levels,
        vec![
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::Low,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Tokens(8192)),
            },
        ]
    );

    // Moving back to OpenAI Responses converts budgets to effort defaults.
    let adapted_openai = adapted_anthropic.adapt_to_protocol(ProviderProtocol::OpenAiResponses);
    assert!(adapted_openai.is_compatible_with(ProviderProtocol::OpenAiResponses));
    assert_eq!(
        adapted_openai.levels,
        vec![
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::Low,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Text("high".to_owned())),
            },
        ]
    );

    // Blank/whitespace text values normalize to `None` on every protocol, and
    // unsorted levels are returned in cheapest-first order.
    let blank_and_unsorted = Thinking {
        levels: vec![
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Text("  ".to_owned())),
            },
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: Some(ThinkingApi::Text(String::new())),
            },
        ],
    };
    assert!(blank_and_unsorted.is_compatible_with(ProviderProtocol::ChatCompletions));
    assert!(blank_and_unsorted.is_compatible_with(ProviderProtocol::AnthropicMessages));
    assert_eq!(
        blank_and_unsorted
            .adapt_to_protocol(ProviderProtocol::AnthropicMessages)
            .levels,
        vec![
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::High,
                api: None,
            },
        ]
    );
}

#[test]
fn provider_protocols_and_thinking_levels_round_trip() {
    for (protocol, wire) in [
        (ProviderProtocol::ChatCompletions, "chat_completions"),
        (ProviderProtocol::OpenAiResponses, "openai_responses"),
        (ProviderProtocol::AnthropicMessages, "anthropic_messages"),
    ] {
        assert_eq!(
            serde_json::to_value(protocol).unwrap(),
            serde_json::json!(wire)
        );
    }
    for (level, wire) in [
        (ThinkingLevel::Off, "off"),
        (ThinkingLevel::Minimal, "minimal"),
        (ThinkingLevel::Low, "low"),
        (ThinkingLevel::Medium, "medium"),
        (ThinkingLevel::High, "high"),
        (ThinkingLevel::Max, "max"),
    ] {
        assert_eq!(
            serde_json::to_value(level).unwrap(),
            serde_json::json!(wire)
        );
    }

    let old_bot: BotCreate = serde_json::from_value(serde_json::json!({"name": "Scout"})).unwrap();
    assert_eq!(old_bot.thinking, None);
}

#[test]
fn a_message_send_round_trips() {
    let chat = Id::new();
    let plain = CommandCall::MessageSend(MessageSend {
        chat,
        text: "hello".to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    });
    let text = serde_json::to_string(&plain).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), plain);
    assert!(
        !text.contains("\"file\""),
        "a Message without a File omits it"
    );
    assert!(
        !text.contains("cwd_writable"),
        "a Message without a directory omits its authorization"
    );
    assert!(
        !text.contains("\"locale\""),
        "a Message without a UI locale omits it"
    );

    let file = CommandCall::MessageSend(MessageSend {
        chat,
        text: String::new(),
        file: Some(Id::new()),
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    });
    let text = serde_json::to_string(&file).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), file);

    // A request that names a directory can say it authorizes writing there.
    let directory = CommandCall::MessageSend(MessageSend {
        chat,
        text: "work".to_owned(),
        file: None,
        files: Vec::new(),
        cwd: Some("/data/project".to_owned()),
        cwd_writable: Some(true),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    });
    let text = serde_json::to_string(&directory).unwrap();
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        directory
    );
    assert!(text.contains("\"cwd_writable\":true"));
    // A request from a Client written before the field existed decodes with
    // no authorization, so the Space can refuse it as an old form.
    let old = serde_json::json!({
        "name": "message_send",
        "args": {
            "chat": chat,
            "text": "work",
            "cwd": "/data/project",
        },
    });
    let CommandCall::MessageSend(sent) = serde_json::from_value(old).unwrap() else {
        panic!("the old form still decodes as a Message");
    };
    assert_eq!(sent.cwd_writable, None);
    assert!(sent.mentions.is_empty());
    assert!(!sent.all_bots);
    assert_eq!(sent.reply_to, None);
    assert_eq!(
        sent.locale, None,
        "a Client written before locale existed decodes without one"
    );

    // A Client that knows its UI language sends it beside the Message; an
    // older Space ignores the additive field, and this one records it.
    let localized = CommandCall::MessageSend(MessageSend {
        chat,
        text: "hi".to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: Some("zh-CN".to_owned()),
    });
    let text = serde_json::to_string(&localized).unwrap();
    assert!(text.contains("\"locale\":\"zh-CN\""), "{text}");
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        localized
    );

    let addressed = CommandCall::MessageSend(MessageSend {
        chat,
        text: "@all".to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: vec![Id::new()],
        all_bots: true,
        reply_to: Some(Id::new()),
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    });
    let text = serde_json::to_string(&addressed).unwrap();
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        addressed
    );
}

#[test]
fn old_hello_and_protocol_error_frames_still_decode() {
    let client: ClientFrame = serde_json::from_str(r#"{"type":"hello","version":19}"#).unwrap();
    assert_eq!(
        client,
        ClientFrame::Hello {
            version: 19,
            capabilities: Vec::new(),
            time_zone: None,
            release: None,
        }
    );

    let server: ServerFrame = serde_json::from_str(r#"{"type":"hello","version":19}"#).unwrap();
    assert_eq!(
        server,
        ServerFrame::Hello {
            version: 19,
            capabilities: Vec::new(),
            release: None,
        }
    );

    let error: ServerFrame = serde_json::from_str(
        r#"{"type":"protocol_error","message":"the first frame must be hello"}"#,
    )
    .unwrap();
    assert_eq!(
        error,
        ServerFrame::ProtocolError {
            message: "the first frame must be hello".to_owned(),
            code: None,
            release: None,
        }
    );
}

#[test]
fn mcp_add_defaults_to_registration_and_can_request_a_probe() {
    let legacy: McpAdd = serde_json::from_str(
        r#"{"name":"docs","url":"https://mcp.example.com/mcp","scope":"space"}"#,
    )
    .unwrap();
    assert!(
        !legacy.probe_only,
        "an older client still registers the server"
    );
    let text = serde_json::to_string(&CommandCall::McpAdd(legacy)).unwrap();
    assert!(!text.contains("probe_only"), "{text}");

    let probe: McpAdd = serde_json::from_str(
        r#"{"name":"docs","url":"https://mcp.example.com/mcp","scope":"space","probe_only":true}"#,
    )
    .unwrap();
    assert!(probe.probe_only);
    let text = serde_json::to_string(&CommandCall::McpAdd(probe)).unwrap();
    assert!(text.contains("\"probe_only\":true"), "{text}");
}

#[test]
fn mcp_oauth_client_commands_round_trip_without_printing_the_secret() {
    let server = Id::new();
    let sentinel = "oauth-client-secret-42";
    let set = CommandCall::McpOAuthClientSet {
        server,
        scope: None,
        client_id: "client-1".to_owned(),
        client_secret: Some(VaultSecret::from(sentinel.to_owned())),
        scopes: Some("mail.read mail.send".to_owned()),
        auth_method: Some(crate::record::OAuthTokenAuthMethod::ClientSecretPost),
        send_resource: Some(false),
    };
    let text = serde_json::to_string(&set).unwrap();
    // The wire names are pinned: serde's snake_case would spell the acronym
    // as `mcp_o_auth_client_set`.
    assert!(text.contains("\"name\":\"mcp_oauth_client_set\""), "{text}");
    // The secret stays a plain string on the wire, but a formatted command
    // never prints it.
    assert!(text.contains(sentinel), "{text}");
    let debug = format!("{set:?}");
    assert!(!debug.contains(sentinel), "{debug}");
    assert!(debug.contains("VaultSecret(..)"), "{debug}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), set);

    // An absent secret and scope are omitted, and a public client decodes.
    let public: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"mcp_oauth_client_set\",\"args\":{{\"server\":\"{server}\",\
         \"client_id\":\"client-2\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        public,
        CommandCall::McpOAuthClientSet {
            server,
            scope: None,
            client_id: "client-2".to_owned(),
            client_secret: None,
            scopes: None,
            auth_method: None,
            send_resource: None,
        }
    );
    // A caller that names the new options round-trips them, while an older
    // caller that omits both keeps the historical defaults.
    assert!(text.contains("\"auth_method\":\"client_secret_post\""));
    assert!(text.contains("\"send_resource\":false"));

    for (command, name) in [
        (
            CommandCall::McpOAuthClientClear {
                server,
                scope: None,
            },
            "mcp_oauth_client_clear",
        ),
        (CommandCall::McpOAuthInfo { server }, "mcp_oauth_info"),
    ] {
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains(&format!("\"name\":\"{name}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }
}

#[test]
fn vault_commands_round_trip() {
    let list = CommandCall::VaultList { chat: None };
    let text = serde_json::to_string(&list).unwrap();
    assert_eq!(text, "{\"name\":\"vault_list\",\"args\":{}}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

    // The Chat form reads every request of that Chat, answered or not.
    let chat = Id::new();
    let list = CommandCall::VaultList { chat: Some(chat) };
    let text = serde_json::to_string(&list).unwrap();
    assert!(text.contains(&format!("\"chat\":\"{chat}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

    let set = CommandCall::VaultSet(VaultSet {
        kind: crate::vault::VaultKind::Secret,
        name: "site-api-key".to_owned(),
        label: "Site API key".to_owned(),
        hint: "For the site's API".to_owned(),
        value: Some("sk-live-4f2c".to_owned().into()),
        template: None,
        schema: None,
        values: None,
        secrets: None,
        bots: None,
    });
    let text = serde_json::to_string(&set).unwrap();
    assert!(text.contains("\"name\":\"vault_set\""), "{text}");
    assert!(text.contains("\"kind\":\"secret\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), set);

    let entry = Id::new();
    let remove = CommandCall::VaultRemove { entry };
    let text = serde_json::to_string(&remove).unwrap();
    assert!(text.contains("\"name\":\"vault_remove\""), "{text}");
    assert!(text.contains(&format!("\"entry\":\"{entry}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);

    let request = Id::new();
    let submit = CommandCall::VaultSubmit {
        request,
        value: "sk-live-4f2c".to_owned().into(),
    };
    let text = serde_json::to_string(&submit).unwrap();
    assert!(text.contains("\"name\":\"vault_submit\""), "{text}");
    assert!(
        text.contains(&format!("\"request\":\"{request}\"")),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), submit);

    // The newer answer shape carries the schema fields, a grant, or a one-off
    // save; a Space that does not know it refuses the command.
    let scoped = CommandCall::VaultSubmitScoped(VaultSubmission {
        request,
        value: None,
        secrets: Some(std::collections::BTreeMap::from([(
            "private_key".to_owned(),
            "-----BEGIN KEY-----".to_owned().into(),
        )])),
        values: Some(std::collections::BTreeMap::from([(
            "host".to_owned(),
            serde_json::json!("10.0.1.5"),
        )])),
        grant: None,
        ephemeral: true,
    });
    let text = serde_json::to_string(&scoped).unwrap();
    assert!(text.contains("\"name\":\"vault_submit_scoped\""), "{text}");
    assert!(text.contains("\"ephemeral\":true"), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), scoped);

    let decline = CommandCall::VaultDecline { request };
    let text = serde_json::to_string(&decline).unwrap();
    assert!(text.contains("\"name\":\"vault_decline\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), decline);

    // An update names one field and keeps the rest recorded.
    let update = CommandCall::VaultUpdate(VaultUpdate {
        entry,
        label: Some("Production key".to_owned()),
        hint: None,
        bots: None,
        values: None,
        expected_bots: None,
    });
    let text = serde_json::to_string(&update).unwrap();
    assert!(text.contains("\"name\":\"vault_update\""), "{text}");
    assert!(text.contains("\"label\":\"Production key\""), "{text}");
    assert!(!text.contains("\"hint\""), "an absent field is omitted");
    assert!(!text.contains("\"bots\""), "an absent field is omitted");
    assert!(
        !text.contains("\"expected_bots\""),
        "an absent snapshot is omitted"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);

    for bots in [
        crate::vault::VaultBots::All,
        crate::vault::VaultBots::Chosen(vec![Id::new()]),
    ] {
        let update = CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: Some("Use it for deploys".to_owned()),
            bots: Some(bots),
            values: None,
            expected_bots: None,
        });
        let text = serde_json::to_string(&update).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
    }
    // The Bots list the caller last read travels with the edit so the Space
    // can refuse a write based on another one.
    for expected in [
        crate::vault::VaultBots::All,
        crate::vault::VaultBots::Chosen(vec![Id::new()]),
    ] {
        let update = CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(crate::vault::VaultBots::All),
            values: None,
            expected_bots: Some(expected),
        });
        let text = serde_json::to_string(&update).unwrap();
        assert!(text.contains("\"expected_bots\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
    }
    // A caller written before the snapshot existed still parses: the field is
    // optional.
    let without = serde_json::from_str::<VaultUpdate>(&format!(
        "{{\"entry\":\"{entry}\",\"label\":\"Key\"}}"
    ))
    .unwrap();
    assert_eq!(without.expected_bots, None);
    // An update that names no field still parses; the Space refuses it
    // with an invalid-argument error instead of changing nothing silently.
    let empty: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"vault_update\",\"args\":{{\"entry\":\"{entry}\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        empty,
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: None,
            values: None,
            expected_bots: None,
        })
    );

    let replace = CommandCall::VaultReplace {
        entry,
        value: Some("sk-live-9b31".to_owned().into()),
        secrets: None,
    };
    let text = serde_json::to_string(&replace).unwrap();
    assert!(text.contains("\"name\":\"vault_replace\""), "{text}");
    assert!(text.contains(&format!("\"entry\":\"{entry}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), replace);

    // The parameters are strict: a field the command does not name is
    // refused instead of silently ignored.
    let unknown = serde_json::from_str::<VaultSet>(
        "{\"kind\":\"secret\",\"name\":\"key\",\"label\":\"Key\",\"hint\":\"Use it\",\
         \"value\":\"v\",\"surprise\":true}",
    );
    assert!(unknown.is_err(), "a Vault set carries exactly its fields");
    let unknown = serde_json::from_str::<VaultUpdate>(&format!(
        "{{\"entry\":\"{entry}\",\"label\":\"Key\",\"value\":\"v\"}}"
    ));
    assert!(
        unknown.is_err(),
        "a Vault update carries exactly its fields"
    );
}

#[test]
fn a_vault_value_never_prints_but_keeps_its_wire_shape() {
    // The sentinel appears in no other field, so a formatted command that
    // holds it is printing the value.
    let sentinel = "sk-sentinel/4f2c+9b31=";
    // A path that formats a command could also hold an encoded copy of the
    // bytes; none of the standard spellings may appear either.
    let encoded = [
        "c2stc2VudGluZWwvNGYyYys5YjMxPQ==",
        "c2stc2VudGluZWwvNGYyYys5YjMxPQ",
        "sk-sentinel%2F4f2c%2B9b31%3D",
    ];
    let request = Id::new();
    let entry = Id::new();
    let set = CommandCall::VaultSet(VaultSet {
        kind: crate::vault::VaultKind::Secret,
        name: "site-api-key".to_owned(),
        label: "Site API key".to_owned(),
        hint: "For the site's API".to_owned(),
        value: Some(sentinel.to_owned().into()),
        template: None,
        schema: None,
        values: None,
        secrets: None,
        bots: None,
    });
    let submit = CommandCall::VaultSubmit {
        request,
        value: sentinel.to_owned().into(),
    };
    let replace = CommandCall::VaultReplace {
        entry,
        value: Some(sentinel.to_owned().into()),
        secrets: None,
    };

    // The wire keeps the value: the Space seals it and a replay answers
    // with the result the record holds.
    for command in [&set, &submit, &replace] {
        let wire = serde_json::to_string(command).unwrap();
        assert!(wire.contains(sentinel), "{wire}");
        assert_eq!(
            &serde_json::from_str::<CommandCall>(&wire).unwrap(),
            command
        );
    }

    // Debug prints the wrapper's placeholder, never its bytes.
    let value = VaultSecret::from(sentinel.to_owned());
    assert_eq!(value.as_str(), sentinel);
    assert_eq!(value.clone().into_inner(), sentinel);
    for text in [
        format!("{value:?}"),
        format!("{set:?}"),
        format!("{submit:?}"),
        format!("{replace:?}"),
    ] {
        assert!(!text.contains(sentinel), "{text}");
        for form in encoded {
            assert!(!text.contains(form), "{text}");
        }
    }
    assert!(
        format!("{submit:?}").contains("VaultSecret(..)"),
        "a formatted command says what it withholds"
    );
}

#[test]
fn a_usage_summary_request_omits_the_default_kind_family() {
    // An N-1 Space rejects unknown fields, so the default `all` family must
    // stay off the wire while an explicit filter still travels.
    let default_request = super::UsageSummaryRequest::default();
    let value = serde_json::to_value(&default_request).unwrap();
    assert!(
        value.get("kind").is_none(),
        "the default family must not be serialized: {value}"
    );
    let parsed: super::UsageSummaryRequest =
        serde_json::from_value(serde_json::json!({"scope": "me", "period": "month"})).unwrap();
    assert_eq!(parsed.kind, crate::usage::UsageKindFilter::All);

    let model_request = super::UsageSummaryRequest {
        kind: crate::usage::UsageKindFilter::Model,
        ..super::UsageSummaryRequest::default()
    };
    assert_eq!(
        serde_json::to_value(&model_request).unwrap()["kind"],
        serde_json::json!("model")
    );
}

#[test]
fn a_model_usage_row_reads_an_older_answer_and_omits_an_unknown_provider() {
    // A newer client reads an older Space's answer, which has no provider_id.
    let legacy: super::ModelUsageRow = serde_json::from_value(serde_json::json!({
        "provider_scope": "space",
        "provider_name": "Space",
        "model_name": "model",
        "calls": 1,
        "usage": {
            "uncached_input": 1,
            "cache_read": 0,
            "cache_write": 0,
            "output": 0,
            "reasoning": 0
        },
        "cost_micro_usd": 1,
        "cache_savings_micro_usd": 0,
        "unpriced_calls": 0
    }))
    .expect("an older ModelUsageRow");
    assert_eq!(legacy.provider_id, None);
    // A withheld or absent id stays off the wire, so an unchanged report keeps
    // its previous shape while an old reader ignores a new field.
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("provider_id")
            .is_none()
    );
    let id = Id::new();
    let row = super::ModelUsageRow {
        provider_id: Some(id),
        ..legacy
    };
    assert_eq!(
        serde_json::to_value(&row).unwrap()["provider_id"],
        serde_json::json!(id)
    );
}

#[test]
fn a_message_send_result_ignores_fields_a_later_release_adds() {
    // A previous-release CLI reads this result through its own strict type;
    // a Space one release ahead may widen it without failing that read.
    let result: super::MessageSendResult = serde_json::from_value(serde_json::json!({
        "message": Id::new(),
        "sender": Id::new(),
        "targets": [],
        "future_field": "value",
    }))
    .expect("a later release's MessageSendResult field is ignored");

    assert!(result.targets.is_empty());
}

#[test]
fn bot_and_computer_commands_carry_no_per_bot_working_folder() {
    let old: CommandCall =
        serde_json::from_str(r#"{"name":"bot_create","args":{"name":"Scout"}}"#).unwrap();
    let CommandCall::BotCreate(create) = old else {
        panic!("bot_create decodes to its parameters");
    };
    assert_eq!(create.name, "Scout");

    // A client from before the working folder was retired still deserializes;
    // the removed keys are ignored.
    let legacy: CommandCall = serde_json::from_str(&format!(
        r#"{{"name":"bot_update","args":{{"bot":"{}","working_dir":"/home/ada/project","clear_working_dir":true}}}}"#,
        Id::new()
    ))
    .unwrap();
    let CommandCall::BotUpdate(legacy) = legacy else {
        panic!("bot_update decodes to its parameters");
    };
    let text = serde_json::to_string(&CommandCall::BotUpdate(legacy)).unwrap();
    assert!(!text.contains("working_dir"), "{text}");

    let computer = Id::new();
    let update: CommandCall = serde_json::from_str(&format!(
        r#"{{"name":"computer_update","args":{{"computer":"{computer}","working_dir":"/home/ada/project"}}}}"#
    ))
    .unwrap();
    let CommandCall::ComputerUpdate(update) = update else {
        panic!("computer_update decodes to its parameters");
    };
    assert_eq!(update.computer, computer);
    assert_eq!(
        update.sharing, None,
        "an omitted sharing leaves it unchanged"
    );
    assert_eq!(update.working_dir.as_deref(), Some("/home/ada/project"));
    let text = serde_json::to_string(&CommandCall::ComputerUpdate(update)).unwrap();
    assert!(
        text.contains("\"working_dir\":\"/home/ada/project\""),
        "{text}"
    );
    assert!(!text.contains("\"sharing\""), "{text}");

    // N-1 clients sending the legacy `workspace` key still decode cleanly.
    let legacy_alias: CommandCall = serde_json::from_str(&format!(
        r#"{{"name":"computer_update","args":{{"computer":"{computer}","workspace":"/home/ada/legacy"}}}}"#
    ))
    .unwrap();
    let CommandCall::ComputerUpdate(legacy_alias) = legacy_alias else {
        panic!("computer_update legacy alias decodes");
    };
    assert_eq!(
        legacy_alias.working_dir.as_deref(),
        Some("/home/ada/legacy")
    );

    let sharing: CommandCall = serde_json::from_str(&format!(
        r#"{{"name":"computer_update","args":{{"computer":"{computer}","sharing":"shared"}}}}"#
    ))
    .unwrap();
    let CommandCall::ComputerUpdate(sharing) = sharing else {
        panic!("computer_update decodes to its parameters");
    };
    assert_eq!(
        sharing.sharing,
        Some(crate::record::ComputerSharing::Shared)
    );
    assert_eq!(sharing.working_dir, None);

    // Historical requests that set or clear the default working folder still
    // deserialize; the retired keys are ignored.
    let legacy: CommandCall = serde_json::from_str(&format!(
        r#"{{"name":"computer_update","args":{{"computer":"{computer}","default_working_dir":"/home/ada/project","clear_default_working_dir":true}}}}"#
    ))
    .unwrap();
    let CommandCall::ComputerUpdate(legacy) = legacy else {
        panic!("computer_update decodes to its parameters");
    };
    assert_eq!(legacy.working_dir, None);
}

#[test]
fn computer_add_keeps_its_legacy_wire_shape_and_reads_the_grant_choice() {
    // A command recorded before `grant_primary` existed must deserialize,
    // serialize back unchanged so its replay fingerprint is preserved, and
    // mean the historical grant. An explicit false travels as written.
    let legacy: CommandCall =
        serde_json::from_str(r#"{"name":"computer_add","args":{"code":"ABCD-2345"}}"#).unwrap();
    assert_eq!(
        legacy,
        CommandCall::ComputerAdd {
            code: "ABCD-2345".to_owned(),
            grant_primary: None,
        }
    );
    assert_eq!(
        serde_json::to_value(&legacy).unwrap(),
        serde_json::json!({
            "name": "computer_add",
            "args": { "code": "ABCD-2345" },
        })
    );
    let explicit: CommandCall = serde_json::from_str(
        r#"{"name":"computer_add","args":{"code":"ABCD-2345","grant_primary":false}}"#,
    )
    .unwrap();
    assert_eq!(
        explicit,
        CommandCall::ComputerAdd {
            code: "ABCD-2345".to_owned(),
            grant_primary: Some(false),
        }
    );
    assert_eq!(
        serde_json::to_value(&explicit).unwrap()["args"]["grant_primary"],
        serde_json::json!(false)
    );
}

#[test]
fn credential_wire_values_zeroize_on_drop() {
    assert!(
        std::mem::needs_drop::<VaultSecret>(),
        "a VaultSecret clears its string when dropped"
    );
    assert!(
        std::mem::needs_drop::<crate::surface::SshAuthInput>(),
        "an SshAuthInput clears its credential strings when dropped"
    );
}

#[test]
fn computer_mcp_config_commands_carry_the_complete_owner_table() {
    let computer = Id::new();
    let get = CommandCall::ComputerMcpConfigGet { computer };
    let wire = serde_json::to_value(&get).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "name": "computer_mcp_config_get",
            "args": { "computer": computer },
        })
    );
    assert_eq!(serde_json::from_value::<CommandCall>(wire).unwrap(), get);

    let servers = vec![crate::computer::ComputerMcpServerConfigInput {
        name: "local".to_owned(),
        command: "npx".to_owned(),
        args: vec!["-y".to_owned()],
        env: std::collections::BTreeMap::from([(
            "API_TOKEN".to_owned(),
            "owner-local-value".to_owned(),
        )]),
        cwd: Some("/home/ada/work".to_owned()),
        idle_timeout_secs: Some(600),
        startup_timeout_secs: Some(30),
        call_timeout_secs: Some(120),
    }];
    let set = CommandCall::ComputerMcpConfigSet {
        computer,
        servers: servers.clone(),
    };
    let wire = serde_json::to_value(&set).unwrap();
    assert_eq!(wire["name"], "computer_mcp_config_set");
    assert_eq!(wire["args"]["servers"][0]["name"], "local");
    assert_eq!(wire["args"]["servers"][0]["cwd"], "/home/ada/work");
    assert_eq!(wire["args"]["servers"][0]["idle_timeout_secs"], 600);
    assert_eq!(wire["args"]["servers"][0]["startup_timeout_secs"], 30);
    assert_eq!(wire["args"]["servers"][0]["call_timeout_secs"], 120);
    assert_eq!(serde_json::from_value::<CommandCall>(wire).unwrap(), set);
    let mut misspelled = serde_json::to_value(&set).unwrap();
    misspelled["args"]["servers"][0]["envz"] = serde_json::json!({
        "API_TOKEN": "owner-local-value"
    });
    assert!(
        serde_json::from_value::<CommandCall>(misspelled).is_err(),
        "a misspelled request field must not clear the stored environment"
    );
}

#[test]
fn a_protocol_window_accepts_its_bounds_and_refuses_what_surrounds_them() {
    // The bounds are arguments, so the mechanism stays proven for the
    // wider window a later release ships once the previous reader can
    // read its payloads.
    assert!(protocol_version_supported(27, 27, 28));
    assert!(protocol_version_supported(28, 27, 28));
    assert!(!protocol_version_supported(26, 27, 28));
    assert!(!protocol_version_supported(29, 27, 28));

    // This build ships a closed window: only its own version is accepted.
    assert_eq!(PROTOCOL_VERSION, 52);
    assert!(protocol_version_supported(
        MIN_PROTOCOL_VERSION,
        MIN_PROTOCOL_VERSION,
        PROTOCOL_VERSION
    ));
    assert!(protocol_version_supported(
        PROTOCOL_VERSION,
        MIN_PROTOCOL_VERSION,
        PROTOCOL_VERSION
    ));
    assert!(!protocol_version_supported(
        MIN_PROTOCOL_VERSION - 1,
        MIN_PROTOCOL_VERSION,
        PROTOCOL_VERSION
    ));
}

#[test]
fn legacy_command_and_field_aliases_decode() {
    let run = Id::new();
    let request = Id::new();
    let computer = Id::new();

    let takeover: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "takeover_decide",
        "args": {"run": run, "request": request, "take_control": true}
    }))
    .unwrap();
    assert_eq!(
        takeover,
        CommandCall::ControlDecide {
            run,
            request,
            take_control: true,
            handled: None,
        }
    );

    let quotas: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "space_quotas_update",
        "args": {"desktops_per_user": 2, "desktops_per_space": 8}
    }))
    .unwrap();
    assert_eq!(
        quotas,
        CommandCall::SpaceQuotasUpdate {
            hosted_computers_per_user: 2,
            hosted_computers_per_space: 8,
        }
    );

    let list: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "process_session_list",
        "args": {"computer": computer}
    }))
    .unwrap();
    assert!(matches!(list, CommandCall::BackgroundProcessList(_)));

    let inspect: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "process_session_inspect",
        "args": {"computer": computer, "session_id": "s1"}
    }))
    .unwrap();
    assert!(matches!(inspect, CommandCall::BackgroundProcessInspect(_)));

    let stop: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "process_session_stop",
        "args": {"computer": computer, "session_id": "s1"}
    }))
    .unwrap();
    assert!(matches!(stop, CommandCall::BackgroundProcessStop(_)));
}

#[test]
fn question_decide_round_trips_strict_answers() {
    let question = Id::new();
    let old = CommandCall::QuestionDecide {
        question,
        decision: QuestionAnswer::Answered {
            text: "Staging".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        },
    };
    let text = serde_json::to_string(&old).unwrap();
    assert!(text.contains("\"name\":\"question_decide\""), "{text}");
    assert!(!text.contains("\"options\""), "{text}");
    assert!(!text.contains("\"answers\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), old);
    // An older client's command JSON still parses.
    let legacy: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "question_decide",
        "args": {
            "question": question,
            "decision": {"kind": "answered", "text": "Staging", "option": 0}
        }
    }))
    .unwrap();
    assert_eq!(legacy, old);

    let multi = CommandCall::QuestionDecide {
        question,
        decision: QuestionAnswer::Answered {
            text: "Lint, Build".to_owned(),
            option: None,
            options: Some(vec![0, 2]),
            answers: None,
        },
    };
    let value = serde_json::to_value(&multi).unwrap();
    assert_eq!(
        value["args"]["decision"]["options"],
        serde_json::json!([0, 2])
    );
    assert_eq!(serde_json::from_value::<CommandCall>(value).unwrap(), multi);

    let form = CommandCall::QuestionDecide {
        question,
        decision: QuestionAnswer::Answered {
            text: "Environment: Production".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                id: "env".to_owned(),
                option: Some(1),
                options: None,
                text: None,
                boolean: None,
            }]),
        },
    };
    let value = serde_json::to_value(&form).unwrap();
    assert_eq!(serde_json::from_value::<CommandCall>(value).unwrap(), form);

    let skipped = CommandCall::QuestionDecide {
        question,
        decision: QuestionAnswer::Skipped,
    };
    let value = serde_json::to_value(&skipped).unwrap();
    assert_eq!(
        serde_json::from_value::<CommandCall>(value).unwrap(),
        skipped
    );

    // The strict command refuses an unknown field on the answer.
    let bad = serde_json::json!({
        "name": "question_decide",
        "args": {"question": question, "decision": {"kind": "skipped", "extra": true}}
    });
    assert!(serde_json::from_value::<CommandCall>(bad).is_err());
}

#[test]
fn skill_save_commands_round_trip_their_strict_payloads() {
    use super::{SkillDraftConfirm, SkillDraftDismiss, SkillDraftShow, SkillSaveUndo};

    let draft = "a".repeat(64);
    let snapshot = "b".repeat(64);
    let confirm = CommandCall::SkillDraftConfirm(SkillDraftConfirm {
        draft: draft.clone(),
        title: Some("Sort raw photos".to_owned()),
        description: None,
    });
    let wire = serde_json::to_value(&confirm).unwrap();
    assert_eq!(wire["name"], "skill_draft_confirm");
    assert_eq!(wire["args"]["draft"], serde_json::json!(draft));
    assert_eq!(
        serde_json::from_value::<CommandCall>(wire).unwrap(),
        confirm
    );
    // Both edits are optional, and a client that names neither keeps the
    // draft's own title and description.
    let minimal: CommandCall = serde_json::from_value(serde_json::json!({
        "name": "skill_draft_confirm",
        "args": {"draft": draft},
    }))
    .unwrap();
    assert_eq!(
        minimal,
        CommandCall::SkillDraftConfirm(SkillDraftConfirm {
            draft: draft.clone(),
            title: None,
            description: None,
        })
    );
    for unknown in [
        serde_json::json!({"name": "skill_draft_confirm", "args": {"draft": draft, "updated": true}}),
        serde_json::json!({"name": "skill_draft_dismiss", "args": {"draft": draft, "title": "x"}}),
        serde_json::json!({"name": "skill_draft_show", "args": {"draft": draft, "title": "x"}}),
        serde_json::json!({"name": "skill_save_undo", "args": {"snapshot": snapshot, "skill": draft}}),
    ] {
        assert!(
            serde_json::from_value::<CommandCall>(unknown.clone()).is_err(),
            "an unknown field is refused: {unknown}"
        );
    }

    let dismiss = CommandCall::SkillDraftDismiss(SkillDraftDismiss {
        draft: draft.clone(),
    });
    let wire = serde_json::to_value(&dismiss).unwrap();
    assert_eq!(wire["name"], "skill_draft_dismiss");
    assert_eq!(wire["args"], serde_json::json!({"draft": draft}));
    assert_eq!(
        serde_json::from_value::<CommandCall>(wire).unwrap(),
        dismiss
    );

    let show = CommandCall::SkillDraftShow(SkillDraftShow {
        draft: draft.clone(),
    });
    let wire = serde_json::to_value(&show).unwrap();
    assert_eq!(wire["name"], "skill_draft_show");
    assert_eq!(wire["args"], serde_json::json!({"draft": draft}));
    assert_eq!(serde_json::from_value::<CommandCall>(wire).unwrap(), show);

    let undo = CommandCall::SkillSaveUndo(SkillSaveUndo {
        snapshot: snapshot.clone(),
    });
    let wire = serde_json::to_value(&undo).unwrap();
    assert_eq!(wire["name"], "skill_save_undo");
    assert_eq!(wire["args"], serde_json::json!({"snapshot": snapshot}));
    assert_eq!(serde_json::from_value::<CommandCall>(wire).unwrap(), undo);
}
