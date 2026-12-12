use super::{
    BotComputer, BotCreate, BotPicture, BotPictureColour, BotUpdate, COMPACTION_CAPABILITY,
    CatCoatsId, CatEarsId, ClientFrame, CommandCall, GrokbotGaze, GrokbotShape,
    MCP_OAUTH_CLIENT_CAPABILITY, MCP_SERVER_AUTH_REQUIRED_CAPABILITY, MEMORY_CAPABILITY, McpAdd,
    McpAppCall, McpAppResource, McpSignInStart, MessageSend, ModelSpec, PACKAGE_REPORT_CAPABILITY,
    PLAN_CAPABILITY, PROTOCOL_VERSION, PixelGuildCompanion, PixelGuildVariant, ProviderAdd,
    ProviderConnect, ProviderProtocol, SCREEN_CAPABILITY, STANDING_WORK_CAPABILITY, ServerFrame,
    Thinking, ThinkingApi, ThinkingLevel, ThinkingLevelInput, ThinkingOption, VAULT_CAPABILITY,
    VAULT_STRUCTURED_CAPABILITY, VAULT_UPDATE_CAPABILITY, VaultSecret, VaultSet, VaultSubmission,
    VaultUpdate, event_capability,
};
use crate::error::ErrorCode;
use crate::id::Id;
use crate::record::{Author, EventKind};
use crate::seq::Seq;
use crate::time::Timestamp;

#[test]
fn removed_identity_commands_are_not_wire_variants() {
    for json in [
        r#"{"name":"authenticator_start"}"#,
        r#"{"name":"password_change","args":{"current":"old","new":"new"}}"#,
        r#"{"name":"session_list"}"#,
        r#"{"name":"invitation_create"}"#,
        r#"{"name":"device_approve","args":{"code":"ABCD2345"}}"#,
    ] {
        assert!(serde_json::from_str::<CommandCall>(json).is_err(), "{json}");
    }
}

#[test]
fn a_command_frame_round_trips() {
    let frame = ClientFrame::Command {
        id: Id::new(),
        command: CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,

            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    };

    let text = serde_json::to_string(&frame).unwrap();
    assert_eq!(serde_json::from_str::<ClientFrame>(&text).unwrap(), frame);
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
fn computer_commands_round_trip() {
    let add = CommandCall::ComputerAdd {
        code: "ABCD2345".to_owned(),
    };
    let text = serde_json::to_string(&add).unwrap();
    assert!(text.contains("\"name\":\"computer_add\""));
    assert!(text.contains("\"code\":\"ABCD2345\""));
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), add);

    let list = CommandCall::ComputerList;
    let text = serde_json::to_string(&list).unwrap();
    assert_eq!(text, "{\"name\":\"computer_list\"}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);
}

#[test]
fn bot_create_keeps_its_old_shape_without_a_computer() {
    let command = CommandCall::BotCreate(BotCreate {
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
}

#[test]
fn bot_move_round_trips() {
    let (bot, computer) = (Id::new(), Id::new());
    let command = CommandCall::BotMove { bot, computer };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"bot_move\""), "{text}");
    assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
    assert!(
        text.contains(&format!("\"computer\":\"{computer}\"")),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn bot_create_carries_a_local_or_hosted_choice() {
    for (choice, wire) in [
        (BotComputer::Local, "local"),
        (BotComputer::Hosted, "hosted"),
    ] {
        let command = CommandCall::BotCreate(BotCreate {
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

    let unknown: Result<CommandCall, _> = serde_json::from_str(
        "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"computer\":\"mainframe\"}}",
    );
    assert!(unknown.is_err(), "an unknown choice is refused");
}

#[test]
fn bot_create_carries_a_computer_id() {
    let computer = Id::new();
    let command = CommandCall::BotCreate(BotCreate {
        name: "Scout".to_owned(),
        computer: Some(BotComputer::Id(computer)),

        thinking: None,
        model: None,
        picture: None,

        instructions: None,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn bot_create_carries_an_engine_tagged_picture_and_rejects_unknown_engines() {
    let command = CommandCall::BotCreate(BotCreate {
        name: "Scout".to_owned(),
        computer: None,
        thinking: None,
        model: None,
        picture: Some(BotPicture::Dice {
            colour: BotPictureColour::Violet,
            value: 20,
        }),

        instructions: None,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert!(
        text.contains("\"picture\":{\"engine\":\"dice\",\"colour\":\"violet\",\"value\":20}"),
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

    let missing_value: Result<BotPicture, _> =
        serde_json::from_str("{\"engine\":\"dice\",\"colour\":\"violet\"}");
    assert!(missing_value.is_err(), "a dice picture requires a value");

    assert!(
        BotPicture::Dice {
            colour: BotPictureColour::Violet,
            value: 1,
        }
        .validate()
        .is_ok()
    );
    assert!(
        BotPicture::Dice {
            colour: BotPictureColour::Violet,
            value: 0,
        }
        .validate()
        .is_err()
    );
    assert!(
        BotPicture::Dice {
            colour: BotPictureColour::Violet,
            value: 21,
        }
        .validate()
        .is_err()
    );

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
}

#[test]
fn a_computer_reset_round_trips() {
    let computer = Id::new();
    let command = CommandCall::ComputerReset { computer };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"computer_reset\""));
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn a_computer_revocation_round_trips() {
    let computer = Id::new();
    let command = CommandCall::ComputerRevoke { computer };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"computer_revoke\""));
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn a_control_release_round_trips() {
    let bot = Id::new();
    let command = CommandCall::ControlRelease { bot };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"control_release\""), "{text}");
    assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn provider_add_carries_its_models() {
    let command = CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:9000/v1".to_owned(),
        api_key: "secret".to_owned(),
        models: vec![ModelSpec {
            name: "test-model".to_owned(),
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
        }],
        declarations: Vec::new(),
        metadata_vendor: None,
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    });

    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"provider_add\""));
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn provider_connect_names_its_vendor_and_overrides() {
    let command = CommandCall::ProviderConnect(ProviderConnect {
        name: None,
        vendor: "openai".to_owned(),
        api_key: "secret".to_owned(),
        base_url: Some("http://127.0.0.1:9000/v1".to_owned()),
        protocol: Some(ProviderProtocol::OpenAiResponses),
        thinking: Some(ThinkingLevel::High),
        discover: true,
        enabled_models: vec!["gpt-5.4".to_owned()],
        default_model: Some("gpt-5.4".to_owned()),
        personal: false,
    });
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"provider_connect\""), "{text}");
    assert!(text.contains("\"vendor\":\"openai\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

    let list = CommandCall::CatalogList;
    assert_eq!(
        serde_json::from_str::<CommandCall>("{\"name\":\"catalog_list\"}").unwrap(),
        list
    );
}

#[test]
fn bot_update_carries_a_model_and_thinking() {
    let (bot, model) = (Id::new(), Id::new());
    let update = CommandCall::BotUpdate(BotUpdate {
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
        manage_bots: None,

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
            manage_bots: None,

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
        manage_bots: None,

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
        manage_bots: None,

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
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    );
}

#[test]
fn model_default_round_trips() {
    let command = CommandCall::ModelDefault { model: Id::new() };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"model_default\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
}

#[test]
fn a_model_thinking_mapping_round_trips() {
    let mapping = Thinking {
        levels: vec![
            ThinkingOption {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingOption {
                level: ThinkingLevel::High,
                api: Some(ThinkingApi::Text("xhigh".to_owned())),
            },
        ],
    };
    let text = serde_json::to_string(&mapping).unwrap();
    assert_eq!(
        text, r#"{"levels":[{"level":"off","api":null},{"level":"high","api":"xhigh"}]}"#,
        "an accepted level keeps its null value"
    );
    assert_eq!(serde_json::from_str::<Thinking>(&text).unwrap(), mapping);

    let tokens = Thinking {
        levels: vec![ThinkingOption {
            level: ThinkingLevel::Low,
            api: Some(ThinkingApi::Tokens(2048)),
        }],
    };
    let text = serde_json::to_string(&tokens).unwrap();
    assert_eq!(
        text, r#"{"levels":[{"level":"low","api":2048}]}"#,
        "a token budget is a number, not a string"
    );
    assert_eq!(serde_json::from_str::<Thinking>(&text).unwrap(), tokens);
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
fn model_thinking_set_round_trips_and_resets_by_omission() {
    let model = Id::new();
    let command = CommandCall::ModelThinkingSet {
        model,
        levels: Some(vec![
            ThinkingLevelInput {
                level: ThinkingLevel::Off,
                api: None,
            },
            ThinkingLevelInput {
                level: ThinkingLevel::High,
                api: Some("xhigh".to_owned()),
            },
        ]),
    };
    let text = serde_json::to_string(&command).unwrap();
    assert!(text.contains("\"name\":\"model_thinking_set\""), "{text}");
    assert!(text.contains("\"level\":\"high\""), "{text}");
    assert!(text.contains("\"api\":\"xhigh\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

    // An omitted list resets the Model.
    let reset: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"model_thinking_set\",\"args\":{{\"model\":\"{model}\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        reset,
        CommandCall::ModelThinkingSet {
            model,
            levels: None
        }
    );
    let text = serde_json::to_string(&CommandCall::ModelThinkingSet {
        model,
        levels: None,
    })
    .unwrap();
    assert!(
        !text.contains("levels"),
        "a reset omits the level list: {text}"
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

    let old: ProviderAdd = serde_json::from_value(serde_json::json!({
        "protocol": "chat_completions",
        "base_url": "http://127.0.0.1:9000/v1",
        "api_key": "secret",
        "models": [{
            "name": "test-model",
            "context_limit": 128000,
            "max_output": 8192,
            "reads_images": false
        }]
    }))
    .unwrap();
    assert!(!old.models[0].thinks);
    assert_eq!(old.thinking, None);
    let old_bot: BotCreate = serde_json::from_value(serde_json::json!({"name": "Scout"})).unwrap();
    assert_eq!(old_bot.thinking, None);
}

#[test]
fn index_commands_round_trip() {
    let index = "https://packages.example.com".to_owned();
    let browse = CommandCall::PluginBrowse { refresh: true };
    assert_eq!(
        serde_json::to_string(&browse).unwrap(),
        "{\"name\":\"plugin_browse\",\"args\":{\"refresh\":true}}"
    );
    assert_eq!(
        serde_json::from_str::<CommandCall>(
            "{\"name\":\"plugin_browse\",\"args\":{\"refresh\":true}}"
        )
        .unwrap(),
        browse
    );

    let preview = CommandCall::PluginPreviewIndex {
        index: index.clone(),
        name: "reports".to_owned(),
    };
    let text = serde_json::to_string(&preview).unwrap();
    assert!(text.contains("\"name\":\"plugin_preview_index\""), "{text}");
    assert!(
        text.contains("\"index\":\"https://packages.example.com\""),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), preview);

    let install = CommandCall::PluginInstallIndex {
        index: index.clone(),
        name: "reports".to_owned(),
        expected_digest: "a".repeat(64),
        expected_source: "https://packages.example.com/packages/reports.tar.gz".to_owned(),
        expected_installed_digest: None,
    };
    let text = serde_json::to_string(&install).unwrap();
    assert!(text.contains("\"name\":\"plugin_install_index\""), "{text}");
    assert!(
        text.contains(&format!("\"expected_digest\":\"{}\"", "a".repeat(64))),
        "{text}"
    );
    assert!(
        text.contains(
            "\"expected_source\":\"https://packages.example.com/packages/reports.tar.gz\""
        ),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), install);

    // An update names the installed digest it previewed against. The field is
    // omitted when absent, so an ordinary install keeps the older shape.
    let update = CommandCall::PluginInstallIndex {
        index,
        name: "reports".to_owned(),
        expected_digest: "a".repeat(64),
        expected_source: "https://packages.example.com/packages/reports.tar.gz".to_owned(),
        expected_installed_digest: Some("b".repeat(64)),
    };
    let text = serde_json::to_string(&update).unwrap();
    assert!(
        text.contains(&format!(
            "\"expected_installed_digest\":\"{}\"",
            "b".repeat(64)
        )),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
}

#[test]
fn a_message_send_round_trips() {
    let chat = Id::new();
    let plain = CommandCall::MessageSend(MessageSend {
        chat,
        text: "hello".to_owned(),
        file: None,
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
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

    let file = CommandCall::MessageSend(MessageSend {
        chat,
        text: String::new(),
        file: Some(Id::new()),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
    });
    let text = serde_json::to_string(&file).unwrap();
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), file);

    // A request that names a directory can say it authorizes writing there.
    let directory = CommandCall::MessageSend(MessageSend {
        chat,
        text: "work".to_owned(),
        file: None,
        cwd: Some("/data/project".to_owned()),
        cwd_writable: Some(true),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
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

    let addressed = CommandCall::MessageSend(MessageSend {
        chat,
        text: "@all".to_owned(),
        file: None,
        cwd: None,
        cwd_writable: None,
        mentions: vec![Id::new()],
        all_bots: true,
        reply_to: Some(Id::new()),
        in_flight_mode: None,
        app_context: Vec::new(),
    });
    let text = serde_json::to_string(&addressed).unwrap();
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        addressed
    );
}

#[test]
fn frames_are_tagged_by_type() {
    let frame = ServerFrame::Hello {
        version: PROTOCOL_VERSION,
        capabilities: Vec::new(),
        release: None,
    };
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION}}}"#)
    );

    let hello = ClientFrame::Hello {
        version: PROTOCOL_VERSION,
        capabilities: Vec::new(),
        time_zone: None,
        release: Some("client-1".to_owned()),
    };
    assert_eq!(
        serde_json::to_string(&hello).unwrap(),
        format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION},"release":"client-1"}}"#)
    );

    let greeting = ServerFrame::Hello {
        version: PROTOCOL_VERSION,
        capabilities: Vec::new(),
        release: Some("space-1".to_owned()),
    };
    assert_eq!(
        serde_json::to_string(&greeting).unwrap(),
        format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION},"release":"space-1"}}"#)
    );

    let rejection = ServerFrame::ProtocolError {
        message: "update the client".to_owned(),
        code: Some(ErrorCode::UnsupportedVersion),
        release: Some("space-1".to_owned()),
    };
    assert_eq!(
        serde_json::to_string(&rejection).unwrap(),
        r#"{"type":"protocol_error","message":"update the client","code":"unsupported_version","release":"space-1"}"#
    );

    let error = ServerFrame::Error {
        id: None,
        code: ErrorCode::Unauthorized,
        message: "sign in".to_owned(),
    };
    let text = serde_json::to_string(&error).unwrap();
    assert!(text.contains("\"type\":\"error\""));
    assert!(text.contains("\"code\":\"unauthorized\""));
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
fn an_event_frame_carries_a_record_event() {
    let event = crate::record::Event {
        seq: Seq::from_i64(7).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::from_microseconds(1).unwrap(),
        author: Author::User(Id::new()),
        acting: None,
        command: Some(Id::new()),
        data: serde_json::json!({"text": "hi"}),
    };
    let frame = ServerFrame::Event {
        event: event.clone(),
    };
    let text = serde_json::to_string(&frame).unwrap();

    assert!(text.contains("\"type\":\"event\""));
    assert!(text.contains("\"kind\":\"neha.message.added\""));
}
#[test]
fn approval_commands_round_trip() {
    let list = CommandCall::ApprovalList { chat: None };
    let text = serde_json::to_string(&list).unwrap();
    assert_eq!(text, "{\"name\":\"approval_list\",\"args\":{}}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

    let chat = Id::new();
    let list = CommandCall::ApprovalList { chat: Some(chat) };
    let text = serde_json::to_string(&list).unwrap();
    assert!(text.contains(&format!("\"chat\":\"{chat}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

    let approval = Id::new();
    let decide = CommandCall::ApprovalDecide {
        approval,
        allow: true,
        lasting: false,
    };
    let text = serde_json::to_string(&decide).unwrap();
    assert!(text.contains("\"name\":\"approval_decide\""), "{text}");
    assert!(text.contains("\"allow\":true"), "{text}");
    assert!(text.contains("\"lasting\":false"), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), decide);
}

#[test]
fn question_decide_round_trips_its_tagged_decision() {
    let question = Id::new();
    for decision in [
        crate::record::QuestionDecision::Answered {
            text: "Use staging".to_owned(),
            option: None,
        },
        crate::record::QuestionDecision::Answered {
            text: "Staging".to_owned(),
            option: Some(0),
        },
        crate::record::QuestionDecision::Skipped,
    ] {
        let command = CommandCall::QuestionDecide { question, decision };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"question_decide\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }
}

#[test]
fn standing_work_commands_and_capability_round_trip() {
    let work = Id::new();
    let command = CommandCall::StandingWorkUpdate(crate::record::StandingWorkUpdate {
        work,
        name: Some("daily".to_owned()),
        trigger: None,
        prompt: None,
        paused: Some(true),
    });
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["name"], "standing_work_update");
    assert_eq!(value["args"]["work"], work.to_string());
    assert_eq!(
        serde_json::from_value::<CommandCall>(value).unwrap(),
        command
    );
    for kind in [
        crate::record::EventKind::StandingWorkAdded,
        crate::record::EventKind::StandingWorkUpdated,
        crate::record::EventKind::StandingWorkRemoved,
        crate::record::EventKind::StandingWorkFired,
        crate::record::EventKind::StandingWorkFingerprint,
        crate::record::EventKind::StandingWorkAutoPaused,
    ] {
        assert_eq!(event_capability(kind), Some(STANDING_WORK_CAPABILITY));
    }
}

#[test]
fn question_list_round_trips_its_conversation() {
    let list = CommandCall::QuestionList {
        conversation: Id::new(),
    };
    let text = serde_json::to_string(&list).unwrap();
    assert!(
        text.starts_with("{\"name\":\"question_list\",\"args\":{\"conversation\":"),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);
}

#[test]
fn rule_commands_round_trip() {
    let list = CommandCall::RuleList { bot: None };
    let text = serde_json::to_string(&list).unwrap();
    assert_eq!(text, "{\"name\":\"rule_list\",\"args\":{}}");

    let add = CommandCall::RuleAdd {
        bot: Id::new(),
        effect: crate::record::RuleEffect::Ask,
        tool: "shell".to_owned(),
        command_prefix: Some("git".to_owned()),
        path_prefix: None,
        server: None,
        skill: None,
        script: None,
        computer: None,
    };
    let text = serde_json::to_string(&add).unwrap();
    assert!(text.contains("\"name\":\"rule_add\""), "{text}");
    assert!(text.contains("\"effect\":\"ask\""), "{text}");
    assert!(!text.contains("path_prefix"), "an absent prefix is omitted");
    assert!(!text.contains("script"), "an absent script is omitted");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), add);

    let script = CommandCall::RuleAdd {
        bot: Id::new(),
        effect: crate::record::RuleEffect::Allow,
        tool: "run_skill_script".to_owned(),
        command_prefix: None,
        path_prefix: None,
        skill: Some("weekly-report".to_owned()),
        script: Some("collect.sh".to_owned()),
        server: None,
        computer: None,
    };
    let text = serde_json::to_string(&script).unwrap();
    assert!(text.contains("\"skill\":\"weekly-report\""), "{text}");
    assert!(text.contains("\"script\":\"collect.sh\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), script);

    let remove = CommandCall::RuleRemove { rule: Id::new() };
    let text = serde_json::to_string(&remove).unwrap();
    assert!(text.contains("\"name\":\"rule_remove\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);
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
fn mcp_sign_in_commands_round_trip() {
    let server = Id::new();
    let connect = CommandCall::McpConnect {
        server,
        credential: Some("token".to_owned()),
    };
    let text = serde_json::to_string(&connect).unwrap();
    assert!(text.contains("\"name\":\"mcp_connect\""), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), connect);

    // A connect without a credential decodes for the Space to refuse.
    let bare: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"mcp_connect\",\"args\":{{\"server\":\"{server}\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        bare,
        CommandCall::McpConnect {
            server,
            credential: None,
        }
    );

    let start = CommandCall::McpSignInStart(McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some("http://127.0.0.1:9000/mcp".to_owned()),
        scope: None,
        redirect_uri: None,
    });
    let text = serde_json::to_string(&start).unwrap();
    assert!(text.contains("\"name\":\"mcp_sign_in_start\""), "{text}");
    assert!(!text.contains("\"scope\""), "an absent scope is omitted");
    assert!(
        !text.contains("redirect_uri"),
        "an absent redirect is omitted"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), start);

    // A command line that receives the callback itself names its loopback
    // redirect.
    let loopback = CommandCall::McpSignInStart(McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some("http://127.0.0.1:9000/mcp".to_owned()),
        scope: None,
        redirect_uri: Some("http://127.0.0.1:4711/api/mcp/signin/callback".to_owned()),
    });
    let text = serde_json::to_string(&loopback).unwrap();
    assert!(
        text.contains("\"redirect_uri\":\"http://127.0.0.1:4711/api/mcp/signin/callback\""),
        "{text}"
    );
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        loopback
    );

    let sign_in = Id::new();
    let status = CommandCall::McpSignInStatus { sign_in };
    let text = serde_json::to_string(&status).unwrap();
    assert!(text.contains("\"name\":\"mcp_sign_in_status\""), "{text}");
    assert!(
        text.contains(&format!("\"sign_in\":\"{sign_in}\"")),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), status);

    let finish = CommandCall::McpSignInFinish {
        sign_in,
        code: "the-code".to_owned(),
        state: "the-state".to_owned(),
        path: Some("/an-issuer-key/callback".to_owned()),
        iss: Some("https://auth.example.com".to_owned()),
    };
    let text = serde_json::to_string(&finish).unwrap();
    assert!(text.contains("\"name\":\"mcp_sign_in_finish\""), "{text}");
    assert!(text.contains("\"code\":\"the-code\""), "{text}");
    assert!(text.contains("\"state\":\"the-state\""), "{text}");
    assert!(
        text.contains("\"path\":\"/an-issuer-key/callback\""),
        "{text}"
    );
    assert!(
        text.contains("\"iss\":\"https://auth.example.com\""),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), finish);

    // An authorization server that omits RFC 9207's `iss`, and a caller
    // that names no path, still decode for the Space to refuse.
    let bare: CommandCall = serde_json::from_str(&format!(
        "{{\"name\":\"mcp_sign_in_finish\",\"args\":{{\"sign_in\":\"{sign_in}\",\
         \"code\":\"the-code\",\"state\":\"the-state\"}}}}"
    ))
    .unwrap();
    assert_eq!(
        bare,
        CommandCall::McpSignInFinish {
            sign_in,
            code: "the-code".to_owned(),
            state: "the-state".to_owned(),
            path: None,
            iss: None,
        }
    );
}

#[test]
fn mcp_oauth_client_commands_round_trip_without_printing_the_secret() {
    let server = Id::new();
    let sentinel = "oauth-client-secret-42";
    let set = CommandCall::McpOAuthClientSet {
        server,
        client_id: "client-1".to_owned(),
        client_secret: Some(VaultSecret::from(sentinel.to_owned())),
        scopes: Some("mail.read mail.send".to_owned()),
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
            client_id: "client-2".to_owned(),
            client_secret: None,
            scopes: None,
        }
    );

    for (command, name) in [
        (
            CommandCall::McpOAuthClientClear { server },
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
fn mcp_app_commands_round_trip() {
    let message = Id::new();
    let call = CommandCall::McpAppCall(McpAppCall {
        message,
        tool: "search".to_owned(),
        arguments: serde_json::json!({"query": "hi"}),
        confirmed: false,
    });
    let text = serde_json::to_string(&call).unwrap();
    assert!(text.contains("\"name\":\"mcp_app_call\""), "{text}");
    assert!(
        !text.contains("confirmed"),
        "an unconfirmed call omits the flag: {text}"
    );
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), call);

    // A confirmation is the one field a retry adds, and it survives the wire
    // both ways.
    let confirmed = CommandCall::McpAppCall(McpAppCall {
        message,
        tool: "wipe".to_owned(),
        arguments: serde_json::json!({"scope": "all"}),
        confirmed: true,
    });
    let text = serde_json::to_string(&confirmed).unwrap();
    assert!(text.contains("\"confirmed\":true"), "{text}");
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        confirmed
    );

    let resource = CommandCall::McpAppResource(McpAppResource {
        message,
        uri: "ui://docs/app".to_owned(),
    });
    let text = serde_json::to_string(&resource).unwrap();
    assert!(text.contains("\"name\":\"mcp_app_resource\""), "{text}");
    assert!(text.contains("\"uri\":\"ui://docs/app\""), "{text}");
    assert_eq!(
        serde_json::from_str::<CommandCall>(&text).unwrap(),
        resource
    );
}

#[test]
fn memory_commands_round_trip() {
    let bot = Id::new();
    let list = CommandCall::MemoryList { bot };
    let text = serde_json::to_string(&list).unwrap();
    assert!(text.contains("\"name\":\"memory_list\""), "{text}");
    assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

    let memory = Id::new();
    let remove = CommandCall::MemoryRemove { bot, memory };
    let text = serde_json::to_string(&remove).unwrap();
    assert!(text.contains("\"name\":\"memory_remove\""), "{text}");
    assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
    assert!(text.contains(&format!("\"memory\":\"{memory}\"")), "{text}");
    assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);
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
fn the_vault_capability_admits_the_vault_kinds() {
    for kind in [
        crate::record::EventKind::VaultRequested,
        crate::record::EventKind::VaultSaved,
        crate::record::EventKind::VaultAnswered,
        crate::record::EventKind::VaultDeclined,
        crate::record::EventKind::VaultRemoved,
        crate::record::EventKind::VaultUsed,
    ] {
        assert_eq!(event_capability(kind), Some(VAULT_CAPABILITY));
    }
    // A capability admits only the kinds it was published with: the update
    // kind needs its own, so a client that reads the six never misses it.
    assert_eq!(
        event_capability(crate::record::EventKind::VaultUpdated),
        Some(VAULT_UPDATE_CAPABILITY)
    );
    // A grant only a schema-aware client can read needs the structured one.
    assert_eq!(
        event_capability(crate::record::EventKind::VaultRequestGranted),
        Some(VAULT_STRUCTURED_CAPABILITY)
    );
}

#[test]
fn the_memory_capability_admits_the_memory_kinds() {
    let memory_kinds = [
        crate::record::EventKind::MemoryAdded,
        crate::record::EventKind::MemoryRemoved,
        crate::record::EventKind::MemoryAnswered,
    ];
    for kind in memory_kinds {
        assert_eq!(event_capability(kind), Some(MEMORY_CAPABILITY));
    }
    assert_eq!(
        event_capability(crate::record::EventKind::ChatCompacted),
        Some(COMPACTION_CAPABILITY)
    );
    assert_eq!(
        event_capability(crate::record::EventKind::RunPlanned),
        Some(PLAN_CAPABILITY)
    );
    assert_eq!(
        event_capability(crate::record::EventKind::PluginReported),
        Some(PACKAGE_REPORT_CAPABILITY)
    );
    for kind in [
        crate::record::EventKind::ScreenControl,
        crate::record::EventKind::RunWaiting,
        crate::record::EventKind::RunResumed,
    ] {
        assert_eq!(event_capability(kind), Some(SCREEN_CAPABILITY));
    }
    for kind in [
        crate::record::EventKind::MessageAdded,
        crate::record::EventKind::RunReply,
    ] {
        assert_eq!(
            event_capability(kind),
            None,
            "an older kind needs no capability"
        );
    }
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
fn a_lazy_auth_declaration_needs_its_capability() {
    assert_eq!(
        event_capability(EventKind::McpServerAuthRequired),
        Some(MCP_SERVER_AUTH_REQUIRED_CAPABILITY),
        "a reader with a closed EventKind must not receive the new Presentation kind"
    );
}

#[test]
fn a_preconfigured_oauth_client_event_needs_its_capability() {
    for kind in [
        EventKind::McpOAuthClientSet,
        EventKind::McpOAuthClientCleared,
    ] {
        assert_eq!(
            event_capability(kind),
            Some(MCP_OAUTH_CLIENT_CAPABILITY),
            "an older reader never receives a kind it cannot decode"
        );
    }
}
