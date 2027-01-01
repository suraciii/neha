use neha::id::Id;
use neha::record::{ApprovalReason, Caution};
use neha::time::Timestamp;
use neha_record::state::{ChatListEntry, MessageView, QuestionView, ThreadSummary};
use neha_space_api::channel::ChannelSummary;
use neha_space_api::responses::{
    ApprovalCard as CommandApprovalCard, ApprovalCardFull, ApprovalDecisionResult,
    ApprovalDecisionStatus, ApprovalScopeDisplay, BotListEntry, QuestionDecideResult,
    QuestionDecideStatus, Rule, RuleAddResult, RunShowResult, VaultSubmitResult,
};
use serde_json::{Value, json};

/// Builds one typed fixture from a JSON literal that names the fields a test
/// reads; the response types stay the one authoritative shape.
fn fixture<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("the fixture fits its response type")
}

/// Merges extra fields into one JSON fixture object.
fn with(base: Value, extra: Value) -> Value {
    match (base, extra) {
        (Value::Object(mut base), Value::Object(extra)) => {
            for (key, value) in extra {
                let merged = match base.remove(&key) {
                    Some(current) => with(current, value),
                    None => value,
                };
                base.insert(key, merged);
            }
            Value::Object(base)
        }
        (_, extra) => extra,
    }
}

/// One full approval card with the fields the CLI reads.
fn full_approval(tool: &str, reason: ApprovalReason, extra: Value) -> ApprovalCardFull {
    fixture(with(
        json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "chat": Id::new(),
            "action": Id::new(),
            "step": 1,
            "tool": tool,
            "summary": "",
            "reason": reason,
        }),
        extra,
    ))
}

/// One command approval card for the row and detail printers.
fn command_approval(tool: &str, reason: ApprovalReason, extra: Value) -> CommandApprovalCard {
    CommandApprovalCard::Full(full_approval(tool, reason, extra))
}

/// One Question with the fields the CLI reads.
fn question_fixture(extra: Value) -> QuestionView {
    fixture(with(
        json!({
            "question": Id::new(),
            "message": Id::new(),
            "run": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "step": 1,
            "index": 0,
            "call": "call",
            "input": {"text": "Which environment?"},
            "decision": null,
            "answer": null,
            "expired": false,
            "closed": false,
            "expires_at": null,
            "seq": "1",
        }),
        extra,
    ))
}

/// One Thread summary with the fields a row reads.
fn thread_fixture(extra: Value) -> ThreadSummary {
    fixture(with(
        json!({
            "thread": {
                "id": Id::new(),
                "chat": Id::new(),
                "author": {"kind": "user", "id": Id::new()},
                "preview": "",
                "created": "2026-12-09T00:00:00Z",
                "created_seq": "1",
                "reply_count": 0,
                "last_activity": "2026-12-09T00:00:00Z",
                "last_activity_seq": "1",
                "participants": [],
            },
            "status": "idle",
        }),
        extra,
    ))
}

/// One Message with the fields a read row prints.
fn message_fixture(seq: &str, author: &str, text: &str, extra: Value) -> MessageView {
    fixture(with(
        json!({
            "id": Id::new(),
            "chat": Id::new(),
            "author": {"kind": author, "id": Id::new()},
            "acting": null,
            "text": text,
            "file": null,
            "at": "2026-12-09T00:00:00Z",
            "seq": seq,
            "run": null,
        }),
        extra,
    ))
}

/// One rule with the fields a row reads.
fn rule_fixture(extra: Value) -> Rule {
    fixture(with(
        json!({
            "rule": Id::new(),
            "bot": Id::new(),
            "user": Id::new(),
            "effect": "ask",
            "tool": "shell",
            "command_prefix": null,
            "path_prefix": null,
            "seq": "1",
        }),
        extra,
    ))
}

/// One added-rule answer with the fields a report reads.
fn rule_add_fixture(extra: Value) -> RuleAddResult {
    fixture(with(
        json!({
            "rule": Id::new(),
            "bot": Id::new(),
            "user": Id::new(),
            "effect": "ask",
            "tool": "shell",
            "command_prefix": null,
            "path_prefix": null,
            "skill": null,
            "script": null,
            "server": null,
        }),
        extra,
    ))
}

use super::providers;

use clap::Parser as _;

use super::{Cli, Top, automation::AutomationCommand, bot::parse_bot_computer, parse_thinking};

use super::{
    ApprovalCard, ControlRequestChoice, Decision, LastingScope, control_release_advice,
    control_request_advice, control_request_choice_from_input, decision_from_input, escape_text,
    read_control_request_choice, read_decision, waiting_advice, waiting_question_advice,
};

use super::channel::{
    ChannelCommand, ChannelName, bot_id_by_name_or_id, confirm_disconnect, qr_lifetime,
    status_label, target_label, write_status_to,
};
use super::chats::{
    action_hint, canvas_read_text, chat_list_row, chat_read_rows, group_read_rows,
    group_thread_row, space_file_name,
};

use super::approvals::{
    QuestionCommand, approval_decision_line, approval_row, decision_line, pending_question_for,
    print_question_decision, question_answer, question_row, question_state, remaining_minutes,
    rule_add_line, rule_add_report, rule_rows, validate_rule_arguments, write_approval_details,
    write_question_details,
};

use super::automation::{
    automation_local_time, automation_skip_reason_text, automation_trigger_text, parse_workdays,
};
use super::{CleanupStyle, cleanup_notice};
use neha::record::AutomationSkipReason;

use super::bot::confirm_bot_delete;

/// Parses a CLI command line.
fn parse(args: &[&str]) -> Top {
    Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
        .unwrap()
        .command
}

#[test]
fn web_search_commands_parse_modes_providers_and_safe_key_sources() {
    assert!(matches!(
        parse(&["web-search", "show", "--json"]),
        Top::WebSearch {
            command: super::web_search::WebSearchCommand::Show { json: true }
        }
    ));

    let Top::WebSearch {
        command:
            super::web_search::WebSearchCommand::SetSpace {
                options:
                    super::web_search::WebSearchSetOptions {
                        mode,
                        provider,
                        base_url,
                        api_key_stdin,
                        api_key_file,
                        clear_api_key,
                    },
            },
    } = parse(&[
        "web-search",
        "set-space",
        "--mode",
        "prefer-native",
        "--provider",
        "deepseek",
        "--api-key-stdin",
    ])
    else {
        panic!("expected web-search set-space");
    };
    assert_eq!(mode.as_deref(), Some("prefer-native"));
    assert_eq!(provider.as_deref(), Some("deepseek"));
    assert_eq!(base_url, None);
    assert!(api_key_stdin);
    assert_eq!(api_key_file, None);
    assert!(!clear_api_key);

    let Top::WebSearch {
        command: super::web_search::WebSearchCommand::SetPersonal { options },
    } = parse(&[
        "web-search",
        "set-personal",
        "--mode",
        "off",
        "--clear-api-key",
    ])
    else {
        panic!("expected web-search set-personal");
    };
    assert_eq!(options.mode.as_deref(), Some("off"));
    assert_eq!(options.provider, None);
    assert_eq!(options.base_url, None);
    assert!(options.clear_api_key);

    // Every dedicated backend the Space routes to is a valid provider, and
    // SearXNG takes its instance URL as a separate option.
    let Top::WebSearch {
        command: super::web_search::WebSearchCommand::SetPersonal { options },
    } = parse(&[
        "web-search",
        "set-personal",
        "--provider",
        "searxng",
        "--base-url",
        "https://searxng.example",
    ])
    else {
        panic!("expected web-search set-personal");
    };
    assert_eq!(options.provider.as_deref(), Some("searxng"));
    assert_eq!(options.base_url.as_deref(), Some("https://searxng.example"));

    for provider in ["auto", "deepseek", "tavily", "brave", "searxng"] {
        assert!(
            Cli::try_parse_from(["neha", "web-search", "set-space", "--provider", provider])
                .is_ok(),
            "{provider} must parse"
        );
    }

    assert!(matches!(
        parse(&["web-search", "test", "--personal", "--json"]),
        Top::WebSearch {
            command: super::web_search::WebSearchCommand::Test {
                personal: true,
                json: true,
            }
        }
    ));
    assert!(matches!(
        parse(&["web-search", "test"]),
        Top::WebSearch {
            command: super::web_search::WebSearchCommand::Test {
                personal: false,
                json: false,
            }
        }
    ));

    for arguments in [
        vec!["web-search", "set-space", "--api-key", "raw"],
        vec!["web-search", "set-personal", "--mode", "unknown"],
        vec!["web-search", "set-personal", "--provider", "unknown"],
        vec![
            "web-search",
            "set-space",
            "--api-key-stdin",
            "--clear-api-key",
        ],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(arguments.iter().copied())).is_err(),
            "{arguments:?} must not parse"
        );
    }
}

#[test]
fn migrate_schema_requires_exactly_one_rollout_phase() {
    for prefix in [vec!["migrate-schema"], vec!["deployment", "migrate-schema"]] {
        let mut expand = prefix.clone();
        expand.push("--expand");
        let mut contract = prefix.clone();
        contract.push("--contract");
        let mut offline = prefix.clone();
        offline.push("--offline");
        assert!(Cli::try_parse_from(std::iter::once("neha").chain(expand)).is_ok());
        assert!(Cli::try_parse_from(std::iter::once("neha").chain(contract)).is_ok());
        assert!(Cli::try_parse_from(std::iter::once("neha").chain(offline)).is_ok());

        assert!(Cli::try_parse_from(std::iter::once("neha").chain(prefix.clone())).is_err());
        for pair in [
            ["--expand", "--contract"],
            ["--expand", "--offline"],
            ["--contract", "--offline"],
        ] {
            assert!(
                Cli::try_parse_from(
                    std::iter::once("neha")
                        .chain(prefix.iter().copied())
                        .chain(pair)
                )
                .is_err()
            );
        }
    }
}

#[test]
fn bot_delete_parses_and_requires_an_explicit_confirmation() {
    let bot = Id::new();
    let bot_text = bot.to_string();
    let command = parse(&["bot", "delete", &bot_text, "--yes"]);
    let Top::Bot {
        command: super::bot::BotCommand::Delete { bot: shown, yes },
    } = command
    else {
        panic!("expected bot delete");
    };
    assert_eq!(shown, bot_text);
    assert!(yes);

    let mut output = Vec::new();
    confirm_bot_delete(bot, true, false, &mut "no".as_bytes(), &mut output).unwrap();
    assert!(output.is_empty(), "--yes asks no question");
    let error = confirm_bot_delete(bot, false, false, &mut "yes".as_bytes(), &mut output)
        .unwrap_err()
        .to_string();
    assert!(error.contains("--yes"), "{error}");

    output.clear();
    confirm_bot_delete(bot, false, true, &mut "yes\n".as_bytes(), &mut output).unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("Type yes to confirm")
    );
    for answer in ["no\n", ""] {
        assert!(
            confirm_bot_delete(bot, false, true, &mut answer.as_bytes(), &mut Vec::new(),).is_err(),
            "a declined or closed confirmation must not delete"
        );
    }
}

#[test]
fn bot_template_export_parses_its_arguments() {
    let bot = Id::new();
    let bot_text = bot.to_string();
    let command = parse(&[
        "bot",
        "template",
        "export",
        &bot_text,
        "--raw",
        "--out",
        "cart.neha-bot",
    ]);
    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command:
                    super::bot::TemplateCommand::Export {
                        bot: shown,
                        raw,
                        out,
                    },
            },
    } = command
    else {
        panic!("expected bot template export");
    };
    assert_eq!(shown, bot_text);
    assert!(raw);
    assert_eq!(out, std::path::PathBuf::from("cart.neha-bot"));

    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Export { raw, .. },
            },
    } = parse(&[
        "bot",
        "template",
        "export",
        &bot_text,
        "--out",
        "cart.neha-bot",
    ])
    else {
        panic!("expected bot template export");
    };
    assert!(!raw);
    assert!(
        Cli::try_parse_from(["neha", "bot", "template", "export", &bot_text]).is_err(),
        "--out is required for an export"
    );
}

#[test]
fn bot_import_parses_its_options() {
    let computer = Id::new();
    let computer_text = computer.to_string();
    let command = parse(&[
        "bot",
        "import",
        "cart.neha-bot",
        "--name",
        "Cart",
        "--computer",
        &computer_text,
        "--yes",
    ]);
    let Top::Bot {
        command:
            super::bot::BotCommand::Import {
                file,
                name,
                computer: shown,
                yes,
            },
    } = command
    else {
        panic!("expected bot import");
    };
    assert_eq!(file, "cart.neha-bot");
    assert_eq!(name.as_deref(), Some("Cart"));
    assert_eq!(shown.as_deref(), Some(computer_text.as_str()));
    assert!(yes);

    let Top::Bot {
        command:
            super::bot::BotCommand::Import {
                file,
                name,
                computer,
                yes,
            },
    } = parse(&["bot", "import", "cart.neha-bot"])
    else {
        panic!("expected bot import");
    };
    assert_eq!(file, "cart.neha-bot");
    assert_eq!(name, None);
    assert_eq!(computer, None);
    assert!(!yes);

    let Top::Bot {
        command:
            super::bot::BotCommand::Import {
                file,
                name,
                computer,
                yes,
            },
    } = parse(&[
        "bot",
        "import",
        "https://pages.example.com/t/token",
        "--yes",
    ])
    else {
        panic!("expected bot import from a URL");
    };
    assert_eq!(file, "https://pages.example.com/t/token");
    assert_eq!(name, None);
    assert_eq!(computer, None);
    assert!(yes);
}

#[test]
fn bot_template_link_commands_parse_their_arguments() {
    let bot = Id::new();
    let bot_text = bot.to_string();

    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Publish { bot: shown, file },
            },
    } = parse(&["bot", "template", "publish", &bot_text])
    else {
        panic!("expected bot template publish");
    };
    assert_eq!(shown, bot_text);
    assert_eq!(file, None);

    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Publish { file, .. },
            },
    } = parse(&[
        "bot",
        "template",
        "publish",
        &bot_text,
        "--file",
        "cart.neha-bot",
    ])
    else {
        panic!("expected bot template publish with a file");
    };
    assert_eq!(file, Some(std::path::PathBuf::from("cart.neha-bot")));

    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Status { bot: shown },
            },
    } = parse(&["bot", "template", "status", &bot_text])
    else {
        panic!("expected bot template status");
    };
    assert_eq!(shown, bot_text);

    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Revoke { bot: shown, yes },
            },
    } = parse(&["bot", "template", "revoke", &bot_text])
    else {
        panic!("expected bot template revoke");
    };
    assert_eq!(shown, bot_text);
    assert!(!yes);
    let Top::Bot {
        command:
            super::bot::BotCommand::Template {
                command: super::bot::TemplateCommand::Revoke { yes, .. },
            },
    } = parse(&["bot", "template", "revoke", &bot_text, "--yes"])
    else {
        panic!("expected bot template revoke --yes");
    };
    assert!(yes);

    for arguments in [
        vec!["neha", "bot", "template", "publish"],
        vec!["neha", "bot", "template", "status"],
        vec!["neha", "bot", "template", "revoke"],
    ] {
        assert!(Cli::try_parse_from(arguments).is_err());
    }
}

/// A card for one tool; absent Space fields exercise the local fallbacks.
fn approval_card(tool: &str, reason: ApprovalReason) -> ApprovalCard {
    ApprovalCard {
        approval: Id::new(),
        tool: tool.to_owned(),
        server: None,
        summary: "printf approved > proof.txt".to_owned(),
        reason,
        review_reason: None,
        ambiguous: false,
        cautions: Vec::new(),
        lasting_scope: LastingScope::Missing,
        cwd: None,
        arguments: json!({"command": "printf approved > proof.txt"}),
        group: false,
        outgoing_draft: None,
        decided_outgoing_draft: None,
    }
}

#[test]
fn a_read_card_names_its_reason_and_read_scope() {
    let view = full_approval(
        "read_file",
        ApprovalReason::ReadGrant,
        json!({
            "summary": "read_file: /home/ada/notes.txt",
            "lasting_scope": {"read_grant": {"folder": "/home/ada"}},
            "arguments": {"path": "/home/ada/notes.txt"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert_eq!(
        card.lasting_scope,
        LastingScope::Named("reads under /home/ada".to_owned())
    );
    let rendered = card.render();
    assert!(
        rendered.contains("reason: a folder you have not granted to read"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Always allow covers: reads under /home/ada"),
        "{rendered}"
    );
    assert!(card.offers_always(), "{rendered}");
}

#[test]
fn an_ssh_action_card_words_the_fence_it_lacks() {
    let view = full_approval(
        "shell",
        ApprovalReason::SshAction,
        json!({
            "summary": "shell: uptime",
            "lasting_scope": {"shell": {"prefix": "uptime"}},
            "arguments": {"command": "uptime"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    let rendered = card.render();
    assert!(
        rendered.contains(
            "reason: This action runs or writes on an SSH Computer, which no fence isolates."
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("Always allow covers: shell commands starting with \"uptime\""),
        "{rendered}"
    );
    assert!(card.offers_always(), "{rendered}");

    // A Space that says the card can never become a lasting rule offers no
    // Always allow.
    let view = full_approval(
        "write_file",
        ApprovalReason::SshAction,
        json!({
            "summary": "write_file: notes.txt",
            "lasting_scope": null,
            "arguments": {"path": "notes.txt"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert!(!card.offers_always());
    assert!(
        card.render()
            .contains("This action runs or writes on an SSH Computer, which no fence isolates.")
    );
}

#[test]
fn the_bot_computer_choice_parses_local_hosted_and_an_id() {
    assert_eq!(
        parse_bot_computer("local").unwrap(),
        neha::surface::BotComputer::Local
    );
    assert_eq!(
        parse_bot_computer("hosted").unwrap(),
        neha::surface::BotComputer::Hosted
    );
    let computer = Id::new();
    assert_eq!(
        parse_bot_computer(&computer.to_string()).unwrap(),
        neha::surface::BotComputer::Id(computer)
    );
    for value in ["", "managed", "real", "not-a-computer"] {
        let error = parse_bot_computer(value).unwrap_err().to_string();
        assert!(
            error.contains("local, hosted, ssh, or a Computer id"),
            "{value:?}: {error}"
        );
    }
}

#[test]
fn a_subcommand_positional_named_target_is_not_the_space_option() {
    // `neha plugin show <target>` names a package, not a saved Space; the
    // global --target option must keep its own argument id.
    let cli = Cli::try_parse_from(["neha", "plugin", "show", "pack-name"]).unwrap();
    assert_eq!(cli.target, None, "the package name became the Space option");
    let Top::Plugin {
        command:
            super::plugin::PluginCommand::Show {
                target,
                json: false,
            },
    } = cli.command
    else {
        panic!("expected plugin show");
    };
    assert_eq!(target, "pack-name");
}

#[test]
fn model_thinking_set_and_reset_parse_their_levels() {
    let model = Id::new().to_string();
    let set = parse(&[
        "model",
        "thinking",
        "set",
        &model,
        "--level",
        "high=xhigh",
        "--level",
        "off=",
    ]);
    let Top::Model {
        command: providers::ModelCommand::Thinking { action },
    } = set
    else {
        panic!("model thinking set parses");
    };
    let providers::ModelThinkingCommand::Set {
        model: set_model,
        levels,
    } = action
    else {
        panic!("set carries its levels");
    };
    assert_eq!(set_model.to_string(), model);
    assert_eq!(levels, vec!["high=xhigh".to_owned(), "off=".to_owned()]);
    assert_eq!(
        providers::parse_thinking_level("high=xhigh").unwrap(),
        neha::surface::ThinkingLevelInput {
            level: neha::surface::ThinkingLevel::High,
            api: Some("xhigh".to_owned()),
        }
    );
    assert_eq!(
        providers::parse_thinking_level("off").unwrap(),
        neha::surface::ThinkingLevelInput {
            level: neha::surface::ThinkingLevel::Off,
            api: None,
        }
    );
    assert!(
        super::Cli::try_parse_from(["neha", "model", "thinking", "set", "m1"]).is_err(),
        "a set needs at least one --level"
    );

    let reset = parse(&["model", "thinking", "reset", &model]);
    let Top::Model {
        command: providers::ModelCommand::Thinking { action },
    } = reset
    else {
        panic!("model thinking reset parses");
    };
    assert!(matches!(
        action,
        providers::ModelThinkingCommand::Reset { .. }
    ));
}

#[test]
fn a_provider_protocol_and_thinking_level_parse() {
    assert_eq!(
        providers::parse_protocol("chat-completions").unwrap(),
        neha::surface::ProviderProtocol::ChatCompletions
    );
    assert_eq!(
        providers::parse_protocol("openai-responses").unwrap(),
        neha::surface::ProviderProtocol::OpenAiResponses
    );
    assert_eq!(
        providers::parse_protocol("anthropic-messages").unwrap(),
        neha::surface::ProviderProtocol::AnthropicMessages
    );
    assert!(providers::parse_protocol("grpc").is_err());
    assert_eq!(
        parse_thinking("off").unwrap(),
        neha::surface::ThinkingLevel::Off
    );
    assert_eq!(
        parse_thinking("minimal").unwrap(),
        neha::surface::ThinkingLevel::Minimal
    );
    assert_eq!(
        parse_thinking("max").unwrap(),
        neha::surface::ThinkingLevel::Max
    );
    assert!(parse_thinking("turbo").is_err());

    let provider = parse(&[
        "provider",
        "add",
        "--base-url",
        "http://127.0.0.1:9000/v1",
        "--protocol",
        "openai-responses",
        "--model",
        "m",
        "--thinking",
        "high",
    ]);
    let Top::Provider {
        command: providers::ProviderCommand::Add {
            protocol, thinking, ..
        },
    } = provider
    else {
        panic!("expected provider add");
    };
    assert_eq!(protocol, neha::surface::ProviderProtocol::OpenAiResponses);
    assert_eq!(thinking, Some(neha::surface::ThinkingLevel::High));

    let bot = parse(&["bot", "create", "Scout", "--thinking", "low"]);
    let Top::Bot {
        command: super::bot::BotCommand::Create { thinking, .. },
    } = bot
    else {
        panic!("expected bot create");
    };
    assert_eq!(thinking, Some(neha::surface::ThinkingLevel::Low));

    let bot = parse(&[
        "bot",
        "create",
        "Scout",
        "--instructions",
        "Keep answers short.",
    ]);
    let Top::Bot {
        command: super::bot::BotCommand::Create { instructions, .. },
    } = bot
    else {
        panic!("expected bot create");
    };
    assert_eq!(instructions.as_deref(), Some("Keep answers short."));

    let bot = parse(&["bot", "set", &Id::new().to_string(), "--clear-instructions"]);
    let Top::Bot {
        command:
            super::bot::BotCommand::Set {
                clear_instructions,
                instructions,
                ..
            },
    } = bot
    else {
        panic!("expected bot set");
    };
    assert!(clear_instructions);
    assert_eq!(instructions, None);
}

#[test]
fn a_space_name_is_a_file_name_only_when_it_is_one_path_component() {
    assert_eq!(space_file_name(Some("报告 v2.txt")).unwrap(), "报告 v2.txt");
    for name in [
        None,
        Some(""),
        Some("."),
        Some(".."),
        Some("a/b"),
        Some("a\\b"),
        Some("a\0b"),
    ] {
        assert!(space_file_name(name).is_err(), "{name:?}");
    }
}

#[test]
fn the_question_commands_parse() {
    let question = Id::new();
    let text = question.to_string();
    let chat = Id::new();
    let group = Id::new();
    assert!(matches!(
        parse(&["question", "list"]),
        Top::Question {
            command: QuestionCommand::List {
                chat: None,
                group: None,
                board: None,
                json: false,
            }
        }
    ));
    assert!(matches!(
        parse(&["question", "list", "--chat", &chat.to_string()]),
        Top::Question {
            command: QuestionCommand::List { chat: Some(shown), group: None, board: None, json: false }
        } if shown == chat
    ));
    assert!(matches!(
        parse(&["question", "list", "--group", &group.to_string()]),
        Top::Question {
            command: QuestionCommand::List { chat: None, group: Some(shown), board: None, json: false }
        } if shown == group
    ));
    assert!(
        Cli::try_parse_from([
            "neha",
            "question",
            "list",
            "--chat",
            &chat.to_string(),
            "--group",
            &group.to_string(),
        ])
        .is_err()
    );
    assert!(matches!(
        parse(&["question", "show", &text]),
        Top::Question {
            command: QuestionCommand::Show { question: shown, json: false }
        } if shown == question
    ));
    assert!(matches!(
        parse(&["question", "answer", &text, "--option", "2", "Use staging"]),
        Top::Question {
            command: QuestionCommand::Answer {
                question: shown,
                option: Some(2),
                text: Some(answer),
            }
        } if shown == question && answer == "Use staging"
    ));
    assert!(matches!(
        parse(&["question", "answer", &text, "Use staging"]),
        Top::Question {
            command: QuestionCommand::Answer { option: None, text: Some(answer), .. }
        } if answer == "Use staging"
    ));
    assert!(Cli::try_parse_from(["neha", "question", "answer", &text]).is_err());
    assert!(Cli::try_parse_from(["neha", "question", "answer", &text, "--option", "0",]).is_err());
    assert!(matches!(
        parse(&["question", "skip", &text]),
        Top::Question {
            command: QuestionCommand::Skip { question: shown }
        } if shown == question
    ));
}

#[test]
fn automation_triggers_read_as_human_sentences() {
    for (trigger, expected) in [
        (
            json!({"kind": "schedule", "daily": {"time": "09:00"}}),
            "Every day at 09:00",
        ),
        (
            json!({"kind": "schedule", "weekly": {
                "weekdays": ["mon", "fri"], "time": "08:30"
            }}),
            "Every Monday and Friday at 08:30",
        ),
        (
            json!({"kind": "watch", "command": "systemctl status api", "every_seconds": 900}),
            "Every 15 minutes, watching systemctl status api",
        ),
        (
            json!({"kind": "schedule", "every_seconds": 300}),
            "Every 5 minutes",
        ),
        (
            json!({"kind": "schedule", "monthly": {"day": 31, "time": "17:45"}}),
            "Every month on day 31 at 17:45",
        ),
        (
            json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30"}}),
            "Chinese workdays at 07:30 (with adjusted weekends)",
        ),
    ] {
        let trigger: neha::record::AutomationTrigger =
            serde_json::from_value(trigger).expect("a trigger fixture");
        assert_eq!(automation_trigger_text(&trigger, "UTC").unwrap(), expected);
    }
    let once: neha::record::AutomationTrigger =
        serde_json::from_value(json!({"kind": "schedule", "at": "2026-01-02T01:00:00Z"}))
            .expect("a trigger fixture");
    assert_eq!(
        automation_trigger_text(&once, "Asia/Taipei").unwrap(),
        "Once at 2026-01-02 09:00:00 +08:00 (Asia/Taipei)"
    );
    assert_eq!(
        automation_local_time("2026-01-02T01:00:00Z", "Asia/Taipei").unwrap(),
        "2026-01-02 09:00:00 +08:00 (Asia/Taipei)"
    );
}

#[test]
fn automation_accepts_workdays_flag_and_rejects_bad_values() {
    let work = Id::new();
    let id = work.to_string();
    let Top::Automation {
        command:
            AutomationCommand::Update {
                work: parsed,
                trigger,
                ..
            },
    } = parse(&["automation", "update", &id, "--workdays", "CN:07:30"])
    else {
        panic!("automation update parses");
    };
    assert!(
        Cli::try_parse_from(["neha", "standing-work", "list"]).is_err(),
        "the retired standing-work alias is refused"
    );
    assert_eq!(parsed, work);
    assert_eq!(trigger.workdays.as_deref(), Some("CN:07:30"));
    // `automation` is the canonical name and reads the same command line.
    let Top::Automation {
        command: AutomationCommand::List { bot, json: false },
    } = parse(&["automation", "list"])
    else {
        panic!("neha automation list parses");
    };
    assert_eq!(bot, None);
    assert_eq!(
        parse_workdays("CN:07:30").unwrap(),
        neha::record::AutomationWorkdays {
            calendar: "CN".to_owned(),
            time: "07:30".to_owned(),
        }
    );
    for bad in ["", "CN", "CN:7:30", "CN:24:00", "XX:07:30", ":07:30"] {
        assert!(parse_workdays(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn automation_skip_reasons_are_human_readable() {
    for (reason, expected) in [
        (
            AutomationSkipReason::Active,
            "the previous run is still active",
        ),
        (AutomationSkipReason::Paused, "the Automation is paused"),
        (
            AutomationSkipReason::Stale,
            "the missed Firing is more than 24 hours old",
        ),
        (
            AutomationSkipReason::Throttled,
            "the Space's concurrency or hourly limit is reached",
        ),
    ] {
        assert_eq!(automation_skip_reason_text(reason), expected);
    }
}

#[test]
fn a_question_option_is_one_based_and_keeps_the_offered_text() {
    let view = question_fixture(json!({
        "input": {"text": "Which environment?", "options": ["Staging", "Production"]},
    }));
    assert_eq!(
        question_answer(&view, Some(1), None).unwrap(),
        neha::record::QuestionAnswer::Answered {
            text: "Staging".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        }
    );
    assert_eq!(
        question_answer(&view, Some(1), Some("Only this account".to_owned())).unwrap(),
        neha::record::QuestionAnswer::Answered {
            text: "Staging\nOnly this account".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        }
    );
    assert_eq!(
        question_answer(&view, None, Some("  Our own environment  ".to_owned())).unwrap(),
        neha::record::QuestionAnswer::Answered {
            text: "Our own environment".to_owned(),
            option: None,
            options: None,
            answers: None,
        }
    );
    for option in [0, 3] {
        assert!(question_answer(&view, Some(option), None).is_err());
    }
}

#[test]
fn a_question_row_shows_options_and_rounded_expiry() {
    let question = Id::new();
    let run = Id::new();
    let bot = Id::new();
    let user = Id::new();
    let now = Timestamp::from_microseconds(1_764_112_704_000_000).unwrap();
    let expires = Timestamp::from_microseconds(now.as_microseconds() + 60_000_001).unwrap();
    assert_eq!(remaining_minutes(&expires.to_string(), now), Some(2));
    assert_eq!(remaining_minutes(&now.to_string(), now), Some(0));
    let mut view = question_fixture(json!({
        "question": question,
        "run": run,
        "bot": bot,
        "acting": user,
        "input": {
            "text": "Which environment?",
            "options": ["Staging", "Production"],
        },
        "expires_at": expires,
    }));
    let bots: Vec<BotListEntry> = fixture(json!([
        {"id": bot, "owner": Id::new(), "name": "Scout", "computer": Id::new(), "chat": Id::new()}
    ]));
    let row = question_row(&view, &bots).unwrap();
    assert!(
        row.starts_with(&format!("{question}  {run}  Scout ({bot})")),
        "{row}"
    );
    assert!(row.contains("  1. Staging  2. Production"), "{row}");
    assert!(row.contains("expires in "), "{row}");
    view.decision = Some(neha::record::QuestionDecision::Answered {
        text: "Staging".to_owned(),
        option: None,
        options: None,
        answers: None,
    });
    assert_eq!(question_state(&view), "answered");
    view.decision = Some(neha::record::QuestionDecision::Skipped);
    assert_eq!(question_state(&view), "skipped");
    view.decision = None;
    view.expired = true;
    assert_eq!(question_state(&view), "expired");
    view.expired = false;
    view.closed = true;
    assert_eq!(question_state(&view), "closed");
    assert!(!pending_question_for(&view, user));
}

#[test]
fn multiple_choice_questions_show_their_marker_and_options() {
    let bot = Id::new();
    let bots: Vec<BotListEntry> = fixture(json!([
        {"id": bot, "owner": Id::new(), "name": "Scout", "computer": Id::new(), "chat": Id::new()}
    ]));
    let view = question_fixture(json!({
        "input": {
            "text": "Which regions?",
            "options": ["EU", "US", "APAC"],
            "multi": true,
        },
    }));
    let row = question_row(&view, &bots).unwrap();
    assert!(row.contains("Which regions?  [multi-select]"), "{row}");
    assert!(row.contains("  1. EU  2. US  3. APAC"), "{row}");

    let mut out = Vec::new();
    write_question_details(&mut out, &view, &bots, &[]).unwrap();
    let details = String::from_utf8(out).unwrap();
    assert!(details.contains("  multi-select\n"), "{details}");
    assert!(details.contains("  option 1 EU\n"), "{details}");
    assert!(details.contains("  option 2 US\n"), "{details}");
    assert!(details.contains("  option 3 APAC\n"), "{details}");

    // A multiple-choice Question answers with text; --option is refused.
    assert_eq!(
        question_answer(&view, None, Some("  EU and APAC  ".to_owned())).unwrap(),
        neha::record::QuestionAnswer::Answered {
            text: "EU and APAC".to_owned(),
            option: None,
            options: None,
            answers: None,
        }
    );
    let error = question_answer(&view, Some(1), None).unwrap_err();
    assert!(error.to_string().contains("TEXT argument"), "{error}");
}

#[test]
fn a_light_form_shows_its_fields_and_answers_with_text() {
    let bot = Id::new();
    let bots: Vec<BotListEntry> = fixture(json!([
        {"id": bot, "owner": Id::new(), "name": "Scout", "computer": Id::new(), "chat": Id::new()}
    ]));
    let view = question_fixture(json!({
        "input": {
            "text": "Plan the trip",
            "fields": [
                {"id": "destination", "label": "Destination", "kind": "choice", "options": ["Hangzhou", "Chengdu"]},
                {"id": "activities", "label": "Activities", "kind": "multi_choice", "options": ["Hike", "Food"]},
                {"id": "budget", "label": "Budget", "kind": "text", "placeholder": "2000 CNY"},
                {"id": "pickup", "label": "Airport pickup", "kind": "boolean", "yes_label": "Need it", "no_label": "Not needed"}
            ],
        },
    }));
    let row = question_row(&view, &bots).unwrap();
    assert!(row.contains("[4 fields]"), "{row}");
    assert!(
        row.contains("1. Destination: 1. Hangzhou, 2. Chengdu"),
        "{row}"
    );
    assert!(
        row.contains("2. Activities: multi-select 1. Hike, 2. Food"),
        "{row}"
    );
    assert!(row.contains("3. Budget: placeholder 2000 CNY"), "{row}");
    assert!(
        row.contains("4. Airport pickup: Need it / Not needed"),
        "{row}"
    );

    let mut out = Vec::new();
    write_question_details(&mut out, &view, &bots, &[]).unwrap();
    let details = String::from_utf8(out).unwrap();
    assert!(details.contains("  field 1 Destination\n"), "{details}");
    assert!(
        details.contains("    option 1 Hangzhou\n    option 2 Chengdu\n"),
        "{details}"
    );
    assert!(details.contains("  field 2 Activities\n"), "{details}");
    assert!(
        details.contains("    multi-select\n    option 1 Hike\n    option 2 Food\n"),
        "{details}"
    );
    assert!(
        details.contains("  field 3 Budget\n    placeholder 2000 CNY\n"),
        "{details}"
    );
    assert!(
        details.contains("  field 4 Airport pickup\n    yes Need it\n    no Not needed\n"),
        "{details}"
    );

    // A form answers with natural language text; --option is refused.
    assert_eq!(
        question_answer(&view, None, Some("  杭州，两个人  ".to_owned())).unwrap(),
        neha::record::QuestionAnswer::Answered {
            text: "杭州，两个人".to_owned(),
            option: None,
            options: None,
            answers: None,
        }
    );
    let error = question_answer(&view, Some(1), None).unwrap_err();
    assert!(error.to_string().contains("TEXT argument"), "{error}");

    // Default boolean labels and an empty text hint stay readable.
    let minimal = question_fixture(json!({
        "input": {
            "text": "Quick check",
            "fields": [
                {"id": "pickup", "label": "Airport pickup", "kind": "boolean"},
                {"id": "notes", "label": "Notes", "kind": "text"}
            ],
        },
    }));
    let row = question_row(&minimal, &bots).unwrap();
    assert!(row.contains("[2 fields]"), "{row}");
    assert!(row.contains("1. Airport pickup: Yes / No"), "{row}");
    assert!(row.contains("2. Notes: text"), "{row}");
}

#[test]
fn an_expired_question_decision_is_an_error() {
    let question = Id::new();
    for skipped in [false, true] {
        let answer = QuestionDecideResult {
            question,
            run: None,
            user: Id::new(),
            decision: None,
            status: Some(QuestionDecideStatus::Expired),
        };
        let error = print_question_decision(&answer, question, skipped).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("expired; no answer was recorded")
        );
    }
}

#[test]
fn an_expired_approval_decision_is_an_error() {
    let approval = Id::new();
    for allow in [false, true] {
        let answer = ApprovalDecisionResult {
            approval,
            run: Id::new(),
            user: Id::new(),
            status: ApprovalDecisionStatus::Expired,
            rules: None,
            rule: None,
            overridden: None,
            grant: None,
            scope: None,
            read_grant: None,
        };
        let error = approval_decision_line(&answer, allow, approval).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("expired; no action was executed")
        );
    }
}

#[test]
fn an_expired_credential_submission_is_an_error() {
    let answer = VaultSubmitResult::Expired {
        request: Id::new(),
        run: Id::new(),
        user: Id::new(),
        status: neha_space_api::responses::VaultExpiredStatus::Expired,
    };
    let error = super::submitted_line(&answer, Id::new()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("expired; no Vault entry was saved")
    );
}

#[test]
fn question_wait_advice_names_the_conversation_and_both_commands() {
    let run = Id::new();
    let question = Id::new();
    let chat = Id::new();
    let advice = waiting_question_advice(run, question, chat, false);
    assert!(
        advice.contains(&format!("run {run} is waiting for question {question}")),
        "{advice}"
    );
    assert!(
        advice.contains(&format!("neha chat send --chat {chat} <text>")),
        "{advice}"
    );
    assert!(
        advice.contains(&format!("neha question skip {question}")),
        "{advice}"
    );
    assert!(waiting_question_advice(run, question, chat, true).contains("--group"));
}

#[test]
fn all_rules_parse() {
    use super::approvals::RuleCommand;

    let model = Id::new().to_string();
    let Top::Rule { command } = parse(&["rule", "list", "--all"]) else {
        panic!("rule list --all parses");
    };
    assert!(matches!(
        command,
        RuleCommand::List {
            bot: None,
            all: true,
            json: false,
        }
    ));
    let Top::Rule { command } = parse(&["rule", "list", "--bot", &model]) else {
        panic!("rule list --bot parses");
    };
    assert!(matches!(
        command,
        RuleCommand::List {
            bot: Some(_),
            all: false,
            json: false,
        }
    ));
    assert!(
        Cli::try_parse_from(["neha", "rule", "list", "--all", "--bot", &model]).is_err(),
        "--all and --bot exclude each other"
    );
}

#[test]
fn a_rule_prefix_is_checked_against_its_tool() {
    validate_rule_arguments("shell", None, None, None, None, None).unwrap();
    validate_rule_arguments("shell", Some("git"), None, None, None, None).unwrap();
    validate_rule_arguments("read_file", None, Some("/home/ada"), None, None, None).unwrap();
    validate_rule_arguments("write_file", None, Some("."), None, None, None).unwrap();
    validate_rule_arguments("get_weather", None, None, None, None, Some("weather")).unwrap();
    validate_rule_arguments(
        "run_skill_script",
        None,
        None,
        Some("weekly-report"),
        Some("collect.sh"),
        None,
    )
    .unwrap();

    for (tool, command_prefix, path_prefix, expected) in [
        ("shell", Some("git"), Some("/tmp"), "at most one"),
        ("read_file", Some("git"), None, "--command-prefix"),
        ("shell", None, Some("/tmp"), "--path-prefix"),
        ("shell", None, Some("/tmp"), "--path-prefix"),
        ("shell", Some("  "), None, "must not be empty"),
        ("read_file", None, Some(" "), "must not be empty"),
        ("   ", None, None, "--tool"),
    ] {
        let error = validate_rule_arguments(tool, command_prefix, path_prefix, None, None, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{tool:?}: {error}");
    }
    for (tool, command_prefix, path_prefix, skill, script, expected) in [
        (
            "shell",
            None,
            None,
            Some("weekly-report"),
            Some("collect.sh"),
            "not run_skill_script",
        ),
        ("run_skill_script", None, None, None, None, "needs --skill"),
        (
            "run_skill_script",
            Some("git"),
            None,
            Some("weekly-report"),
            Some("collect.sh"),
            "no command or path prefix",
        ),
    ] {
        let error = validate_rule_arguments(tool, command_prefix, path_prefix, skill, script, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{tool:?}: {error}");
    }
    // A server's tool rule names the server and the tool and carries no
    // prefix; a prefix can only ever match nothing, so it is refused here.
    for (server, command_prefix, path_prefix, expected) in [
        (Some("weather"), Some("git"), None, "no --command-prefix"),
        (Some("weather"), None, Some("/tmp"), "no --command-prefix"),
        (Some("  "), None, None, "must not be empty"),
    ] {
        let error = validate_rule_arguments(
            "get_weather",
            command_prefix,
            path_prefix,
            None,
            None,
            server,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(expected), "{server:?}: {error}");
    }
}

#[test]
fn a_card_hides_always_allow_until_a_rule_asked() {
    let rule = approval_card("shell", ApprovalReason::Rule);
    let rendered = rule.render();
    assert!(rendered.contains("Approval "), "{rendered}");
    assert!(rendered.contains("for shell"), "{rendered}");
    assert!(
        rendered.contains("printf approved > proof.txt"),
        "{rendered}"
    );
    assert!(rendered.contains("reason: a rule you set"), "{rendered}");
    assert_eq!(rule.options(), "[a]llow / [A]lways allow / [d]eny / [q]uit");

    let first_use = approval_card("shell", ApprovalReason::FirstUseLocal);
    let rendered = first_use.render();
    assert!(
        rendered
            .contains("reason: the first use of this computer, which runs commands as its owner"),
        "{rendered}"
    );
    // A first use without the owner's named scope neither offers nor
    // describes Always allow.
    assert_eq!(first_use.options(), "[a]llow / [d]eny / [q]uit");
    assert!(!rendered.contains("Always allow"), "{rendered}");
}

#[test]
fn the_machine_owner_may_always_allow_their_bots_in_the_terminal() {
    let mut card = approval_card("shell", ApprovalReason::FirstUseLocal);
    card.lasting_scope =
        LastingScope::Named("every Bot of yours on this Local Computer".to_owned());
    assert_eq!(card.options(), "[a]llow / [A]lways allow / [d]eny / [q]uit");
    let rendered = card.render();
    assert!(
        rendered.contains("Always allow covers: every Bot of yours on this Local Computer"),
        "{rendered}"
    );

    // The terminal accepts the owner's A, and the scope words come from the
    // Space rather than a locally derived command prefix.
    let mut input = std::io::Cursor::new(b"A\n");
    let mut output = Vec::new();
    assert_eq!(
        read_decision(&card, &mut input, &mut output).unwrap(),
        Decision::AlwaysAllow
    );
}

#[test]
fn a_group_card_never_offers_the_owner_first_use_answer() {
    let card = ApprovalCard {
        group: true,
        lasting_scope: LastingScope::Named("every Bot of yours on this Local Computer".to_owned()),
        ..approval_card("shell", ApprovalReason::FirstUseLocal)
    };
    assert_eq!(card.always_scope(), None);
    assert_eq!(card.options(), "[a]llow / [d]eny / [q]uit");
}

#[test]
fn a_local_computer_scope_reads_as_the_owner_answer() {
    let scope: ApprovalScopeDisplay = fixture(json!({"local_computer": {"computer": Id::new()}}));
    assert_eq!(
        super::scope_text(&scope).unwrap(),
        "every Bot of yours on this Local Computer"
    );
}

#[test]
fn application_cards_offer_the_named_grant_even_in_a_shared_container() {
    let scope = json!({"app_grant": {
        "computer": Id::new(),
        "app_id": "com.example.notes",
        "app_name": "Notes",
        "allow_foreground": false,
        "also_allow_local": false,
    }});
    assert_eq!(
        super::scope_text(&fixture::<ApprovalScopeDisplay>(scope.clone())).as_deref(),
        Some("viewing and operating Notes")
    );
    for reason in [ApprovalReason::AppAccess, ApprovalReason::AppForeground] {
        let view = full_approval(
            "app_act",
            reason,
            json!({
                "summary": "Notes",
                "lasting_scope": scope,
                "arguments": {"actions": [{"kind": "activate"}]},
            }),
        );
        let mut card = ApprovalCard::from_view(&view);
        card.group = true;
        assert_eq!(
            card.always_scope().as_deref(),
            Some("viewing and operating Notes")
        );
        assert!(card.options().contains("[A]lways allow"), "{card:?}");
        assert!(!card.reason_text().is_empty());
    }
}

#[test]
fn a_group_card_never_offers_a_lasting_allow() {
    let card = ApprovalCard {
        group: true,
        ..approval_card("shell", ApprovalReason::Rule)
    };
    assert_eq!(card.options(), "[a]llow / [d]eny / [q]uit");
    assert_eq!(card.answers(), "a, d");
    assert_eq!(card.always_scope(), None);
    assert!(!card.render().contains("Always allow"));
    assert_eq!(
        decision_from_input("A", card.offers_always()),
        None,
        "a Group answer cannot become a lasting rule"
    );
}

#[test]
fn group_read_rows_escape_control_characters() {
    let author = Id::new();
    let entry = thread_fixture(json!({
        "thread": {
            "author": {"kind": "user", "id": author},
            "preview": "deploy\u{7}now",
            "reply_count": 2,
        }
    }));
    let row = group_thread_row(&entry);
    assert!(
        !row.contains('\u{7}'),
        "the terminal never sees a raw control byte"
    );
    assert!(row.contains("\\u{0007}"), "{row}");

    let answer = vec![
        message_fixture("1", "user", "a\u{7}b", json!({})),
        message_fixture("2", "bot", "ok", json!({"file": Id::new()})),
    ];
    let rows = group_read_rows(&answer);
    assert!(
        rows.iter().all(|row| !row.contains('\u{7}')),
        "every Message row is escaped: {rows:?}"
    );
    assert!(rows[0].contains("\\u{0007}"), "{:?}", rows[0]);
    assert!(rows[2].starts_with("  file "), "{:?}", rows[2]);
}

#[test]
fn group_read_rows_name_a_page_deliverable() {
    let page = Id::new();
    let answer = vec![
        message_fixture(
            "1",
            "bot",
            "",
            json!({"card": {"kind": "page", "input": {"page": page, "version": 3}}}),
        ),
        message_fixture("2", "user", "", json!({})),
    ];
    let rows = group_read_rows(&answer);
    assert_eq!(rows[0], "[1] Bot:");
    assert_eq!(
        rows[1],
        format!("  [Page id={page} version=3]"),
        "a Page-only reply names its deliverable"
    );
    assert_eq!(rows[2], "[2] User:");
}

/// One Bot Message whose reply text is followed by a Card.
fn carded_fixture(seq: &str, text: &str, card: Value) -> MessageView {
    message_fixture(seq, "bot", text, json!({"card": card}))
}

#[test]
fn read_rows_name_an_action_card_with_its_cli_equivalent() {
    let models = json!({
        "kind": "action",
        "input": {
            "target": {"kind": "settings", "section": "models"},
            "label": "Path C:\\keys",
            "description": "then I continue",
        },
    });
    let rows = group_read_rows(&[carded_fixture("1", "Pick a Model", models.clone())]);
    assert_eq!(rows[0], "[1] Bot: Pick a Model");
    assert_eq!(
        rows[1],
        "  Action: Path C:\\\\keys (then I continue) — open Settings → Models in Neha, or run: neha provider list / neha model list",
        "a Group read escapes the Bot's label like its text"
    );
    let rows = chat_read_rows(&[carded_fixture("1", "Pick a Model", models)]);
    assert_eq!(
        rows[1],
        "  Action: Path C:\\keys (then I continue) — open Settings → Models in Neha, or run: neha provider list / neha model list",
        "a Chat read keeps the Bot's own label as it keeps its text"
    );

    // A Card whose input does not validate is left out rather than failing the read.
    let broken = json!({"kind": "action", "input": {"target": {"kind": "settings", "section": "models"}, "label": "x\u{7}y"}});
    let rows = group_read_rows(&[carded_fixture("2", "", broken)]);
    assert_eq!(rows, ["[2] Bot:"]);
}

#[test]
fn read_rows_name_an_interactive_view_card() {
    let card = json!({
        "kind": "widget",
        "input": {
            "title": "Compound Interest Calculator",
            "description": "Compare 10-year vs 30-year returns.",
        },
    });
    let rows = chat_read_rows(&[carded_fixture("1", "", card)]);
    assert_eq!(
        rows,
        [
            "[1] Bot:".to_owned(),
            "  Interactive view: Compound Interest Calculator".to_owned(),
            "  Compare 10-year vs 30-year returns.".to_owned(),
        ],
        "the CLI read labels the Card as the app does"
    );
}

#[test]
fn every_action_target_names_the_app_and_only_real_commands() {
    use neha::record::{
        ActionCardInput, ActionTarget, BoardOpen, GroupOpen, PluginsTab, SettingsSection,
    };

    let board = Id::new();
    let group = Id::new();
    let settings = |section: SettingsSection, add: bool| ActionTarget::Settings {
        section,
        add,
        computer_id: None,
    };
    let targets = [
        (
            settings(SettingsSection::Preferences, false),
            "neha preference show".to_owned(),
        ),
        (
            settings(SettingsSection::Models, false),
            "neha provider list".to_owned(),
        ),
        (
            settings(SettingsSection::Computers, false),
            "neha computer pair".to_owned(),
        ),
        (
            settings(SettingsSection::Computers, true),
            "neha computer add".to_owned(),
        ),
        (
            settings(SettingsSection::Channels, false),
            "neha channel connect".to_owned(),
        ),
        (
            settings(SettingsSection::Approvals, false),
            "neha approval rule list".to_owned(),
        ),
        (
            settings(SettingsSection::Usage, false),
            "neha usage me".to_owned(),
        ),
        (
            settings(SettingsSection::Vault, false),
            "neha vault list".to_owned(),
        ),
        (
            settings(SettingsSection::Account, false),
            "neha whoami".to_owned(),
        ),
        (
            settings(SettingsSection::General, false),
            "neha space settings".to_owned(),
        ),
        (
            settings(SettingsSection::Members, false),
            "neha invitation list".to_owned(),
        ),
        (
            settings(SettingsSection::Labs, false),
            "neha feature enable <key>".to_owned(),
        ),
        (ActionTarget::RemoteAccess, String::new()),
        (
            ActionTarget::PluginsTab {
                tab: PluginsTab::Discover,
            },
            "neha plugin browse".to_owned(),
        ),
        (
            ActionTarget::PluginsTab {
                tab: PluginsTab::Added,
            },
            "neha plugin list".to_owned(),
        ),
        (
            ActionTarget::Plugin {
                plugin: "gmail".to_owned(),
            },
            "neha plugin show gmail".to_owned(),
        ),
        (
            ActionTarget::PluginAddUrl {
                add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                name: Some("AlphaPilot".to_owned()),
            },
            String::new(),
        ),
        (ActionTarget::Automations, "neha automation list".to_owned()),
        (
            ActionTarget::Board {
                board_id: board,
                open: BoardOpen::View,
            },
            format!("neha board show {board}"),
        ),
        (
            ActionTarget::Board {
                board_id: board,
                open: BoardOpen::Share,
            },
            format!("neha board grant list {board}"),
        ),
        (
            ActionTarget::Group {
                group_id: group,
                open: GroupOpen::View,
            },
            format!("neha group read {group}"),
        ),
        (
            ActionTarget::Group {
                group_id: group,
                open: GroupOpen::Members,
            },
            format!("neha group show {group}"),
        ),
    ];
    for (target, command) in targets {
        let action = ActionCardInput {
            target,
            label: "Go".to_owned(),
            description: None,
        };
        let hint = action_hint(&action, &|text| text.to_owned());
        assert!(hint.starts_with("Go — "), "{hint}");
        if command.is_empty() {
            assert!(hint.ends_with("; the CLI cannot."), "{hint}");
            continue;
        }
        assert!(
            hint.contains(" in Neha") && hint.contains(&command),
            "{hint}"
        );
        // Every command the line names is a real `neha` command path, which
        // `--help` proves without the command's arguments.
        let run = hint
            .rsplit_once("or run: ")
            .map(|(_, run)| run)
            .unwrap_or_default();
        for named in run.split(" / ") {
            let path: Vec<&str> = named
                .split_whitespace()
                .take_while(|word| !word.starts_with(['<', '(']))
                .collect();
            let error = match Cli::try_parse_from(path.into_iter().chain(["--help"])) {
                Err(error) => error,
                Ok(_) => panic!("{named:?} must take arguments, not parse as a command"),
            };
            assert!(
                matches!(error.kind(), clap::error::ErrorKind::DisplayHelp),
                "{named:?} must be a real command: {error}"
            );
        }
    }
    let action = ActionCardInput {
        target: ActionTarget::PluginAddUrl {
            add_url: "https://api.alphapilot.tech/mcp".to_owned(),
            name: Some("AlphaPilot".to_owned()),
        },
        label: "Go".to_owned(),
        description: None,
    };
    let hint = action_hint(&action, &|text| text.to_owned());
    assert!(
        hint.contains("Plugins → Discover (Add URL)")
            && hint.contains("https://api.alphapilot.tech/mcp")
            && hint.contains("AlphaPilot"),
        "the CLI shows the actual destination, not only the model's label: {hint}"
    );
}

#[test]
fn read_rows_name_an_invitation_card_without_its_link() {
    let invitation = Id::new();
    let board = Id::new();
    let card = json!({
        "kind": "invitation",
        "input": {
            "invitation_id": invitation,
            "created_by": Id::new(),
            "max_uses": 2,
            "expires_at": 0,
            "landing_kind": "board",
            "landing_id": board,
            "landing_title": "Launch\\plan",
            "label": "For Li",
        },
    });
    let rows = group_read_rows(&[carded_fixture("3", "", card.clone())]);
    assert_eq!(
        rows,
        [
            "[3] Bot:".to_owned(),
            format!(
                "  Invitation {invitation} for Board \"Launch\\\\plan\", label \"For Li\", expires 1970-01-01T00:00:00Z — manage with: neha invitation list / neha invitation link {invitation} / neha invitation revoke {invitation}"
            ),
        ],
        "the Card names its target and the commands that manage it, never a link"
    );
    let rows = chat_read_rows(&[carded_fixture("3", "", card)]);
    assert!(
        rows[1].contains("for Board \"Launch\\plan\""),
        "{:?}",
        rows[1]
    );

    // An invitation to the Space alone names no container.
    let plain = json!({
        "kind": "invitation",
        "input": {"invitation_id": invitation, "created_by": Id::new(), "max_uses": 1, "expires_at": 0},
    });
    let rows = group_read_rows(&[carded_fixture("4", "", plain)]);
    assert!(
        rows[1].starts_with(&format!(
            "  Invitation {invitation} to join this Space, expires "
        )),
        "{:?}",
        rows[1]
    );
    assert!(
        !rows.iter().any(|row| row.contains("space-invite#")),
        "{rows:?}"
    );
}

#[test]
fn canvas_read_text_escapes_a_terminal_but_not_a_pipe() {
    let content = "# Plan\n\tdeliver\u{7}";
    assert_eq!(
        canvas_read_text(content, true),
        "# Plan\n\tdeliver\\u{0007}"
    );
    assert_eq!(canvas_read_text(content, false), content);
}

#[test]
fn a_card_words_every_recorded_range() {
    let card = |scope: serde_json::Value| {
        let view = full_approval(
            "read_file",
            ApprovalReason::Rule,
            json!({
                "summary": "read_file: notes.txt",
                "lasting_scope": scope,
                "arguments": {"path": "notes.txt"},
            }),
        );
        ApprovalCard::from_view(&view)
    };

    // The root is a range like the rest, and a record written before the
    // structure carries the sentence it stated.
    assert_eq!(
        card(json!({"root": {}})).always_scope(),
        Some("files in the working directory root".to_owned())
    );
    assert_eq!(
        card(json!({"legacy": "reads go under /work"})).always_scope(),
        Some("reads go under /work".to_owned())
    );
    assert_eq!(
        card(json!({"tool": {"tool": "shell"}})).always_scope(),
        Some("all shell actions".to_owned())
    );
    assert_eq!(
        card(json!({"script": {"skill": "notes", "script": "run.sh"}})).always_scope(),
        Some("the script run.sh of skill notes".to_owned())
    );
    assert_eq!(
        card(json!({"server": {"server": "docs"}})).always_scope(),
        Some("this tool of docs".to_owned())
    );
    assert_eq!(
        card(json!({"grant": {"folder": "/tmp"}})).always_scope(),
        Some("writes under /tmp".to_owned())
    );
    // A Space from before the upgrade sends the range as one sentence, and
    // a fresh CLI has to read it as the range it names.
    assert_eq!(
        card(json!("shell commands starting with \"printf\"")).always_scope(),
        Some("shell commands starting with \"printf\"".to_owned())
    );
    // An empty scope names no range, so it offers no Always allow.
    let empty = card(json!(""));
    assert_eq!(empty.always_scope(), None);
    assert!(!empty.options().contains("Always allow"));
    assert_eq!(card(json!({"legacy": ""})).always_scope(), None);
}

#[test]
fn a_card_reads_the_space_view_fields() {
    let view = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "summary": "printf hi",
            "ambiguous": true,
            "cautions": ["not_undoable"],
            "lasting_scope": {"shell": {"prefix": "printf"}},
            "arguments": {"command": "printf hi"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert!(card.ambiguous);
    assert_eq!(card.cautions, vec![Caution::NotUndoable]);
    assert_eq!(
        card.lasting_scope,
        LastingScope::Named("shell commands starting with \"printf\"".to_owned())
    );
    assert_eq!(card.arguments.get("command"), Some(&json!("printf hi")));
    let rendered = card.render();
    assert!(
        rendered.contains("This action cannot be undone."),
        "{rendered}"
    );
    assert!(
        rendered.contains("Always allow covers: shell commands starting with \"printf\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("reason: a form no rule can judge"),
        "{rendered}"
    );
}

#[test]
fn a_card_names_the_directory_the_run_works_in() {
    let view = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "summary": "printf hi",
            "cwd": "/work/logs",
            "arguments": {"command": "printf hi"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert_eq!(card.cwd.as_deref(), Some("/work/logs"));
    let rendered = card.render();
    assert!(rendered.contains("\n  in /work/logs"), "{rendered}");
    // The line sits with the action it belongs to, before the reason.
    let action = rendered
        .find("printf hi")
        .expect("the card names the action");
    let directory = rendered
        .find("in /work/logs")
        .expect("the card names the directory");
    let reason = rendered.find("reason:").expect("the card names a reason");
    assert!(action < directory && directory < reason, "{rendered}");

    // A run that named no directory shows no line; an empty one is none.
    let bare = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({"summary": "printf hi", "arguments": {"command": "printf hi"}}),
    );
    let rendered = ApprovalCard::from_view(&bare).render();
    assert!(!rendered.contains("\n  in "), "{rendered}");
    let empty = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({"summary": "printf hi", "cwd": "", "arguments": {"command": "printf hi"}}),
    );
    let rendered = ApprovalCard::from_view(&empty).render();
    assert!(!rendered.contains("\n  in "), "{rendered}");
}

#[test]
fn a_card_shows_the_cautions_the_space_names() {
    // The Space names the cautions; the tool alone cannot say what an
    // action changes or shares.
    let mut card = approval_card("read_file", ApprovalReason::Rule);
    card.cautions = vec![Caution::NotUndoable];
    let rendered = card.render();
    assert!(
        rendered.contains("This action cannot be undone."),
        "{rendered}"
    );

    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.cautions = vec![
        Caution::NotUndoable,
        Caution::ChangesSecurity,
        Caution::SharesData,
    ];
    let rendered = card.render();
    assert!(
        rendered.contains("This action cannot be undone."),
        "{rendered}"
    );
    assert!(
        rendered.contains("This action changes sign-in or security settings."),
        "{rendered}"
    );
    assert!(
        rendered.contains("This action shares data outside this chat."),
        "{rendered}"
    );
    // The cautions come after the tool, summary, and reason.
    let reason = rendered.find("reason:").expect("the card names a reason");
    let caution = rendered
        .find("This action cannot be undone.")
        .expect("the card names the caution");
    assert!(reason < caution, "{rendered}");

    // A record written before the cautions list names none, and the card
    // then shows no caution.
    let rendered = approval_card("shell", ApprovalReason::Rule).render();
    assert!(!rendered.contains("cannot be undone"), "{rendered}");
    assert!(!rendered.contains("security settings"), "{rendered}");
    assert!(!rendered.contains("outside this chat"), "{rendered}");
}

#[test]
fn a_card_does_not_blame_a_rule_when_no_rule_can_judge() {
    // An ambiguous approval has no matching rule: the card must not say a
    // rule asked, while an ordinary rule approval still names the rule.
    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.ambiguous = true;
    let rendered = card.render();
    assert!(
        rendered.contains("reason: a form no rule can judge"),
        "{rendered}"
    );
    assert!(!rendered.contains("a rule you set"), "{rendered}");

    let card = approval_card("shell", ApprovalReason::Rule);
    let rendered = card.render();
    assert!(rendered.contains("reason: a rule you set"), "{rendered}");
    assert!(!rendered.contains("a form no rule can judge"), "{rendered}");

    // The first-use reason is unchanged even if the field says ambiguous.
    for ambiguous in [false, true] {
        let mut card = approval_card("shell", ApprovalReason::FirstUseLocal);
        card.ambiguous = ambiguous;
        let rendered = card.render();
        assert!(
            rendered.contains(
                "reason: the first use of this computer, which runs commands as its owner"
            ),
            "{rendered}"
        );
        assert!(!rendered.contains("a rule you set"), "{rendered}");
        assert!(!rendered.contains("a form no rule can judge"), "{rendered}");
    }
}

#[test]
fn a_card_shows_what_always_allow_covers() {
    // The Space's scope wins.
    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.lasting_scope = LastingScope::Named("shell commands starting with \"git\"".to_owned());
    let rendered = card.render();
    assert!(
        rendered.contains("Always allow covers: shell commands starting with \"git\""),
        "{rendered}"
    );

    // Without the field the scope is derived from the command's first word.
    let card = approval_card("shell", ApprovalReason::Rule);
    let rendered = card.render();
    assert!(
        rendered.contains("Always allow covers: shell commands starting with \"printf\""),
        "{rendered}"
    );

    // File scopes name the parent directory, or the working directory root.
    let mut card = approval_card("read_file", ApprovalReason::Rule);
    card.arguments = json!({"path": "logs/run.txt"});
    assert!(
        card.render()
            .contains("Always allow covers: files under \"logs\""),
        "{}",
        card.render()
    );
    card.arguments = json!({"path": "note.txt"});
    assert!(
        card.render()
            .contains("Always allow covers: files in the working directory root"),
        "{}",
        card.render()
    );
    card.arguments = json!({"path": "/tmp/report.txt"});
    assert!(
        card.render()
            .contains("Always allow covers: files under \"/tmp\""),
        "{}",
        card.render()
    );
    // An unknown tool without a scope cannot derive one, so no Always
    // allow is offered.
    let mut card = approval_card("future_tool", ApprovalReason::Rule);
    card.arguments = serde_json::Value::Null;
    assert!(
        !card.render().contains("Always allow covers"),
        "{}",
        card.render()
    );
    assert!(
        !card.options().contains("[A]lways allow"),
        "{}",
        card.options()
    );

    // First use has no Always allow, so it names no lasting scope.
    let rendered = approval_card("shell", ApprovalReason::FirstUseLocal).render();
    assert!(!rendered.contains("Always allow covers"), "{rendered}");
}

#[test]
fn a_card_offers_always_only_with_a_lasting_scope() {
    // The Space named a scope: Always allow is offered with that reach.
    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.lasting_scope = LastingScope::Named("shell commands starting with \"git\"".to_owned());
    assert!(card.options().contains("[A]lways allow"), "{card:?}");
    assert!(
        card.render()
            .contains("Always allow covers: shell commands starting with \"git\""),
        "{}",
        card.render()
    );

    // The Space said this action has no lasting scope (for example a path
    // the Space refused): no Always allow, and no scope line.
    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.lasting_scope = LastingScope::Unavailable;
    assert!(
        !card.options().contains("[A]lways allow"),
        "{}",
        card.options()
    );
    assert!(
        !card.render().contains("Always allow covers"),
        "{}",
        card.render()
    );

    // A missing field is derived when the action allows it.
    let card = approval_card("shell", ApprovalReason::Rule);
    assert!(card.options().contains("[A]lways allow"), "{card:?}");
    assert!(
        card.render()
            .contains("Always allow covers: shell commands starting with \"printf\""),
        "{}",
        card.render()
    );

    // A missing field that cannot be derived offers no Always allow.
    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.arguments = serde_json::Value::Null;
    assert!(
        !card.options().contains("[A]lways allow"),
        "{}",
        card.options()
    );
    assert!(
        !card.render().contains("Always allow covers"),
        "{}",
        card.render()
    );

    // The Space omits the field for a scope it cannot name; the CLI then
    // derives one from the tool only when it can.
    let view = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "summary": "printf hi",
            "ambiguous": false,
            "cautions": ["not_undoable"],
            "arguments": {"command": "printf hi"},
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert_eq!(card.lasting_scope, LastingScope::Missing);
    assert!(
        card.options().contains("[A]lways allow"),
        "{}",
        card.options()
    );

    // An explicit null is the Space's answer, not a missing field: a non-owner
    // first-use grant sends null because it can never become a lasting rule,
    // and the CLI must not derive one from the tool and offer Always allow.
    let view = full_approval(
        "shell",
        ApprovalReason::Grant,
        json!({
            "summary": "write /etc/hosts",
            "ambiguous": false,
            "cautions": ["not_undoable"],
            "arguments": {"command": "printf hi"},
            "lasting_scope": null,
        }),
    );
    let card = ApprovalCard::from_view(&view);
    assert_eq!(card.lasting_scope, LastingScope::Unavailable);
    assert!(
        !card.options().contains("[A]lways allow"),
        "{}",
        card.options()
    );
    assert!(
        !card.render().contains("Always allow covers"),
        "{}",
        card.render()
    );
}

#[test]
fn a_card_escapes_control_characters_and_keeps_long_commands() {
    // A control character renders as its escaped form, and the escape
    // character itself is escaped so a literal `\n` cannot pass for a
    // newline.
    assert_eq!(
        escape_text("a\nb\rc\td\u{001b}[31m\\e\u{0007}f"),
        "a\\nb\\rc\\td\\u{001b}[31m\\\\e\\u{0007}f"
    );

    let mut card = approval_card("shell", ApprovalReason::Rule);
    card.summary = "printf 'hi'\n\r\t\u{001b}[2J spoof".to_owned();
    let rendered = card.render();
    assert!(
        !rendered.contains('\u{001b}'),
        "no escape byte: {rendered:?}"
    );
    assert!(rendered.contains("\\n"), "{rendered:?}");
    assert!(rendered.contains("\\r"), "{rendered:?}");
    assert!(rendered.contains("\\t"), "{rendered:?}");
    assert!(rendered.contains("\\u{001b}[2J"), "{rendered:?}");
    assert!(rendered.contains("spoof"), "{rendered:?}");

    // A long command is shown whole; the terminal wraps it.
    let long = format!("printf '{}' > proof.txt", "x".repeat(400));
    card.summary = long.clone();
    let rendered = card.render();
    assert!(
        rendered.contains(&escape_text(&long)),
        "the long command is not clipped: {rendered:?}"
    );
}

#[test]
fn approval_show_names_the_directory_the_run_works_in() {
    let approval = command_approval(
        "shell",
        ApprovalReason::Rule,
        json!({"summary": "printf hi", "arguments": {"command": "printf hi"}}),
    );
    // A view without the directory says nothing about one.
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(!out.contains("cwd"), "{out}");

    // The Space's word is shown, escaped so a card cannot hide itself.
    let approval = command_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "summary": "printf hi",
            "cwd": "/work/logs\u{001b}[2J",
            "arguments": {"command": "printf hi"},
        }),
    );
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("  cwd /work/logs\\u{001b}[2J"), "{out}");
}

#[test]
fn approval_show_prints_the_full_arguments() {
    let command = format!("printf '{}' > proof.txt", "a".repeat(400));
    let rule = Id::new();
    let full = full_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "step": 2,
            "index": 3,
            "rule": rule,
            "ambiguous": false,
            "summary": "printf long",
            "arguments": {"command": command, "cwd": "logs"},
        }),
    );
    let approval = CommandApprovalCard::Full(full.clone());
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("  index 3"), "{out}");
    assert!(out.contains(&format!("  rule {rule}")), "{out}");
    assert!(out.contains("  ambiguous false"), "{out}");
    let expected =
        escape_text(&serde_json::to_string(full.arguments.as_ref().expect("arguments")).unwrap());
    assert!(out.contains(&format!("  arguments {expected}")), "{out}");
    assert!(out.contains(&"a".repeat(400)), "the whole command is shown");
}

#[test]
fn approval_show_marks_an_ambiguous_approval() {
    // A rule that cannot judge the action names no single rule; the User
    // must see that before answering.
    let approval = command_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "ambiguous": true,
            "summary": "printf?",
            "arguments": {"command": "printf? $(date)"},
        }),
    );
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("  ambiguous true"), "{out}");
    assert!(!out.contains("  rule "), "{out}");

    // A view without the field is not called ambiguous.
    let approval = command_approval(
        "shell",
        ApprovalReason::Rule,
        json!({"summary": "printf?", "arguments": {"command": "printf?"}}),
    );
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("  ambiguous false"), "{out}");

    // Recorded cautions are printed on `approval show`.
    let approval = command_approval(
        "shell",
        ApprovalReason::Rule,
        json!({
            "summary": "rm -rf build",
            "cautions": ["not_undoable"],
            "arguments": {"command": "rm -rf build"},
        }),
    );
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("  caution This action cannot be undone."),
        "{out}"
    );
}

#[test]
fn approval_card_render_preserves_multiline_summary_lines() {
    let mut card = approval_card("create_issue", ApprovalReason::FirstMcpCall);
    card.server = Some(Id::new());
    card.summary = "linear: create_issue\ntitle: Fix login\npriority: 1".to_owned();
    let rendered = card.render();
    assert!(
        rendered.contains("\n  linear: create_issue\n    title: Fix login\n    priority: 1"),
        "{rendered}"
    );
}

#[test]
fn a_decision_letter_maps_to_an_approval_answer() {
    for always in [false, true] {
        assert_eq!(decision_from_input("a\n", always), Some(Decision::Allow));
        assert_eq!(decision_from_input(" a ", always), Some(Decision::Allow));
        assert_eq!(decision_from_input("d\n", always), Some(Decision::Deny));
        assert_eq!(decision_from_input("q\n", always), Some(Decision::Quit));
    }
    assert_eq!(
        decision_from_input("A\n", true),
        Some(Decision::AlwaysAllow)
    );
    // The first use of a Local Computer cannot be covered by a rule, so
    // the card does not offer Always allow there.
    assert_eq!(decision_from_input("A\n", false), None);
    for line in ["", "yes", "D", "Q", "aa"] {
        assert_eq!(decision_from_input(line, true), None, "{line:?}");
    }
}

#[test]
fn a_card_reprompts_until_the_answer_is_offered() {
    let card = approval_card("shell", ApprovalReason::Rule);
    let mut input = std::io::Cursor::new(b"x\nA\n");
    let mut output = Vec::new();
    let decision = read_decision(&card, &mut input, &mut output).unwrap();
    assert_eq!(decision, Decision::AlwaysAllow);
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.matches("[a]llow / [A]lways allow").count(), 2);
    assert!(output.contains("answer a, A, d; q quits."), "{output}");

    // A terminal that closed cannot answer.
    let mut input = std::io::Cursor::new(b"");
    let mut output = Vec::new();
    assert_eq!(
        read_decision(&card, &mut input, &mut output).unwrap(),
        Decision::Quit
    );

    // Always allow is not a valid answer for the first use.
    let first_use = approval_card("shell", ApprovalReason::FirstUseLocal);
    let mut input = std::io::Cursor::new(b"A\nq\n");
    let mut output = Vec::new();
    assert_eq!(
        read_decision(&first_use, &mut input, &mut output).unwrap(),
        Decision::Quit
    );
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("answer a, d; q quits."), "{output}");
}

#[test]
fn a_takeover_answer_reads_now_and_not_now() {
    assert_eq!(
        control_request_choice_from_input("now"),
        Some(ControlRequestChoice::TakeControl)
    );
    assert_eq!(
        control_request_choice_from_input(" NOW \n"),
        Some(ControlRequestChoice::TakeControl)
    );
    for line in ["n", "N\n", "not now", " Not  Now "] {
        assert_eq!(
            control_request_choice_from_input(line),
            Some(ControlRequestChoice::NotNow),
            "{line:?}"
        );
    }
    for line in ["", "yes", "never", "no"] {
        assert_eq!(control_request_choice_from_input(line), None, "{line:?}");
    }
}

#[test]
fn a_takeover_prompt_reprompts_until_an_offered_answer() {
    let mut input = std::io::Cursor::new(b"maybe\nn\n");
    let mut output = Vec::new();
    let choice = read_control_request_choice(&mut input, &mut output).unwrap();
    assert_eq!(choice, Some(ControlRequestChoice::NotNow));
    let output = String::from_utf8(output).unwrap();
    assert!(
        output.contains("Take control in the web app, or type `n` for Not now:"),
        "{output}"
    );
    assert!(output.contains("answer now, not now, or n."), "{output}");

    // A terminal that closed leaves the request for another client.
    let mut input = std::io::Cursor::new(b"");
    let mut output = Vec::new();
    assert_eq!(
        read_control_request_choice(&mut input, &mut output).unwrap(),
        None
    );

    // Taking control in the browser is an answer too.
    let mut input = std::io::Cursor::new(b"now\n");
    let mut output = Vec::new();
    assert_eq!(
        read_control_request_choice(&mut input, &mut output).unwrap(),
        Some(ControlRequestChoice::TakeControl)
    );
}

#[test]
fn a_waiting_run_names_the_command_to_answer_it() {
    let run = Id::new();
    let approval = Id::new();
    assert_eq!(
        waiting_advice(run, approval),
        format!(
            "run {run} is waiting for approval {approval}; answer with `neha approval allow {approval}`"
        )
    );
    assert_eq!(
        control_request_advice(run),
        format!("run {run} is waiting for screen control; answer it in the web app")
    );
    // A screen wait says how to give the screen back, naming the Bot.
    let bot = Id::new();
    let view: RunShowResult = fixture(json!({
        "id": Id::new(),
        "chat": Id::new(),
        "bot": bot,
        "acting": Id::new(),
        "command": Id::new(),
        "origin": "user",
        "quiet": false,
        "message": Id::new(),
        "delivered": false,
        "seq": "1",
        "status": "waiting",
        "reply": null,
        "usage": null,
        "usage_seq": "1",
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }));
    assert_eq!(
        control_release_advice(&view),
        format!("Give the screen back from a terminal with `neha computer control release {bot}`.")
    );
}

#[test]
fn approval_and_rule_rows_show_the_pinned_columns() {
    let approval = Id::new();
    let run = Id::new();
    let bot = Id::new();
    let action = Id::new();
    let chat = Id::new();
    let view = command_approval(
        "shell",
        ApprovalReason::FirstUseLocal,
        json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "action": action,
            "chat": chat,
            "step": 2,
            "summary": "printf approved > proof.txt",
        }),
    );
    assert_eq!(
        approval_row(&view),
        format!("{approval}  {run}  {bot}  shell  first_use_local  printf approved > proof.txt")
    );
    let mut details = Vec::new();
    write_approval_details(&mut details, &view).unwrap();
    let details = String::from_utf8(details).unwrap();
    assert!(details.contains("  step 2"), "{details}");
    assert!(details.contains(&format!("  action {action}")), "{details}");
    assert!(details.contains(&format!("  chat {chat}")), "{details}");

    let rule = Id::new();
    let skill = Id::new();
    let list = vec![rule_fixture(json!({
        "rule": rule,
        "bot": bot,
        "effect": "ask",
        "tool": "shell",
        "command_prefix": "git",
        "path_prefix": null,
    }))];
    assert_eq!(
        rule_rows(&list),
        vec![format!("{rule}  {bot}  ask  shell  command-prefix git")]
    );
    let script_rule = vec![rule_fixture(json!({
        "rule": rule,
        "bot": bot,
        "effect": "allow",
        "tool": "run_skill_script",
        "skill": skill,
        "skill_name": "weekly-report",
        "script": "collect.sh",
    }))];
    assert_eq!(
        rule_rows(&script_rule),
        vec![format!(
            "{rule}  {bot}  allow  run_skill_script  skill weekly-report  script collect.sh"
        )]
    );
    assert_eq!(rule_rows(&[]), Vec::<String>::new());
    assert_eq!(
        rule_add_line(
            rule,
            bot,
            "ask",
            "shell",
            Some("git"),
            None,
            None,
            None,
            None
        ),
        format!("Added rule {rule} for Bot {bot}: ask shell (command-prefix \"git\")")
    );
    assert_eq!(
        rule_add_line(
            rule,
            bot,
            "allow",
            "read_file",
            None,
            Some("/tmp"),
            None,
            None,
            None
        ),
        format!("Added rule {rule} for Bot {bot}: allow read_file (path-prefix \"/tmp\")")
    );
    assert_eq!(
        decision_line(true, approval, Some(&run.to_string())),
        format!("Allowed {approval} for run {run}.")
    );
    assert_eq!(
        decision_line(false, approval, None),
        format!("Denied {approval}.")
    );
}

#[test]
fn a_cleanup_warning_is_reported_escaped_on_one_line() {
    // A result with no cleanup, or a blank or non-text one, has nothing to
    // report.
    assert_eq!(cleanup_notice(None, CleanupStyle::Detail), None);
    assert_eq!(cleanup_notice(None, CleanupStyle::Retry), None);
    assert_eq!(cleanup_notice(Some("  "), CleanupStyle::Detail), None);

    // The Space sanitizes the text; the CLI still escapes it, so a warning
    // stays one line and cannot rewrite the terminal.
    let warning = "incomplete: a package's files could not be deleted\n\u{1b}[31m";
    assert_eq!(
        cleanup_notice(Some(warning), CleanupStyle::Detail).unwrap(),
        "  cleanup: incomplete: a package's files could not be deleted\\n\\u{001b}[31m"
    );
    assert_eq!(
        cleanup_notice(Some(warning), CleanupStyle::Retry).unwrap(),
        "Cleanup incomplete: a package's files could not be deleted\\n\\u{001b}[31m. Run the command again to finish it."
    );
    // A warning that does not carry the Space's prefix is still a warning.
    assert_eq!(
        cleanup_notice(
            Some("a package's files could not be deleted"),
            CleanupStyle::Retry
        )
        .unwrap(),
        "Cleanup incomplete: a package's files could not be deleted. Run the command again to finish it."
    );
    // A retried removal that finished its cleanup says so, and does not ask
    // for another retry.
    assert_eq!(
        cleanup_notice(Some("finished"), CleanupStyle::Retry).unwrap(),
        "Cleanup finished."
    );
}

#[test]
fn a_server_rule_row_names_the_server_or_its_id() {
    let rule = Id::new();
    let bot = Id::new();
    let server = Id::new();
    let named = vec![rule_fixture(json!({
        "rule": rule,
        "bot": bot,
        "effect": "ask",
        "tool": "get_weather",
        "server": server,
        "server_name": "weather",
    }))];
    assert_eq!(
        rule_rows(&named),
        vec![format!("{rule}  {bot}  ask  get_weather  server weather")]
    );
    // The Space may hold no name for the server; its id is the fallback.
    let unnamed = vec![rule_fixture(json!({
        "rule": rule,
        "bot": bot,
        "effect": "allow",
        "tool": "get_weather",
        "server": server,
        "server_name": null,
    }))];
    assert_eq!(
        rule_rows(&unnamed),
        vec![format!(
            "{rule}  {bot}  allow  get_weather  server {server}"
        )]
    );
}

#[test]
fn chat_read_marks_the_compacted_span_and_never_shows_a_summary() {
    let chat = Id::new();
    let file = Id::new();
    let messages = vec![
        message_fixture("1", "user", "the first note", json!({"chat": chat})),
        message_fixture(
            "2",
            "bot",
            "the second note",
            json!({"chat": chat, "file": file, "compacted": true}),
        ),
        message_fixture("3", "user", "a later note", json!({"chat": chat})),
    ];

    let rows = chat_read_rows(&messages);
    assert_eq!(
        rows,
        vec![
            "[1] User: the first note".to_owned(),
            "[2] Bot: the second note".to_owned(),
            format!("  file {file}"),
            "  (earlier Messages were compacted)".to_owned(),
            "[3] User: a later note".to_owned(),
        ]
    );
    let rendered = rows.join("\n");
    assert!(
        !rendered.contains("an earlier summary"),
        "the summary text is never printed:\n{rendered}"
    );
}

#[test]
fn chat_list_marks_only_a_chat_whose_bot_is_no_longer_usable() {
    let chat = Id::new();
    let bot = Id::new();
    let mut row: ChatListEntry = fixture(json!({
        "id": chat,
        "owner": Id::new(),
        "bot": bot,
        "status": "idle",
        "active_run": null,
        "plan": null,
        "bot_name": "Scout",
        "bot_picture": null,
        "bot_usable": true
    }));
    assert_eq!(chat_list_row(&row), format!("{chat}  Bot {bot}"));
    row.bot_usable = true;
    assert_eq!(chat_list_row(&row), format!("{chat}  Bot {bot}"));
    row.bot_usable = false;
    assert_eq!(
        chat_list_row(&row),
        format!("{chat}  Bot {bot}  no longer available")
    );
}

#[test]
fn a_rule_add_reports_the_normalized_prefixes() {
    let rule = Id::new();
    let bot = Id::new();
    // The Space stored "logs" after normalizing the typed "./logs/".
    let result = rule_add_fixture(json!({
        "rule": rule,
        "command_prefix": null,
        "path_prefix": "logs",
    }));
    assert_eq!(
        rule_add_report(
            &result,
            bot,
            "ask",
            "write_file",
            None,
            Some("./logs/"),
            None,
            None,
            None
        ),
        format!("Added rule {rule} for Bot {bot}: ask write_file (path-prefix \"logs\")")
    );

    // The same for shell commands: print what the Space kept.
    let result = rule_add_fixture(json!({
        "rule": rule,
        "command_prefix": "git",
        "path_prefix": null,
    }));
    assert_eq!(
        rule_add_report(
            &result,
            bot,
            "allow",
            "shell",
            Some("  git  "),
            None,
            None,
            None,
            None
        ),
        format!("Added rule {rule} for Bot {bot}: allow shell (command-prefix \"git\")")
    );

    // A server's tool rule names the server, so two servers that offer the
    // same tool are not reported as the same rule.
    let server = Id::new();
    let result = rule_add_fixture(json!({
        "rule": rule,
        "server": server,
        "server_name": "weather",
    }));
    assert_eq!(
        rule_add_report(
            &result,
            bot,
            "ask",
            "get_weather",
            None,
            None,
            None,
            None,
            Some("weather")
        ),
        format!("Added rule {rule} for Bot {bot}: ask get_weather (server \"weather\")")
    );

    // A Space answer without the fields falls back to what was typed.
    let result = rule_add_fixture(json!({"rule": rule}));
    assert_eq!(
        rule_add_report(
            &result,
            bot,
            "ask",
            "shell",
            Some("git"),
            None,
            None,
            None,
            None
        ),
        format!("Added rule {rule} for Bot {bot}: ask shell (command-prefix \"git\")")
    );
}

#[test]
fn supervisor_parses_its_settings_and_refuses_an_unsafe_bind() {
    let Top::Supervisor(command) = parse(&[
        "supervisor",
        "--token",
        "secret",
        "--bridge-bind",
        "127.0.0.1",
        "--bridge-port",
        "0",
        "--cpus",
        "1.5",
        "--memory",
        "1g",
        "--pids",
        "512",
        "--shm-size",
        "64m",
    ]) else {
        panic!("expected the supervisor command");
    };
    let config = neha_supervisor_docker::cli::config(*command).unwrap();
    assert_eq!(config.token, "secret");
    assert_eq!(config.bind, "127.0.0.1:8787".parse().unwrap());
    assert_eq!(config.bridge_bind, Some("127.0.0.1".parse().unwrap()));
    assert_eq!(config.bridge_port, 0);
    assert_eq!(config.resources.nano_cpus, 1_500_000_000);
    assert_eq!(config.resources.memory_bytes, 1024 * 1024 * 1024);
    assert_eq!(config.resources.pids_limit, 512);
    assert_eq!(config.resources.shm_bytes, 64 * 1024 * 1024);
    assert_eq!(
        config.image,
        neha_supervisor_docker::config::default_image()
    );

    let Top::Supervisor(command) = parse(&["supervisor", "--bind", "0.0.0.0:8787"]) else {
        panic!("expected the supervisor command");
    };
    assert!(neha_supervisor_docker::cli::config(*command).is_err());

    let Top::Supervisor(command) = parse(&["supervisor", "--pids", "0"]) else {
        panic!("expected the supervisor command");
    };
    assert!(neha_supervisor_docker::cli::config(*command).is_err());
}

#[test]
fn supervisor_parses_standalone_bind_and_volume_settings() {
    use neha_supervisor_docker::{EgressMode, RuntimeMode, StorageBackend};

    let Top::Supervisor(command) = parse(&[
        "supervisor",
        "--mode",
        "standalone",
        "--token",
        "secret",
        "--port",
        "9001",
        "--host-data-dir",
        "/var/lib/neha/data",
        "--space-url",
        "http://space:7337",
        "--public-host",
        "neha.example.com",
        "--worker-egress",
        "restricted",
    ]) else {
        panic!("expected the supervisor command");
    };
    let config = neha_supervisor_docker::cli::config(*command).unwrap();
    assert_eq!(config.mode, RuntimeMode::Standalone);
    assert_eq!(config.bind, "0.0.0.0:9001".parse().unwrap());
    assert_eq!(config.image, "neha-worker:dev");
    assert!(!config.pull_missing);
    assert_eq!(config.standalone.egress, EgressMode::Restricted);
    assert_eq!(config.standalone.selected_network(), "neha-internal");
    assert_eq!(config.standalone.space_url, "http://space:7337");
    assert_eq!(
        config.standalone.public_host.as_deref(),
        Some("neha.example.com")
    );
    assert!(matches!(config.storage, StorageBackend::HostBind { .. }));

    // Volume Subpath mode with --pull-missing override.
    let Top::Supervisor(command) = parse(&[
        "supervisor",
        "--mode",
        "standalone",
        "--token",
        "secret",
        "--workspaces-volume",
        "neha-workspaces",
        "--spaces-volume",
        "neha-spaces",
        "--pull-missing",
    ]) else {
        panic!("expected the supervisor command");
    };
    let config = neha_supervisor_docker::cli::config(*command).unwrap();
    assert!(config.pull_missing);
    assert!(matches!(
        config.storage,
        StorageBackend::SharedVolumeSubpath { .. }
    ));

    // Invalid mode, missing host data dir, invalid egress, and duplicate volumes are refused.
    for bad in [
        &["supervisor", "--mode", "bogus", "--token", "secret"][..],
        &["supervisor", "--mode", "standalone", "--token", "secret"][..],
        &[
            "supervisor",
            "--mode",
            "standalone",
            "--token",
            "secret",
            "--host-data-dir",
            "/var/lib/neha/data",
            "--worker-egress",
            "sometimes",
        ][..],
        &[
            "supervisor",
            "--mode",
            "standalone",
            "--token",
            "secret",
            "--workspaces-volume",
            "same",
            "--spaces-volume",
            "same",
        ][..],
    ] {
        let Top::Supervisor(command) = parse(bad) else {
            panic!("expected the supervisor command");
        };
        assert!(
            neha_supervisor_docker::cli::config(*command).is_err(),
            "{bad:?} must fail"
        );
    }
}

#[test]
fn a_review_card_names_auto_review_and_its_reason() {
    let mut card = approval_card("mcp__docs__create_issue", ApprovalReason::Review);
    card.review_reason = Some("the request asked outside\u{001b}[2J the project".to_owned());

    let rendered = card.render();
    assert!(
        rendered.contains("reason: Auto review asks before this call runs"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Auto review: the request asked outside\\u{001b}[2J the project"),
        "{rendered}"
    );
    assert!(
        !rendered.contains('\u{001b}'),
        "the reason cannot drive the terminal"
    );
}

#[test]
fn approval_show_prints_the_review_reason() {
    let approval = command_approval(
        "mcp__docs__create_issue",
        ApprovalReason::Review,
        json!({
            "review_reason": "the request asked outside\u{001b}[2J the project",
            "summary": "create issue",
            "arguments": {"title": "the report"},
        }),
    );
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("  review the request asked outside\\u{001b}[2J the project"),
        "{out}"
    );
    assert!(
        !out.contains('\u{001b}'),
        "the reason cannot drive the terminal"
    );
}

#[test]
fn approval_show_prints_a_group_review_reason_before_its_early_return() {
    let approval = CommandApprovalCard::Audience(fixture(json!({
        "approval": Id::new(),
        "conversation": Id::new(),
        "bot": Id::new(),
        "computer": Id::new(),
        "action": Id::new(),
        "tool": "shell",
        "reason": "review",
        "cautions": [],
        "waiting_on": Id::new(),
        "can_answer": true,
        "summary": "",
        "review_reason": "the request asked outside the group",
    })));
    let mut out = Vec::new();
    write_approval_details(&mut out, &approval).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(
        out.contains("  review the request asked outside the group"),
        "{out}"
    );
    assert!(out.contains("  conversation "), "{out}");
}

#[test]
fn diagnostics_json_keeps_the_run_fields_the_text_view_does_not_print() {
    let run = Id::new();
    let bot = Id::new();
    let report: crate::client::DiagnosticsReport = fixture(json!({
        "report": "neha-diagnostics/1",
        "notice": "This report comes from this machine.",
        "build": {
            "version": "2026.12.1",
            "schema_version": 40,
            "protocol_version": 28,
            "os": "linux",
            "arch": "x86_64",
        },
        "runtime": {
            "uptime_seconds": 1,
            "address": "public",
            "storage": "local",
            "workers": false,
            "catalog_refresh_hours": 24,
        },
        "counts": {
            "accounts": 1,
            "bots": 1,
            "chats": 1,
            "computers": {"offline": 0, "online": 0},
            "runs": {"queued": 0, "running": 0, "waiting": 0},
            "approvals_pending": 0,
        },
        "recent_runs": [{
            "run": run,
            "bot": bot,
            "status": "succeeded",
            "queued_seq": "1",
            "started_seq": "2",
            "usage": {
                "uncached_input": 3,
                "cache_read": 4,
                "cache_write": 5,
                "output": 6,
                "reasoning": 7,
            },
        }],
        "configuration": {
            "log": "info",
            "log_format": "json",
            "metrics_enabled": false,
        },
    }));

    // `neha diagnostics --json` re-serializes the typed report; the run's
    // start cursor and usage must survive even though the text view omits them.
    let value = serde_json::to_value(&report).expect("the report serializes");
    assert_eq!(value["recent_runs"][0]["run"], json!(run));
    assert_eq!(value["recent_runs"][0]["started_seq"], json!("2"));
    assert_eq!(value["recent_runs"][0]["usage"]["uncached_input"], json!(3));
    assert_eq!(value["recent_runs"][0]["usage"]["reasoning"], json!(7));
}

#[test]
fn channel_connect_parses_wechat_and_a_bot_identifier() {
    let bot = Id::new();
    let Top::Channel {
        command:
            ChannelCommand::Connect {
                channel,
                bot: Some(shown),
            },
    } = parse(&["channel", "connect", "wechat", "--bot", &bot.to_string()])
    else {
        panic!("expected channel connect");
    };
    assert_eq!(channel, ChannelName::Wechat);
    assert_eq!(shown, bot.to_string());

    // The channel's other spelling names the same channel.
    assert!(matches!(
        parse(&["channel", "connect", "weixin"]),
        Top::Channel {
            command: ChannelCommand::Connect {
                channel: ChannelName::Wechat,
                ..
            }
        }
    ));
    assert!(matches!(
        parse(&["channel", "connect", "telegram"]),
        Top::Channel {
            command: ChannelCommand::Connect {
                channel: ChannelName::Telegram,
                ..
            }
        }
    ));
    assert!(
        Cli::try_parse_from(["neha", "channel", "connect", "slack"]).is_err(),
        "only wechat and telegram are available"
    );
}

#[test]
fn channel_set_parses_wechat_only_and_rejects_other_sync_modes() {
    let Top::Channel {
        command: ChannelCommand::Set { channel, sync },
    } = parse(&["channel", "set", "wechat", "--sync", "wechat-only"])
    else {
        panic!("expected channel set");
    };
    assert_eq!(channel, "wechat");
    assert_eq!(sync, "wechat-only");
    let Top::Channel {
        command: ChannelCommand::Set { channel, sync },
    } = parse(&["channel", "set", "telegram", "--sync", "channel-only"])
    else {
        panic!("expected channel set telegram");
    };
    assert_eq!(channel, "telegram");
    assert_eq!(sync, "channel-only");
    assert!(
        Cli::try_parse_from(["neha", "channel", "set", "wechat", "--sync", "queue"]).is_err(),
        "the API accepts smart, channel-only, and wechat-only"
    );
}

#[test]
fn channel_target_parses_an_explicit_bot_or_the_follow_flag() {
    let bot = Id::new();
    let Top::Channel {
        command:
            ChannelCommand::Target {
                channel,
                bot: Some(shown),
                follow,
            },
    } = parse(&["channel", "target", "wechat", &bot.to_string()])
    else {
        panic!("expected channel target");
    };
    assert_eq!(channel, "wechat");
    assert_eq!(shown, bot.to_string());
    assert!(!follow);

    let Top::Channel {
        command:
            ChannelCommand::Target {
                channel,
                bot: None,
                follow: true,
            },
    } = parse(&["channel", "target", "wechat", "--follow"])
    else {
        panic!("expected channel target --follow");
    };
    assert_eq!(channel, "wechat");

    assert!(
        Cli::try_parse_from(["neha", "channel", "target", "wechat"]).is_err(),
        "target needs a Bot or --follow"
    );
    assert!(
        Cli::try_parse_from([
            "neha",
            "channel",
            "target",
            "wechat",
            &bot.to_string(),
            "--follow"
        ])
        .is_err(),
        "a Bot and --follow are exclusive"
    );
}

/// One connection as `neha channel status` reads it.
fn channel_summary(status: &str) -> ChannelSummary {
    ChannelSummary {
        kind: "weixin".to_owned(),
        connected: true,
        status: status.to_owned(),
        sync_mode: "smart".to_owned(),
        target_bot_id: None,
        target_bot_name: None,
        target_follows_primary: false,
        proactive_window_active: true,
        last_inbound_at: None,
        last_error: None,
        external_bot_username: None,
    }
}

#[test]
fn channel_target_label_names_a_followed_primary_bot() {
    let mut following = channel_summary("active");
    following.target_bot_name = Some("WeChat Bot".to_owned());
    following.target_follows_primary = true;
    assert_eq!(target_label(&following), "Primary Bot (WeChat Bot)");

    let mut following_none = channel_summary("active");
    following_none.target_follows_primary = true;
    assert_eq!(
        target_label(&following_none),
        "Primary Bot (none available)"
    );

    let mut explicit = channel_summary("active");
    explicit.target_bot_name = Some("Other Bot".to_owned());
    assert_eq!(target_label(&explicit), "Other Bot");
    assert_eq!(target_label(&channel_summary("active")), "—");
}

#[test]
fn channel_status_label_keeps_paused_apart_from_the_window() {
    let paused = channel_summary("paused");
    assert_eq!(status_label(&paused), "paused");
    assert!(!status_label(&paused).contains("closed"));
    assert_eq!(status_label(&channel_summary("active")), "connected");
    assert_eq!(
        status_label(&channel_summary("reauth_required")),
        "reauth required"
    );
    let mut disconnected = channel_summary("disabled");
    disconnected.connected = false;
    assert_eq!(status_label(&disconnected), "disconnected");
}

#[test]
fn channel_status_label_and_output_reflect_interrupted_active_connections() {
    let mut interrupted = channel_summary("active");
    interrupted.last_error = Some("  upstream_unreachable  ".to_owned());
    assert_eq!(status_label(&interrupted), "paused");

    let mut rendered = Vec::new();
    write_status_to(&mut rendered, &interrupted).unwrap();
    let text = String::from_utf8(rendered).unwrap();
    assert!(text.contains("WeChat (ClawBot): paused\n"), "{text}");
    assert!(
        text.contains("  Last error: upstream_unreachable\n"),
        "{text}"
    );

    // The underlying JSON wire payload keeps the raw status untouched.
    let json = serde_json::to_value(&interrupted).unwrap();
    assert_eq!(json["status"], "active");

    // Whitespace-only last_error strings keep the connection connected and omit the error line.
    let mut blank_error = channel_summary("active");
    blank_error.last_error = Some("   \t ".to_owned());
    assert_eq!(status_label(&blank_error), "connected");

    let mut rendered_blank = Vec::new();
    write_status_to(&mut rendered_blank, &blank_error).unwrap();
    let blank_text = String::from_utf8(rendered_blank).unwrap();
    assert!(
        blank_text.contains("WeChat (ClawBot): connected\n"),
        "{blank_text}"
    );
    assert!(!blank_text.contains("Last error:"), "{blank_text}");
}

#[test]
fn channel_disconnect_confirmation_accepts_only_yes() {
    for (answer, accepted) in [
        ("y\n", true),
        ("yes\n", true),
        ("YES\n", true),
        ("\n", false),
        ("no\n", false),
        ("wechat\n", false),
    ] {
        let mut input = answer.as_bytes();
        let mut output = Vec::new();
        assert_eq!(
            confirm_disconnect(&mut input, &mut output).is_ok(),
            accepted,
            "answer {answer:?}"
        );
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("Continue? [y/N]")
        );
    }
}

#[test]
fn channel_bot_resolution_reads_a_name_before_an_identifier() {
    let named = Id::new();
    let other = Id::new();
    let bots: Vec<BotListEntry> = fixture(json!([
        {
            "id": named,
            "owner": Id::new(),
            "name": other.to_string(),
            "computer": Id::new(),
            "chat": Id::new(),
        },
        {
            "id": other,
            "owner": Id::new(),
            "name": "Quill",
            "computer": Id::new(),
            "chat": Id::new(),
        },
    ]));
    // A Bot named like another Bot's identifier wins over that identifier.
    assert_eq!(
        bot_id_by_name_or_id(&bots, &other.to_string()).unwrap(),
        named
    );
    // A name that no Bot bears falls back to the identifier.
    assert_eq!(
        bot_id_by_name_or_id(&bots, &named.to_string()).unwrap(),
        named
    );
    assert_eq!(bot_id_by_name_or_id(&bots, "Quill").unwrap(), other);
    assert!(bot_id_by_name_or_id(&bots, "missing").is_err());
}

#[test]
fn channel_bot_resolution_refuses_an_ambiguous_name() {
    let bots: Vec<BotListEntry> = fixture(json!([
        {
            "id": Id::new(),
            "owner": Id::new(),
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
        },
        {
            "id": Id::new(),
            "owner": Id::new(),
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
        },
    ]));
    assert!(bot_id_by_name_or_id(&bots, "Scout").is_err());
}

#[test]
fn channel_qr_lifetime_reads_seconds_with_a_floor() {
    assert_eq!(qr_lifetime(300), std::time::Duration::from_secs(300));
    assert_eq!(qr_lifetime(0), std::time::Duration::from_secs(1));
    assert_eq!(qr_lifetime(-5), std::time::Duration::from_secs(1));
}

#[test]
fn cli_exposes_no_raw_secret_value_flags() {
    use clap::CommandFactory as _;

    // Non-secret flags whose name contains a secret-adjacent word (field key
    // selector, etc.) must be explicitly justified and actively matched.
    const ALLOWED_NON_SECRET_FLAGS: &[(&str, &str)] = &[("neha vault replace", "clear-secret")];
    // Shrinking ratchet of legacy raw-secret flags (hidden or env-backed).
    // Never add new entries; remove an entry when its flag is retired.
    const LEGACY_RAW_SECRET_FLAGS: &[(&str, &str)] = &[
        ("neha email change", "password"),
        ("neha supervisor", "token"),
    ];
    const SECRET_WORDS: &[&str] = &[
        "password",
        "passphrase",
        "secret",
        "token",
        "api-key",
        "private-key",
        "master-key",
        "kek",
    ];

    fn walk(
        cmd: &clap::Command,
        path: &str,
        violations: &mut Vec<String>,
        seen_allowed: &mut std::collections::BTreeSet<(String, String)>,
        seen_legacy: &mut std::collections::BTreeSet<(String, String)>,
    ) {
        for arg in cmd.get_arguments() {
            if !arg.get_action().takes_values() {
                continue;
            }
            let names = arg
                .get_long()
                .into_iter()
                .chain(arg.get_all_aliases().into_iter().flatten());
            for long in names {
                if long.ends_with("-file") || long.ends_with("-stdin") || long.ends_with("-env") {
                    continue;
                }
                if !SECRET_WORDS.iter().any(|word| long.contains(word)) {
                    continue;
                }
                if ALLOWED_NON_SECRET_FLAGS.contains(&(path, long)) {
                    seen_allowed.insert((path.to_owned(), long.to_owned()));
                    continue;
                }
                if LEGACY_RAW_SECRET_FLAGS.contains(&(path, long)) {
                    seen_legacy.insert((path.to_owned(), long.to_owned()));
                    continue;
                }
                violations.push(format!(
                    "{path} --{long}: raw secret CLI flag is forbidden (read from TTY, stdin, file, or env instead)"
                ));
            }
        }
        for sub in cmd.get_subcommands() {
            let next = format!("{path} {}", sub.get_name());
            walk(sub, &next, violations, seen_allowed, seen_legacy);
        }
    }

    let root = super::Cli::command();
    let mut violations = Vec::new();
    let mut seen_allowed = std::collections::BTreeSet::new();
    let mut seen_legacy = std::collections::BTreeSet::new();
    walk(
        &root,
        "neha",
        &mut violations,
        &mut seen_allowed,
        &mut seen_legacy,
    );
    assert!(
        violations.is_empty(),
        "forbidden secret CLI flags:\n{}",
        violations.join("\n")
    );
    for (cmd_path, flag) in ALLOWED_NON_SECRET_FLAGS {
        assert!(
            seen_allowed.contains(&((*cmd_path).to_owned(), (*flag).to_owned())),
            "stale ALLOWED_NON_SECRET_FLAGS entry: {cmd_path} --{flag}"
        );
    }
    for (cmd_path, flag) in LEGACY_RAW_SECRET_FLAGS {
        assert!(
            seen_legacy.contains(&((*cmd_path).to_owned(), (*flag).to_owned())),
            "stale LEGACY_RAW_SECRET_FLAGS entry: {cmd_path} --{flag} — remove it to tighten the ratchet"
        );
    }

    // Rejecting a raw password flag on `deployment reset-password` names the
    // unknown flag and never echoes the supplied secret value.
    let error = Cli::try_parse_from([
        "neha",
        "deployment",
        "reset-password",
        "--account",
        "ada",
        "--password",
        "hunter2hunter2",
    ])
    .err()
    .expect("deployment reset-password must refuse --password")
    .to_string();
    assert!(error.contains("--password"), "{error}");
    assert!(!error.contains("hunter2hunter2"), "{error}");
}

#[test]
fn a_bot_shell_pulls_its_board_tasks_and_thread() {
    let Top::Board {
        command: super::board::BoardCommand::Read { json, no_canvas },
    } = parse(&["board", "read", "--json", "--no-canvas"])
    else {
        panic!("expected board read");
    };
    assert!(json);
    assert!(no_canvas);

    let Top::Task {
        command: super::board::TaskCommand::List { json, .. },
    } = parse(&["task", "list", "--json"])
    else {
        panic!("expected task list");
    };
    assert!(json);

    let task = Id::new();
    let Top::Task {
        command:
            super::board::TaskCommand::Get {
                task: shown,
                tail,
                json,
            },
    } = parse(&["task", "get", &task.to_string(), "--tail", "5", "--json"])
    else {
        panic!("expected task get");
    };
    assert_eq!(shown, task);
    assert_eq!(tail, Some(5));
    assert!(json);

    let thread = Id::new();
    let Top::Thread {
        command:
            super::chats::ThreadCommand::Read {
                thread: shown,
                tail,
                json,
                ..
            },
    } = parse(&[
        "thread",
        "read",
        &thread.to_string(),
        "--tail",
        "5",
        "--json",
    ])
    else {
        panic!("expected thread read");
    };
    assert_eq!(shown, thread);
    assert_eq!(tail, Some(5));
    assert!(json);
}

#[test]
fn a_bot_shell_reads_threads_before_a_cursor() {
    use neha::seq::Seq;

    let thread = Id::new();
    let Top::Thread {
        command:
            super::chats::ThreadCommand::Read {
                thread: shown,
                before_seq,
                tail,
                ..
            },
    } = parse(&["thread", "read", &thread.to_string(), "--before-seq", "42"])
    else {
        panic!("expected thread read");
    };
    assert_eq!(shown, thread);
    assert_eq!(before_seq, Some(Seq::from_i64(42).unwrap()));
    assert_eq!(tail, None);

    // `neha task get` reads a Task's Thread forward from its root, so the
    // before-cursor belongs to `thread read` alone.
    let task = Id::new();
    assert!(
        Cli::try_parse_from([
            "neha",
            "task",
            "get",
            &task.to_string(),
            "--before-seq",
            "42",
        ])
        .is_err()
    );
    for cursor in ["-1", "not-a-number", "007"] {
        assert!(
            Cli::try_parse_from([
                "neha",
                "thread",
                "read",
                &thread.to_string(),
                "--before-seq",
                cursor,
            ])
            .is_err(),
            "{cursor}"
        );
    }
}

#[test]
fn a_bot_shell_lists_threads_with_paging_flags() {
    use neha::seq::Seq;

    let Top::Thread {
        command:
            super::chats::ThreadCommand::List {
                group,
                group_option,
                board,
                archived,
                limit,
                before_seq,
                before_thread,
                json,
            },
    } = parse(&[
        "thread",
        "list",
        "--limit",
        "5",
        "--before-seq",
        "42",
        "--json",
    ])
    else {
        panic!("expected thread list");
    };
    assert!(group.is_none());
    assert!(group_option.is_none());
    assert!(board.is_none());
    assert!(archived.is_none());
    assert_eq!(limit, Some(5));
    assert_eq!(before_seq, Some(Seq::from_i64(42).unwrap()));
    assert!(before_thread.is_none());
    assert!(json);

    // The tie-breaking Thread id travels with --before-seq.
    let tie = Id::new();
    let tie_text = tie.to_string();
    assert!(matches!(
        parse(&[
            "thread",
            "list",
            "--before-seq",
            "42",
            "--before-thread",
            &tie_text,
        ]),
        Top::Thread {
            command: super::chats::ThreadCommand::List {
                before_seq: Some(_),
                before_thread: Some(thread),
                ..
            }
        } if thread == tie
    ));
    assert!(
        Cli::try_parse_from(["neha", "thread", "list", "--before-thread", &tie_text]).is_err(),
        "--before-thread requires --before-seq"
    );

    // The human form may omit the Group in clap and reports the missing
    // choice at execution time instead.
    assert!(matches!(
        parse(&["thread", "list"]),
        Top::Thread {
            command: super::chats::ThreadCommand::List {
                group: None,
                group_option: None,
                board: None,
                ..
            }
        }
    ));
    let group = Id::new();
    let board = Id::new();
    assert!(matches!(
        parse(&["thread", "list", &group.to_string()]),
        Top::Thread {
            command: super::chats::ThreadCommand::List {
                group: Some(parsed),
                ..
            }
        } if parsed == group
    ));
    assert!(matches!(
        parse(&["thread", "list", "--group", &group.to_string()]),
        Top::Thread {
            command: super::chats::ThreadCommand::List {
                group_option: Some(parsed),
                ..
            }
        } if parsed == group
    ));
    assert!(
        Cli::try_parse_from([
            "neha",
            "thread",
            "list",
            "--group",
            &group.to_string(),
            "--board",
            &board.to_string(),
        ])
        .is_err()
    );
    assert!(
        Cli::try_parse_from([
            "neha",
            "thread",
            "list",
            &group.to_string(),
            "--board",
            &board.to_string(),
        ])
        .is_err()
    );
}

#[test]
fn task_and_thread_lists_accept_an_archive_filter() {
    use neha::surface::ArchiveFilter;

    let Top::Task {
        command: super::board::TaskCommand::List { archived, .. },
    } = parse(&["task", "list", "--archived", "only"])
    else {
        panic!("expected task list");
    };
    assert_eq!(archived, Some(ArchiveFilter::Only));

    let Top::Task {
        command: super::board::TaskCommand::List { archived, .. },
    } = parse(&["task", "list"])
    else {
        panic!("expected task list");
    };
    assert_eq!(archived, None);

    let Top::Thread {
        command: super::chats::ThreadCommand::List { archived, .. },
    } = parse(&["thread", "list", "--archived", "include"])
    else {
        panic!("expected thread list");
    };
    assert_eq!(archived, Some(ArchiveFilter::Include));

    for args in [
        ["task", "list", "--archived", "all"],
        ["thread", "list", "--archived", "all"],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(args)).is_err(),
            "unknown archive filter is rejected: {args:?}"
        );
    }
}

#[test]
fn page_save_names_the_html_file_once_as_positional_or_option() {
    use clap::CommandFactory as _;

    // The help recommends `--file` and keeps the positional path visible.
    let mut root = super::Cli::command();
    let help = root
        .find_subcommand_mut("page")
        .expect("page subcommand")
        .find_subcommand_mut("save")
        .expect("page save subcommand")
        .render_help()
        .to_string();
    assert!(help.contains("--file <PATH>"), "{help}");
    assert!(help.contains("[FILE]"), "{help}");

    for line in [
        &["page", "save", "--file", "page.html", "--title", "Report"][..],
        &["page", "save", "page.html", "--title", "Report"][..],
    ] {
        let Top::Page {
            command:
                super::pages::PageCommand::Save {
                    file,
                    named,
                    title,
                    page,
                },
        } = parse(line)
        else {
            panic!("expected page save: {line:?}");
        };
        assert_eq!(
            file.or(named),
            Some(std::path::PathBuf::from("page.html")),
            "{line:?}"
        );
        assert_eq!(title.as_deref(), Some("Report"), "{line:?}");
        assert!(page.is_none(), "{line:?}");
    }

    let page = Id::new();
    let Top::Page {
        command:
            super::pages::PageCommand::Save {
                file,
                named,
                title,
                page: shown,
            },
    } = parse(&[
        "page",
        "save",
        "--file",
        "page.html",
        "--page",
        &page.to_string(),
    ])
    else {
        panic!("expected a Page update");
    };
    assert!(file.is_none());
    assert_eq!(named, Some(std::path::PathBuf::from("page.html")));
    assert!(title.is_none());
    assert_eq!(shown, Some(page));

    // Two names for one file, and two missing names, are both refused.
    let both = Cli::try_parse_from([
        "neha",
        "page",
        "save",
        "page.html",
        "--file",
        "other.html",
        "--title",
        "Report",
    ])
    .err()
    .expect("both file forms are refused")
    .to_string();
    assert!(both.contains("cannot be used with"), "{both}");
    let neither = Cli::try_parse_from(["neha", "page", "save", "--title", "Report"])
        .err()
        .expect("a missing file is refused")
        .to_string();
    assert!(
        neither.contains("required arguments were not provided"),
        "{neither}"
    );
}

#[test]
fn library_pin_and_unpin_name_one_scope_and_one_item() {
    use super::pages::LibraryCommand;
    use neha::surface::LibraryPinKind;

    let (bot_id, board_id, page_id, file_id) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (bot, board, page, file) = (
        bot_id.to_string(),
        board_id.to_string(),
        page_id.to_string(),
        file_id.to_string(),
    );

    let Top::Library {
        command: LibraryCommand::Pin { target, json },
    } = parse(&["library", "pin", "--bot", &bot, "--page", &page, "--json"])
    else {
        panic!("expected library pin");
    };
    assert!(target.bot_scope());
    assert_eq!(target.scope().unwrap(), bot_id);
    assert_eq!(target.item().unwrap(), (LibraryPinKind::Page, page_id));
    assert!(json);

    let Top::Library {
        command: LibraryCommand::Unpin { target, json },
    } = parse(&["library", "unpin", "--board", &board, "--file", &file])
    else {
        panic!("expected library unpin");
    };
    assert!(!target.bot_scope());
    assert_eq!(target.scope().unwrap(), board_id);
    assert_eq!(target.item().unwrap(), (LibraryPinKind::File, file_id));
    assert!(!json);

    // Exactly one scope and exactly one item, or clap refuses the line.
    for line in [
        &["library", "pin", "--page", &page][..],
        &["library", "pin", "--board", &board][..],
        &[
            "library", "pin", "--bot", &bot, "--board", &board, "--page", &page,
        ][..],
        &[
            "library", "unpin", "--bot", &bot, "--page", &page, "--file", &file,
        ][..],
    ] {
        let error = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()))
            .err()
            .unwrap_or_else(|| panic!("{line:?} must be refused"));
        assert!(
            error.to_string().contains("cannot be used with")
                || error
                    .to_string()
                    .contains("required arguments were not provided"),
            "{line:?}: {error}"
        );
    }

    // The Bot shell's list still parses on its own.
    assert!(matches!(
        parse(&["library", "list", "--json"]),
        Top::Library {
            command: LibraryCommand::List { json: true }
        }
    ));
}

#[test]
fn chat_send_accepts_repeated_files_in_order() {
    let chat = Id::new();
    let Top::Chat {
        command:
            super::chats::ChatCommand::Send {
                file,
                text,
                chat: parsed_chat,
                ..
            },
    } = parse(&[
        "chat",
        "send",
        "--chat",
        &chat.to_string(),
        "--file",
        "first.png",
        "--file",
        "second.pdf",
        "look",
    ])
    else {
        panic!("expected a chat send");
    };
    assert_eq!(parsed_chat, Some(chat));
    assert_eq!(
        file,
        vec![
            std::path::PathBuf::from("first.png"),
            std::path::PathBuf::from("second.pdf"),
        ]
    );
    assert_eq!(text.as_deref(), Some("look"));

    // A Group send uses the same command and accepts a File without text.
    let group = Id::new();
    let Top::Chat {
        command:
            super::chats::ChatCommand::Send {
                file,
                group: parsed_group,
                text,
                ..
            },
    } = parse(&[
        "chat",
        "send",
        "--group",
        &group.to_string(),
        "--file",
        "notes.txt",
    ])
    else {
        panic!("expected a group send");
    };
    assert_eq!(parsed_group, Some(group));
    assert_eq!(file, vec![std::path::PathBuf::from("notes.txt")]);
    assert!(text.is_none());
}

#[test]
fn file_put_names_one_path_and_takes_json_before_or_after_it() {
    use super::chats::FileCommand;
    use clap::CommandFactory as _;

    // The `file` help offers the upload beside the download.
    let mut root = super::Cli::command();
    let file = root.find_subcommand_mut("file").expect("file subcommand");
    let help = file.render_help().to_string();
    assert!(help.contains("get"), "{help}");
    assert!(help.contains("put"), "{help}");
    let put_help = file
        .find_subcommand_mut("put")
        .expect("file put subcommand")
        .render_help()
        .to_string();
    assert!(put_help.contains("<PATH>"), "{put_help}");
    assert!(put_help.contains("--json"), "{put_help}");

    for line in [
        &["file", "put", "checkout.png"][..],
        &["file", "put", "--json", "checkout.png"][..],
        &["file", "put", "checkout.png", "--json"][..],
    ] {
        let Top::File {
            command: FileCommand::Put { path, json },
        } = parse(line)
        else {
            panic!("expected a file put: {line:?}");
        };
        assert_eq!(path, std::path::PathBuf::from("checkout.png"), "{line:?}");
        assert_eq!(json, line.contains(&"--json"), "{line:?}");
    }

    // A missing path and a second path are refused.
    for line in [
        &["file", "put"][..],
        &["file", "put", "one.png", "two.png"][..],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied())).is_err(),
            "{line:?} was accepted"
        );
    }
}

#[test]
fn a_bot_shell_notice_separates_count_and_byte_truncation() {
    use super::chats::truncation_notice;

    assert_eq!(truncation_notice(false, 20, 20), None);
    let count = truncation_notice(true, 20, 20).expect("a count notice");
    assert!(count.contains("older Messages omitted"), "{count}");
    assert!(count.contains("raise --tail"), "{count}");
    let byte = truncation_notice(true, 12, 20).expect("a byte notice");
    assert!(byte.contains("byte bound"), "{byte}");
    assert!(!byte.contains("raise --tail"), "{byte}");
    assert!(byte.contains("--before-seq"), "{byte}");
    assert!(count.contains("--before-seq"), "{count}");
    // At the maximum tail, raising --tail is no longer possible or useful.
    let capped = truncation_notice(true, 100, 100).expect("a capped count notice");
    assert!(capped.contains("--before-seq"), "{capped}");
    assert!(!capped.contains("raise --tail"), "{capped}");
}

#[test]
fn a_description_is_set_or_cleared_but_never_both() {
    let Top::Bot {
        command: super::bot::BotCommand::Create { description, .. },
    } = parse(&["bot", "create", "Scout", "--description", "Keeps the queue"])
    else {
        panic!("expected bot create");
    };
    assert_eq!(description.as_deref(), Some("Keeps the queue"));

    let bot = Id::new();
    let bot_text = bot.to_string();
    let Top::Bot {
        command:
            super::bot::BotCommand::Set {
                description,
                clear_description,
                ..
            },
    } = parse(&["bot", "set", &bot_text, "--description", "New"])
    else {
        panic!("expected bot set");
    };
    assert_eq!(description.as_deref(), Some("New"));
    assert!(!clear_description);
    assert!(
        Cli::try_parse_from([
            "neha",
            "bot",
            "set",
            &bot_text,
            "--description",
            "New",
            "--clear-description",
        ])
        .is_err()
    );

    let Top::Board {
        command: super::board::BoardCommand::Create { description, .. },
    } = parse(&[
        "board",
        "create",
        "--name",
        "Launch",
        "--description",
        "Release coordination",
    ])
    else {
        panic!("expected board create");
    };
    assert_eq!(description.as_deref(), Some("Release coordination"));

    let board = Id::new();
    let board_text = board.to_string();
    let Top::Board {
        command:
            super::board::BoardCommand::Update {
                description,
                clear_description,
                ..
            },
    } = parse(&["board", "update", &board_text, "--clear-description"])
    else {
        panic!("expected board update");
    };
    assert!(description.is_none());
    assert!(clear_description);

    let Top::Group {
        command: super::chats::GroupCommand::Create { description, .. },
    } = parse(&["group", "create", "Project", "--description", "Planning"])
    else {
        panic!("expected group create");
    };
    assert_eq!(description.as_deref(), Some("Planning"));

    let group = Id::new();
    let group_text = group.to_string();
    let Top::Group {
        command:
            super::chats::GroupCommand::Edit {
                name,
                description,
                clear_description,
                ..
            },
    } = parse(&[
        "group",
        "edit",
        &group_text,
        "--name",
        "Launch room",
        "--description",
        "Planning and rollout",
    ])
    else {
        panic!("expected group edit");
    };
    assert_eq!(name.as_deref(), Some("Launch room"));
    assert_eq!(description.as_deref(), Some("Planning and rollout"));
    assert!(!clear_description);
}

#[test]
fn working_folder_flags_are_gone_and_computer_update_takes_a_workspace() {
    let bot = Id::new();
    let bot_text = bot.to_string();
    for arguments in [
        vec![
            "bot",
            "create",
            "Scout",
            "--working-dir",
            "/home/ada/project",
        ],
        vec![
            "bot",
            "set",
            &bot_text,
            "--working-dir",
            "/home/ada/project",
        ],
        vec!["bot", "set", &bot_text, "--clear-working-dir"],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(arguments.iter().copied())).is_err(),
            "per-Bot working folders are gone: {arguments:?}"
        );
    }

    let computer = Id::new();
    let computer_text = computer.to_string();
    for flag in ["--default-working-dir", "--clear-default-working-dir"] {
        let mut arguments = vec!["neha", "computer", "update", &computer_text, flag];
        if flag == "--default-working-dir" {
            arguments.push("/home/ada/project");
        }
        assert!(
            Cli::try_parse_from(arguments).is_err(),
            "the default working folder is gone: {flag}"
        );
    }

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Update {
                computer: shown,
                shared,
                exclusive,
                workspace,
                screen_geometry,
                ..
            },
    } = parse(&[
        "computer",
        "update",
        &computer_text,
        "--working-dir",
        "/home/ada/project",
    ])
    else {
        panic!("expected computer update");
    };
    assert_eq!(shown, computer_text);
    assert!(!shared && !exclusive);
    assert_eq!(workspace.as_deref(), Some("/home/ada/project"));
    assert!(screen_geometry.is_none());

    // Hidden `--workspace` alias stays accepted across all `neha computer`
    // commands so existing systemd units and scripts survive upgrade.
    assert!(matches!(
        parse(&["computer", "pair", "--workspace", "/srv/work"]),
        Top::Computer {
            command: super::computer::ComputerCommand::Pair {
                workspace: Some(path),
                ..
            },
        } if path == std::path::Path::new("/srv/work")
    ));
    assert!(matches!(
        parse(&["computer", "run", "--workspace", "/srv/work"]),
        Top::Computer {
            command: super::computer::ComputerCommand::Run {
                workspace: Some(path),
                ..
            },
        } if path == std::path::Path::new("/srv/work")
    ));
    assert!(matches!(
        parse(&[
            "computer",
            "update",
            &computer_text,
            "--workspace",
            "/srv/work",
        ]),
        Top::Computer {
            command: super::computer::ComputerCommand::Update {
                workspace: Some(path),
                ..
            },
        } if path == "/srv/work"
    ));
    assert!(matches!(
        parse(&[
            "computer",
            "pairings",
            "apply",
            "--operation",
            "upsert",
            "--space",
            "https://space.example.com",
            "--workspace",
            "/srv/work",
        ]),
        Top::Computer {
            command: super::computer::ComputerCommand::Pairings {
                command: Some(super::computer::PairingsCommand::Apply {
                    workspace: Some(path),
                    ..
                }),
                ..
            },
        } if path == std::path::Path::new("/srv/work")
    ));
    assert!(matches!(
        parse(&["computer", "service", "install", "--workspace", "/srv/work"]),
        Top::Computer {
            command: super::computer::ComputerCommand::Service { .. },
        }
    ));
    assert!(
        Cli::try_parse_from([
            "neha",
            "computer",
            "ssh",
            "add",
            "ada@host.example.com",
            "--name",
            "Build",
            "--workspace",
            "/srv/app",
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "neha",
            "computer",
            "ssh",
            "update",
            &computer_text,
            "--workspace",
            "/srv/app",
        ])
        .is_ok()
    );

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Update {
                screen_geometry: Some(super::computer::GeometryValue::Hd),
                ..
            },
    } = parse(&[
        "computer",
        "update",
        &computer_text,
        "--screen-geometry",
        "hd",
    ])
    else {
        panic!("expected a Hosted Computer screen-geometry update");
    };
    assert!(
        matches!(
            parse(&[
                "computer",
                "update",
                &computer_text,
                "--screen-geometry",
                "standard",
            ]),
            Top::Computer {
                command: super::computer::ComputerCommand::Update {
                    screen_geometry: Some(super::computer::GeometryValue::Standard),
                    ..
                },
            }
        ),
        "the standard tier is accepted"
    );
    assert!(
        Cli::try_parse_from([
            "neha",
            "computer",
            "update",
            &computer_text,
            "--screen-geometry",
            "4k",
        ])
        .is_err(),
        "an unknown resolution tier is refused"
    );

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Update {
                shared, exclusive, ..
            },
    } = parse(&["computer", "update", &computer_text, "--shared"])
    else {
        panic!("expected computer update");
    };
    assert!(shared && !exclusive);
}

#[test]
fn computer_run_parses_and_validates_max_background_processes() {
    let Top::Computer {
        command:
            super::computer::ComputerCommand::Run {
                max_background_processes,
                ..
            },
    } = parse(&["computer", "run", "--max-background-processes", "7"])
    else {
        panic!("expected computer run");
    };
    assert_eq!(max_background_processes, Some(7));

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Run {
                max_background_processes,
                ..
            },
    } = parse(&["computer", "run", "--max-background-processes", "1"])
    else {
        panic!("expected computer run");
    };
    assert_eq!(max_background_processes, Some(1));

    for unusable in ["0", "-1", "many", "1.5", ""] {
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "run",
                "--max-background-processes",
                unusable,
            ])
            .is_err(),
            "{unusable:?} must be refused"
        );
    }
}

#[test]
fn computer_update_parses_and_validates_max_background_processes() {
    let computer = Id::new();
    let text = computer.to_string();
    let Top::Computer {
        command:
            super::computer::ComputerCommand::Update {
                computer: shown,
                max_background_processes,
                ..
            },
    } = parse(&[
        "computer",
        "update",
        &text,
        "--max-background-processes",
        "25",
    ])
    else {
        panic!("expected computer update");
    };
    assert_eq!(shown, text);
    assert_eq!(max_background_processes, Some(25));

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Update {
                max_background_processes,
                ..
            },
    } = parse(&[
        "computer",
        "update",
        &text,
        "--max-background-processes",
        "default",
    ])
    else {
        panic!("expected computer update");
    };
    assert_eq!(
        max_background_processes,
        Some(neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER)
    );

    for bad in ["0", "101", "abc"] {
        let error = Cli::try_parse_from([
            "neha",
            "computer",
            "update",
            &text,
            "--max-background-processes",
            bad,
        ])
        .err()
        .expect("an out-of-range or non-numeric limit is refused");
        assert!(
            error.to_string().contains("1") && error.to_string().contains("100"),
            "{bad}: {error}"
        );
    }
}

#[test]
fn computer_run_reads_max_background_processes_from_the_environment() {
    let run_probe = |limit: Option<&str>, expect: &str| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "cli::tests::computer_run_max_background_processes_env_probe_child",
            ])
            .env("NEHA_TEST_BACKGROUND_LIMIT_PROBE", expect);
        match limit {
            Some(limit) => {
                command.env("NEHA_MAX_BACKGROUND_PROCESSES", limit);
            }
            None => {
                command.env_remove("NEHA_MAX_BACKGROUND_PROCESSES");
            }
        }
        let output = command.output().expect("the child test process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the background limit probe for {limit:?} failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_probe(None, "none");
    run_probe(Some("1"), "1");
    run_probe(Some("7"), "7");
    run_probe(Some("20"), "20");
    for unusable in ["0", "-1", "many", "1.5"] {
        run_probe(Some(unusable), "reject");
    }
}

#[test]
fn computer_run_max_background_processes_env_probe_child() {
    let Some(expect) = std::env::var_os("NEHA_TEST_BACKGROUND_LIMIT_PROBE") else {
        return;
    };
    let expect = expect.to_str().expect("the probe expectation is UTF-8");
    let parsed = Cli::try_parse_from(["neha", "computer", "run"]).map(|cli| match cli.command {
        Top::Computer {
            command:
                super::computer::ComputerCommand::Run {
                    max_background_processes,
                    ..
                },
        } => max_background_processes,
        _ => panic!("expected computer run"),
    });
    if expect == "reject" {
        assert!(parsed.is_err(), "an unusable limit must be refused");
    } else if expect == "none" {
        assert_eq!(parsed.expect("an unset environment limit parses"), None);
    } else {
        assert_eq!(
            parsed.expect("the environment limit parses"),
            Some(expect.parse().expect("a numeric expectation"))
        );
    }
}

#[test]
fn feature_list_parses_flags_and_formats_labs_and_details() {
    let Top::Feature {
        command: super::feature::FeatureCommand::List { all, json },
    } = parse(&["feature", "list"])
    else {
        panic!("expected feature list");
    };
    assert!(!all && !json);

    let Top::Feature {
        command: super::feature::FeatureCommand::List { all, json },
    } = parse(&["feature", "list", "--all", "--json"])
    else {
        panic!("expected feature list --all --json");
    };
    assert!(all && json);

    let empty = neha_space_api::responses::FeatureFlagsResult {
        revision: 0,
        flags: std::collections::BTreeMap::from([("channel_weixin".to_owned(), true)]),
        labs: Vec::new(),
        details: vec![neha_space_api::responses::FeatureFlagDetailView {
            key: "channel_weixin".to_owned(),
            stage: neha::flags::FlagStage::Ops,
            enabled: true,
            locked_off: false,
            reason: neha::flags::FlagReason::Default,
        }],
    };
    assert_eq!(
        super::feature::format_list(&empty, false),
        "No experimental features are currently available.\n"
    );
    assert_eq!(
        super::feature::format_list(&empty, true),
        "channel_weixin\tops\ton\tdefault\n"
    );

    let with_labs = neha_space_api::responses::FeatureFlagsResult {
        revision: 2,
        flags: std::collections::BTreeMap::from([
            ("channel_weixin".to_owned(), false),
            ("demo_lab".to_owned(), true),
        ]),
        labs: vec![neha_space_api::responses::LabFlagView {
            key: "demo_lab".to_owned(),
            scope: neha::flags::LabsScope::Space,
            enabled: true,
            base_enabled: false,
            override_enabled: Some(true),
            can_edit: false,
            locked_off: false,
            reason: neha::flags::FlagReason::LabsOptIn,
        }],
        details: vec![neha_space_api::responses::FeatureFlagDetailView {
            key: "channel_weixin".to_owned(),
            stage: neha::flags::FlagStage::Ops,
            enabled: false,
            locked_off: true,
            reason: neha::flags::FlagReason::KillSwitch,
        }],
    };
    assert_eq!(
        super::feature::format_list(&with_labs, false),
        "demo_lab\tspace\ton\tlabs_opt_in\t[read-only]\n"
    );
    assert_eq!(
        super::feature::format_list(&with_labs, true),
        "channel_weixin\tops\toff\tkill_switch\t[locked_off]\n"
    );

    let Top::Feature {
        command: super::feature::FeatureCommand::Enable { key, space, json },
    } = parse(&["feature", "enable", "demo_lab", "--space", "--json"])
    else {
        panic!("expected feature enable");
    };
    assert_eq!(key, "demo_lab");
    assert!(space && json);

    let Top::Feature {
        command: super::feature::FeatureCommand::Disable { key, space, json },
    } = parse(&["feature", "disable", "demo_lab"])
    else {
        panic!("expected feature disable");
    };
    assert_eq!(key, "demo_lab");
    assert!(!space && !json);

    let Top::Feature {
        command: super::feature::FeatureCommand::Reset { key, space, json },
    } = parse(&["feature", "reset", "demo_lab", "--space"])
    else {
        panic!("expected feature reset");
    };
    assert_eq!(key, "demo_lab");
    assert!(space && !json);

    // Multi-member Space safeguard: solo_local and 1-member Spaces omit --space;
    // multi-member Spaces require --space.
    super::feature::require_space_confirmation("enable", "demo_lab", true, 3, false).unwrap();
    super::feature::require_space_confirmation("enable", "demo_lab", false, 1, false).unwrap();
    super::feature::require_space_confirmation("enable", "demo_lab", false, 3, true).unwrap();
    let err = super::feature::require_space_confirmation("disable", "demo_lab", false, 3, false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("--space"), "{err}");

    let set_result = neha_space_api::responses::LabsSetResult {
        revision: 1,
        lab: neha_space_api::responses::LabFlagView {
            key: "demo_lab".to_owned(),
            scope: neha::flags::LabsScope::User,
            enabled: true,
            base_enabled: false,
            override_enabled: Some(true),
            can_edit: true,
            locked_off: false,
            reason: neha::flags::FlagReason::LabsOptIn,
        },
    };
    assert_eq!(
        super::feature::format_set(&set_result),
        "demo_lab\tuser\ton\tlabs_opt_in\n"
    );
}

#[test]
fn new_parity_cli_subcommands_parse_and_reject_invalid_forms() {
    let id = Id::new();
    let id_text = id.to_string();

    // `neha notification { list, mute, unmute }`
    assert!(matches!(
        parse(&["notification", "list", "--json"]),
        Top::Notification {
            command: super::notifications::NotificationCommand::List { json: true },
        }
    ));
    assert!(matches!(
        parse(&["notification", "mute", "--space"]),
        Top::Notification {
            command: super::notifications::NotificationCommand::Mute { json: false, .. },
        }
    ));
    assert!(matches!(
        parse(&["notification", "unmute", "--board", &id_text, "--json"]),
        Top::Notification {
            command: super::notifications::NotificationCommand::Unmute { json: true, .. },
        }
    ));
    assert!(
        Cli::try_parse_from(["neha", "notification", "mute"]).is_err(),
        "mute requires exactly one scope"
    );
    assert!(
        Cli::try_parse_from(["neha", "notification", "mute", "--space", "--bot", &id_text])
            .is_err(),
        "mute rejects conflicting scopes"
    );

    // `neha approval exception { list, add, remove, enable, disable }`
    assert!(matches!(
        parse(&["approval", "exception", "list", "--json"]),
        Top::Approval {
            command: super::approvals::ApprovalCommand::Exception {
                command: super::approvals::ApprovalExceptionCommand::List { json: true },
            },
        }
    ));
    assert!(matches!(
        parse(&[
            "approval",
            "exception",
            "add",
            "--effect",
            "allow",
            "Allow routine status reads",
        ]),
        Top::Approval {
            command: super::approvals::ApprovalCommand::Exception {
                command: super::approvals::ApprovalExceptionCommand::Add {
                    effect: super::approvals::RuleEffectChoice::Allow,
                    ..
                },
            },
        }
    ));
    // Built-in payment exception uses a string id, not a UUID.
    assert!(matches!(
        parse(&["approval", "exception", "remove", "builtin:payments"]),
        Top::Approval {
            command: super::approvals::ApprovalCommand::Exception {
                command: super::approvals::ApprovalExceptionCommand::Remove { id, json: false },
            },
        } if id == "builtin:payments"
    ));
    assert!(matches!(
        parse(&["approval", "exception", "enable", "builtin:payments", "--json"]),
        Top::Approval {
            command: super::approvals::ApprovalCommand::Exception {
                command: super::approvals::ApprovalExceptionCommand::Enable { id, json: true },
            },
        } if id == "builtin:payments"
    ));
    assert!(matches!(
        parse(&["approval", "exception", "disable", "builtin:payments"]),
        Top::Approval {
            command: super::approvals::ApprovalCommand::Exception {
                command: super::approvals::ApprovalExceptionCommand::Disable { id, json: false },
            },
        } if id == "builtin:payments"
    ));

    // `neha computer rename` and `neha computer admin { list, stop }`
    assert!(matches!(
        parse(&["computer", "rename", &id_text, "Studio", "--json"]),
        Top::Computer {
            command: super::computer::ComputerCommand::Rename { computer, name, json: true },
        } if computer == id_text && name == "Studio"
    ));
    assert!(matches!(
        parse(&["computer", "admin", "list", "--json"]),
        Top::Computer {
            command: super::computer::ComputerCommand::Admin {
                command: super::computer::ComputerAdminCommand::List { json: true },
            },
        }
    ));
    assert!(matches!(
        parse(&["computer", "admin", "stop", &id_text]),
        Top::Computer {
            command: super::computer::ComputerCommand::Admin {
                command: super::computer::ComputerAdminCommand::Stop { computer, json: false },
            },
        } if computer == id
    ));

    // `neha skill show` and `neha skill update`
    assert!(matches!(
        parse(&["skill", "show", &id_text, "--script", "run.sh", "--json"]),
        Top::Skill {
            command: super::skill::SkillCommand::Show { skill, script: Some(script), json: true },
        } if skill == id_text && script == "run.sh"
    ));
    assert!(matches!(
        parse(&[
            "skill",
            "update",
            &id_text,
            "--description",
            "Updated",
            "--clear-scripts",
            "--json",
        ]),
        Top::Skill {
            command: super::skill::SkillCommand::Update {
                skill,
                path: None,
                description: Some(desc),
                body: None,
                body_file: None,
                scripts_dir: None,
                clear_scripts: true,
                json: true,
            },
        } if skill == id_text && desc == "Updated"
    ));
    assert!(
        Cli::try_parse_from(["neha", "skill", "update", &id_text]).is_err(),
        "skill update requires at least one change"
    );
    assert!(
        Cli::try_parse_from([
            "neha",
            "skill",
            "update",
            &id_text,
            "--scripts-dir",
            "/tmp/scripts",
            "--clear-scripts",
        ])
        .is_err(),
        "scripts-dir and clear-scripts are mutually exclusive"
    );

    // `neha mcp tools` and `neha mcp connect` (never accepts raw secret flags)
    assert!(matches!(
        parse(&["mcp", "tools", &id_text, "--json"]),
        Top::Mcp {
            command: super::mcp::McpCommand::Tools { server, json: true },
        } if server == id_text
    ));
    assert!(matches!(
        parse(&["mcp", "connect", &id_text, "--json"]),
        Top::Mcp {
            command: super::mcp::McpCommand::Connect {
                server,
                token_stdin: false,
                token_file: None,
                json: true,
            },
        } if server == id_text
    ));
    assert!(
        Cli::try_parse_from(["neha", "mcp", "connect", &id_text, "--token", "secret"]).is_err(),
        "mcp connect must never accept a raw secret flag"
    );

    // `neha catalog search`
    assert!(matches!(
        parse(&[
            "catalog",
            "search",
            "claude",
            "--protocol",
            "anthropic-messages",
            "--limit",
            "5",
            "--json",
        ]),
        Top::Catalog {
            command: super::providers::CatalogCommand::Search {
                query,
                protocol: neha::surface::ProviderProtocol::AnthropicMessages,
                limit: Some(5),
                json: true,
            },
        } if query == "claude"
    ));
}

#[test]
fn cli_exposes_every_user_facing_command_call() {
    use neha::surface::CommandCall;
    use std::collections::BTreeSet;
    use std::path::Path;

    macro_rules! cli_command_inventory {
        (
            exposed: [
                $( $exp_variant:ident $( { $($exp_fields:tt)* } )? $( ( $($exp_tuple:tt)* ) )? ),* $(,)?
            ],
            excluded: [
                $( $exc_variant:ident $( { $($exc_fields:tt)* } )? $( ( $($exc_tuple:tt)* ) )? => $reason:expr ),* $(,)?
            ],
        ) => {
            // Compile-time exhaustive match on CommandCall: adding any new
            // CommandCall variant without classifying it here fails to compile.
            fn assert_exhaustive(call: &CommandCall) {
                match call {
                    $( CommandCall::$exp_variant $( { $($exp_fields)* } )? $( ( $($exp_tuple)* ) )? => {} )*
                    $( CommandCall::$exc_variant $( { $($exc_fields)* } )? $( ( $($exc_tuple)* ) )? => {} )*
                }
            }
            const EXPOSED_VARIANTS: &[&str] = &[ $( stringify!($exp_variant) ),* ];
            const EXCLUDED_VARIANTS: &[(&str, &str)] = &[ $( (stringify!($exc_variant), $reason) ),* ];
        };
    }

    cli_command_inventory! {
        exposed: [
            NotificationList,
            NotificationMute { .. },
            PreferenceList,
            PreferenceSet { .. },
            PreferenceApprovalModeSet { .. },
            ApprovalExceptionAdd { .. },
            ApprovalExceptionRemove { .. },
            ApprovalExceptionToggle { .. },
            SpaceReviewModelSet { .. },
            WebSearchGet,
            WebSearchTest { .. },
            SpaceWebSearchSet { .. },
            PersonalWebSearchSet { .. },
            AutomationList { .. },
            AutomationCreate(_),
            AutomationUpdate(_),
            AutomationWebhookSecretGenerate(_),
            AutomationFire(_),
            AutomationRemove { .. },
            AutomationRun { .. },
            AutomationHistory { .. },
            ProviderAdd(_),
            ProviderConnect(_),
            ProviderRefresh { .. },
            ProviderEdit(_),
            ProviderRemove { .. },
            CatalogList,
            CatalogShow { .. },
            CatalogSearch(_),
            CatalogStatus,
            CatalogRefresh,
            ProviderList,
            ModelList,
            ModelDefault { .. },
            ModelSet(_),
            ModelSetEnabled(_),
            ModelReset { .. },
            ProviderPreview(_),
            ProviderTest(_),
            UsageSummary(_),
            QuotaStatus,
            SpaceQuotaGet,
            SpaceQuotaDefaultSet(_),
            SpaceQuotaMemberSet(_),
            ComputerAdd { .. },
            ComputerList,
            BackgroundProcessList(_),
            BackgroundProcessInspect(_),
            BackgroundProcessStop(_),
            ComputerCreate(_),
            ComputerUpdate(_),
            ComputerExecutionPolicySet { .. },
            ComputerAppGrantRevoke { .. },
            ComputerAppForegroundPolicySet { .. },
            ComputerRename { .. },
            ComputerReset { .. },
            ComputerRevoke { .. },
            ComputerGrantAdd { .. },
            ComputerGrantRemove { .. },
            ComputerCapabilities,
            ComputerWake { .. },
            ComputerStop { .. },
            ComputerAdminInventory,
            ComputerAdminStop { .. },
            ComputerDelete { .. },
            ComputerSshProbe(_),
            ComputerSshCreate(_),
            ComputerSshUpdate(_),
            BotCreate(_),
            BotUpdate(_),
            BotSharing(_),
            BotDelete { .. },
            BotMove { .. },
            BotList,
            BotShow { .. },
            BotTemplateExport(_),
            BotTemplatePreview(_),
            BotTemplateImport(_),
            BotTemplatePublish(_),
            BotTemplateStatus(_),
            BotTemplateRevoke(_),
            BotTempChatCreate(_),
            BotTempChatStatus(_),
            BotTempChatRevoke(_),
            ChatList,
            ConversationList,
            GroupCreate(_),
            GroupUpdate(_),
            GroupList,
            GroupShow { .. },
            GroupGrantSet { .. },
            GroupGrantRevoke { .. },
            GroupBotSubscribe { .. },
            GroupThreadsList { .. },
            ThreadArchive { .. },
            GroupMemberAdd { .. },
            GroupMemberRemove { .. },
            GroupLeave { .. },
            GroupDelete { .. },
            GroupArchive { .. },
            TaskCreate { .. },
            TaskPromote { .. },
            TaskUpdate { .. },
            TaskSetState { .. },
            TaskList { .. },
            TaskShow { .. },
            TaskCancel { .. },
            TaskReopen { .. },
            TaskComplete { .. },
            TaskArchive { .. },
            TaskArchiveCompleted { .. },
            BoardCreate { .. },
            BoardGrantSet { .. },
            BoardGrantRevoke { .. },
            BoardArchive { .. },
            BoardCanvasSave { .. },
            BoardLibrary { .. },
            BoardFileDelete { .. },
            BoardUpdate { .. },
            BoardDelete { .. },
            BoardList { .. },
            BoardShow { .. },
            GroupCanvasSave { .. },
            ChatOpen { .. },
            FileList { .. },
            PageShow { .. },
            PageLibrary { .. },
            LibraryPinSet { .. },
            PageSharing { .. },
            PageRename { .. },
            PageDelete { .. },
            PagePublicLinkEnable { .. },
            PagePublicLinkRevoke { .. },
            ChatRead { .. },
            ConversationRead { .. },
            Search(_),
            MessageSend(_),
            RunShow { .. },
            RunContext { .. },
            RunStop { .. },
            RunList(_),
            RunTrace(_),
            RunItemDetail(_),
            SubagentList { .. },
            SubagentShow { .. },
            SubagentStop { .. },
            AttentionList,
            DigestSnapshot { .. },
            DigestAck { .. },
            ApprovalList { .. },
            ApprovalDecide { .. },
            QuestionDecide { .. },
            QuestionList { .. },
            ControlDecide { .. },
            ControlRelease { .. },
            RuleList { .. },
            RuleAdd { .. },
            RuleRemove { .. },
            SkillAdd(_),
            SkillList { .. },
            SkillDetail { .. },
            SkillUpdate(_),
            SkillRemove { .. },
            SkillDraftConfirm(_),
            SkillDraftDismiss(_),
            SkillDraftShow(_),
            SkillSaveUndo(_),
            BotSkillEnable { .. },
            BotSkillDisable { .. },
            McpAdd(_),
            McpPreviewUrl(_),
            McpList,
            McpTools { .. },
            McpRemove { .. },
            McpConnect { .. },
            McpSignInStart(_),
            McpSignInStatus { .. },
            McpSignInFinish { .. },
            McpOAuthClientSet { .. },
            McpOAuthClientClear { .. },
            McpOAuthInfo { .. },
            BotMcpEnable { .. },
            BotMcpDisable { .. },
            PluginInstallPinned { .. },
            PluginDetail { .. },
            PluginPreview { .. },
            PluginBrowse { .. },
            PluginPreviewIndex { .. },
            PluginInstallIndex { .. },
            PluginPreviewUrl(_),
            PluginInstallUrl(_),
            PublicDirectorySearch { .. },
            PluginList,
            PluginRemove { .. },
            PluginEnable { .. },
            PluginDisable { .. },
            MemoryList { .. },
            MemorySave { .. },
            MemoryRemove { .. },
            VaultList { .. },
            VaultSet(_),
            VaultRemove { .. },
            VaultSubmit { .. },
            VaultSubmitScoped(_),
            VaultDecline { .. },
            VaultUpdate(_),
            VaultReplace { .. },
            UserList,
            SpaceSettings,
            SpaceInfo,
            FeatureFlags,
            LabsSet(_),
            SpaceUpdate { .. },
            SpaceLimitsUpdate(_),
            SpaceQuotasUpdate { .. },
            UserSetRole { .. },
            UserTransfer { .. },
            ComputerMcpTest { .. },
        ],
        excluded: [
            PresenceReport { .. } => "browser/desktop active-conversation lease for suppressing push notifications",
            ReadStateList => "UI persisted read-watermark and direct-unread projection for browser/desktop clients",
            ReadMark { .. } => "UI read-position advancement triggered when a client reads a Conversation or Thread",
            ReadMarkUnread { .. } => "UI manual-unread toggle triggered from a client row menu",
            ReadMarkAllThreads { .. } => "UI batch mark-all-threads-read action inside a Group Threads directory",
            ComputerPermissionRequest { .. } => "interactive OS GUI permission prompt triggered from the Desktop client",
            ChatSuggestions { .. } => "ephemeral UI composer suggestion chips",
            ChatNextPrompt(..) => "ephemeral UI next-message ghost text and chip; no CLI subcommand",
            ChatNextPromptCancel(..) => "ephemeral UI cancellation of an in-flight next-message suggestion; no CLI subcommand",
            EntityResolve(_) => "UI inline entity title resolution across the seven entity kinds; no CLI surface",
            AutomationWebhookTest(_) => "the Automations Web UI setup panel sends a test payload; no CLI subcommand",
            RunUsage { .. } => "UI-only usage refresh for a live Run; the CLI already reports usage through RunShow",
            BotActiveRuns(_) => "UI-only live active-work read for the Bot overview and worklist; the CLI lists Runs through RunList",
            McpAppCall(_) => "sandboxed iframe MCP App widget RPC bridge",
            McpAppResource(_) => "sandboxed iframe MCP App ui:// HTML resource loader",
            ComputerMcpConfigGet { .. } => "owner-only Computer MCP editing lives in Settings; no CLI surface",
            ComputerMcpConfigSet { .. } => "owner-only Computer MCP editing lives in Settings; no CLI surface",
            ComputerApplyUpdate { .. } => "one-click Computer update lives in the Space UI; `neha update` is this machine's own CLI path",
            ComputerSetUpdatePolicy { .. } => "owner-only Computer update policy lives in Settings; no CLI surface",
            DeferredWakeList(_) => "UI status bar reads pending per-Chat/Thread deferred self-wakes; no CLI surface",
            DeferredWakeCancel(_) => "UI status bar cancels a pending deferred self-wake in place; no CLI surface",
            SummonDismiss { .. } => "Attention request dismissal is a client row action in the app; no CLI surface",
            TaskStatusRefresh { .. } => "UI live Task Status Card batch refresh; no CLI surface",
        ],
    }

    let _: fn(&CommandCall) = assert_exhaustive;

    let mut classified = BTreeSet::new();
    for &variant in EXPOSED_VARIANTS {
        assert!(
            classified.insert(variant),
            "duplicate CommandCall variant in EXPOSED_VARIANTS: {variant}"
        );
    }
    for &(variant, reason) in EXCLUDED_VARIANTS {
        assert!(
            !reason.trim().is_empty(),
            "excluded CommandCall::{variant} must state a non-empty reason"
        );
        assert!(
            classified.insert(variant),
            "duplicate CommandCall variant across EXPOSED/EXCLUDED: {variant}"
        );
    }

    assert_eq!(
        classified.len(),
        neha_space_api::responses::commands().len(),
        "classified CommandCall count must match neha_space_api::responses::commands()"
    );

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read cli source dir")
            .map(|entry| entry.expect("dir entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs")
                && path.file_name().and_then(|name| name.to_str()) != Some("tests.rs")
            {
                out.push(path);
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Token<'a> {
        Ident(&'a str),
        ColonColon,
        Hash,
        Bang,
        LBracket,
        RBracket,
        LBrace,
        RBrace,
        LParen,
        RParen,
        Semi,
        Eq,
        Other,
    }

    fn tokenize_rust_code(source: &str) -> Vec<Token<'_>> {
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut i = 0;
        let mut tokens = Vec::new();

        while i < len {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            // Line comment `// ...`
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // Nested block comment `/* ... */`
            if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                i += 2;
                let mut depth = 1usize;
                while i < len && depth > 0 {
                    if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            // Raw string literal: `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`
            let raw_prefix_len = if b == b'r' {
                Some(1)
            } else if (b == b'b' || b == b'c') && i + 1 < len && bytes[i + 1] == b'r' {
                Some(2)
            } else {
                None
            };
            if let Some(prefix_len) = raw_prefix_len {
                let mut j = i + prefix_len;
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    i = j + 1;
                    while i < len {
                        if bytes[i] == b'"' {
                            let mut k = 0usize;
                            while k < hashes && i + 1 + k < len && bytes[i + 1 + k] == b'#' {
                                k += 1;
                            }
                            if k == hashes {
                                i += 1 + hashes;
                                break;
                            }
                        }
                        i += 1;
                    }
                    tokens.push(Token::Other);
                    continue;
                }
            }
            // Normal / byte / C string literal: `"..."`, `b"..."`, `c"..."`
            let str_open = if b == b'"' {
                Some(i + 1)
            } else if (b == b'b' || b == b'c') && i + 1 < len && bytes[i + 1] == b'"' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(start) = str_open {
                i = start;
                while i < len {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(len);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                tokens.push(Token::Other);
                continue;
            }
            // Byte literal: `b'...'`
            if b == b'b' && i + 1 < len && bytes[i + 1] == b'\'' {
                i += 2;
                while i < len {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(len);
                    } else if bytes[i] == b'\'' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
                tokens.push(Token::Other);
                continue;
            }
            // Char literal `'a'` / `'\''` (without swallowing lifetimes like `'a`)
            if b == b'\'' && i + 1 < len {
                if bytes[i + 1] == b'\\' {
                    i += 2;
                    if i < len {
                        i += 1;
                    }
                    while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                        i += 1;
                    }
                    if i < len && bytes[i] == b'\'' {
                        i += 1;
                    }
                    tokens.push(Token::Other);
                    continue;
                } else if let Some(ch) = source[i + 1..].chars().next() {
                    let after_ch = i + 1 + ch.len_utf8();
                    if ch != '\''
                        && ch != '\n'
                        && ch != '\r'
                        && after_ch < len
                        && bytes[after_ch] == b'\''
                    {
                        i = after_ch + 1;
                        tokens.push(Token::Other);
                        continue;
                    }
                }
            }
            // Identifier
            if b.is_ascii_alphabetic() || b == b'_' {
                let start = i;
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(Token::Ident(&source[start..i]));
                continue;
            }
            // Punctuation
            match b {
                b':' if i + 1 < len && bytes[i + 1] == b':' => {
                    tokens.push(Token::ColonColon);
                    i += 2;
                }
                b'#' => {
                    tokens.push(Token::Hash);
                    i += 1;
                }
                b'!' => {
                    tokens.push(Token::Bang);
                    i += 1;
                }
                b'[' => {
                    tokens.push(Token::LBracket);
                    i += 1;
                }
                b']' => {
                    tokens.push(Token::RBracket);
                    i += 1;
                }
                b'{' => {
                    tokens.push(Token::LBrace);
                    i += 1;
                }
                b'}' => {
                    tokens.push(Token::RBrace);
                    i += 1;
                }
                b'(' => {
                    tokens.push(Token::LParen);
                    i += 1;
                }
                b')' => {
                    tokens.push(Token::RParen);
                    i += 1;
                }
                b';' => {
                    tokens.push(Token::Semi);
                    i += 1;
                }
                b'=' => {
                    tokens.push(Token::Eq);
                    i += 1;
                }
                _ => {
                    let ch_len = source[i..].chars().next().map_or(1, char::len_utf8);
                    tokens.push(Token::Other);
                    i += ch_len;
                }
            }
        }
        tokens
    }

    fn skip_balanced(tokens: &[Token<'_>], i: &mut usize, open: Token<'_>, close: Token<'_>) {
        if tokens.get(*i) != Some(&open) {
            return;
        }
        let mut depth = 1usize;
        *i += 1;
        while *i < tokens.len() && depth > 0 {
            if tokens[*i] == open {
                depth += 1;
            } else if tokens[*i] == close {
                depth -= 1;
            }
            *i += 1;
        }
    }

    fn is_cfg_test_attr(attr: &[Token<'_>]) -> bool {
        matches!(
            attr,
            [
                Token::Ident("cfg"),
                Token::LParen,
                Token::Ident("test"),
                Token::RParen
            ]
        )
    }

    fn scan_command_calls(source: &str, found: &mut BTreeSet<String>) {
        let tokens = tokenize_rust_code(source);
        let mut i = 0usize;
        while i < tokens.len() {
            // Inner attribute `#![cfg(test)]`: entire file is test-only.
            if tokens.get(i) == Some(&Token::Hash)
                && tokens.get(i + 1) == Some(&Token::Bang)
                && tokens.get(i + 2) == Some(&Token::LBracket)
            {
                let start = i + 3;
                i += 2;
                skip_balanced(&tokens, &mut i, Token::LBracket, Token::RBracket);
                let end = i.saturating_sub(1);
                if end >= start && is_cfg_test_attr(&tokens[start..end]) {
                    break;
                }
                continue;
            }
            // Outer attribute `#[cfg(test)]`: skip ONLY the annotated item.
            if tokens.get(i) == Some(&Token::Hash) && tokens.get(i + 1) == Some(&Token::LBracket) {
                let start = i + 2;
                i += 1;
                skip_balanced(&tokens, &mut i, Token::LBracket, Token::RBracket);
                let end = i.saturating_sub(1);
                if end >= start && is_cfg_test_attr(&tokens[start..end]) {
                    // Skip any sibling outer attributes stacked on the same item.
                    while tokens.get(i) == Some(&Token::Hash)
                        && tokens.get(i + 1) == Some(&Token::LBracket)
                    {
                        i += 1;
                        skip_balanced(&tokens, &mut i, Token::LBracket, Token::RBracket);
                    }
                    // Skip the single annotated item (either `;`-terminated or block-terminated).
                    let mut needs_semicolon = tokens.get(i) == Some(&Token::Ident("use"));
                    while i < tokens.len() {
                        match tokens[i] {
                            Token::Semi => {
                                i += 1;
                                break;
                            }
                            Token::LBrace => {
                                skip_balanced(&tokens, &mut i, Token::LBrace, Token::RBrace);
                                if !needs_semicolon {
                                    break;
                                }
                            }
                            Token::LParen => {
                                skip_balanced(&tokens, &mut i, Token::LParen, Token::RParen);
                            }
                            Token::LBracket => {
                                skip_balanced(&tokens, &mut i, Token::LBracket, Token::RBracket);
                            }
                            Token::Eq => {
                                needs_semicolon = true;
                                i += 1;
                            }
                            _ => {
                                i += 1;
                            }
                        }
                    }
                }
                continue;
            }
            if i + 2 < tokens.len()
                && let (Token::Ident("CommandCall"), Token::ColonColon, Token::Ident(variant)) =
                    (&tokens[i], &tokens[i + 1], &tokens[i + 2])
            {
                found.insert((*variant).to_owned());
                i += 3;
                continue;
            }
            i += 1;
        }
    }

    // Verify scanner resilience against comments, strings, char literals, and
    // inline `#[cfg(test)]` items followed by real production code.
    let mut probe = BTreeSet::new();
    scan_command_calls(
        r###"
        // CommandCall::InLineComment
        /* CommandCall::InBlockComment /* nested CommandCall::InNestedComment */ */
        const S: &str = "CommandCall::InString";
        const R: &str = r#"CommandCall::InRawString"#;
        fn before<'a>() -> char {
            let _ = '{';
            let _ = '"';
            let _ = CommandCall::BeforeTest;
            'a'
        }
        #[cfg(test)]
        #[allow(dead_code)]
        mod inline_tests {
            fn ignored() {
                let _ = CommandCall::InsideCfgTest;
            }
        }
        #[cfg(test)]
        use foo::{CommandCall as IgnoredUse};
        fn after_inline_test() {
            let _ = CommandCall::AfterTest;
        }
        "###,
        &mut probe,
    );
    assert_eq!(
        probe,
        BTreeSet::from(["BeforeTest".to_owned(), "AfterTest".to_owned()]),
        "scanner must skip only #[cfg(test)] items, comments, and literals"
    );

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src.join("cli.rs")];
    collect_rs_files(&src.join("cli"), &mut files);

    let mut constructed = BTreeSet::new();
    for path in files {
        let source = std::fs::read_to_string(&path).expect("read cli source file");
        scan_command_calls(&source, &mut constructed);
    }

    let missing: Vec<&str> = EXPOSED_VARIANTS
        .iter()
        .copied()
        .filter(|variant| !constructed.contains(*variant))
        .collect();
    assert!(
        missing.is_empty(),
        "Exposed CommandCall variants missing from CLI production code: {missing:?}"
    );

    let unexpected_excluded: Vec<&str> = EXCLUDED_VARIANTS
        .iter()
        .map(|&(variant, _)| variant)
        .filter(|variant| constructed.contains(*variant))
        .collect();
    assert!(
        unexpected_excluded.is_empty(),
        "Excluded CommandCall variants are now constructed in CLI production code — move them to EXPOSED_VARIANTS: {unexpected_excluded:?}"
    );
}

#[test]
fn computer_pair_parses_install_service_flag() {
    let Top::Computer {
        command:
            super::computer::ComputerCommand::Pair {
                space,
                install_service,
                ..
            },
    } = parse(&[
        "computer",
        "pair",
        "--space",
        "https://neha.example.com",
        "--install-service",
    ])
    else {
        panic!("expected computer pair --install-service");
    };
    assert_eq!(space.as_deref(), Some("https://neha.example.com"));
    assert!(install_service);

    let Top::Computer {
        command: super::computer::ComputerCommand::Pair {
            install_service, ..
        },
    } = parse(&["computer", "pair"])
    else {
        panic!("expected computer pair");
    };
    assert!(!install_service);
}

#[test]
fn computer_pair_parses_the_token_inputs_and_refuses_their_combination() {
    let Top::Computer {
        command:
            super::computer::ComputerCommand::Pair {
                space,
                pairing_code,
                connect,
                connect_stdin,
                ticket_file,
                workspace,
                yes,
                install_service,
            },
    } = parse(&[
        "computer",
        "pair",
        "--space",
        "https://neha.example.com",
        "--connect",
        "--working-dir",
        "/workspaces/neha",
        "--yes",
        "--install-service",
    ])
    else {
        panic!("expected computer pair --connect");
    };
    assert_eq!(space.as_deref(), Some("https://neha.example.com"));
    assert!(connect);
    assert!(!connect_stdin);
    assert!(!pairing_code);
    assert!(ticket_file.is_none());
    assert_eq!(
        workspace.as_deref(),
        Some(std::path::Path::new("/workspaces/neha"))
    );
    assert!(yes);
    assert!(install_service);

    let Top::Computer {
        command:
            super::computer::ComputerCommand::Pair {
                connect,
                connect_stdin,
                workspace,
                yes,
                ..
            },
    } = parse(&[
        "computer",
        "pair",
        "--space",
        "https://neha.example.com",
        "--connect-stdin",
        "--yes",
    ])
    else {
        panic!("expected computer pair --connect-stdin");
    };
    assert!(!connect);
    assert!(connect_stdin);
    assert!(workspace.is_none());
    assert!(yes);

    // Each token input is exclusive with the other and with the older inputs.
    for conflicting in [
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--connect",
            "--connect-stdin",
        ][..],
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--connect",
            "--pairing-code",
        ][..],
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--connect-stdin",
            "--pairing-code",
        ][..],
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--connect",
            "--ticket-file",
            "/tmp/ticket",
        ][..],
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--connect-stdin",
            "--ticket-file",
            "/tmp/ticket",
        ][..],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(conflicting.iter().copied()))
                .is_err(),
            "{conflicting:?} must be refused"
        );
    }
}

#[test]
fn computer_pair_token_parses_name_and_json() {
    let Top::Computer {
        command: super::computer::ComputerCommand::PairToken { name, json, direct },
    } = parse(&["computer", "pair-token", "--name", "Ada's laptop", "--json"])
    else {
        panic!("expected computer pair-token");
    };
    assert_eq!(name.as_deref(), Some("Ada's laptop"));
    assert!(json);
    assert!(!direct);

    let Top::Computer {
        command: super::computer::ComputerCommand::PairToken { name, json, direct },
    } = parse(&["computer", "pair-token"])
    else {
        panic!("expected computer pair-token");
    };
    assert!(name.is_none());
    assert!(!json);
    assert!(!direct);

    let Top::Computer {
        command: super::computer::ComputerCommand::PairToken { direct, .. },
    } = parse(&["computer", "pair-token", "--direct"])
    else {
        panic!("expected computer pair-token --direct");
    };
    assert!(direct);
}

#[test]
fn computer_prepare_office_parses_its_switches() {
    for (arguments, json, force) in [
        (vec!["computer", "prepare-office"], false, false),
        (vec!["computer", "prepare-office", "--json"], true, false),
        (vec!["computer", "prepare-office", "--force"], false, true),
        (
            vec!["computer", "prepare-office", "--json", "--force"],
            true,
            true,
        ),
    ] {
        let Top::Computer {
            command:
                super::computer::ComputerCommand::PrepareOffice {
                    json: shown_json,
                    force: shown_force,
                },
        } = parse(&arguments)
        else {
            panic!("expected computer prepare-office for {arguments:?}");
        };
        assert_eq!((shown_json, shown_force), (json, force), "{arguments:?}");
    }
    // It takes no positional argument and no flag beyond --json and --force.
    for refused in [
        vec!["computer", "prepare-office", "extra"],
        vec!["computer", "prepare-office", "--python", "/bin/python3"],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(refused.iter().copied())).is_err(),
            "{refused:?} must be refused"
        );
    }
}

#[test]
fn a_plaintext_pairing_token_flag_is_refused_without_echoing_it() {
    const SECRET: &str = "SECRET-PAIRING-TOKEN-MUST-NOT-APPEAR";
    for arguments in [
        &["computer", "pair", "--token", SECRET][..],
        &[
            "computer",
            "pair",
            "--space",
            "https://neha.example.com",
            "--token",
            SECRET,
        ][..],
        &["computer", "pair-token", "--token", SECRET][..],
    ] {
        let error = Cli::try_parse_from(std::iter::once("neha").chain(arguments.iter().copied()))
            .err()
            .unwrap_or_else(|| panic!("{arguments:?} must refuse a plaintext token"))
            .to_string();
        assert!(error.contains("--token"), "{error}");
        assert!(
            !error.contains(SECRET),
            "the parse error echoed the secret value: {error}"
        );
    }
}

#[test]
fn commands_parse_and_hide_retired() {
    use clap::CommandFactory as _;

    let id = Id::new();
    let id_text = id.to_string();

    for argv in [
        vec![
            "automation",
            "create",
            "--bot",
            "Scout",
            "--name",
            "Brief",
            "--daily",
            "09:00",
            "--prompt",
            "Check status",
        ],
        vec![
            "automation",
            "update",
            &id_text,
            "--name",
            "New",
            "--weekly",
            "mon,fri:08:30",
        ],
        vec!["page", "get", &id_text, "--out", "-"],
        vec!["page", "download", &id_text],
        vec!["page", "list", "--bot", "Scout", "--json"],
        vec!["page", "show", &id_text, "--json"],
        vec!["notification", "list", "--json"],
        vec!["notification", "mute", "--space"],
        vec!["notification", "unmute", "--bot", "Scout"],
        vec!["provider", "update", "OpenAI", "--api-key-stdin"],
        vec!["provider", "set-key", &id_text],
        vec!["provider", "edit", "OpenAI", "--rotate-key"],
        vec!["skill", "show", "weekly", "--script", "run.sh", "--json"],
        vec!["skill", "update", "weekly", "--description", "New desc"],
        vec!["computer", "rename", "Workstation", "Main"],
        vec!["computer", "admin", "list", "--json"],
        vec!["computer", "admin", "stop", &id_text],
        vec!["mcp", "tools", "github", "--json"],
        vec!["mcp", "connect", "github", "--token-stdin"],
        vec!["session", "revoke-others"],
        vec!["device", "deny", "ABCD-1234"],
        vec!["operator", "system", "--json"],
        vec!["operator", "catalog", "--json"],
        vec![
            "operator", "provider", "preview", "--vendor", "openai", "--json",
        ],
        vec![
            "operator", "provider", "edit", &id_text, "--name", "Primary",
        ],
        vec!["operator", "provider", "test", &id_text, "--json"],
        vec!["operator", "provider", "enable", &id_text],
        vec!["operator", "provider", "disable", &id_text],
        vec!["control", "decline", &id_text],
        vec![
            "control",
            "decline",
            &id_text,
            "--request",
            &id_text,
            "--json",
        ],
        vec!["account", "passkeys", "list", "--json"],
        vec!["account", "passkeys", "rename", "cred-1", "YubiKey"],
        vec!["account", "passkeys", "remove", "cred-1", "--yes"],
        vec![
            "bot",
            "set",
            "Scout",
            "--response-mode",
            "all",
            "--picture",
            "gummy:amber",
        ],
        vec![
            "approval",
            "allow",
            &id_text,
            "--to",
            "a@b.com",
            "--subject",
            "Hi",
            "--body",
            "Hello",
        ],
        vec!["digest"],
        vec!["digest", "show", "--locale", "en", "--json"],
        vec!["digest", "ack", "--up-to-seq", "42"],
        vec![
            "login",
            "--url",
            "https://example.com",
            "--email-code",
            "--name",
            "ada@example.com",
        ],
        vec![
            "signup",
            "--url",
            "https://example.com",
            "--email",
            "ada@example.com",
            "--name",
            "Ada",
        ],
        // Positional or --file dual-mode on canvas/upload/import.
        vec!["group", "canvas", "write", &id_text, "notes.md"],
        vec!["group", "canvas", "write", &id_text, "--file", "notes.md"],
        vec!["board", "canvas", "write", &id_text, "notes.md"],
        vec!["board", "canvas", "write", &id_text, "--file", "notes.md"],
        vec!["board", "library", "upload", &id_text, "spec.pdf"],
        vec!["board", "library", "upload", &id_text, "--file", "spec.pdf"],
        // Unified invitation create + space invite.
        vec![
            "invitation",
            "create",
            "--board",
            &id_text,
            "--label",
            "Guests",
        ],
        vec![
            "space", "invite", "--group", &id_text, "--for", "Team", "--json",
        ],
        // Converged canonical paths (PR 2) alongside retained hidden aliases.
        vec!["deployment", "db", "verify"],
        vec![
            "deployment",
            "downloads",
            "sync",
            "--dir",
            "/tmp/installers",
        ],
        vec![
            "deployment",
            "migrate-db",
            "--data",
            "/tmp/home",
            "--dry-run",
        ],
        vec!["deployment", "migrate-schema", "--expand"],
        vec!["account", "password"],
        vec!["account", "password", "reset", "--email", "ada@example.com"],
        vec!["account", "email", "verify"],
        vec!["account", "email", "change", "new@example.com"],
        vec!["account", "authenticator", "setup"],
        vec!["account", "session", "list", "--json"],
        vec!["account", "session", "revoke-others"],
        vec!["account", "redeem", "https://example.com/invite/abc"],
        vec!["operator", "accept", "https://example.com/invite/abc"],
        vec!["approval", "rule", "list"],
        vec!["rule", "list"],
        vec!["computer", "control", "decline", &id_text],
        vec![
            "computer",
            "control",
            "decline",
            &id_text,
            "--request",
            &id_text,
            "--json",
        ],
        vec!["board", "grant", "revoke", &id_text, "--everyone"],
        vec!["board", "revoke", &id_text, "--everyone"],
    ] {
        let result = Cli::try_parse_from(std::iter::once("neha").chain(argv.iter().copied()));
        assert!(
            result.is_ok(),
            "failed to parse {argv:?}: {:?}",
            result.err()
        );
    }

    // Passing both positional FILE and --file is refused.
    for conflict in [
        vec![
            "group", "canvas", "write", &id_text, "a.md", "--file", "b.md",
        ],
        vec![
            "board", "canvas", "write", &id_text, "a.md", "--file", "b.md",
        ],
        vec![
            "board", "library", "upload", &id_text, "a.pdf", "--file", "b.pdf",
        ],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("neha").chain(conflict.iter().copied())).is_err(),
            "expected conflict for {conflict:?}"
        );
    }

    // Retired legacy commands and aliases are gone from the parser.
    let cmd = Cli::command();
    let bot = cmd.find_subcommand("bot").unwrap();
    for removed in ["grant", "revoke", "full-access"] {
        assert!(
            bot.find_subcommand(removed).is_none(),
            "`neha bot {removed}` is removed"
        );
    }
    let primary = bot.find_subcommand("primary").unwrap();
    assert!(
        primary.find_subcommand("set").is_none(),
        "`neha bot primary set` is removed"
    );
    let pref = cmd.find_subcommand("preference").unwrap();
    assert!(
        pref.find_subcommand("review-model").is_none(),
        "`neha preference review-model` is removed"
    );
    assert!(
        cmd.find_subcommand("standing-work").is_none(),
        "`neha standing-work` alias is removed"
    );
    assert!(
        cmd.find_subcommand("takeover").is_none(),
        "`neha takeover` is removed in favor of `neha computer control`"
    );

    // Converged legacy top-level commands stay parseable as hidden aliases.
    for hidden in [
        "db",
        "downloads",
        "migrate-db",
        "migrate-schema",
        "password",
        "email",
        "authenticator",
        "session",
        "rule",
        "control",
    ] {
        let sub = cmd
            .find_subcommand(hidden)
            .unwrap_or_else(|| panic!("hidden alias `neha {hidden}` must stay parseable"));
        assert!(sub.is_hide_set(), "`neha {hidden}` must be hidden");
    }

    // Converged nested aliases stay hidden while canonical peers stay visible.
    assert!(
        cmd.find_subcommand("operator")
            .unwrap()
            .find_subcommand("accept")
            .unwrap()
            .is_hide_set(),
        "`neha operator accept` must be hidden in favor of `neha account redeem`"
    );
    assert!(
        cmd.find_subcommand("space")
            .unwrap()
            .find_subcommand("invite")
            .unwrap()
            .is_hide_set(),
        "`neha space invite` must be hidden in favor of `neha invitation create`"
    );
    let provider_update = cmd
        .find_subcommand("provider")
        .unwrap()
        .find_subcommand("update")
        .unwrap();
    assert!(
        provider_update.is_hide_set(),
        "`neha provider update` must be hidden in favor of `neha provider edit`"
    );
    assert!(
        provider_update.get_visible_aliases().next().is_none(),
        "`neha provider set-key` alias must stay hidden"
    );
    assert!(
        cmd.find_subcommand("board")
            .unwrap()
            .find_subcommand("revoke")
            .unwrap()
            .is_hide_set(),
        "`neha board revoke` must be hidden in favor of `neha board grant revoke`"
    );

    // `neha account email change` must never inherit the legacy raw `--password` flag.
    assert!(
        Cli::try_parse_from([
            "neha",
            "account",
            "email",
            "change",
            "new@example.com",
            "--password",
            "secret",
        ])
        .is_err(),
        "`neha account email change` must reject raw --password flags"
    );
}
