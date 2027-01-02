//! Model selection and thinking CLI flows.

use super::*;
use std::path::Path;

use neha::id::Id;

/// One Model list row a fake Space answers with.
fn model_view(
    model: Id,
    provider: Id,
    name: &str,
    is_default: bool,
    enabled: Option<bool>,
) -> serde_json::Value {
    serde_json::json!({
        "id": model,
        "provider": provider,
        "name": name,
        "context_limit": 64000,
        "max_output": 8000,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "thinking": null,
        "thinking_levels": [],
        "overrides": enabled.map(|enabled| serde_json::json!({"enabled": enabled})),
        "scope": "space",
        "is_default": is_default,
    })
}

/// One Model as a Provider write answer lists it.
fn recorded_model(model: Id, name: &str) -> serde_json::Value {
    serde_json::json!({
        "id": model,
        "name": name,
        "context_limit": 64000,
        "max_output": 8000,
        "reads_images": false,
        "thinks": false,
        "tools": true,
        "thinking": null,
        "thinking_levels": [],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn model_default_listing_and_bot_resets_print_the_recorded_choice() {
    use neha::surface::{BotUpdate, CommandCall};

    let owner = Id::new();
    let provider = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let alpha = Id::new();
    let beta = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ModelList => Ok(json!([
            model_view(alpha, provider, "alpha", true, None),
            model_view(beta, provider, "beta", false, Some(false)),
        ])),
        CommandCall::SpaceSettings => Ok(json!({
            "welcome_bot": true,
            "automations_paused": false,
            "allow_personal_providers": true,
            "default_thinking": "medium",
            "default_thinking_preference": null,
            "hosted": false,
            "your_spaces_url": null,
            "space_name": null,
        })),
        CommandCall::ModelDefault { model } if model == beta => Ok(json!({
            "provider": provider,
            "models": [recorded_model(alpha, "alpha"), recorded_model(beta, "beta")],
            "default_model": beta,
        })),
        CommandCall::ModelDefault { model } => Err((
            neha::error::ErrorCode::NotFound,
            format!("no such Model {model}"),
        )),
        CommandCall::BotUpdate(update) if update.bot == bot => {
            if update.reset_model && update.model.is_some() {
                return Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "a Bot update resets or chooses its Model, not both".to_owned(),
                ));
            }
            assert!(
                update.model.is_none()
                    && update.thinking.is_none()
                    && update.instructions.is_none()
                    && update.description.is_none(),
                "a reset changes only the reset flags: {update:?}"
            );
            Ok(json!({
                "id": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
                "model": null,
                "thinking": null,
                "user": owner,
            }))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let listed = run(&home, &credential, &["model", "list"]);
    assert!(
        listed.contains(&format!("Default Model: {alpha} (alpha)")),
        "{listed}"
    );
    let alpha_row = model_row(&listed, "alpha");
    assert!(alpha_row.ends_with("  default"), "{alpha_row}");
    let beta_row = model_row(&listed, "beta");
    assert!(beta_row.contains("  disabled"), "{beta_row}");
    assert!(
        !beta_row.contains("custom"),
        "a pause is not a custom override: {beta_row}"
    );

    // The default command sends the resolved Model and prints its name.
    let changed = run(&home, &credential, &["model", "default", "beta"]);
    assert_eq!(
        changed.trim(),
        format!("The default Model is now {beta} (beta).")
    );

    // A Model name the Space does not offer is refused before any command is
    // sent; a Model identifier the Space does not hold keeps its own answer.
    let unknown_name = cli(&home, &credential, &["model", "default", "ghost"]);
    assert!(!unknown_name.status.success());
    assert!(
        String::from_utf8_lossy(&unknown_name.stderr).contains("no Model is named"),
        "{}",
        String::from_utf8_lossy(&unknown_name.stderr)
    );
    let missing = neha::id::Id::new();
    let refused = cli(
        &home,
        &credential,
        &["model", "default", &missing.to_string()],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("no such Model"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // Each reset restores one Space default and prints what changed.
    let reset = run(
        &home,
        &credential,
        &[
            "bot",
            "set",
            &bot.to_string(),
            "--reset-model",
            "--reset-thinking",
        ],
    );
    assert!(reset.contains("Updated Bot "), "{reset}");
    assert!(reset.contains("  model: Space default"), "{reset}");
    assert!(reset.contains("  thinking: Space default"), "{reset}");

    // A reset and a choice at once is refused locally.
    let refused = cli(
        &home,
        &credential,
        &[
            "bot",
            "set",
            &bot.to_string(),
            "--model",
            &alpha.to_string(),
            "--reset-model",
        ],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("resets or chooses its Model"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let empty = cli(&home, &credential, &["bot", "set", &bot.to_string()]);
    assert!(!empty.status.success());
    assert!(
        String::from_utf8_lossy(&empty.stderr).contains("--reset-model"),
        "{}",
        String::from_utf8_lossy(&empty.stderr)
    );

    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::ModelDefault { model } if *model == beta
        )),
        "the named Model is sent: {commands:?}"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, CommandCall::ModelDefault { .. }))
            .count(),
        2,
        "the unknown name never reached the Space, and the missing id did: {commands:?}"
    );
    let resets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::BotUpdate(BotUpdate {
                reset_model,
                reset_thinking,
                ..
            }) => Some((*reset_model, *reset_thinking)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(resets, vec![(true, true), (true, false)], "{commands:?}");
    drop(commands);
    space.abort();
}

/// Returns the `model list` row for one exact Model name.
fn model_row<'a>(listing: &'a str, name: &str) -> &'a str {
    listing
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some(name))
        .unwrap_or_else(|| panic!("`{listing}` has no Model row for {name:?}"))
}

/// One unsaved Model as a catalog or Provider preview reports it.
#[allow(clippy::too_many_arguments)]
fn preview_model(
    name: &str,
    display_name: &str,
    context_limit: u32,
    max_output: u32,
    reads_images: bool,
    thinks: bool,
    tools: bool,
    thinking: Option<serde_json::Value>,
    source: Option<serde_json::Value>,
    status: Option<&str>,
) -> serde_json::Value {
    let mut model = json!({
        "name": name,
        "context_limit": context_limit,
        "max_output": max_output,
        "reads_images": reads_images,
        "thinks": thinks,
        "tools": tools,
        "thinking": thinking,
        "thinking_levels": [],
        "source": source,
        "display_name": display_name,
    });
    if let Some(status) = status {
        model["status"] = json!(status);
    }
    model
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_and_provider_previews_render_resolved_models() {
    use neha::surface::{CommandCall, ProviderProtocol};

    let preview_models = move || {
        json!([
            preview_model(
                "catalog-tool",
                "Catalog Tool",
                1000,
                100,
                true,
                true,
                true,
                Some(json!({"levels": [{"level": "high", "api": "high"}]})),
                Some(json!({"kind": "catalog", "vendor": "fake", "model": "catalog-tool"})),
                None,
            ),
            preview_model(
                "catalog-plain",
                "Catalog Plain",
                1500,
                150,
                false,
                false,
                false,
                None,
                Some(json!({"kind": "catalog", "vendor": "fake", "model": "catalog-plain"})),
                Some("deprecated"),
            ),
        ])
    };
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::CatalogShow { vendor, protocol } => {
            assert_eq!(vendor, "fake");
            assert_eq!(protocol, Some(ProviderProtocol::OpenAiResponses));
            Ok(json!({
                "vendor": "fake",
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9/v1",
                "models": preview_models(),
                "default_model": "catalog-tool",
            }))
        }
        CommandCall::ProviderPreview(preview) if !preview.discover => {
            assert_eq!(preview.vendor, None);
            assert_eq!(preview.base_url, "http://127.0.0.1:8/v1");
            assert_eq!(preview.protocol, Some(ProviderProtocol::ChatCompletions));
            assert_eq!(preview.metadata_vendor.as_deref(), Some("fake"));
            assert!(!preview.discover);
            assert!(preview.api_key.is_none());
            assert_eq!(
                preview
                    .models
                    .iter()
                    .map(|model| model.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["catalog-tool", "catalog-plain"]
            );
            Ok(json!({
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:8/v1",
                "metadata_vendor": "fake",
                "discovery_mode": "named",
                "models": preview_models(),
                "default_model": "catalog-tool",
            }))
        }
        CommandCall::ProviderPreview(preview) => {
            assert_eq!(preview.vendor, None);
            assert_eq!(preview.base_url, "http://127.0.0.1:5/v1");
            assert_eq!(preview.protocol, Some(ProviderProtocol::ChatCompletions));
            assert!(preview.discover);
            assert!(preview.models.is_empty());
            assert_eq!(preview.api_key.as_deref(), Some("sk-test"));
            Ok(json!({
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:5/v1",
                "metadata_vendor": null,
                "discovery_mode": "discover",
                "models": [preview_model(
                    "discovered",
                    "discovered",
                    128000,
                    8192,
                    false,
                    false,
                    true,
                    None,
                    Some(json!({"kind": "discovered"})),
                    None,
                )],
                "default_model": "discovered",
            }))
        }
        CommandCall::CatalogRefresh => Ok(json!({
            "status": {
                "source": "fake",
                "builtin": false,
                "etag": null,
                "fetched_at": 1,
                "checked_at": 1,
                "age_seconds": 0,
                "stale": false,
                "provider_count": 2,
                "model_count": 3,
                "cache_path": "/tmp/catalog.json",
            },
            "changed": true,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let shown = run(
        &home,
        &credential,
        &["catalog", "show", "fake", "--protocol", "openai-responses"],
    );
    assert!(shown.contains("Catalog fake"), "{shown}");
    assert!(shown.contains("Protocol: chat_completions"), "{shown}");
    assert!(shown.contains("Base URL: http://127.0.0.1:9/v1"), "{shown}");
    assert!(shown.contains("Default Model: catalog-tool"), "{shown}");
    let tool = shown
        .lines()
        .find(|line| line.trim_start().starts_with("catalog-tool  "))
        .unwrap_or_else(|| panic!("the catalog preview lists catalog-tool:\n{shown}"));
    assert!(tool.contains("context 1000  max output 100"), "{tool}");
    assert!(tool.contains("source catalog"), "{tool}");
    assert!(tool.contains("display_name Catalog Tool"), "{tool}");
    assert!(tool.contains("  default"), "{tool}");
    assert!(
        shown
            .lines()
            .any(|line| line.contains("catalog-plain") && line.contains("deprecated")),
        "{shown}"
    );

    let preview = run(
        &home,
        &credential,
        &[
            "provider",
            "preview",
            "--base-url",
            "http://127.0.0.1:8/v1",
            "--metadata-vendor",
            "fake",
            "--model",
            "catalog-tool",
            "--model",
            "catalog-plain",
            "--default-thinking",
            "max",
        ],
    );
    assert!(preview.contains("Metadata vendor: fake"), "{preview}");
    assert!(preview.contains("Discovery: named"), "{preview}");
    assert!(
        preview.contains("Default thinking: max (runs at high)"),
        "{preview}"
    );
    assert!(
        preview.contains("context 1000  max output 100"),
        "{preview}"
    );
    assert!(preview.contains("display_name Catalog Tool"), "{preview}");
    assert!(preview.contains("No Provider was connected."), "{preview}");

    let discovered_preview = run(
        &home,
        &credential,
        &[
            "provider",
            "preview",
            "--base-url",
            "http://127.0.0.1:5/v1",
            "--discover",
            "--default-thinking",
            "low",
        ],
    );
    assert!(
        discovered_preview.contains("Discovery: discover"),
        "{discovered_preview}"
    );
    assert!(
        discovered_preview.contains("discovered"),
        "{discovered_preview}"
    );
    assert!(
        discovered_preview.contains("source discovered"),
        "{discovered_preview}"
    );
    assert!(
        discovered_preview.contains("Default thinking: low (runs at none)"),
        "{discovered_preview}"
    );
    assert!(
        discovered_preview.contains("No Provider was connected."),
        "{discovered_preview}"
    );

    let refreshed = run(&home, &credential, &["catalog", "refresh"]);
    assert_eq!(
        refreshed.trim(),
        "Catalog refreshed: 2 Providers, 3 Models (changed: true)."
    );

    let commands = commands.lock().unwrap();
    assert_eq!(commands.len(), 4, "{commands:?}");
    assert!(matches!(commands[0], CommandCall::CatalogShow { .. }));
    assert!(matches!(
        &commands[1],
        CommandCall::ProviderPreview(preview) if !preview.discover
    ));
    assert!(matches!(
        &commands[2],
        CommandCall::ProviderPreview(preview) if preview.discover
    ));
    assert!(matches!(commands[3], CommandCall::CatalogRefresh));
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn model_list_set_reset_and_default_handle_sparse_edits() {
    use neha::surface::{
        CommandCall, ModelOverrideField, ModelOverrides, ProviderProtocol, Thinking, ThinkingApi,
        ThinkingLevel, ThinkingOption, ThinkingOverride,
    };

    let provider = Id::new();
    let other_provider = Id::new();
    let catalog_tool = Id::new();
    let catalog_plain = Id::new();
    let custom_model = Id::new();
    let dup_a = Id::new();
    let dup_b = Id::new();
    let discovered = Id::new();
    let listed_models = move || {
        let mut tool = model_view(catalog_tool, provider, "catalog-tool", true, None);
        tool["context_limit"] = json!(1000);
        tool["max_output"] = json!(100);
        tool["reads_images"] = json!(true);
        tool["thinks"] = json!(true);
        tool["tools"] = json!(true);
        tool["thinking"] = json!({"levels": [{"level": "high", "api": "high"}]});
        tool["source"] = json!({"kind": "catalog", "vendor": "fake", "model": "catalog-tool"});
        tool["display_name"] = json!("Catalog Tool");
        let mut plain = model_view(catalog_plain, provider, "catalog-plain", false, None);
        plain["context_limit"] = json!(1500);
        plain["max_output"] = json!(150);
        plain["reads_images"] = json!(false);
        plain["thinks"] = json!(false);
        plain["tools"] = json!(false);
        plain["source"] = json!({"kind": "catalog", "vendor": "fake", "model": "catalog-plain"});
        plain["display_name"] = json!("Catalog Plain");
        plain["status"] = json!("deprecated");
        let mut custom = model_view(custom_model, provider, "custom-model", false, None);
        custom["overrides"] = json!({"context_limit": 4321});
        let mut discovered_model =
            model_view(discovered, other_provider, "discovered", false, None);
        discovered_model["context_limit"] = json!(128000);
        discovered_model["max_output"] = json!(8192);
        discovered_model["source"] = json!({"kind": "discovered"});
        json!([
            tool,
            plain,
            custom,
            model_view(dup_a, other_provider, "shared", false, None),
            model_view(dup_b, other_provider, "shared", false, None),
            discovered_model,
        ])
    };
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ModelList => Ok(listed_models()),
        CommandCall::ProviderList => Ok(json!([provider_view(provider, "chat_completions")])),
        CommandCall::SpaceSettings => Ok(json!({
            "welcome_bot": true,
            "automations_paused": false,
            "allow_personal_providers": true,
            "default_thinking": "medium",
            "default_thinking_preference": null,
            "hosted": false,
            "your_spaces_url": null,
            "space_name": null,
        })),
        CommandCall::ProviderAdd(add) if add.discover => {
            assert_eq!(add.base_url, "http://127.0.0.1:7/v1");
            assert_eq!(add.protocol, ProviderProtocol::ChatCompletions);
            assert!(add.declarations.is_empty());
            assert_eq!(add.selected_models, vec!["discovered"]);
            assert_eq!(add.api_key, "sk-test");
            Ok(json!({
                "provider": other_provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:7/v1",
                "models": [recorded_model(discovered, "discovered")],
                "default_model": null,
                "scope": "space",
            }))
        }
        CommandCall::ModelSet(set) if set.model == catalog_tool => {
            if let Some(limit) = set.overrides.context_limit {
                assert_eq!(limit, 4321);
                assert_eq!(
                    set.overrides,
                    ModelOverrides {
                        context_limit: Some(4321),
                        ..Default::default()
                    }
                );
            } else if let Some(ThinkingOverride::Mapping(mapping)) = &set.overrides.thinking {
                let expected = Thinking {
                    levels: vec![
                        ThinkingOption {
                            level: ThinkingLevel::Low,
                            api: Some(ThinkingApi::Text("minimal".to_owned())),
                        },
                        ThinkingOption {
                            level: ThinkingLevel::High,
                            api: Some(ThinkingApi::Text("xhigh".to_owned())),
                        },
                    ],
                };
                assert_eq!(mapping, &expected);
                assert_eq!(
                    set.overrides,
                    ModelOverrides {
                        thinking: Some(ThinkingOverride::Mapping(expected)),
                        ..Default::default()
                    }
                );
            } else {
                assert_eq!(
                    set.overrides,
                    ModelOverrides {
                        thinking: Some(ThinkingOverride::Disabled),
                        ..Default::default()
                    }
                );
            }
            Ok(models_updated_result(
                provider,
                &[(catalog_tool, "catalog-tool")],
            ))
        }
        CommandCall::ModelReset { model, fields } if model == catalog_tool => {
            assert!(
                fields.is_empty()
                    || fields == vec![ModelOverrideField::ContextLimit]
                    || fields == vec![ModelOverrideField::Thinking],
                "unexpected ModelReset fields: {fields:?}"
            );
            Ok(models_updated_result(provider, &[(model, "catalog-tool")]))
        }
        CommandCall::ModelDefault { model } if model == catalog_tool => Ok(json!({
            "provider": provider,
            "models": [recorded_model(catalog_tool, "catalog-tool")],
            "default_model": catalog_tool,
        })),
        CommandCall::ModelDefault { model } if model == dup_a => Ok(json!({
            "provider": other_provider,
            "models": [recorded_model(dup_a, "shared")],
            "default_model": dup_a,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let listed = run(&home, &credential, &["model", "list"]);
    assert!(
        listed.contains(&format!("Default Model: {catalog_tool} (catalog-tool)")),
        "{listed}"
    );
    let tool = model_row(&listed, "catalog-tool");
    assert!(tool.contains("context 1000  max output 100"), "{tool}");
    assert!(tool.contains("images"), "{tool}");
    assert!(tool.contains("thinks (high=high)"), "{tool}");
    assert!(tool.contains("tools"), "{tool}");
    assert!(tool.contains("source catalog"), "{tool}");
    assert!(tool.contains("display_name Catalog Tool"), "{tool}");
    assert!(tool.contains("  default"), "{tool}");
    assert!(!tool.contains("custom"), "{tool}");
    let plain = model_row(&listed, "catalog-plain");
    assert!(plain.contains("deprecated"), "{plain}");
    assert!(
        plain.contains("no images") && plain.contains("no tools") && plain.contains("no thinking"),
        "{plain}"
    );
    let custom_row = model_row(&listed, "custom-model");
    assert!(custom_row.ends_with("  custom"), "{custom_row}");

    let empty = cli(&home, &credential, &["model", "set", "catalog-tool"]);
    assert!(!empty.status.success());
    assert!(
        String::from_utf8_lossy(&empty.stderr).contains("at least one field"),
        "{}",
        String::from_utf8_lossy(&empty.stderr)
    );
    for arguments in [
        vec!["model", "set", "catalog-tool", "--context-limit", "4321"],
        vec![
            "model",
            "set",
            "catalog-tool",
            "--level",
            "low=minimal",
            "--level",
            "high=xhigh",
        ],
        vec!["model", "set", "catalog-tool", "--no-thinking"],
        vec!["model", "reset", "catalog-tool", "--field", "context_limit"],
        vec!["model", "reset", "catalog-tool", "--field", "thinking"],
        vec!["model", "reset", "catalog-tool"],
    ] {
        let updated = run(&home, &credential, &arguments);
        assert_eq!(
            updated.trim(),
            format!("Updated Model {catalog_tool} (catalog-tool)."),
            "{arguments:?}"
        );
    }

    let default = run(&home, &credential, &["model", "default", "catalog-tool"]);
    assert_eq!(
        default.trim(),
        format!("The default Model is now {catalog_tool} (catalog-tool).")
    );
    let ambiguous = cli(&home, &credential, &["model", "default", "shared"]);
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(stderr.contains("ambiguous"), "{stderr}");
    assert!(stderr.contains(&dup_a.to_string()), "{stderr}");
    assert!(stderr.contains(&dup_b.to_string()), "{stderr}");
    let default = run(
        &home,
        &credential,
        &["model", "default", &dup_a.to_string()],
    );
    assert_eq!(
        default.trim(),
        format!("The default Model is now {dup_a} (shared).")
    );

    let added = run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:7/v1",
            "--discover",
            "--select",
            "discovered",
        ],
    );
    assert!(
        added.contains(&format!(
            "Connected Provider {other_provider} to http://127.0.0.1:7/v1."
        )),
        "{added}"
    );
    assert!(added.contains("  Model discovered"), "{added}");
    let listed = run(&home, &credential, &["model", "list"]);
    let discovered_row = model_row(&listed, "discovered");
    assert!(
        discovered_row.contains("context 128000  max output 8192"),
        "{discovered_row}"
    );
    assert!(
        discovered_row.contains("source discovered"),
        "{discovered_row}"
    );
    assert!(!discovered_row.contains("custom"), "{discovered_row}");

    let commands = commands.lock().unwrap();
    let sets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelSet(set) => Some(set),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sets.len(), 3, "{commands:?}");
    assert_eq!(
        sets[0].overrides,
        ModelOverrides {
            context_limit: Some(4321),
            ..Default::default()
        }
    );
    assert_eq!(
        sets[1].overrides,
        ModelOverrides {
            thinking: Some(ThinkingOverride::Mapping(Thinking {
                levels: vec![
                    ThinkingOption {
                        level: ThinkingLevel::Low,
                        api: Some(ThinkingApi::Text("minimal".to_owned())),
                    },
                    ThinkingOption {
                        level: ThinkingLevel::High,
                        api: Some(ThinkingApi::Text("xhigh".to_owned())),
                    },
                ],
            })),
            ..Default::default()
        }
    );
    assert_eq!(
        sets[2].overrides,
        ModelOverrides {
            thinking: Some(ThinkingOverride::Disabled),
            ..Default::default()
        }
    );
    let resets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelReset { model, fields } => Some((*model, fields.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        resets,
        vec![
            (catalog_tool, vec![ModelOverrideField::ContextLimit]),
            (catalog_tool, vec![ModelOverrideField::Thinking]),
            (catalog_tool, Vec::new()),
        ]
    );
    let defaults = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelDefault { model } => Some(*model),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(defaults, vec![catalog_tool, dup_a], "{commands:?}");
    let adds = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ProviderAdd(add) => Some(add),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(adds.len(), 1, "{commands:?}");
    assert!(adds[0].discover);
    assert_eq!(adds[0].selected_models, vec!["discovered"]);
    drop(commands);
    space.abort();
}

/// One Provider as `ProviderList` reports it.
fn provider_view(provider: Id, protocol: &str) -> serde_json::Value {
    json!({
        "id": provider,
        "protocol": protocol,
        "base_url": "http://127.0.0.1:9/v1",
        "scope": "space",
    })
}

/// One Model row with its recorded thinking mapping and metadata source.
fn thinking_model_view(
    model: Id,
    provider: Id,
    name: &str,
    thinking: Option<serde_json::Value>,
    source: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut view = model_view(model, provider, name, false, None);
    view["thinking"] = thinking.unwrap_or(serde_json::Value::Null);
    if let Some(source) = source {
        view["source"] = source;
    }
    view
}

/// A `ModelSet` or `ModelReset` answer carrying the named Models.
fn models_updated_result(provider: Id, models: &[(Id, &str)]) -> serde_json::Value {
    json!({
        "provider": provider,
        "models": models
            .iter()
            .map(|(model, name)| recorded_model(*model, name))
            .collect::<Vec<_>>(),
        "default_model": null,
    })
}

/// Runs the CLI with `input` on stdin and returns the finished output.
fn run_with_stdin(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    input: &str,
) -> std::process::Output {
    use std::io::Write as _;
    use std::process::Stdio;

    let mut command = super::cli_command(home, credential);
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("neha runs");
    {
        let mut stdin = child.stdin.take().expect("neha stdin");
        stdin.write_all(input.as_bytes()).expect("write the key");
    }
    child.wait_with_output().expect("neha exits")
}

#[tokio::test(flavor = "multi_thread")]
async fn model_thinking_set_converts_api_values_for_the_providers_protocol() {
    use neha::surface::{
        CommandCall, ModelOverrides, Thinking, ThinkingApi, ThinkingLevel, ThinkingOption,
        ThinkingOverride,
    };

    let provider_chat = Id::new();
    let provider_anthropic = Id::new();
    let low_model = Id::new();
    let high_model = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ModelList => Ok(json!([
            thinking_model_view(
                low_model,
                provider_chat,
                "manual-low",
                Some(json!({"levels": [{"level": "high", "api": "high"}]})),
                Some(json!({"kind": "legacy"})),
            ),
            thinking_model_view(
                high_model,
                provider_anthropic,
                "manual-high",
                Some(json!({"levels": [{"level": "high", "api": "high"}]})),
                Some(json!({"kind": "legacy"})),
            ),
        ])),
        CommandCall::ProviderList => Ok(json!([
            provider_view(provider_chat, "chat_completions"),
            provider_view(provider_anthropic, "anthropic_messages"),
        ])),
        CommandCall::ModelSet(set) => {
            let (provider, name) = if set.model == low_model {
                (provider_chat, "manual-low")
            } else if set.model == high_model {
                (provider_anthropic, "manual-high")
            } else {
                return Err((
                    neha::error::ErrorCode::NotFound,
                    "the fake Space expected an edited Model".to_owned(),
                ));
            };
            Ok(models_updated_result(provider, &[(set.model, name)]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let low = run(
        &home,
        &credential,
        &[
            "model",
            "thinking",
            "set",
            "manual-low",
            "--level",
            "low=minimal",
        ],
    );
    assert!(
        low.contains("The thinking levels of manual-low are updated"),
        "{low}"
    );
    let high = run(
        &home,
        &credential,
        &[
            "model",
            "thinking",
            "set",
            "manual-high",
            "--level",
            "high=4096",
        ],
    );
    assert!(
        high.contains("The thinking levels of manual-high are updated"),
        "{high}"
    );

    let commands = commands.lock().unwrap();
    let sets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelSet(set) => Some(set),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sets.len(), 2, "{commands:?}");
    assert_eq!(sets[0].model, low_model);
    assert_eq!(
        sets[0].overrides,
        ModelOverrides {
            thinking: Some(ThinkingOverride::Mapping(Thinking {
                levels: vec![ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Text("minimal".to_owned())),
                }],
            })),
            ..Default::default()
        }
    );
    assert_eq!(sets[1].model, high_model);
    assert_eq!(
        sets[1].overrides,
        ModelOverrides {
            thinking: Some(ThinkingOverride::Mapping(Thinking {
                levels: vec![ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Tokens(4096)),
                }],
            })),
            ..Default::default()
        }
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn model_thinking_reset_restores_catalog_and_manual_models_by_protocol() {
    use neha::surface::{
        CommandCall, ModelOverrideField, ModelOverrides, ProviderProtocol, Thinking,
        ThinkingOverride,
    };

    let provider_chat = Id::new();
    let provider_anthropic = Id::new();
    let catalog_model = Id::new();
    let mapped_model = Id::new();
    let unmapped_model = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ModelList => Ok(json!([
            thinking_model_view(
                catalog_model,
                provider_chat,
                "catalog-model",
                Some(json!({"levels": [{"level": "high", "api": "high"}]})),
                Some(json!({"kind": "catalog", "vendor": "openai", "model": "gpt"})),
            ),
            thinking_model_view(
                mapped_model,
                provider_anthropic,
                "manual-mapped",
                Some(json!({"levels": [{"level": "high", "api": "xhigh"}]})),
                Some(json!({"kind": "legacy"})),
            ),
            thinking_model_view(
                unmapped_model,
                provider_chat,
                "manual-unmapped",
                None,
                Some(json!({"kind": "legacy"})),
            ),
        ])),
        CommandCall::ProviderList => Ok(json!([
            provider_view(provider_chat, "chat_completions"),
            provider_view(provider_anthropic, "anthropic_messages"),
        ])),
        CommandCall::ModelSet(set) => {
            let (provider, name) = if set.model == mapped_model {
                (provider_anthropic, "manual-mapped")
            } else {
                return Err((
                    neha::error::ErrorCode::NotFound,
                    "the fake Space expected the manual mapped Model".to_owned(),
                ));
            };
            Ok(models_updated_result(provider, &[(set.model, name)]))
        }
        CommandCall::ModelReset { model, .. } => {
            let (provider, name) = if model == catalog_model {
                (provider_chat, "catalog-model")
            } else if model == unmapped_model {
                (provider_chat, "manual-unmapped")
            } else {
                return Err((
                    neha::error::ErrorCode::NotFound,
                    "the fake Space expected a catalog or unmapped Model".to_owned(),
                ));
            };
            Ok(models_updated_result(provider, &[(model, name)]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    for model in ["catalog-model", "manual-mapped", "manual-unmapped"] {
        let output = run(&home, &credential, &["model", "thinking", "reset", model]);
        assert!(
            output.contains(&format!("The thinking levels of {model} are updated")),
            "{output}"
        );
    }

    let commands = commands.lock().unwrap();
    let resets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelReset { model, fields } => Some((*model, fields.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(resets.len(), 2, "{commands:?}");
    assert!(resets.contains(&(catalog_model, vec![ModelOverrideField::Thinking])));
    assert!(resets.contains(&(unmapped_model, vec![ModelOverrideField::Thinking])));
    let sets = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::ModelSet(set) => Some(set),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sets.len(), 1, "{commands:?}");
    assert_eq!(sets[0].model, mapped_model);
    assert_eq!(
        sets[0].overrides,
        ModelOverrides {
            thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(
                ProviderProtocol::AnthropicMessages,
            ))),
            ..Default::default()
        }
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_update_reads_the_key_from_stdin_and_sends_one_edit() {
    use neha::surface::CommandCall;

    let provider = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProviderEdit(edit) if edit.provider == provider => {
            Ok(json!({"provider": provider, "scope": "space"}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let provider_text = provider.to_string();

    let output = run_with_stdin(
        &home,
        &credential,
        &["provider", "update", &provider_text, "--api-key-stdin"],
        "sk-new-key\n",
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("Updated API key for Provider {provider}.")),
        "{stdout}"
    );

    let commands = commands.lock().unwrap();
    assert_eq!(commands.len(), 1, "{commands:?}");
    let CommandCall::ProviderEdit(edit) = &commands[0] else {
        panic!("expected one ProviderEdit, got {:?}", commands[0]);
    };
    assert_eq!(edit.provider, provider);
    assert_eq!(edit.api_key.as_deref(), Some("sk-new-key"));
    assert!(
        edit.name.is_none()
            && edit.enabled.is_none()
            && edit.base_url.is_none()
            && edit.protocol.is_none()
            && edit.metadata_vendor.is_none()
            && edit.add_models.is_empty()
            && edit.remove_models.is_empty(),
        "a key-only update changes nothing else: {edit:?}"
    );
    drop(commands);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_edit_combines_model_and_key_changes_into_two_edits() {
    use neha::surface::CommandCall;

    let provider = Id::new();
    let added = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ProviderEdit(edit) if edit.provider == provider && edit.api_key.is_none() => {
            Ok(json!({
                "provider": provider,
                "scope": "space",
                "models": [recorded_model(added, "new-model")],
                "default_model": null,
            }))
        }
        CommandCall::ProviderEdit(edit) if edit.provider == provider => {
            Ok(json!({"provider": provider, "scope": "space"}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let provider_text = provider.to_string();

    let output = run_with_stdin(
        &home,
        &credential,
        &[
            "provider",
            "edit",
            &provider_text,
            "--add-model",
            "new-model",
            "--api-key-stdin",
        ],
        "sk-rotated\n",
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("Updated Provider {provider}.")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("Updated API key for Provider {provider}.")),
        "{stdout}"
    );

    let commands = commands.lock().unwrap();
    assert_eq!(commands.len(), 2, "{commands:?}");
    let CommandCall::ProviderEdit(first) = &commands[0] else {
        panic!("expected the Model edit first, got {:?}", commands[0]);
    };
    assert_eq!(first.provider, provider);
    assert!(first.api_key.is_none());
    assert_eq!(first.add_models.len(), 1, "{first:?}");
    assert_eq!(first.add_models[0].name, "new-model");
    assert!(first.remove_models.is_empty());
    assert!(
        first.name.is_none()
            && first.enabled.is_none()
            && first.base_url.is_none()
            && first.protocol.is_none()
            && first.metadata_vendor.is_none(),
        "the Model edit changes only the Model list: {first:?}"
    );
    let CommandCall::ProviderEdit(second) = &commands[1] else {
        panic!("expected the key edit second, got {:?}", commands[1]);
    };
    assert_eq!(second.provider, provider);
    assert_eq!(second.api_key.as_deref(), Some("sk-rotated"));
    assert!(
        second.add_models.is_empty() && second.remove_models.is_empty(),
        "the key edit changes no Model: {second:?}"
    );
    assert!(
        second.name.is_none()
            && second.enabled.is_none()
            && second.base_url.is_none()
            && second.protocol.is_none()
            && second.metadata_vendor.is_none(),
        "the key edit changes nothing else: {second:?}"
    );
    drop(commands);
    space.abort();
}
